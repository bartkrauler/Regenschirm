package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.BoundedLruCache
import io.github.bartkrauler.regenschirm.ui.MAP_RESPONSE_LIMIT
import io.github.bartkrauler.regenschirm.ui.MAX_SATELLITE_IMAGE_SIDE
import io.github.bartkrauler.regenschirm.ui.RadarMapVisibility
import io.github.bartkrauler.regenschirm.ui.WindCamera
import io.github.bartkrauler.regenschirm.ui.WindParticle
import io.github.bartkrauler.regenschirm.ui.earliestWarningExpiryMillis
import io.github.bartkrauler.regenschirm.ui.enforceMapResponseLimit
import io.github.bartkrauler.regenschirm.ui.frameLabel
import io.github.bartkrauler.regenschirm.ui.frameLabelWidthCandidates
import io.github.bartkrauler.regenschirm.ui.isPrecipTypeSlotCurrent
import io.github.bartkrauler.regenschirm.ui.mergeTimelineSlots
import io.github.bartkrauler.regenschirm.ui.nowFrameIndex
import io.github.bartkrauler.regenschirm.ui.resolveTimelineIndex
import io.github.bartkrauler.regenschirm.ui.projectWindPoint
import io.github.bartkrauler.regenschirm.ui.radarCardVisible
import io.github.bartkrauler.regenschirm.ui.slotLabel
import io.github.bartkrauler.regenschirm.ui.slotLabelWidthCandidates
import io.github.bartkrauler.regenschirm.ui.roadClustersFeatureCollection
import io.github.bartkrauler.regenschirm.ui.sampleWindGrid
import io.github.bartkrauler.regenschirm.ui.satelliteDimensionsAllowed
import io.github.bartkrauler.regenschirm.ui.stepWindParticles
import io.github.bartkrauler.regenschirm.ui.stationsFeatureCollection
import io.github.bartkrauler.regenschirm.ui.stationViewportBounds
import io.github.bartkrauler.regenschirm.ui.windCameraFor
import io.github.bartkrauler.regenschirm.ui.windColorForSpeed
import okhttp3.MediaType
import okhttp3.Protocol
import okhttp3.Request
import okhttp3.Response
import okhttp3.ResponseBody
import okhttp3.ResponseBody.Companion.toResponseBody
import okio.Buffer
import okio.BufferedSource
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.time.Instant
import kotlin.random.Random
import uniffi.regenschirm_ffi.FfiTimelineSlot
import uniffi.regenschirm_ffi.FfiWindGrid

class RadarCardTest {
    @Test
    fun radarCardVisibilityOnlyCountsOverlapWithTheWindow() {
        assertFalse(radarCardVisible(top = 900f, bottom = 1260f, viewportHeight = 800))
        assertFalse(radarCardVisible(top = -360f, bottom = 0f, viewportHeight = 800))
        assertTrue(radarCardVisible(top = 500f, bottom = 860f, viewportHeight = 800))
        assertTrue(radarCardVisible(top = -100f, bottom = 260f, viewportHeight = 800))
        assertFalse(radarCardVisible(top = 0f, bottom = 360f, viewportHeight = 0))
    }

    @Test
    fun mapVisibilityLatchesBuiltStateAcrossOffscreenMoves() {
        val visibility = RadarMapVisibility()
        visibility.onBounds(top = 900f, bottom = 1260f, viewportHeight = 800)
        assertFalse(visibility.visible)
        assertFalse(visibility.built)
        visibility.onBounds(top = 100f, bottom = 460f, viewportHeight = 800)
        assertTrue(visibility.visible)
        assertTrue(visibility.built)
        // Map scrolled above the window while the card controls remain on screen.
        visibility.onBounds(top = -400f, bottom = -40f, viewportHeight = 800)
        assertFalse(visibility.visible)
        assertTrue(visibility.built)
        visibility.onBounds(top = 100f, bottom = 460f, viewportHeight = 800)
        assertTrue(visibility.visible)
        assertTrue(visibility.built)
    }

