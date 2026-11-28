//! Weather map: OSM base layer, radar precipitation overlay, location marker
//! and a time slider across the 25 radar frames (2 h back, 2 h forecast).

use crate::api::user_agent;
use crate::i18n::{tr, tr_fmt};
use crate::radar::{self, RadarGrid};
use glib::subclass::prelude::*;
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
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
        let res = gio::spawn_blocking(work).await;
        if cancellable.map(|c| c.is_cancelled()).unwrap_or(false) { return; }
        match res {
            Ok(Ok(bytes)) => req.emit_data(&glib::Bytes::from(&bytes[..]), true),
            Ok(Err(e)) => req.emit_error(&glib::Error::new(gio::IOErrorEnum::Failed, &e)),
            Err(_) => req.emit_error(&glib::Error::new(gio::IOErrorEnum::Failed, "tile task panicked")),
        }
    });
}

fn fetch_osm_tile(url_template: &str, cache_dir: &Path, x: i32, y: i32, z: i32, dark: bool) -> Result<Vec<u8>, String> {
    let path = cache_dir.join(format!("{z}_{x}_{y}.png"));
    let raw = if let Ok(meta) = std::fs::metadata(&path) {
        let fresh = meta.modified().ok()
            .and_then(|m| m.elapsed().ok())
            .map(|d| d.as_secs() < 7 * 24 * 3600)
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
            let config = ureq::Agent::config_builder()
                .user_agent(user_agent())
                .timeout_global(Some(Duration::from_secs(20)))
                .build();
            let agent = ureq::Agent::new_with_config(config);
            let mut resp = agent.get(&url).call().map_err(|e| format!("tile: {e}"))?;
            let bytes = resp.body_mut().read_to_vec().map_err(|e| format!("tile read: {e}"))?;
            // Never cache error pages; they would poison the cache for a week.
            if !bytes.starts_with(PNG_MAGIC) { return Err("tile: not a PNG".into()); }
            std::fs::create_dir_all(cache_dir).ok();
            std::fs::write(&path, &bytes).ok();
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
        let mut writer = enc.write_header().map_err(|e| format!("tile encode: {e}"))?;
        writer.write_image_data(data).map_err(|e| format!("tile encode: {e}"))?;
    }
    Ok(out)
}

// ---------------- Radar data source (renders tiles from the grid) ----------------

mod radar_imp {
    use super::*;
    use shumate::subclass::prelude::*;
    use std::future::Future;
    use std::pin::Pin;

    #[derive(Default)]
    pub struct RadarSource {
        pub grid: RefCell<Arc<Mutex<Option<Arc<RadarGrid>>>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for RadarSource {
        const NAME: &'static str = "RegenschirmRadarSource";
        type Type = super::RadarSource;
        type ParentType = shumate::DataSource;
    }
    impl ObjectImpl for RadarSource {}
    impl DataSourceImpl for RadarSource {
        fn tile_data_future(&self, _x: i32, _y: i32, _z: i32)
            -> Pin<Box<dyn Future<Output = Result<glib::Bytes, glib::Error>> + 'static>>
        {
            Box::pin(async {
                Err(glib::Error::new(gio::IOErrorEnum::NotSupported, "use start_request"))
            })
        }

        fn start_request(
            &self, x: i32, y: i32, z: i32, cancellable: Option<gio::Cancellable>,
        ) -> Option<shumate::DataSourceRequest> {
            let req = shumate::DataSourceRequest::new(x, y, z);
            let grid = self.grid.borrow().clone();
            fulfill(req.clone(), cancellable, move || {
                let g = grid.lock().unwrap().clone()
                    .ok_or_else(|| "no radar data".to_string())?;
                radar::render_tile(&g, z as u32, x as u32, y as u32, TILE)
            });
            Some(req)
        }
    }
}

glib::wrapper! {
    pub struct RadarSource(ObjectSubclass<radar_imp::RadarSource>) @extends shumate::DataSource;
}

impl RadarSource {
    fn new(grid: Arc<Mutex<Option<Arc<RadarGrid>>>>) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().grid.replace(grid);
        obj
    }
}

// ---------------- Section ----------------

#[derive(Clone)]
pub struct MapSection {
    pub section: Section,
    simple_map: shumate::SimpleMap,
    osm: OsmSource,
    radar_grid: Arc<Mutex<Option<Arc<RadarGrid>>>>,
    radar_layer: shumate::MapLayer,
    marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>>,
    slider: gtk::Scale,
    play_btn: gtk::Button,
    time_label: gtk::Label,
    playing: Rc<Cell<bool>>,
    autoplay: Rc<Cell<bool>>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
    grids: Rc<RefCell<Vec<Arc<RadarGrid>>>>,
    timestamps: Rc<RefCell<Vec<String>>>,
}

use super::section::Section;

