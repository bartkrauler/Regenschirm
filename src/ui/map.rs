//! Weather map: OSM base layer, radar precipitation overlay, location marker
//! and a time slider across the 25 radar frames (2 h back, 2 h forecast).

use crate::i18n::{tr, tr_fmt};
use crate::radar::{self, RadarGrid};
use crate::settings::Settings;
use crate::storms::{self, StormData};
use crate::warning_map::{WarningArea, WarningMap};
use glib::prelude::*;
use glib::subclass::prelude::*;
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const TILE: u32 = 256;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

// ---------------- OSM data source (custom UA + file cache) ----------------

mod osm_imp {
    use super::*;
    use shumate::subclass::prelude::*;
    use std::future::Future;
    use std::pin::Pin;

    #[derive(Default)]
    pub struct OsmSource {
        pub url: RefCell<String>,
        pub cache_dir: RefCell<PathBuf>,
        pub dark: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for OsmSource {
        const NAME: &'static str = "RegenschirmOsmSource";
        type Type = super::OsmSource;
        type ParentType = shumate::DataSource;
    }
    impl ObjectImpl for OsmSource {}
    impl DataSourceImpl for OsmSource {
        fn tile_data_future(&self, _x: i32, _y: i32, _z: i32)
            -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>>
        {
            // The future API is broken in libshumate-rs 0.8 (task without source
            // object); requests go through start_request below instead.
            Box::pin(async {
                Err(glib::Error::new(gio::IOErrorEnum::NotSupported, "use start_request"))
            })
        }

        fn start_request(
            &self, x: i32, y: i32, z: i32, cancellable: Option<gio::Cancellable>,
        ) -> Option<shumate::DataSourceRequest> {
            let req = shumate::DataSourceRequest::new(x, y, z);
            let url = self.url.borrow().clone();
            let cache = self.cache_dir.borrow().clone();
            let dark = self.dark.get();
            fulfill(req.clone(), cancellable, move || fetch_osm_tile(&url, &cache, x, y, z, dark));
            Some(req)
        }
    }
}

glib::wrapper! {
    pub struct OsmSource(ObjectSubclass<osm_imp::OsmSource>) @extends shumate::DataSource;
}

impl OsmSource {
    fn new(url: String, cache_dir: PathBuf) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().url.replace(url);
        obj.imp().cache_dir.replace(cache_dir);
        obj
    }

    fn set_dark(&self, dark: bool) { self.imp().dark.set(dark); }
    fn is_dark(&self) -> bool { self.imp().dark.get() }
}

fn fulfill<F>(
    req: shumate::DataSourceRequest,
    cancellable: Option<gio::Cancellable>,
    work: F,
) where
    F: FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
{
    glib::MainContext::default().spawn_local(async move {
        let cancelled = cancellable.clone();
        let res = gio::spawn_blocking(move || {
            if cancelled.as_ref().is_some_and(|c| c.is_cancelled()) {
                return Err("cancelled".to_string());
            }
            work()
        })
        .await;
        if cancellable.map(|c| c.is_cancelled()).unwrap_or(false) { return; }
        match res {
            Ok(Ok(bytes)) => req.emit_data(&glib::Bytes::from(&bytes[..]), true),
            Ok(Err(e)) => req.emit_error(&glib::Error::new(gio::IOErrorEnum::Failed, &e)),
            Err(_) => req.emit_error(&glib::Error::new(gio::IOErrorEnum::Failed, "tile task panicked")),
        }
    });
}

fn tile_path(cache_dir: &Path, url_template: &str, x: i32, y: i32, z: i32) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url_template.hash(&mut hasher);
    cache_dir.join(format!("{:016x}_{z}_{x}_{y}.png", hasher.finish()))
}

fn fetch_osm_tile(url_template: &str, cache_dir: &Path, x: i32, y: i32, z: i32, dark: bool) -> Result<Vec<u8>, String> {
    let path = tile_path(cache_dir, url_template, x, y, z);
    let raw = if let Ok(meta) = std::fs::metadata(&path) {
        let fresh = meta.modified().ok()
            .and_then(|m| m.elapsed().ok())
            .map(|d| d.as_secs() < crate::cache::TILE_MAX_AGE_SECS as u64)
            .unwrap_or(false);
        if fresh { std::fs::read(&path).ok().filter(|b| b.starts_with(PNG_MAGIC)) } else { None }
    } else { None };
    let raw = match raw {
        Some(bytes) => bytes,
        None => {
            let url = url_template
                .replace("{z}", &z.to_string())
                .replace("{x}", &x.to_string())
                .replace("{y}", &y.to_string());
            let mut resp = crate::api::http_agent()
                .get(&url)
                .config()
                .timeout_global(Some(Duration::from_secs(15)))
                .build()
                .call()
                .map_err(|e| format!("tile: {e}"))?;
            let bytes = resp.body_mut().with_config().limit(1024 * 1024).read_to_vec().map_err(|e| format!("tile read: {e}"))?;
            // Never cache error pages; they would poison the cache for a week.
            if !bytes.starts_with(PNG_MAGIC) { return Err("tile: not a PNG".into()); }
            let _ = crate::cache::write_atomic(&path, &bytes);
            bytes
        }
    };
    // Cache stays light; the dark filter runs per load so a theme switch needs
    // no cache rewrite.
    if dark { darken_tile(&raw) } else { Ok(raw) }
}

