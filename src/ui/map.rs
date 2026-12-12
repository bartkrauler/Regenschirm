//! Weather map: OpenFreeMap vector base layer, radar precipitation overlay,
//! location marker and a time slider across the 25 radar frames (2 h back,
//! 2 h forecast).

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

const DEFAULT_ZOOM: f64 = 7.0;
const STYLE_BRIGHT_URL: &str = "https://tiles.openfreemap.org/styles/bright";
const STYLE_FIORD_URL: &str = "https://tiles.openfreemap.org/styles/fiord";
const TILEJSON_URL: &str = "https://tiles.openfreemap.org/planet";
const STYLE_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const SPRITE_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const STYLE_BODY_LIMIT: u64 = 4 * 1024 * 1024;
const TILE_BODY_LIMIT: u64 = 4 * 1024 * 1024;
const SPRITE_BODY_LIMIT: u64 = 4 * 1024 * 1024;

// ---------------- OpenFreeMap vector tiles (custom UA + file cache) ----------------

mod vector_imp {
    use super::*;
    use shumate::subclass::prelude::*;
    use std::future::Future;
    use std::pin::Pin;

    #[derive(Default)]
    pub struct VectorTileSource {
        pub url: RefCell<String>,
        pub cache_dir: RefCell<PathBuf>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for VectorTileSource {
        const NAME: &'static str = "RegenschirmVectorTileSource";
        type Type = super::VectorTileSource;
        type ParentType = shumate::DataSource;
    }
    impl ObjectImpl for VectorTileSource {}
    impl DataSourceImpl for VectorTileSource {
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
            fulfill(req.clone(), cancellable, move || fetch_vector_tile(&url, &cache, x, y, z));
            Some(req)
        }
    }
}

glib::wrapper! {
    pub struct VectorTileSource(ObjectSubclass<vector_imp::VectorTileSource>) @extends shumate::DataSource;
}

impl VectorTileSource {
    fn new(url: String, cache_dir: PathBuf) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().url.replace(url);
        obj.imp().cache_dir.replace(cache_dir);
        obj
    }

    fn set_url(&self, url: String) { self.imp().url.replace(url); }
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

fn vector_tile_path(cache_dir: &Path, url_template: &str, x: i32, y: i32, z: i32) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url_template.hash(&mut hasher);
    cache_dir.join(format!("{:016x}_{z}_{x}_{y}.pbf", hasher.finish()))
}

fn fetch_vector_tile(url_template: &str, cache_dir: &Path, x: i32, y: i32, z: i32) -> Result<Vec<u8>, String> {
    // Placeholder sources have no URL yet; a failed tile keeps the background.
    if url_template.is_empty() { return Err("tile: style not loaded yet".into()); }
    let path = vector_tile_path(cache_dir, url_template, x, y, z);
    let fresh = std::fs::metadata(&path).ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age.as_secs() < crate::cache::TILE_MAX_AGE_SECS as u64);
    if fresh {
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(bytes);
        }
    }
    let url = url_template
        .replace("{z}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{y}", &y.to_string());
    let bytes = fetch_http(&url, TILE_BODY_LIMIT)?;
    // Never cache error pages; they would poison the cache for a week.
    if bytes.first().is_some_and(|&byte| byte == b'<' || byte == b'{') {
        return Err("tile: not vector data".into());
    }
    let _ = crate::cache::write_atomic(&path, &bytes);
    Ok(bytes)
}

fn cache_file(cache_dir: &Path, url: &str, extension: &str) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    cache_dir.join(format!("ofm_{:016x}.{extension}", hasher.finish()))
}

fn fetch_http(url: &str, body_limit: u64) -> Result<Vec<u8>, String> {
    let mut resp = crate::api::http_agent()
        .get(url)
        .config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .call()
        .map_err(|e| format!("fetch {url}: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(body_limit)
        .read_to_vec()
        .map_err(|e| format!("fetch {url}: {e}"))
}

fn fetch_cached(
    url: &str, cache_dir: &Path, extension: &str, max_age_secs: u64, body_limit: u64,
) -> Result<Vec<u8>, String> {
    let path = cache_file(cache_dir, url, extension);
    let fresh = std::fs::metadata(&path).ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age.as_secs() < max_age_secs);
    if fresh {
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(bytes);
        }
    }
    match fetch_http(url, body_limit) {
        Ok(bytes) => {
            let _ = crate::cache::write_atomic(&path, &bytes);
            Ok(bytes)
        }
        // A stale copy still draws a map while the network is down.
        Err(error) => std::fs::read(&path).map_err(|_| error),
    }
}

