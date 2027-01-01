package com.gubcam.app

import android.content.Context
import android.graphics.SurfaceTexture
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.util.Size

data class CameraLensSpec(
    val cameraId: String,
    val label: String,
    val facing: Int, // 0=back, 1=front, 2=external
    val hasFlash: Boolean,
    val minZoom: Float,
    val maxZoom: Float,
    val resolutions: List<Pair<Int, Int>>,
    val fpsOptions: List<Int>,
    val lensType: String = "back", // "back" | "wide" | "tele" | "front" | "ext"
    val previewSizes: List<Pair<Int, Int>> = emptyList(),
)

data class DeviceCameraCapabilities(
    val lenses: List<CameraLensSpec>,
    val supportsHevc: Boolean,
) {
    fun encodeSpec(): String {
        val sb = StringBuilder()
        sb.append("CODECS:1")
        if (supportsHevc) sb.append(",2")
        sb.append('\n')
        for (lens in lenses) {
            val res = lens.resolutions.joinToString(",") { "${it.first}x${it.second}" }
            val fps = lens.fpsOptions.joinToString(",")
            val safeLabel = lens.label.replace("|", "/").replace("\n", " ")
            sb.append("LENS|")
                .append(lens.cameraId).append('|')
                .append(safeLabel).append('|')
                .append(lens.facing).append('|')
                .append(if (lens.hasFlash) "1" else "0").append('|')
                .append("%.2f".format(java.util.Locale.US, lens.minZoom)).append('|')
                .append("%.2f".format(java.util.Locale.US, lens.maxZoom)).append('|')
                .append(res).append('|')
                .append(fps).append('\n')
        }
        return sb.toString()
    }
}

object CameraCapabilitiesHelper {
    private val CANDIDATE_RES = listOf(
        640 to 480,
        1280 to 720,
        1920 to 1080,
        2560 to 1440,
        3840 to 2160,
    )
    private val CANDIDATE_FPS = listOf(30, 60)