/// invert(90 %) then hue-rotate(180deg), the usual dark-map recipe. Applied to
/// the base tiles only, so radar colours keep matching the legend.
fn darken_tile(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| format!("tile decode: {e}"))?;
    if reader.info().width > TILE * 8 || reader.info().height > TILE * 8 {
        return Err("tile dimensions are too large".into());
    }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("tile decode: {e}"))?;
    let channels = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => return Err("tile palette was not expanded".into()),
    };
    let data = &mut buf[..info.buffer_size()];
    for px in data.chunks_exact_mut(channels) {
        let (r, g, b) = if channels <= 2 { (px[0], px[0], px[0]) } else { (px[0], px[1], px[2]) };
        let inv = |c: u8| 0.9 - 0.8 * c as f64 / 255.0;
        let (r, g, b) = (inv(r), inv(g), inv(b));
        let f = |c: f64| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        let (r, g, b) = (
            f(-0.574 * r + 1.430 * g + 0.144 * b),
            f(0.426 * r + 0.430 * g + 0.144 * b),
            f(0.426 * r + 1.430 * g - 0.856 * b),
        );
        px[0] = r;
        if channels >= 3 { px[1] = g; px[2] = b; }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, info.width, info.height);
        enc.set_color(info.color_type);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut writer = enc.write_header().map_err(|e| format!("tile encode: {e}"))?;
        writer.write_image_data(data).map_err(|e| format!("tile encode: {e}"))?;
    }
    Ok(out)
}

// ---------------- Direct radar viewport renderer ----------------

#[derive(Clone, Copy, PartialEq)]
struct LutKey {
    w: i32,
    h: i32,
    lat: u64,
    lon: u64,
    zoom: u64,
    rot: u64,
    top: i32,
    left: i32,
    grid_w: usize,
    grid_h: usize,
}

#[derive(Default)]
struct RadarRenderCache {
    lut_key: Option<LutKey>,
    lut: Option<radar::ViewportLut>,
    surface_key: Option<(usize, u64)>,
    surface: Option<gtk::cairo::ImageSurface>,
}

impl RadarRenderCache {
    fn clear(&mut self) {
        self.lut_key = None;
        self.lut = None;
        self.surface_key = None;
        self.surface = None;
    }
}

// ---------------- Section ----------------

#[derive(Clone)]
pub struct MapSection {
    pub section: Section,
    map: shumate::Map,
    osm: OsmSource,
    base_layer: shumate::MapLayer,
    base_source: Rc<RefCell<shumate::RasterRenderer>>,
    license: shumate::License,
    radar_area: gtk::DrawingArea,
    radar_cache: Rc<RefCell<RadarRenderCache>>,
    current_frame: Rc<Cell<Option<usize>>>,
    data_gen: Rc<Cell<u64>>,
    warnings_area: gtk::DrawingArea,
    storm_area: gtk::DrawingArea,
    storms: Rc<RefCell<StormData>>,
    warnings: Rc<RefCell<WarningMap>>,
    storm_bucket: Rc<Cell<Option<i64>>>,
    marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>>,
    slider: gtk::Scale,
    play_btn: gtk::Button,
    time_label: gtk::Label,
    playing: Rc<Cell<bool>>,
    autoplay: Rc<Cell<bool>>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
    grids: Rc<RefCell<Vec<RadarGrid>>>,
    timestamps: Rc<RefCell<Vec<String>>>,
    units: Units,
    handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>>,
}

use super::section::Section;
use crate::units::Units;

