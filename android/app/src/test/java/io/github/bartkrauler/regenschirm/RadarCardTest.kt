package io.github.bartkrauler.regenschirm

import io.github.bartkrauler.regenschirm.ui.BoundedLruCache
import io.github.bartkrauler.regenschirm.ui.MAP_RESPONSE_LIMIT
import io.github.bartkrauler.regenschirm.ui.MAX_SATELLITE_IMAGE_SIDE
import io.github.bartkrauler.regenschirm.ui.RadarMapVisibility
import io.github.bartkrauler.regenschirm.ui.earliestWarningExpiryMillis
import io.github.bartkrauler.regenschirm.ui.enforceMapResponseLimit
import io.github.bartkrauler.regenschirm.ui.frameLabel
import io.github.bartkrauler.regenschirm.ui.frameLabelWidthCandidates
import io.github.bartkrauler.regenschirm.ui.isPrecipTypeSlotCurrent
import io.github.bartkrauler.regenschirm.ui.mergeTimelineSlots
import io.github.bartkrauler.regenschirm.ui.nowFrameIndex
import io.github.bartkrauler.regenschirm.ui.resolveTimelineIndex
import io.github.bartkrauler.regenschirm.ui.radarCardVisible
import io.github.bartkrauler.regenschirm.ui.slotLabel
import io.github.bartkrauler.regenschirm.ui.slotLabelWidthCandidates
import io.github.bartkrauler.regenschirm.ui.roadClustersFeatureCollection
import io.github.bartkrauler.regenschirm.ui.satelliteDimensionsAllowed
import io.github.bartkrauler.regenschirm.ui.stationsFeatureCollection
import io.github.bartkrauler.regenschirm.ui.stationViewportBounds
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
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import java.time.Instant
import uniffi.regenschirm_ffi.FfiTimelineSlot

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

}