    @Test
    fun nowFrameIndexPicksClosestFrame() {
        assertEquals(0, nowFrameIndex(emptyList()))
        val frames = listOf("2026-01-01T14:00:00Z", "2026-01-01T14:05:00Z")
        assertEquals(1, nowFrameIndex(frames, Instant.parse("2026-01-01T14:04:00Z")))
        // A tie keeps the earlier frame.
        assertEquals(0, nowFrameIndex(frames, Instant.parse("2026-01-01T14:02:30Z")))
        assertEquals(0, nowFrameIndex(listOf("not a timestamp"), Instant.parse("2026-01-01T14:04:00Z")))
    }

    @Test
    fun mergedTimelineKeepsRadarPrefixAndDropsStaleModelSlots() {
        val radar = listOf("2026-01-01T12:00:00Z", "2026-01-01T11:00:00Z")
        val model = listOf(
            FfiTimelineSlot("2026-01-01T11:30:00Z", isModel = true),
            FfiTimelineSlot("2026-01-01T13:00:00Z", isModel = true),
            FfiTimelineSlot("2026-01-01T13:00:00Z", isModel = true),
        )
        val slots = mergeTimelineSlots(radar, model)
        assertEquals(
            listOf(
                "2026-01-01T11:00:00Z" to false,
                "2026-01-01T12:00:00Z" to false,
                "2026-01-01T13:00:00Z" to true,
            ),
            slots.map { it.timestamp to it.isModel },
        )
        // Radar refresh keeps existing forecast slots until the new suffix arrives.
        val stale = mergeTimelineSlots(listOf("2026-01-01T14:00:00Z"), model.drop(1))
        assertTrue(stale.single().isModel.not())
        assertEquals("2026-01-01T14:00:00Z", stale.single().timestamp)
    }

    @Test
    fun timelineSelectionIsTimestampBasedAndJumpsToFirstModel() {
        val slots = listOf(
            FfiTimelineSlot("2026-01-01T11:00:00Z", false),
            FfiTimelineSlot("2026-01-01T12:00:00Z", false),
            FfiTimelineSlot("2026-01-01T13:00:00Z", true),
            FfiTimelineSlot("2026-01-01T14:00:00Z", true),
        )
        val now = Instant.parse("2026-01-01T12:05:00Z")
        assertEquals(1, resolveTimelineIndex(slots, null, jumpToFirstModel = false, preferModel = null, now = now))
        assertEquals(2, resolveTimelineIndex(slots, null, jumpToFirstModel = true, preferModel = null, now = now))
        assertEquals(3, resolveTimelineIndex(slots, "2026-01-01T14:00:00Z", false, true, now))
        // When a timestamp drops out of the window, stay in its segment.
        assertEquals(0, resolveTimelineIndex(slots, "2026-01-01T10:00:00Z", false, false, now))
        assertEquals(2, resolveTimelineIndex(slots, "2026-01-01T10:00:00Z", false, true, now))
        // Same instant written with a timezone offset still matches.
        assertEquals(1, resolveTimelineIndex(slots, "2026-01-01T13:00:00+01:00", false, null, now))
    }

    @Test
    fun boundedLruCacheEvictsOnlyTheOldestEntry() {
        val cache = BoundedLruCache<String, Int>(3)
        cache.put("a", 1)
        cache.put("b", 2)
        cache.put("c", 3)
        assertEquals(1, cache.get("a"))
        cache.put("d", 4)
        assertEquals(3, cache.size())
        assertTrue(cache.get("a") != null)
        assertTrue(cache.get("b") == null)
        assertTrue(cache.get("c") != null)
        assertTrue(cache.get("d") != null)
    }