impl MapSection {
    pub fn new(settings: &Settings, units: Units) -> Self {
        let tile_url = settings.string("tile-url");
        let section = Section::new(&tr("Precipitation radar"));
        let map = shumate::Map::new();
        map.set_height_request(480);
        map.set_vexpand(false);

        let viewport = map.viewport().expect("viewport");

        // OSM base layer.
        let cache_dir = glib::user_cache_dir().join("regenschirm").join("tiles");
        let osm = OsmSource::new(tile_url, cache_dir);
        let osm_license = format!("© {}", tr("OpenStreetMap contributors"));
        let base = shumate::RasterRenderer::new_full(
            "osm", "OpenStreetMap", &osm_license,
            "https://www.openstreetmap.org/copyright",
            0, 19, TILE, shumate::MapProjection::Mercator, &osm,
        );
        viewport.set_reference_map_source(Some(&base));
        let base_layer = shumate::MapLayer::new(&base, &viewport);
        map.add_layer(&base_layer);
        let base_source = Rc::new(RefCell::new(base.clone()));

        let grids: Rc<RefCell<Vec<RadarGrid>>> = Rc::new(RefCell::new(Vec::new()));
        let timestamps: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let current_frame: Rc<Cell<Option<usize>>> = Rc::new(Cell::new(None));
        let data_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let radar_cache: Rc<RefCell<RadarRenderCache>> = Rc::new(RefCell::new(RadarRenderCache::default()));

        // Radar overlay drawn directly from the decoded grid into a Cairo surface
        // via a cached viewport LUT (skips PNG encode + glycin IPC decode per tile).
        let radar_area = gtk::DrawingArea::new();
        radar_area.set_hexpand(true);
        radar_area.set_vexpand(true);
        radar_area.set_can_target(false);
        radar_area.set_can_focus(false);
        {
            let vp = viewport.clone();
            let grids = grids.clone();
            let current_frame = current_frame.clone();
            let data_gen = data_gen.clone();
            let cache = radar_cache.clone();
            radar_area.set_draw_func(move |_area, cr, w, h| {
                if w <= 0 || h <= 0 { return; }
                let Some(idx) = current_frame.get() else { return; };
                let grids_ref = grids.borrow();
                let Some(grid) = grids_ref.get(idx) else { return; };
                let (lat, lon, zoom, rot) = (vp.latitude(), vp.longitude(), vp.zoom_level(), vp.rotation());
                let key = LutKey {
                    w, h,
                    lat: lat.to_bits(), lon: lon.to_bits(), zoom: zoom.to_bits(), rot: rot.to_bits(),
                    top: grid.top, left: grid.left, grid_w: grid.width, grid_h: grid.height,
                };
                let mut cache = cache.borrow_mut();
                if cache.lut_key != Some(key) {
                    cache.lut = Some(radar::ViewportLut::build(
                        grid, w as usize, h as usize, lat, lon, zoom, rot,
                    ));
                    cache.lut_key = Some(key);
                    cache.surface_key = None;
                    cache.surface = None;
                }
                let Some(lut) = cache.lut.as_ref() else { return; };
                if !lut.has_overlap() { return; }
                let frame_key = (idx, data_gen.get());
                if cache.surface_key != Some(frame_key) {
                    let Ok(stride) = gtk::cairo::Format::ARgb32.stride_for_width(w as u32) else { return; };
                    let mut buf = vec![0u8; stride as usize * h as usize];
                    lut.paint_argb32(grid, &mut buf, stride as usize);
                    // Fresh surface per frame: GTK's recording surface keeps a ref
                    // on the previous one, so mutating in place would fail with NonExclusive.
                    let Ok(surface) = gtk::cairo::ImageSurface::create_for_data(
                        buf, gtk::cairo::Format::ARgb32, w, h, stride,
                    ) else { return; };
                    cache.surface = Some(surface);
                    cache.surface_key = Some(frame_key);
                }
                if let Some(surface) = cache.surface.as_ref() {
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    cr.source().set_filter(gtk::cairo::Filter::Nearest);
                    let _ = cr.paint();
                }
            });
        }

        // Vector overlays split into two areas so static DWD warning polygons do
        // not re-tessellate on every 400 ms radar tick.
        let storms: Rc<RefCell<StormData>> = Rc::new(RefCell::new(StormData::default()));
        let warnings: Rc<RefCell<WarningMap>> = Rc::new(RefCell::new(WarningMap::default()));
        let show_warnings = Rc::new(Cell::new(settings.boolean("map-show-warnings")));
        let storm_bucket: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));

        let warnings_area = gtk::DrawingArea::new();
        warnings_area.set_hexpand(true);
        warnings_area.set_vexpand(true);
        warnings_area.set_can_target(false);
        warnings_area.set_can_focus(false);
        warnings_area.set_visible(show_warnings.get());
        {
            let vp = viewport.clone();
            let warnings = warnings.clone();
            warnings_area.set_draw_func(move |area, cr, w, h| {
                draw_warnings(area, cr, w, h, &vp, &warnings.borrow());
            });
        }

        let storm_area = gtk::DrawingArea::new();
        storm_area.set_hexpand(true);
        storm_area.set_vexpand(true);
        storm_area.set_can_target(false);
        storm_area.set_can_focus(false);
        {
            let vp = viewport.clone();
            let storms = storms.clone();
            let bucket = storm_bucket.clone();
            storm_area.set_draw_func(move |area, cr, w, h| {
                draw_storms(area, cr, w, h, &vp, &storms.borrow(), bucket.get());
            });
        }

        viewport.connect_changed({
            let radar_area = radar_area.clone();
            let warnings_area = warnings_area.clone();
            let storm_area = storm_area.clone();
            let storms = storms.clone();
            move |_| {
                if radar_area.is_visible() { radar_area.queue_draw(); }
                if warnings_area.is_visible() { warnings_area.queue_draw(); }
                if storm_area.is_visible() && !storms.borrow().is_empty() { storm_area.queue_draw(); }
            }
        });

        let map_overlay = gtk::Overlay::new();
        map_overlay.set_child(Some(&map));
        map_overlay.add_overlay(&radar_area);
        map_overlay.set_measure_overlay(&radar_area, false);
        map_overlay.add_overlay(&warnings_area);
        map_overlay.set_measure_overlay(&warnings_area, false);
        map_overlay.add_overlay(&storm_area);
        map_overlay.set_measure_overlay(&storm_area, false);

        // Layer switcher floats above the map.
        let layer_bar = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        layer_bar.set_halign(gtk::Align::Start);

        let rain_toggle = layer_toggle("rain-symbolic", &tr("Rain"), true);
        rain_toggle.connect_toggled({
            let radar_area = radar_area.clone();
            move |b| radar_area.set_visible(b.is_active())
        });

        let storm_toggle = layer_toggle("storm-symbolic", &tr("Thunderstorms"), true);
        storm_toggle.connect_toggled({
            let storm_area = storm_area.clone();
            move |b| storm_area.set_visible(b.is_active())
        });

        let warn_toggle = layer_toggle("warning-symbolic", &tr("Warnings"), show_warnings.get());
        warn_toggle.connect_toggled({
            let settings = settings.clone();
            let show_warnings = show_warnings.clone();
            let warnings_area = warnings_area.clone();
            move |b| {
                let on = b.is_active();
                show_warnings.set(on);
                settings.set_boolean("map-show-warnings", on);
                warnings_area.set_visible(on);
            }
        });

        layer_bar.append(&rain_toggle);
        layer_bar.append(&storm_toggle);
        layer_bar.append(&warn_toggle);
        // Floating above the map keeps the controls where the eye already is.
        let layer_wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layer_wrap.add_css_class("map-layers");
        layer_wrap.set_halign(gtk::Align::Start);
        layer_wrap.set_valign(gtk::Align::Start);
        layer_wrap.set_margin_start(12);
        layer_wrap.set_margin_top(12);
        layer_wrap.append(&layer_bar);
        map_overlay.add_overlay(&layer_wrap);
        map_overlay.set_measure_overlay(&layer_wrap, false);

        // Map controls sit above the radar/warning overlays so rain never tints them.
        let zoom_in = gtk::Button::from_icon_name("zoom-in-symbolic");
        zoom_in.add_css_class("osd");
        let zoom_in_label = tr("Zoom in");
        zoom_in.set_tooltip_text(Some(&zoom_in_label));
        zoom_in.update_property(&[gtk::accessible::Property::Label(&zoom_in_label)]);
        zoom_in.connect_clicked({
            let map = map.clone();
            move |_| map.zoom_in()
        });
        let zoom_out = gtk::Button::from_icon_name("zoom-out-symbolic");
        zoom_out.add_css_class("osd");
        let zoom_out_label = tr("Zoom out");
        zoom_out.set_tooltip_text(Some(&zoom_out_label));
        zoom_out.update_property(&[gtk::accessible::Property::Label(&zoom_out_label)]);
        zoom_out.connect_clicked({
            let map = map.clone();
            move |_| map.zoom_out()
        });
        let update_zoom_sensitivity = {
            let zoom_in = zoom_in.clone();
            let zoom_out = zoom_out.clone();
            move |vp: &shumate::Viewport| {
                let z = vp.zoom_level();
                zoom_in.set_sensitive(z < vp.max_zoom_level() as f64);
                zoom_out.set_sensitive(z > vp.min_zoom_level() as f64);
            }
        };
        update_zoom_sensitivity(&viewport);
        viewport.connect_zoom_level_notify(update_zoom_sensitivity);

        let zoom_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        zoom_box.add_css_class("linked");
        zoom_box.set_halign(gtk::Align::End);
        zoom_box.set_valign(gtk::Align::Start);
        zoom_box.set_margin_end(12);
        zoom_box.set_margin_top(12);
        zoom_box.append(&zoom_in);
        zoom_box.append(&zoom_out);
        map_overlay.add_overlay(&zoom_box);
        map_overlay.set_measure_overlay(&zoom_box, false);

        let scale = shumate::Scale::new(Some(&viewport));
        scale.set_unit(shumate::Unit::Metric);
        scale.set_halign(gtk::Align::Start);
        scale.set_valign(gtk::Align::End);
        scale.set_margin_start(12);
        scale.set_margin_bottom(12);
        map_overlay.add_overlay(&scale);
        map_overlay.set_measure_overlay(&scale, false);

        let license = shumate::License::new();
        license.append_map_source(&base);
        license.set_halign(gtk::Align::End);
        license.set_valign(gtk::Align::End);
        license.set_margin_end(12);
        license.set_margin_bottom(12);
        map_overlay.add_overlay(&license);
        map_overlay.set_measure_overlay(&license, false);

        // Click on a warning polygon to inspect its details.
        {
            let press_xy = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
            let active_popover: Rc<RefCell<Option<gtk::Popover>>> = Rc::new(RefCell::new(None));
            let click = gtk::GestureClick::new();
            click.connect_pressed({
                let press_xy = press_xy.clone();
                move |_, _, x, y| press_xy.set((x, y))
            });
            click.connect_released({
                // The gesture controller belongs to map; capturing it
                // strongly would make the widget keep itself alive.
                let map_widget = map.downgrade();
                let vp = viewport.clone();
                let warnings = warnings.clone();
                let show_warnings = show_warnings.clone();
                let press_xy = press_xy.clone();
                let active_popover = active_popover.clone();
                move |_, n_press, x, y| {
                    if n_press != 1 || !show_warnings.get() {
                        return;
                    }
                    let (px, py) = press_xy.get();
                    if (x - px).hypot(y - py) > 6.0 {
                        return;
                    }
                    let Some(map_widget) = map_widget.upgrade() else { return; };
                    let (lat, lon) = vp.widget_coords_to_location(&map_widget, x, y);
                    let guard = warnings.borrow();
                    let Some(hit) = guard.hit_test(lat, lon) else { return };
                    if let Some(old) = active_popover.borrow_mut().take() {
                        old.popdown();
                        old.unparent();
                    }
                    let pop = warning_popover(hit, units);
                    pop.set_parent(&map_widget);
                    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                        x.round() as i32,
                        y.round() as i32,
                        1,
                        1,
                    )));
                    let slot = active_popover.clone();
                    pop.connect_closed(move |p| {
                        p.unparent();
                        let mut b = slot.borrow_mut();
                        if b.as_ref().is_some_and(|cur| cur == p) {
                            *b = None;
                        }
                    });
                    *active_popover.borrow_mut() = Some(pop.clone());
                    pop.popup();
                }
            });
            map.add_controller(click);
        }

        // Wrap in a card so the map gets the same rounded corners as the other
        // sections; overflow hidden clips the tiles to the card radius.
        let map_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        map_card.add_css_class("card");
        map_card.set_overflow(gtk::Overflow::Hidden);
        map_card.append(&map_overlay);
        section.content.append(&map_card);

        // Playbar sits cleanly in the footer of the map card so it never covers
        // the map scale or attribution.
        let play_btn = gtk::Button::from_icon_name("media-playback-start-symbolic");
        play_btn.add_css_class("flat");
        play_btn.add_css_class("circular");
        play_btn.set_valign(gtk::Align::Center);
        play_btn.set_tooltip_text(Some(&tr("Play")));
        play_btn.set_sensitive(false);

        let slider = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 24.0, 1.0);
        slider.set_hexpand(true);
        slider.set_draw_value(false);
        slider.set_sensitive(false);

        let time_label = gtk::Label::new(Some(&tr("No radar data")));
        time_label.add_css_class("caption");
        time_label.add_css_class("numeric");
        time_label.add_css_class("map-time");
        time_label.set_halign(gtk::Align::End);
        time_label.set_xalign(0.5);

        let playbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        playbar.add_css_class("map-playbar");
        playbar.append(&play_btn);
        playbar.append(&slider);
        playbar.append(&time_label);
        map_card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        map_card.append(&playbar);

        // Legend + coverage note.
        let legend = legend(units.comma);
        legend.storm.set_visible(true);
        legend.area.set_visible(true);
        legend.warn.set_visible(show_warnings.get());
        section.content.append(&legend.root);
        storm_toggle.connect_toggled({
            let bolt = legend.storm.clone();
            let area = legend.area.clone();
            move |b| {
                bolt.set_visible(b.is_active());
                area.set_visible(b.is_active());
            }
        });
        warn_toggle.connect_toggled({
            let warn = legend.warn.clone();
            move |b| warn.set_visible(b.is_active())
        });
        let note = gtk::Label::new(Some(&tr("Radar covers Germany and nearby areas only")));
        note.add_css_class("caption");
        note.add_css_class("dim-label");
        note.set_halign(gtk::Align::Start);
        note.set_wrap(true);
        section.content.append(&note);

        let marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>> = Rc::new(RefCell::new(None));
        let playing = Rc::new(Cell::new(false));
        let autoplay = Rc::new(Cell::new(false));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>> =
            Rc::new(RefCell::new(Vec::new()));

        {
            let this = Self {
                section: section.clone(), map: map.clone(), osm: osm.clone(),
                base_layer: base_layer.clone(), base_source: base_source.clone(),
                license: license.clone(),
                radar_area: radar_area.clone(), radar_cache: radar_cache.clone(),
                current_frame: current_frame.clone(), data_gen: data_gen.clone(),
                warnings_area: warnings_area.clone(), storm_area: storm_area.clone(),
                storms: storms.clone(), warnings: warnings.clone(),
                storm_bucket: storm_bucket.clone(),
                marker_layer: marker_layer.clone(),
                slider: slider.clone(), play_btn: play_btn.clone(), time_label: time_label.clone(),
                playing: playing.clone(), autoplay: autoplay.clone(), timer: timer.clone(),
                grids: grids.clone(), timestamps: timestamps.clone(), units,
                handler_ids: handler_ids.clone(),
            };
            let id = slider.connect_value_changed({
                let this = this.clone();
                move |s| this.select_frame(s.value() as usize)
            });
            handler_ids.borrow_mut().push((slider.clone().upcast(), id));
            let id = slider.connect_change_value({
                let this = this.clone();
                move |_, _, _| {
                    this.set_playing(false);
                    glib::Propagation::Proceed
                }
            });
            handler_ids.borrow_mut().push((slider.clone().upcast(), id));
            let id = play_btn.connect_clicked({
                let this = this.clone();
                move |_| {
                    if this.playing.get() {
                        this.set_playing(false);
                    } else {
                        let n = this.grids.borrow().len();
                        if n > 0 && this.slider.value() as usize + 1 >= n {
                            this.slider.set_value(0.0);
                        }
                        this.set_playing(true);
                    }
                }
            });
            handler_ids.borrow_mut().push((play_btn.clone().upcast(), id));
            // Stop the playback timer when the window hides in the background.
            let id = map.connect_unmap({
                let this = this.clone();
                move |_| this.set_playing(false)
            });
            handler_ids.borrow_mut().push((map.clone().upcast(), id));
        }

        Self {
            section, map, osm, base_layer, base_source, license,
            radar_area, radar_cache, current_frame, data_gen,
            warnings_area, storm_area, storms, warnings, storm_bucket, marker_layer,
            slider, play_btn, time_label, playing, autoplay, timer, grids, timestamps, units,
            handler_ids,
        }
    }

    /// Break the signal cycles and drop radar state when the window closes.
    pub fn dispose(&self) {
        for (object, id) in self.handler_ids.borrow_mut().drain(..) {
            object.disconnect(id);
        }
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
        self.current_frame.set(None);
        self.radar_cache.borrow_mut().clear();
        self.grids.borrow_mut().clear();
        self.timestamps.borrow_mut().clear();
    }

    /// Swap the base tiles for their darkened variant. The renderer is rebuilt
    /// because libshumate's in-memory tile cache has no public clear method.
    pub fn set_dark(&self, dark: bool) {
        if self.osm.is_dark() == dark { return; }
        self.osm.set_dark(dark);
        let osm_license = format!("© {}", tr("OpenStreetMap contributors"));
        let base = shumate::RasterRenderer::new_full(
            "osm", "OpenStreetMap", &osm_license,
            "https://www.openstreetmap.org/copyright",
            0, 19, TILE, shumate::MapProjection::Mercator, &self.osm,
        );
        self.base_layer.set_map_source(&base);
        if let Some(vp) = self.map.viewport() {
            vp.set_reference_map_source(Some(&base));
        }
        let old = self.base_source.replace(base.clone());
        self.license.remove_map_source(&old);
        self.license.append_map_source(&base);
    }

    pub fn map_widget(&self) -> &shumate::Map { &self.map }

    fn set_playing(&self, on: bool) {
        if on && self.grids.borrow().len() <= 1 {
            return;
        }
        self.playing.set(on);
        self.play_btn.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play_btn.set_tooltip_text(Some(&tr(if on { "Pause" } else { "Play" })));
        if on {
            if self.timer.borrow().is_none() {
                let this = self.clone();
                let id = glib::timeout_add_local(Duration::from_millis(400), move || {
                    let n = this.grids.borrow().len();
                    if !this.playing.get() || !this.map.is_mapped() || n == 0 {
                        *this.timer.borrow_mut() = None;
                        if this.playing.get() { this.set_playing(false); }
                        return glib::ControlFlow::Break;
                    }
                    let next = (this.slider.value() as usize + 1) % n;
                    this.slider.set_value(next as f64);
                    glib::ControlFlow::Continue
                });
                *self.timer.borrow_mut() = Some(id);
            }
        } else if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
    }

    pub fn set_autoplay(&self, on: bool) {
        self.autoplay.set(on);
        if !on {
            self.set_playing(false);
        } else if self.grids.borrow().len() > 1 && !self.playing.get() {
            self.slider.set_value(0.0);
            self.set_playing(true);
        }
    }

    /// Start playback without pausing an already-running loop (used when
    /// jumping from the title-bar umbrella).
    pub fn play(&self) {
        if self.playing.get() {
            return;
        }
        let count = self.grids.borrow().len();
        if count <= 1 {
            return;
        }
        if self.slider.value() as usize + 1 >= count {
            self.slider.set_value(0.0);
        }
        self.set_playing(true);
    }

    /// Play/pause from keyboard control, restarting at the oldest frame when
    /// the loop is already at its end.
    pub fn toggle_play(&self) {
        if self.playing.get() {
            self.set_playing(false);
        } else {
            self.play();
        }
    }

    pub fn set_location(&self, lat: f64, lon: f64) {
        self.map.go_to_full(lat, lon, 8.0);
        let Some(viewport) = self.map.viewport() else { return; };
        if let Some(old) = self.marker_layer.borrow_mut().take() {
            self.map.remove_layer(&old);
        }
        let layer = shumate::MarkerLayer::new(&viewport);
        let marker = shumate::Marker::builder().latitude(lat).longitude(lon).build();
        layer.add_marker(&marker);
        self.map.add_layer(&layer);
        *self.marker_layer.borrow_mut() = Some(layer);
    }

    pub fn update_storms(&self, data: StormData) {
        *self.storms.borrow_mut() = data;
        self.storm_area.queue_draw();
    }

    pub fn update_warnings(&self, data: WarningMap) {
        *self.warnings.borrow_mut() = data;
        self.warnings_area.queue_draw();
    }

    /// frames: (timestamp, grid) pairs, already decoded on a worker thread.
    pub fn update(&self, frames: Vec<(String, RadarGrid)>) {
        let first = self.grids.borrow().is_empty();
        let (timestamps, grids): (Vec<String>, Vec<RadarGrid>) = frames.into_iter().unzip();
        *self.grids.borrow_mut() = grids;
        *self.timestamps.borrow_mut() = timestamps;
        self.data_gen.set(self.data_gen.get().wrapping_add(1));

        let n = self.grids.borrow().len();
        if n == 0 {
            self.set_playing(false);
            self.slider.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.time_label.set_text(&tr("No radar data"));
            self.current_frame.set(None);
            self.radar_cache.borrow_mut().clear();
            self.radar_area.queue_draw();
            self.storm_bucket.set(None);
            self.storm_area.queue_draw();
            self.section.show();
            return;
        }
        // The frame closest to "now" is the initial thumb; autoplay starts at
        // the oldest frame. Never drop frames: DWD sometimes returns only one
        // half of the run, and the missing half must not shorten the loop.
        let now = chrono::Local::now();
        let now_idx = self.timestamps.borrow().iter().enumerate()
            .filter_map(|(i, t)| crate::api::parse_ts(t).map(|ts| (i, (ts - now.with_timezone(&ts.timezone())).num_seconds().abs())))
            .min_by_key(|(_, d)| *d)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let idx = now_idx;
        // GTK asserts when min == max, which happens on lopsided DWD answers
        // with a single frame. Show that frame with the controls disabled.
        if n > 1 {
            self.slider.set_range(0.0, (n - 1) as f64);
        }
        self.slider.set_sensitive(n > 1);
        self.play_btn.set_sensitive(n > 1);
        if n == 1 {
            self.set_playing(false);
        }

        let auto_start = first && self.autoplay.get() && n > 1;
        if !self.playing.get() {
            let start = if auto_start { 0 } else { idx };
            self.slider.set_value(start as f64);
            self.select_frame(start);
        } else {
            let cur = (self.slider.value() as usize).min(n - 1);
            self.select_frame(cur);
        }
        if auto_start {
            self.set_playing(true);
        }
        self.section.show();
    }

    fn select_frame(&self, idx: usize) {
        let len = self.grids.borrow().len();
        self.current_frame.set((idx < len).then_some(idx));
        self.radar_area.queue_draw();
        if let Some(ts) = self.timestamps.borrow().get(idx).and_then(|t| crate::api::parse_ts(t)) {
            self.storm_bucket.set(Some(storms::bucket_epoch(ts.timestamp())));
            let now = chrono::Local::now().with_timezone(&ts.timezone());
            let mins = (ts - now).num_minutes();
            let rel = if mins.abs() < 3 { tr("now") }
                else if mins > 0 { tr_fmt("+{m} min", &[("m", &mins.to_string())]) }
                else { tr_fmt("−{m} min", &[("m", &(-mins).to_string())]) };
            self.time_label.set_text(&format!("{} · {}", self.units.clock(&ts), rel));
        } else {
            self.storm_bucket.set(None);
        }
        if !self.storms.borrow().is_empty() {
            self.storm_area.queue_draw();
        }
    }
}

