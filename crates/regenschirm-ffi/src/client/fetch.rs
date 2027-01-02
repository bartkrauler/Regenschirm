use super::*;

#[uniffi::export]
impl RegenschirmClient {
    /// Returns true when the national provider recovered from the Open-Meteo
    /// fallback, so dependent feeds should be refreshed immediately.
    pub fn fetch_current(&self) -> Result<bool, FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let resp = match self.with_client_lang(|| api::current_weather(lat, lon, &tz)) {
            Ok(resp) => resp,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "current", ttl::CURRENT_TTL_SECS);
                return Err(err(e));
            }
        };
        let recovered = self.with_state(|s| {
            if !s.still_at_gen(lat, lon, generation) { return false; }
            let recovered = s.current.as_ref().is_some_and(|prev| prev.fallback) && !resp.fallback;
            if recovered {
                // The national service is back: invalidate feeds that failed or
                // ran on fallback so they refetch from it right away.
                s.fetched.remove("alerts");
                s.fetched.remove("radar");
                if s.weather.as_ref().is_some_and(|w| w.fallback) {
                    s.fetched.remove("weather");
                }
            }
            s.current = Some(resp.clone());
            s.current_saved = Some(now_epoch());
            s.mark("current");
            recovered
        });
        if self.with_state(|s| s.still_at_gen(lat, lon, generation)) {
            cache.save("current", lat, lon, &resp);
        }
        Ok(recovered)
    }

    /// Fetch the multi-day forecast using the current horizon/confidence
    /// settings. `settings_generation` is checked before applying so a toggle
    /// mid-flight discards the old-format response.
    pub fn fetch_weather(&self) -> Result<(), FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let (extend, confidence, settings_generation) = self.with_state(|s| {
            (s.settings.horizon_extend, s.settings.confidence_band, s.settings_generation)
        });
        let start = ttl::day_start(chrono::Local::now());
        let cache = self.with_state(|s| s.cache.clone());
        let result = self.with_client_lang(|| {
            api::weather(
                &cache,
                lat,
                lon,
                &start.to_rfc3339(),
                &(start + chrono::Duration::days(10)).to_rfc3339(),
                &tz,
                extend,
                confidence,
            )
        });
        let weather_key = regenschirm_core::cache::weather_key(extend, confidence);
        self.finish_cached(
            lat, lon, generation,
            |s| s.settings_generation == settings_generation,
            "weather", ttl::WEATHER_TTL_SECS, result,
            |s, resp| s.weather = Some(resp.clone()),
            |resp| cache.save(&weather_key, lat, lon, resp),
        )
    }

    /// Returns true when the DWD report region changed and `fetch_report` should rerun.
    pub fn fetch_alerts(&self) -> Result<bool, FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).warnings { return Ok(false); }
        let cache = self.with_state(|s| s.cache.clone());
        let resp = match self.with_client_lang(|| {
            regenschirm_core::provider::alerts_cached(&cache, lat, lon, &tz)
        }) {
            Ok(resp) => resp,
            Err(e) => {
                self.with_state(|s| {
                    if s.still_at_gen(lat, lon, generation) {
                        if let Some(alerts) = s.alerts.as_mut() {
                            alerts::expire_carried_civil(alerts, now_epoch());
                        }
                        s.alerts_failed = true;
                        s.mark_retry("alerts", ttl::ALERTS_TTL_SECS);
                    }
                });
                return Err(err(e));
            }
        };
        let keep = self.with_state(|s| {
            if !s.still_at_gen(lat, lon, generation) { return false; }
            let new_state = resp.location.as_ref().and_then(|l| l.state.clone());
            // Only an offline last resort when no resolved main place name exists;
            // never overwrite a reverse-geocoded city with a DWD warning cell.
            if s.automatic && !s.place_resolved && s.place.is_empty()
                && let Some(p) = ttl::place_from_alerts(true, &resp) {
                    s.place = location::clean_area_name(&p);
                }
            let refetch = s.report_region_refetch(lat, lon, new_state.as_deref());
            if new_state.is_some() { s.report_state = new_state; }
            s.alerts = Some(resp);
            s.alerts_saved = Some(now_epoch());
            s.alerts_failed = false;
            s.mark("alerts");
            refetch
        });
        Ok(keep)
    }

    /// Fetch radar frames/nowcast for the configured coverage. DWD returns the
    /// raw pixel-grid response (decoded lazily per frame); other providers use
    /// the core facade's pre-rendered/derived frames.
    pub fn fetch_radar(&self) -> Result<(), FfiError> {
        let (lat, lon, tz, generation) = self.loc_gen()?;
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        if !caps.radar && !caps.rain_nowcast { return Ok(()); }
        let coverage = self.with_state(|s| s.settings.radar_coverage.clone());
        if regenschirm_core::provider::resolve(lat, lon) != regenschirm_core::provider::ProviderId::Dwd {
            let frames = if caps.radar {
                match regenschirm_core::provider::radar_frames(lat, lon, &coverage) {
                    Ok(frames) => frames,
                    Err(e) => {
                        self.mark_failed(lat, lon, generation, "radar", ttl::RADAR_TTL_SECS);
                        return Err(err(e));
                    }
                }
            } else {
                RadarFrames::default()
            };
            let rain = if caps.rain_nowcast {
                regenschirm_core::provider::rain_nowcast(lat, lon, &tz, Utc::now(), &coverage)
                    .ok()
                    .flatten()
            } else {
                None
            };
            let mut frames = frames;
            frames.compress_overlays();
            self.with_state(|s| {
                // A slow answer for the old coverage must not overwrite a newer request.
                if s.still_at_gen(lat, lon, generation) && s.settings.radar_coverage == coverage {
                    s.radar = None;
                    s.radar_frames_state = (!frames.is_empty() || frames.quota.is_some()).then_some(frames);
                    s.rain_nowcast_value = rain;
                    s.mark("radar");
                }
            });
            return Ok(());
        }
        let (_bucket, req_lat, req_lon, distance) = radar_request_for(&coverage, lat, lon);
        let now = chrono::Local::now();
        let date = floor5(now - chrono::Duration::hours(2)).to_rfc3339();
        let last = floor5(now + chrono::Duration::hours(2)).to_rfc3339();
        let resp = match api::radar(req_lat, req_lon, distance, &date, &last) {
            Ok(resp) => resp,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "radar", ttl::RADAR_TTL_SECS);
                return Err(err(e));
            }
        };
        // Extract only the point samples (a few dozen values) outside the lock;
        // snapshot() then re-evaluates them against the current time. Frames
        // stay compressed here and are decoded one at a time in
        // `render_radar_frame` (the 500 km crop is ~100 MB decoded).
        let samples = radar::samples_from_response(&resp, lat, lon, Utc::now());
        self.with_state(|s| {
            // A slow 500 km answer must not overwrite a newer, smaller
            // coverage request the user switched to while it was downloading.
            if s.still_at_gen(lat, lon, generation) && s.settings.radar_coverage == coverage {
                s.radar = Some(resp);
                s.rain_samples = samples;
                s.radar_frames_state = None;
                s.mark("radar");
            }
        });
        Ok(())
    }

    pub fn fetch_storms(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).storms { return Ok(()); }
        let result = regenschirm_core::provider::storms(lat, lon, Utc::now());
        let value = match result {
            Ok(v) => v,
            Err(e) => {
                self.mark_storms_failed(lat, lon, generation);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.storms = Some(value);
            s.storms_saved = Some(now_epoch());
            s.mark("storms");
        });
        Ok(())
    }

    /// Lightweight storm fetch for the watch, which only needs the nowcast.
    pub fn fetch_storms_local(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        if !regenschirm_core::provider::capabilities_for(lat, lon).storms { return Ok(()); }
        let value = match regenschirm_core::provider::storms_local(lat, lon, Utc::now()) {
            Ok(v) => v,
            Err(e) => {
                self.mark_storms_failed(lat, lon, generation);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.storms = Some(value);
            s.storms_saved = Some(now_epoch());
            s.mark("storms");
        });
        Ok(())
    }

    pub fn fetch_warning_map(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let caps = regenschirm_core::provider::capabilities_for(lat, lon);
        // Warning polygons live on the map even where there is no radar.
        if !caps.warning_map { return Ok(()); }
        let cache = self.with_state(|s| s.cache.clone());
        let value = match self.with_client_lang(|| {
            regenschirm_core::provider::warning_map_cached(&cache, lat, lon, Utc::now())
        }) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "warning_map", ttl::WARNING_MAP_TTL_SECS);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) { s.warning_map = Some(value); s.mark("warning_map"); });
        Ok(())
    }

    pub fn fetch_air(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::air_quality(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "air", ttl::AIR_TTL_SECS, result,
            |s, resp| s.air = Some(resp.clone()),
            |resp| cache.save("air", lat, lon, resp),
        )
    }

    pub fn fetch_uv(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::official_uv(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "uv", ttl::UV_TTL_SECS, result,
            |s, resp| s.uv = Some(resp.clone()),
            |resp| cache.save("uv", lat, lon, resp),
        )
    }

    pub fn fetch_sun(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = sun::fetch(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "sun", ttl::SUN_TTL_SECS, result,
            |s, resp| s.sun = Some(resp.clone()),
            |resp| cache.save("sun", lat, lon, resp),
        )
    }

    pub fn fetch_pressure(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = pressure::fetch(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "pressure", ttl::PRESSURE_TTL_SECS, result,
            |s, resp| s.pressure = Some(resp.clone()),
            |resp| cache.save("pressure", lat, lon, resp),
        )
    }

    pub fn fetch_pollen(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::pollen(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "pollen", ttl::POLLEN_TTL_SECS, result,
            |s, resp| s.pollen = Some(resp.clone()),
            |resp| cache.save("pollen", lat, lon, resp),
        )
    }

    pub fn fetch_biowetter(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::biowetter(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "biowetter", ttl::BIOWETTER_TTL_SECS, result,
            |s, resp| s.biowetter = Some(resp.clone()),
            |resp| cache.save("biowetter", lat, lon, resp),
        )
    }

    pub fn fetch_fire_danger(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let result = regenschirm_core::provider::fire_danger(&cache, lat, lon);
        self.finish_cached(
            lat, lon, generation, |_| true, "fire_danger", ttl::FIRE_DANGER_TTL_SECS, result,
            |s, resp| s.fire_danger = Some(resp.clone()),
            |resp| cache.save("fire_danger", lat, lon, resp),
        )
    }

    pub fn fetch_flood(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let result = regenschirm_core::provider::flood(lat, lon);
        let cache = self.with_state(|s| s.cache.clone());
        self.finish_cached(
            lat, lon, generation, |_| true, "flood", ttl::FLOOD_TTL_SECS, result,
            |s, resp| s.flood = Some(resp.clone()),
            |resp| cache.save("flood", lat, lon, resp),
        )
    }

    pub fn fetch_avalanche(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let result = self.with_client_lang(|| {
            regenschirm_core::provider::avalanche(&cache, lat, lon)
        });
        self.finish_cached(
            lat, lon, generation, |_| true, "avalanche", ttl::AVALANCHE_TTL_SECS, result,
            |s, resp| s.avalanche = Some(resp.clone()),
            |resp| cache.save("avalanche", lat, lon, resp),
        )
    }

    pub fn fetch_aurora(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cloud_cover = self.with_state(|s| {
            s.current.as_ref().and_then(|c| c.weather.cloud_cover)
        });
        let report = match regenschirm_core::aurora::fetch(lat, lon, cloud_cover, Utc::now()) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "aurora", ttl::AURORA_TTL_SECS);
                return Err(err(e));
            }
        };
        let cache = self.with_state(|s| s.cache.clone());
        let keep = self.with_state(|s| {
            if s.still_at_gen(lat, lon, generation) {
                s.aurora = Some(report.clone());
                s.mark("aurora");
                true
            } else {
                false
            }
        });
        if keep {
            cache.save("aurora", lat, lon, &report);
        }
        Ok(())
    }

    pub fn fetch_climate(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let cache = self.with_state(|s| s.cache.clone());
        let normals = match regenschirm_core::climate::load_or_fetch(&cache, lat, lon) {
            Ok(v) => v,
            Err(e) => {
                self.mark_failed(lat, lon, generation, "climate", ttl::CLIMATE_TTL_SECS);
                return Err(err(e));
            }
        };
        self.with_state(|s| if s.still_at_gen(lat, lon, generation) {
            s.climate = Some(normals);
            s.mark("climate");
        });
        Ok(())
    }

    pub fn fetch_report(&self) -> Result<(), FfiError> {
        let (lat, lon, _, generation) = self.loc_gen()?;
        let state_name = self.with_state(|s| s.report_state.clone());
        let result = self.with_client_lang(|| {
            regenschirm_core::provider::report(lat, lon, state_name.as_deref())
        });
        self.finish_report(lat, lon, generation, state_name.as_deref(), result)
    }
}
