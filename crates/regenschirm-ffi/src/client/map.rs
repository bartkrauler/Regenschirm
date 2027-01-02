use super::*;

fn translated_legend_to_ffi(
    legend: &regenschirm_core::map_layers::MapLayerLegend,
    decimal_comma: bool,
) -> FfiMapLayerLegend {
    FfiMapLayerLegend {
        style: legend.style.into(),
        unit: legend.unit.to_string(),
        period: tr(legend.period_key),
        description: tr(legend.description_key),
        stops: legend
            .stops
            .iter()
            .map(|stop| FfiLegendStop {
                color_hex: stop.color_hex.to_string(),
                label: tr(&regenschirm_core::map_layers::legend_label(
                    stop.label,
                    decimal_comma,
                )),
            })
            .collect(),
    }
}

#[uniffi::export]
impl RegenschirmClient {
    /// List optional WMS raster layers available for the active location.
    pub fn list_map_layers(&self) -> Vec<FfiMapLayerInfo> {
        let Ok((lat, lon, _)) = self.loc() else { return Vec::new(); };
        let decimal_comma = self.with_state(|s| s.units.comma);
        self.with_client_lang(|| {
            regenschirm_core::map_layers::layers(lat, lon)
                .iter()
                .map(|l| FfiMapLayerInfo {
                    id: l.id.to_string(),
                    title: tr(l.title_key),
                    attribution: l.attribution.to_string(),
                    kind: l.kind.into(),
                    supports_time: l.supports_time,
                    step_hours: l.step_hours,
                    max_hours: l.max_hours,
                    legend: translated_legend_to_ffi(&l.legend, decimal_comma),
                })
                .collect()
        })
    }

    /// Unified past (radar) -> future (WMS forecast model) timeline for one layer.
    pub fn map_layer_timeline(&self, id: String, radar_timestamps: Vec<String>) -> Vec<FfiTimelineSlot> {
        let Ok((lat, lon, _)) = self.loc() else { return Vec::new(); };
        let Some(layer) = regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .find(|l| l.id == id)
        else {
            return Vec::new();
        };
        regenschirm_core::map_layers::unified_timeline_live(&radar_timestamps, layer, lat, lon, Utc::now())
            .into_iter()
            .map(|s| FfiTimelineSlot { timestamp: s.timestamp, is_model: s.is_model })
            .collect()
    }

    pub fn road_weather_available(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
    ) -> bool {
        regenschirm_core::road_weather::available_in_bbox(north, south, west, east)
    }

    pub fn fetch_road_clusters(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
        zoom: f64,
    ) -> Result<FfiRoadClusterList, FfiError> {
        let result = regenschirm_core::road_weather::fetch_clusters_with_attribution(
            north, south, west, east, zoom, Utc::now(),
        ).map_err(err)?;
        let clusters = result
            .clusters
            .into_iter()
            .map(|cluster| FfiRoadCluster {
                lat: cluster.lat,
                lon: cluster.lon,
                count: cluster.count as u32,
                risk: cluster.risk.into(),
                id: cluster.station.map(|station| station.id),
            })
            .collect();
        Ok(FfiRoadClusterList {
            clusters,
            attribution: result.attribution,
        })
    }