fn draw_rings(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    wf: f64,
    hf: f64,
    viewport: &shumate::Viewport,
    rings: &[Vec<(f64, f64)>],
    fill: (f64, f64, f64, f64),
    stroke: (f64, f64, f64, f64),
) {
    let mut any = false;
    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    cr.new_path();
    for ring in rings {
        let mut first = true;
        for &(lat, lon) in ring {
            let (x, y) = viewport.location_to_widget_coords(area, lat, lon);
            if !x.is_finite() || !y.is_finite() { continue; }
            min_x = min_x.min(x); max_x = max_x.max(x);
            min_y = min_y.min(y); max_y = max_y.max(y);
            if first {
                cr.move_to(x, y);
                first = false;
                any = true;
            } else {
                cr.line_to(x, y);
            }
        }
        if !first { cr.close_path(); }
    }
    if !any || max_x < -16.0 || min_x > wf + 16.0 || max_y < -16.0 || min_y > hf + 16.0 {
        cr.new_path();
        return;
    }
    cr.set_source_rgba(fill.0, fill.1, fill.2, fill.3);
    let _ = cr.fill_preserve();
    cr.set_source_rgba(stroke.0, stroke.1, stroke.2, stroke.3);
    let _ = cr.stroke();
}

fn draw_warnings(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    warnings: &WarningMap,
) {
    if warnings.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    let (wf, hf) = (w as f64, h as f64);
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(1.5);

    for warn in &warnings.areas {
        let (r, g, b) = warn.color;
        for poly in &warn.polygons {
            let (min_lat, max_lat, min_lon, max_lon) = poly.bbox;
            let (x1, y1) = viewport.location_to_widget_coords(area, max_lat, min_lon);
            let (x2, y2) = viewport.location_to_widget_coords(area, min_lat, max_lon);
            if x1.is_finite() && x2.is_finite() && y1.is_finite() && y2.is_finite()
                && (x2 < -16.0 || x1 > wf + 16.0 || y2 < -16.0 || y1 > hf + 16.0)
            {
                continue;
            }
            draw_rings(
                area,
                cr,
                wf,
                hf,
                viewport,
                &poly.rings,
                (r, g, b, 0.20),
                (r, g, b, 0.85),
            );
        }
    }
}