    @Test
    fun earliestWarningExpiryIncludesExpiredWarnings() {
        val geo = """{"features":[
            {"properties":{"expires":"2026-12-17T18:00:00+01:00"}},
            {"properties":{"expires":"2026-12-17T20:00:00+01:00"}},
            {"properties":{"expires":null}}
        ]}"""
        assertEquals(
            Instant.parse("2026-12-17T17:00:00Z").toEpochMilli(),
            earliestWarningExpiryMillis(geo),
        )
        assertEquals(null, earliestWarningExpiryMillis("""{"features":[]}"""))
    }

    @Test
    fun frameLabelMarksNowWithinThreeMinutes() {
        val now = Instant.parse("2026-01-01T14:04:00Z")
        assertTrue(frameLabel("2026-01-01T14:05:00Z", { it }, { it }, now).contains("now"))
        assertTrue(frameLabel("2026-01-01T14:09:00Z", { it }, { it }, now).contains("+5"))
        assertTrue(frameLabel("2026-01-01T13:59:00Z", { it }, { it }, now).contains("-5"))
        assertEquals("", frameLabel(null, { it }, { it }, now))
    }

    @Test
    fun slotLabelUsesHoursForForecastSlots() {
        val now = Instant.parse("2026-01-01T12:00:00Z")
        assertEquals(
            "3:00 PM · +3 h",
            slotLabel("2026-01-01T15:00:00Z", isModel = true, clock = { "3:00 PM" }, tr = { it }, now = now),
        )
        assertTrue(
            slotLabel("2026-01-01T12:00:00Z", isModel = false, clock = { "12:00 PM" }, tr = { it }, now = now)
                .contains("now"),
        )
        val candidates = slotLabelWidthCandidates(
            listOf("2026-01-01T15:00:00Z" to true, "2026-01-01T12:00:00Z" to false),
            clock = { if (it.startsWith("2026-01-01T15")) "3:00 PM" else "12:00 PM" },
            tr = { it },
            now = now,
        )
        assertTrue(candidates.contains("3:00 PM · +3 h"))
        assertTrue(candidates.contains("12:00 PM · +168 h"))
    }

    @Test
    fun stationClustersBecomeMapFeaturesWithEscapedNames() {
        val json = stationsFeatureCollection(
            listOf(
                uniffi.regenschirm_ffi.FfiStationCluster(
                    lat = 52.52,
                    lon = 13.405,
                    count = 1u,
                    id = "dwd:1",
                    name = "Berlin \"Tempelhof\"",
                    elevationM = 49.0,
                ),
                uniffi.regenschirm_ffi.FfiStationCluster(
                    lat = 52.0,
                    lon = 13.0,
                    count = 4u,
                    id = null,
                    name = null,
                    elevationM = null,
                ),
            ),
        )
        assertTrue(json.contains("\"count\":1"))
        assertTrue(json.contains("Berlin \\\"Tempelhof\\\""))
        assertTrue(json.contains("\"count\":4"))
        assertTrue(json.contains("[13.405,52.52]"))
    }

    @Test
    fun roadClustersBecomeMapFeaturesWithRiskKeys() {
        val json = roadClustersFeatureCollection(
            listOf(
                uniffi.regenschirm_ffi.FfiRoadCluster(
                    lat = 52.52,
                    lon = 13.405,
                    count = 1u,
                    risk = uniffi.regenschirm_ffi.FfiIceRisk.HIGH,
                    id = "A357",
                ),
                uniffi.regenschirm_ffi.FfiRoadCluster(
                    lat = 52.0,
                    lon = 13.0,
                    count = 4u,
                    risk = uniffi.regenschirm_ffi.FfiIceRisk.CAUTION,
                    id = null,
                ),
                uniffi.regenschirm_ffi.FfiRoadCluster(
                    lat = 51.0,
                    lon = 12.0,
                    count = 2u,
                    risk = uniffi.regenschirm_ffi.FfiIceRisk.NONE,
                    id = null,
                ),
            ),
        )
        assertTrue(json.contains("\"risk\":\"high\""))
        assertTrue(json.contains("\"risk\":\"caution\""))
        assertTrue(json.contains("\"risk\":\"none\""))
        assertTrue(json.contains("\"id\":\"A357\""))
        assertTrue(json.contains("\"count\":4"))
        assertTrue(json.contains("[13.405,52.52]"))
    }

