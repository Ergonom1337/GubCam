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
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * In-App Wi-Fi Screen Mirror fallback (Mode 3B):
 * `MediaProjection` -> `VirtualDisplay` -> hardware `MediaCodec` H.264/HEVC -> non-blocking
 * pooled TX queue -> zero-copy `NativeBridge.sendVideoFrameDirect`, plus optional
 * `AudioPlaybackCapture` (Android 10+).
 */
class ScreenProjectionStreamer(
    private val context: Context,
    private val projection: MediaProjection,
    private val maxSize: Int = 1280,
    private val fps: Int = 60,
    private val bitrateBps: Int = 6_000_000,
    @Volatile private var useHevc: Boolean = false,
    private val onStopped: () -> Unit = {},
) {
    private class TxPacket(val buf: ByteBuffer) {
        var len: Int = 0
        var ptsUs: Long = 0L
        var captureUs: Long = 0L
        var isIdr: Boolean = false
    }

    private class ActiveCodec(
        val codec: MediaCodec,
        val surface: Surface,
    ) {
        val releaseDeferred = AtomicBoolean(false)
        val drainExited = AtomicBoolean(false)
        val releaseClaimed = AtomicBoolean(false)

        fun releaseOnce() {
            if (releaseClaimed.compareAndSet(false, true)) {
                try { codec.stop() } catch (_: Throwable) {}
                try { codec.release() } catch (_: Throwable) {}
                try { surface.release() } catch (_: Throwable) {}
            }
        }
    }

    private val running = AtomicBoolean(false)
    private val reconfiguring = AtomicBoolean(false)
    private val stoppedCallbackFired = AtomicBoolean(false)
    private val pipelineLock = Any()
    private val reconfLock = Any()
    @Volatile
    private var reconfThread: Thread? = null
    @Volatile
    private var pendingResize: Triple<Int, Int, Int>? = null
    @Volatile
    private var pendingReconf: Boolean = false
    @Volatile
    private var activeCodec: ActiveCodec? = null
    @Volatile
    private var codec: MediaCodec? = null
    @Volatile
    private var inputSurface: Surface? = null
    @Volatile
    private var virtualDisplay: VirtualDisplay? = null
    @Volatile
    private var videoThread: Thread? = null
    @Volatile
    private var txThread: Thread? = null
    @Volatile
    private var audioThread: Thread? = null
    @Volatile
    private var audioRecord: AudioRecord? = null
    private val pendingTxQueue = ArrayBlockingQueue<TxPacket>(8)
    private val freeTxPool = ArrayBlockingQueue<TxPacket>(10)
    private val txDropUntilIdr = AtomicBoolean(false)
    private val txConfigInvalidated = AtomicBoolean(false)
    private val consecutiveVideoErrors = AtomicInteger(0)
    private val diagTxMaxUs = AtomicLong(0L)
    private val diagTxDrops = AtomicInteger(0)
    private val diagTxQMax = AtomicInteger(0)
    @Volatile
    private var displayManager: DisplayManager? = null
    private val displayHandler = Handler(Looper.getMainLooper())
    @Volatile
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
        // Align to multiples of 16 for universal HW AVC/HEVC encoder compatibility (e.g. 1080x2340).
        val ew = ((srcW * scale).toInt() and 15.inv()).coerceAtLeast(16)
        val eh = ((srcH * scale).toInt() and 15.inv()).coerceAtLeast(16)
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
        consecutiveVideoErrors.set(0)
        try {
            startVideoPipeline(ew, eh, dpi)
            if (enableInternalAudio && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                audioThread = Thread({ drainPlaybackAudioLoop() }, "gubcam-mp-audio").apply { start() }
            }
        } catch (t: Throwable) {
            stop()
            throw t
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
                    val targetFps = if (fps <= 45) 30 else 60
                    val repeatAfterUs = 1_000_000L / targetFps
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
                                setInteger(MediaFormat.KEY_FRAME_RATE, targetFps)
                                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
                                if (tier == "optimal") {
                                    setInteger(MediaFormat.KEY_PRIORITY, 0)
                                    setInteger(MediaFormat.KEY_OPERATING_RATE, targetFps)
                                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                        setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, targetFps.toFloat())
                                    }
                                    if (supportsLowLatency) {
                                        setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                                    }
                                    setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, repeatAfterUs)
                                } else if (tier == "compat") {
                                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                        setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                        setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, targetFps.toFloat())
                                    }
                                    setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, repeatAfterUs)
                                }
                                // "minimal": required keys only
                            }
                            enc.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                            surf = enc.createInputSurface()
                            GubCamLogger.i(
                                "ScreenProjectionStreamer",
                                "Configured encoder ${enc.name} ($mime, tier=$tier, ${ew}x${eh}@$targetFps, lowLatency=$supportsLowLatency)",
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
        val holder = ActiveCodec(enc, surface)
        val started = synchronized(pipelineLock) {
            if (!running.get()) {
                false
            } else {
                try {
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
                    activeHevc = isHevc
                    activeCodec = holder
                    codec = enc
                    inputSurface = surface
                    curWidth = ew
                    curHeight = eh
                    curDpi = dpi
                    drainPendingTxQueue()
                    txDropUntilIdr.set(false)
                    txConfigInvalidated.set(false)
                    txThread = Thread({ txLoop(holder) }, "gubcam-mp-net-tx").apply { start() }
                    videoThread = Thread({ drainVideoLoop(holder, ew, eh) }, "gubcam-mp-video").apply { start() }
                    true
                } catch (t: Throwable) {
                    try { virtualDisplay?.surface = null } catch (_: Throwable) {}
                    holder.releaseOnce()
                    throw t
                }
            }
        }
        if (!started) {
            holder.releaseOnce()
        }
    }

    private fun teardownVideoPipeline() {
        val oldHolder: ActiveCodec?
        val oldThread: Thread?
        val oldTxThread: Thread?
        synchronized(pipelineLock) {
            oldHolder = activeCodec
            oldThread = videoThread
            oldTxThread = txThread
            activeCodec = null
            codec = null
            inputSurface = null
            videoThread = null
            txThread = null
            try { virtualDisplay?.surface = null } catch (_: Throwable) {}
        }
        if (oldHolder != null) {
            try { oldHolder.codec.signalEndOfInputStream() } catch (_: Throwable) {}
            try { oldHolder.codec.stop() } catch (_: Throwable) {}
        }
        if (oldThread != null && oldThread !== Thread.currentThread()) {
            try { oldThread.join(1500) } catch (_: Throwable) {}
        }
        drainPendingTxQueue()
        oldTxThread?.interrupt()
        if (oldTxThread != null && oldTxThread !== Thread.currentThread()) {
            try { oldTxThread.join(500) } catch (_: Throwable) {}
        }
        if (oldHolder != null) {
            oldHolder.releaseDeferred.set(true)
            if (oldHolder.drainExited.get() || oldThread == null || !oldThread.isAlive) {
                oldHolder.releaseOnce()
            }
        }
    }

    private fun drainPendingTxQueue() {
        while (true) {
            val pkt = pendingTxQueue.poll() ?: break
            if (freeTxPool.size < 10) freeTxPool.offer(pkt)
        }
    }

    private fun txLoop(holder: ActiveCodec) {
        while (running.get() && activeCodec === holder) {
            val pkt = try {
                pendingTxQueue.poll(50L, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                break
            } ?: continue
            try {
                if (!running.get() || activeCodec !== holder) break
                val t0 = System.nanoTime()
                val sent = NativeBridge.sendVideoFrameDirect(
                    pkt.buf,
                    0,
                    pkt.len,
                    pkt.ptsUs,
                    pkt.captureUs,
                    0,
                    0,
                    pkt.isIdr,
                )
                val txUs = (System.nanoTime() - t0) / 1_000L
                var curMax = diagTxMaxUs.get()
                while (txUs > curMax && !diagTxMaxUs.compareAndSet(curMax, txUs)) {
                    curMax = diagTxMaxUs.get()
                }
                if (!sent) {
                    txConfigInvalidated.set(true)
                    drainPendingTxQueue()
                }
            } finally {
                if (freeTxPool.size < 10) {
                    freeTxPool.offer(pkt)
                }
            }
        }
    }

    private fun enqueueEncodedFrame(
        outBuf: ByteBuffer,
        offset: Int,
        len: Int,
        ptsUs: Long,
        captureUs: Long,
        isIdr: Boolean,
        enc: MediaCodec,
    ): Boolean {
        if (txDropUntilIdr.get()) {
            if (!isIdr) return false
            txDropUntilIdr.set(false)
        }
        var pkt = freeTxPool.poll()
        if (pkt == null || pkt.buf.capacity() < len) {
            pkt = TxPacket(ByteBuffer.allocateDirect(maxOf(len, 131_072)))
        }
        val prevPos = outBuf.position()
        val prevLimit = outBuf.limit()
        outBuf.position(offset)
        outBuf.limit(offset + len)
        pkt.buf.clear()
        pkt.buf.put(outBuf)
        pkt.buf.flip()
        outBuf.limit(prevLimit)
        outBuf.position(prevPos)

        pkt.len = len
        pkt.ptsUs = ptsUs
        pkt.captureUs = captureUs
        pkt.isIdr = isIdr

        if (!pendingTxQueue.offer(pkt)) {
            diagTxDrops.incrementAndGet()
            if (isIdr) {
                drainPendingTxQueue()
                if (!pendingTxQueue.offer(pkt)) {
                    if (freeTxPool.size < 10) freeTxPool.offer(pkt)
                    return false
                }
                return true
            }
            if (freeTxPool.size < 10) freeTxPool.offer(pkt)
            txDropUntilIdr.set(true)
            try {
                enc.setParameters(Bundle().apply {
                    putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                })
            } catch (_: Throwable) {}
            return false
        }
        val qSize = pendingTxQueue.size
        var curQ = diagTxQMax.get()
        while (qSize > curQ && !diagTxQMax.compareAndSet(curQ, qSize)) {
            curQ = diagTxQMax.get()
        }
        return true
    }

    private fun recreateVideoPipeline(ew: Int, eh: Int, dpi: Int) {
        if (!running.get()) return
        val shouldSpawn = synchronized(reconfLock) {
            if (!running.get()) return
            pendingResize = Triple(ew, eh, dpi)
            pendingReconf = true
            reconfiguring.compareAndSet(false, true)
        }
        if (!shouldSpawn) return
        val t = Thread({
            var failed = false
            try {
                while (running.get()) {
                    val target = synchronized(reconfLock) {
                        val req = pendingResize
                        val hasPending = pendingReconf
                        pendingResize = null
                        pendingReconf = false
                        if (!hasPending || req == null) {
                            reconfiguring.set(false)
                            return@Thread
                        }
                        req
                    }
                    teardownVideoPipeline()
                    if (!running.get()) break
                    startVideoPipeline(target.first, target.second, target.third)
                }
            } catch (t: Throwable) {
                if (running.get()) {
                    failed = true
                    GubCamLogger.e("ScreenProjectionStreamer", "Failed to recreate video pipeline", t)
                }
            } finally {
                synchronized(reconfLock) {
                    pendingReconf = false
                    reconfiguring.set(false)
                }
                if (failed && running.get()) {
                    stop()
                    if (stoppedCallbackFired.compareAndSet(false, true)) {
                        displayHandler.post(onStopped)
                    }
                }
            }
        }, "gubcam-mp-reconf")
        reconfThread = t
        t.start()
    }

    private fun drainVideoLoop(holder: ActiveCodec, ew: Int, eh: Int) {
        val enc = holder.codec
        val info = MediaCodec.BufferInfo()
        val startNs = if (streamStartNs > 0L) streamStartNs else System.nanoTime()
        var csdSentGen = -1L
        var lastCsd: ByteArray? = null
        var formatChangedSeen = false
        var videoPtsOffsetUs: Long? = null
        var diagWinStartNs = System.nanoTime()
        var diagFrames = 0
        var lastPtsUs = -1L
        var lastWallNs = -1L
        var ptsMinUs = Long.MAX_VALUE
        var ptsMaxUs = 0L
        var wallMaxUs = 0L
        var loopError: Throwable? = null

        try {
            while (running.get() && activeCodec === holder) {
                if (txConfigInvalidated.getAndSet(false)) {
                    csdSentGen = -1L
                }
                val connected = NativeBridge.isConnected()
                val gen = if (connected) NativeBridge.sessionGeneration() else -1L
                if (connected && gen != csdSentGen) {
                    drainPendingTxQueue()
                    txDropUntilIdr.set(false)
                    val csd = lastCsd ?: if (formatChangedSeen) safeExtractCsd(enc) else ByteArray(0)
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
                } else if (!connected && csdSentGen != -1L) {
                    csdSentGen = -1L
                    drainPendingTxQueue()
                }
                if (connected && NativeBridge.takeKeyframeRequest()) {
                    try {
                        enc.setParameters(Bundle().apply {
                            putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
                        })
                    } catch (_: Throwable) {}
                }
                val idx = enc.dequeueOutputBuffer(info, 5_000)
                when {
                    idx == MediaCodec.INFO_TRY_AGAIN_LATER -> continue
                    idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                        formatChangedSeen = true
                        val csd = safeExtractCsd(enc)
                        if (csd.isNotEmpty()) {
                            lastCsd = csd
                            drainPendingTxQueue()
                            txDropUntilIdr.set(false)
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
                                    drainPendingTxQueue()
                                    txDropUntilIdr.set(false)
                                    if (connected && NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                                        csdSentGen = gen
                                    }
                                } else {
                                    if (connected && csdSentGen != gen) {
                                        val csd = lastCsd ?: if (formatChangedSeen) safeExtractCsd(enc) else ByteArray(0)
                                        if (csd.isNotEmpty()) {
                                            lastCsd = csd
                                            drainPendingTxQueue()
                                            txDropUntilIdr.set(false)
                                            if (NativeBridge.sendVideoConfigWithCodec(ew, eh, fps * 100, 0, activeHevc, csd)) {
                                                csdSentGen = gen
                                            }
                                        }
                                    }
                                    if (connected && csdSentGen == gen) {
                                        val isIdr = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                                        val nowNs = System.nanoTime()
                                        val captureUs = (nowNs - startNs) / 1000L
                                        val offset = videoPtsOffsetUs
                                            ?: (info.presentationTimeUs - captureUs).also { videoPtsOffsetUs = it }
                                        val normPtsUs = (info.presentationTimeUs - offset).coerceAtLeast(0L)
                                        if (lastPtsUs >= 0L && normPtsUs > lastPtsUs) {
                                            val dPts = normPtsUs - lastPtsUs
                                            if (dPts < ptsMinUs) ptsMinUs = dPts
                                            if (dPts > ptsMaxUs) ptsMaxUs = dPts
                                        }
                                        if (lastWallNs >= 0L) {
                                            val dWall = (nowNs - lastWallNs) / 1_000L
                                            if (dWall > wallMaxUs) wallMaxUs = dWall
                                        }
                                        lastPtsUs = normPtsUs
                                        lastWallNs = nowNs
                                        lastFrameSentMs = System.currentTimeMillis()
                                        if (enqueueEncodedFrame(
                                                outBuf = outBuf,
                                                offset = info.offset,
                                                len = info.size,
                                                ptsUs = normPtsUs,
                                                captureUs = captureUs,
                                                isIdr = isIdr,
                                                enc = enc,
                                            )
                                        ) {
                                            consecutiveVideoErrors.set(0)
                                            diagFrames++
                                        }
                                        if (nowNs - diagWinStartNs >= 2_000_000_000L) {
                                            val sec = (nowNs - diagWinStartNs) / 1_000_000_000.0
                                            val pMin = if (ptsMinUs == Long.MAX_VALUE) 0.0 else ptsMinUs / 1000.0
                                            val txMaxMs = diagTxMaxUs.getAndSet(0L) / 1000.0
                                            val txQMax = diagTxQMax.getAndSet(0)
                                            val txDrops = diagTxDrops.getAndSet(0)
                                            if (txDrops > 0) {
                                                GubCamLogger.w(
                                                    "ScreenCadence",
                                                    String.format(
                                                        java.util.Locale.US,
                                                        "fps=%.1f pts=%.1f..%.1fms wallMax=%.1fms txMax=%.1fms qMax=%d drops=%d",
                                                        diagFrames / sec,
                                                        pMin,
                                                        ptsMaxUs / 1000.0,
                                                        wallMaxUs / 1000.0,
                                                        txMaxMs,
                                                        txQMax,
                                                        txDrops,
                                                    ),
                                                )
                                            }
                                            diagWinStartNs = nowNs
                                            diagFrames = 0
                                            ptsMinUs = Long.MAX_VALUE
                                            ptsMaxUs = 0L
                                            wallMaxUs = 0L
                                        }
                                    }
                                }
                            }
                        } finally {
                            try { enc.releaseOutputBuffer(idx, false) } catch (_: Throwable) {}
                        }
                    }
                }
            }
        } catch (t: Throwable) {
            if (running.get() && activeCodec === holder) {
                loopError = t
                GubCamLogger.w("ScreenProjectionStreamer", "Video loop failed", t)
            }
        } finally {
            holder.drainExited.set(true)
            if (holder.releaseDeferred.get()) {
                holder.releaseOnce()
            }
            if (loopError != null && running.get() && activeCodec === holder) {
                if (consecutiveVideoErrors.incrementAndGet() <= 2 && curWidth > 0 && curHeight > 0) {
                    recreateVideoPipeline(curWidth, curHeight, curDpi)
                } else {
                    displayHandler.post {
                        stop()
                        if (stoppedCallbackFired.compareAndSet(false, true)) {
                            onStopped()
                        }
                    }
                }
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
            var rec: AudioRecord? = null
            try {
                val created = AudioRecord.Builder()
                    .setAudioFormat(fmt)
                    .setBufferSizeInBytes(maxOf(minBuf, frameBytes * 8))
                    .setAudioPlaybackCaptureConfig(captureCfg)
                    .build()
                rec = created
                if (created.state != AudioRecord.STATE_INITIALIZED) {
                    GubCamLogger.w("ScreenProjectionStreamer", "AudioPlaybackCapture AudioRecord failed to initialize (state=${created.state})")
                    return
                }
                if (!running.get()) return
                audioRecord = created
                created.startRecording()
                GubCamLogger.i("ScreenProjectionStreamer", "AudioPlaybackCapture started (48 kHz mono PCM)")

                val frameBuf = ByteBuffer.allocateDirect(frameBytes)
                val scratchBuf = ByteBuffer.allocateDirect(frameBytes)
                var filled = 0
                val startNs = if (streamStartNs > 0L) streamStartNs else System.nanoTime()
                var configuredGen = -1L
                while (running.get()) {
                    val need = frameBytes - filled
                    scratchBuf.clear()
                    scratchBuf.limit(need)
                    val read = created.read(scratchBuf, need)
                    if (read > 0) {
                        scratchBuf.position(0)
                        scratchBuf.limit(read)
                        frameBuf.position(filled)
                        frameBuf.put(scratchBuf)
                        filled += read
                        if (filled < frameBytes) continue
                        filled = 0

                        val connected = NativeBridge.isConnected()
                        val gen = if (connected) NativeBridge.sessionGeneration() else -1L
                        if (connected && gen != configuredGen) {
                            // Use Opus 96 kbps over Wi-Fi (8x lower packet overhead than raw PCM 768 kbps)
                            // with seamless fallback to PCM if Opus init ever fails.
                            val ok = NativeBridge.sendAudioConfig(true, 1, frameSamples, 96_000) ||
                                NativeBridge.sendAudioConfig(false, 1, frameSamples, 0)
                            if (ok) {
                                configuredGen = gen
                            }
                        }
                        if (connected && gen == configuredGen) {
                            val ptsUs = (System.nanoTime() - startNs) / 1000L
                            val ok = NativeBridge.sendSystemAudioPcmDirect(frameBuf, 0, frameBytes, ptsUs)
                            if (!ok) {
                                configuredGen = -1L
                            }
                        }
                    } else if (read < 0) {
                        GubCamLogger.w("ScreenProjectionStreamer", "AudioPlaybackCapture read error: $read")
                        break
                    }
                }
            } finally {
                try { rec?.stop() } catch (_: Throwable) {}
                try { rec?.release() } catch (_: Throwable) {}
                if (audioRecord === rec) {
                    audioRecord = null
                }
            }
        } catch (t: Throwable) {
            if (running.get()) {
                GubCamLogger.w("ScreenProjectionStreamer", "Playback audio loop failed", t)
            }
        }
    }

    private fun safeExtractCsd(enc: MediaCodec): ByteArray {
        return try {
            extractCsd(enc.outputFormat)
        } catch (_: Throwable) {
            ByteArray(0)
        }
    }

    private fun hasAnnexBStartCode(data: ByteArray): Boolean {
        return (data.size >= 4 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 0.toByte() && data[3] == 1.toByte()) ||
            (data.size >= 3 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte())
    }

    private fun extractCsd(fmt: MediaFormat): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val startCode4 = byteArrayOf(0, 0, 0, 1)
        for (key in listOf("csd-0", "csd-1")) {
            val buf = try { fmt.getByteBuffer(key) } catch (_: Throwable) { null } ?: continue
            val n = buf.remaining()
            if (n <= 0) continue
            val bytes = ByteArray(n)
            buf.duplicate().get(bytes, 0, n)
            if (!hasAnnexBStartCode(bytes)) {
                out.write(startCode4)
            }
            out.write(bytes)
        }
        return out.toByteArray()
    }

    fun stop() {
        if (!running.getAndSet(false)) return
        displayHandler.removeCallbacksAndMessages(null)
        if (screenReceiverRegistered) {
            try { context.unregisterReceiver(screenWakeReceiver) } catch (_: Throwable) {}
            screenReceiverRegistered = false
        }
        try { displayManager?.unregisterDisplayListener(displayListener) } catch (_: Throwable) {}
        displayManager = null
        try { projection.unregisterCallback(projectionCallback) } catch (_: Throwable) {}

        // Nudge active codec so any in-progress reconf/video thread unblocks quickly before join.
        val preCodec = codec
        try { preCodec?.signalEndOfInputStream() } catch (_: Throwable) {}
        try { preCodec?.stop() } catch (_: Throwable) {}

        val rt = reconfThread
        reconfThread = null
        if (rt != null && rt !== Thread.currentThread()) {
            try { rt.join(1500) } catch (_: Throwable) {}
        }

        // Now tear down whatever final video pipeline exists (including one just created by reconfThread).
        teardownVideoPipeline()
        val vd = synchronized(pipelineLock) {
            val ref = virtualDisplay
            virtualDisplay = null
            ref
        }
        try { vd?.release() } catch (_: Throwable) {}

        val recRef = audioRecord
        val at = audioThread
        audioThread = null
        try { recRef?.stop() } catch (_: Throwable) {}
        if (at != null && at !== Thread.currentThread()) {
            try { at.join(1500) } catch (_: Throwable) {}
        }
        if (at == null || !at.isAlive) {
            try { recRef?.release() } catch (_: Throwable) {}
            audioRecord = null
        }
        try { projection.stop() } catch (_: Throwable) {}
    }
}