fn warning_popover(area: &WarningArea, units: Units) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let box_ = gtk::Box::new(gtk::Orientation::Vertical, 6);
    box_.set_size_request(260, -1);
    box_.set_margin_top(10);
    box_.set_margin_bottom(10);
    box_.set_margin_start(12);
    box_.set_margin_end(12);

    let title = gtk::Label::new(Some(if area.headline.is_empty() {
        &area.event
    } else {
        &area.headline
    }));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_max_width_chars(38);
    box_.append(&title);

    if let Some(exp) = area.expires.as_deref().and_then(crate::api::parse_ts) {
        use chrono::Datelike;
        let time = format!("{} {}", super::weekday_short(exp.weekday()), units.clock(&exp));
        let valid = gtk::Label::new(Some(&tr_fmt("until {time}", &[("time", &time)])));
        valid.add_css_class("caption");
        valid.add_css_class("dim-label");
        valid.set_xalign(0.0);
        box_.append(&valid);
    }

    if !area.description.is_empty() {
        let desc = gtk::Label::new(Some(&area.description));
        desc.set_xalign(0.0);
        desc.set_wrap(true);
        desc.set_max_width_chars(40);
        box_.append(&desc);
    }

    if let Some(instr) = &area.instruction {
        let il = gtk::Label::new(Some(instr));
        il.add_css_class("caption");
        il.add_css_class("dim-label");
        il.set_xalign(0.0);
        il.set_wrap(true);
        il.set_max_width_chars(40);
        box_.append(&il);
    }

    pop.set_child(Some(&box_));
    pop
}