    @Test
    fun stationViewportWrapsDatelineAndClampsWorldView() {
        val wrapped = stationViewportBounds(
            lats = listOf(10.0, 20.0, 10.0, 20.0),
            lons = listOf(170.0, 175.0, -175.0, -170.0),
            centreLon = 177.5,
            zoom = 5.0,
        )!!
        assertTrue(wrapped.west > wrapped.east)
        assertEquals(169.95, wrapped.west, 1e-9)
        assertEquals(-169.95, wrapped.east, 1e-9)
        assertEquals(20.05, wrapped.north, 1e-9)
        assertEquals(9.95, wrapped.south, 1e-9)

        val world = stationViewportBounds(
            lats = listOf(-80.0, 80.0, -80.0, 80.0),
            lons = listOf(-180.0, 180.0, -180.0, 180.0),
            centreLon = 0.0,
            zoom = 0.0,
        )!!
        assertEquals(-180.0, world.west, 0.0)
        assertEquals(180.0, world.east, 0.0)

        val narrow = stationViewportBounds(
            lats = listOf(10.0, 20.0, 10.0, 20.0),
            lons = listOf(179.8, -179.8, -179.8, 179.8),
            centreLon = 180.0,
            zoom = 10.0,
        )!!
        assertTrue(narrow.west > narrow.east)
        assertEquals(179.75, narrow.west, 1e-9)
        assertEquals(-179.75, narrow.east, 1e-9)
    }

    @Test
    fun mapResponsesOverLimitAreRejected() {
        val request = Request.Builder().url("https://example.org/style.json").build()
        fun response(body: ResponseBody) = Response.Builder()
            .request(request)
            .protocol(Protocol.HTTP_1_1)
            .code(200)
            .message("OK")
            .body(body)
            .build()
        val over = MAP_RESPONSE_LIMIT.toInt() + 1
        assertThrows(IOException::class.java) {
            enforceMapResponseLimit(response(ByteArray(over).toResponseBody()))
        }
        // Unknown/chunked length must be capped while reading too.
        val chunked = object : ResponseBody() {
            override fun contentType(): MediaType? = null
            override fun contentLength(): Long = -1L
            override fun source(): BufferedSource = Buffer().write(ByteArray(over))
        }
        assertThrows(IOException::class.java) {
            enforceMapResponseLimit(response(chunked))
        }
        val allowed = enforceMapResponseLimit(response(ByteArray(1024).toResponseBody()))
        assertEquals(1024L, allowed.body?.contentLength())
        allowed.close()
        val atLimit = enforceMapResponseLimit(
            response(ByteArray(MAP_RESPONSE_LIMIT.toInt()).toResponseBody()),
        )
        assertEquals(MAP_RESPONSE_LIMIT, atLimit.body?.contentLength())
        atLimit.close()
        val chunkedAtLimit = object : ResponseBody() {
            override fun contentType(): MediaType? = null
            override fun contentLength(): Long = -1L
            override fun source(): BufferedSource = Buffer().write(ByteArray(MAP_RESPONSE_LIMIT.toInt()))
        }
        enforceMapResponseLimit(response(chunkedAtLimit)).close()
    }

