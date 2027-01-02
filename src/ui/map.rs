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
    draw_compass, draw_road_weather, draw_stations, draw_storms, draw_warnings,
    draw_wind_particles, layer_toggle, legend, model_legend, model_legend_for, now_frame_index,
    road_risk_color, schedule_warning_expiry, step_wind_particles, warning_popover, WindParticle,
    WindRng,
};
use super::map_tiles::{
    load_style, placeholder_renderer, LutKey, MapLayerCache, RadarRenderCache, VectorTileSource,
};
use super::section::Section;
use crate::i18n::{tr, tr_fmt};
use crate::radar::{self, RadarFrameData};
use crate::settings::Settings;
use crate::storms::{self, StormData};
use regenschirm_core::road_weather::{self, RoadCluster, RoadStation, RoadStationDetail};
use crate::units::Units;
use crate::warning_map::WarningMap;
use adw::prelude::*;
use regenschirm_core::precip_type;
use regenschirm_core::map_layers::{same_instant, timeline_slot_index};
use regenschirm_core::wind_field::{self, WindGrid};
use shumate::prelude::*;
use chrono::Datelike;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const DEFAULT_ZOOM: f64 = 7.0;

fn precip_slot_eligible(slot: &regenschirm_core::map_layers::TimelineSlot) -> bool {
    !slot.is_model
        && crate::api::parse_ts(&slot.timestamp).is_some_and(|ts| {
            ts.with_timezone(&chrono::Utc) <= chrono::Utc::now() + chrono::Duration::seconds(30)
        })
}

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
    precip_area: gtk::DrawingArea,
    precip_image: Rc<RefCell<Option<radar::RadarOverlayImage>>>,
    precip_gen: Rc<Cell<u64>>,
    precip_cache_surface: Rc<RefCell<MapLayerCache>>,
    precip_cache: Rc<RefCell<HashMap<String, radar::RadarOverlayImage>>>,
    precip_toggle: gtk::ToggleButton,
    precip_available: Rc<Cell<bool>>,
    precip_showing: Rc<Cell<bool>>,
    precip_key: Rc<RefCell<Option<String>>>,
    precip_loading: Rc<Cell<bool>>,
    precip_wanted: Rc<RefCell<Option<String>>>,
    layer_list_box: gtk::Box,
    layer_buttons: Rc<RefCell<Vec<(String, gtk::ToggleButton)>>>,
    layer_updating: Rc<Cell<bool>>,
    selected_layer: Rc<RefCell<Option<String>>>,
    current_overlay_key: Rc<RefCell<Option<String>>>,
    slot_overlays: Rc<RefCell<HashMap<String, radar::RadarOverlayImage>>>,
    timeline: Rc<RefCell<Vec<regenschirm_core::map_layers::TimelineSlot>>>,
    caps_in_flight: Rc<RefCell<Option<(String, (f64, f64))>>>,
    layer_btn: gtk::MenuButton,
    has_other_layers: Rc<Cell<bool>>,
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
    legend_precip: gtk::Box,
    precip_note: gtk::Label,
    legend_wind: gtk::Box,
    wind_area: gtk::DrawingArea,
    wind_toggle: gtk::ToggleButton,
    wind_available: Rc<Cell<bool>>,
    wind_grid: Rc<RefCell<Option<WindGrid>>>,
    wind_particles: Rc<RefCell<Vec<WindParticle>>>,
    wind_rng: Rc<RefCell<WindRng>>,
    wind_timer: Rc<RefCell<Option<glib::SourceId>>>,
    wind_gen: Rc<Cell<u64>>,
    wind_pending: Rc<RefCell<Option<String>>>,
    wind_key: Rc<RefCell<Option<String>>>,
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
    stations_area: gtk::DrawingArea,
    stations_toggle: gtk::ToggleButton,
    stations_credit: gtk::Label,
    stations_clusters: Rc<RefCell<Vec<regenschirm_core::stations::StationCluster>>>,
    stations_hits: Rc<RefCell<Vec<(f64, f64, usize)>>>,
    stations_gen: Rc<Cell<u64>>,
    stations_timer: Rc<RefCell<Option<glib::SourceId>>>,
    stations_zoom_slot: Rc<RefCell<Option<Box<dyn Fn(f64, f64)>>>>,
    road_area: gtk::DrawingArea,
    road_toggle: gtk::ToggleButton,
    road_credit: gtk::Label,
    road_available: Rc<Cell<bool>>,
    road_clusters: Rc<RefCell<Vec<RoadCluster>>>,
    road_hits: Rc<RefCell<Vec<(f64, f64, usize)>>>,
    road_gen: Rc<Cell<u64>>,
    road_timer: Rc<RefCell<Option<glib::SourceId>>>,
    road_zoom_slot: Rc<RefCell<Option<Box<dyn Fn(f64, f64)>>>>,
    storm_monitor_btn: gtk::Button,
    storm_monitor_entries: Rc<RefCell<Vec<regenschirm_core::storms::StormMonitorEntry>>>,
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
    units: Rc<Cell<Units>>,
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
        let units = Rc::new(Cell::new(units));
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

        // DWD HymecNG precipitation-type overlay, shown instead of the normal
        // radar palette on past/current slots when enabled.
        let precip_image: Rc<RefCell<Option<radar::RadarOverlayImage>>> = Rc::new(RefCell::new(None));
        let precip_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let precip_cache_surface: Rc<RefCell<MapLayerCache>> =
            Rc::new(RefCell::new(MapLayerCache::default()));
        let precip_cache: Rc<RefCell<HashMap<String, radar::RadarOverlayImage>>> =
            Rc::new(RefCell::new(HashMap::new()));
        let precip_showing = Rc::new(Cell::new(false));
        let precip_loading = Rc::new(Cell::new(false));
        let precip_wanted: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let precip_area = gtk::DrawingArea::new();
        precip_area.set_hexpand(true);
        precip_area.set_vexpand(true);
        precip_area.set_can_target(false);
        precip_area.set_can_focus(false);
        precip_area.set_visible(false);
        {
            let vp = viewport.clone();
            let image = precip_image.clone();
            let gen_ref = precip_gen.clone();
            let cache = precip_cache_surface.clone();
            precip_area.set_draw_func(move |_area, cr, w, h| {
                if w <= 0 || h <= 0 { return; }
                let (lat, lon, zoom, rot) = (vp.latitude(), vp.longitude(), vp.zoom_level(), vp.rotation());
                let tile_size = vp.reference_map_source()
                    .map(|source| source.tile_size() as f64)
                    .unwrap_or(512.0);
                let key = (
                    gen_ref.get(), w as u32, h as u32,
                    lat.to_bits(), lon.to_bits(), zoom.to_bits(),
                    rot.to_bits(), tile_size.to_bits(),
                );
                let mut cache = cache.borrow_mut();
                if cache.key != Some(key) {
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

        let stations_clusters: Rc<RefCell<Vec<regenschirm_core::stations::StationCluster>>> =
            Rc::new(RefCell::new(Vec::new()));
        let stations_hits: Rc<RefCell<Vec<(f64, f64, usize)>>> = Rc::new(RefCell::new(Vec::new()));
        let stations_gen = Rc::new(Cell::new(0));
        let stations_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let stations_zoom_slot: Rc<RefCell<Option<Box<dyn Fn(f64, f64)>>>> =
            Rc::new(RefCell::new(None));
        let stations_area = gtk::DrawingArea::new();
        stations_area.set_hexpand(true);
        stations_area.set_vexpand(true);
        stations_area.set_can_target(false);
        stations_area.set_can_focus(false);
        stations_area.set_visible(false);
        {
            let vp = viewport.clone();
            let stations = stations_clusters.clone();
            let hits = stations_hits.clone();
            stations_area.set_draw_func(move |area, cr, w, h| {
                let clusters = stations.borrow();
                let mut hits = hits.borrow_mut();
                draw_stations(area, cr, w, h, &vp, &clusters, &mut hits);
            });
        }

        let road_clusters: Rc<RefCell<Vec<RoadCluster>>> = Rc::new(RefCell::new(Vec::new()));
        let road_hits: Rc<RefCell<Vec<(f64, f64, usize)>>> = Rc::new(RefCell::new(Vec::new()));
        let road_gen = Rc::new(Cell::new(0));
        let road_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let road_zoom_slot: Rc<RefCell<Option<Box<dyn Fn(f64, f64)>>>> =
            Rc::new(RefCell::new(None));
        let road_available = Rc::new(Cell::new(false));
        let road_area = gtk::DrawingArea::new();
        road_area.set_hexpand(true);
        road_area.set_vexpand(true);
        road_area.set_can_target(false);
        road_area.set_can_focus(false);
        road_area.set_visible(false);
        {
            let vp = viewport.clone();
            let clusters = road_clusters.clone();
            let hits = road_hits.clone();
            road_area.set_draw_func(move |area, cr, w, h| {
                let clusters = clusters.borrow();
                let mut hits = hits.borrow_mut();
                draw_road_weather(area, cr, w, h, &vp, &clusters, &mut hits);
            });
        }

        let wind_grid: Rc<RefCell<Option<WindGrid>>> = Rc::new(RefCell::new(None));
        let wind_particles: Rc<RefCell<Vec<WindParticle>>> = Rc::new(RefCell::new(Vec::new()));
        let wind_rng: Rc<RefCell<WindRng>> = Rc::new(RefCell::new(WindRng::new(0x9E37_79B9_7F4A_7C15)));
        let wind_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let wind_gen: Rc<Cell<u64>> = Rc::new(Cell::new(0));
        let wind_pending: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let wind_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let wind_available: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let wind_area = gtk::DrawingArea::new();
        wind_area.set_hexpand(true);
        wind_area.set_vexpand(true);
        wind_area.set_can_target(false);
        wind_area.set_can_focus(false);
        wind_area.set_visible(false);
        {
            let vp = viewport.clone();
            let grid = wind_grid.clone();
            let particles = wind_particles.clone();
            wind_area.set_draw_func(move |area, cr, w, h| {
                let grid = grid.borrow();
                let Some(grid) = grid.as_ref() else { return; };
                draw_wind_particles(area, cr, w, h, &vp, grid, &particles.borrow());
            });
        }

        let viewport_changed_id = viewport.connect_changed({
            let radar_area = radar_area.clone();
            let map_layer_area = map_layer_area.clone();
            let precip_area = precip_area.clone();
            let warnings_area = warnings_area.clone();
            let storm_area = storm_area.clone();
            let storms = storms.clone();
            let stations_area = stations_area.clone();
            let stations = stations_clusters.clone();
            let road_area = road_area.clone();
            let road_clusters = road_clusters.clone();
            let wind_area = wind_area.clone();
            move |vp| {
                let _ = vp;
                if radar_area.is_visible() { radar_area.queue_draw(); }
                if map_layer_area.is_visible() { map_layer_area.queue_draw(); }
                if precip_area.is_visible() { precip_area.queue_draw(); }
                if warnings_area.is_visible() { warnings_area.queue_draw(); }
                if storm_area.is_visible() && !storms.borrow().is_empty() { storm_area.queue_draw(); }
                if stations_area.is_visible() && !stations.borrow().is_empty() {
                    stations_area.queue_draw();
                }
                if road_area.is_visible() && !road_clusters.borrow().is_empty() {
                    road_area.queue_draw();
                }
                if wind_area.is_visible() {
                    wind_area.queue_draw();
                }
            }
        });

        let map_overlay = gtk::Overlay::new();
        map_overlay.set_child(Some(&map));
        map_overlay.add_overlay(&map_layer_area);
        map_overlay.set_measure_overlay(&map_layer_area, false);
        map_overlay.add_overlay(&precip_area);
        map_overlay.set_measure_overlay(&precip_area, false);
        map_overlay.add_overlay(&radar_area);
        map_overlay.set_measure_overlay(&radar_area, false);
        map_overlay.add_overlay(&warnings_area);
        map_overlay.set_measure_overlay(&warnings_area, false);
        map_overlay.add_overlay(&storm_area);
        map_overlay.set_measure_overlay(&storm_area, false);
        map_overlay.add_overlay(&stations_area);
        map_overlay.set_measure_overlay(&stations_area, false);
        map_overlay.add_overlay(&road_area);
        map_overlay.set_measure_overlay(&road_area, false);
        map_overlay.add_overlay(&wind_area);
        map_overlay.set_measure_overlay(&wind_area, false);

        // Layer button floats bottom-left above the map and opens a native
        // popover with the available layer toggles.
        let rain_toggle = layer_toggle("rain-symbolic", &tr("Rain"), true);
        rain_toggle.connect_toggled({
            let radar_area = radar_area.clone();
            let precip_area = precip_area.clone();
            let precip_showing = precip_showing.clone();
            move |b| {
                let on = b.is_active();
                radar_area.set_visible(on && !precip_showing.get());
                precip_area.set_visible(precip_showing.get());
            }
        });

        let precip_available = Rc::new(Cell::new(false));
        let precip_toggle = layer_toggle("weather-showers-symbolic", &tr("Precipitation type"), false);
        precip_toggle.set_visible(false);
        precip_toggle.set_tooltip_text(Some(&tr("Precipitation type")));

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
        let caps_in_flight: Rc<RefCell<Option<(String, (f64, f64))>>> =
            Rc::new(RefCell::new(None));

        let stations_toggle = layer_toggle("mark-location-symbolic", &tr("Stations"), false);
        stations_toggle.set_visible(false);
        stations_toggle.set_tooltip_text(Some(&tr("Weather stations")));
        let road_toggle = layer_toggle("weather-fog-symbolic", &tr("Road weather"), false);
        road_toggle.set_visible(false);
        road_toggle.set_tooltip_text(Some(&tr("Road weather")));
        let wind_toggle = layer_toggle("weather-windy-symbolic", &tr("Wind flow"), false);
        wind_toggle.set_visible(false);
        wind_toggle.set_tooltip_text(Some(&tr("Wind flow")));

        let layer_popover_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
        layer_popover_box.set_margin_top(6);
        layer_popover_box.set_margin_bottom(6);
        layer_popover_box.set_margin_start(6);
        layer_popover_box.set_margin_end(6);
        layer_popover_box.append(&rain_toggle);
        layer_popover_box.append(&precip_toggle);
        layer_popover_box.append(&storm_toggle);
        layer_popover_box.append(&warn_toggle);
        layer_popover_box.append(&layer_list_box);
        layer_popover_box.append(&stations_toggle);
        layer_popover_box.append(&road_toggle);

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

        let stations_credit = gtk::Label::new(None::<&str>);
        stations_credit.add_css_class("caption");
        stations_credit.add_css_class("dim-label");
        stations_credit.set_can_target(false);
        stations_credit.set_halign(gtk::Align::Center);
        stations_credit.set_valign(gtk::Align::End);
        stations_credit.set_margin_bottom(30);
        stations_credit.set_visible(false);
        map_overlay.add_overlay(&stations_credit);
        map_overlay.set_measure_overlay(&stations_credit, false);

        let road_credit = gtk::Label::new(None);
        road_credit.add_css_class("caption");
        road_credit.add_css_class("dim-label");
        road_credit.set_can_target(false);
        road_credit.set_halign(gtk::Align::Center);
        road_credit.set_valign(gtk::Align::End);
        road_credit.set_margin_bottom(52);
        road_credit.set_visible(false);
        map_overlay.add_overlay(&road_credit);
        map_overlay.set_measure_overlay(&road_credit, false);

        // Click on a warning polygon to inspect its details.
        {
            let press_xy = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
            let active_popover: Rc<RefCell<Option<gtk::Popover>>> = Rc::new(RefCell::new(None));
            let station_popover_slot: Rc<RefCell<Option<gtk::Popover>>> =
                Rc::new(RefCell::new(None));
            let road_popover_slot: Rc<RefCell<Option<gtk::Popover>>> =
                Rc::new(RefCell::new(None));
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
                let station_popover_slot = station_popover_slot.clone();
                let stations_toggle = stations_toggle.clone();
                let stations_clusters = stations_clusters.clone();
                let stations_hits = stations_hits.clone();
                let stations_zoom_slot = stations_zoom_slot.clone();
                let road_popover_slot = road_popover_slot.clone();
                let road_toggle = road_toggle.clone();
                let road_clusters = road_clusters.clone();
                let road_hits = road_hits.clone();
                let road_zoom_slot = road_zoom_slot.clone();
                let units = units.clone();
                move |_, n_press, x, y| {
                    if n_press != 1 {
                        return;
                    }
                    let (px, py) = press_xy.get();
                    if (x - px).hypot(y - py) > 6.0 {
                        return;
                    }
                    let Some(map_widget) = map_widget.upgrade() else { return; };
                    if road_toggle.is_active() {
                        let hit_idx = road_hits
                            .borrow()
                            .iter()
                            .filter(|(hx, hy, _)| (x - *hx).hypot(y - *hy) <= 18.0)
                            .min_by(|a, b| {
                                (x - a.0).hypot(y - a.1)
                                    .total_cmp(&(x - b.0).hypot(y - b.1))
                            })
                            .map(|(_, _, idx)| *idx);
                        if let Some(idx) = hit_idx {
                            let cluster = road_clusters.borrow().get(idx).cloned();
                            if let Some(cluster) = cluster {
                                if cluster.count > 1 {
                                    if let Some(zoom) = road_zoom_slot.borrow().as_ref() {
                                        zoom(cluster.lat, cluster.lon);
                                    }
                                    return;
                                }
                                if let Some(road_station) = cluster.station {
                                    if let Some(old) = road_popover_slot.borrow_mut().take() {
                                        old.popdown();
                                        old.unparent();
                                    }
                                    let (pop, content) = road_popover(&road_station, units.get());
                                    pop.set_parent(&map_widget);
                                    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                                        x.round() as i32,
                                        y.round() as i32,
                                        1,
                                        1,
                                    )));
                                    let slot = road_popover_slot.clone();
                                    pop.connect_closed(move |p| {
                                        p.unparent();
                                        let mut b = slot.borrow_mut();
                                        if b.as_ref().is_some_and(|cur| cur == p) {
                                            *b = None;
                                        }
                                    });
                                    *road_popover_slot.borrow_mut() = Some(pop.clone());
                                    pop.popup();
                                    let id = road_station.id;
                                    let content_for_task = content.clone();
                                    let units = units.clone();
                                    glib::MainContext::default().spawn_local(async move {
                                        let result = gio::spawn_blocking(move || {
                                            road_weather::station_detail(&id, chrono::Utc::now())
                                        })
                                        .await;
                                        match result {
                                            Ok(Ok(Some(detail))) => {
                                                fill_road_popover(&content_for_task, &detail, units.get());
                                            }
                                            _ => {
                                                clear_body(&content_for_task);
                                                let err = gtk::Label::new(Some(&tr("Could not load the forecast")));
                                                err.add_css_class("dim-label");
                                                content_for_task.append(&err);
                                            }
                                        }
                                    });
                                    return;
                                }
                            }
                        }
                    }
                    if stations_toggle.is_active() {
                        let hit_idx = stations_hits
                            .borrow()
                            .iter()
                            .filter(|(hx, hy, _)| (x - *hx).hypot(y - *hy) <= 18.0)
                            .min_by(|a, b| {
                                (x - a.0).hypot(y - a.1)
                                    .total_cmp(&(x - b.0).hypot(y - b.1))
                            })
                            .map(|(_, _, idx)| *idx);
                        if let Some(idx) = hit_idx {
                            let cluster = stations_clusters.borrow().get(idx).cloned();
                            if let Some(cluster) = cluster {
                                if cluster.count > 1 {
                                    if let Some(zoom) = stations_zoom_slot.borrow().as_ref() {
                                        zoom(cluster.lat, cluster.lon);
                                    }
                                    return;
                                }
                                if let Some(station) = cluster.station {
                                    if let Some(old) = station_popover_slot.borrow_mut().take() {
                                        old.popdown();
                                        old.unparent();
                                    }
                                    let (pop, content) =
                                        station_popover(&station.name, station.elevation_m, units.get());
                                    pop.set_parent(&map_widget);
                                    pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(
                                        x.round() as i32,
                                        y.round() as i32,
                                        1,
                                        1,
                                    )));
                                    let slot = station_popover_slot.clone();
                                    pop.connect_closed(move |p| {
                                        p.unparent();
                                        let mut b = slot.borrow_mut();
                                        if b.as_ref().is_some_and(|cur| cur == p) {
                                            *b = None;
                                        }
                                    });
                                    *station_popover_slot.borrow_mut() = Some(pop.clone());
                                    pop.popup();
                                    let lat = station.lat;
                                    let lon = station.lon;
                                    let content_for_task = content.clone();
                                    let units = units.clone();
                                    glib::MainContext::default().spawn_local(async move {
                                        let result = gio::spawn_blocking(move || {
                                            fetch_station_detail(lat, lon)
                                        })
                                        .await;
                                        match result {
                                            Ok(Ok((cur, weather))) => {
                                                fill_station_popover(&content_for_task, &cur, &weather, units.get());
                                            }
                                            _ => {
                                                clear_body(&content_for_task);
                                                let err = gtk::Label::new(Some(&tr("Could not load the forecast")));
                                                err.add_css_class("dim-label");
                                                content_for_task.append(&err);
                                            }
                                        }
                                    });
                                    return;
                                }
                            }
                        }
                    }
                    if !show_warnings.get() {
                        return;
                    }
                    let (lat, lon) = vp.widget_coords_to_location(&map_widget, x, y);
                    let guard = warnings.borrow();
                    let Some(hit) = guard.hit_test_at(lat, lon, chrono::Utc::now()) else { return };
                    if let Some(old) = active_popover.borrow_mut().take() {
                        old.popdown();
                        old.unparent();
                    }
                    let pop = warning_popover(hit, units.get());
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
        let legend = legend(units.get().comma);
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
        let storm_monitor_entries: Rc<RefCell<Vec<regenschirm_core::storms::StormMonitorEntry>>> =
            Rc::new(RefCell::new(Vec::new()));
        let storm_monitor_btn = gtk::Button::new();
        storm_monitor_btn.add_css_class("flat");
        storm_monitor_btn.set_halign(gtk::Align::Start);
        storm_monitor_btn.set_visible(false);
        storm_monitor_btn.connect_clicked({
            let entries = storm_monitor_entries.clone();
            let root = section.root.downgrade();
            let map_weak = map.downgrade();
            let monitor_settings = settings.clone();
            move |_| {
                let (Some(root), Some(map)) = (root.upgrade(), map_weak.upgrade()) else { return };
                let list = entries.borrow().clone();
                if !list.is_empty() {
                    let units = crate::units::from_settings(&monitor_settings);
                    show_storm_monitor(&root, &list, &map, units);
                }
            }
        });
        section.content.append(&storm_monitor_btn);
        let legend_precip = gtk::Box::new(gtk::Orientation::Vertical, 6);
        legend_precip.set_visible(false);
        section.content.append(&legend_precip);
        let precip_note = gtk::Label::new(Some(&tr(
            "Precipitation type is available for past & current radar only",
        )));
        precip_note.add_css_class("caption");
        precip_note.add_css_class("dim-label");
        precip_note.set_halign(gtk::Align::Start);
        precip_note.set_wrap(true);
        precip_note.set_visible(false);
        section.content.append(&precip_note);
        let legend_wind = gtk::Box::new(gtk::Orientation::Vertical, 6);
        legend_wind.set_visible(false);
        fill_wind_legend_content(&legend_wind, &units.get(), None);
        section.content.append(&legend_wind);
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
        let has_other_layers = Rc::new(Cell::new(false));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>> =
            Rc::new(RefCell::new(Vec::new()));

        let precip_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        {
            let this = Self {
                section: section.clone(), map: map.clone(), viewport: viewport.clone(),
                tile_source: tile_source.clone(), base_layer: base_layer.clone(),
                radar_area: radar_area.clone(), radar_cache: radar_cache.clone(),
                map_layer_area: map_layer_area.clone(),
                map_layer: map_layer.clone(), map_layer_gen: map_layer_gen.clone(),
                map_layer_loading: map_layer_loading.clone(),
                map_layer_cache: map_layer_cache.clone(),
                precip_area: precip_area.clone(),
                precip_image: precip_image.clone(),
                precip_gen: precip_gen.clone(),
                precip_cache_surface: precip_cache_surface.clone(),
                precip_cache: precip_cache.clone(),
                precip_toggle: precip_toggle.clone(),
                precip_available: precip_available.clone(),
                precip_showing: precip_showing.clone(),
                precip_key: precip_key.clone(),
                precip_loading: precip_loading.clone(),
                precip_wanted: precip_wanted.clone(),
                layer_list_box: layer_list_box.clone(),
                layer_buttons: layer_buttons.clone(),
                layer_updating: layer_updating.clone(),
                selected_layer: selected_layer.clone(),
                current_overlay_key: current_overlay_key.clone(),
                slot_overlays: slot_overlays.clone(),
                timeline: timeline.clone(),
                caps_in_flight: caps_in_flight.clone(),
                layer_btn: layer_btn.clone(),
                has_other_layers: has_other_layers.clone(),
                map_layer_credit: map_layer_credit.clone(),
                settings: settings.clone(),
                current_frame: current_frame.clone(), data_gen: data_gen.clone(),
                warnings_area: warnings_area.clone(), storm_area: storm_area.clone(),
                rain_toggle: rain_toggle.clone(),
                storm_toggle: storm_toggle.clone(), warn_toggle: warn_toggle.clone(),
                playbar: playbar_wrap.clone().upcast(),
                legend_intensity: legend_intensity.clone(),
                legend_model: legend_model.clone(),
                legend_precip: legend_precip.clone(),
                precip_note: precip_note.clone(),
                legend_wind: legend_wind.clone(),
                wind_area: wind_area.clone(),
                wind_toggle: wind_toggle.clone(),
                wind_available: wind_available.clone(),
                wind_grid: wind_grid.clone(),
                wind_particles: wind_particles.clone(),
                wind_rng: wind_rng.clone(),
                wind_timer: wind_timer.clone(),
                wind_gen: wind_gen.clone(),
                wind_pending: wind_pending.clone(),
                wind_key: wind_key.clone(),
                legend_storm: legend_storm.clone(), legend_area: legend_area.clone(),
                legend_warn: legend_warn.clone(), coverage_note: coverage_note.clone(), quota_note: quota_note.clone(),
                storms: storms.clone(), warnings: warnings.clone(),
                warning_expiry_timer: warning_expiry_timer.clone(),
                storm_bucket: storm_bucket.clone(),
                radar_available: radar_available.clone(),
                marker_layer: marker_layer.clone(),
                stations_area: stations_area.clone(),
                stations_toggle: stations_toggle.clone(),
                stations_credit: stations_credit.clone(),
                stations_clusters: stations_clusters.clone(),
                stations_hits: stations_hits.clone(),
                stations_gen: stations_gen.clone(),
                stations_timer: stations_timer.clone(),
                stations_zoom_slot: stations_zoom_slot.clone(),
                road_area: road_area.clone(),
                road_toggle: road_toggle.clone(),
                road_credit: road_credit.clone(),
                road_available: road_available.clone(),
                road_clusters: road_clusters.clone(),
                road_hits: road_hits.clone(),
                road_gen: road_gen.clone(),
                road_timer: road_timer.clone(),
                road_zoom_slot: road_zoom_slot.clone(),
                storm_monitor_btn: storm_monitor_btn.clone(),
                storm_monitor_entries: storm_monitor_entries.clone(),
                slider: slider.clone(), play_btn: play_btn.clone(),
                time_btn: time_btn.clone(), time_label: time_label.clone(),
                playing: playing.clone(), autoplay: autoplay.clone(), timer: timer.clone(),
                user_frame: user_frame.clone(),
                grids: grids.clone(), timestamps: timestamps.clone(), units: units.clone(),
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
            // Stop playback and the wind animation while the map is unmapped.
            let id = map.connect_unmap({
                let this = this.clone();
                move |_| {
                    this.set_playing(false);
                    this.stop_wind_timer();
                }
            });
            handler_ids.borrow_mut().push((map.clone().upcast(), id));
            let id = map.connect_map({
                let this = this.clone();
                move |_| {
                    if this.wind_toggle.is_active() && this.wind_available.get() {
                        this.start_wind_timer();
                        this.wind_area.queue_draw();
                    }
                }
            });
            handler_ids.borrow_mut().push((map.clone().upcast(), id));
            handler_ids.borrow_mut().push((viewport.clone().upcast(), viewport_changed_id));
        }

        let section = Self {
            section, map, viewport, tile_source, base_layer,
            radar_area, radar_cache, current_frame, data_gen,
            map_layer_area, map_layer, map_layer_gen, map_layer_loading, map_layer_cache,
            precip_area, precip_image, precip_gen, precip_cache_surface, precip_cache,
            precip_toggle, precip_available, precip_showing, precip_key,
            precip_loading, precip_wanted,
            layer_list_box, layer_buttons, layer_updating, selected_layer,
            current_overlay_key, slot_overlays, timeline, caps_in_flight,
            layer_btn, has_other_layers, map_layer_credit, settings: settings.clone(),
            warnings_area, storm_area, rain_toggle, storm_toggle, warn_toggle,
            playbar: playbar_wrap.clone().upcast(),
            legend_intensity, legend_model, legend_precip, precip_note, legend_wind,
            wind_area, wind_toggle, wind_available, wind_grid, wind_particles, wind_rng,
            wind_timer, wind_gen, wind_pending, wind_key,
            legend_storm, legend_area,
            legend_warn, coverage_note, quota_note,
            storms, warnings, warning_expiry_timer, storm_bucket, radar_available, marker_layer,
            stations_area, stations_toggle, stations_credit, stations_clusters, stations_hits,
            stations_gen, stations_timer, stations_zoom_slot,
            road_area, road_toggle, road_credit, road_available, road_clusters, road_hits,
            road_gen, road_timer, road_zoom_slot,
            storm_monitor_btn, storm_monitor_entries,
            slider, play_btn, time_btn, time_label, playing, autoplay, timer, grids, timestamps, units,
            user_frame,
            handler_ids, dark, style_gen, cache_dir, location, recenter_btn,
        };
        let station_toggle_id = section.stations_toggle.connect_toggled({
            let section = section.clone();
            move |button| section.set_stations_visible(button.is_active())
        });
        section.handler_ids.borrow_mut().push((
            section.stations_toggle.clone().upcast(),
            station_toggle_id,
        ));
        let station_viewport_id = section.viewport.connect_changed({
            let section = section.clone();
            move |_| section.on_viewport_changed()
        });
        section.handler_ids.borrow_mut().push((
            section.viewport.clone().upcast(),
            station_viewport_id,
        ));
        *section.stations_zoom_slot.borrow_mut() = Some(Box::new({
            let section = section.clone();
            move |lat, lon| {
                let zoom = (section.viewport.zoom_level() + 2.0).min(16.0);
                section.map.go_to_full(lat, lon, zoom);
            }
        }));
        let road_toggle_id = section.road_toggle.connect_toggled({
            let section = section.clone();
            move |button| section.set_road_visible(button.is_active())
        });
        section.handler_ids.borrow_mut().push((
            section.road_toggle.clone().upcast(),
            road_toggle_id,
        ));
        *section.road_zoom_slot.borrow_mut() = Some(Box::new({
            let section = section.clone();
            move |lat, lon| {
                let zoom = (section.viewport.zoom_level() + 2.0).min(16.0);
                section.map.go_to_full(lat, lon, zoom);
            }
        }));
        let storm_monitor_toggle_id = section.storm_toggle.connect_toggled({
            let section = section.clone();
            move |_| section.refresh_storm_monitor()
        });
        section.handler_ids.borrow_mut().push((
            section.storm_toggle.clone().upcast(),
            storm_monitor_toggle_id,
        ));
        let precip_toggle_id = section.precip_toggle.connect_toggled({
            let section = section.clone();
            move |_| section.on_precip_toggled()
        });
        section.handler_ids.borrow_mut().push((
            section.precip_toggle.clone().upcast(),
            precip_toggle_id,
        ));
        let wind_toggle_id = section.wind_toggle.connect_toggled({
            let section = section.clone();
            move |button| section.set_wind_flow_active(button.is_active())
        });
        section.handler_ids.borrow_mut().push((
            section.wind_toggle.clone().upcast(),
            wind_toggle_id,
        ));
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
        self.precip_gen.set(self.precip_gen.get().wrapping_add(1));
        self.precip_image.borrow_mut().take();
        self.precip_cache_surface.borrow_mut().clear();
        self.precip_cache.borrow_mut().clear();
        *self.precip_key.borrow_mut() = None;
        *self.precip_wanted.borrow_mut() = None;
        self.precip_showing.set(false);
        self.wind_gen.set(self.wind_gen.get().wrapping_add(1));
        self.wind_pending.borrow_mut().take();
        self.wind_key.borrow_mut().take();
        if let Some(id) = self.wind_timer.borrow_mut().take() {
            id.remove();
        }
        self.wind_grid.borrow_mut().take();
        self.wind_particles.borrow_mut().clear();
        self.slot_overlays.borrow_mut().clear();
        self.timeline.borrow_mut().clear();
        self.current_overlay_key.borrow_mut().take();
        self.grids.borrow_mut().clear();
        self.timestamps.borrow_mut().clear();
        self.stations_gen.set(self.stations_gen.get().wrapping_add(1));
        if let Some(id) = self.stations_timer.borrow_mut().take() {
            id.remove();
        }
        *self.stations_zoom_slot.borrow_mut() = None;
        self.stations_clusters.borrow_mut().clear();
        self.stations_hits.borrow_mut().clear();
        self.road_gen.set(self.road_gen.get().wrapping_add(1));
        if let Some(id) = self.road_timer.borrow_mut().take() {
            id.remove();
        }
        *self.road_zoom_slot.borrow_mut() = None;
        self.road_clusters.borrow_mut().clear();
        self.road_hits.borrow_mut().clear();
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
                    .append(&model_legend(&layer, self.units.get().comma));
            }
        }
        let precip_toggle_on = self.precip_toggle.is_active() && self.precip_available.get();
        let precip_active = precip_toggle_on && self.precip_showing.get();
        let wind_active = self.wind_toggle.is_active() && self.wind_available.get();
        self.legend_model.set_visible(show_model);
        self.legend_precip.set_visible(precip_active);
        self.legend_wind.set_visible(wind_active);
        self.precip_note.set_visible(
            precip_toggle_on
                && slot.as_ref().is_some_and(|slot| !precip_slot_eligible(slot)),
        );
        self.legend_intensity.set_visible(
            self.radar_available.get() && !model_slot_active && !precip_active,
        );
    }

    fn refresh_storm_monitor(&self) {
        let count = self.storm_monitor_entries.borrow().len();
        let visible = count > 0 && self.storm_toggle.is_visible() && self.storm_toggle.is_active();
        if visible {
            self.storm_monitor_btn.set_label(&tr_fmt(
                "Storm monitor ({count})",
                &[("count", &count.to_string())],
            ));
        }
        self.storm_monitor_btn.set_visible(visible);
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
            regenschirm_core::map_layers::MapLayerKind::Smoke => "weather-fog-symbolic",
            regenschirm_core::map_layers::MapLayerKind::Lightning => "weather-storm-symbolic",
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
        self.precip_gen.set(self.precip_gen.get().wrapping_add(1));
        self.precip_image.borrow_mut().take();
        self.precip_cache_surface.borrow_mut().clear();
        self.precip_cache.borrow_mut().clear();
        *self.precip_key.borrow_mut() = None;
        *self.precip_wanted.borrow_mut() = None;
        self.precip_showing.set(false);
        self.precip_area.set_visible(false);
        self.wind_gen.set(self.wind_gen.get().wrapping_add(1));
        self.wind_pending.borrow_mut().take();
        self.wind_key.borrow_mut().take();
        self.clear_wind_grid();
        let layers = regenschirm_core::map_layers::layers(lat, lon);
        let mut has_content = false;
        for layer in layers.iter().copied().filter(|l| !l.supports_time) {
            self.add_layer_button(layer);
            has_content = true;
        }
        let timed: Vec<_> = layers.iter().copied().filter(|l| l.supports_time).collect();
        if !timed.is_empty() || self.wind_available.get() {
            let heading = gtk::Label::new(Some(&tr("Model forecast")));
            heading.add_css_class("caption");
            heading.add_css_class("dim-label");
            heading.set_xalign(0.0);
            heading.set_margin_top(4);
            self.layer_list_box.append(&heading);
            has_content = true;
            for layer in timed {
                self.add_layer_button(layer);
            }
            if self.wind_available.get() {
                self.layer_list_box.append(&self.wind_toggle);
            }
        }
        self.layer_list_box.set_visible(has_content);
        self.update_model_legend();
    }

    fn ensure_layer_capabilities(&self, layer: regenschirm_core::map_layers::MapLayer) {
        if !layer.supports_time || layer.max_hours == 0 {
            return;
        }
        let Some((lat, lon)) = self.location.get() else { return; };
        if regenschirm_core::map_layers::cached_layer_time_capabilities(&layer).is_some() {
            return;
        }
        let key = (layer.id.to_string(), (lat, lon));
        if self.caps_in_flight.borrow().as_ref() == Some(&key) {
            return;
        }
        *self.caps_in_flight.borrow_mut() = Some(key.clone());
        let panel = self.clone();
        let layer_id = layer.id.to_string();
        glib::MainContext::default().spawn_local(async move {
            let loaded = gio::spawn_blocking(move || {
                regenschirm_core::map_layers::fetch_layer_time_capabilities(&layer)
            })
            .await;
            let still_in_flight = panel.caps_in_flight.borrow().as_ref() == Some(&key);
            if still_in_flight {
                *panel.caps_in_flight.borrow_mut() = None;
            }
            if !matches!(loaded, Ok(Some(_))) {
                return;
            }
            if panel.location.get() != Some((lat, lon))
                || panel.selected_layer.borrow().as_deref() != Some(layer_id.as_str())
            {
                return;
            }
            let current_ts = panel
                .timeline
                .borrow()
                .get(panel.slider.value() as usize)
                .map(|slot| slot.timestamp.clone());
            panel.rebuild_timeline();
            panel.apply_timeline(current_ts.as_deref(), current_ts.is_none());
        });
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
            if self.timeline.borrow().is_empty() {
                self.map_layer_area.set_visible(true);
                self.map_layer_credit.set_visible(true);
                self.fetch_map_layer_at(layer.id, None);
            }
        }
        self.ensure_layer_capabilities(layer);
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
        let location = self.location.get();
        let slots = match selected.as_deref().and_then(|id| self.current_layer(id)) {
            Some(layer) if layer.supports_time && layer.max_hours > 0 => {
                let (lat, lon) = location.unwrap_or((0.0, 0.0));
                let caps = regenschirm_core::map_layers::cached_layer_time_capabilities(&layer);
                regenschirm_core::map_layers::unified_timeline_with_capabilities(
                    &radar, &layer, lat, lon, chrono::Utc::now(), caps.as_ref(),
                )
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
            self.update_precip_for_slot(None);
            self.update_radar_areas();
            self.update_model_legend();
            return;
        }
        let start = preferred
            .and_then(|ts| timeline_slot_index(&self.timeline.borrow(), ts))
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
        let radius = regenschirm_core::settings::radar_radius_m(
            &self.settings.string("radar-coverage"),
        ) as f64;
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

    fn stations_bbox(&self) -> Option<(f64, f64, f64, f64)> {
        let w = self.map.width() as f64;
        let h = self.map.height() as f64;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let points = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h), (w / 2.0, h / 2.0)];
        let mut coords = Vec::with_capacity(points.len());
        for (x, y) in points {
            let (lat, lon) = self.viewport.widget_coords_to_location(&self.map, x, y);
            if lat.is_finite() && lon.is_finite() {
                coords.push((lat, lon));
            }
        }
        let centre = self
            .viewport
            .widget_coords_to_location(&self.map, w / 2.0, h / 2.0);
        station_bbox_from_points(&coords, centre, 0.05)
    }

    fn on_viewport_changed(&self) {
        let Some((north, south, west, east)) = self.stations_bbox() else { return; };
        let available = regenschirm_core::stations::available_in_bbox(north, south, west, east);
        if !available {
            if self.stations_toggle.is_active() {
                self.stations_toggle.set_active(false);
            }
            self.stations_toggle.set_visible(false);
        } else {
            self.stations_toggle.set_visible(true);
            if self.stations_toggle.is_active() {
                self.schedule_stations_fetch();
            }
        }
        let road_available = self.road_available.get()
            && road_weather::available_in_bbox(north, south, west, east);
        if !road_available {
            if self.road_toggle.is_active() {
                self.road_toggle.set_active(false);
            }
            self.road_toggle.set_visible(false);
        } else {
            self.road_toggle.set_visible(true);
            if self.road_toggle.is_active() {
                self.schedule_road_fetch();
            }
        }
        self.layer_btn
            .set_visible(self.has_other_layers.get() || available || road_available);
    }

    fn set_stations_visible(&self, on: bool) {
        self.stations_area.set_visible(on);
        self.stations_credit.set_visible(on && !self.stations_credit.text().is_empty());
        if !on {
            self.stations_gen.set(self.stations_gen.get().wrapping_add(1));
            if let Some(id) = self.stations_timer.borrow_mut().take() {
                id.remove();
            }
            return;
        }
        self.schedule_stations_fetch();
    }

    fn schedule_stations_fetch(&self) {
        if let Some(id) = self.stations_timer.borrow_mut().take() {
            id.remove();
        }
        let this = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            *this.stations_timer.borrow_mut() = None;
            this.fetch_stations();
        });
        *self.stations_timer.borrow_mut() = Some(id);
    }

    fn fetch_stations(&self) {
        let Some((north, south, west, east)) = self.stations_bbox() else { return; };
        let zoom = self.viewport.zoom_level();
        let generation = self.stations_gen.get().wrapping_add(1);
        self.stations_gen.set(generation);
        let clusters_ref = self.stations_clusters.clone();
        let area = self.stations_area.clone();
        let credit = self.stations_credit.clone();
        let gen_ref = self.stations_gen.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                regenschirm_core::stations::fetch_clusters_with_providers(
                    north, south, west, east, zoom,
                )
            })
            .await;
            if gen_ref.get() != generation {
                return;
            }
            match result {
                Ok(Ok((clusters, providers))) => {
                    *clusters_ref.borrow_mut() = clusters;
                    area.queue_draw();
                    let credits = regenschirm_core::stations::provider_credits(&providers);
                    if credits.is_empty() {
                        credit.set_text("");
                        credit.set_visible(false);
                    } else {
                        let names: Vec<&str> = credits.iter().map(|(name, _)| *name).collect();
                        credit.set_text(&tr_fmt("Station data: {sources}", &[("sources", &names.join(" · "))]));
                        credit.set_visible(area.is_visible());
                    }
                }
                Ok(Err(error)) => eprintln!("regenschirm: stations: {error}"),
                Err(_) => eprintln!("regenschirm: stations task failed"),
            }
        });
    }

    fn set_road_visible(&self, on: bool) {
        self.road_area.set_visible(on);
        self.road_credit.set_visible(false);
        if !on {
            self.road_gen.set(self.road_gen.get().wrapping_add(1));
            if let Some(id) = self.road_timer.borrow_mut().take() {
                id.remove();
            }
            return;
        }
        self.schedule_road_fetch();
    }

    fn schedule_road_fetch(&self) {
        if let Some(id) = self.road_timer.borrow_mut().take() {
            id.remove();
        }
        let this = self.clone();
        let id = glib::timeout_add_local_once(Duration::from_millis(250), move || {
            *this.road_timer.borrow_mut() = None;
            this.fetch_road_weather();
        });
        *self.road_timer.borrow_mut() = Some(id);
    }

    fn fetch_road_weather(&self) {
        let Some((north, south, west, east)) = self.stations_bbox() else { return; };
        let zoom = self.viewport.zoom_level();
        let generation = self.road_gen.get().wrapping_add(1);
        self.road_gen.set(generation);
        let clusters_ref = self.road_clusters.clone();
        let area = self.road_area.clone();
        let gen_ref = self.road_gen.clone();
        let credit_ref = self.road_credit.clone();
        let toggle_ref = self.road_toggle.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                road_weather::fetch_clusters_with_attribution(
                    north, south, west, east, zoom, chrono::Utc::now(),
                )
            })
            .await;
            if gen_ref.get() != generation {
                return;
            }
            match result {
                Ok(Ok(result)) => {
                    *clusters_ref.borrow_mut() = result.clusters;
                    credit_ref.set_markup(&road_credit_markup(&result.attribution));
                    credit_ref.set_visible(toggle_ref.is_active() && !result.attribution.is_empty());
                    area.queue_draw();
                }
                Ok(Err(error)) => eprintln!("regenschirm: road weather: {error}"),
                Err(_) => eprintln!("regenschirm: road weather task failed"),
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
                    let current_slot = this
                        .timeline
                        .borrow()
                        .get(this.slider.value() as usize)
                        .cloned();
                    let current_model = current_slot.as_ref().is_some_and(|slot| slot.is_model);
                    let precip_waiting = current_slot.as_ref().is_some_and(precip_slot_eligible)
                        && this.precip_toggle.is_active()
                        && this.precip_available.get()
                        && this.precip_loading.get()
                        && this.precip_wanted.borrow().as_deref()
                            != this.precip_key.borrow().as_deref();
                    if (current_model && this.map_layer_loading.get()) || precip_waiting {
                        // Wait for the visible forecast/precipitation image instead
                        // of skipping over unloaded slots.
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
        fill_precip_legend_content(
            &self.legend_precip,
            &self.precip_toggle,
            lat,
            lon,
            self.units.get().comma,
        );
        self.update_wind_legend();
        self.rebuild_layer_buttons(lat, lon);
        self.rebuild_timeline();
        self.recenter_btn.set_sensitive(true);
        self.map.go_to_full(lat, lon, DEFAULT_ZOOM);
        self.on_viewport_changed();
        let Some(viewport) = self.map.viewport() else { return; };
        if let Some(old) = self.marker_layer.borrow_mut().take() {
            self.map.remove_layer(&old);
        }
        let layer = shumate::MarkerLayer::new(&viewport);
        let marker = shumate::Marker::builder().latitude(lat).longitude(lon).build();
        layer.add_marker(&marker);
        self.map.add_layer(&layer);
        *self.marker_layer.borrow_mut() = Some(layer);
        if self.wind_toggle.is_active() && self.wind_available.get() {
            let slot = self
                .timeline
                .borrow()
                .get(self.slider.value() as usize)
                .map(|slot| slot.timestamp.clone());
            self.fetch_wind_for_slot(slot.as_deref());
        }
    }

    /// Show only the map layers the provider supplies. The playbar (radar
    /// timeline), rain toggle, intensity legend and radar-coverage note only
    /// appear with radar; warning polygons and lightning work without it.
    pub fn set_layers_available(
        &self,
        radar: bool,
        warnings: bool,
        storms: bool,
        map_layers: bool,
        road_weather_available: bool,
        precip_type_radar: bool,
        wind_particles: bool,
    ) {
        self.road_available.set(road_weather_available);
        self.precip_available.set(precip_type_radar);
        self.wind_available.set(wind_particles);
        self.has_other_layers
            .set(radar || warnings || storms || map_layers || precip_type_radar || wind_particles);
        self.layer_btn.set_visible(
            self.has_other_layers.get()
                || road_weather_available
                || self.stations_toggle.is_visible()
                || self.road_toggle.is_visible(),
        );
        self.radar_available.set(radar);
        self.layer_list_box.set_visible(
            (map_layers && !self.layer_buttons.borrow().is_empty()) || wind_particles,
        );
        self.precip_toggle.set_visible(precip_type_radar);
        if !precip_type_radar {
            if self.precip_toggle.is_active() {
                self.precip_toggle.set_active(false);
            }
            *self.precip_wanted.borrow_mut() = None;
            self.precip_showing.set(false);
            self.precip_area.set_visible(false);
        }
        self.wind_toggle.set_visible(wind_particles);
        if !wind_particles {
            if self.wind_toggle.is_active() {
                self.wind_toggle.set_active(false);
            } else {
                self.stop_wind_timer();
            }
            self.wind_area.set_visible(false);
            self.wind_particles.borrow_mut().clear();
        }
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
        if !road_weather_available {
            if self.road_toggle.is_active() {
                self.road_toggle.set_active(false);
            }
            self.road_toggle.set_visible(false);
        }
        self.update_model_legend();
        self.refresh_storm_monitor();
        self.on_viewport_changed();
    }

    fn update_radar_areas(&self) {
        let rain_on = self.rain_toggle.is_active();
        let precip = self.precip_showing.get();
        self.radar_area.set_visible(rain_on && !precip);
        self.precip_area.set_visible(precip);
    }

    fn on_precip_toggled(&self) {
        let slot = self.timeline.borrow().get(self.slider.value() as usize).cloned();
        self.update_precip_for_slot(slot.as_ref());
        self.update_radar_areas();
        self.update_model_legend();
    }

    fn update_precip_for_slot(&self, slot: Option<&regenschirm_core::map_layers::TimelineSlot>) {
        let mode = self.precip_toggle.is_active()
            && self.precip_available.get()
            && slot.is_some_and(precip_slot_eligible);
        let Some(slot) = slot.filter(|_| mode) else {
            *self.precip_wanted.borrow_mut() = None;
            self.precip_showing.set(false);
            self.precip_gen.set(self.precip_gen.get().wrapping_add(1));
            self.precip_image.borrow_mut().take();
            self.precip_cache_surface.borrow_mut().clear();
            *self.precip_key.borrow_mut() = None;
            self.precip_area.queue_draw();
            return;
        };
        let Some((lat, lon)) = self.location.get() else {
            *self.precip_wanted.borrow_mut() = None;
            return;
        };
        let radius = regenschirm_core::settings::radar_radius_m(
            &self.settings.string("radar-coverage"),
        ) as f64;
        let key = format!("{lat}|{lon}|{radius}|{}", slot.timestamp);
        *self.precip_wanted.borrow_mut() = Some(key.clone());
        if self.precip_key.borrow().as_deref() == Some(key.as_str())
            && self.precip_image.borrow().is_some()
        {
            self.precip_showing.set(true);
            return;
        }
        if let Some(image) = self.precip_cache.borrow().get(&key).cloned() {
            self.precip_gen.set(self.precip_gen.get().wrapping_add(1));
            *self.precip_image.borrow_mut() = Some(image);
            *self.precip_key.borrow_mut() = Some(key);
            self.precip_showing.set(true);
            self.precip_cache_surface.borrow_mut().clear();
            self.precip_area.queue_draw();
            return;
        }
        if self.precip_loading.get() {
            return;
        }
        self.precip_loading.set(true);
        let time = slot.timestamp.clone();
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                precip_type::fetch_for_timestamp(lat, lon, radius, Some(&time), 768)
            })
            .await;
            let loaded = match result {
                Ok(Ok(Some(frame))) => {
                    if !frame.fallback {
                        let mut cache = this.precip_cache.borrow_mut();
                        if cache.len() >= 16 && !cache.contains_key(&key) {
                            if let Some(old) = cache.keys().next().cloned() {
                                cache.remove(&old);
                            }
                        }
                        cache.insert(key.clone(), frame.image.clone());
                    }
                    Some(frame)
                }
                Ok(Ok(None)) => {
                    eprintln!("regenschirm: precipitation type: no data for this radar slot");
                    None
                }
                Ok(Err(error)) => {
                    eprintln!("regenschirm: precipitation type: {error}");
                    None
                }
                Err(_) => {
                    eprintln!("regenschirm: precipitation type task failed");
                    None
                }
            };
            this.precip_loading.set(false);
            let wanted = this.precip_wanted.borrow().clone();
            if wanted.as_deref() == Some(key.as_str()) {
                if let Some(frame) = loaded {
                    this.precip_gen.set(this.precip_gen.get().wrapping_add(1));
                    *this.precip_image.borrow_mut() = Some(frame.image);
                    *this.precip_key.borrow_mut() =
                        if frame.fallback { None } else { Some(key) };
                    this.precip_showing.set(true);
                    this.precip_cache_surface.borrow_mut().clear();
                    this.precip_area.queue_draw();
                    this.update_radar_areas();
                    this.update_model_legend();
                } else {
                    this.precip_image.borrow_mut().take();
                    *this.precip_key.borrow_mut() = None;
                    this.precip_cache_surface.borrow_mut().clear();
                    this.precip_showing.set(false);
                    this.update_radar_areas();
                    this.update_model_legend();
                }
            } else if wanted.is_some() {
                let current = this.timeline.borrow().get(this.slider.value() as usize).cloned();
                this.update_precip_for_slot(current.as_ref());
            }
        });
    }

    /// Update the units used by map legends (called when the user changes them).
    pub fn set_units(&self, units: Units) {
        self.units.set(units);
        self.update_wind_legend();
        self.update_model_legend();
    }

    fn update_wind_legend(&self) {
        let attribution = self
            .location
            .get()
            .and_then(|(lat, lon)| wind_field::attribution_for(lat, lon));
        fill_wind_legend_content(&self.legend_wind, &self.units.get(), attribution);
        let label = tr("Wind flow");
        self.wind_toggle.set_tooltip_text(Some(&match attribution {
            Some(attribution) => format!("{label} · {attribution}"),
            None => label,
        }));
    }

    fn set_wind_flow_active(&self, on: bool) {
        let on = on && self.wind_available.get();
        if !on {
            self.stop_wind_timer();
            self.wind_gen.set(self.wind_gen.get().wrapping_add(1));
            self.wind_pending.borrow_mut().take();
            self.wind_key.borrow_mut().take();
            self.wind_area.set_visible(false);
            self.wind_particles.borrow_mut().clear();
            self.update_model_legend();
            return;
        }
        self.wind_area.set_visible(true);
        self.wind_area.queue_draw();
        let slot = self.timeline.borrow().get(self.slider.value() as usize).cloned();
        self.fetch_wind_for_slot(slot.as_ref().map(|slot| slot.timestamp.as_str()));
        if self.map.is_mapped() {
            self.start_wind_timer();
        }
        self.update_model_legend();
    }

    fn wind_request_key(&self, time_iso: Option<&str>) -> Option<String> {
        let (lat, lon) = self.location.get()?;
        let radius = regenschirm_core::settings::radar_radius_m(
            &self.settings.string("radar-coverage"),
        ) as f64;
        Some(format!(
            "{}|{lat:.4}|{lon:.4}|{radius:.0}",
            wind_field::hour_key(time_iso)
        ))
    }

    fn fetch_wind_for_slot(&self, time_iso: Option<&str>) {
        if !self.wind_toggle.is_active() || !self.wind_available.get() {
            return;
        }
        let Some((lat, lon)) = self.location.get() else { return; };
        let radius = regenschirm_core::settings::radar_radius_m(
            &self.settings.string("radar-coverage"),
        ) as f64;
        let Some(key) = self.wind_request_key(time_iso) else { return; };
        if self.wind_pending.borrow().is_some()
            || self.wind_key.borrow().as_deref() == Some(key.as_str())
        {
            return;
        }
        *self.wind_key.borrow_mut() = Some(key.clone());
        *self.wind_pending.borrow_mut() = Some(key.clone());
        let generation = self.wind_gen.get().wrapping_add(1);
        self.wind_gen.set(generation);
        let time = time_iso.map(str::to_string);
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            let result = gio::spawn_blocking(move || {
                wind_field::fetch(lat, lon, radius, time.as_deref())
            })
            .await;
            if this.wind_gen.get() != generation {
                return;
            }
            this.wind_pending.borrow_mut().take();
            match result {
                Ok(Ok(grid)) => {
                    *this.wind_grid.borrow_mut() = Some(grid);
                    this.wind_area.queue_draw();
                    this.start_wind_timer();
                }
                Ok(Err(error)) => {
                    eprintln!("regenschirm: wind flow: {error}");
                    this.clear_wind_grid();
                }
                Err(_) => {
                    eprintln!("regenschirm: wind flow task failed");
                    this.clear_wind_grid();
                }
            }
            if this.wind_toggle.is_active() && this.wind_available.get() {
                let slot = this
                    .timeline
                    .borrow()
                    .get(this.slider.value() as usize)
                    .map(|slot| slot.timestamp.clone());
                if this.wind_request_key(slot.as_deref()).as_deref() != Some(key.as_str()) {
                    this.fetch_wind_for_slot(slot.as_deref());
                }
            }
        });
    }

    /// Retry the current wind slot after a manual refresh.
    pub fn refresh_wind(&self) {
        *self.wind_key.borrow_mut() = None;
        *self.wind_pending.borrow_mut() = None;
        let slot = self
            .timeline
            .borrow()
            .get(self.slider.value() as usize)
            .map(|slot| slot.timestamp.clone());
        self.fetch_wind_for_slot(slot.as_deref());
    }

    fn clear_wind_grid(&self) {
        self.wind_grid.borrow_mut().take();
        self.wind_particles.borrow_mut().clear();
        self.stop_wind_timer();
        self.wind_area.queue_draw();
    }

    fn start_wind_timer(&self) {
        if self.wind_timer.borrow().is_some()
            || !self.wind_toggle.is_active()
            || !self.wind_available.get()
            || !self.map.is_mapped()
            || self.wind_grid.borrow().is_none()
        {
            return;
        }
        let this = self.clone();
        let id = glib::timeout_add_local(Duration::from_millis(33), move || {
            if !this.wind_toggle.is_active()
                || !this.wind_available.get()
                || !this.map.is_mapped()
            {
                *this.wind_timer.borrow_mut() = None;
                return glib::ControlFlow::Break;
            }
            this.tick_wind();
            glib::ControlFlow::Continue
        });
        *self.wind_timer.borrow_mut() = Some(id);
    }

    fn stop_wind_timer(&self) {
        if let Some(id) = self.wind_timer.borrow_mut().take() {
            id.remove();
        }
    }

    fn tick_wind(&self) {
        let grid = self.wind_grid.borrow();
        let Some(grid) = grid.as_ref() else { return; };
        let Some((north, south, west, east)) = self.stations_bbox() else { return; };
        let mut particles = self.wind_particles.borrow_mut();
        let mut rng = self.wind_rng.borrow_mut();
        step_wind_particles(
            &mut particles,
            grid,
            (north, south, west, east),
            self.viewport.zoom_level(),
            0.033,
            &mut rng,
        );
        drop(rng);
        drop(particles);
        if self.wind_area.is_visible() {
            self.wind_area.queue_draw();
        }
    }
    /// Subtle shared-quota counter under the coverage note (KNMI radar).
    pub fn set_quota_note(&self, note: Option<String>) {
        self.quota_note.set_text(note.as_deref().unwrap_or(""));
        self.quota_note.set_visible(note.is_some() && self.radar_available.get());
    }

    pub fn update_storms(&self, data: StormData) {
        let has_areas = data.has_areas();
        *self.storms.borrow_mut() = data;
        self.rebuild_storm_entries();
        self.legend_area.set_visible(
            has_areas && self.storm_toggle.is_visible() && self.storm_toggle.is_active(),
        );
        self.storm_area.queue_draw();
    }

    fn rebuild_storm_entries(&self) {
        let units = crate::units::from_settings(&self.settings);
        let entries = self
            .location
            .get()
            .map(|(lat, lon)| self.storms.borrow().monitor_entries(lat, lon, chrono::Utc::now(), &units))
            .unwrap_or_default();
        *self.storm_monitor_entries.borrow_mut() = entries;
        self.refresh_storm_monitor();
    }

    /// Recompute storm monitor rows after a unit change.
    pub fn refresh_units(&self) {
        self.rebuild_storm_entries();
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
        if let Some(layer) = self
            .selected_layer
            .borrow()
            .as_deref()
            .and_then(|id| self.current_layer(id))
        {
            self.ensure_layer_capabilities(layer);
        }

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
            self.update_precip_for_slot(None);
            self.update_radar_areas();
            self.update_model_legend();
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

        let auto_start = first && self.autoplay.get() && len > 1 && !self.user_frame.get();
        if !self.playing.get() {
            // Keep the timestamp the user picked; fall back to "now" when it
            // has dropped out of the window.
            let picked = if !self.user_frame.get() {
                None
            } else {
                previous_ts
                    .as_deref()
                    .and_then(|ts| timeline_slot_index(&self.timeline.borrow(), ts))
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
            self.update_precip_for_slot(None);
            self.update_radar_areas();
            self.update_model_legend();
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
                .position(|timestamp| same_instant(timestamp, &slot.timestamp));
            self.current_frame.set(radar_idx);
            self.radar_area.queue_draw();
        }
        self.update_precip_for_slot(Some(&slot));
        self.update_radar_areas();
        if self.wind_toggle.is_active() && self.wind_available.get() {
            self.fetch_wind_for_slot(Some(slot.timestamp.as_str()));
        }
        if let Some(ts) = crate::api::parse_ts(&slot.timestamp) {
            self.storm_bucket.set(Some(storms::bucket_epoch(ts.timestamp())));
            let clock = self.units.get().clock(&ts);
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

fn road_popover(station: &RoadStation, units: Units) -> (gtk::Popover, gtk::Box) {
    let pop = gtk::Popover::new();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    outer.set_size_request(360, -1);
    outer.set_margin_top(10);
    outer.set_margin_bottom(10);
    outer.set_margin_start(12);
    outer.set_margin_end(12);
    let title = gtk::Label::new(Some(&station.name));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_max_width_chars(44);
    outer.append(&title);
    let mut meta = Vec::new();
    if let Some(kind) = station.road_type {
        meta.push(kind.label());
    }
    if let Some(surface) = station.surface {
        meta.push(surface.label());
    }
    if let Some(height) = station.elevation_m.filter(|h| h.is_finite()) {
        meta.push(tr_fmt("Elevation {h} m", &[("h", &units.number(height, 0))]));
    }
    if !meta.is_empty() {
        let sub = gtk::Label::new(Some(&meta.join(" · ")));
        sub.add_css_class("caption");
        sub.add_css_class("dim-label");
        sub.set_xalign(0.0);
        sub.set_wrap(true);
        outer.append(&sub);
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let loading = gtk::Label::new(Some(&tr("Loading…")));
    loading.add_css_class("dim-label");
    loading.set_xalign(0.0);
    body.append(&loading);
    outer.append(&body);
    pop.set_child(Some(&outer));
    (pop, body)
}

fn road_risk_hex(risk: road_weather::IceRisk) -> String {
    let (r, g, b) = road_risk_color(risk);
    format!(
        "#{:02x}{:02x}{:02x}",
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn road_credit_markup(attribution: &str) -> String {
    let escaped = |text: &str| glib::markup_escape_text(text).to_string();
    let mut markup = format!(
        "<span foreground=\"#2E7D32\">●</span> {}  <span foreground=\"#F59E0B\">●</span> {}  <span foreground=\"#E01B24\">●</span> {}  · {}",
        escaped(&tr("Normal")),
        escaped(&tr("Caution")),
        escaped(&tr("Ice risk")),
        escaped(&tr("Road weather")),
    );
    if !attribution.is_empty() {
        markup.push_str(&format!(" · {}", escaped(attribution)));
    }
    markup
}

fn clear_body(body: &gtk::Box) {
    while let Some(child) = body.first_child() {
        body.remove(&child);
    }
}

fn fill_road_popover(body: &gtk::Box, detail: &RoadStationDetail, units: Units) {
    clear_body(body);
    station_row(body, &tr("Current condition"), &detail.current_condition.label());
    let risk_label = gtk::Label::new(None);
    risk_label.set_markup(&format!(
        "<span foreground=\"{}\" weight=\"bold\">● {}</span>",
        road_risk_hex(detail.current_risk),
        glib::markup_escape_text(&detail.current_risk.label()),
    ));
    risk_label.set_halign(gtk::Align::Start);
    body.append(&risk_label);

    if let Some(obs) = &detail.current {
        let text = road_weather::format_observation(obs, &units);
        if !text.time_text.is_empty() {
            station_row(body, &tr("Updated"), &text.time_text);
        }
        if let Some(value) = &text.road_temp_text {
            station_row(body, &tr("Road temperature"), value);
        }
        if let Some(value) = &text.air_temp_text {
            station_row(body, &tr("Temperature"), value);
        }
        if let Some(value) = &text.dew_point_text {
            station_row(body, &tr("Dew point"), value);
        }
        if let Some(value) = &text.friction_text {
            station_row(body, &tr("Friction"), value);
        }
        if !text.precip_text.is_empty() {
            station_row(body, &tr("Precipitation"), &text.precip_text);
        }
    }

    if !detail.hours.is_empty() {
        let heading = gtk::Label::new(Some(&tr("Next 24 hours")));
        heading.add_css_class("heading");
        heading.set_xalign(0.0);
        heading.set_margin_top(6);
        body.append(&heading);

        let grid = gtk::Grid::new();
        grid.set_column_spacing(10);
        grid.set_row_spacing(2);
        for (col, text) in [
            tr("Time"),
            tr("Road temperature"),
            tr("Temperature"),
            tr("Dew point"),
            tr("Condition"),
        ]
        .into_iter()
        .enumerate()
        {
            let label = gtk::Label::new(Some(&text));
            label.add_css_class("caption");
            label.add_css_class("dim-label");
            label.set_xalign(0.0);
            grid.attach(&label, col as i32, 0, 1, 1);
        }
        for (row, hour) in detail.hours.iter().take(24).enumerate() {
            let text = road_weather::format_hour(hour, &units);
            let cells = [
                text.time_text,
                text.road_temp_text.unwrap_or_else(|| "–".into()),
                text.air_temp_text.unwrap_or_else(|| "–".into()),
                text.dew_point_text.unwrap_or_else(|| "–".into()),
                text.condition_label,
            ];
            for (col, value) in cells.into_iter().enumerate() {
                let label = gtk::Label::new(Some(&value));
                label.add_css_class("caption");
                label.set_xalign(0.0);
                grid.attach(&label, col as i32, row as i32 + 1, 1, 1);
            }
        }
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_min_content_height(120);
        scroll.set_max_content_height(240);
        scroll.set_child(Some(&grid));
        body.append(&scroll);
    }

    if !detail.attribution.is_empty() {
        let credit = gtk::Label::new(Some(&detail.attribution));
        credit.add_css_class("caption");
        credit.add_css_class("dim-label");
        credit.set_xalign(0.0);
        credit.set_margin_top(6);
        body.append(&credit);
    }
}

fn show_storm_monitor(
    parent: &impl IsA<gtk::Widget>,
    entries: &[regenschirm_core::storms::StormMonitorEntry],
    map: &shumate::Map,
    units: Units,
) {
    let win = adw::PreferencesDialog::builder().title(&tr("Storm monitor")).build();
    win.set_search_enabled(false);
    win.set_content_width(460);
    win.set_content_height(520);
    win.set_size_request(320, 280);
    let page = adw::PreferencesPage::new();
    let group = adw::PreferencesGroup::new();
    for entry in entries {
        let row = adw::ActionRow::new();
        let distance = format!(
            "{} km {}",
            units.number(entry.distance_km, 0),
            entry.direction_from_user,
        );
        row.set_title(&format!("{} · {}", entry.category_label, distance));
        let mut details = Vec::new();
        if !entry.detail_line.is_empty() {
            details.push(entry.detail_line.clone());
        }
        for extra in [
            entry.movement_text.as_deref(),
            entry.lightning_text.as_deref(),
            entry.hail_text.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        {
            details.push(extra.to_string());
        }
        row.set_subtitle(&details.join(" · "));
        row.set_activatable(true);
        let dot = gtk::Label::new(None);
        dot.set_markup(&format!("<span foreground=\"{}\">●</span>", entry.color_hex));
        row.add_prefix(&dot);
        let win_weak = win.downgrade();
        let map = map.clone();
        let (lat, lon) = (entry.lat, entry.lon);
        row.connect_activated(move |_| {
            map.go_to_full(lat, lon, 9.0);
            if let Some(win) = win_weak.upgrade() {
                let _ = win.close();
            }
        });
        group.add(&row);
    }
    page.add(&group);
    win.add(&page);
    win.present(Some(parent));
}

fn fill_precip_legend_content(
    box_: &gtk::Box,
    toggle: &gtk::ToggleButton,
    lat: f64,
    lon: f64,
    comma: bool,
) {
    while let Some(child) = box_.first_child() {
        box_.remove(&child);
    }
    let Some(legend) = precip_type::legend_for(lat, lon) else {
        toggle.set_tooltip_text(Some(&tr("Precipitation type")));
        return;
    };
    let attribution = precip_type::attribution_for(lat, lon).unwrap_or("");
    toggle.set_tooltip_text(Some(&if attribution.is_empty() {
        tr("Precipitation type")
    } else {
        format!("{} · {attribution}", tr("Precipitation type"))
    }));
    box_.append(&model_legend_for(&legend, comma));
    if !attribution.is_empty() {
        let credit = gtk::Label::new(Some(attribution));
        credit.add_css_class("caption");
        credit.add_css_class("dim-label");
        credit.set_xalign(0.0);
        box_.append(&credit);
    }
}

fn fill_wind_legend_content(box_: &gtk::Box, units: &Units, attribution: Option<&str>) {
    while let Some(child) = box_.first_child() {
        box_.remove(&child);
    }
    let legend = wind_field::wind_flow_legend(units);
    box_.append(&model_legend_for(&legend, units.comma));
    if let Some(attribution) = attribution {
        let credit = gtk::Label::new(Some(&format!(
            "{} · {}", tr("Wind flow"), attribution,
        )));
        credit.add_css_class("caption");
        credit.add_css_class("dim-label");
        credit.set_xalign(0.0);
        box_.append(&credit);
    }
}

fn fetch_station_detail(
    lat: f64,
    lon: f64,
) -> Result<(crate::api::CurrentResponse, crate::api::WeatherResponse), String> {
    let now_utc = chrono::Utc::now();
    let offset = regenschirm_core::provider::place_offset(lat, lon, now_utc);
    let today = now_utc.with_timezone(&offset).date_naive();
    let last_day = today + chrono::Duration::days(10);
    let date = format!("{}T00:00:00{}", today, offset);
    let last = format!("{}T00:00:00{}", last_day, offset);
    let tz = offset.to_string();
    let cur = crate::api::current_weather(lat, lon, &tz)?;
    let weather = crate::api::weather(
        crate::cache::instance(),
        lat,
        lon,
        &date,
        &last,
        &tz,
        false,
        false,
    )?;
    Ok((cur, weather))
}

fn station_popover(name: &str, elevation_m: Option<f64>, units: Units) -> (gtk::Popover, gtk::Box) {
    let pop = gtk::Popover::new();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    outer.set_size_request(320, -1);
    outer.set_margin_top(10);
    outer.set_margin_bottom(10);
    outer.set_margin_start(12);
    outer.set_margin_end(12);
    let title = gtk::Label::new(Some(name));
    title.add_css_class("heading");
    title.set_xalign(0.0);
    title.set_wrap(true);
    title.set_max_width_chars(38);
    outer.append(&title);
    if let Some(h) = elevation_m.filter(|h| h.is_finite()) {
        let sub = gtk::Label::new(Some(&tr_fmt("Elevation {h} m", &[("h", &units.number(h, 0))])));
        sub.add_css_class("caption");
        sub.add_css_class("dim-label");
        sub.set_xalign(0.0);
        outer.append(&sub);
    }
    let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
    let loading = gtk::Label::new(Some(&tr("Loading…")));
    loading.add_css_class("dim-label");
    loading.set_xalign(0.0);
    body.append(&loading);
    outer.append(&body);
    pop.set_child(Some(&outer));
    (pop, body)
}

fn station_row(body: &gtk::Box, label: &str, value: &str) {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    let l = gtk::Label::new(Some(label));
    l.add_css_class("dim-label");
    l.set_xalign(0.0);
    l.set_hexpand(true);
    let v = gtk::Label::new(Some(value));
    v.set_xalign(1.0);
    v.set_wrap(true);
    v.set_justify(gtk::Justification::Right);
    row.append(&l);
    row.append(&v);
    body.append(&row);
}

fn fill_station_popover(
    body: &gtk::Box,
    cur: &crate::api::CurrentResponse,
    weather: &crate::api::WeatherResponse,
    units: Units,
) {
    clear_body(body);
    let w = &cur.weather;
    if let Some(cond) = w.condition.as_deref().filter(|s| !s.is_empty()) {
        let label = regenschirm_core::viewmodel::condition_text(Some(cond));
        let head = gtk::Label::new(Some(&label));
        head.add_css_class("heading");
        head.set_xalign(0.0);
        body.append(&head);
    }
    if let Some(ts) = crate::api::parse_ts(&w.timestamp) {
        let time = gtk::Label::new(Some(&units.clock(&ts)));
        time.add_css_class("caption");
        time.add_css_class("dim-label");
        time.set_xalign(0.0);
        body.append(&time);
    }
    if let Some(temp) = w.temperature {
        let mut value = units.temperature(temp);
        let feels = crate::units::apparent_temperature(
            temp,
            w.relative_humidity,
            w.wind_speed_10,
        );
        value.push_str(" · ");
        value.push_str(&tr_fmt("Feels like {temp}", &[("temp", &units.temperature(feels))]));
        station_row(body, &tr("Temperature"), &value);
    }
    if let Some(v) = w.wind_speed_10 {
        station_row(body, &tr("Wind"), &units.wind(v));
    }
    if let Some(v) = w.wind_gust_speed_10 {
        station_row(body, &tr("Gusts"), &units.wind(v));
    }
    if let Some(v) = w.relative_humidity {
        station_row(body, &tr("Humidity"), &units.percent(v));
    }
    if let Some(v) = w.pressure_msl {
        station_row(body, &tr("Pressure"), &units.pressure(v));
    }
    if let Some(v) = w.precipitation_60 {
        station_row(body, &tr("Precipitation (1 h)"), &units.precip(v));
    }
    if let Some(v) = w.visibility {
        station_row(body, &tr("Visibility"), &units.visibility(v));
    }
    if let Some(v) = w.dew_point {
        station_row(body, &tr("Dew point"), &units.temperature(v));
    }
    if let Some(v) = w.cloud_cover {
        station_row(body, &tr("Cloud cover"), &units.percent(v));
    }

    let now = chrono::Local::now().fixed_offset();
    let hourly = regenschirm_core::viewmodel::next_48(&weather.weather, now);
    if !hourly.is_empty() {
        let title = gtk::Label::new(Some(&tr("Next 48 hours")));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        title.set_margin_top(6);
        body.append(&title);
        let body_box = body.clone();
        for r in hourly.iter().take(8) {
            let time = crate::api::parse_ts(&r.timestamp)
                .map(|ts| units.clock(&ts))
                .unwrap_or_else(|| r.timestamp.clone());
            station_row(&body_box, &time, &regenschirm_core::viewmodel::hour_summary(r, &units));
        }
    }
    let days = regenschirm_core::daily::days_for(weather);
    if !days.is_empty() {
        let title = gtk::Label::new(Some(&tr("Next days")));
        title.add_css_class("heading");
        title.set_xalign(0.0);
        title.set_margin_top(6);
        body.append(&title);
        for d in days.iter().take(5) {
            let label = format!(
                "{} {}",
                regenschirm_core::viewmodel::weekday_short(d.date.weekday()),
                d.date.format("%d.%m.")
            );
            let mut parts: Vec<String> = Vec::new();
            if let (Some(lo), Some(hi)) = (d.tmin, d.tmax) {
                parts.push(format!("{} / {}", units.temperature(lo), units.temperature(hi)));
            }
            if d.precip_known {
                parts.push(units.precip(d.precip_sum));
            }
            station_row(body, &label, &parts.join(" · "));
        }
    }
}

fn station_bbox_from_points(
    points: &[(f64, f64)],
    centre: (f64, f64),
    pad: f64,
) -> Option<(f64, f64, f64, f64)> {
    if !centre.0.is_finite() {
        return None;
    }
    regenschirm_core::stations::viewport_bounds_from_points(points, centre.1, pad)
        .map(|bounds| (bounds.north, bounds.south, bounds.west, bounds.east))
}

#[cfg(test)]
mod tests {
    use super::*;
    use regenschirm_core::map_layers::TimelineSlot;

    #[test]
    fn station_bbox_wraps_antimeridian_and_clamps_world_view() {
        let points = [
            (10.0, 170.0),
            (20.0, 175.0),
            (10.0, -175.0),
            (20.0, -170.0),
            (15.0, 177.5),
        ];
        let (north, south, west, east) =
            station_bbox_from_points(&points, (15.0, 177.5), 0.05).unwrap();
        assert!((north - 20.05).abs() < 1e-9);
        assert!((south - 9.95).abs() < 1e-9);
        assert!(west > east, "dateline viewport must wrap: {west}..{east}");
        assert!((west - 169.95).abs() < 1e-9, "{west}");
        assert!((east + 169.95).abs() < 1e-9, "{east}");

        let world = [
            (-80.0, -180.0),
            (80.0, 180.0),
            (-80.0, 180.0),
            (80.0, -180.0),
            (0.0, 0.0),
        ];
        let (_, _, west, east) = station_bbox_from_points(&world, (0.0, 0.0), 0.05).unwrap();
        assert_eq!((west, east), (-180.0, 180.0));

        let narrow = [
            (10.0, 179.8),
            (20.0, -179.8),
            (10.0, -179.8),
            (20.0, 179.8),
            (15.0, 180.0),
        ];
        let (_, _, west, east) =
            station_bbox_from_points(&narrow, (15.0, 180.0), 0.05).unwrap();
        assert!(west > east, "narrow dateline view must wrap: {west}..{east}");
        assert!((west - 179.75).abs() < 1e-9, "{west}");
        assert!((east + 179.75).abs() < 1e-9, "{east}");
    }

    #[test]
    fn timeline_lookup_matches_same_instant_across_timestamp_offsets() {
        let slots = vec![
            TimelineSlot { timestamp: "2026-12-27T10:00:00Z".into(), is_model: false },
            TimelineSlot { timestamp: "2026-12-27T12:00:00+01:00".into(), is_model: true },
            TimelineSlot { timestamp: "2026-12-27T12:00:00Z".into(), is_model: true },
        ];
        assert_eq!(timeline_slot_index(&slots, "2026-12-27T11:00:00Z"), Some(1));
        assert_eq!(timeline_slot_index(&slots, "2026-12-27T12:00:00Z"), Some(2));
        assert_eq!(timeline_slot_index(&slots, "not-a-time"), None);

        let raw = vec![TimelineSlot { timestamp: "not-a-time".into(), is_model: false }];
        assert_eq!(timeline_slot_index(&raw, "not-a-time"), Some(0));
    }

    #[test]
    fn same_instant_matches_radar_frames_across_offsets() {
        assert!(same_instant("2026-12-27T12:00:00Z", "2026-12-27T13:00:00+01:00"));
        assert!(!same_instant("2026-12-27T12:00:00Z", "2026-12-27T14:00:00+01:00"));
        assert!(same_instant("not-a-time", "not-a-time"));
        assert!(!same_instant("not-a-time", "other"));
    }
}