struct SpritePage {
    json: String,
    png: Vec<u8>,
    scale: f64,
}

struct PreparedStyle {
    style_json: String,
    source_name: String,
    tile_url: String,
    minzoom: u32,
    maxzoom: u32,
    sprite_base: Option<String>,
    sprites: Vec<SpritePage>,
}

fn style_url(dark: bool) -> &'static str {
    if dark { STYLE_FIORD_URL } else { STYLE_BRIGHT_URL }
}

fn load_style(cache_dir: &Path, dark: bool) -> Result<PreparedStyle, String> {
    let style = fetch_cached(style_url(dark), cache_dir, "json", STYLE_MAX_AGE_SECS, STYLE_BODY_LIMIT)?;
    let tilejson = fetch_cached(TILEJSON_URL, cache_dir, "tilejson", STYLE_MAX_AGE_SECS, STYLE_BODY_LIMIT)?;
    let style = std::str::from_utf8(&style).map_err(|e| format!("style: {e}"))?;
    let tilejson = std::str::from_utf8(&tilejson).map_err(|e| format!("tilejson: {e}"))?;
    let mut prepared = sanitize_openfreemap_style(style, tilejson)?;
    if let Some(base) = prepared.sprite_base.clone() {
        for (suffix, scale) in [("", 1.0), ("@2x", 2.0)] {
            let json_url = format!("{base}{suffix}.json");
            let png_url = format!("{base}{suffix}.png");
            let json = fetch_cached(&json_url, cache_dir, "json", SPRITE_MAX_AGE_SECS, SPRITE_BODY_LIMIT);
            let png = fetch_cached(&png_url, cache_dir, "png", SPRITE_MAX_AGE_SECS, SPRITE_BODY_LIMIT);
            // Icons are best-effort: a style without POI sprites still works.
            if let (Ok(json), Ok(png)) = (json, png) {
                if let Ok(json) = String::from_utf8(json) {
                    prepared.sprites.push(SpritePage { json, png, scale });
                }
            }
        }
    }
    Ok(prepared)
}

/// libshumate 1.7 accepts only one vector source with inline tile URLs, no
/// hidden layers and no arguments on `linear` interpolation. Trim the live
/// OpenFreeMap style to exactly that subset.
fn sanitize_openfreemap_style(style_json: &str, tilejson: &str) -> Result<PreparedStyle, String> {
    let mut style: serde_json::Value = serde_json::from_str(style_json)
        .map_err(|e| format!("style json: {e}"))?;
    let tilejson: serde_json::Value = serde_json::from_str(tilejson)
        .map_err(|e| format!("tilejson: {e}"))?;

    let tile_url = tilejson.get("tiles")
        .and_then(|tiles| tiles.as_array())
        .and_then(|tiles| tiles.first())
        .and_then(|tile| tile.as_str())
        .ok_or("tilejson has no tile URL")?
        .to_string();
    let minzoom = tilejson.get("minzoom").and_then(|z| z.as_u64()).unwrap_or(0) as u32;
    let maxzoom = tilejson.get("maxzoom").and_then(|z| z.as_u64()).unwrap_or(14) as u32;

    let source_name = {
        let sources = style.get("sources").and_then(|sources| sources.as_object())
            .ok_or("style has no sources")?;
        sources.iter()
            .find(|(name, source)| {
                *name == "openmaptiles"
                    && source.get("type").and_then(|kind| kind.as_str()) == Some("vector")
            })
            .or_else(|| sources.iter().find(|(_, source)| {
                source.get("type").and_then(|kind| kind.as_str()) == Some("vector")
            }))
            .map(|(name, _)| name.clone())
            .ok_or("style has no vector source")?
    };
    let sprite_base = style.get("sprite").and_then(|sprite| sprite.as_str()).map(str::to_string);

    let mut sources = serde_json::Map::new();
    sources.insert(source_name.clone(), serde_json::json!({
        "type": "vector",
        "tiles": [tile_url],
        "minzoom": minzoom,
        "maxzoom": maxzoom,
    }));
    style["sources"] = serde_json::Value::Object(sources);

    let layers = style.get_mut("layers").and_then(|layers| layers.as_array_mut())
        .ok_or("style has no layers")?;
    layers.retain(|layer| {
        let hidden = layer.get("layout")
            .and_then(|layout| layout.get("visibility"))
            .and_then(|visibility| visibility.as_str()) == Some("none");
        let foreign_source = layer.get("source").and_then(|source| source.as_str())
            .is_some_and(|source| source != source_name);
        !hidden && !foreign_source && matches!(
            layer.get("type").and_then(|kind| kind.as_str()),
            Some("background" | "fill" | "line" | "symbol")
        )
    });
    for layer in layers.iter_mut() {
        for key in ["filter", "paint", "layout"] {
            if let Some(value) = layer.get_mut(key) {
                fix_interpolate(value);
            }
        }
    }

    let style_json = serde_json::to_string(&style).map_err(|e| format!("style json: {e}"))?;
    Ok(PreparedStyle { style_json, source_name, tile_url, minzoom, maxzoom, sprite_base, sprites: Vec::new() })
}