    @Test
    fun satelliteDimensionsAreBounded() {
        assertTrue(satelliteDimensionsAllowed(512, 512))
        assertTrue(satelliteDimensionsAllowed(MAX_SATELLITE_IMAGE_SIDE, MAX_SATELLITE_IMAGE_SIDE))
        assertFalse(satelliteDimensionsAllowed(MAX_SATELLITE_IMAGE_SIDE + 1, 512))
        assertFalse(satelliteDimensionsAllowed(512, MAX_SATELLITE_IMAGE_SIDE + 1))
        assertFalse(satelliteDimensionsAllowed(0, 512))
        assertFalse(satelliteDimensionsAllowed(-1, -1))
    }

    @Test
    fun frameLabelWidthCandidatesCoverActualFramesAndBounds() {
        val now = Instant.parse("2026-01-01T11:00:00Z")
        assertTrue(frameLabelWidthCandidates(emptyList(), { it }, { it }, now).isEmpty())

        val frames = listOf(
            "2026-01-01T09:00:00Z",
            "2026-01-01T11:00:00Z",
            "2026-01-01T13:00:00Z",
        )
        val clock: (String) -> String = { ts ->
            when (ts) {
                frames[0] -> "9:00 AM"
                frames[1] -> "11:00 AM"
                else -> "1:00 PM"
            }
        }
        val candidates = frameLabelWidthCandidates(frames, clock, { it }, now)
        // The real labels of every frame are covered.
        assertTrue(candidates.contains("9:00 AM · -120 min"))
        assertTrue(candidates.contains("11:00 AM · now"))
        assertTrue(candidates.contains("1:00 PM · +120 min"))
        // The widest clock (2-digit hour) bounds every reachable offset.
        assertTrue(candidates.contains("11:00 AM · +120 min"))
        assertTrue(candidates.contains("11:00 AM · -120 min"))
    }
    @Test
    fun precipitationTypeOnlyAppliesToPastAndCurrentRadarSlots() {
        val now = Instant.parse("2026-12-28T15:47:00Z")
        assertTrue(isPrecipTypeSlotCurrent("2026-12-28T15:45:00Z", now))
        assertTrue(isPrecipTypeSlotCurrent("2026-12-28T15:47:20Z", now))
        assertFalse(isPrecipTypeSlotCurrent("2026-12-28T15:48:00Z", now))
        assertFalse(isPrecipTypeSlotCurrent("2026-12-28T15:50:00Z", now))
        assertFalse(isPrecipTypeSlotCurrent("2026-12-28T15:55:00Z", now))
        assertFalse(isPrecipTypeSlotCurrent("2026-12-28T17:00:00+01:00", now))
        assertFalse(isPrecipTypeSlotCurrent(null, now))
        assertFalse(isPrecipTypeSlotCurrent("not a timestamp", now))
    }

    private fun windFixture(): FfiWindGrid = FfiWindGrid(
        width = 3u,
        height = 2u,
        north = 50.0,
        south = 49.5,
        west = 10.0,
        east = 10.75,
        u = listOf(10f, 20f, 30f, 40f, 50f, 60f),
        v = listOf(1f, 2f, 3f, 4f, 5f, 6f),
        attribution = "DWD GeoServer · ICON",
    )

    @Test
    fun windGridBilinearSamplingMatchesCoreConvention() {
        val grid = windFixture()
        assertEquals(10f to 1f, sampleWindGrid(grid, 49.875, 10.125))
        assertEquals(30f to 3f, sampleWindGrid(grid, 49.75, 10.25))
        assertEquals(35f to 3.5f, sampleWindGrid(grid, 49.75, 10.375))
        assertEquals(60f to 6f, sampleWindGrid(grid, 49.5, 10.75))
        assertNull(sampleWindGrid(grid, 50.1, 10.0))
        assertNull(sampleWindGrid(grid, 49.75, 9.9))
        assertNull(sampleWindGrid(grid, Double.NaN, 10.0))
    }