impl MapSection {
    pub fn new(tile_url: &str) -> Self {
        let section = Section::new(&tr("Precipitation radar"));
        let simple_map = shumate::SimpleMap::new();
        simple_map.set_show_zoom_buttons(true);
        simple_map.set_height_request(480);
        simple_map.set_vexpand(false);

        let viewport = simple_map.viewport().expect("viewport");

        // OSM base layer.
        let cache_dir = glib::user_cache_dir().join("regenschirm").join("tiles");
        let osm = OsmSource::new(tile_url.to_string(), cache_dir);
        let base = shumate::RasterRenderer::new_full(
            "osm", "OpenStreetMap", "© OpenStreetMap contributors",
            "https://www.openstreetmap.org/copyright",
            0, 19, TILE, shumate::MapProjection::Mercator, &osm,
        );
        simple_map.set_map_source(Some(&base));
        if let Some(scale) = simple_map.scale() {
            scale.set_unit(shumate::Unit::Metric);
        }

        // Radar overlay.
        let radar_grid: Arc<Mutex<Option<Arc<RadarGrid>>>> = Arc::new(Mutex::new(None));
        let radar_source = RadarSource::new(radar_grid.clone());
        let radar_renderer = shumate::RasterRenderer::new_full(
            "radar", "Radar", "", "", 0, 19, TILE, shumate::MapProjection::Mercator, &radar_source,
        );
        let radar_layer = shumate::MapLayer::new(&radar_renderer, &viewport);
        simple_map.add_overlay_layer(&radar_layer);

        // Wrap in a card so the map gets the same rounded corners as the other
        // sections; overflow hidden clips the tiles to the card radius.
        let map_card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        map_card.add_css_class("card");
        map_card.set_overflow(gtk::Overflow::Hidden);
        map_card.append(&simple_map);
        section.content.append(&map_card);

        // Playbar: play/pause, seek slider, current frame time.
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
        time_label.set_halign(gtk::Align::End);
        time_label.set_xalign(1.0);
        time_label.set_width_chars(14);

        let playbar = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        playbar.append(&play_btn);
        playbar.append(&slider);
        playbar.append(&time_label);
        section.content.append(&playbar);

        // Legend + coverage note.
        section.content.append(&legend());
        let note = gtk::Label::new(Some(&tr("Radar covers Germany and nearby areas only")));
        note.add_css_class("caption");
        note.add_css_class("dim-label");
        note.set_halign(gtk::Align::Start);
        note.set_wrap(true);
        section.content.append(&note);

        let grids: Rc<RefCell<Vec<Arc<RadarGrid>>>> = Rc::new(RefCell::new(Vec::new()));
        let timestamps: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>> = Rc::new(RefCell::new(None));
        let playing = Rc::new(Cell::new(false));
        let autoplay = Rc::new(Cell::new(false));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        {
            let this = Self {
                section: section.clone(), simple_map: simple_map.clone(), osm: osm.clone(),
                radar_grid: radar_grid.clone(),
                radar_layer: radar_layer.clone(), marker_layer: marker_layer.clone(),
                slider: slider.clone(), play_btn: play_btn.clone(), time_label: time_label.clone(),
                playing: playing.clone(), autoplay: autoplay.clone(), timer: timer.clone(),
                grids: grids.clone(), timestamps: timestamps.clone(),
            };
            slider.connect_value_changed({
                let this = this.clone();
                move |s| this.select_frame(s.value() as usize)
            });
            slider.connect_change_value({
                let this = this.clone();
                move |_, _, _| {
                    this.set_playing(false);
                    glib::Propagation::Proceed
                }
            });
            play_btn.connect_clicked({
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
            // Stop the playback timer when the window hides in the background.
            simple_map.connect_unmap({
                let this = this.clone();
                move |_| this.set_playing(false)
            });
        }

        Self {
            section, simple_map, osm, radar_grid, radar_layer, marker_layer,
            slider, play_btn, time_label, playing, autoplay, timer, grids, timestamps,
        }
    }

    /// Swap the base tiles for their darkened variant. The renderer is rebuilt
    /// because libshumate's in-memory tile cache has no public clear method.
    pub fn set_dark(&self, dark: bool) {
        if self.osm.is_dark() == dark { return; }
        self.osm.set_dark(dark);
        let base = shumate::RasterRenderer::new_full(
            "osm", "OpenStreetMap", "© OpenStreetMap contributors",
            "https://www.openstreetmap.org/copyright",
            0, 19, TILE, shumate::MapProjection::Mercator, &self.osm,
        );
        self.simple_map.set_map_source(Some(&base));
    }

    pub fn map_widget(&self) -> &shumate::SimpleMap { &self.simple_map }

    fn set_playing(&self, on: bool) {
        self.playing.set(on);
        self.play_btn.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play_btn.set_tooltip_text(Some(&tr(if on { "Pause" } else { "Play" })));
        if on {
            if self.timer.borrow().is_none() {
                let this = self.clone();
                let id = glib::timeout_add_local(Duration::from_millis(400), move || {
                    let n = this.grids.borrow().len();
                    if !this.playing.get() || !this.simple_map.is_mapped() || n == 0 {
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
        } else if !self.grids.borrow().is_empty() && !self.playing.get() {
            self.slider.set_value(0.0);
            self.set_playing(true);
        }
    }

    pub fn set_location(&self, lat: f64, lon: f64) {
        self.simple_map.map().unwrap().go_to_full(lat, lon, 8.0);
        let viewport = self.simple_map.viewport().unwrap();
        if let Some(old) = self.marker_layer.borrow_mut().take() {
            self.simple_map.remove_overlay_layer(&old);
        }
        let layer = shumate::MarkerLayer::new(&viewport);
        let marker = shumate::Marker::builder().latitude(lat).longitude(lon).build();
        layer.add_marker(&marker);
        self.simple_map.add_overlay_layer(&layer);
        *self.marker_layer.borrow_mut() = Some(layer);
    }

    /// frames: (timestamp, grid) pairs, already decoded on a worker thread.
    pub fn update(&self, frames: Vec<(String, RadarGrid)>) {
        let first = self.grids.borrow().is_empty();
        let grids: Vec<Arc<RadarGrid>> = frames.iter().map(|(_, g)| Arc::new(g.clone())).collect();
        let timestamps: Vec<String> = frames.iter().map(|(t, _)| t.clone()).collect();
        *self.grids.borrow_mut() = grids;
        *self.timestamps.borrow_mut() = timestamps;

        let n = self.grids.borrow().len();
        if n == 0 {
            self.set_playing(false);
            self.slider.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.time_label.set_text(&tr("No radar data"));
            *self.radar_grid.lock().unwrap() = None;
            self.radar_layer.refresh();
            self.section.show();
            return;
        }
        self.slider.set_range(0.0, (n - 1) as f64);
        self.slider.set_sensitive(true);
        self.play_btn.set_sensitive(true);

        // Select the frame closest to "now"; autoplay starts the loop at the
        // oldest frame so the first pass shows the full two hours.
        let now = chrono::Local::now();
        let idx = self.timestamps.borrow().iter().enumerate()
            .filter_map(|(i, t)| crate::api::parse_ts(t).map(|ts| (i, (ts - now.with_timezone(&ts.timezone())).num_seconds().abs())))
            .min_by_key(|(_, d)| *d)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let auto_start = first && self.autoplay.get();
        if !self.playing.get() {
            let start = if auto_start { 0 } else { idx };
            self.slider.set_value(start as f64);
            self.select_frame(start);
        }
        if auto_start {
            self.set_playing(true);
        }
        self.section.show();
    }

    fn select_frame(&self, idx: usize) {
        let grid = self.grids.borrow().get(idx).cloned();
        *self.radar_grid.lock().unwrap() = grid;
        self.radar_layer.refresh();
        if let Some(ts) = self.timestamps.borrow().get(idx).and_then(|t| crate::api::parse_ts(t)) {
            let now = chrono::Local::now().with_timezone(&ts.timezone());
            let mins = (ts - now).num_minutes();
            let rel = if mins.abs() < 3 { tr("now") }
                else if mins > 0 { tr_fmt("+{m} min", &[("m", &mins.to_string())]) }
                else { tr_fmt("−{m} min", &[("m", &(-mins).to_string())]) };
            self.time_label.set_text(&format!("{} · {}", ts.format("%H:%M"), rel));
        }
    }
}

fn legend() -> gtk::Widget {
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_max_children_per_line(6);
    flow.set_min_children_per_line(3);
    flow.set_column_spacing(10);
    flow.set_row_spacing(4);
    let items: [([u8; 3], &str); 6] = [
        ([0x99, 0xc1, 0xf1], "<0.5"),
        ([0x35, 0x84, 0xe4], "0.5–2"),
        ([0x33, 0xd1, 0x7a], "2–5"),
        ([0xf6, 0xd3, 0x2d], "5–10"),
        ([0xff, 0x78, 0x00], "10–20"),
        ([0xe0, 0x1b, 0x24], ">20"),
    ];
    for (c, label) in items {
        let item = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let swatch = gtk::DrawingArea::new();
        swatch.set_content_width(14);
        swatch.set_content_height(14);
        swatch.set_valign(gtk::Align::Center);
        let (r, g, b) = (c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0);
        swatch.set_draw_func(move |_a, cr, w, h| {
            cr.set_source_rgb(r, g, b);
            cr.rectangle(0.0, 0.0, w as f64, h as f64);
            cr.fill().ok();
        });
        let l = gtk::Label::new(Some(label));
        l.add_css_class("caption");
        item.append(&swatch);
        item.append(&l);
        flow.insert(&item, -1);
    }
    let caption = gtk::Label::new(Some("mm/h"));
    caption.add_css_class("caption");
    caption.add_css_class("dim-label");
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    b.append(&flow);
    b.append(&caption);
    b.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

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