fn fix_interpolate(value: &mut serde_json::Value) {
    if let Some(array) = value.as_array_mut() {
        if array.first().and_then(|value| value.as_str()) == Some("interpolate") {
            if let Some(spec) = array.get_mut(1).and_then(|spec| spec.as_array_mut()) {
                if spec.first().and_then(|value| value.as_str()) == Some("linear") && spec.len() > 1 {
                    spec.truncate(1);
                }
            }
        }
        for child in array.iter_mut() {
            fix_interpolate(child);
        }
    } else if let Some(object) = value.as_object_mut() {
        for child in object.values_mut() {
            fix_interpolate(child);
        }
    }
}

fn placeholder_style(dark: bool) -> String {
    let background = if dark { "#45516e" } else { "#f8f4f0" };
    format!(
        r#"{{"version":8,"sources":{{"openmaptiles":{{"type":"vector","tiles":["https://tiles.openfreemap.org/planet/{{z}}/{{x}}/{{y}}.pbf"],"minzoom":0,"maxzoom":14}}}},"layers":[{{"id":"background","type":"background","paint":{{"background-color":"{background}"}}}}]}}"#
    )
}

fn placeholder_renderer(dark: bool, source: &VectorTileSource) -> Result<shumate::VectorRenderer, glib::Error> {
    let renderer = shumate::VectorRenderer::new("regenschirm-basemap-placeholder", &placeholder_style(dark))?;
    renderer.set_data_source("openmaptiles", source);
    Ok(renderer)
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
    tile_size: u64,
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
    viewport: shumate::Viewport,
    tile_source: VectorTileSource,
    base_layer: shumate::MapLayer,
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
    time_btn: gtk::Button,
    time_label: gtk::Label,
    playing: Rc<Cell<bool>>,
    autoplay: Rc<Cell<bool>>,
    timer: Rc<RefCell<Option<glib::SourceId>>>,
    grids: Rc<RefCell<Vec<RadarGrid>>>,
    timestamps: Rc<RefCell<Vec<String>>>,
    units: Units,
    handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>>,
    dark: Rc<Cell<Option<bool>>>,
    style_gen: Rc<Cell<u64>>,
    cache_dir: PathBuf,
    location: Rc<Cell<Option<(f64, f64)>>>,
    recenter_btn: gtk::Button,
}