    pub fn fetch_road_station_detail(
        &self,
        id: String,
    ) -> Result<Option<FfiRoadStationDetail>, FfiError> {
        let units = self.with_state(|s| s.units);
        self.with_client_lang(|| {
            let detail = regenschirm_core::road_weather::station_detail(&id, Utc::now())
                .map_err(err)?;
            Ok(detail.map(|detail| {
                let (
                    observed_time_text,
                    road_temp_text,
                    air_temp_text,
                    dew_point_text,
                    friction_text,
                    precip_text,
                ) = detail
                    .current
                    .as_ref()
                    .map(|obs| {
                        let text =
                            regenschirm_core::road_weather::format_observation(obs, &units);
                        (
                            Some(text.time_text).filter(|s| !s.is_empty()),
                            text.road_temp_text,
                            text.air_temp_text,
                            text.dew_point_text,
                            text.friction_text,
                            Some(text.precip_text).filter(|s| !s.is_empty()),
                        )
                    })
                    .unwrap_or_default();
                FfiRoadStationDetail {
                    name: detail.station.name.clone(),
                    road_type_label: detail.station.road_type.map(|t| t.label()),
                    surface_label: detail.station.surface.map(|s| s.label()),
                    elevation_m: detail.station.elevation_m,
                    current_condition: detail.current_condition.label(),
                    current_risk: detail.current_risk.into(),
                    hours: detail
                        .hours
                        .iter()
                        .map(|hour| {
                            let text = regenschirm_core::road_weather::format_hour(hour, &units);
                            FfiRoadHour {
                                time_text: text.time_text,
                                road_temp_text: text.road_temp_text,
                                air_temp_text: text.air_temp_text,
                                dew_point_text: text.dew_point_text,
                                condition_label: text.condition_label,
                                risk: text.risk.into(),
                                precip_text: text.precip_text,
                            }
                        })
                        .collect(),
                    attribution: detail.attribution,
                    observed_time_text,
                    road_temp_text,
                    air_temp_text,
                    dew_point_text,
                    friction_text,
                    precip_text,
                }
            }))
        })
    }
    /// Fetch and cluster weather-station markers inside a viewport bounding box.
    pub fn fetch_station_clusters(
        &self,
        north: f64,
        south: f64,
        west: f64,
        east: f64,
        zoom: f64,
    ) -> Result<FfiStationClusters, FfiError> {
        // Providers are sampled across the viewport in core, so panning
        // away from the active place still shows that region's stations.
        let (clusters, providers) = regenschirm_core::stations::fetch_clusters_with_providers(
            north, south, west, east, zoom,
        ).map_err(err)?;
        let clusters = clusters
            .into_iter()
            .map(|c| {
                let (id, name, elevation_m) = match c.station {
                    Some(s) => (Some(s.id), Some(s.name), s.elevation_m),
                    None => (None, None, None),
                };
                FfiStationCluster {
                    lat: c.lat,
                    lon: c.lon,
                    count: c.count as u32,
                    id,
                    name,
                    elevation_m,
                }
            })
            .collect();
        let attribution = regenschirm_core::stations::provider_credits(&providers)
            .into_iter()
            .map(|(name, url)| FfiSource {
                name: name.to_string(),
                url: url.to_string(),
            })
            .collect();
        Ok(FfiStationClusters { clusters, attribution })
    }

