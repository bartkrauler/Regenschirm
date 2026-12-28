//! Weather map: OpenFreeMap vector base layer, radar precipitation overlay,
//! location marker and a time slider across the 25 radar frames (2 h back,
//! 2 h forecast).
//!
//! libshumate renders the base map; four Cairo `DrawingArea` overlays stacked
//! above it draw the satellite layer, radar frames, warning polygons and storm
//! cells in widget space. The two raster overlays (satellite and radar) cache
//! their rendered surfaces per viewport/frame so playback only repaints on
//! actual changes. Widget signals
//! whose closures capture `MapSection` are recorded in `handler_ids` and
//! disconnected by `dispose` on window destroy to break reference cycles.

use super::map_draw::{
    draw_compass, draw_storms, draw_warnings, layer_toggle, legend,
    model_legend, now_frame_index, schedule_warning_expiry, warning_popover,
};
use super::map_tiles::{
    load_style, placeholder_renderer, LutKey, MapLayerCache, RadarRenderCache, VectorTileSource,
};
use super::section::Section;
use crate::i18n::{tr, tr_fmt};
use crate::radar::{self, RadarFrameData};
use crate::settings::Settings;
use crate::storms::{self, StormData};
use crate::units::Units;
use crate::warning_map::WarningMap;
use glib::prelude::*;
use shumate::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const DEFAULT_ZOOM: f64 = 7.0;

// ---------------- Section ----------------

#[derive(Clone)]
pub struct MapSection {
    pub section: Section,
    map: shumate::Map,
    viewport: shumate::Viewport,
    tile_source: VectorTileSource,
    base_layer: shumate::MapLayer,
    radar_area: gtk::DrawingArea,
    radar_cache: Rc<RefCell<RadarRenderCache>>,
    map_layer_area: gtk::DrawingArea,
    map_layer: Rc<RefCell<Option<radar::RadarOverlayImage>>>,
    map_layer_gen: Rc<Cell<u64>>,
    map_layer_loading: Rc<Cell<bool>>,
    map_layer_cache: Rc<RefCell<MapLayerCache>>,
    layer_list_box: gtk::Box,
    layer_buttons: Rc<RefCell<Vec<(String, gtk::ToggleButton)>>>,
    layer_updating: Rc<Cell<bool>>,
    selected_layer: Rc<RefCell<Option<String>>>,
    current_overlay_key: Rc<RefCell<Option<String>>>,
    slot_overlays: Rc<RefCell<HashMap<String, radar::RadarOverlayImage>>>,
    timeline: Rc<RefCell<Vec<regenschirm_core::map_layers::TimelineSlot>>>,
    layer_btn: gtk::MenuButton,
    map_layer_credit: gtk::Label,
    settings: Settings,
    current_frame: Rc<Cell<Option<usize>>>,
    data_gen: Rc<Cell<u64>>,
    warnings_area: gtk::DrawingArea,
    storm_area: gtk::DrawingArea,
    rain_toggle: gtk::ToggleButton,
    storm_toggle: gtk::ToggleButton,
    warn_toggle: gtk::ToggleButton,
    playbar: gtk::Widget,
    legend_intensity: gtk::Widget,
    legend_model: gtk::Box,
    legend_storm: gtk::Widget,
    legend_area: gtk::Widget,
    legend_warn: gtk::Widget,
    coverage_note: gtk::Widget,
    quota_note: gtk::Label,
    storms: Rc<RefCell<StormData>>,
    warnings: Rc<RefCell<WarningMap>>,
    warning_expiry_timer: Rc<RefCell<Option<glib::SourceId>>>,
    storm_bucket: Rc<Cell<Option<i64>>>,
    radar_available: Rc<Cell<bool>>,
    marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>>,
    slider: gtk::Scale,
    play_btn: gtk::Button,
    time_btn: gtk::Button,
    time_label: gtk::Label,
    playing: Rc<Cell<bool>>,
    autoplay: Rc<Cell<bool>>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
    grids: Rc<RefCell<Vec<RadarFrameData>>>,
    timestamps: Rc<RefCell<Vec<String>>>,
    /// The user moved the frame slider by hand: keep that frame across updates.
    user_frame: Rc<Cell<bool>>,
    units: Units,
    /// Signal handlers whose closures capture `MapSection`; disposed on destroy.
    handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>>,
    /// Last successful dark-style request; `None` allows a retry on the next call.
    dark: Rc<Cell<Option<bool>>>,
    /// Generation counter that drops late async basemap style results.
    style_gen: Rc<Cell<u64>>,
    cache_dir: PathBuf,
    location: Rc<Cell<Option<(f64, f64)>>>,
    recenter_btn: gtk::Button,
}