    fun probe(context: Context): DeviceCameraCapabilities {
        val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val avcCaps = findEncoderCapabilities(MediaFormat.MIMETYPE_VIDEO_AVC)
        val seenIds = LinkedHashSet<String>()

        val backEntries = mutableListOf<Triple<String, Float, CameraCharacteristics>>()
        val frontEntries = mutableListOf<Pair<String, CameraCharacteristics>>()
        val extEntries = mutableListOf<Pair<String, CameraCharacteristics>>()

        fun registerCandidate(id: String, chars: CameraCharacteristics) {
            if (!seenIds.add(id)) return
            val caps = chars.get(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES)
            if (caps != null && !caps.contains(CameraCharacteristics.REQUEST_AVAILABLE_CAPABILITIES_BACKWARD_COMPATIBLE)) {
                return
            }
            if (chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP) == null) {
                return
            }
            when (chars.get(CameraCharacteristics.LENS_FACING)) {
                CameraCharacteristics.LENS_FACING_BACK -> {
                    val focal = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)
                        ?.minOrNull() ?: Float.MAX_VALUE
                    backEntries.add(Triple(id, focal, chars))
                }
                CameraCharacteristics.LENS_FACING_FRONT -> frontEntries.add(id to chars)
                else -> extEntries.add(id to chars)
            }
        }

        val publicCameraIds = manager.cameraIdList.toSet()
        // Collect non-standalone physical sub-camera IDs declared by PUBLIC logical cameras
        // (API 28+). On Pixel/Samsung devices, camera "0" is a logical multi-camera whose
        // physicalCameraIds (e.g. "2", "3") are NOT in cameraIdList and cannot be opened
        // directly via openCamera(); skipping them lets the working "0@zoom=0.60" fallback run.
        // We intentionally inspect only publicCameraIds so Qualcomm/Nothing devices where "0"
        // is non-logical and hidden aux ID "2" IS standalone keep their 60 FPS ultra-wide lens.
        val nonStandalonePhysicalIds = HashSet<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            for (pubId in publicCameraIds) {
                try {
                    val pubChars = manager.getCameraCharacteristics(pubId)
                    val physIds = try {
                        pubChars.physicalCameraIds
                    } catch (_: Throwable) {
                        emptySet()
                    }
                    for (physId in physIds) {
                        if (physId !in publicCameraIds) {
                            nonStandalonePhysicalIds.add(physId)
                        }
                    }
                } catch (_: Throwable) {}
            }
        }

        val probeIds = LinkedHashSet<String>()
        probeIds.addAll(manager.cameraIdList)
        // Probe hidden auxiliary camera IDs (Nothing Phone / Qualcomm / Xiaomi / OnePlus ultra-wide/tele),
        // skipping non-standalone physical sub-cameras of public logical cameras.
        for (extra in listOf("2", "3", "4", "5")) {
            if (extra !in nonStandalonePhysicalIds) {
                probeIds.add(extra)
            }
        }

        for (id in probeIds) {
            try {
                val chars = manager.getCameraCharacteristics(id)
                registerCandidate(id, chars)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    val physIds = try {
                        chars.physicalCameraIds
                    } catch (_: Throwable) {
                        emptySet()
                    }
                    // Only register physical IDs that are actually openable via openCamera(id);
                    // non-standalone physical sub-cameras throw IllegalArgumentException and would
                    // suppress the working logical @zoom=0.60 ultra-wide fallback.
                    for (physId in physIds) {
                        if (physId !in publicCameraIds) continue
                        try {
                            val physChars = manager.getCameraCharacteristics(physId)
                            registerCandidate(physId, physChars)
                        } catch (_: Throwable) {}
                    }
                }
            } catch (_: Throwable) {}
        }

        // Deduplicate entries with identical (facing, roundedFocalMm) keeping the first (logical/primary).
        fun dedupBack(list: List<Triple<String, Float, CameraCharacteristics>>): List<Triple<String, Float, CameraCharacteristics>> {
            val seen = HashSet<Int>()
            val out = mutableListOf<Triple<String, Float, CameraCharacteristics>>()
            for (item in list) {
                val key = (item.second * 10f).toInt()
                if (item.second == Float.MAX_VALUE || seen.add(key)) {
                    out.add(item)
                }
            }
            return out
        }
        val uniqueBack = dedupBack(backEntries)

        val lenses = mutableListOf<CameraLensSpec>()
        var hasWidePhysical = false

        if (uniqueBack.isNotEmpty()) {
            // Identify primary camera ("0" preferred, else first in cameraIdList order) as Main,
            // and classify all other back cameras relative to mainFocal (NEVER relative to ultra-wide!).
            val primaryEntry = uniqueBack.firstOrNull { it.first == "0" } ?: uniqueBack.first()
            val mainFocal = primaryEntry.second

            val classified = uniqueBack.map { (id, focal, chars) ->
                val (label, lensType, order) = when {
                    id == primaryEntry.first -> Triple("Main", "back", 0)
                    focal < mainFocal * 0.80f -> {
                        hasWidePhysical = true
                        Triple("Ultra-wide", "wide", 1)
                    }
                    focal > mainFocal * 1.45f -> Triple("Telephoto", "tele", 2)
                    else -> Triple("Main ($id)", "back", 3)
                }
                Triple(order, buildLensSpec(id, label, 0, chars, avcCaps, lensType), focal)
            }.sortedBy { it.first }

            for ((_, spec, _) in classified) {
                lenses.add(spec)
                if (spec.cameraId == primaryEntry.first && !hasWidePhysical && spec.minZoom < 0.85f) {
                    val wideZoom = 0.60f.coerceIn(spec.minZoom, 0.85f)
                    lenses.add(
                        spec.copy(
                            cameraId = "${spec.cameraId}@zoom=${"%.2f".format(java.util.Locale.US, wideZoom)}",
                            label = "Ultra-wide (${"%.1f".format(java.util.Locale.US, wideZoom)}x)",
                            lensType = "wide",
                        ),
                    )
                    hasWidePhysical = true
                }
            }
        }

        frontEntries.forEachIndexed { idx, (id, chars) ->
            val label = if (frontEntries.size == 1) "Front" else "Front (${idx + 1})"
            lenses.add(buildLensSpec(id, label, 1, chars, avcCaps, "front"))
        }

        extEntries.forEach { (id, chars) ->
            lenses.add(buildLensSpec(id, "Camera $id", 2, chars, avcCaps, "ext"))
        }

        return DeviceCameraCapabilities(
            lenses = lenses,
            supportsHevc = findEncoderCapabilities(MediaFormat.MIMETYPE_VIDEO_HEVC) != null,
        )
    }

    private fun queryVendorIntArray(chars: CameraCharacteristics, keyName: String): IntArray? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return null
        return try {
            val key = CameraCharacteristics.Key(keyName, IntArray::class.java)
            chars.get(key)
        } catch (_: Throwable) {
            null
        }
    }

    private fun vendorTablesSupport60Fps(chars: CameraCharacteristics): Boolean {
        // Android 11+ hides vendor keys from chars.keys for third-party apps, so query known
        // Qualcomm/OEM video FPS tables directly via CameraCharacteristics.Key(name, IntArray).
        val videoCfg = queryVendorIntArray(
            chars,
            "org.quic.camera2.VideoConfigurations.info.VideoConfigurationsTable",
        )
        if (videoCfg != null && videoCfg.size >= 4) {
            // 8-int rows: [w, h, maxFps, minFps/targetFps, ...]
            var i = 0
            while (i + 3 < videoCfg.size) {
                val w = videoCfg[i]
                val h = videoCfg[i + 1]
                val f1 = videoCfg[i + 2]
                val f2 = videoCfg[i + 3]
                if (w >= 1280 && h >= 720 && f1 in 58..120 && f2 in 58..120) {
                    return true
                }
                i += 8
            }
        }
        val hfrTbl = queryVendorIntArray(
            chars,
            "org.quic.camera2.customhfrfps.info.CustomHFRFpsTable",
        )
        if (hfrTbl != null && hfrTbl.size >= 3) {
            // 3-int triples: [w, h, fps]
            var i = 0
            while (i + 2 < hfrTbl.size) {
                val w = hfrTbl[i]
                val h = hfrTbl[i + 1]
                val f = hfrTbl[i + 2]
                if (w >= 1280 && h >= 720 && f in 58..120) {
                    return true
                }
                i += 3
            }
        }
        val streamFpsTbl = queryVendorIntArray(
            chars,
            "org.quic.camera2.streamBasedFPS.info.StreamBasedFPSTable",
        )
        if (streamFpsTbl != null && streamFpsTbl.size >= 4) {
            // 4-int rows: [w, h, minFps, maxFps]
            var i = 0
            while (i + 3 < streamFpsTbl.size) {
                val w = streamFpsTbl[i]
                val h = streamFpsTbl[i + 1]
                val minF = streamFpsTbl[i + 2]
                val maxF = streamFpsTbl[i + 3]
                if (w >= 1280 && h >= 720 && minF in 58..120 && maxF in 58..120) {
                    return true
                }
                i += 4
            }
        }
        val mtkHfps = queryVendorIntArray(
            chars,
            "com.mediatek.streamingfeature.availableHfpsMaxResolutions",
        )
        if (mtkHfps != null && mtkHfps.size >= 3) {
            // MTK HFPS table: [w, h, fps] triples (or 4-int rows starting with w, h, fps).
            var i = 0
            while (i + 2 < mtkHfps.size) {
                val w = mtkHfps[i]
                val h = mtkHfps[i + 1]
                val f = mtkHfps[i + 2]
                if (w >= 1280 && h >= 720 && f in 58..120) {
                    return true
                }
                i += 3
            }
        }
        val videoFps = queryVendorIntArray(
            chars,
            "org.quic.camera2.streamBasedFPS.info.VideoFPS",
        )
        if (videoFps != null && videoFps.any { it in 58..120 }) {
            return true
        }
        // Fallback scan over chars.keys for older Android or other SoC vendors.
        return try {
            chars.keys.any { k ->
                val isFpsTable = k.name.contains("CustomHFRFpsTable", ignoreCase = true) ||
                    k.name.contains("VideoConfigurationsTable", ignoreCase = true)
                if (!isFpsTable) {
                    false
                } else {
                    @Suppress("UNCHECKED_CAST")
                    val raw = try {
                        chars.get(k as CameraCharacteristics.Key<Any>)
                    } catch (_: Throwable) {
                        null
                    }
                    when (raw) {
                        is IntArray -> raw.any { it in 58..120 }
                        else -> true
                    }
                }
            }
        } catch (_: Throwable) {
            false
        }
    }

    private fun buildLensSpec(
        id: String,
        label: String,
        facing: Int,
        chars: CameraCharacteristics,
        avcCaps: android.media.MediaCodecInfo.VideoCapabilities?,
        lensType: String,
    ): CameraLensSpec {
        val hasFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
        var minZoom = 1.0f
        var maxZoom = 1.0f
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val zr = chars.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)
            if (zr != null) {
                minZoom = zr.lower.coerceAtLeast(0.5f)
                maxZoom = zr.upper.coerceAtLeast(1.0f)
            }
        } else {
            maxZoom = (chars.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1f)
                .coerceAtLeast(1.0f)
        }

        val map = chars.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
        val surfaceTextureSizes = try {
            map?.getOutputSizes(SurfaceTexture::class.java)
                ?.map { it.width to it.height }
                ?.distinct()
                .orEmpty()
        } catch (_: Throwable) {
            emptyList()
        }
        val recorderSizes = try {
            map?.getOutputSizes(android.media.MediaRecorder::class.java)
                ?.map { it.width to it.height }
                ?.toSet()
        } catch (_: Throwable) {
            null
        }
        val outSizes = recorderSizes ?: surfaceTextureSizes.toSet().ifEmpty { null }
        val resolutions = CANDIDATE_RES.filter { (w, h) ->
            val camOk = outSizes == null || outSizes.contains(w to h) || outSizes.contains(h to w)
            val encOk = avcCaps == null || try {
                avcCaps.isSizeSupported(w, h)
            } catch (_: Throwable) {
                true
            }
            camOk && encOk
        }.ifEmpty { listOf(640 to 480, 1280 to 720) }

        val fpsRanges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
        val hsFpsRanges = try {
            map?.highSpeedVideoFpsRanges
        } catch (_: Throwable) {
            null
        }
        val minFrameSupports60 = try {
            map != null && resolutions.any { (w, h) ->
                val d1 = try {
                    map.getOutputMinFrameDuration(android.media.MediaRecorder::class.java, Size(w, h))
                } catch (_: Throwable) {
                    0L
                }
                val d2 = if (d1 > 0L) {
                    d1
                } else {
                    try {
                        map.getOutputMinFrameDuration(SurfaceTexture::class.java, Size(w, h))
                    } catch (_: Throwable) {
                        0L
                    }
                }
                d2 in 1L..17_500_000L
            }
        } catch (_: Throwable) {
            false
        }
        val hasQuic60VendorTable = vendorTablesSupport60Fps(chars)
        val encoderSupports60 = avcCaps == null || try {
            avcCaps.areSizeAndRateSupported(1280, 720, 60.0)
        } catch (_: Throwable) {
            true
        }
        val fpsOptions = CANDIDATE_FPS.filter { target ->
            if (fpsRanges == null) {
                target <= 30
            } else if (target >= 50) {
                encoderSupports60 && (
                    fpsRanges.any { it.upper >= target } ||
                        (hsFpsRanges?.any { it.upper >= target } == true) ||
                        minFrameSupports60 ||
                        hasQuic60VendorTable
                    )
            } else {
                fpsRanges.any { it.upper >= target }
            }
        }.ifEmpty { listOf(30) }
        val aeSummary = fpsRanges?.joinToString(",") { "${it.lower}-${it.upper}" } ?: "null"
        val mtkHfpsSummary = queryVendorIntArray(
            chars,
            "com.mediatek.streamingfeature.availableHfpsMaxResolutions",
        )?.take(12)?.joinToString(",") ?: "none"
        val socName = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) Build.SOC_MODEL else Build.HARDWARE
        GubCamLogger.i(
            "CameraCaps",
            "Lens id=$id ($label/$lensType) soc=$socName fps=$fpsOptions ae=[$aeSummary] vendor60=$hasQuic60VendorTable mtkHfps=[$mtkHfpsSummary] hs=${hsFpsRanges?.isNotEmpty() == true} minDur60=$minFrameSupports60 res=${resolutions.joinToString(",") { "${it.first}x${it.second}" }}",
        )

        return CameraLensSpec(
            cameraId = id,
            label = label,
            facing = facing,
            hasFlash = hasFlash,
            minZoom = minZoom,
            maxZoom = maxZoom,
            resolutions = resolutions,
            fpsOptions = fpsOptions,
            lensType = lensType,
            previewSizes = surfaceTextureSizes,
        )
    }

    /**
     * Selects a HAL-supported `SurfaceTexture` preview buffer size (capped to <= 1280x720)
     * matching the active video aspect ratio so front cameras never silently substitute a 4:3
     * buffer when encoding 1080p/1440p/4K video.
     */
    fun choosePreviewBufferSize(lens: CameraLensSpec?, videoW: Int, videoH: Int): Pair<Int, Int> {
        return choosePreviewBufferSizeFromList(lens?.previewSizes.orEmpty(), videoW, videoH)
    }

    fun choosePreviewBufferSizeForCharacteristics(
        chars: CameraCharacteristics?,
        videoW: Int,
        videoH: Int,
    ): Pair<Int, Int> {
        val sizes = try {
            chars?.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(SurfaceTexture::class.java)
                ?.map { it.width to it.height }
                ?.distinct()
                .orEmpty()
        } catch (_: Throwable) {
            emptyList()
        }
        return choosePreviewBufferSizeFromList(sizes, videoW, videoH)
    }

    fun choosePreviewBufferSizeFromList(
        previewSizes: List<Pair<Int, Int>>,
        videoW: Int,
        videoH: Int,
    ): Pair<Int, Int> {
        val safeW = videoW.coerceAtLeast(320)
        val safeH = videoH.coerceAtLeast(240)
        val targetAspect = safeW.toFloat() / safeH.toFloat()
        val candidates = previewSizes
            .filter { (w, h) -> w >= h && w >= 320 && h >= 240 }
        if (candidates.isEmpty()) {
            return if (safeW > 1280 || safeH > 720) {
                val scale = minOf(1280f / safeW, 720f / safeH)
                val pw = ((safeW * scale).toInt() / 2) * 2
                val ph = ((safeH * scale).toInt() / 2) * 2
                pw.coerceAtLeast(320) to ph.coerceAtLeast(240)
            } else {
                safeW to safeH
            }
        }
        val sameAspect = candidates.filter { (w, h) ->
            kotlin.math.abs((w.toFloat() / h.toFloat()) - targetAspect) <= 0.03f
        }
        val cappedMatch = sameAspect
            .filter { (w, h) -> w <= 1280 && h <= 720 }
            .maxByOrNull { (w, h) -> w.toLong() * h.toLong() }
        if (cappedMatch != null) return cappedMatch

        val smallestMatch = sameAspect.minByOrNull { (w, h) -> w.toLong() * h.toLong() }
        if (smallestMatch != null) return smallestMatch

        val pool = candidates.filter { (w, h) -> w <= 1280 && h <= 720 }.ifEmpty { candidates }
        return pool.minByOrNull { (w, h) ->
            kotlin.math.abs((w.toFloat() / h.toFloat()) - targetAspect)
        } ?: (safeW to safeH)
    }

    private var cachedAvcCapsList: List<android.media.MediaCodecInfo.VideoCapabilities> = emptyList()
    private var cachedHevcCapsList: List<android.media.MediaCodecInfo.VideoCapabilities> = emptyList()
    private var encoderCapsProbed: Boolean = false

    fun encoderSupportsFormat(w: Int, h: Int, fps: Int, useHevc: Boolean): Boolean {
        if (fps <= 30) return true
        if (!encoderCapsProbed) {
            cachedAvcCapsList = findAllEncoderCapabilities(MediaFormat.MIMETYPE_VIDEO_AVC)
            cachedHevcCapsList = findAllEncoderCapabilities(MediaFormat.MIMETYPE_VIDEO_HEVC)
            encoderCapsProbed = true
        }
        val capsList = if (useHevc) {
            cachedHevcCapsList.ifEmpty { cachedAvcCapsList }
        } else {
            cachedAvcCapsList
        }
        if (capsList.isEmpty()) return true
        // Use a small tolerance (55.2 fps for 60 fps) so OEM media_codecs.xml tables listing
        // 58-59.94 fps never falsely reject genuine 60 fps hardware encoders.
        val reqRate = (fps * 0.92).coerceAtLeast(30.0)
        return capsList.any { caps ->
            try {
                caps.areSizeAndRateSupported(w, h, reqRate)
            } catch (_: Throwable) {
                true
            }
        }
    }

    private fun isHardwareEncoder(ci: android.media.MediaCodecInfo): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return ci.isHardwareAccelerated && !ci.isSoftwareOnly
        }
        val lower = ci.name.lowercase(java.util.Locale.US)
        return !lower.startsWith("omx.google.") && !lower.startsWith("c2.android.")
    }

    private fun findAllEncoderCapabilities(mime: String): List<android.media.MediaCodecInfo.VideoCapabilities> {
        return try {
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
            val matching = list.codecInfos.filter { ci ->
                ci.isEncoder && ci.supportedTypes.any { it.equals(mime, ignoreCase = true) }
            }
            val preferred = matching.filter { isHardwareEncoder(it) }.ifEmpty { matching }
            preferred.mapNotNull { ci ->
                try {
                    ci.getCapabilitiesForType(mime).videoCapabilities
                } catch (_: Throwable) {
                    null
                }
            }
        } catch (_: Throwable) {
            emptyList()
        }
    }

    private fun findEncoderCapabilities(mime: String): android.media.MediaCodecInfo.VideoCapabilities? {
        return findAllEncoderCapabilities(mime).maxByOrNull { caps ->
            val maxW = caps.supportedWidths.upper.toLong()
            val maxH = caps.supportedHeights.upper.toLong()
            maxW * maxH
        }
    }
}