use super::section::Section;
use crate::units::Units;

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
                let tile_size = vp.reference_map_source()
                    .map(|source| source.tile_size() as f64)
                    .unwrap_or(512.0);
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
        scale.set_valign(gtk::Align::End);
        scale.set_margin_start(12);
        scale.set_margin_bottom(12);
        map_overlay.add_overlay(&scale);
        map_overlay.set_measure_overlay(&scale, false);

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
        let attribution = gtk::Label::new(Some("OpenFreeMap · © OpenMapTiles · Data from OpenStreetMap"));
        attribution.add_css_class("caption");
        attribution.add_css_class("dim-label");
        attribution.set_halign(gtk::Align::Start);
        attribution.set_wrap(true);
        section.content.append(&attribution);

        let marker_layer: Rc<RefCell<Option<shumate::MarkerLayer>>> = Rc::new(RefCell::new(None));
        let playing = Rc::new(Cell::new(false));
        let autoplay = Rc::new(Cell::new(false));
        let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let handler_ids: Rc<RefCell<Vec<(glib::Object, glib::SignalHandlerId)>>> =
            Rc::new(RefCell::new(Vec::new()));

        {
            let this = Self {
                section: section.clone(), map: map.clone(), viewport: viewport.clone(),
                tile_source: tile_source.clone(), base_layer: base_layer.clone(),
                radar_area: radar_area.clone(), radar_cache: radar_cache.clone(),
                current_frame: current_frame.clone(), data_gen: data_gen.clone(),
                warnings_area: warnings_area.clone(), storm_area: storm_area.clone(),
                storms: storms.clone(), warnings: warnings.clone(),
                storm_bucket: storm_bucket.clone(),
                marker_layer: marker_layer.clone(),
                slider: slider.clone(), play_btn: play_btn.clone(),
                time_btn: time_btn.clone(), time_label: time_label.clone(),
                playing: playing.clone(), autoplay: autoplay.clone(), timer: timer.clone(),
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
        }

        Self {
            section, map, viewport, tile_source, base_layer,
            radar_area, radar_cache, current_frame, data_gen,
            warnings_area, storm_area, storms, warnings, storm_bucket, marker_layer,
            slider, play_btn, time_btn, time_label, playing, autoplay, timer, grids, timestamps, units,
            handler_ids, dark, style_gen, cache_dir, location, recenter_btn,
        }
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
        self.current_frame.set(None);
        self.radar_cache.borrow_mut().clear();
        self.grids.borrow_mut().clear();
        self.timestamps.borrow_mut().clear();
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
        self.location.set(Some((lat, lon)));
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
        let idx = now_frame_index(&self.timestamps.borrow(), chrono::Utc::now()).unwrap_or(0);
        // GTK asserts when min == max, which happens on lopsided DWD answers
        // with a single frame. Show that frame with the controls disabled.
        if n > 1 {
            self.slider.set_range(0.0, (n - 1) as f64);
        }
        self.slider.set_sensitive(n > 1);
        self.play_btn.set_sensitive(n > 1);
        self.time_btn.set_sensitive(true);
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

    /// Stop playback and thumb the slider to the frame closest to now.
    fn jump_to_now(&self) {
        self.set_playing(false);
        let Some(idx) = now_frame_index(&self.timestamps.borrow(), chrono::Utc::now()) else {
            return;
        };
        if idx >= self.grids.borrow().len() {
            return;
        }
        self.slider.set_value(idx as f64);
        self.select_frame(idx);
    }
}

/// Index of the radar frame closest to `now`, falling back to the first frame
/// when no timestamp parses.
fn now_frame_index(timestamps: &[String], now: chrono::DateTime<chrono::Utc>) -> Option<usize> {
    if timestamps.is_empty() {
        return None;
    }
    timestamps
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            crate::api::parse_ts(t).map(|ts| (i, (ts.timestamp() - now.timestamp()).abs()))
        })
        .min_by_key(|(_, distance)| *distance)
        .map(|(i, _)| i)
        .or(Some(0))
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
            // The two-corner cull assumes an unrotated map; rotated corners
            // swap places and would hide visible polygons.
            if viewport.rotation().abs() < 1e-6
                && x1.is_finite() && x2.is_finite() && y1.is_finite() && y2.is_finite()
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