impl MapSection {
    pub fn new(settings: &Settings, units: Units) -> Self {
        let section = Section::new(&tr("Precipitation radar"));
        let map = shumate::Map::new();
        map.set_height_request(480);
        map.set_vexpand(false);

        let viewport = map.viewport().expect("viewport");

        // OpenFreeMap vector base layer. The real style is loaded asynchronously
        // below; a one-layer placeholder guarantees a backend and the right tile
        // size from the first frame.
        let cache_dir = glib::user_cache_dir().join("regenschirm").join("tiles");
        let tile_source = VectorTileSource::new(String::new(), cache_dir.clone());
        let base = placeholder_renderer(false, &tile_source).expect("placeholder style");
        viewport.set_reference_map_source(Some(&base));
        let base_layer = shumate::MapLayer::new(&base, &viewport);
        map.add_layer(&base_layer);

        let dark: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
        let style_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let location: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));

        let grids: Rc<RefCell<Vec<RadarFrameData>>> = Rc::new(RefCell::new(Vec::new()));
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
                let (lat, lon, zoom, rot) = (vp.latitude(), vp.longitude(), vp.zoom_level(), vp.rotation());
                let tile_size = vp.reference_map_source()
                    .map(|source| source.tile_size() as f64)
                    .unwrap_or(512.0);
                let key = (
                    idx, data_gen.get(), w as u32, h as u32,
                    lat.to_bits(), lon.to_bits(), zoom.to_bits(),
                    rot.to_bits(), tile_size.to_bits(),
                );
                // Finished Mercator overlay (SMHI/NWS/ECCC): paint directly,
                // cached per frame and viewport. The image is borrowed, never
                // cloned; PNG frames arrive already decoded from the fetch worker.
                let paint_overlay = |cr: &gtk::cairo::Context, img: &radar::RadarOverlayImage| {
                    let mut cache = cache.borrow_mut();
                    if cache.overlay_key != Some(key) {
                        let Ok(stride) = gtk::cairo::Format::ARgb32.stride_for_width(w as u32) else { return; };
                        let mut buf = vec![0u8; stride as usize * h as usize];
                        radar::paint_overlay_argb32(
                            img, &mut buf, stride as usize, w as usize, h as usize,
                            lat, lon, zoom, rot, tile_size,
                        );
                        let Ok(surface) = gtk::cairo::ImageSurface::create_for_data(
                            buf, gtk::cairo::Format::ARgb32, w, h, stride,
                        ) else { return; };
                        cache.overlay_surface = Some(surface);
                        cache.overlay_key = Some(key);
                        cache.surface = None;
                        cache.surface_key = None;
                    }
                    if let Some(surface) = cache.overlay_surface.as_ref() {
                        let _ = cr.set_source_surface(surface, 0.0, 0.0);
                        cr.source().set_filter(gtk::cairo::Filter::Nearest);
                        let _ = cr.paint();
                    }
                };
                let grid = match grids_ref.get(idx) {
                    Some(RadarFrameData::Overlay(img)) => {
                        paint_overlay(cr, img);
                        return;
                    }
                    Some(RadarFrameData::Png { bytes, north, south, west, east, dim }) => {
                        // Legacy fallback: decode only on a viewport cache miss.
                        if cache.borrow().overlay_key == Some(key) {
                            let cache = cache.borrow();
                            if let Some(surface) = cache.overlay_surface.as_ref() {
                                let _ = cr.set_source_surface(surface, 0.0, 0.0);
                                cr.source().set_filter(gtk::cairo::Filter::Nearest);
                                let _ = cr.paint();
                            }
                            return;
                        }
                        if let Some(img) = radar::overlay_from_png(bytes, *north, *south, *west, *east, *dim) {
                            paint_overlay(cr, &img);
                        }
                        return;
                    }
                    Some(RadarFrameData::Grid(grid)) => grid,
                    None => return,
                };
                let key = LutKey {
                    w, h,
                    lat: lat.to_bits(), lon: lon.to_bits(), zoom: zoom.to_bits(), rot: rot.to_bits(),
                    tile_size: tile_size.to_bits(),
                    top: grid.top, left: grid.left, grid_w: grid.width, grid_h: grid.height,
                };
                let mut cache = cache.borrow_mut();
                if cache.lut_key != Some(key) {
                    cache.lut = Some(radar::ViewportLut::build(
                        grid, w as usize, h as usize, lat, lon, zoom, rot, tile_size,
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

        // Optional provider raster layer (DWD satellite): its own DrawingArea
        // below the radar so turning radar off keeps the layer visible.
        let map_layer: Rc<RefCell<Option<radar::RadarOverlayImage>>> = Rc::new(RefCell::new(None));
        let map_layer_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let map_layer_loading: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let map_layer_cache: Rc<RefCell<MapLayerCache>> = Rc::new(RefCell::new(MapLayerCache::default()));
        let map_layer_area = gtk::DrawingArea::new();
        map_layer_area.set_hexpand(true);
        map_layer_area.set_vexpand(true);
        map_layer_area.set_can_target(false);
        map_layer_area.set_can_focus(false);
        map_layer_area.set_visible(false);
        {
            let vp = viewport.clone();
            let image = map_layer.clone();
            let layer_gen = map_layer_gen.clone();
            let cache = map_layer_cache.clone();
            map_layer_area.set_draw_func(move |_area, cr, w, h| {
                if w <= 0 || h <= 0 { return; }
                let (lat, lon, zoom, rot) = (vp.latitude(), vp.longitude(), vp.zoom_level(), vp.rotation());
                let tile_size = vp.reference_map_source()
                    .map(|source| source.tile_size() as f64)
                    .unwrap_or(512.0);
                let key = (
                    layer_gen.get(), w as u32, h as u32,
                    lat.to_bits(), lon.to_bits(), zoom.to_bits(),
                    rot.to_bits(), tile_size.to_bits(),
                );
                let mut cache = cache.borrow_mut();
                if cache.key != Some(key) {
                    // Clone the decoded overlay only on a cache miss.
                    let Some(img) = image.borrow().clone() else { return; };
                    let Ok(stride) = gtk::cairo::Format::ARgb32.stride_for_width(w as u32) else { return; };
                    let mut buf = vec![0u8; stride as usize * h as usize];
                    radar::paint_overlay_argb32(
                        &img, &mut buf, stride as usize, w as usize, h as usize,
                        lat, lon, zoom, rot, tile_size,
                    );
                    let Ok(surface) = gtk::cairo::ImageSurface::create_for_data(
                        buf, gtk::cairo::Format::ARgb32, w, h, stride,
                    ) else { return; };
                    cache.surface = Some(surface);
                    cache.key = Some(key);
                }
                if let Some(surface) = cache.surface.as_ref() {
                    let _ = cr.set_source_surface(surface, 0.0, 0.0);
                    cr.source().set_filter(gtk::cairo::Filter::Nearest);
                    let _ = cr.paint_with_alpha(0.85);
                }
            });
        }

        // Vector overlays split into two areas so static DWD warning polygons do
        // not re-tessellate on every 400 ms radar tick.
        let storms: Rc<RefCell<StormData>> = Rc::new(RefCell::new(StormData::default()));
        let warnings: Rc<RefCell<WarningMap>> = Rc::new(RefCell::new(WarningMap::default()));
        let show_warnings = Rc::new(Cell::new(settings.boolean("map-show-warnings")));
        let storm_bucket: Rc<Cell<Option<i64>>> = Rc::new(Cell::new(None));
        let radar_available: Rc<Cell<bool>> = Rc::new(Cell::new(false));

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
            let radar_available = radar_available.clone();
            storm_area.set_draw_func(move |area, cr, w, h| {
                draw_storms(
                    area, cr, w, h, &vp, &storms.borrow(), bucket.get(),
                    radar_available.get(),
                );
            });
        }

        let viewport_changed_id = viewport.connect_changed({
            let radar_area = radar_area.clone();
            let map_layer_area = map_layer_area.clone();
            let warnings_area = warnings_area.clone();
            let storm_area = storm_area.clone();
            let storms = storms.clone();
            move |vp| {
                let _ = vp;
                if radar_area.is_visible() { radar_area.queue_draw(); }
                if map_layer_area.is_visible() { map_layer_area.queue_draw(); }
                if warnings_area.is_visible() { warnings_area.queue_draw(); }
                if storm_area.is_visible() && !storms.borrow().is_empty() { storm_area.queue_draw(); }
            }
        });

        let map_overlay = gtk::Overlay::new();
        map_overlay.set_child(Some(&map));
        map_overlay.add_overlay(&map_layer_area);
        map_overlay.set_measure_overlay(&map_layer_area, false);
        map_overlay.add_overlay(&radar_area);
        map_overlay.set_measure_overlay(&radar_area, false);
        map_overlay.add_overlay(&warnings_area);
        map_overlay.set_measure_overlay(&warnings_area, false);
        map_overlay.add_overlay(&storm_area);
        map_overlay.set_measure_overlay(&storm_area, false);

        // Layer button floats bottom-left above the map and opens a native
        // popover with the available layer toggles.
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

        let layer_list_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        layer_list_box.set_visible(false);
        let layer_buttons: Rc<RefCell<Vec<(String, gtk::ToggleButton)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let layer_updating = Rc::new(Cell::new(false));
        let selected_layer: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let current_overlay_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let slot_overlays: Rc<RefCell<HashMap<String, radar::RadarOverlayImage>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let timeline: Rc<RefCell<Vec<regenschirm_core::map_layers::TimelineSlot>>> =
            Rc::new(RefCell::new(Vec::new()));

        let layer_popover_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        layer_popover_box.set_margin_top(6);
        layer_popover_box.set_margin_bottom(6);
        layer_popover_box.set_margin_start(6);
        layer_popover_box.set_margin_end(6);
        layer_popover_box.append(&rain_toggle);
        layer_popover_box.append(&storm_toggle);
        layer_popover_box.append(&warn_toggle);
        layer_popover_box.append(&layer_list_box);

        let layer_popover = gtk::Popover::new();
        layer_popover.set_has_arrow(true);
        layer_popover.set_child(Some(&layer_popover_box));

        let layer_btn = gtk::MenuButton::new();
        layer_btn.set_icon_name("layers-symbolic");
        layer_btn.add_css_class("osd");
        layer_btn.add_css_class("circular");
        // MenuButton sets the popover direction from its arrow direction.
        layer_btn.set_direction(gtk::ArrowType::Up);
        layer_btn.set_popover(Some(&layer_popover));
        let layer_label = tr("Map layers");
        layer_btn.set_tooltip_text(Some(&layer_label));
        layer_btn.update_property(&[gtk::accessible::Property::Label(&layer_label)]);
        layer_btn.set_halign(gtk::Align::Start);
        layer_btn.set_valign(gtk::Align::End);
        layer_btn.set_margin_start(12);
        layer_btn.set_margin_bottom(12);
        map_overlay.add_overlay(&layer_btn);
        map_overlay.set_measure_overlay(&layer_btn, false);

        // Map controls sit above the radar/warning overlays so rain never tints them.

        // Permanent compass, top-right: it also resets north when clicked.
        let compass_area = gtk::DrawingArea::new();
        compass_area.set_content_width(20);
        compass_area.set_content_height(20);
        compass_area.set_can_target(false);
        compass_area.set_can_focus(false);
        {
            let vp = viewport.clone();
            compass_area.set_draw_func(move |area, cr, w, h| {
                draw_compass(area, cr, w, h, vp.rotation());
            });
        }
        let compass = gtk::Button::new();
        compass.add_css_class("osd");
        compass.add_css_class("circular");
        let compass_label = tr("Reset north");
        compass.set_tooltip_text(Some(&compass_label));
        compass.update_property(&[gtk::accessible::Property::Label(&compass_label)]);
        compass.set_child(Some(&compass_area));
        compass.set_halign(gtk::Align::End);
        compass.set_valign(gtk::Align::Start);
        compass.set_margin_end(12);
        compass.set_margin_top(12);
        compass.connect_clicked({
            let vp = viewport.clone();
            move |_| vp.set_rotation(0.0)
        });
        map_overlay.add_overlay(&compass);
        map_overlay.set_measure_overlay(&compass, false);

        // Recenter, bottom-right: jumps to the active place at the default zoom.
        let recenter_btn = gtk::Button::from_icon_name("find-location-symbolic");
        recenter_btn.add_css_class("osd");
        recenter_btn.add_css_class("circular");
        let recenter_label = tr("Center on location");
        recenter_btn.set_tooltip_text(Some(&recenter_label));
        recenter_btn.update_property(&[gtk::accessible::Property::Label(&recenter_label)]);
        recenter_btn.set_halign(gtk::Align::End);
        recenter_btn.set_valign(gtk::Align::End);
        recenter_btn.set_margin_end(12);
        recenter_btn.set_margin_bottom(12);
        recenter_btn.set_sensitive(false);
        recenter_btn.connect_clicked({
            let map = map.clone();
            let location = location.clone();
            move |_| {
                if let Some((lat, lon)) = location.get() {
                    map.go_to_full(lat, lon, DEFAULT_ZOOM);
                }
            }
        });
        map_overlay.add_overlay(&recenter_btn);
        map_overlay.set_measure_overlay(&recenter_btn, false);

        let scale = shumate::Scale::new(Some(&viewport));
        scale.set_unit(shumate::Unit::Metric);
        scale.set_halign(gtk::Align::Start);
        scale.set_valign(gtk::Align::Start);
        scale.set_margin_start(12);
        scale.set_margin_top(12);
        map_overlay.add_overlay(&scale);
        map_overlay.set_measure_overlay(&scale, false);

        let map_layer_credit = gtk::Label::new(Some(&format!(
            "{} · {}", tr("Satellite"), regenschirm_core::map_layers::SATELLITE.attribution,
        )));
        map_layer_credit.add_css_class("caption");
        map_layer_credit.add_css_class("dim-label");
        map_layer_credit.set_can_target(false);
        map_layer_credit.set_halign(gtk::Align::Center);
        map_layer_credit.set_valign(gtk::Align::End);
        map_layer_credit.set_margin_bottom(12);
        map_layer_credit.set_visible(false);
        map_overlay.add_overlay(&map_layer_credit);
        map_overlay.set_measure_overlay(&map_layer_credit, false);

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
                    let Some(hit) = guard.hit_test_at(lat, lon, chrono::Utc::now()) else { return };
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
        time_label.set_xalign(0.5);

        // The time pill doubles as "jump to now and stop playback".
        let time_btn = gtk::Button::new();
        time_btn.add_css_class("map-time");
        time_btn.set_halign(gtk::Align::End);
        time_btn.set_sensitive(false);
        let time_tip = tr("Jump to now");
        time_btn.set_tooltip_text(Some(&time_tip));
        time_btn.update_property(&[gtk::accessible::Property::Description(&time_tip)]);
        time_btn.set_child(Some(&time_label));

        let playbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        playbar.add_css_class("map-playbar");
        playbar.append(&play_btn);
        playbar.append(&slider);
        playbar.append(&time_btn);
        let playbar_wrap = gtk::Box::new(gtk::Orientation::Vertical, 0);
        playbar_wrap.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        playbar_wrap.append(&playbar);
        map_card.append(&playbar_wrap);

        // Legend + coverage note.
        let legend = legend(units.comma);
        legend.storm.set_visible(true);
        legend.area.set_visible(true);
        legend.warn.set_visible(show_warnings.get());
        let legend_storm = legend.storm.clone();
        let legend_area = legend.area.clone();
        let legend_warn = legend.warn.clone();
        let legend_intensity = legend.intensity.clone();
        section.content.append(&legend.root);
        let legend_model = gtk::Box::new(gtk::Orientation::Vertical, 6);
        legend_model.set_visible(false);
        section.content.append(&legend_model);
        storm_toggle.connect_toggled({
            let bolt = legend.storm.clone();
            let area = legend.area.clone();
            let storms = storms.clone();
            move |b| {
                bolt.set_visible(b.is_active());
                // DMI/FMI carry strike points only; no area legend there.
                area.set_visible(b.is_active() && storms.borrow().has_areas());
            }
        });
        warn_toggle.connect_toggled({
            let warn = legend.warn.clone();
            move |b| warn.set_visible(b.is_active())
        });
        let note = gtk::Label::new(Some(&tr("Radar coverage depends on the national weather service")));
        note.add_css_class("caption");
        note.add_css_class("dim-label");
        note.set_halign(gtk::Align::Start);
        note.set_wrap(true);
        section.content.append(&note);
        let coverage_note: gtk::Widget = note.clone().upcast();
        let quota_note = gtk::Label::new(None::<&str>);
        quota_note.add_css_class("caption");
        quota_note.add_css_class("dim-label");
        quota_note.set_halign(gtk::Align::Start);
        quota_note.set_wrap(true);
        quota_note.set_visible(false);
        section.content.append(&quota_note);
        let attribution = gtk::Label::new(Some("OpenFreeMap · © OpenMapTiles · Data from OpenStreetMap"));
        attribution.add_css_class("caption");
        attribution.add_css_class("dim-label");
        attribution.set_halign(gtk::Align::Start);
        attribution.set_wrap(true);
        section.content.append(&attribution);

        let marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>> = Rc::new(RefCell::new(None));
        let warning_expiry_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let playing = Rc::new(Cell::new(false));
        let autoplay = Rc::new(Cell::new(false));
        let user_frame = Rc::new(Cell::new(false));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>> =
            Rc::new(RefCell::new(Vec::new()));

        {
            let this = Self {
                section: section.clone(), map: map.clone(), viewport: viewport.clone(),
                tile_source: tile_source.clone(), base_layer: base_layer.clone(),
                radar_area: radar_area.clone(), radar_cache: radar_cache.clone(),
                map_layer_area: map_layer_area.clone(),
                map_layer: map_layer.clone(), map_layer_gen: map_layer_gen.clone(),
                map_layer_loading: map_layer_loading.clone(),
                map_layer_cache: map_layer_cache.clone(),
                layer_list_box: layer_list_box.clone(),
                layer_buttons: layer_buttons.clone(),
                layer_updating: layer_updating.clone(),
                selected_layer: selected_layer.clone(),
                current_overlay_key: current_overlay_key.clone(),
                slot_overlays: slot_overlays.clone(),
                timeline: timeline.clone(),
                layer_btn: layer_btn.clone(),
                map_layer_credit: map_layer_credit.clone(),
                settings: settings.clone(),
                current_frame: current_frame.clone(), data_gen: data_gen.clone(),
                warnings_area: warnings_area.clone(), storm_area: storm_area.clone(),
                rain_toggle: rain_toggle.clone(),
                storm_toggle: storm_toggle.clone(), warn_toggle: warn_toggle.clone(),
                playbar: playbar_wrap.clone().upcast(),
                legend_intensity: legend_intensity.clone(),
                legend_model: legend_model.clone(),
                legend_storm: legend_storm.clone(), legend_area: legend_area.clone(),
                legend_warn: legend_warn.clone(), coverage_note: coverage_note.clone(), quota_note: quota_note.clone(),
                storms: storms.clone(), warnings: warnings.clone(),
                warning_expiry_timer: warning_expiry_timer.clone(),
                storm_bucket: storm_bucket.clone(),
                radar_available: radar_available.clone(),
                marker_layer: marker_layer.clone(),
                slider: slider.clone(), play_btn: play_btn.clone(),
                time_btn: time_btn.clone(), time_label: time_label.clone(),
                playing: playing.clone(), autoplay: autoplay.clone(), timer: timer.clone(),
                user_frame: user_frame.clone(),
                grids: grids.clone(), timestamps: timestamps.clone(), units,
                handler_ids: handler_ids.clone(),
                dark: dark.clone(), style_gen: style_gen.clone(), cache_dir: cache_dir.clone(),
                location: location.clone(), recenter_btn: recenter_btn.clone(),
            };
            let id = viewport.connect_rotation_notify({
                let area = compass_area.clone();
                move |_| area.queue_draw()
            });
            handler_ids.borrow_mut().push((viewport.clone().upcast(), id));
            let id = slider.connect_value_changed({
                let this = this.clone();
                move |s| this.select_frame(s.value() as usize)
            });
            handler_ids.borrow_mut().push((slider.clone().upcast(), id));
            let id = slider.connect_change_value({
                let this = this.clone();
                move |_, _, _| {
                    // A hand-picked frame must survive the next data update.
                    this.user_frame.set(true);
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
                        let n = this.timeline.borrow().len();
                        if n > 0 && this.slider.value() as usize + 1 >= n {
                            this.slider.set_value(0.0);
                        }
                        this.set_playing(true);
                    }
                }
            });
            handler_ids.borrow_mut().push((play_btn.clone().upcast(), id));
            let id = time_btn.connect_clicked({
                let this = this.clone();
                move |_| this.jump_to_now()
            });
            handler_ids.borrow_mut().push((time_btn.clone().upcast(), id));
            // Stop the playback timer when the window hides in the background.
            let id = map.connect_unmap({
                let this = this.clone();
                move |_| this.set_playing(false)
            });
            handler_ids.borrow_mut().push((map.clone().upcast(), id));
            handler_ids.borrow_mut().push((viewport.clone().upcast(), viewport_changed_id));
        }

        let section = Self {
            section, map, viewport, tile_source, base_layer,
            radar_area, radar_cache, current_frame, data_gen,
            map_layer_area, map_layer, map_layer_gen, map_layer_loading, map_layer_cache,
            layer_list_box, layer_buttons, layer_updating, selected_layer,
            current_overlay_key, slot_overlays, timeline,
            layer_btn, map_layer_credit, settings: settings.clone(),
            warnings_area, storm_area, rain_toggle, storm_toggle, warn_toggle,
            playbar: playbar_wrap.clone().upcast(),
            legend_intensity, legend_model, legend_storm, legend_area,
            legend_warn, coverage_note, quota_note,
            storms, warnings, warning_expiry_timer, storm_bucket, radar_available, marker_layer,
            slider, play_btn, time_btn, time_label, playing, autoplay, timer, grids, timestamps, units,
            user_frame,
            handler_ids, dark, style_gen, cache_dir, location, recenter_btn,
        };
        section
    }

    /// Break the signal cycles and drop radar state when the window closes.
    pub fn dispose(&self) {
        self.style_gen.set(self.style_gen.get().wrapping_add(1));
        for (object, id) in self.handler_ids.borrow_mut().drain(..) {
            object.disconnect(id);
        }
        if let Some(id) = self.timer.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.warning_expiry_timer.borrow_mut().take() {
            id.remove();
        }
        self.current_frame.set(None);
        self.radar_cache.borrow_mut().clear();
        self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
        self.map_layer.borrow_mut().take();
        self.map_layer_loading.set(false);
        self.map_layer_cache.borrow_mut().clear();
        self.slot_overlays.borrow_mut().clear();
        self.timeline.borrow_mut().clear();
        self.current_overlay_key.borrow_mut().take();
        self.grids.borrow_mut().clear();
        self.timestamps.borrow_mut().clear();
    }

    fn current_layer(&self, id: &str) -> Option<regenschirm_core::map_layers::MapLayer> {
        let (lat, lon) = self.location.get()?;
        regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .copied()
            .find(|layer| layer.id == id)
    }

    fn update_model_legend(&self) {
        while let Some(child) = self.legend_model.first_child() {
            self.legend_model.remove(&child);
        }
        let layer = self
            .selected_layer
            .borrow()
            .as_deref()
            .and_then(|id| self.current_layer(id));
        let slot = self
            .timeline
            .borrow()
            .get(self.slider.value() as usize)
            .cloned();
        let show_model = match (&layer, &slot) {
            (Some(l), _) if !l.supports_time => true,
            (Some(_), Some(slot)) => slot.is_model,
            _ => false,
        };
        let model_slot_active = show_model
            && layer.as_ref().map(|l| l.supports_time).unwrap_or(false);
        if show_model {
            if let Some(layer) = layer {
                self.legend_model
                    .append(&model_legend(&layer, self.units.comma));
            }
        }
        self.legend_model.set_visible(show_model);
        self.legend_intensity
            .set_visible(self.radar_available.get() && !model_slot_active);
    }

    fn add_layer_button(&self, layer: regenschirm_core::map_layers::MapLayer) {
        let title = tr(layer.title_key);
        let unit = layer.legend.unit.trim();
        let label = if unit.is_empty() {
            title.clone()
        } else {
            format!("{title} · {unit}")
        };
        let credit = format!("{title} · {}", layer.attribution);
        let icon = match layer.kind {
            regenschirm_core::map_layers::MapLayerKind::Wind => "weather-windy-symbolic",
            regenschirm_core::map_layers::MapLayerKind::Precipitation => "weather-showers-symbolic",
            _ => "weather-clear-symbolic",
        };
        let button = layer_toggle(icon, &label, false);
        button.set_tooltip_text(Some(&credit));
        button.update_property(&[gtk::accessible::Property::Label(&credit)]);
        let this = self.clone();
        let id = layer.id.to_string();
        button.connect_toggled(move |b| {
            if this.layer_updating.get() {
                return;
            }
            if b.is_active() {
                this.select_map_layer(&id);
            } else if this.selected_layer.borrow().as_deref() == Some(id.as_str()) {
                this.clear_map_layer();
            }
        });
        self.layer_list_box.append(&button);
        self.layer_buttons
            .borrow_mut()
            .push((layer.id.to_string(), button));
    }

    /// Rebuild the provider's model-layer buttons; called on location changes.
    fn rebuild_layer_buttons(&self, lat: f64, lon: f64) {
        while let Some(child) = self.layer_list_box.first_child() {
            self.layer_list_box.remove(&child);
        }
        self.layer_buttons.borrow_mut().clear();
        *self.selected_layer.borrow_mut() = None;
        *self.current_overlay_key.borrow_mut() = None;
        self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
        self.map_layer.borrow_mut().take();
        self.map_layer_loading.set(false);
        self.map_layer_cache.borrow_mut().clear();
        self.slot_overlays.borrow_mut().clear();
        self.map_layer_area.set_visible(false);
        self.map_layer_credit.set_visible(false);
        let layers = regenschirm_core::map_layers::layers(lat, lon);
        if layers.is_empty() {
            self.layer_list_box.set_visible(false);
            self.update_model_legend();
            return;
        }
        self.layer_list_box.set_visible(true);
        for layer in layers.iter().copied().filter(|l| !l.supports_time) {
            self.add_layer_button(layer);
        }
        let timed: Vec<_> = layers.iter().copied().filter(|l| l.supports_time).collect();
        if !timed.is_empty() {
            let heading = gtk::Label::new(Some(&tr("Model forecast")));
            heading.add_css_class("caption");
            heading.add_css_class("dim-label");
            heading.set_xalign(0.0);
            heading.set_margin_top(4);
            self.layer_list_box.append(&heading);
            for layer in timed {
                self.add_layer_button(layer);
            }
        }
        self.update_model_legend();
    }

    fn select_map_layer(&self, id: &str) {
        let Some(layer) = self.current_layer(id) else { return; };
        let previous_ts = self
            .timeline
            .borrow()
            .get(self.slider.value() as usize)
            .map(|slot| slot.timestamp.clone());
        self.layer_updating.set(true);
        for (other_id, button) in self.layer_buttons.borrow().iter() {
            if other_id != id && button.is_active() {
                button.set_active(false);
            }
        }
        self.layer_updating.set(false);
        *self.selected_layer.borrow_mut() = Some(id.to_string());
        let title = tr(layer.title_key);
        self.map_layer_credit
            .set_text(&format!("{title} · {}", layer.attribution));
        self.map_layer_credit.set_visible(true);
        self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
        self.map_layer.borrow_mut().take();
        self.map_layer_loading.set(false);
        self.map_layer_cache.borrow_mut().clear();
        *self.current_overlay_key.borrow_mut() = None;
        self.rebuild_timeline();
        if layer.supports_time && layer.max_hours > 0 {
            self.set_playing(false);
            self.user_frame.set(true);
            let model_ts = {
                let timeline = self.timeline.borrow();
                regenschirm_core::map_layers::first_model_index(&timeline)
                    .map(|idx| timeline[idx].timestamp.clone())
            };
            self.apply_timeline(model_ts.as_deref(), model_ts.is_none());
        } else {
            self.apply_timeline(previous_ts.as_deref(), previous_ts.is_none());
        }
        self.update_model_legend();
    }

    fn clear_map_layer(&self) {
        self.layer_updating.set(true);
        for (_, button) in self.layer_buttons.borrow().iter() {
            if button.is_active() {
                button.set_active(false);
            }
        }
        self.layer_updating.set(false);
        *self.selected_layer.borrow_mut() = None;
        *self.current_overlay_key.borrow_mut() = None;
        self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
        self.map_layer.borrow_mut().take();
        self.map_layer_loading.set(false);
        self.map_layer_cache.borrow_mut().clear();
        self.map_layer_area.set_visible(false);
        self.map_layer_credit.set_visible(false);
        let previous_slot = self
            .timeline
            .borrow()
            .get(self.slider.value() as usize)
            .cloned();
        self.rebuild_timeline();
        let follow_now = previous_slot
            .as_ref()
            .map(|slot| slot.is_model)
            .unwrap_or(true);
        self.apply_timeline(
            previous_slot.as_ref().map(|slot| slot.timestamp.as_str()),
            follow_now,
        );
        self.update_model_legend();
    }

    fn rebuild_timeline(&self) {
        let radar = self.timestamps.borrow().clone();
        let selected = self.selected_layer.borrow().clone();
        let slots = match selected.as_deref().and_then(|id| self.current_layer(id)) {
            Some(layer) if layer.supports_time && layer.max_hours > 0 => {
                regenschirm_core::map_layers::unified_timeline(&radar, &layer, chrono::Utc::now())
            }
            _ => radar
                .into_iter()
                .map(|timestamp| regenschirm_core::map_layers::TimelineSlot {
                    timestamp,
                    is_model: false,
                })
                .collect(),
        };
        *self.timeline.borrow_mut() = slots;
    }

    fn apply_timeline(&self, preferred: Option<&str>, follow_now: bool) {
        let len = self.timeline.borrow().len();
        if len == 0 {
            self.slider.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.time_btn.set_sensitive(false);
            self.time_label.set_text(&tr("No radar data"));
            self.current_frame.set(None);
            self.radar_area.queue_draw();
            return;
        }
        let start = preferred
            .and_then(|ts| {
                self.timeline
                    .borrow()
                    .iter()
                    .position(|slot| slot.timestamp == ts)
            })
            .unwrap_or_else(|| {
                if follow_now {
                    let stamps: Vec<String> = self
                        .timeline
                        .borrow()
                        .iter()
                        .map(|slot| slot.timestamp.clone())
                        .collect();
                    now_frame_index(&stamps, chrono::Utc::now()).unwrap_or(0)
                } else {
                    (self.slider.value() as usize).min(len - 1)
                }
            });
        if len > 1 {
            self.slider.set_range(0.0, (len - 1) as f64);
        }
        self.slider.set_sensitive(len > 1);
        self.play_btn.set_sensitive(len > 1);
        self.time_btn.set_sensitive(true);
        if len == 1 {
            self.set_playing(false);
        }
        if self.slider.value() as usize == start {
            self.select_frame(start);
        } else {
            self.slider.set_value(start as f64);
        }
    }

    /// Fetch one raster layer for an optional ISO time; cached per layer/time.
    fn fetch_map_layer_at(&self, id: &str, time_iso: Option<String>) {
        let Some((lat, lon)) = self.location.get() else { return; };
        let key = format!("{id}|{}", time_iso.as_deref().unwrap_or(""));
        if self.current_overlay_key.borrow().as_deref() == Some(key.as_str())
            && self.map_layer.borrow().is_some()
        {
            return;
        }
        if let Some(img) = self.slot_overlays.borrow().get(&key).cloned() {
            self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
            *self.map_layer.borrow_mut() = Some(img);
            *self.current_overlay_key.borrow_mut() = Some(key);
            self.map_layer_loading.set(false);
            self.map_layer_area.queue_draw();
            return;
        }
        let radius = regenschirm_core::map_layers::fetch_radius_m(
            regenschirm_core::settings::radar_radius_m(
                &self.settings.string("radar-coverage"),
            ) as f64,
        );
        let generation = self.map_layer_gen.get().wrapping_add(1);
        self.map_layer_gen.set(generation);
        // Keep the previous image visible while the next slot loads; only a
        // layer/place change clears it, avoiding flicker during playback.
        self.map_layer_loading.set(true);
        let image = self.map_layer.clone();
        let layer_gen = self.map_layer_gen.clone();
        let loading = self.map_layer_loading.clone();
        let cache = self.map_layer_cache.clone();
        let overlays = self.slot_overlays.clone();
        let current_key = self.current_overlay_key.clone();
        let area = self.map_layer_area.clone();
        let id_owned = id.to_string();
        glib::MainContext::default().spawn_local(async move {
            let time_for_fetch = time_iso.clone();
            let id_for_fetch = id_owned.clone();
            let result = gio::spawn_blocking(move || {
                regenschirm_core::map_layers::fetch_at(
                    &id_for_fetch,
                    lat,
                    lon,
                    radius,
                    time_for_fetch.as_deref(),
                )
            })
            .await;
            if layer_gen.get() != generation {
                return;
            }
            match result {
                Ok(Ok(loaded)) => {
                    match radar::overlay_from_png(
                        &loaded.png,
                        loaded.north,
                        loaded.south,
                        loaded.west,
                        loaded.east,
                        false,
                    ) {
                        Some(overlay) => {
                            {
                                let mut map = overlays.borrow_mut();
                                if map.len() >= 24 && !map.contains_key(&key) {
                                    if let Some(old) = map.keys().next().cloned() {
                                        map.remove(&old);
                                    }
                                }
                                map.insert(key.clone(), overlay.clone());
                            }
                            *image.borrow_mut() = Some(overlay);
                            *current_key.borrow_mut() = Some(key);
                            cache.borrow_mut().clear();
                            loading.set(false);
                            area.queue_draw();
                        }
                        None => {
                            loading.set(false);
                            image.borrow_mut().take();
                            current_key.borrow_mut().take();
                            area.queue_draw();
                            eprintln!("regenschirm: map layer: PNG decode failed");
                        }
                    }
                }
                Ok(Err(error)) => {
                    loading.set(false);
                    image.borrow_mut().take();
                    current_key.borrow_mut().take();
                    area.queue_draw();
                    eprintln!("regenschirm: map layer: {error}");
                }
                Err(_) => {
                    loading.set(false);
                    image.borrow_mut().take();
                    current_key.borrow_mut().take();
                    area.queue_draw();
                    eprintln!("regenschirm: map layer task failed");
                }
            }
        });
    }

    /// Swap the OpenFreeMap style. The renderer is rebuilt because libshumate's
    /// in-memory tile cache has no public clear method; the placeholder keeps
    /// the correct background colour while the style downloads.
    pub fn set_dark(&self, dark: bool) {
        if self.dark.get() == Some(dark) { return; }
        self.dark.set(Some(dark));
        let generation = self.style_gen.get().wrapping_add(1);
        self.style_gen.set(generation);

        let placeholder_source = VectorTileSource::new(String::new(), self.cache_dir.clone());
        if let Ok(placeholder) = placeholder_renderer(dark, &placeholder_source) {
            self.base_layer.set_map_source(&placeholder);
            self.viewport.set_reference_map_source(Some(&placeholder));
        }

        let cache_dir = self.cache_dir.clone();
        let style_gen = self.style_gen.clone();
        let dark_state = self.dark.clone();
        let base_layer = self.base_layer.clone();
        let viewport = self.viewport.clone();
        let tile_source = self.tile_source.clone();
        let radar_area = self.radar_area.clone();
        glib::MainContext::default().spawn_local(async move {
            let loaded = gio::spawn_blocking(move || load_style(&cache_dir, dark)).await;
            if style_gen.get() != generation {
                return;
            }
            match loaded {
                Ok(Ok(prepared)) => {
                    let id = if dark { "regenschirm-basemap-fiord" } else { "regenschirm-basemap-bright" };
                    let renderer = match shumate::VectorRenderer::new(id, &prepared.style_json) {
                        Ok(renderer) => renderer,
                        Err(error) => {
                            eprintln!("regenschirm: map style: {error}");
                            dark_state.set(None);
                            return;
                        }
                    };
                    tile_source.set_url(prepared.tile_url.clone());
                    tile_source.set_min_zoom_level(prepared.minzoom);
                    tile_source.set_max_zoom_level(prepared.maxzoom);
                    renderer.set_data_source(&prepared.source_name, &tile_source);
                    if !prepared.sprites.is_empty() {
                        let sheet = shumate::VectorSpriteSheet::new();
                        for page in &prepared.sprites {
                            match gtk::gdk::Texture::from_bytes(&glib::Bytes::from(&page.png[..])) {
                                Ok(texture) => {
                                    if let Err(error) = sheet.add_page(&texture, &page.json, page.scale) {
                                        eprintln!("regenschirm: map sprites: {error}");
                                    }
                                }
                                Err(error) => eprintln!("regenschirm: map sprites: {error}"),
                            }
                        }
                        renderer.set_sprite_sheet(&sheet);
                    }
                    base_layer.set_map_source(&renderer);
                    viewport.set_reference_map_source(Some(&renderer));
                    radar_area.queue_draw();
                }
                Ok(Err(error)) => {
                    eprintln!("regenschirm: map style: {error}");
                    dark_state.set(None);
                }
                Err(error) => {
                    eprintln!("regenschirm: map style task failed: {error:?}");
                    dark_state.set(None);
                }
            }
        });
    }

    pub fn map_widget(&self) -> &shumate::Map { &self.map }

    fn set_playing(&self, on: bool) {
        if on && self.timeline.borrow().len() <= 1 {
            return;
        }
        self.playing.set(on);
        if on {
            // Playback follows "now" again; a hand-picked frame is no longer kept.
            self.user_frame.set(false);
        }
        self.play_btn.set_icon_name(if on { "media-playback-pause-symbolic" } else { "media-playback-start-symbolic" });
        self.play_btn.set_tooltip_text(Some(&tr(if on { "Pause" } else { "Play" })));
        if on {
            if self.timer.borrow().is_none() {
                let this = self.clone();
                let id = glib::timeout_add_local(Duration::from_millis(400), move || {
                    let n = this.timeline.borrow().len();
                    if !this.playing.get() || !this.map.is_mapped() || n == 0 {
                        *this.timer.borrow_mut() = None;
                        if this.playing.get() { this.set_playing(false); }
                        return glib::ControlFlow::Break;
                    }
                    let current_model = this
                        .timeline
                        .borrow()
                        .get(this.slider.value() as usize)
                        .map(|slot| slot.is_model)
                        .unwrap_or(false);
                    if current_model && this.map_layer_loading.get() {
                        // Wait for the visible forecast image instead of
                        // skipping over unloaded model slots.
                        return glib::ControlFlow::Continue;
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
        } else if self.timeline.borrow().len() > 1 && !self.playing.get() {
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
        let count = self.timeline.borrow().len();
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

    /// Point the map at a place: recenter, replace the marker and invalidate the
    /// overlay layers for the previous location.
    pub fn set_location(&self, lat: f64, lon: f64) {
        self.location.set(Some((lat, lon)));
        self.rebuild_layer_buttons(lat, lon);
        self.rebuild_timeline();
        self.recenter_btn.set_sensitive(true);
        self.map.go_to_full(lat, lon, DEFAULT_ZOOM);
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

    /// Show only the map layers the provider supplies. The playbar (radar
    /// timeline), rain toggle, intensity legend and radar-coverage note only
    /// appear with radar; warning polygons and lightning work without it.
    pub fn set_layers_available(&self, radar: bool, warnings: bool, storms: bool, map_layers: bool) {
        self.layer_btn.set_visible(radar || warnings || storms || map_layers);
        self.radar_available.set(radar);
        self.layer_list_box
            .set_visible(map_layers && !self.layer_buttons.borrow().is_empty());
        if !map_layers {
            self.clear_map_layer();
        }
        self.rain_toggle.set_visible(radar);
        self.playbar.set_visible(radar || map_layers);
        self.legend_intensity.set_visible(radar);
        self.coverage_note.set_visible(radar);
        self.quota_note.set_visible(radar && !self.quota_note.text().is_empty());
        self.warn_toggle.set_visible(warnings);
        // Do not flip the switch itself: its handler writes the
        // map-show-warnings setting. Only keep overlay and legend in sync.
        let warn_on = warnings && self.warn_toggle.is_active();
        self.warnings_area.set_visible(warn_on);
        self.legend_warn.set_visible(warn_on);
        // A provider without storms clears the switch; the next one that has
        // them turns it back on. Keep a user's "off" within available places.
        let had_storms = self.storm_toggle.is_visible();
        self.storm_toggle.set_visible(storms);
        if !storms {
            self.storm_toggle.set_active(false);
            self.legend_storm.set_visible(false);
            self.legend_area.set_visible(false);
        } else if !had_storms {
            self.storm_toggle.set_active(true);
        }
        self.section.set_title(&tr(if radar { "Precipitation radar" } else { "Weather map" }));
        self.update_model_legend();
    }

    /// Subtle shared-quota counter under the coverage note (KNMI radar).
    pub fn set_quota_note(&self, note: Option<String>) {
        self.quota_note.set_text(note.as_deref().unwrap_or(""));
        self.quota_note.set_visible(note.is_some() && self.radar_available.get());
    }

    pub fn update_storms(&self, data: StormData) {
        let has_areas = data.has_areas();
        *self.storms.borrow_mut() = data;
        self.legend_area.set_visible(
            has_areas && self.storm_toggle.is_visible() && self.storm_toggle.is_active(),
        );
        self.storm_area.queue_draw();
    }

    pub fn update_warnings(&self, data: WarningMap) {
        *self.warnings.borrow_mut() = data;
        self.warnings_area.queue_draw();
        schedule_warning_expiry(&self.warnings, &self.warnings_area, &self.warning_expiry_timer);
    }

    /// frames: (timestamp, frame) pairs, already decoded on a worker thread.
    /// Preserves a user-picked frame by timestamp and starts autoplay only on
    /// the first dataset.
    pub fn update(&self, frames: Vec<(String, RadarFrameData)>) {
        let first = self.grids.borrow().is_empty();
        // Remember the slot on screen: a hand-picked frame must survive the update
        // even though the rolling window shifts every timestamp's index.
        let previous_ts = self
            .timeline
            .borrow()
            .get(self.slider.value() as usize)
            .map(|slot| slot.timestamp.clone());
        let (timestamps, grids): (Vec<String>, Vec<RadarFrameData>) = frames.into_iter().unzip();
        *self.grids.borrow_mut() = grids;
        *self.timestamps.borrow_mut() = timestamps;
        self.data_gen.set(self.data_gen.get().wrapping_add(1));
        self.rebuild_timeline();

        let len = self.timeline.borrow().len();
        if len == 0 {
            self.user_frame.set(false);
            self.set_playing(false);
            self.slider.set_sensitive(false);
            self.play_btn.set_sensitive(false);
            self.time_btn.set_sensitive(false);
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
        let stamps: Vec<String> = self
            .timeline
            .borrow()
            .iter()
            .map(|slot| slot.timestamp.clone())
            .collect();
        let idx = now_frame_index(&stamps, chrono::Utc::now()).unwrap_or(0);
        // GTK asserts when min == max, which happens on lopsided DWD answers
        // with a single frame. Show that frame with the controls disabled.
        if len > 1 {
            self.slider.set_range(0.0, (len - 1) as f64);
        }
        self.slider.set_sensitive(len > 1);
        self.play_btn.set_sensitive(len > 1);
        self.time_btn.set_sensitive(true);
        if len == 1 {
            self.set_playing(false);
        }

        let auto_start = first && self.autoplay.get() && len > 1;
        if !self.playing.get() {
            // Keep the timestamp the user picked; fall back to "now" when it
            // has dropped out of the window.
            let picked = if first || !self.user_frame.get() {
                None
            } else {
                previous_ts.as_deref().and_then(|ts| {
                    self.timeline
                        .borrow()
                        .iter()
                        .position(|slot| slot.timestamp == ts)
                })
            };
            if picked.is_none() {
                // The picked frame aged out of the window: follow "now" again.
                self.user_frame.set(false);
            }
            let start = picked.unwrap_or(if auto_start { 0 } else { idx });
            if self.slider.value() as usize == start {
                self.select_frame(start);
            } else {
                // set_value emits value-changed, whose handler calls select_frame.
                self.slider.set_value(start as f64);
            }
        } else {
            let cur = (self.slider.value() as usize).min(len - 1);
            self.select_frame(cur);
        }
        if auto_start {
            self.set_playing(true);
        }
        self.section.show();
    }

    fn select_frame(&self, idx: usize) {
        let slot = self.timeline.borrow().get(idx).cloned();
        let Some(slot) = slot else {
            self.current_frame.set(None);
            self.radar_area.queue_draw();
            return;
        };
        let selected = self.selected_layer.borrow().clone();
        let layer = selected.as_deref().and_then(|id| self.current_layer(id));
        let show_overlay = match &layer {
            Some(layer) => !layer.supports_time || slot.is_model,
            None => false,
        };
        if show_overlay {
            if let Some(layer) = layer {
                self.map_layer_area.set_visible(true);
                self.map_layer_credit.set_visible(true);
                let time = layer.supports_time.then(|| slot.timestamp.clone());
                self.fetch_map_layer_at(layer.id, time);
            }
        } else {
            self.map_layer_area.set_visible(false);
            self.map_layer_credit.set_visible(false);
            self.map_layer_loading.set(false);
            if self.map_layer.borrow().is_some() {
                self.map_layer_gen.set(self.map_layer_gen.get().wrapping_add(1));
                self.map_layer.borrow_mut().take();
                *self.current_overlay_key.borrow_mut() = None;
            }
        }
        if slot.is_model {
            self.current_frame.set(None);
            self.radar_area.queue_draw();
        } else {
            let radar_idx = self
                .timestamps
                .borrow()
                .iter()
                .position(|timestamp| timestamp == &slot.timestamp);
            self.current_frame.set(radar_idx);
            self.radar_area.queue_draw();
        }
        if let Some(ts) = crate::api::parse_ts(&slot.timestamp) {
            self.storm_bucket.set(Some(storms::bucket_epoch(ts.timestamp())));
            let clock = self.units.clock(&ts);
            if slot.is_model {
                let hours = ((ts.timestamp() - chrono::Utc::now().timestamp()) as f64 / 3600.0).round() as i64;
                self.time_label.set_text(&format!(
                    "{} · {}",
                    clock,
                    tr_fmt("+{h} h", &[("h", &hours.max(0).to_string())]),
                ));
            } else {
                let now = chrono::Local::now().with_timezone(&ts.timezone());
                let mins = (ts - now).num_minutes();
                let rel = if mins.abs() < 3 { tr("now") }
                    else if mins > 0 { tr_fmt("+{m} min", &[("m", &mins.to_string())]) }
                    else { tr_fmt("−{m} min", &[("m", &(-mins).to_string())]) };
                self.time_label.set_text(&format!("{clock} · {rel}"));
            }
        } else {
            self.storm_bucket.set(None);
        }
        if !self.storms.borrow().is_empty() {
            self.storm_area.queue_draw();
        }
        self.update_model_legend();
    }

    /// Stop playback and thumb the slider to the slot closest to now.
    fn jump_to_now(&self) {
        self.user_frame.set(false);
        self.set_playing(false);
        let stamps: Vec<String> = self
            .timeline
            .borrow()
            .iter()
            .map(|slot| slot.timestamp.clone())
            .collect();
        let Some(idx) = now_frame_index(&stamps, chrono::Utc::now()) else {
            return;
        };
        if idx >= self.timeline.borrow().len() {
            return;
        }
        if self.slider.value() as usize == idx {
            self.select_frame(idx);
        } else {
            self.slider.set_value(idx as f64);
        }
    }
}