fn draw_storms(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    viewport: &shumate::Viewport,
    storms: &StormData,
    bucket: Option<i64>,
) {
    if storms.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    let b = bucket.unwrap_or_else(|| storms::bucket_epoch(chrono::Utc::now().timestamp()));
    let (cells, areas) = storms.at_bucket(b);
    if cells.is_empty() && areas.is_empty() {
        return;
    }
    let (wf, hf) = (w as f64, h as f64);

    // Violet lightning forecast polygons underneath storm-cell bolts.
    cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(1.8);
    for poly in areas {
        draw_rings(
            area,
            cr,
            wf,
            hf,
            viewport,
            &poly.rings,
            (0.753, 0.380, 0.796, 0.24),
            (0.753, 0.380, 0.796, 0.92),
        );
    }

    for cell in cells {
        let (x, y) = viewport.location_to_widget_coords(area, cell.lat, cell.lon);
        if !x.is_finite() || !y.is_finite() || x < -16.0 || x > wf + 16.0 || y < -16.0 || y > hf + 16.0 {
            continue;
        }
        draw_bolt(cr, x, y, 1.0);
    }
}

fn draw_bolt(cr: &gtk::cairo::Context, cx: f64, cy: f64, scale: f64) {
    const PTS: [(f64, f64); 6] = [
        (1.5, -8.0),
        (-5.0, 1.0),
        (-0.5, 1.0),
        (-2.0, 8.0),
        (5.0, -1.0),
        (0.5, -1.0),
    ];
    cr.new_path();
    for (i, &(dx, dy)) in PTS.iter().enumerate() {
        let (x, y) = (cx + dx * scale, cy + dy * scale);
        if i == 0 { cr.move_to(x, y); } else { cr.line_to(x, y); }
    }
    cr.close_path();
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    cr.set_line_width(2.4 * scale);
    cr.set_source_rgba(0.08, 0.08, 0.10, 0.9);
    let _ = cr.stroke_preserve();
    cr.set_source_rgb(0.98, 0.84, 0.18);
    let _ = cr.fill();
}