    @Test
    fun windCameraAndProjectionAreConsistent() {
        val camera = windCameraFor(52.52, 13.405, 7.0, 0.0, 512.0, 512.0, 2.0)
        assertTrue(camera.north > 52.52 && camera.south < 52.52)
        assertTrue(camera.east > 13.405 && camera.west < 13.405)
        val center = projectWindPoint(52.52, 13.405, camera, 512f, 512f)
        assertEquals(256f, center.x, 0.01f)
        assertEquals(256f, center.y, 0.01f)
        val east = projectWindPoint(52.52, 13.6, camera, 512f, 512f)
        assertTrue(east.x > center.x)
        val north = projectWindPoint(52.7, 13.405, camera, 512f, 512f)
        assertTrue(north.y < center.y)
        // MapLibre scales world pixels by display density; doubling density at
        // the same zoom must match one zoom level in.
        val zoomed = windCameraFor(52.52, 13.405, 8.0, 0.0, 512.0, 512.0, 1.0)
        assertEquals(zoomed.east, camera.east, 1e-9)
        assertEquals(zoomed.north, camera.north, 1e-9)
        val zoomedEast = projectWindPoint(52.52, 13.6, zoomed, 512f, 512f)
        assertEquals(zoomedEast.x, east.x, 0.001f)
        val rotated = windCameraFor(52.52, 13.405, 7.0, 90.0, 512.0, 512.0, 2.0)
        val rotatedEast = projectWindPoint(52.52, 13.6, rotated, 512f, 512f)
        assertTrue(kotlin.math.abs(rotatedEast.x - 256f) < 0.5f)
        assertTrue(rotatedEast.y < 256f)
    }

    @Test
    fun windParticlesAdvectDowngradientAndKeepTrails() {
        val grid = FfiWindGrid(
            width = 3u,
            height = 2u,
            north = 50.0,
            south = 49.5,
            west = 10.0,
            east = 10.75,
            u = List(6) { 10f },
            v = List(6) { 5f },
            attribution = "a",
        )
        val camera = WindCamera(49.75, 10.375, 7.0, 0.0, 1.0, 50.0, 49.5, 10.0, 10.75)
        val particle = WindParticle(49.75, 10.375, 0f, 10f).apply {
            trailLat[0] = lat
            trailLon[0] = lon
            trailCount = 1
        }
        val particles = mutableListOf(particle)
        stepWindParticles(particles, grid, camera, 0.033f, Random(7))
        assertEquals(1, particles.size)
        assertTrue(particle.lon > 10.375)
        assertTrue(particle.lat > 49.75)
        assertEquals(2, particle.trailCount)
        // An expired particle is respawned inside the grid/viewport overlap.
        particle.age = particle.maxAge + 1f
        stepWindParticles(particles, grid, camera, 0.033f, Random(7))
        assertTrue(particle.lat in 49.5..50.0)
        assertTrue(particle.lon in 10.0..10.75)
        assertEquals(1, particle.trailCount)
    }

    @Test
    fun windColorsFollowTheSharedSpeedScale() {
        val bands = listOf(
            10f to androidx.compose.ui.graphics.Color(0xFF93C5FD),
            20f to androidx.compose.ui.graphics.Color(0xFF38BDF8),
            40f to androidx.compose.ui.graphics.Color(0xFF34D399),
            60f to androidx.compose.ui.graphics.Color(0xFFFBBF24),
            80f to androidx.compose.ui.graphics.Color(0xFFF97316),
            120f to androidx.compose.ui.graphics.Color(0xFFEF4444),
            null to androidx.compose.ui.graphics.Color(0xFF991B1B),
        )
        assertEquals(androidx.compose.ui.graphics.Color(0xFF93C5FD), windColorForSpeed(1f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFF38BDF8), windColorForSpeed(5f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFF34D399), windColorForSpeed(10f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFFFBBF24), windColorForSpeed(15f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFFF97316), windColorForSpeed(20f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFFEF4444), windColorForSpeed(30f, bands))
        assertEquals(androidx.compose.ui.graphics.Color(0xFF991B1B), windColorForSpeed(40f, bands))
    }
}