    /// Current observation and forecast at a station's coordinates without
    /// changing the active location (used by the map station detail view).
    pub fn fetch_station_detail(&self, lat: f64, lon: f64) -> Result<FfiStationDetail, FfiError> {
        self.with_client_lang(|| {
        let (cache, u, settings) = self.with_state(|s| {
            (s.cache.clone(), s.units, s.settings.clone())
        });
        let (date, last, tz, now_fixed) = station_detail_time(lat, lon, Utc::now());
        let cur = regenschirm_core::provider::current_weather(lat, lon, &tz).map_err(err)?;
        let weather = regenschirm_core::provider::weather(
            &cache,
            lat,
            lon,
            &date,
            &last,
            &tz,
            settings.horizon_extend,
            false,
        )
        .map_err(err)?;
        let w = &cur.weather;
        let hourly = viewmodel::next_48(&weather.weather, now_fixed)
            .iter()
            .map(|r| FfiHourlyRecord {
                timestamp: r.timestamp.clone(),
                time_text: api::parse_ts(&r.timestamp)
                    .map(|ts| u.clock(&ts))
                    .unwrap_or_else(|| r.timestamp.clone()),
                temp_text: r.temperature.map(|t| u.temperature(t)),
                summary: viewmodel::hour_summary(r, &u),
                temp_c: r.temperature,
                precip_prob: r.precipitation_probability,
                humidity: r.relative_humidity,
                wind_kmh: r.wind_speed,
                wind_dir: r.wind_direction,
                gust_kmh: r.wind_gust_speed,
                icon: r.icon.clone(),
                solar: r.solar,
                sunshine_min: r.sunshine,
                temp_p10_c: None,
                temp_p90_c: None,
                wind_text: r.wind_speed.map(|v| u.wind(v)),
                wind_dir_text: r.wind_direction.map(units::direction),
            })
            .collect();
        let daily = daily::days_for(&weather)
            .iter()
            .map(|d| FfiDailyRow {
                date: d.date.to_string(),
                weekday: viewmodel::weekday_short(d.date.weekday()),
                tmin: d.tmin,
                tmax: d.tmax,
                precip_sum: d.precip_sum,
                prob_max: d.prob_max,
                prob_text: if d.prob_known { u.percent(d.prob_max) } else { "–".into() },
                tmin_text: d.tmin.map(|v| u.temperature(v)),
                tmax_text: d.tmax.map(|v| u.temperature(v)),
                precip_text: if d.precip_known { u.precip(d.precip_sum) } else { "–".into() },
                wind_text: d.wind_max.map(|v| u.wind(v)),
                gust_text: d.gust_max.map(|v| u.wind(v)),
                sunshine_text: d.sunshine_min.map(|m| format!("{} h", u.number(m / 60.0, 1))),
                icon: d.icon.clone(),
                wind_max: d.wind_max,
                gust_max: d.gust_max,
                sunshine_min: d.sunshine_min,
                precip_q10: d.precip_q10,
                precip_q90: d.precip_q90,
                precip_range_text: d
                    .precip_q10
                    .zip(d.precip_q90)
                    .filter(|(_, hi)| *hi > 0.0)
                    .map(|(lo, hi)| format!("{} – {}", u.precip(lo), u.precip(hi))),
                periods: d
                    .periods
                    .iter()
                    .map(|p| match p {
                        Some(p) => FfiDayPeriod {
                            temp_max: p.temp_max,
                            precip_sum: p.precip_sum,
                            temp_text: p.temp_max.map(|v| u.temperature(v)),
                            precip_text: if p.precip_known { u.precip(p.precip_sum) } else { "–".into() },
                            kind: p.precip_kind.map(|k| match k {
                                daily::PrecipKind::Rain => "rain".into(),
                                daily::PrecipKind::Sleet => "sleet".into(),
                                daily::PrecipKind::Snow => "snow".into(),
                                daily::PrecipKind::Hail => "hail".into(),
                            }),
                            icon: p.icon.clone(),
                        },
                        None => FfiDayPeriod {
                            temp_max: None,
                            precip_sum: 0.0,
                            temp_text: None,
                            precip_text: u.precip(0.0),
                            kind: None,
                            icon: None,
                        },
                    })
                    .collect(),
            })
            .collect();
        Ok(FfiStationDetail {
            station: cur.primary_source().and_then(|s| s.station_name.clone()),
            condition: w
                .condition
                .as_deref()
                .map(|c| viewmodel::condition_text(Some(c))),
            icon: w.icon.clone(),
            timestamp_text: api::parse_ts(&w.timestamp).map(|ts| u.clock(&ts)),
            temp_text: w.temperature.map(|v| u.temperature(v)),
            feels_like_text: w.temperature.map(|t| {
                u.temperature(units::apparent_temperature(
                    t,
                    w.relative_humidity,
                    w.wind_speed_10,
                ))
            }),
            wind_text: w.wind_speed_10.map(|v| u.wind(v)),
            gust_text: w.wind_gust_speed_10.map(|v| u.wind(v)),
            humidity_text: w.relative_humidity.map(|v| u.percent(v)),
            pressure_text: w.pressure_msl.map(|v| u.pressure(v)),
            precipitation_text: w.precipitation_60.map(|v| u.precip(v)),
            visibility_text: w.visibility.map(|v| u.visibility(v)),
            dew_point_text: w.dew_point.map(|v| u.temperature(v)),
            cloud_cover_text: w.cloud_cover.map(|v| u.percent(v)),
            hourly,
            daily,
        })
        })
    }

