package com.gubcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Rect
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.MeteringRectangle
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import android.util.Range
import android.view.Surface
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.roundToInt

data class StreamStats(
    val connected: Boolean = false,
    val width: Int = 1280,
    val height: Int = 720,
    val targetFps: Int = 30,
    val measuredFps: Float = 0f,
    val bitrateKbps: Int = 0,
    val framesSent: Long = 0L,
    val rotationDeg: Int = 90,
)

/**
 * Resilient Camera2 -> dual-Surface (live TextureView preview + hardware MediaCodec H.264/HEVC)
 * streamer with automatic reconnect recovery, live reconfiguration, lens switching, and zero-copy JNI TX.
 */
class CameraVideoStreamer(
    private val context: Context,
    @Volatile var width: Int = 1280,
    @Volatile var height: Int = 720,
    @Volatile var fps: Int = 30,
    @Volatile var bitrateBps: Int = 0, // 0 = Auto bitrate based on resolution & FPS
    @Volatile var useHevc: Boolean = false,
    initialCameraId: String? = null,
    private val onStats: (StreamStats) -> Unit,
    private val onError: (String) -> Unit,
    private val onRecovered: (() -> Unit)? = null,
    private val onStateChanged: ((cameraId: String, w: Int, h: Int, fps: Int, hevc: Boolean, bitrateKbps: Int, rotDeg: Int, mirrorX: Boolean, mirrorY: Boolean, zoom: Float, torch: Boolean, sensorRotDeg: Int, isFront: Boolean, privacyShield: Boolean) -> Unit)? = null,
) {
    private val running = AtomicBoolean(false)
    private val encodingActive = AtomicBoolean(false)
    private val pausedForQr = AtomicBoolean(false)
    private val cameraOpenGen = AtomicInteger(0)
    private var cameraOpening: Boolean = false

    private var cameraThread: HandlerThread? = null
    private var cameraHandler: Handler? = null
    private var drainThread: Thread? = null

    private var cameraManager: CameraManager? = null
    private val lensMap = LinkedHashMap<String, String>()
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    private var currentRequestBuilder: CaptureRequest.Builder? = null
    private var activeCharacteristics: CameraCharacteristics? = null
    @Volatile
    var activeCameraId: String? = initialCameraId
        private set
    private var activeFpsRange: Range<Int>? = null
    private var mediaCodec: MediaCodec? = null
    private var encoderSurface: Surface? = null
    @Volatile
    private var previewSurface: Surface? = null

    @Volatile
    var sensorRotDeg: Int = 90
        private set
    @Volatile
    var isFrontCamera: Boolean = false
        private set

    fun effectiveSensorRotDeg(): Int = sensorRotDeg
    @Volatile
    var privacyShield: Boolean = false
        private set
    @Volatile
    var requestedBitrateKbps: Int = bitrateBps / 1000
        private set
    @Volatile
    var userRotDeg: Int = 0
        private set
    @Volatile
    var mirrorX: Boolean = false
        private set
    @Volatile
    var mirrorY: Boolean = false
        private set

    @Volatile
    private var cachedCsd: ByteArray? = null

    @Volatile
    var currentZoomRatio: Float = 1.0f
        private set
    @Volatile
    var currentTorchEnabled: Boolean = false
        private set

    private var fallbackDirectBuf: ByteBuffer? = null
    private var retryAttempts = 0

    @SuppressLint("MissingPermission")
    fun start(enableEncoding: Boolean = true) {
        if (!running.compareAndSet(false, true)) {
            if (enableEncoding && !encodingActive.get()) {
                startEncodingInternal()
            }
            return
        }
        pausedForQr.set(false)
        retryAttempts = 0

        try {
            val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
            cameraManager = manager
            enumerateCameras(manager)
            val parsed = parseCameraIdAndZoom(activeCameraId)
            val chosenId = if (parsed != null && isValidCameraId(manager, parsed.first)) {
                activeCameraId!!
            } else {
                lensMap["back"]
                    ?: manager.cameraIdList.firstOrNull()
                    ?: throw IllegalStateException("No camera available on device")
            }
            activeCameraId = chosenId
            parsed?.second?.let { currentZoomRatio = it }

            val thread = HandlerThread("gubcam-camera").also { it.start() }
            cameraThread = thread
            cameraHandler = Handler(thread.looper)

            if (enableEncoding) {
                cameraHandler?.post {
                    if (running.get()) {
                        startEncodingInternal(openCameraIfClosed = true)
                    }
                }
            } else {
                cameraHandler?.post {
                    if (running.get() && !pausedForQr.get()) {
                        openCameraById(manager, chosenId)
                    }
                }
            }
        } catch (t: Throwable) {
            GubCamLogger.e(TAG, "Failed to start CameraVideoStreamer", t)
            onError(GubCamLogger.formatThrowable(t))
            stop()
        }
    }

    fun startEncoding() {
        if (!running.get()) {
            start(enableEncoding = true)
            return
        }
        if (encodingActive.get()) return
        cameraHandler?.post {
            startEncodingInternal()
        }
    }

    fun stopEncodingOnly() {
        if (!encodingActive.compareAndSet(true, false)) return
        cameraHandler?.post {
            closeSessionOnly()
            releaseCodecOnly()
            val dev = cameraDevice
            val pv = previewSurface
            if (dev != null && pv != null && pv.isValid && running.get() && !pausedForQr.get()) {
                startCaptureSession(dev, cameraOpenGen.get())
            }
        }
    }

    fun setPreviewSurface(surface: Surface?) {
        val valid = surface?.takeIf { it.isValid }
        if (previewSurface === valid) return
        previewSurface = valid
        if (!running.get() || pausedForQr.get()) return
        cameraHandler?.post {
            val dev = cameraDevice ?: run {
                val mgr = cameraManager
                val id = activeCameraId
                if (mgr != null && id != null && valid != null && !cameraOpening) {
                    openCameraById(mgr, id)
                }
                return@post
            }
            if (valid != null || encoderSurface != null) {
                startCaptureSession(dev, cameraOpenGen.get())
            }
        }
    }

    fun pauseForQr() {
        if (!running.get()) return
        pausedForQr.set(true)
        cameraHandler?.post {
            closeCameraOnly()
        }
    }

    fun resumeAfterQr() {
        if (!running.get()) return
        if (!pausedForQr.compareAndSet(true, false)) return
        cameraHandler?.post {
            val mgr = cameraManager ?: return@post
            val id = activeCameraId ?: lensMap["back"] ?: return@post
            openCameraById(mgr, id)
        }
    }

    fun ensureAlive() {
        if (!running.get() || pausedForQr.get()) return
        cameraHandler?.post {
            if (!running.get() || pausedForQr.get()) return@post
            retryAttempts = 0
            val dev = cameraDevice
            if (dev != null) {
                if (captureSession == null && (previewSurface != null || encoderSurface != null)) {
                    startCaptureSession(dev, cameraOpenGen.get())
                }
            } else if (!cameraOpening) {
                val mgr = cameraManager ?: return@post
                val id = activeCameraId ?: lensMap["back"] ?: return@post
                openCameraById(mgr, id)
            }
            if (!encodingActive.get()) {
                startEncodingInternal(openCameraIfClosed = false)
            }
        }
    }

    private fun startEncodingInternal(openCameraIfClosed: Boolean = true) {
        if (encodingActive.get()) return
        try {
            val effectiveBps = if (requestedBitrateKbps <= 0) {
                computeAutoBitrateBps(width, height, fps)
            } else {
                bitrateBps.coerceAtLeast(500_000)
            }
            val started = createAndStartVideoEncoder(width, height, fps, effectiveBps, useHevc)
            mediaCodec = started.codec
            encoderSurface = started.surface
            useHevc = started.isHevc
            width = started.width
            height = started.height
            encodingActive.set(true)

            drainThread = Thread({ drainEncoderLoop(started.codec) }, "gubcam-encoder-tx").apply {
                start()
            }

            val mgr = cameraManager ?: return
            val id = activeCameraId ?: lensMap["back"] ?: return
            val dev = cameraDevice
            if (dev != null) {
                startCaptureSession(dev, cameraOpenGen.get())
            } else if (openCameraIfClosed && !cameraOpening && !pausedForQr.get()) {
                openCameraById(mgr, id)
            }
            emitStateSync()
        } catch (t: Throwable) {
            GubCamLogger.e(TAG, "Failed to start encoder", t)
            onError("Failed to start video encoder: ${GubCamLogger.formatThrowable(t)}")
        }
    }

    fun reconfigureFormat(
        newWidth: Int,
        newHeight: Int,
        newFps: Int,
        newBitrateKbps: Int,
        newUseHevc: Boolean,
    ) {
        val targetW = newWidth.coerceIn(320, 3840)
        val targetH = newHeight.coerceIn(240, 2160)
        val targetFps = newFps.coerceIn(15, 120)
        val targetReqKbps = if (newBitrateKbps <= 0) 0 else newBitrateKbps.coerceIn(500, 30_000)
        val targetBps = if (targetReqKbps == 0) {
            computeAutoBitrateBps(targetW, targetH, targetFps)
        } else {
            targetReqKbps * 1000
        }
        val effectiveHevc = newUseHevc
        if (targetW == width && targetH == height && targetFps == fps &&
            targetReqKbps == requestedBitrateKbps && effectiveHevc == useHevc
        ) {
            return
        }
        width = targetW
        height = targetH
        fps = targetFps
        requestedBitrateKbps = targetReqKbps
        bitrateBps = targetBps
        useHevc = effectiveHevc
        cachedCsd = null

        if (!running.get()) {
            emitStateSync()
            return
        }
        cameraHandler?.post {
            // Always recompute AE target FPS range before re-opening the capture session.
            activeFpsRange = activeCharacteristics?.let { selectFpsRange(it, targetFps) }
            val wasEnc = encodingActive.getAndSet(false)
            closeSessionOnly()
            releaseCodecOnly()
            if (wasEnc) {
                startEncodingInternal()
            } else {
                val dev = cameraDevice
                if (dev != null && !pausedForQr.get()) {
                    startCaptureSession(dev, cameraOpenGen.get())
                }
                emitStateSync()
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun openCameraById(manager: CameraManager, cameraId: String) {
        if (!running.get() || pausedForQr.get()) return
        if (cameraDevice != null) {
            closeCameraOnly()
            val targetGen = cameraOpenGen.get()
            cameraHandler?.postDelayed({
                if (running.get() && !pausedForQr.get() && cameraOpenGen.get() == targetGen && cameraDevice == null && !cameraOpening) {
                    openCameraById(manager, cameraId)
                }
            }, 100L)
            return
        }
        val gen = cameraOpenGen.incrementAndGet()
        try {
            val (realId, zoomOverride) = parseCameraIdAndZoom(cameraId) ?: (cameraId to null)
            val chars = manager.getCameraCharacteristics(realId)
            activeCameraId = cameraId
            activeCharacteristics = chars
            sensorRotDeg = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
            isFrontCamera = chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
            activeFpsRange = selectFpsRange(chars, fps)
            if (zoomOverride != null) {
                currentZoomRatio = zoomOverride
            }

            cameraOpening = true
            GubCamLogger.i(TAG, "Opening camera id=$realId (sensorRot=$sensorRotDeg, front=$isFrontCamera)")
            manager.openCamera(
                realId,
                object : CameraDevice.StateCallback() {
                    override fun onOpened(device: CameraDevice) {
                        cameraOpening = false
                        if (!running.get() || pausedForQr.get() || cameraOpenGen.get() != gen) {
                            device.close()
                            return
                        }
                        retryAttempts = 0
                        cameraDevice = device
                        GubCamLogger.i(TAG, "Camera opened id=$realId")
                        startCaptureSession(device, gen)
                        emitStateSync()
                    }

                    override fun onClosed(device: CameraDevice) {
                        GubCamLogger.i(TAG, "Camera closed id=$realId")
                    }

                    override fun onDisconnected(device: CameraDevice) {
                        cameraOpening = false
                        GubCamLogger.w(TAG, "Camera disconnected id=$realId — scheduling recovery")
                        device.close()
                        if (cameraDevice === device) {
                            cameraDevice = null
                            captureSession = null
                        }
                        if (running.get() && !pausedForQr.get() && cameraOpenGen.get() == gen) {
                            scheduleReopen(delayMs = 500L)
                        }
                    }

                    override fun onError(device: CameraDevice, error: Int) {
                        cameraOpening = false
                        GubCamLogger.e(TAG, "CameraDevice onError(id=$realId, error=$error, retry=$retryAttempts)")
                        device.close()
                        if (cameraDevice === device) {
                            cameraDevice = null
                            captureSession = null
                        }
                        if (running.get() && !pausedForQr.get() && cameraOpenGen.get() == gen) {
                            val isBusyError = error == CameraDevice.StateCallback.ERROR_CAMERA_IN_USE ||
                                error == CameraDevice.StateCallback.ERROR_MAX_CAMERAS_IN_USE
                            val maxRetries = if (isBusyError) 5 else 3
                            if (retryAttempts < maxRetries) {
                                val delayMs = if (isBusyError) {
                                    BUSY_RETRY_DELAYS_MS.getOrElse(retryAttempts) { BUSY_RETRY_DELAYS_MS.last() }
                                } else {
                                    500L
                                }
                                scheduleReopen(delayMs = delayMs)
                            } else {
                                onError("Camera error code $error")
                            }
                        }
                    }
                },
                cameraHandler,
            )
        } catch (t: Throwable) {
            cameraOpening = false
            GubCamLogger.e(TAG, "openCameraById($cameraId) failed", t)
            if (retryAttempts < 3 && running.get() && !pausedForQr.get()) {
                scheduleReopen(delayMs = 500L)
            } else {
                onError("Failed to open camera: ${t.message}")
            }
        }
    }

    private fun scheduleReopen(delayMs: Long = 450L) {
        retryAttempts += 1
        cameraHandler?.postDelayed({
            if (running.get() && !pausedForQr.get() && cameraDevice == null && !cameraOpening) {
                val mgr = cameraManager ?: return@postDelayed
                val id = activeCameraId ?: lensMap["back"] ?: return@postDelayed
                openCameraById(mgr, id)
            }
        }, delayMs)
    }

    fun setZoom(ratio: Float) {
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            val prev = currentZoomRatio
            applyZoom(builder, chars, ratio)
            if (kotlin.math.abs(currentZoomRatio - prev) > 0.005f) {
                updateRepeatingRequest(builder)
            }
        }
    }

    fun setTorch(enabled: Boolean, @Suppress("UNUSED_PARAMETER") strength: Int?) {
        currentTorchEnabled = enabled
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            val hasFlash = chars.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
            if (!hasFlash) return@post
            try {
                builder.set(
                    CaptureRequest.FLASH_MODE,
                    if (enabled) CaptureRequest.FLASH_MODE_TORCH else CaptureRequest.FLASH_MODE_OFF,
                )
                updateRepeatingRequest(builder)
                emitStateSync()
            } catch (t: Throwable) {
                Log.w(TAG, "Failed to update torch state", t)
            }
        }
    }

    fun setOrientationAndMirror(rotDeg: Int, mirX: Boolean, mirY: Boolean, emitSync: Boolean = true) {
        userRotDeg = ((rotDeg % 360) + 360) % 360
        mirrorX = mirX
        mirrorY = mirY
        if (emitSync) emitStateSync()
    }

    fun setPrivacyShield(enabled: Boolean, emitSync: Boolean = true) {
        privacyShield = enabled
        if (emitSync) emitStateSync()
    }

    fun setTapToFocus(normX: Float, normY: Float, lockAeAf: Boolean) {
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            val session = captureSession ?: return@post
            try {
                val nx = normX.coerceIn(0f, 1f)
                val ny = normY.coerceIn(0f, 1f)
                val region = builder.get(CaptureRequest.SCALER_CROP_REGION)
                    ?: chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE)
                    ?: return@post

                val cx = region.left + (nx * region.width()).roundToInt()
                val cy = region.top + (ny * region.height()).roundToInt()
                val halfW = (region.width() / 12).coerceAtLeast(16)
                val halfH = (region.height() / 12).coerceAtLeast(16)
                val rect = Rect(
                    (cx - halfW).coerceIn(region.left, region.right - 1),
                    (cy - halfH).coerceIn(region.top, region.bottom - 1),
                    (cx + halfW).coerceIn(region.left + 1, region.right),
                    (cy + halfH).coerceIn(region.top + 1, region.bottom),
                )
                val meteringRect = arrayOf(MeteringRectangle(rect, MeteringRectangle.METERING_WEIGHT_MAX - 1))

                if ((chars.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF) ?: 0) > 0) {
                    builder.set(CaptureRequest.CONTROL_AF_REGIONS, meteringRect)
                }
                if ((chars.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AE) ?: 0) > 0) {
                    builder.set(CaptureRequest.CONTROL_AE_REGIONS, meteringRect)
                }
                builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_AUTO)
                builder.set(CaptureRequest.CONTROL_AE_LOCK, lockAeAf)
                builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_IDLE)
                updateRepeatingRequest(builder)

                builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_START)
                session.capture(builder.build(), null, cameraHandler)
                builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_IDLE)
            } catch (t: Throwable) {
                Log.w(TAG, "setTapToFocus failed", t)
            }
        }
    }

    fun setFocusMode(auto: Boolean, diopters: Float) {
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            try {
                if (auto) {
                    builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
                    builder.set(CaptureRequest.CONTROL_AF_TRIGGER, CaptureRequest.CONTROL_AF_TRIGGER_IDLE)
                    builder.set(CaptureRequest.CONTROL_AE_LOCK, false)
                    if ((chars.get(CameraCharacteristics.CONTROL_MAX_REGIONS_AF) ?: 0) > 0) {
                        builder.set(CaptureRequest.CONTROL_AF_REGIONS, null)
                    }
                } else {
                    val minFocus = chars.get(CameraCharacteristics.LENS_INFO_MINIMUM_FOCUS_DISTANCE) ?: 0f
                    if (minFocus > 0f) {
                        builder.set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_OFF)
                        builder.set(CaptureRequest.LENS_FOCUS_DISTANCE, diopters.coerceIn(0f, minFocus))
                    }
                }
                updateRepeatingRequest(builder)
            } catch (t: Throwable) {
                Log.w(TAG, "setFocusMode failed", t)
            }
        }
    }

    fun setExposure(evComp: Float) {
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            try {
                val range = chars.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_RANGE) ?: return@post
                val step = chars.get(CameraCharacteristics.CONTROL_AE_COMPENSATION_STEP) ?: return@post
                val stepFloat = step.toFloat()
                if (stepFloat <= 0f) return@post
                val index = (evComp / stepFloat).roundToInt().coerceIn(range.lower, range.upper)
                builder.set(CaptureRequest.CONTROL_AE_EXPOSURE_COMPENSATION, index)
                updateRepeatingRequest(builder)
            } catch (t: Throwable) {
                Log.w(TAG, "setExposure failed", t)
            }
        }
    }

    fun setWhiteBalance(mode: String) {
        if (!running.get()) return
        cameraHandler?.post {
            val chars = activeCharacteristics ?: return@post
            val builder = currentRequestBuilder ?: return@post
            try {
                val lower = mode.lowercase()
                val desired = when {
                    lower == "daylight" -> CaptureRequest.CONTROL_AWB_MODE_DAYLIGHT
                    lower == "cloudy" -> CaptureRequest.CONTROL_AWB_MODE_CLOUDY_DAYLIGHT
                    lower == "incandescent" -> CaptureRequest.CONTROL_AWB_MODE_INCANDESCENT
                    lower == "fluorescent" -> CaptureRequest.CONTROL_AWB_MODE_FLUORESCENT
                    lower == "shade" -> CaptureRequest.CONTROL_AWB_MODE_SHADE
                    lower.startsWith("kelvin:") -> {
                        val k = lower.removePrefix("kelvin:").toIntOrNull() ?: 5500
                        when {
                            k < 3400 -> CaptureRequest.CONTROL_AWB_MODE_INCANDESCENT
                            k < 4600 -> CaptureRequest.CONTROL_AWB_MODE_FLUORESCENT
                            k < 5800 -> CaptureRequest.CONTROL_AWB_MODE_DAYLIGHT
                            k < 7000 -> CaptureRequest.CONTROL_AWB_MODE_CLOUDY_DAYLIGHT
                            else -> CaptureRequest.CONTROL_AWB_MODE_SHADE
                        }
                    }
                    else -> CaptureRequest.CONTROL_AWB_MODE_AUTO
                }
                val supported = chars.get(CameraCharacteristics.CONTROL_AWB_AVAILABLE_MODES)
                val finalMode = if (supported == null || supported.contains(desired)) desired else CaptureRequest.CONTROL_AWB_MODE_AUTO
                builder.set(CaptureRequest.CONTROL_AWB_MODE, finalMode)
                updateRepeatingRequest(builder)
            } catch (t: Throwable) {
                Log.w(TAG, "setWhiteBalance failed", t)
            }
        }
    }

    fun switchLens(lensKeyOrId: String) {
        switchLensWithFormat(lensKeyOrId, width, height, fps)
    }

    fun switchLensWithFormat(lensKeyOrId: String, newWidth: Int, newHeight: Int, newFps: Int) {
        val targetW = newWidth.coerceIn(320, 3840)
        val targetH = newHeight.coerceIn(240, 2160)
        val targetFps = newFps.coerceIn(15, 120)
        val formatChanged = targetW != width || targetH != height || targetFps != fps
        if (formatChanged) {
            width = targetW
            height = targetH
            fps = targetFps
            if (requestedBitrateKbps == 0) {
                bitrateBps = computeAutoBitrateBps(targetW, targetH, targetFps)
            }
        }
        if (!running.get()) {
            activeCameraId = lensKeyOrId
            return
        }
        cameraHandler?.post {
            if (!running.get()) return@post
            val manager = cameraManager ?: return@post
            val parsed = parseCameraIdAndZoom(lensKeyOrId)
            val targetId = when {
                parsed != null && isValidCameraId(manager, parsed.first) -> lensKeyOrId
                else -> lensMap[lensKeyOrId.lowercase()] ?: lensMap["back"] ?: return@post
            }
            if (targetId == activeCameraId && !formatChanged) return@post

            closeCameraOnly()
            currentZoomRatio = parsed?.second ?: 1.0f
            activeCameraId = targetId
            if (formatChanged) {
                val wasEnc = encodingActive.getAndSet(false)
                closeSessionOnly()
                releaseCodecOnly()
                cachedCsd = null
                if (wasEnc) {
                    startEncodingInternal(openCameraIfClosed = false)
                }
            }
            val targetGen = cameraOpenGen.get()
            cameraHandler?.postDelayed({
                if (cameraOpenGen.get() == targetGen && running.get() && !pausedForQr.get() && cameraDevice == null && !cameraOpening) {
                    openCameraById(manager, targetId)
                }
            }, 80L)
        }
    }

    private fun emitStateSync() {
        val id = activeCameraId ?: "0"
        onStateChanged?.invoke(
            id,
            width,
            height,
            fps,
            useHevc,
            requestedBitrateKbps,
            userRotDeg,
            mirrorX,
            mirrorY,
            currentZoomRatio,
            currentTorchEnabled,
            effectiveSensorRotDeg(),
            isFrontCamera,
            privacyShield,
        )
    }

    private fun closeSessionOnly() {
        try {
            captureSession?.stopRepeating()
        } catch (_: Throwable) {}
        try {
            captureSession?.close()
        } catch (_: Throwable) {}
        captureSession = null
        currentRequestBuilder = null
    }

    private fun closeCameraOnly() {
        cameraOpening = false
        cameraOpenGen.incrementAndGet()
        closeSessionOnly()
        try {
            cameraDevice?.close()
        } catch (_: Throwable) {}
        cameraDevice = null
    }

    private fun releaseCodecOnly() {
        try {
            drainThread?.join(800L)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        drainThread = null
        try {
            mediaCodec?.stop()
        } catch (_: Throwable) {}
        try {
            mediaCodec?.release()
        } catch (_: Throwable) {}
        mediaCodec = null
        try {
            encoderSurface?.release()
        } catch (_: Throwable) {}
        encoderSurface = null
    }

    private fun applyZoom(builder: CaptureRequest.Builder, chars: CameraCharacteristics, ratio: Float) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val range = chars.get(CameraCharacteristics.CONTROL_ZOOM_RATIO_RANGE)
                val clamped = if (range != null) ratio.coerceIn(range.lower, range.upper) else ratio.coerceIn(1.0f, 10.0f)
                builder.set(CaptureRequest.CONTROL_ZOOM_RATIO, clamped)
                currentZoomRatio = clamped
            } else {
                val activeArray = chars.get(CameraCharacteristics.SENSOR_INFO_ACTIVE_ARRAY_SIZE) ?: return
                val maxZoom = (chars.get(CameraCharacteristics.SCALER_AVAILABLE_MAX_DIGITAL_ZOOM) ?: 1f).coerceAtLeast(1f)
                val clamped = ratio.coerceIn(1f, maxZoom)
                val cropW = (activeArray.width() / clamped).toInt().coerceAtLeast(1)
                val cropH = (activeArray.height() / clamped).toInt().coerceAtLeast(1)
                val left = activeArray.left + (activeArray.width() - cropW) / 2
                val top = activeArray.top + (activeArray.height() - cropH) / 2
                builder.set(CaptureRequest.SCALER_CROP_REGION, Rect(left, top, left + cropW, top + cropH))
                currentZoomRatio = clamped
            }
        } catch (t: Throwable) {
            Log.w(TAG, "applyZoom failed", t)
        }
    }

    private fun updateRepeatingRequest(builder: CaptureRequest.Builder) {
        val session = captureSession ?: return
        try {
            session.setRepeatingRequest(builder.build(), null, cameraHandler)
        } catch (t: Throwable) {
            Log.w(TAG, "setRepeatingRequest failed", t)
        }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        encodingActive.set(false)
        closeCameraOnly()
        releaseCodecOnly()

        cameraThread?.quitSafely()
        cameraThread = null
        cameraHandler = null
        activeCharacteristics = null
        activeFpsRange = null
        currentRequestBuilder = null
        cameraManager = null
        lensMap.clear()
        cachedCsd = null
        fallbackDirectBuf = null
    }

    private data class StartedEncoder(
        val codec: MediaCodec,
        val surface: Surface,
        val isHevc: Boolean,
        val width: Int,
        val height: Int,
    )

    private fun isSoftwareEncoderName(name: String): Boolean {
        val lower = name.lowercase()
        return lower.startsWith("c2.android.") ||
            lower.startsWith("omx.google.") ||
            lower.contains(".sw.")
    }

    private fun listCandidateEncoders(mime: String): List<String?> {
        val out = mutableListOf<String?>()
        out.add(null) // default createEncoderByType(mime) first
        val hw = mutableListOf<String>()
        val sw = mutableListOf<String>()
        try {
            val infos = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            for (info in infos) {
                if (!info.isEncoder) continue
                if (info.supportedTypes.none { it.equals(mime, ignoreCase = true) }) continue
                if (isSoftwareEncoderName(info.name)) {
                    sw.add(info.name)
                } else {
                    hw.add(info.name)
                }
            }
        } catch (e: Throwable) {
            Log.w(TAG, "MediaCodecList enumeration failed for $mime", e)
        }
        val seen = HashSet<String>()
        for (n in hw) {
            if (seen.add(n)) out.add(n)
        }
        for (n in sw) {
            if (seen.add(n)) out.add(n)
        }
        return out
    }

    private fun createAndStartVideoEncoder(
        w: Int,
        h: Int,
        targetFps: Int,
        bps: Int,
        hevc: Boolean,
    ): StartedEncoder {
        val mimes = if (hevc) {
            listOf(MediaFormat.MIMETYPE_VIDEO_HEVC, MediaFormat.MIMETYPE_VIDEO_AVC)
        } else {
            listOf(MediaFormat.MIMETYPE_VIDEO_AVC)
        }
        var lastError: Throwable? = null

        for (mime in mimes) {
            val isHevcMime = mime == MediaFormat.MIMETYPE_VIDEO_HEVC
            for (codecName in listCandidateEncoders(mime)) {
                var codec: MediaCodec? = null
                try {
                    codec = if (codecName == null) {
                        MediaCodec.createEncoderByType(mime)
                    } else {
                        MediaCodec.createByCodecName(codecName)
                    }
                    val actualName = try {
                        codec.name
                    } catch (_: Throwable) {
                        codecName ?: mime
                    }
                    val caps = try {
                        codec.codecInfo.getCapabilitiesForType(mime)
                    } catch (_: Throwable) {
                        null
                    }
                    val supportsLowLatency = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
                        try {
                            caps?.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency) == true
                        } catch (_: Throwable) {
                            false
                        }
                    val videoCaps = caps?.videoCapabilities
                    val alignedW = if (videoCaps != null && videoCaps.widthAlignment > 1) {
                        (w - (w % videoCaps.widthAlignment)).coerceAtLeast(videoCaps.widthAlignment * 2)
                    } else {
                        w
                    }
                    val alignedH = if (videoCaps != null && videoCaps.heightAlignment > 1) {
                        (h - (h % videoCaps.heightAlignment)).coerceAtLeast(videoCaps.heightAlignment * 2)
                    } else {
                        h
                    }

                    val tiers = mutableListOf<Triple<String, Int, Int>>()
                    tiers.add(Triple("optimal-cbr", w, h))
                    tiers.add(Triple("compat-vbr", w, h))
                    tiers.add(Triple("minimal", w, h))
                    if (alignedW != w || alignedH != h) {
                        tiers.add(Triple("minimal-aligned", alignedW, alignedH))
                    }

                    for ((tierName, tw, th) in tiers) {
                        var surface: Surface? = null
                        try {
                            val fmt = MediaFormat.createVideoFormat(mime, tw, th).apply {
                                setInteger(
                                    MediaFormat.KEY_COLOR_FORMAT,
                                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface,
                                )
                                setInteger(MediaFormat.KEY_BIT_RATE, bps)
                                setInteger(MediaFormat.KEY_FRAME_RATE, targetFps)
                                setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
                                when (tierName) {
                                    "optimal-cbr" -> {
                                        setInteger(MediaFormat.KEY_PRIORITY, 0)
                                        setInteger(
                                            MediaFormat.KEY_BITRATE_MODE,
                                            MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR,
                                        )
                                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                        }
                                        if (supportsLowLatency) {
                                            setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                                        }
                                    }
                                    "compat-vbr" -> {
                                        setInteger(
                                            MediaFormat.KEY_BITRATE_MODE,
                                            MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR,
                                        )
                                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                                            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                                        }
                                    }
                                    // "minimal" & "minimal-aligned": required keys only!
                                }
                            }
                            codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                            surface = codec.createInputSurface()
                            codec.start()
                            GubCamLogger.i(
                                TAG,
                                "Started encoder $actualName ($mime, tier=$tierName, ${tw}x${th}@$targetFps, lowLatency=$supportsLowLatency)",
                            )
                            return StartedEncoder(codec, surface, isHevcMime, tw, th)
                        } catch (t: Throwable) {
                            lastError = t
                            GubCamLogger.w(TAG, "Encoder $actualName ($mime) tier=$tierName ${tw}x${th} failed", t)
                            try {
                                surface?.release()
                            } catch (_: Throwable) {
                            }
                            try {
                                codec.reset()
                            } catch (_: Throwable) {
                                break
                            }
                        }
                    }
                    try {
                        codec.release()
                    } catch (_: Throwable) {
                    }
                } catch (t: Throwable) {
                    lastError = t
                    GubCamLogger.w(TAG, "Encoder candidate ${codecName ?: mime} creation failed", t)
                    try {
                        codec?.release()
                    } catch (_: Throwable) {
                    }
                }
            }
        }
        throw lastError ?: IllegalStateException("No compatible video encoder found for ${w}x${h}")
    }

    @Suppress("DEPRECATION")
    private fun startCaptureSession(device: CameraDevice, gen: Int, forceFpsOverride: Int? = null) {
        val targets = mutableListOf<Surface>()
        encoderSurface?.takeIf { it.isValid && encodingActive.get() }?.let { targets.add(it) }
        previewSurface?.takeIf { it.isValid }?.let { targets.add(it) }
        if (targets.isEmpty()) return

        val reqFps = forceFpsOverride ?: fps
        val chars = activeCharacteristics
        val chosenFpsRange = if (forceFpsOverride != null && chars != null) {
            selectFpsRange(chars, forceFpsOverride)
        } else if (reqFps >= 50) {
            Range(reqFps, reqFps)
        } else {
            activeFpsRange
        }

        try {
            val requestBuilder = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
                for (t in targets) addTarget(t)
                set(CaptureRequest.CONTROL_MODE, CaptureRequest.CONTROL_MODE_AUTO)
                set(CaptureRequest.CONTROL_CAPTURE_INTENT, CaptureRequest.CONTROL_CAPTURE_INTENT_VIDEO_RECORD)
                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_VIDEO)
                set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                set(CaptureRequest.CONTROL_AE_ANTIBANDING_MODE, CaptureRequest.CONTROL_AE_ANTIBANDING_MODE_AUTO)
                if (reqFps >= 50) {
                    set(CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE, CaptureRequest.CONTROL_VIDEO_STABILIZATION_MODE_OFF)
                }
                chosenFpsRange?.let { set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, it) }
                if (currentTorchEnabled && chars?.get(CameraCharacteristics.FLASH_INFO_AVAILABLE) == true) {
                    set(CaptureRequest.FLASH_MODE, CaptureRequest.FLASH_MODE_TORCH)
                }
                if (chars != null && kotlin.math.abs(currentZoomRatio - 1.0f) > 0.01f) {
                    applyZoom(this, chars, currentZoomRatio)
                }
            }
            currentRequestBuilder = requestBuilder

            val callback = object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(session: CameraCaptureSession) {
                    if (!running.get() || pausedForQr.get() || cameraOpenGen.get() != gen) {
                        session.close()
                        return
                    }
                    captureSession = session
                    try {
                        session.setRepeatingRequest(requestBuilder.build(), null, cameraHandler)
                        onRecovered?.invoke()
                    } catch (t: Throwable) {
                        Log.e(TAG, "setRepeatingRequest failed", t)
                    }
                }

                override fun onConfigureFailed(session: CameraCaptureSession) {
                    if (cameraOpenGen.get() != gen) return
                    if (forceFpsOverride == null && reqFps >= 50) {
                        GubCamLogger.w(TAG, "60 FPS session configure rejected; falling back to 30 FPS")
                        startCaptureSession(device, gen, forceFpsOverride = 30)
                    } else {
                        GubCamLogger.e(TAG, "Capture session configure failed (fps=$reqFps)")
                    }
                }
            }

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val outConfigs = targets.map { OutputConfiguration(it) }
                val executor = java.util.concurrent.Executor { r -> cameraHandler?.post(r) }
                val sessionConfig = SessionConfiguration(
                    SessionConfiguration.SESSION_REGULAR,
                    outConfigs,
                    executor,
                    callback,
                ).apply {
                    sessionParameters = requestBuilder.build()
                }
                device.createCaptureSession(sessionConfig)
            } else {
                device.createCaptureSession(targets, callback, cameraHandler)
            }
        } catch (t: Throwable) {
            if (forceFpsOverride == null && reqFps >= 50) {
                Log.w(TAG, "60 FPS SessionConfiguration threw; falling back to 30 FPS", t)
                startCaptureSession(device, gen, forceFpsOverride = 30)
            } else {
                GubCamLogger.e(TAG, "Failed to create capture session", t)
            }
        }
    }

    private fun drainEncoderLoop(codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        var lastConnGen = -1L
        var configSentForConn = false
        var framesSentTotal = 0L
        var windowFrames = 0
        var windowBytes = 0L
        var windowStartNs = SystemClock.elapsedRealtimeNanos()

        while (running.get() && encodingActive.get()) {
            val connected = NativeBridge.isConnected()
            val connGen = if (connected) NativeBridge.sessionGeneration() else -1L
            if (connected && connGen != lastConnGen) {
                configSentForConn = false
                val csd = cachedCsd
                if (csd != null && csd.isNotEmpty()) {
                    configSentForConn = NativeBridge.sendVideoConfigWithCodec(
                        width,
                        height,
                        fps * 100,
                        effectiveSensorRotDeg(),
                        useHevc,
                        csd,
                    )
                }
                requestSyncFrame(codec)
            } else if (!connected && lastConnGen != -1L) {
                configSentForConn = false
            }
            lastConnGen = connGen

            if (connected && NativeBridge.takeKeyframeRequest()) {
                requestSyncFrame(codec)
            }

            val outputIndex = try {
                codec.dequeueOutputBuffer(info, DEQUEUE_TIMEOUT_US)
            } catch (t: Throwable) {
                if (running.get() && encodingActive.get()) {
                    Log.e(TAG, "dequeueOutputBuffer failed", t)
                }
                break
            }

            when {
                outputIndex == MediaCodec.INFO_TRY_AGAIN_LATER -> {}
                outputIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val csd = extractCsdFromFormat(codec.outputFormat)
                    if (csd != null && csd.isNotEmpty()) {
                        cachedCsd = csd
                        if (connected) {
                            configSentForConn = NativeBridge.sendVideoConfigWithCodec(
                                width,
                                height,
                                fps * 100,
                                effectiveSensorRotDeg(),
                                useHevc,
                                csd,
                            )
                        }
                    }
                }
                outputIndex >= 0 -> {
                    try {
                        val outBuf = codec.getOutputBuffer(outputIndex)
                        if (outBuf != null && info.size > 0) {
                            val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                            if (isConfig) {
                                val csd = copyBufferRange(outBuf, info.offset, info.size)
                                cachedCsd = csd
                                if (connected) {
                                    configSentForConn = NativeBridge.sendVideoConfigWithCodec(
                                        width,
                                        height,
                                        fps * 100,
                                        effectiveSensorRotDeg(),
                                        useHevc,
                                        csd,
                                    )
                                }
                            } else if (connected && configSentForConn) {
                                val isIdr = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                                val captureMonoUs = SystemClock.elapsedRealtimeNanos() / 1_000L
                                val sent = sendZeroCopy(
                                    outBuf = outBuf,
                                    offset = info.offset,
                                    len = info.size,
                                    ptsUs = info.presentationTimeUs,
                                    captureMonoUs = captureMonoUs,
                                    rotDeg = effectiveSensorRotDeg(),
                                    isIdr = isIdr,
                                )
                                if (sent) {
                                    framesSentTotal += 1L
                                    windowFrames += 1
                                    windowBytes += info.size.toLong()
                                } else {
                                    configSentForConn = false
                                }
                            }
                        }
                    } finally {
                        try {
                            codec.releaseOutputBuffer(outputIndex, false)
                        } catch (_: Throwable) {}
                    }
                }
            }

            val nowNs = SystemClock.elapsedRealtimeNanos()
            val elapsedNs = nowNs - windowStartNs
            if (elapsedNs >= STATS_INTERVAL_NS) {
                val elapsedSec = elapsedNs / 1_000_000_000.0
                val measuredFps = (windowFrames / elapsedSec).toFloat()
                val kbps = ((windowBytes * 8.0) / elapsedSec / 1000.0).toInt()
                onStats(
                    StreamStats(
                        connected = NativeBridge.isConnected(),
                        width = width,
                        height = height,
                        targetFps = fps,
                        measuredFps = measuredFps,
                        bitrateKbps = kbps,
                        framesSent = framesSentTotal,
                        rotationDeg = sensorRotDeg,
                    ),
                )
                windowFrames = 0
                windowBytes = 0L
                windowStartNs = nowNs
            }
        }
    }

    private fun sendZeroCopy(
        outBuf: ByteBuffer,
        offset: Int,
        len: Int,
        ptsUs: Long,
        captureMonoUs: Long,
        rotDeg: Int,
        isIdr: Boolean,
    ): Boolean {
        if (outBuf.isDirect) {
            return NativeBridge.sendVideoFrameDirect(outBuf, offset, len, ptsUs, captureMonoUs, 0, rotDeg, isIdr)
        }
        var direct = fallbackDirectBuf
        if (direct == null || direct.capacity() < len) {
            direct = ByteBuffer.allocateDirect(maxOf(len, 128 * 1024))
            fallbackDirectBuf = direct
        }
        val prevPos = outBuf.position()
        val prevLimit = outBuf.limit()
        outBuf.limit(offset + len)
        outBuf.position(offset)
        direct.clear()
        direct.put(outBuf)
        outBuf.position(prevPos)
        outBuf.limit(prevLimit)
        return NativeBridge.sendVideoFrameDirect(direct, 0, len, ptsUs, captureMonoUs, 0, rotDeg, isIdr)
    }

    private fun requestSyncFrame(codec: MediaCodec) {
        try {
            codec.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
        } catch (_: Throwable) {}
    }

    private fun extractCsdFromFormat(format: MediaFormat): ByteArray? {
        val out = ByteArrayOutputStream()
        for (key in listOf("csd-0", "csd-1")) {
            if (!format.containsKey(key)) continue
            val buf = format.getByteBuffer(key) ?: continue
            val bytes = copyBufferRange(buf, buf.position(), buf.remaining())
            if (bytes.isNotEmpty()) {
                if (!hasAnnexBStartCode(bytes)) out.write(START_CODE_4)
                out.write(bytes)
            }
        }
        return if (out.size() > 0) out.toByteArray() else null
    }

    private fun copyBufferRange(buf: ByteBuffer, offset: Int, len: Int): ByteArray {
        val prevPos = buf.position()
        val prevLimit = buf.limit()
        val arr = ByteArray(len)
        buf.limit(offset + len)
        buf.position(offset)
        buf.get(arr)
        buf.position(prevPos)
        buf.limit(prevLimit)
        return arr
    }

    private fun hasAnnexBStartCode(data: ByteArray): Boolean {
        return (data.size >= 4 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 0.toByte() && data[3] == 1.toByte()) ||
            (data.size >= 3 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte())
    }

    private fun enumerateCameras(manager: CameraManager) {
        lensMap.clear()
        val backCameras = mutableListOf<Pair<String, Float>>()
        val frontCameras = mutableListOf<String>()

        for (id in manager.cameraIdList) {
            val chars = manager.getCameraCharacteristics(id)
            when (chars.get(CameraCharacteristics.LENS_FACING)) {
                CameraCharacteristics.LENS_FACING_BACK -> {
                    val minFocal = chars.get(CameraCharacteristics.LENS_INFO_AVAILABLE_FOCAL_LENGTHS)
                        ?.minOrNull() ?: Float.MAX_VALUE
                    backCameras.add(id to minFocal)
                }
                CameraCharacteristics.LENS_FACING_FRONT -> frontCameras.add(id)
            }
        }

        if (backCameras.isNotEmpty()) {
            val sorted = backCameras.sortedBy { it.second }
            lensMap["back"] = sorted.first().first
            lensMap["wide"] = sorted.first().first
            lensMap["tele"] = sorted.last().first
        }
        if (frontCameras.isNotEmpty()) {
            lensMap["front"] = frontCameras.first()
        }
        if (lensMap.isEmpty() && manager.cameraIdList.isNotEmpty()) {
            val fallback = manager.cameraIdList.first()
            lensMap["back"] = fallback
            lensMap["front"] = fallback
        }
    }

    private fun selectFpsRange(chars: CameraCharacteristics, targetFps: Int): Range<Int>? {
        val ranges = chars.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES) ?: return null
        return ranges.firstOrNull { it.lower == targetFps && it.upper == targetFps }
            ?: ranges.filter { it.upper == targetFps && it.lower >= targetFps / 2 }.maxByOrNull { it.lower }
            ?: ranges.filter { it.lower <= targetFps && it.upper == targetFps }.maxByOrNull { it.lower }
            ?: ranges.firstOrNull { it.upper == targetFps }
            ?: ranges.filter { it.lower <= targetFps && it.upper >= targetFps }.maxByOrNull { it.lower }
            ?: ranges.firstOrNull()
    }

    private fun parseCameraIdAndZoom(raw: String?): Pair<String, Float?>? {
        if (raw.isNullOrBlank()) return null
        val marker = "@zoom="
        val idx = raw.indexOf(marker)
        return if (idx > 0) {
            val id = raw.substring(0, idx)
            val zoom = raw.substring(idx + marker.length).toFloatOrNull()
            id to zoom
        } else {
            raw to null
        }
    }

    private fun isValidCameraId(manager: CameraManager, id: String): Boolean {
        return try {
            manager.getCameraCharacteristics(id)
            true
        } catch (_: Throwable) {
            false
        }
    }

    companion object {
        private const val TAG = "GubCamStreamer"
        private const val DEQUEUE_TIMEOUT_US = 10_000L
        private const val STATS_INTERVAL_NS = 500_000_000L
        private val START_CODE_4 = byteArrayOf(0, 0, 0, 1)
        private val BUSY_RETRY_DELAYS_MS = longArrayOf(400L, 650L, 1000L, 1400L, 1800L)

        fun computeAutoBitrateBps(w: Int, h: Int, targetFps: Int): Int {
            val pixels = w.toLong() * h.toLong()
            val isHighFps = targetFps >= 50
            return when {
                pixels <= 640L * 480L -> if (isHighFps) 2_500_000 else 1_800_000
                pixels <= 1280L * 720L -> if (isHighFps) 5_500_000 else 3_500_000
                pixels <= 1920L * 1080L -> if (isHighFps) 9_000_000 else 6_000_000
                else -> if (isHighFps) 18_000_000 else 14_000_000
            }
        }
    }
}