fn layer_toggle(icon: &str, label: &str, active: bool) -> gtk::ToggleButton {
    let toggle = gtk::ToggleButton::new();
    toggle.set_active(active);
    toggle.add_css_class("flat");
    toggle.add_css_class("map-layer-toggle");
    toggle.set_tooltip_text(Some(label));
    toggle.update_property(&[gtk::accessible::Property::Label(label)]);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    let img = gtk::Image::from_icon_name(icon);
    img.set_pixel_size(14);
    img.set_valign(gtk::Align::Center);
    let text = gtk::Label::new(Some(label));
    text.add_css_class("caption");
    row.append(&img);
    row.append(&text);
    toggle.set_child(Some(&row));
    toggle
}

struct Legend {
    root: gtk::Widget,
    storm: gtk::Widget,
    area: gtk::Widget,
    warn: gtk::Widget,
}

fn legend(comma: bool) -> Legend {
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let title = gtk::Label::new(Some(&tr("Radar intensity")));
    title.add_css_class("caption");
    title.add_css_class("dim-label");
    title.set_xalign(0.0);
    title.set_hexpand(true);
    let unit = gtk::Label::new(Some("mm/h"));
    unit.add_css_class("caption");
    unit.add_css_class("dim-label");
    head.append(&title);
    head.append(&unit);

    let bar = gtk::DrawingArea::new();
    bar.set_content_height(32);
    bar.set_hexpand(true);
    bar.set_draw_func(move |area, cr, w, h| draw_intensity(area, cr, w, h, comma));

    let bolt_swatch = gtk::DrawingArea::new();
    bolt_swatch.set_content_width(16);
    bolt_swatch.set_content_height(16);
    bolt_swatch.set_valign(gtk::Align::Center);
    bolt_swatch.set_draw_func(|_a, cr, w, h| {
        draw_bolt(cr, w as f64 / 2.0, h as f64 / 2.0, 0.8);
    });
    let bolt_label = gtk::Label::new(Some(&tr("Thunderstorm cell")));
    bolt_label.add_css_class("caption");
    let bolt_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bolt_item.append(&bolt_swatch);
    bolt_item.append(&bolt_label);

    let area_swatch = gtk::DrawingArea::new();
    area_swatch.set_content_width(14);
    area_swatch.set_content_height(14);
    area_swatch.set_valign(gtk::Align::Center);
    area_swatch.set_draw_func(|_a, cr, w, h| {
        super::rounded_rect(cr, 1.0, 1.0, w as f64 - 2.0, h as f64 - 2.0, 3.0);
        cr.set_source_rgba(0.753, 0.380, 0.796, 0.28);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(0.753, 0.380, 0.796, 0.95);
        let _ = cr.stroke();
    });
    let area_label = gtk::Label::new(Some(&tr("Lightning area")));
    area_label.add_css_class("caption");
    let area_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    area_item.append(&area_swatch);
    area_item.append(&area_label);

    let warn_swatch = gtk::DrawingArea::new();
    warn_swatch.set_content_width(14);
    warn_swatch.set_content_height(14);
    warn_swatch.set_valign(gtk::Align::Center);
    warn_swatch.set_draw_func(|_a, cr, w, h| {
        super::rounded_rect(cr, 1.0, 1.0, w as f64 - 2.0, h as f64 - 2.0, 3.0);
        cr.set_source_rgba(1.0, 0.47, 0.0, 0.25);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(1.0, 0.47, 0.0, 0.9);
        let _ = cr.stroke();
    });
    let warn_label = gtk::Label::new(Some(&tr("Warning area (tap for details)")));
    warn_label.add_css_class("caption");
    let warn_item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    warn_item.append(&warn_swatch);
    warn_item.append(&warn_label);

    let storm_row = gtk::FlowBox::new();
    storm_row.set_selection_mode(gtk::SelectionMode::None);
    storm_row.set_max_children_per_line(3);
    storm_row.set_min_children_per_line(1);
    storm_row.set_column_spacing(14);
    storm_row.set_row_spacing(4);
    storm_row.insert(&bolt_item, -1);
    storm_row.insert(&area_item, -1);
    storm_row.insert(&warn_item, -1);

    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    root.append(&head);
    root.append(&bar);
    root.append(&storm_row);

    Legend {
        root: root.upcast(),
        // Hide the FlowBoxChild wrapper; hiding the inner box leaves an empty slot.
        storm: bolt_item.parent().expect("flow child"),
        area: area_item.parent().expect("flow child"),
        warn: warn_item.parent().expect("flow child"),
    }
}