    /// Localized legend for the active location's precipitation-type overlay.
    pub fn precip_type_legend(&self) -> FfiMapLayerLegend {
        let decimal_comma = self.with_state(|s| s.units.comma);
        let legend = self
            .loc()
            .ok()
            .and_then(|(lat, lon, _)| regenschirm_core::precip_type::legend_for(lat, lon))
            .unwrap_or_else(regenschirm_core::hymecng::legend);
        self.with_client_lang(|| translated_legend_to_ffi(&legend, decimal_comma))
    }

    /// Render the precipitation-type overlay for a radar slot. Future
    /// timestamps and unsupported places return `Ok(None)`.
    pub fn render_precip_type_frame(
        &self,
        time_iso: Option<String>,
        max_dim: u32,
    ) -> Result<Option<FfiPrecipTypeFrame>, FfiError> {
        let (lat, lon, _) = self.loc()?;
        if max_dim == 0 {
            return Ok(None);
        }
        if !regenschirm_core::provider::capabilities_for(lat, lon).precip_type_radar {
            return Ok(None);
        }
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let frame = regenschirm_core::precip_type::fetch_for_timestamp(
            lat,
            lon,
            radius,
            time_iso.as_deref(),
            max_dim.min(1024),
        )
        .map_err(err)?;
        Ok(frame.map(|frame| {
            let img = frame.image;
            FfiPrecipTypeFrame {
                image: FfiRadarOverlayImage {
                    width: img.width,
                    height: img.height,
                    north: img.north,
                    south: img.south,
                    west: img.west,
                    east: img.east,
                    rgba: img.rgba,
                },
                fallback: frame.fallback,
                attribution: frame.attribution.to_string(),
            }
        }))
    }

    /// Localized wind-speed color scale using the active wind unit.
    pub fn wind_particles_legend(&self) -> FfiMapLayerLegend {
        let (units, comma) = self.with_state(|s| (s.units, s.units.comma));
        self.with_client_lang(|| {
            let legend = regenschirm_core::wind_field::wind_flow_legend(&units);
            translated_legend_to_ffi(&legend, comma)
        })
    }

    /// Wind particle speed bands (upper km/h limit and color), matching the legend.
    pub fn wind_particles_bands(&self) -> Vec<FfiWindSpeedBand> {
        regenschirm_core::wind_field::speed_bands()
            .iter()
            .map(|&(max_kmh, color_hex)| FfiWindSpeedBand {
                max_kmh: max_kmh.is_finite().then_some(max_kmh as f64),
                color_hex: color_hex.to_string(),
            })
            .collect()
    }

