package com.gubcam.app

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Surface
import android.view.WindowManager
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean

/**
 * In-App Wi-Fi Screen Mirror fallback (Mode 3B):
 * `MediaProjection` -> `VirtualDisplay` -> hardware `MediaCodec` H.264 -> zero-copy
 * `NativeBridge.sendVideoFrameDirect`, plus optional `AudioPlaybackCapture` (Android 10+).
 */
class ScreenProjectionStreamer(
    private val context: Context,
    private val projection: MediaProjection,
    private val maxSize: Int = 1280,
    private val fps: Int = 30,
    private val bitrateBps: Int = 6_000_000,
    @Volatile private var useHevc: Boolean = false,
    private val onStopped: () -> Unit = {},
) {
    private val running = AtomicBoolean(false)
    private val reconfiguring = AtomicBoolean(false)
    private val stoppedCallbackFired = AtomicBoolean(false)
    private var codec: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var virtualDisplay: VirtualDisplay? = null
    private var videoThread: Thread? = null
    private var audioThread: Thread? = null
    private var audioRecord: AudioRecord? = null
    private var displayManager: DisplayManager? = null
    private val displayHandler = Handler(Looper.getMainLooper())
    private var screenReceiverRegistered = false
    @Volatile
    private var lastFrameSentMs: Long = 0L
    @Volatile
    private var streamStartNs: Long = 0L
    @Volatile
    private var activeHevc: Boolean = false
    @Volatile
    private var curWidth = 0
    @Volatile
    private var curHeight = 0
    @Volatile
    private var curDpi = 320

    private val screenWakeReceiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context?, intent: Intent?) {
            if (!running.get()) return
            if (intent?.action == Intent.ACTION_SCREEN_ON || intent?.action == Intent.ACTION_USER_PRESENT) {
                val wakeMarkMs = System.currentTimeMillis()
                try {
                    codec?.setParameters(Bundle().apply {
                        putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                    })
                } catch (_: Throwable) {}
                displayHandler.postDelayed({
                    if (running.get() && lastFrameSentMs < wakeMarkMs) {
                        val (nw, nh, ndpi) = readEncodedDisplayMetrics()
                        recreateVideoPipeline(nw, nh, ndpi)
                    }
                }, 600L)
            }
        }
    }

    fun setUseHevc(enabled: Boolean) {
        useHevc = enabled
        if (running.get() && enabled != activeHevc && curWidth > 0 && curHeight > 0) {
            recreateVideoPipeline(curWidth, curHeight, curDpi)
        }
    }

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            if (!running.get() || displayId != 0) return
            val (nw, nh, ndpi) = readEncodedDisplayMetrics()
            if (nw != curWidth || nh != curHeight) {
                recreateVideoPipeline(nw, nh, ndpi)
            }
        }
    }

    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            stop()
            if (stoppedCallbackFired.compareAndSet(false, true)) {
                displayHandler.post(onStopped)
            }
        }
    }

    private fun readEncodedDisplayMetrics(): Triple<Int, Int, Int> {
        val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager
        val metrics = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(metrics)
        val srcW = metrics.widthPixels.coerceAtLeast(16)
        val srcH = metrics.heightPixels.coerceAtLeast(16)
        val dpi = metrics.densityDpi.coerceAtLeast(120)
        val maxDim = maxOf(srcW, srcH)
        val scale = if (maxDim > maxSize) maxSize.toDouble() / maxDim.toDouble() else 1.0
        val ew = ((srcW * scale).toInt() and 1.inv()).coerceAtLeast(16)
        val eh = ((srcH * scale).toInt() and 1.inv()).coerceAtLeast(16)
        return Triple(ew, eh, dpi)
    }

    fun start(enableInternalAudio: Boolean = true) {
        if (!running.compareAndSet(false, true)) return
        stoppedCallbackFired.set(false)

        val (ew, eh, dpi) = readEncodedDisplayMetrics()
        curWidth = ew
        curHeight = eh
        curDpi = dpi

        projection.registerCallback(projectionCallback, displayHandler)
        val dm = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        displayManager = dm
        dm?.registerDisplayListener(displayListener, displayHandler)
        if (!screenReceiverRegistered) {
            try {
                val filter = IntentFilter().apply {
                    addAction(Intent.ACTION_SCREEN_ON)
                    addAction(Intent.ACTION_USER_PRESENT)
                }
                context.registerReceiver(screenWakeReceiver, filter)
                screenReceiverRegistered = true
            } catch (_: Throwable) {}
        }

        streamStartNs = System.nanoTime()
        lastFrameSentMs = System.currentTimeMillis()
        startVideoPipeline(ew, eh, dpi)
        if (enableInternalAudio && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            audioThread = Thread({ drainPlaybackAudioLoop() }, "gubcam-mp-audio").apply { start() }
        }
    }

    private fun isSoftwareEncoderName(name: String): Boolean {
        val lower = name.lowercase()
        return lower.startsWith("c2.android.") ||
            lower.startsWith("omx.google.") ||
            lower.contains(".sw.")
    }

    private fun listCandidateEncoders(mime: String): List<String?> {
        val out = mutableListOf<String?>()
        out.add(null)
        val hw = mutableListOf<String>()
        val sw = mutableListOf<String>()
        try {
            for (info in MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos) {
                if (!info.isEncoder) continue
                if (info.supportedTypes.none { it.equals(mime, ignoreCase = true) }) continue
                if (isSoftwareEncoderName(info.name)) sw.add(info.name) else hw.add(info.name)
            }
        } catch (_: Throwable) {
        }
        val seen = HashSet<String>()
        for (n in hw) if (seen.add(n)) out.add(n)
        for (n in sw) if (seen.add(n)) out.add(n)
        return out
    }

    private fun createConfiguredEncoder(ew: Int, eh: Int): Triple<MediaCodec, Surface, Boolean> {
        val mimes = if (useHevc) {
            listOf(MediaFormat.MIMETYPE_VIDEO_HEVC, MediaFormat.MIMETYPE_VIDEO_AVC)
        } else {
            listOf(MediaFormat.MIMETYPE_VIDEO_AVC)
        }
        var lastError: Throwable? = null

        for (mime in mimes) {
            val isHevcMime = mime == MediaFormat.MIMETYPE_VIDEO_HEVC
            for (codecName in listCandidateEncoders(mime)) {
                var enc: MediaCodec? = null
                try {
                    enc = if (codecName == null) {
                        MediaCodec.createEncoderByType(mime)
                    } else {
                        MediaCodec.createByCodecName(codecName)
                    }
                    val caps = try {
                        enc.codecInfo.getCapabilitiesForType(mime)
                    } catch (_: Throwable) {
                        null
                    }
                    val supportsLowLatency = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                        try {
                            caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true
                        } catch (_: Throwable) {
                            false
                        }
                    val tiers = listOf("optimal", "compat", "minimal")
                    for (tier in tiers) {
                        var surf: Surface? = null
                        try {
                            val fmt = MediaFormat.createVideoFormat(mime, ew, eh).apply {
                                setInteger(
                                    MediaFormat.KEY_COLOR_FORMAT,
                                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                                )
                                setInteger(MediaFormat.KEY_BIT_RATE, bitrateBps)
                                setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                                if (tier == "optimal") {
                                    setInteger(MediaFormat.KEY_PRIORITY, 0)
                                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                    }
                                    if (supportsLowLatency) {
                                        setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                                    }
                                    setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
                                } else if (tier == "compat") {
                                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                    }
                                    setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
                                }
                                // "minimal": required keys only
                            }
                            enc.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                            surf = enc.createInputSurface()
                            GubCamLogger.i(
                                "ScreenProjectionStreamer",
                                "Configured encoder ${enc.name} ($mime, tier=$tier, ${ew}x${eh}@$fps, lowLatency=$supportsLowLatency)",
                            )
                            return Triple(enc, surf, isHevcMime)
                        } catch (t: Throwable) {
                            lastError = t
                            GubCamLogger.w(
                                "ScreenProjectionStreamer",
                                "Encoder candidate ${codecName ?: mime} tier=$tier ${ew}x${eh} failed",
                                t,
                            )
                            try { surf?.release() } catch (_: Throwable) {}
                            try { enc.reset() } catch (_: Throwable) { break }
                        }
                    }
                    try { enc.release() } catch (_: Throwable) {}
                } catch (t: Throwable) {
                    lastError = t
                    GubCamLogger.w("ScreenProjectionStreamer", "Encoder candidate ${codecName ?: mime} create failed", t)
                    try { enc?.release() } catch (_: Throwable) {}
                }
            }
        }
        throw lastError ?: IllegalStateException("No compatible screen encoder found for ${ew}x${eh}")
    }

    private fun startVideoPipeline(ew: Int, eh: Int, dpi: Int) {
        val (enc, surface, isHevc) = createConfiguredEncoder(ew, eh)
        activeHevc = isHevc
        codec = enc
        inputSurface = surface
        curWidth = ew
        curHeight = eh
        curDpi = dpi

        val vd = virtualDisplay
        if (vd == null) {
            virtualDisplay = projection.createVirtualDisplay(
                "GubCamScreen",
                ew,
                eh,
                dpi,
                DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                surface,
                null,
                null,
            )
        } else {
            vd.resize(ew, eh, dpi)
            vd.surface = surface
        }
        enc.start()
        videoThread = Thread({ drainVideoLoop(enc, ew, eh) }, "gubcam-mp-video").apply { start() }
    }

    private fun recreateVideoPipeline(ew: Int, eh: Int, dpi: Int) {
        if (!running.get() || !reconfiguring.compareAndSet(false, true)) return
        Thread({
            try {
                val oldThread = videoThread
                val oldCodec = codec
                val oldSurface = inputSurface
                codec = null
                inputSurface = null
                virtualDisplay?.surface = null
                try { oldCodec?.signalEndOfInputStream() } catch (_: Throwable) {}
                try { oldCodec?.stop() } catch (_: Throwable) {}
                try { oldThread?.join(400) } catch (_: Throwable) {}
                try { oldCodec?.release() } catch (_: Throwable) {}
                try { oldSurface?.release() } catch (_: Throwable) {}
                if (running.get()) {
                    startVideoPipeline(ew, eh, dpi)
                }
            } catch (_: Throwable) {
            } finally {
                reconfiguring.set(false)
            }
        }, "gubcam-mp-reconf").start()
    }

    private fun drainVideoLoop(enc: MediaCodec, ew: Int, eh: Int) {
        val info = MediaCodec.BufferInfo()
        val startNs = if (streamStartNs > 0L) streamStartNs else System.nanoTime()
        var csdSentGen = -1L
        var lastCsd: ByteArray? = null
        var videoPtsOffsetUs: Long? = null

        try {
            while (running.get() && codec === enc) {
                val connected = NativeBridge.isConnected()
                val gen = if (connected) NativeBridge.sessionGeneration() else -1L
                if (connected && gen != csdSentGen) {
                    val csd = lastCsd ?: extractCsd(enc.outputFormat)
                    if (csd.isNotEmpty()) {
                        lastCsd = csd
                        if (NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                            csdSentGen = gen
                            try {
                                enc.setParameters(Bundle().apply {
                                    putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                                })
                            } catch (_: Throwable) {}
                        }
                    }
                }
                if (connected && NativeBridge.takeKeyframeRequest()) {
                    enc.setParameters(Bundle().apply {
                        putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                    })
                }
                val idx = enc.dequeueOutputBuffer(info, 5_000)
                when {
                    idx == MediaCodec.INFO_TRY_AGAIN_LATER -> continue
                    idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        val csd = extractCsd(enc.outputFormat)
                        if (csd.isNotEmpty()) {
                            lastCsd = csd
                            if (connected && NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                                csdSentGen = gen
                            }
                        }
                    }
                    idx >= 0 -> {
                        try {
                            val outBuf = enc.getOutputBuffer(idx)
                            if (outBuf != null && info.size > 0) {
                                if ((info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                    val csd = ByteArray(info.size)
                                    outBuf.position(info.offset)
                                    outBuf.limit(info.offset + info.size)
                                    outBuf.get(csd)
                                    lastCsd = csd
                                    if (connected && NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                                        csdSentGen = gen
                                    }
                                } else {
                                    if (connected && csdSentGen != gen) {
                                        val csd = lastCsd ?: extractCsd(enc.outputFormat)
                                        if (csd.isNotEmpty()) {
                                            lastCsd = csd
                                            if (NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                                                csdSentGen = gen
                                            }
                                        }
                                    }
                                    if (connected && csdSentGen == gen) {
                                        val isIdr = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                                        val captureUs = (System.nanoTime() - startNs) / 1000L
                                        val offset = videoPtsOffsetUs
                                            ?: (info.presentationTimeUs - captureUs).also { videoPtsOffsetUs = it }
                                        val normPtsUs = (info.presentationTimeUs - offset).coerceAtLeast(0L)
                                        lastFrameSentMs = System.currentTimeMillis()
                                        val sent = NativeBridge.sendVideoFrameDirect(
                                            outBuf,
                                            info.offset,
                                            info.size,
                                            normPtsUs,
                                            captureUs,
                                            0,
                                            0,
                                            isIdr,
                                        )
                                        if (!sent) {
                                            csdSentGen = -1L
                                        }
                                    }
                                }
                            }
                        } finally {
                            enc.releaseOutputBuffer(idx, false)
                        }
                    }
                }
            }
        } catch (t: Throwable) {
            if (running.get()) {
                GubCamLogger.w("ScreenProjectionStreamer", "Video loop failed", t)
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun drainPlaybackAudioLoop() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        val sampleRate = 48_000
        val frameSamples = 480
        val frameBytes = frameSamples * 2
        try {
            val captureCfg = AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val fmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                .build()
            val minBuf = AudioRecord.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            val rec = AudioRecord.Builder()
                .setAudioFormat(fmt)
                .setBufferSizeInBytes(maxOf(minBuf, frameBytes * 8))
                .setAudioPlaybackCaptureConfig(captureCfg)
                .build()
            if (rec.state != AudioRecord.STATE_INITIALIZED) {
                GubCamLogger.w("ScreenProjectionStreamer", "AudioPlaybackCapture AudioRecord failed to initialize (state=${rec.state})")
                rec.release()
                return
            }
            audioRecord = rec
            rec.startRecording()
            GubCamLogger.i("ScreenProjectionStreamer", "AudioPlaybackCapture started (48 kHz mono PCM)")

            val directBuf = ByteBuffer.allocateDirect(frameBytes)
            val startNs = if (streamStartNs > 0L) streamStartNs else System.nanoTime()
            var configuredGen = -1L
            while (running.get()) {
                directBuf.clear()
                val read = rec.read(directBuf, frameBytes)
                val connected = NativeBridge.isConnected()
                val gen = if (connected) NativeBridge.sessionGeneration() else -1L
                if (connected && gen != configuredGen) {
                    if (NativeBridge.sendAudioConfig(false, 1, frameSamples, 0)) {
                        configuredGen = gen
                    }
                }
                if (read > 0 && connected && gen == configuredGen) {
                    val ptsUs = (System.nanoTime() - startNs) / 1000L
                    val ok = NativeBridge.sendSystemAudioPcmDirect(directBuf, 0, read, ptsUs)
                    if (!ok) {
                        configuredGen = -1L
                    }
                } else if (read < 0) {
                    GubCamLogger.w("ScreenProjectionStreamer", "AudioPlaybackCapture read error: $read")
                }
            }
        } catch (t: Throwable) {
            if (running.get()) {
                GubCamLogger.w("ScreenProjectionStreamer", "Playback audio loop failed", t)
            }
        }
    }

    private fun extractCsd(fmt: MediaFormat): ByteArray {
        val csd0 = fmt.getByteBuffer("csd-0")
        val csd1 = fmt.getByteBuffer("csd-1")
        val n0 = csd0?.remaining() ?: 0
        val n1 = csd1?.remaining() ?: 0
        val out = ByteArray(n0 + n1)
        csd0?.duplicate()?.get(out, 0, n0)
        csd1?.duplicate()?.get(out, n0, n1)
        return out
    }

    fun stop() {
        if (!running.getAndSet(false)) return
        if (screenReceiverRegistered) {
            try { context.unregisterReceiver(screenWakeReceiver) } catch (_: Throwable) {}
            screenReceiverRegistered = false
        }
        try { displayManager?.unregisterDisplayListener(displayListener) } catch (_: Throwable) {}
        displayManager = null
        try { projection.unregisterCallback(projectionCallback) } catch (_: Throwable) {}
        try { virtualDisplay?.release() } catch (_: Throwable) {}
        virtualDisplay = null
        try { audioRecord?.stop() } catch (_: Throwable) {}
        try { audioRecord?.release() } catch (_: Throwable) {}
        audioRecord = null
        try { codec?.stop() } catch (_: Throwable) {}
        try { codec?.release() } catch (_: Throwable) {}
        codec = null
        try { inputSurface?.release() } catch (_: Throwable) {}
        inputSurface = null
        try { projection.stop() } catch (_: Throwable) {}
        videoThread?.join(500)
        audioThread?.join(500)
    }
}