fn draw_intensity(area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32, comma: bool) {
    const COLORS: [[u8; 3]; 6] = [
        [0x99, 0xc1, 0xf1],
        [0x35, 0x84, 0xe4],
        [0x33, 0xd1, 0x7a],
        [0xf6, 0xd3, 0x2d],
        [0xff, 0x78, 0x00],
        [0xe0, 0x1b, 0x24],
    ];
    let labels: [&str; 6] = if comma {
        ["<0,5", "0,5–2", "2–5", "5–10", "10–20", ">20"]
    } else {
        ["<0.5", "0.5–2", "2–5", "5–10", "10–20", ">20"]
    };
    let (wf, _hf) = (w as f64, h as f64);
    let seg = wf / 6.0;
    let bar_h = 10.0;
    cr.save().ok();
    super::rounded_rect(cr, 0.0, 0.0, wf, bar_h, 5.0);
    cr.clip();
    for (i, c) in COLORS.iter().enumerate() {
        cr.set_source_rgb(c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0);
        cr.rectangle(i as f64 * seg, 0.0, seg + 0.5, bar_h);
        cr.fill().ok();
    }
    cr.restore().ok();

    let fg = area.color();
    cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Normal);
    cr.set_font_size(10.0);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.7);
    for (i, label) in labels.iter().enumerate() {
        if let Ok(ext) = cr.text_extents(label) {
            cr.move_to(seg * (i as f64 + 0.5) - ext.x_advance() / 2.0, 27.0);
            let _ = cr.show_text(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_cache_key_includes_url_template() {
        let dir = Path::new("/tmp/tiles");
        let osm = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
        let other = "https://example.test/{z}/{x}/{y}.png";
        assert_eq!(tile_path(dir, osm, 1, 2, 3), tile_path(dir, osm, 1, 2, 3));
        assert_ne!(tile_path(dir, osm, 1, 2, 3), tile_path(dir, other, 1, 2, 3));
        assert!(tile_path(dir, osm, 1, 2, 3).to_string_lossy().ends_with("_3_1_2.png"));
    }

    #[test]
    fn oversized_tile_is_rejected_before_decoding() {
        let mut src = Vec::new();
        let mut enc = png::Encoder::new(&mut src, TILE * 8 + 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&vec![0; (TILE * 8 + 1) as usize * 4]).unwrap();
        drop(writer);
        assert!(darken_tile(&src).unwrap_err().contains("too large"));
    }

    #[test]
    fn darken_tile_inverts_light_tiles() {
        let mut src = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut src, 1, 1);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255, 255, 255]).unwrap();
        }
        let out = darken_tile(&src).unwrap();
        let dec = png::Decoder::new(&out[..]);
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert!((buf[0] as i32 - 25).abs() <= 1, "{buf:?}");
        assert_eq!(buf[0], buf[1]);
        assert_eq!(buf[1], buf[2]);
    }
}