    /// Fetch the ICON 10 m wind grid around the active place for one timeline slot.
    pub fn fetch_wind_grid(&self, time_iso: Option<String>) -> Result<FfiWindGrid, FfiError> {
        let (lat, lon, _) = self.loc()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).wind_particles {
            return Err(err("wind flow is not available for this location".into()));
        }
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let grid = regenschirm_core::wind_field::fetch(
            lat,
            lon,
            radius,
            time_iso.as_deref(),
        )
        .map_err(err)?;
        Ok(FfiWindGrid {
            width: grid.width,
            height: grid.height,
            north: grid.north,
            south: grid.south,
            west: grid.west,
            east: grid.east,
            u: grid.u,
            v: grid.v,
            attribution: regenschirm_core::wind_field::attribution_for(lat, lon)
                .unwrap_or(regenschirm_core::wind_field::ATTRIBUTION)
                .to_string(),
        })
    }

    /// Fetch one raster layer as a PNG plus its geographic bounds. The
    /// frontends decode it exactly like a radar overlay image.
    pub fn fetch_map_layer(&self, id: String) -> Result<FfiMapLayerImage, FfiError> {
        self.fetch_map_layer_at(id, None)
    }

    /// Fetch one raster layer for an optional ISO-8601 UTC `TIME` slot.
    pub fn fetch_map_layer_at(
        &self,
        id: String,
        time_iso: Option<String>,
    ) -> Result<FfiMapLayerImage, FfiError> {
        let (lat, lon, _) = self.loc()?;
        let radius = self.with_state(|s| {
            regenschirm_core::settings::radar_radius_m(&s.settings.radar_coverage) as f64
        });
        let attribution = regenschirm_core::map_layers::layers(lat, lon)
            .iter()
            .find(|layer| layer.id == id)
            .map(|layer| layer.attribution.to_string())
            .unwrap_or_default();
        let image = regenschirm_core::map_layers::fetch_at(
            &id, lat, lon, radius, time_iso.as_deref(),
        ).map_err(err)?;
        Ok(FfiMapLayerImage {
            png: image.png, north: image.north, south: image.south,
            west: image.west, east: image.east, attribution,
        })
    }

    /// True when two fixes fall in different warning regions.
    pub fn warning_region_changed(
        &self, from_lat: f64, from_lon: f64, to_lat: f64, to_lon: f64,
    ) -> bool {
        regenschirm_core::provider::warning_region_changed(from_lat, from_lon, to_lat, to_lon)
    }


    pub fn radar_frames(&self) -> Vec<String> {
        self.with_state(|s| {
            if let Some(frames) = &s.radar_frames_state {
                return frames.timestamps();
            }
            s.radar.as_ref().map(|r| r.radar.iter().map(|f| f.timestamp.clone()).collect()).unwrap_or_default()
        })
    }

    /// Render one radar frame to RGBA, capped at `max_dim` (and 1024 to bound
    /// the decoded bitmap and binder payload). Only the requested frame is
    /// cloned under the lock; decoding/rendering runs unlocked.
    pub fn render_radar_frame(&self, index: u32, max_dim: u32) -> Option<FfiRadarOverlayImage> {
        let max_dim = max_dim.min(1024);
        // Clone only the requested frame, never the whole animation; a
        // 500 km DWD set is ~100 MB decoded.
        let frame = self.with_state(|s| {
            s.radar_frames_state
                .as_ref()?
                .frames
                .get(index as usize)
                .map(|(_, frame)| frame.clone())
        });
        if let Some(frame) = frame {
            return match frame {
                RadarFrameData::Overlay(img) => {
                    let (w, h, rgba) = radar::downscale_rgba(&img.rgba, img.width, img.height, max_dim);
                    Some(FfiRadarOverlayImage {
                        width: w, height: h, north: img.north, south: img.south,
                        west: img.west, east: img.east, rgba,
                    })
                }
                RadarFrameData::Grid(grid) => {
                    let img = radar::render_mercator_rgba(&grid, max_dim)?;
                    Some(FfiRadarOverlayImage {
                        width: img.width, height: img.height, north: img.north, south: img.south,
                        west: img.west, east: img.east, rgba: img.rgba,
                    })
                }
                RadarFrameData::Png { bytes, north, south, west, east, dim } => {
                    let img = radar::overlay_from_png(&bytes, north, south, west, east, dim)?;
                    let (w, h, rgba) = radar::downscale_rgba(&img.rgba, img.width, img.height, max_dim);
                    Some(FfiRadarOverlayImage {
                        width: w, height: h, north, south, west, east, rgba,
                    })
                }
            };
        }
        // DWD: decode only the requested frame from the cached response.
        let (frame, bbox) = self.with_state(|s| {
            let resp = s.radar.as_ref()?;
            let frame = resp.radar.get(index as usize)?.clone();
            Some((frame, resp.bbox.clone()?))
        })?;
        let grid = radar::decode(&frame.precipitation_5, &bbox).ok()?;
        let img = radar::render_mercator_rgba(&grid, max_dim)?;
        Some(FfiRadarOverlayImage {
            width: img.width, height: img.height, north: img.north, south: img.south,
            west: img.west, east: img.east, rgba: img.rgba,
        })
    }

    pub fn warning_map_geojson(&self) -> String {
        self.with_state(|s| match &s.warning_map {
            Some(map) => warning_map::to_geojson_at(map, Utc::now()),
            None => r#"{"type":"FeatureCollection","features":[]}"#.to_string(),
        })
    }

    /// Hit-test warning polygons at a coordinate and format the validity range
    /// in the warning's own UTC offset rather than UTC or device local time.
    pub fn hit_test_warning(&self, lat: f64, lon: f64) -> Option<FfiWarningPopup> {
        self.with_state(|s| {
            let now = Utc::now();
            let area = s.warning_map.as_ref().and_then(|m| m.hit_test_at(lat, lon, now))?;
            let (r, g, b) = area.color;
            let validity = regenschirm_core::alerts::validity_text_at(
                area.onset.as_deref(),
                area.expires.as_deref(),
                &s.units,
                now,
            );
            Some(FfiWarningPopup {
                event: area.event.clone(), severity: area.severity.clone(),
                color_hex: format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8),
                headline: area.headline.clone(), description: area.description.clone(),
                instruction: area.instruction.clone(), expires: area.expires.clone(),
                validity,
                scope: area.scope.into(),
                scope_label: alerts::scope_label(area.scope),
                area_desc: area.area_desc.clone(),
            })
        })
    }

    /// `frame_index` indexes the radar frame timestamps; the matching 5-minute
    /// storm bucket is derived from that frame's timestamp. Without any radar
    /// timeline (DMI/FMI lightning map) all recent strikes are returned.
    pub fn storms_geojson(&self, frame_index: u32) -> FfiStormGeoJson {
        let radar_available = self
            .loc()
            .map(|(lat, lon, _)| regenschirm_core::provider::capabilities_for(lat, lon).radar)
            .unwrap_or(false);
        self.with_state(|s| {
            let bucket = s.radar.as_ref()
                .and_then(|r| r.radar.get(frame_index as usize))
                .and_then(|f| storms::bucket_ts(&f.timestamp))
                .or_else(|| {
                    s.radar_frames_state.as_ref()
                        .and_then(|frames| frames.timestamps().get(frame_index as usize).cloned())
                        .and_then(|ts| storms::bucket_ts(&ts))
                });
            let now_bucket = storms::bucket_epoch(Utc::now().timestamp()) + frame_index as i64;
            let bucket = storms::display_bucket(radar_available, bucket, now_bucket);
            match &s.storms {
                Some(data) => {
                    let (polygons, points) = storms::to_geojson(data, bucket);
                    let arrows = storms::motion_arrows_geojson(data, bucket);
                    let tracks = storms::cluster_tracks_geojson(data);
                    FfiStormGeoJson {
                        polygons, points, arrows, tracks, has_areas: data.has_areas(),
                    }
                }
                None => FfiStormGeoJson {
                    polygons: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    points: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    arrows: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    tracks: r#"{"type":"FeatureCollection","features":[]}"#.into(),
                    has_areas: false,
                },
            }
        })
    }

    /// Active storm cells and clusters around the current location, sorted by
    /// severity and distance with preformatted labels.
    pub fn storm_monitor(&self) -> Vec<FfiStormMonitorEntry> {
        self.with_state(|s| {
            let (Some(lat), Some(lon)) = (s.lat, s.lon) else { return Vec::new() };
            let Some(data) = s.storms.as_ref() else { return Vec::new() };
            data.monitor_entries(lat, lon, Utc::now(), &s.units)
                .into_iter()
                .map(|entry| FfiStormMonitorEntry {
                    lat: entry.lat,
                    lon: entry.lon,
                    distance_km: entry.distance_km,
                    direction_from_user: entry.direction_from_user,
                    category_label: entry.category_label,
                    color_hex: entry.color_hex.to_string(),
                    movement_text: entry.movement_text,
                    lightning_text: entry.lightning_text,
                    hail_text: entry.hail_text,
                    detail_line: entry.detail_line,
                })
                .collect()
        })
    }
}

/// Local date, ten-day range, timezone and local clock for a tapped station,
/// based on the station's own offset rather than the active place.
pub(super) fn station_detail_time(
    lat: f64,
    lon: f64,
    now_utc: DateTime<Utc>,
) -> (String, String, String, DateTime<FixedOffset>) {
    let offset = regenschirm_core::provider::place_offset(lat, lon, now_utc);
    let today = now_utc.with_timezone(&offset).date_naive();
    let last_day = today + chrono::Duration::days(10);
    (
        format!("{}T00:00:00{}", today, offset),
        format!("{}T00:00:00{}", last_day, offset),
        offset.to_string(),
        now_utc.with_timezone(&offset),
    )
}