/// Compass needle that follows the viewport rotation and stays visible at north.
fn draw_compass(
    area: &gtk::DrawingArea,
    cr: &gtk::cairo::Context,
    w: i32,
    h: i32,
    rotation: f64,
) {
    let (wf, hf) = (w as f64, h as f64);
    if wf <= 0.0 || hf <= 0.0 {
        return;
    }
    let radius = wf.min(hf) * 0.5;
    cr.translate(wf / 2.0, hf / 2.0);
    cr.rotate(rotation);

    let fg = area.color();
    cr.new_path();
    cr.move_to(0.0, radius);
    cr.line_to(radius * 0.38, 0.0);
    cr.line_to(-radius * 0.38, 0.0);
    cr.close_path();
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.45);
    let _ = cr.fill();

    cr.new_path();
    cr.move_to(0.0, -radius);
    cr.line_to(radius * 0.38, 0.0);
    cr.line_to(-radius * 0.38, 0.0);
    cr.close_path();
    cr.set_source_rgb(0xe0 as f64 / 255.0, 0x1b as f64 / 255.0, 0x24 as f64 / 255.0);
    let _ = cr.fill();

    cr.arc(0.0, 0.0, radius * 0.12, 0.0, std::f64::consts::TAU);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.8);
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

    const TILEJSON: &str = r#"{"tiles":["https://tiles.openfreemap.org/planet/20260101_000000_pt/{z}/{x}/{y}.pbf"],"minzoom":0,"maxzoom":14}"#;

    #[test]
    fn tile_cache_key_includes_url_template() {
        let dir = Path::new("/tmp/tiles");
        let a = "https://tiles.openfreemap.org/planet/a/{z}/{x}/{y}.pbf";
        let b = "https://tiles.openfreemap.org/planet/b/{z}/{x}/{y}.pbf";
        assert_eq!(vector_tile_path(dir, a, 1, 2, 3), vector_tile_path(dir, a, 1, 2, 3));
        assert_ne!(vector_tile_path(dir, a, 1, 2, 3), vector_tile_path(dir, b, 1, 2, 3));
        assert!(vector_tile_path(dir, a, 1, 2, 3).to_string_lossy().ends_with("_3_1_2.pbf"));
    }

    #[test]
    fn style_is_reduced_to_one_vector_source() {
        let style = r##"{
            "version": 8,
            "sources": {
                "ne2_shaded": {"type": "raster", "tiles": ["https://example.test/{z}/{x}/{y}.png"]},
                "openmaptiles": {"type": "vector", "url": "https://tiles.openfreemap.org/planet"}
            },
            "sprite": "https://tiles.openfreemap.org/sprites/ofm_f384/ofm",
            "layers": [
                {"id": "background", "type": "background", "paint": {"background-color": "#fff"}},
                {"id": "water", "type": "fill", "source": "openmaptiles", "source-layer": "water"},
                {"id": "highway_ref", "type": "symbol", "source": "openmaptiles", "layout": {"visibility": "none"}},
                {"id": "glacier", "type": "fill", "source": "ne2_shaded"}
            ]
        }"##;
        let prepared = sanitize_openfreemap_style(style, TILEJSON).unwrap();
        assert_eq!(prepared.source_name, "openmaptiles");
        assert_eq!(prepared.minzoom, 0);
        assert_eq!(prepared.maxzoom, 14);
        assert_eq!(
            prepared.sprite_base.as_deref(),
            Some("https://tiles.openfreemap.org/sprites/ofm_f384/ofm")
        );
        let parsed: serde_json::Value = serde_json::from_str(&prepared.style_json).unwrap();
        let sources = parsed["sources"].as_object().unwrap();
        assert_eq!(sources.len(), 1);
        assert!(sources["openmaptiles"].get("url").is_none());
        assert_eq!(
            sources["openmaptiles"]["tiles"][0],
            "https://tiles.openfreemap.org/planet/20260101_000000_pt/{z}/{x}/{y}.pbf"
        );
        let ids: Vec<&str> = parsed["layers"].as_array().unwrap().iter()
            .map(|layer| layer["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["background", "water"]);
    }

    #[test]
    fn style_linear_interpolation_is_repaired() {
        let style = r#"{
            "version": 8,
            "sources": {"openmaptiles": {"type": "vector", "url": "x"}},
            "layers": [{
                "id": "boundary_3", "type": "line", "source": "openmaptiles",
                "paint": {"line-width": ["interpolate", ["linear", 1], ["zoom"], 7, 1, 11, 2]}
            }]
        }"#;
        let prepared = sanitize_openfreemap_style(style, TILEJSON).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&prepared.style_json).unwrap();
        assert_eq!(
            parsed["layers"][0]["paint"]["line-width"][1],
            serde_json::json!(["linear"])
        );
        assert_eq!(parsed["layers"][0]["paint"]["line-width"][2], serde_json::json!(["zoom"]));
    }

    #[test]
    fn now_frame_index_picks_closest_frame() {
        assert_eq!(now_frame_index(&[], chrono::Utc::now()), None);
        let frames = vec![
            "2026-01-01T14:00:00+00:00".to_string(),
            "2026-01-01T14:05:00+00:00".to_string(),
        ];
        let at = |value: &str| {
            chrono::DateTime::parse_from_rfc3339(value).unwrap().with_timezone(&chrono::Utc)
        };
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:04:00+00:00")), Some(1));
        // A tie keeps the earlier frame.
        assert_eq!(now_frame_index(&frames, at("2026-01-01T14:02:30+00:00")), Some(0));
        let garbage = vec!["not a timestamp".to_string()];
        assert_eq!(now_frame_index(&garbage, chrono::Utc::now()), Some(0));
    }
}
