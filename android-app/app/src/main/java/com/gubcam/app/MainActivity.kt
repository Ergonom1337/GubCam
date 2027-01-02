package com.gubcam.app

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.graphics.SurfaceTexture
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.Settings
import android.view.Surface
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import com.gubcam.app.ui.AppLanguage
import com.gubcam.app.ui.GubCamExpressiveScreen
import com.gubcam.app.ui.QrPairConfig
import com.gubcam.app.ui.resolveGubCamStrings
import com.gubcam.app.ui.theme.GubCamExpressiveTheme
import com.gubcam.app.ui.theme.ThemePreference
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

internal enum class TransportMode(val label: String) {
    WIFI_TCP("Wi-Fi TCP"),
    USB_ADB("USB ADB"),
}

internal enum class StreamOperatingMode(val label: String, val protocolMode: Int) {
    CAMERA_AUDIO("Camera + Audio", 1),
    AUDIO_ONLY("Audio Only", 2),
    SCREEN_MIRROR("Screen (In-App)", 3),
}

internal enum class AudioCodecOption(val label: String, val useOpus: Boolean) {
    OPUS_10MS("Opus 10ms", true),
    PCM_48K("PCM 48kHz", false),
}

internal data class UiState(
    val transport: TransportMode = TransportMode.WIFI_TCP,
    val operatingMode: StreamOperatingMode = StreamOperatingMode.CAMERA_AUDIO,
    val audioCodec: AudioCodecOption = AudioCodecOption.OPUS_10MS,
    val micSource: AndroidMicSourceOption = AndroidMicSourceOption.UNPROCESSED,
    val localMuted: Boolean = false,
    val remoteMuted: Boolean = false,
    val hostIp: String = "",
    val hostPort: String = "51740",
    val discoveredHosts: List<DiscoveredHost> = emptyList(),
    val isStreaming: Boolean = false,
    val isConnecting: Boolean = false,
    val statusText: String = "Disconnected",
    val errorText: String? = null,
    val protoVersion: Int = 1,
    val themePreference: ThemePreference = ThemePreference.SYSTEM,
    val language: AppLanguage = AppLanguage.SYSTEM,
    val settingsSheetOpen: Boolean = false,
    val oledBlackoutActive: Boolean = false,
    val qrSheetOpen: Boolean = false,
    // Camera capabilities & bidirectional state
    val cameraCaps: DeviceCameraCapabilities? = null,
    val activeCameraId: String = "0",
    val videoWidth: Int = 1280,
    val videoHeight: Int = 720,
    val videoFps: Int = 30,
    val videoBitrateKbps: Int = 0, // 0 = Auto
    val useHevc: Boolean = false,
    val previewBufWidth: Int = 0,
    val previewBufHeight: Int = 0,
    val sensorRotDeg: Int = 90,
    val isFrontCamera: Boolean = false,
    val privacyShield: Boolean = false,
    val rotationDeg: Int = 0,
    val mirrorX: Boolean = false,
    val mirrorY: Boolean = false,
    val torchEnabled: Boolean = false,
    val externalUsbScrcpy: Boolean = false,
    val accessibilityEnabled: Boolean = false,
    val showTelemetry: Boolean = true,
    val usbDebuggingEnabled: Boolean = true,
)

class MainActivity : ComponentActivity() {
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val userStopped = AtomicBoolean(true)
    private val reconnecting = AtomicBoolean(false)
    private val connectAttemptSeq = AtomicLong(0L)

    private lateinit var prefs: SharedPreferences
    private var lanDiscovery: LanDiscovery? = null
    private var cameraStreamer: CameraVideoStreamer? = null
    private var inProcessAudioStreamer: AudioMicStreamer? = null
    private var screenStreamer: ScreenProjectionStreamer? = null
    private var mediaProjectionPromptPending = false
    private var screenProjectionNeedsRestart = false
    private var modeBeforeScreenPrompt: StreamOperatingMode? = null
    private var pendingUsbRestartRunnable: Runnable? = null
    private var usbScrcpyHandoffPending = false

    private fun runIo(task: () -> Unit) {
        if (ioExecutor.isShutdown) return
        try {
            ioExecutor.execute(task)
        } catch (_: java.util.concurrent.RejectedExecutionException) {
        }
    }

    private fun cancelPendingUsbRestart() {
        pendingUsbRestartRunnable?.let { mainHandler.removeCallbacks(it) }
        pendingUsbRestartRunnable = null
    }
    private val usbScrcpyHandoffTimeoutRunnable = Runnable {
        if (usbScrcpyHandoffPending && !uiState.externalUsbScrcpy) {
            usbScrcpyHandoffPending = false
            stopStreaming()
        }
    }
    private val exitExternalScrcpyTimeoutRunnable = Runnable {
        if (!uiState.externalUsbScrcpy && !uiState.isStreaming && uiState.statusText == "Waiting for USB host...") {
            uiState = uiState.copy(statusText = "Disconnected")
        }
    }

    private fun parsePortOrError(raw: String): Int? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return DEFAULT_PORT
        val parsed = trimmed.toLongOrNull() ?: return null
        return if (parsed in 1L..65535L) parsed.toInt() else null
    }
    private var appliedPreferredRefreshHz: Float = -1f
    private var cached60HzDisplayModeId: Int? = null
    private val settleRefreshRate60Runnable = Runnable {
        if (!uiState.settingsSheetOpen && !uiState.qrSheetOpen) {
            setWindowPreferredRefreshRate(60f)
        }
    }

    private fun resolve60HzDisplayModeId(): Int {
        cached60HzDisplayModeId?.let { return it }
        val modeId = try {
            val disp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                display
            } else {
                @Suppress("DEPRECATION")
                windowManager.defaultDisplay
            }
            val cur = disp?.mode
            val modes = disp?.supportedModes
            val match = if (cur != null && modes != null) {
                modes.filter { it.physicalWidth == cur.physicalWidth && it.physicalHeight == cur.physicalHeight }
                    .minByOrNull { kotlin.math.abs(it.refreshRate - 60f) }
                    ?.takeIf { kotlin.math.abs(it.refreshRate - 60f) <= 2.5f }
            } else {
                null
            }
            match?.modeId ?: 0
        } catch (_: Throwable) {
            0
        }
        cached60HzDisplayModeId = modeId
        return modeId
    }

    private fun setWindowPreferredRefreshRate(hz: Float) {
        if (appliedPreferredRefreshHz == hz) return
        appliedPreferredRefreshHz = hz
        try {
            val lp = window.attributes
            val targetModeId = if (hz in 58f..62f) resolve60HzDisplayModeId() else 0
            if (lp.preferredRefreshRate != hz || lp.preferredDisplayModeId != targetModeId) {
                lp.preferredRefreshRate = hz
                lp.preferredDisplayModeId = targetModeId
                window.attributes = lp
            }
        } catch (_: Throwable) {}
    }

    private fun boostRefreshRateTemporarily(settleDelayMs: Long = 750L) {
        mainHandler.removeCallbacks(settleRefreshRate60Runnable)
        setWindowPreferredRefreshRate(0f)
        if (!uiState.settingsSheetOpen && !uiState.qrSheetOpen) {
            mainHandler.postDelayed(settleRefreshRate60Runnable, settleDelayMs)
        }
    }

    override fun dispatchTouchEvent(ev: android.view.MotionEvent?): Boolean {
        when (ev?.actionMasked) {
            android.view.MotionEvent.ACTION_DOWN,
            android.view.MotionEvent.ACTION_MOVE,
            -> {
                mainHandler.removeCallbacks(settleRefreshRate60Runnable)
                setWindowPreferredRefreshRate(0f)
            }
            android.view.MotionEvent.ACTION_UP,
            android.view.MotionEvent.ACTION_CANCEL,
            -> {
                if (!uiState.settingsSheetOpen && !uiState.qrSheetOpen) {
                    mainHandler.removeCallbacks(settleRefreshRate60Runnable)
                    mainHandler.postDelayed(settleRefreshRate60Runnable, 750L)
                }
            }
        }
        return super.dispatchTouchEvent(ev)
    }
    private var healthMonitor: DeviceHealthMonitor? = null
    private var currentPreviewSurface: Surface? = null
    private var currentPreviewSurfaceTexture: SurfaceTexture? = null

    @Volatile
    private var lastMeasuredFpsX10: Int = 0
    @Volatile
    private var lastBitrateKbps: Int = 0
    @Volatile
    private var capsSentForConn: Boolean = false
    private var audioServiceStartAttemptedForConn: Boolean = false
    private var pendingScreenModeAckReqId: Long? = null
    private var lastClipboardText: String = ""
    // Remember user's preferred format separately from per-lens clamped format so switching
    // Main (60 FPS) -> 30-FPS lens -> Main restores 60 FPS automatically.
    private var preferredVideoWidth: Int = 1280
    private var preferredVideoHeight: Int = 720
    private var preferredVideoFps: Int = 30
    @Volatile
    private var pendingPairIps: List<String> = emptyList()
    @Volatile
    private var pendingPairPort: Int = DEFAULT_PORT
    @Volatile
    private var pendingPairToken: String = ""
    private var usbScrcpyReceiverRegistered = false

    private val usbScrcpyStateReceiver = object : android.content.BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            val active = intent?.getBooleanExtra("active", false) ?: false
            android.util.Log.i("GubCamMain", "USB_SCRCPY_STATE active=$active")
            runOnUiThread {
                if (active) {
                    cancelPendingUsbRestart()
                    usbScrcpyHandoffPending = false
                    mainHandler.removeCallbacks(usbScrcpyHandoffTimeoutRunnable)
                    mainHandler.removeCallbacks(exitExternalScrcpyTimeoutRunnable)
                    if (uiState.isStreaming || uiState.isConnecting) {
                        stopStreaming()
                    }
                    uiState = uiState.copy(
                        externalUsbScrcpy = true,
                        transport = TransportMode.USB_ADB,
                        operatingMode = StreamOperatingMode.SCREEN_MIRROR,
                        audioCodec = AudioCodecOption.PCM_48K,
                        isConnecting = false,
                        isStreaming = false,
                        statusText = "Connected",
                        errorText = null,
                    )
                    prefs.edit()
                        .putString("transport", TransportMode.USB_ADB.name)
                        .apply()
                } else {
                    if (uiState.externalUsbScrcpy) {
                        uiState = uiState.copy(
                            externalUsbScrcpy = false,
                            statusText = if (uiState.isStreaming) uiState.statusText else "Disconnected",
                        )
                    }
                }
            }
        }
    }

    private fun sendScrcpyControlByte(cmd: Char) {
        ioExecutor.execute {
            try {
                java.net.Socket().use { sock ->
                    sock.connect(java.net.InetSocketAddress("127.0.0.1", 51749), 1500)
                    sock.getOutputStream().write(cmd.code)
                    sock.getOutputStream().flush()
                }
                android.util.Log.i("GubCamMain", "sendScrcpyControlByte($cmd) OK")
            } catch (t: Throwable) {
                android.util.Log.w("GubCamMain", "sendScrcpyControlByte($cmd) failed: ${t.message}")
            }
        }
    }
    private var uiState by mutableStateOf(UiState())
    // High-frequency telemetry kept outside UiState so Settings dropdowns never recompose 20x/sec.
    private var liveStreamStats by mutableStateOf(StreamStats())
    private var liveAudioStats by mutableStateOf(AudioStats())

    private fun currentStrings() = resolveGubCamStrings(uiState.language)

    private val mediaProjectionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        mediaProjectionPromptPending = false
        if (uiState.operatingMode != StreamOperatingMode.SCREEN_MIRROR || !uiState.isStreaming) {
            modeBeforeScreenPrompt = null
            return@registerForActivityResult
        }
        val attemptAtLaunch = connectAttemptSeq.get()
        if (result.resultCode == Activity.RESULT_OK && result.data != null) {
            val data = result.data!!
            GubCamScreenService.onStopRequested = { runOnUiThread { stopStreaming() } }
            val startProjection: () -> Unit = {
                mainHandler.post {
                    if (connectAttemptSeq.get() != attemptAtLaunch ||
                        uiState.operatingMode != StreamOperatingMode.SCREEN_MIRROR ||
                        !uiState.isStreaming
                    ) {
                        stopService(Intent(this, GubCamScreenService::class.java))
                        return@post
                    }
                    try {
                        val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
                        val mp = mpm.getMediaProjection(result.resultCode, data)
                        if (mp != null) {
                            screenStreamer?.stop()
                            val streamer = ScreenProjectionStreamer(
                                context = applicationContext,
                                projection = mp,
                                fps = 60,
                                useHevc = uiState.useHevc,
                                onStopped = {
                                    if (uiState.operatingMode == StreamOperatingMode.SCREEN_MIRROR && uiState.isStreaming) {
                                        val pm = getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
                                        if (!pm.isInteractive) {
                                            screenStreamer = null
                                            screenProjectionNeedsRestart = true
                                        } else {
                                            stopStreaming()
                                        }
                                    }
                                },
                            )
                            screenStreamer = streamer
                            streamer.start(enableInternalAudio = true)
                            modeBeforeScreenPrompt = null
                            pendingScreenModeAckReqId?.let { ackId ->
                                pendingScreenModeAckReqId = null
                                runIo {
                                    NativeBridge.sendOperatingModeAck(
                                        ackId,
                                        StreamOperatingMode.SCREEN_MIRROR.protocolMode,
                                        true,
                                        "",
                                    )
                                }
                            }
                            mainHandler.removeCallbacks(scrcpyInputPollRunnable)
                            mainHandler.postDelayed(scrcpyInputPollRunnable, 8L)
                        } else {
                            val msg = "MediaProjection returned null"
                            GubCamLogger.e("MainActivity", msg)
                            stopService(Intent(this, GubCamScreenService::class.java))
                            screenStreamer?.stop()
                            screenStreamer = null
                            handleScreenProjectionAborted(currentStrings().errScreenCaptureFailed(msg))
                        }
                    } catch (t: Throwable) {
                        GubCamLogger.e("MainActivity", "Screen capture failed", t)
                        stopService(Intent(this, GubCamScreenService::class.java))
                        screenStreamer?.stop()
                        screenStreamer = null
                        handleScreenProjectionAborted(
                            currentStrings().errScreenCaptureFailed(GubCamLogger.formatThrowable(t)),
                        )
                    }
                }
            }
            if (GubCamScreenService.isRunning) {
                startProjection()
            } else {
                GubCamScreenService.onForegroundReady = startProjection
                GubCamScreenService.onForegroundFailed = { err ->
                    runOnUiThread {
                        if (connectAttemptSeq.get() == attemptAtLaunch) {
                            handleScreenProjectionAborted(currentStrings().errScreenCaptureFailed(err))
                        }
                    }
                }
                val svcIntent = Intent(this, GubCamScreenService::class.java).apply {
                    action = GubCamScreenService.ACTION_START
                }
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                        startForegroundService(svcIntent)
                    } else {
                        startService(svcIntent)
                    }
                } catch (t: Throwable) {
                    GubCamScreenService.onForegroundReady = null
                    GubCamScreenService.onForegroundFailed = null
                    handleScreenProjectionAborted(
                        currentStrings().errScreenCaptureFailed(GubCamLogger.formatThrowable(t)),
                    )
                }
            }
        } else {
            GubCamLogger.w("MainActivity", "Screen capture permission denied by user")
            stopService(Intent(this, GubCamScreenService::class.java))
            handleScreenProjectionAborted(currentStrings().errScreenCaptureDenied)
        }
    }

    private fun handleScreenProjectionAborted(errorMessage: String) {
        val prev = modeBeforeScreenPrompt
        val deferredAckId = pendingScreenModeAckReqId
        modeBeforeScreenPrompt = null
        pendingScreenModeAckReqId = null
        mainHandler.removeCallbacks(scrcpyInputPollRunnable)
        if (prev != null && prev != StreamOperatingMode.SCREEN_MIRROR && uiState.isStreaming) {
            applyOperatingMode(prev, notifyHost = deferredAckId == null)
            if (deferredAckId != null) {
                runIo {
                    NativeBridge.sendOperatingModeAck(
                        deferredAckId,
                        uiState.operatingMode.protocolMode,
                        false,
                        errorMessage,
                    )
                }
            }
            uiState = uiState.copy(errorText = errorMessage)
        } else {
            if (deferredAckId != null) {
                runIo {
                    NativeBridge.sendOperatingModeAck(
                        deferredAckId,
                        (prev ?: uiState.operatingMode).protocolMode,
                        false,
                        errorMessage,
                    )
                }
            }
            stopStreaming()
            uiState = uiState.copy(errorText = errorMessage)
        }
    }

    private val controlPollRunnable = object : Runnable {
        override fun run() {
            if (!uiState.isStreaming) return
            val remoteDisc = try {
                NativeBridge.takeRemoteDisconnect()
            } catch (_: Throwable) {
                false
            }
            if (remoteDisc) {
                if (uiState.transport == TransportMode.USB_ADB &&
                    uiState.operatingMode == StreamOperatingMode.SCREEN_MIRROR
                ) {
                    // PC is upgrading this USB session to native ADB scrcpy; hold
                    // "Waiting for USB host..." briefly until USB_SCRCPY_STATE arrives
                    // so the UI transitions cleanly without flashing the idle screen.
                    usbScrcpyHandoffPending = true
                    mainHandler.removeCallbacks(usbScrcpyHandoffTimeoutRunnable)
                    mainHandler.postDelayed(usbScrcpyHandoffTimeoutRunnable, 4000L)
                    uiState = uiState.copy(statusText = "Waiting for USB host...")
                    ioExecutor.execute { NativeBridge.disconnect() }
                    return
                }
                stopStreaming()
                return
            }
            val connected = try {
                NativeBridge.isConnected()
            } catch (_: Throwable) {
                false
            }

            if (connected) {
                reconnecting.set(false)
                if (!capsSentForConn) {
                    capsSentForConn = true
                    pushCapabilitiesAndStateSync()
                }
                val remoteMuted = try { NativeBridge.isRemoteMuted() } catch (_: Throwable) { false }
                if (uiState.remoteMuted != remoteMuted || uiState.statusText != "Connected") {
                    uiState = uiState.copy(
                        remoteMuted = remoteMuted,
                        statusText = "Connected",
                        errorText = null,
                    )
                }
                for (i in 0 until 8) {
                    val rawModeReq = try { NativeBridge.pollModeRequest() } catch (_: Throwable) { "" }
                    if (rawModeReq.isEmpty()) break
                    val colon = rawModeReq.indexOf(':')
                    if (colon <= 0) continue
                    val reqId = rawModeReq.substring(0, colon).toLongOrNull() ?: continue
                    val modeCode = rawModeReq.substring(colon + 1).toIntOrNull() ?: continue
                    val targetMode = when (modeCode) {
                        1 -> StreamOperatingMode.CAMERA_AUDIO
                        2 -> StreamOperatingMode.AUDIO_ONLY
                        3 -> StreamOperatingMode.SCREEN_MIRROR
                        else -> null
                    }
                    if (targetMode == null) {
                        val activeCode = uiState.operatingMode.protocolMode
                        runIo { NativeBridge.sendOperatingModeAck(reqId, activeCode, false, "Unsupported mode") }
                        continue
                    }
                    val (ok, errMsg) = applyOperatingMode(targetMode, notifyHost = false)
                    val activeCode = uiState.operatingMode.protocolMode
                    if (ok &&
                        targetMode == StreamOperatingMode.SCREEN_MIRROR &&
                        mediaProjectionPromptPending
                    ) {
                        pendingScreenModeAckReqId?.let { oldId ->
                            runIo { NativeBridge.sendOperatingModeAck(oldId, activeCode, false, "superseded") }
                        }
                        pendingScreenModeAckReqId = reqId
                    } else {
                        pendingScreenModeAckReqId?.let { oldId ->
                            pendingScreenModeAckReqId = null
                            runIo { NativeBridge.sendOperatingModeAck(oldId, activeCode, false, "superseded") }
                        }
                        runIo { NativeBridge.sendOperatingModeAck(reqId, activeCode, ok, errMsg) }
                    }
                }
                if (uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO && cameraStreamer == null) {
                    activatePipelinesForMode(StreamOperatingMode.CAMERA_AUDIO)
                } else if (uiState.operatingMode == StreamOperatingMode.AUDIO_ONLY &&
                    !GubCamAudioServiceBus.isRunning.get() &&
                    !audioServiceStartAttemptedForConn
                ) {
                    activatePipelinesForMode(StreamOperatingMode.AUDIO_ONLY)
                }
                val requestedCodec = try { NativeBridge.takeRequestedAudioCodec() } catch (_: Throwable) { 0 }
                when (requestedCodec) {
                    1 -> applyAudioCodec(AudioCodecOption.PCM_48K)
                    2 -> applyAudioCodec(AudioCodecOption.OPUS_10MS)
                }
                drainCameraCommands()
                drainScrcpyAndClipboard()
            } else {
                GubCamAccessibilityService.instance?.cancelActiveTouch()
                capsSentForConn = false
                if (uiState.transport == TransportMode.USB_ADB) {
                    if (uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO &&
                        (cameraStreamer != null || inProcessAudioStreamer != null)
                    ) {
                        GubCamCameraService.stop(applicationContext)
                        cameraStreamer?.stop()
                        cameraStreamer = null
                        inProcessAudioStreamer?.stop()
                        inProcessAudioStreamer = null
                    } else if (uiState.operatingMode == StreamOperatingMode.AUDIO_ONLY &&
                        (GubCamAudioServiceBus.isRunning.get() || audioServiceStartAttemptedForConn)
                    ) {
                        GubCamAudioService.stop(applicationContext)
                        audioServiceStartAttemptedForConn = false
                        liveAudioStats = AudioStats(
                            connected = false,
                            localMuted = uiState.localMuted,
                            useOpus = uiState.audioCodec.useOpus,
                            activeSourceLabel = uiState.micSource.label,
                        )
                    }
                    if (uiState.statusText != "Waiting for USB host...") {
                        uiState = uiState.copy(statusText = "Waiting for USB host...")
                    }
                    // Also probe `adb reverse` endpoint periodically so either side can initiate!
                    if (!userStopped.get() && reconnecting.compareAndSet(false, true)) {
                        val attemptId = connectAttemptSeq.get()
                        val modeSnap = uiState.operatingMode.protocolMode
                        val mutedSnap = uiState.localMuted
                        ioExecutor.execute {
                            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                                mainHandler.post { reconnecting.set(false) }
                                return@execute
                            }
                            val devName = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
                            val port = parsePortOrError(uiState.hostPort) ?: DEFAULT_PORT
                            // Probe TCP reachability in Java BEFORE calling NativeBridge.connectWifi()
                            // so failed probes never reset/destroy an active USB abstract listener (EADDRINUSE).
                            val reachable = try {
                                java.net.Socket().use { s ->
                                    s.connect(java.net.InetSocketAddress("127.0.0.1", port), 150)
                                }
                                true
                            } catch (_: Throwable) {
                                false
                            }
                            val ok = if (reachable) {
                                NativeBridge.connectWifi("127.0.0.1", port, devName)
                            } else {
                                false
                            }
                            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                                if (ok) NativeBridge.disconnect()
                                mainHandler.post { reconnecting.set(false) }
                                return@execute
                            }
                            if (!ok) {
                                // Only ensure listener is running; don't churn unnecessarily if already bound.
                                if (!NativeBridge.isConnected()) {
                                    NativeBridge.startUsbListener(devName)
                                }
                            } else {
                                NativeBridge.sendOperatingMode(modeSnap, true)
                                NativeBridge.sendMuteState(mutedSnap)
                                capsSentForConn = false
                            }
                            mainHandler.postDelayed({ reconnecting.set(false) }, 1_800L)
                        }
                    }
                } else if (!userStopped.get() && uiState.hostIp.isNotBlank()) {
                    // Auto-reconnect on unexpected Wi-Fi drop!
                    if (uiState.statusText != "Reconnecting...") {
                        uiState = uiState.copy(statusText = "Reconnecting...")
                    }
                    if (reconnecting.compareAndSet(false, true)) {
                        val attemptId = connectAttemptSeq.get()
                        val modeSnap = uiState.operatingMode.protocolMode
                        val mutedSnap = uiState.localMuted
                        val host = uiState.hostIp.trim()
                        val port = parsePortOrError(uiState.hostPort)
                        if (port == null) {
                            reconnecting.set(false)
                            stopStreaming()
                            uiState = uiState.copy(errorText = currentStrings().errInvalidAddress)
                            return
                        }
                        val devName = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
                        runIo {
                            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                                mainHandler.post { reconnecting.set(false) }
                                return@runIo
                            }
                            val tok = pendingPairToken
                            val ok = if (tok.isNotEmpty()) {
                                if (NativeBridge.connectWifiWithToken(host, port, devName, tok)) {
                                    true
                                } else {
                                    pendingPairToken = ""
                                    NativeBridge.connectWifi(host, port, devName)
                                }
                            } else {
                                NativeBridge.connectWifi(host, port, devName)
                            }
                            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                                if (ok) NativeBridge.disconnect()
                                mainHandler.post { reconnecting.set(false) }
                                return@runIo
                            }
                            if (ok) {
                                NativeBridge.sendOperatingMode(modeSnap, true)
                                NativeBridge.sendMuteState(mutedSnap)
                                capsSentForConn = false
                            }
                            mainHandler.postDelayed({ reconnecting.set(false) }, 2_000L)
                        }
                    }
                }
            }

            mainHandler.postDelayed(this, CONTROL_POLL_INTERVAL_MS)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        GubCamLogger.init(applicationContext)
        prefs = getSharedPreferences("gubcam_prefs", Context.MODE_PRIVATE)
        loadSavedPreferences()
        updateKeepScreenOn(uiState.operatingMode)
        attachAudioServiceCallbacks()

        // Probe real device cameras/resolutions/FPS right away.
        val caps = try {
            CameraCapabilitiesHelper.probe(applicationContext)
        } catch (_: Throwable) {
            null
        }
        val initialCamId = caps?.lenses?.firstOrNull { it.cameraId == uiState.activeCameraId }?.cameraId
            ?: caps?.lenses?.firstOrNull()?.cameraId
            ?: uiState.activeCameraId
        uiState = uiState.copy(
            cameraCaps = caps,
            activeCameraId = initialCamId,
            accessibilityEnabled = GubCamAccessibilityService.instance != null,
            usbDebuggingEnabled = isUsbDebuggingEnabled(),
        )
        GubCamAccessibilityService.onConnectionChanged = { enabled ->
            runOnUiThread {
                uiState = uiState.copy(accessibilityEnabled = enabled)
            }
        }

        val protoVer = try {
            NativeBridge.protocolVersion()
        } catch (t: Throwable) {
            uiState = uiState.copy(errorText = currentStrings().errNativeLib(t.message ?: "?"))
            0
        }
        uiState = uiState.copy(protoVersion = protoVer)

        lanDiscovery = LanDiscovery { hosts ->
            uiState = uiState.copy(discoveredHosts = hosts)
        }.also { it.start() }

        if (!usbScrcpyReceiverRegistered) {
            ContextCompat.registerReceiver(
                this,
                usbScrcpyStateReceiver,
                android.content.IntentFilter("com.gubcam.app.USB_SCRCPY_STATE"),
                ContextCompat.RECEIVER_EXPORTED,
            )
            usbScrcpyReceiverRegistered = true
        }

        if (GubCamAudioServiceBus.isRunning.get()) {
            userStopped.set(false)
            uiState = uiState.copy(
                operatingMode = StreamOperatingMode.AUDIO_ONLY,
                isStreaming = true,
                statusText = if (NativeBridge.isConnected()) "Connected" else "Waiting for USB host...",
            )
            updateKeepScreenOn(StreamOperatingMode.AUDIO_ONLY)
            startHealthMonitor()
            startControlPoll()
        }

        setContent {
            androidx.compose.runtime.LaunchedEffect(
                uiState.operatingMode,
                uiState.isStreaming,
                uiState.settingsSheetOpen,
                uiState.qrSheetOpen,
                uiState.oledBlackoutActive,
            ) {
                if (uiState.settingsSheetOpen || uiState.qrSheetOpen) {
                    mainHandler.removeCallbacks(settleRefreshRate60Runnable)
                    setWindowPreferredRefreshRate(0f)
                } else {
                    boostRefreshRateTemporarily(650L)
                }
            }
            GubCamExpressiveTheme(
                preference = uiState.themePreference,
                darkSystemBarsOverride = if (uiState.oledBlackoutActive) false else null,
            ) {
                GubCamExpressiveScreen(
                    state = uiState,
                    streamStatsProvider = { liveStreamStats },
                    audioStatsProvider = { liveAudioStats },
                    onLanguageChange = { lang ->
                        uiState = uiState.copy(language = lang)
                        prefs.edit().putString("lang", lang.name).apply()
                    },
                    onThemePreferenceChange = { pref ->
                        uiState = uiState.copy(themePreference = pref)
                        prefs.edit().putString("theme", pref.name).apply()
                    },
                    onToggleShowTelemetry = { show ->
                        uiState = uiState.copy(showTelemetry = show)
                        prefs.edit().putBoolean("showTelemetry", show).apply()
                    },
                    onTransportChange = { mode ->
                        if (!uiState.isStreaming && !uiState.isConnecting) {
                            pendingPairToken = ""
                            pendingPairIps = emptyList()
                            val defaultCodec = if (mode == TransportMode.USB_ADB) {
                                AudioCodecOption.PCM_48K
                            } else {
                                AudioCodecOption.OPUS_10MS
                            }
                            uiState = uiState.copy(
                                transport = mode,
                                audioCodec = defaultCodec,
                                errorText = null,
                            )
                            prefs.edit().putString("transport", mode.name).apply()
                        }
                    },
                    onOperatingModeChange = { mode ->
                        applyOperatingMode(mode, notifyHost = true)
                    },
                    onMicSourceChange = { source -> applyMicSource(source) },
                    onToggleMute = { applyMuteState(!uiState.localMuted) },
                    onHostIpChange = { ip ->
                        pendingPairToken = ""
                        pendingPairIps = emptyList()
                        uiState = uiState.copy(hostIp = ip, errorText = null)
                        prefs.edit().putString("hostIp", ip.trim()).apply()
                    },
                    onHostPortChange = { port ->
                        pendingPairToken = ""
                        pendingPairIps = emptyList()
                        val digits = port.filter { it.isDigit() }
                        uiState = uiState.copy(hostPort = digits, errorText = null)
                        prefs.edit().putString("hostPort", digits).apply()
                    },
                    onSelectDiscoveredHost = { host ->
                        pendingPairToken = ""
                        pendingPairIps = emptyList()
                        uiState = uiState.copy(
                            transport = TransportMode.WIFI_TCP,
                            hostIp = host.ip,
                            hostPort = host.port.toString(),
                            errorText = null,
                        )
                        prefs.edit()
                            .putString("transport", TransportMode.WIFI_TCP.name)
                            .putString("hostIp", host.ip)
                            .putString("hostPort", host.port.toString())
                            .apply()
                    },
                    onToggleStream = {
                        if (uiState.externalUsbScrcpy) {
                            uiState = uiState.copy(externalUsbScrcpy = false, statusText = "Disconnected")
                            sendScrcpyControlByte('S')
                        } else if (uiState.isStreaming || uiState.isConnecting) {
                            stopStreaming()
                        } else {
                            startStreaming()
                        }
                    },
                    onOpenSettingsSheet = {
                        uiState = uiState.copy(settingsSheetOpen = true)
                    },
                    onDismissSettingsSheet = {
                        uiState = uiState.copy(settingsSheetOpen = false)
                    },
                    onOpenQrSheet = {
                        cameraStreamer?.pauseForQr()
                        uiState = uiState.copy(qrSheetOpen = true)
                    },
                    onDismissQrSheet = {
                        uiState = uiState.copy(qrSheetOpen = false)
                        cameraStreamer?.resumeAfterQr()
                    },
                    onPairConfig = { config -> handleQrPairConfig(config) },
                    onSetOledBlackout = { active ->
                        uiState = uiState.copy(oledBlackoutActive = active)
                    },
                    onOpenAccessibilitySettings = {
                        startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
                    },
                    onOpenDeveloperOptions = { openDeveloperOptions() },
                    onPermissionError = { msg ->
                        uiState = uiState.copy(errorText = msg)
                    },
                    onPreviewSurfaceChanged = { surface, surfaceTexture ->
                        currentPreviewSurface = surface
                        currentPreviewSurfaceTexture = surfaceTexture
                        if (surface != null && uiState.isStreaming &&
                            uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO && !uiState.qrSheetOpen
                        ) {
                            ensureCameraStreamerObject().setPreviewSurface(surface, surfaceTexture)
                        } else if (surface == null) {
                            cameraStreamer?.setPreviewSurface(null, null)
                        }
                    },
                    onPreviewSurfaceDestroyed = { destroyedSurface ->
                        if (currentPreviewSurface === destroyedSurface) {
                            currentPreviewSurface = null
                            currentPreviewSurfaceTexture = null
                            cameraStreamer?.setPreviewSurface(null, null)
                        }
                    },
                    onSelectCameraId = { camId -> selectCameraById(camId) },
                    onSelectVideoFormat = { w, h, fps, br, hevc ->
                        applyVideoFormat(w, h, fps, br, hevc)
                    },
                    onRotateQuick = {
                        // Reverse (CCW) direction so turning phone left landscape upright takes 1 tap!
                        val next = (uiState.rotationDeg + 270) % 360
                        uiState = uiState.copy(rotationDeg = next)
                        cameraStreamer?.setOrientationAndMirror(next, uiState.mirrorX, uiState.mirrorY, emitSync = true)
                    },
                    onToggleMirrorX = {
                        val next = !uiState.mirrorX
                        uiState = uiState.copy(mirrorX = next)
                        cameraStreamer?.setOrientationAndMirror(uiState.rotationDeg, next, uiState.mirrorY, emitSync = true)
                    },
                    onToggleTorch = {
                        val next = !uiState.torchEnabled
                        uiState = uiState.copy(torchEnabled = next)
                        cameraStreamer?.setTorch(next, null)
                    },
                    onTogglePrivacy = {
                        val next = !uiState.privacyShield
                        uiState = uiState.copy(privacyShield = next)
                        cameraStreamer?.setPrivacyShield(next, emitSync = true)
                    },
                    onTapToFocus = { nx, ny ->
                        cameraStreamer?.setTapToFocus(nx, ny, false, isRemoteCanonical = false)
                    },
                    onCopyLogs = {
                        val report = GubCamLogger.buildReport()
                        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                        cm.setPrimaryClip(android.content.ClipData.newPlainText("GubCam Log", report))
                        android.widget.Toast.makeText(
                            this,
                            currentStrings().toastLogsCopied,
                            android.widget.Toast.LENGTH_SHORT,
                        ).show()
                    },
                    onShareLogs = {
                        val report = GubCamLogger.buildReport()
                        val send = Intent(Intent.ACTION_SEND).apply {
                            type = "text/plain"
                            putExtra(Intent.EXTRA_SUBJECT, "GubCam Android Log")
                            putExtra(Intent.EXTRA_TEXT, report)
                        }
                        try {
                            startActivity(Intent.createChooser(send, currentStrings().actionShareLogs))
                        } catch (t: Throwable) {
                            GubCamLogger.e("MainActivity", "Failed to share logs", t)
                        }
                    },
                )
            }
        }
        handleIncomingIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleIncomingIntent(intent)
    }

    private fun handleIncomingIntent(intent: Intent?) {
        intent ?: return
        val hasAction = intent.action == ACTION_USB_CONNECT
        val hasAutoStart = intent.hasExtra(EXTRA_AUTO_START)
        val hasMode = intent.hasExtra(EXTRA_MODE)
        if (!hasAction && !hasAutoStart && !hasMode) return

        val autoStart = intent.getBooleanExtra(EXTRA_AUTO_START, false)
        val modeArg = intent.getStringExtra(EXTRA_MODE)?.lowercase()
        intent.removeExtra(EXTRA_AUTO_START)
        intent.removeExtra(EXTRA_MODE)
        if (hasAction) {
            intent.action = Intent.ACTION_MAIN
        }
        android.util.Log.i(
            "GubCamMain",
            "handleIncomingIntent action=$hasAction autoStart=$autoStart mode=$modeArg streaming=${uiState.isStreaming}",
        )
        cancelPendingUsbRestart()

        if (modeArg == "screen_external") {
            if (uiState.isStreaming || uiState.isConnecting) {
                stopStreaming()
            }
            uiState = uiState.copy(
                externalUsbScrcpy = true,
                transport = TransportMode.USB_ADB,
                operatingMode = StreamOperatingMode.SCREEN_MIRROR,
                audioCodec = AudioCodecOption.PCM_48K,
                isConnecting = false,
                isStreaming = false,
                statusText = "Connected",
                errorText = null,
            )
            prefs.edit().putString("transport", TransportMode.USB_ADB.name).apply()
            return
        }

        val targetMode = when (modeArg) {
            "audio" -> StreamOperatingMode.AUDIO_ONLY
            "camera" -> StreamOperatingMode.CAMERA_AUDIO
            else -> if (uiState.operatingMode == StreamOperatingMode.SCREEN_MIRROR) {
                StreamOperatingMode.CAMERA_AUDIO
            } else {
                uiState.operatingMode
            }
        }

        val prevTransport = uiState.transport
        val prevMode = uiState.operatingMode
        val liveUsbSwitch = autoStart &&
            uiState.isStreaming &&
            prevTransport == TransportMode.USB_ADB &&
            NativeBridge.isConnected()
        uiState = uiState.copy(
            externalUsbScrcpy = false,
            transport = TransportMode.USB_ADB,
            operatingMode = if (liveUsbSwitch) prevMode else targetMode,
            audioCodec = AudioCodecOption.PCM_48K,
            errorText = null,
        )
        prefs.edit().putString("transport", TransportMode.USB_ADB.name).apply()

        if (autoStart) {
            if (liveUsbSwitch) {
                if (prevMode != targetMode) {
                    applyOperatingMode(targetMode, notifyHost = true)
                }
            } else if (uiState.isStreaming || uiState.isConnecting) {
                stopStreaming()
                val expectedSeq = connectAttemptSeq.get()
                val restartTask = Runnable {
                    pendingUsbRestartRunnable = null
                    if (!isDestroyed && !isFinishing &&
                        connectAttemptSeq.get() == expectedSeq &&
                        !uiState.externalUsbScrcpy
                    ) {
                        startStreaming()
                    }
                }
                pendingUsbRestartRunnable = restartTask
                mainHandler.postDelayed(restartTask, 200L)
            } else {
                startStreaming()
            }
        }
    }

    private fun isUsbDebuggingEnabled(): Boolean = try {
        Settings.Global.getInt(contentResolver, Settings.Global.ADB_ENABLED, 0) == 1
    } catch (_: Throwable) {
        true
    }

    private fun openDeveloperOptions() {
        val devEnabled = try {
            Settings.Global.getInt(
                contentResolver,
                Settings.Global.DEVELOPMENT_SETTINGS_ENABLED,
                0,
            ) == 1
        } catch (_: Throwable) {
            false
        }
        if (devEnabled) {
            try {
                startActivity(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS))
                return
            } catch (_: Throwable) {}
        }
        try {
            uiState = uiState.copy(errorText = currentStrings().hintEnableDevOptions)
            startActivity(Intent(Settings.ACTION_DEVICE_INFO_SETTINGS))
        } catch (_: Throwable) {
            startActivity(Intent(Settings.ACTION_SETTINGS))
        }
    }

    override fun onResume() {
        super.onResume()
        boostRefreshRateTemporarily(650L)
        lanDiscovery?.probeNow()
        val a11y = GubCamAccessibilityService.instance != null
        val adbOn = isUsbDebuggingEnabled()
        if (uiState.accessibilityEnabled != a11y || uiState.usbDebuggingEnabled != adbOn) {
            uiState = uiState.copy(accessibilityEnabled = a11y, usbDebuggingEnabled = adbOn)
        }
        if (uiState.isStreaming && !uiState.qrSheetOpen && uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO) {
            GubCamCameraService.start(applicationContext)
            if (cameraStreamer == null) {
                activatePipelinesForMode(StreamOperatingMode.CAMERA_AUDIO)
            } else {
                cameraStreamer?.ensureAlive()
            }
        } else if (screenProjectionNeedsRestart && !mediaProjectionPromptPending && uiState.isStreaming && uiState.operatingMode == StreamOperatingMode.SCREEN_MIRROR && uiState.transport != TransportMode.USB_ADB) {
            screenProjectionNeedsRestart = false
            val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
            mediaProjectionPromptPending = true
            mediaProjectionLauncher.launch(mpm.createScreenCaptureIntent())
        }
    }

    private fun loadSavedPreferences() {
        val savedIp = prefs.getString("hostIp", "") ?: ""
        val savedPort = prefs.getString("hostPort", DEFAULT_PORT.toString()) ?: DEFAULT_PORT.toString()
        val savedTransport = prefs.getString("transport", TransportMode.WIFI_TCP.name)
            ?.let { name -> TransportMode.entries.firstOrNull { it.name == name } }
            ?: TransportMode.WIFI_TCP
        val savedLang = prefs.getString("lang", AppLanguage.SYSTEM.name)
            ?.let { name -> AppLanguage.entries.firstOrNull { it.name == name } }
            ?: AppLanguage.SYSTEM
        val savedTheme = prefs.getString("theme", ThemePreference.SYSTEM.name)
            ?.let { name -> ThemePreference.entries.firstOrNull { it.name == name } }
            ?: ThemePreference.SYSTEM
        val savedCamId = prefs.getString("cameraId", "0") ?: "0"
        val savedW = prefs.getInt("videoWidth", 1280)
        val savedH = prefs.getInt("videoHeight", 720)
        val savedFps = prefs.getInt("videoFps", 30)
        preferredVideoWidth = prefs.getInt("prefVideoWidth", savedW)
        preferredVideoHeight = prefs.getInt("prefVideoHeight", savedH)
        preferredVideoFps = prefs.getInt("prefVideoFps", savedFps)
        val savedBr = prefs.getInt("videoBitrateKbps", 0)
        val savedHevc = prefs.getBoolean("useHevc", false)
        val savedTelemetry = prefs.getBoolean("showTelemetry", true)
        val autoAudioCodec = if (savedTransport == TransportMode.USB_ADB) {
            AudioCodecOption.PCM_48K
        } else {
            AudioCodecOption.OPUS_10MS
        }

        uiState = uiState.copy(
            hostIp = savedIp,
            hostPort = savedPort,
            transport = savedTransport,
            audioCodec = autoAudioCodec,
            language = savedLang,
            themePreference = savedTheme,
            activeCameraId = savedCamId,
            videoWidth = savedW,
            videoHeight = savedH,
            videoFps = savedFps,
            videoBitrateKbps = savedBr,
            useHevc = savedHevc,
            showTelemetry = savedTelemetry,
        )
    }

    private fun ensureCameraStreamerObject(): CameraVideoStreamer {
        cameraStreamer?.let { return it }
        val streamer = CameraVideoStreamer(
            context = applicationContext,
            width = uiState.videoWidth,
            height = uiState.videoHeight,
            fps = uiState.videoFps,
            bitrateBps = if (uiState.videoBitrateKbps <= 0) 0 else uiState.videoBitrateKbps * 1000,
            useHevc = uiState.useHevc,
            initialCameraId = uiState.activeCameraId,
            onStats = { stats ->
                lastMeasuredFpsX10 = (stats.measuredFps * 10f).toInt().coerceIn(0, 65535)
                lastBitrateKbps = stats.bitrateKbps.coerceAtLeast(0)
                runOnUiThread {
                    if (uiState.isStreaming && uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO) {
                        liveStreamStats = stats
                        val label = when {
                            stats.connected -> "Connected"
                            uiState.transport == TransportMode.USB_ADB -> "Waiting for USB host..."
                            !userStopped.get() -> "Reconnecting..."
                            else -> "Disconnected"
                        }
                        val err = uiState.errorText
                        val clearErr = stats.framesSent > 0L && stats.measuredFps > 0f &&
                            err != null && (err.startsWith("Camera") || err.startsWith("Failed to open camera"))
                        if (uiState.statusText != label || clearErr) {
                            uiState = uiState.copy(
                                statusText = label,
                                errorText = if (clearErr) null else err,
                            )
                        }
                    }
                }
            },
            onError = { message ->
                runOnUiThread {
                    uiState = uiState.copy(errorText = message)
                }
            },
            onRecovered = {
                runOnUiThread {
                    if (uiState.errorText != null) {
                        uiState = uiState.copy(errorText = null)
                    }
                }
            },
            onPreviewBufferSizeChanged = { bw, bh ->
                runOnUiThread {
                    if (uiState.previewBufWidth != bw || uiState.previewBufHeight != bh) {
                        uiState = uiState.copy(previewBufWidth = bw, previewBufHeight = bh)
                    }
                }
            },
            onStateChanged = { camId, w, h, fps, hevc, brKbps, rot, mx, my, zoom, torch, sensorRot, isFront, privacy ->
                runOnUiThread {
                    if (uiState.sensorRotDeg != sensorRot || uiState.isFrontCamera != isFront ||
                        uiState.privacyShield != privacy || uiState.videoFps != fps ||
                        uiState.useHevc != hevc || uiState.torchEnabled != torch
                    ) {
                        uiState = uiState.copy(
                            videoFps = fps,
                            useHevc = hevc,
                            torchEnabled = torch,
                            sensorRotDeg = sensorRot,
                            isFrontCamera = isFront,
                            privacyShield = privacy,
                        )
                    }
                }
                ioExecutor.execute {
                    try {
                        if (NativeBridge.isConnected()) {
                            NativeBridge.sendCameraStateSync(
                                camId, w, h, fps, hevc, brKbps, rot, mx, my, zoom, torch,
                                sensorRot, isFront, privacy,
                            )
                        }
                    } catch (_: Throwable) {}
                }
            },
        )
        streamer.setOrientationAndMirror(uiState.rotationDeg, uiState.mirrorX, uiState.mirrorY, emitSync = false)
        streamer.setPrivacyShield(uiState.privacyShield, emitSync = false)
        cameraStreamer = streamer
        return streamer
    }

    private fun pushCapabilitiesAndStateSync() {
        val caps = uiState.cameraCaps ?: return
        val s = uiState
        val zoom = cameraStreamer?.currentZoomRatio ?: 1.0f
        val sensorRot = cameraStreamer?.sensorRotDeg ?: s.sensorRotDeg
        val isFront = cameraStreamer?.isFrontCamera ?: s.isFrontCamera
        val privacy = cameraStreamer?.privacyShield ?: s.privacyShield
        ioExecutor.execute {
            try {
                NativeBridge.sendCameraCapabilities(caps.encodeSpec())
                NativeBridge.sendCameraStateSync(
                    s.activeCameraId,
                    s.videoWidth,
                    s.videoHeight,
                    s.videoFps,
                    s.useHevc,
                    s.videoBitrateKbps,
                    s.rotationDeg,
                    s.mirrorX,
                    s.mirrorY,
                    zoom,
                    s.torchEnabled,
                    sensorRot,
                    isFront,
                    privacy,
                )
            } catch (_: Throwable) {}
        }
    }

    private fun switchLensToNext() {
        val lenses = uiState.cameraCaps?.lenses ?: return
        if (lenses.size < 2) return
        val idx = lenses.indexOfFirst { it.cameraId == uiState.activeCameraId }.coerceAtLeast(0)
        val next = lenses[(idx + 1) % lenses.size]
        selectCameraById(next.cameraId)
    }

    private fun clampFormatForLens(
        camId: String,
        reqW: Int,
        reqH: Int,
        reqFps: Int,
        useHevc: Boolean = uiState.useHevc,
    ): Triple<Int, Int, Int> {
        val lens = uiState.cameraCaps?.lenses?.firstOrNull { it.cameraId == camId }
            ?: return Triple(reqW, reqH, reqFps)
        val reqArea = reqW.toLong() * reqH.toLong()
        val chosenRes = if (lens.resolutions.isNotEmpty()) {
            lens.resolutions.firstOrNull { it.first == reqW && it.second == reqH }
                ?: lens.resolutions
                    .filter { it.first.toLong() * it.second.toLong() <= reqArea }
                    .maxByOrNull { it.first.toLong() * it.second.toLong() }
                ?: lens.resolutions.minByOrNull { it.first.toLong() * it.second.toLong() }
        } else {
            null
        }
        val resW = chosenRes?.first ?: reqW
        val resH = chosenRes?.second ?: reqH
        var chosenFps = if (lens.fpsOptions.isNotEmpty()) {
            if (lens.fpsOptions.contains(reqFps)) {
                reqFps
            } else {
                lens.fpsOptions.filter { it <= reqFps }.maxOrNull()
                    ?: lens.fpsOptions.minOrNull()
                    ?: reqFps
            }
        } else {
            reqFps
        }
        if (chosenFps >= 50 && !CameraCapabilitiesHelper.encoderSupportsFormat(resW, resH, chosenFps, useHevc)) {
            chosenFps = lens.fpsOptions.filter { it <= 30 }.maxOrNull() ?: 30
        }
        return Triple(resW, resH, chosenFps)
    }

    private fun selectCameraById(camId: String) {
        val (clampedW, clampedH, clampedFps) = clampFormatForLens(
            camId,
            preferredVideoWidth,
            preferredVideoHeight,
            preferredVideoFps,
        )
        android.util.Log.i(
            "GubCamMain",
            "selectCameraById($camId) pref=${preferredVideoWidth}x${preferredVideoHeight}@$preferredVideoFps -> active=${clampedW}x${clampedH}@$clampedFps",
        )
        uiState = uiState.copy(
            activeCameraId = camId,
            videoWidth = clampedW,
            videoHeight = clampedH,
            videoFps = clampedFps,
            previewBufWidth = 0,
            previewBufHeight = 0,
        )
        // Persist cameraId and active fallback without overwriting preferredVideoWidth/Height/Fps.
        prefs.edit()
            .putString("cameraId", camId)
            .putInt("videoWidth", clampedW)
            .putInt("videoHeight", clampedH)
            .putInt("videoFps", clampedFps)
            .apply()
        cameraStreamer?.switchLensWithFormat(camId, clampedW, clampedH, clampedFps)
    }

    private fun applyVideoFormat(w: Int, h: Int, fps: Int, brKbps: Int, hevc: Boolean) {
        val resChanged = w != uiState.videoWidth || h != uiState.videoHeight
        val fpsChanged = fps != uiState.videoFps
        if (resChanged) {
            preferredVideoWidth = w
            preferredVideoHeight = h
        }
        if (fpsChanged) {
            preferredVideoFps = fps
        }
        val (clampedW, clampedH, clampedFps) = clampFormatForLens(
            uiState.activeCameraId,
            w,
            h,
            fps,
            hevc,
        )
        uiState = uiState.copy(
            videoWidth = clampedW,
            videoHeight = clampedH,
            videoFps = clampedFps,
            videoBitrateKbps = brKbps,
            useHevc = hevc,
            previewBufWidth = 0,
            previewBufHeight = 0,
        )
        prefs.edit()
            .putInt("videoWidth", clampedW)
            .putInt("videoHeight", clampedH)
            .putInt("videoFps", clampedFps)
            .putInt("prefVideoWidth", preferredVideoWidth)
            .putInt("prefVideoHeight", preferredVideoHeight)
            .putInt("prefVideoFps", preferredVideoFps)
            .putInt("videoBitrateKbps", brKbps)
            .putBoolean("useHevc", hevc)
            .apply()
        cameraStreamer?.reconfigureFormat(clampedW, clampedH, clampedFps, brKbps, hevc)
        if (uiState.operatingMode == StreamOperatingMode.SCREEN_MIRROR) {
            screenStreamer?.setUseHevc(hevc)
        }
    }

    private fun handleQrPairConfig(config: QrPairConfig) {
        if (config.ips.isEmpty()) return
        val firstIp = config.ips.first()
        val wasActive = uiState.isStreaming || uiState.isConnecting
        if (wasActive) {
            stopStreaming()
        }
        pendingPairIps = config.ips
        pendingPairPort = config.port
        pendingPairToken = config.token
        uiState = uiState.copy(
            transport = TransportMode.WIFI_TCP,
            audioCodec = AudioCodecOption.OPUS_10MS,
            hostIp = firstIp,
            hostPort = config.port.toString(),
            qrSheetOpen = false,
            errorText = null,
        )
        prefs.edit()
            .putString("transport", TransportMode.WIFI_TCP.name)
            .putString("hostIp", firstIp)
            .putString("hostPort", config.port.toString())
            .apply()
        cameraStreamer?.resumeAfterQr()
        startStreaming()
    }

    override fun onDestroy() {
        if (usbScrcpyReceiverRegistered) {
            try { unregisterReceiver(usbScrcpyStateReceiver) } catch (_: Throwable) {}
            usbScrcpyReceiverRegistered = false
        }
        lanDiscovery?.stop()
        lanDiscovery = null
        stopControlPoll()
        stopHealthMonitor()
        cancelPendingUsbRestart()
        mainHandler.removeCallbacks(settleRefreshRate60Runnable)
        mainHandler.removeCallbacks(usbScrcpyHandoffTimeoutRunnable)
        mainHandler.removeCallbacks(exitExternalScrcpyTimeoutRunnable)
        detachAudioServiceCallbacks()
        GubCamAccessibilityService.onConnectionChanged = null
        GubCamScreenService.onStopRequested = null
        GubCamScreenService.onForegroundReady = null
        GubCamScreenService.onForegroundFailed = null
        if (isFinishing) {
            stopStreaming()
        } else {
            GubCamCameraService.stop(applicationContext)
            cameraStreamer?.stop()
            cameraStreamer = null
            screenStreamer?.stop()
            screenStreamer = null
            stopService(Intent(this, GubCamScreenService::class.java))
            inProcessAudioStreamer?.stop()
            inProcessAudioStreamer = null
        }
        ioExecutor.shutdownNow()
        super.onDestroy()
    }

    private fun attachAudioServiceCallbacks() {
        GubCamAudioServiceBus.onStats = { audioStats ->
            runOnUiThread {
                if (uiState.isStreaming && uiState.operatingMode == StreamOperatingMode.AUDIO_ONLY) {
                    liveAudioStats = audioStats
                    val label = when {
                        audioStats.connected -> "Connected"
                        uiState.transport == TransportMode.USB_ADB -> "Waiting for USB host..."
                        !userStopped.get() -> "Reconnecting..."
                        else -> "Disconnected"
                    }
                    if (uiState.remoteMuted != audioStats.remoteMuted || uiState.statusText != label) {
                        uiState = uiState.copy(
                            remoteMuted = audioStats.remoteMuted,
                            statusText = label,
                        )
                    }
                }
            }
        }
        GubCamAudioServiceBus.onError = { message ->
            runOnUiThread { uiState = uiState.copy(errorText = message) }
        }
        GubCamAudioServiceBus.onMuteChanged = { muted ->
            runOnUiThread { uiState = uiState.copy(localMuted = muted) }
        }
        GubCamAudioServiceBus.onStoppedFromNotification = {
            runOnUiThread { stopStreaming() }
        }
    }

    private fun detachAudioServiceCallbacks() {
        GubCamAudioServiceBus.onStats = null
        GubCamAudioServiceBus.onError = null
        GubCamAudioServiceBus.onMuteChanged = null
        GubCamAudioServiceBus.onStoppedFromNotification = null
    }

    private fun updateKeepScreenOn(mode: StreamOperatingMode) {
        if (mode == StreamOperatingMode.AUDIO_ONLY) {
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        } else {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    private val scrcpyInputPollRunnable = object : Runnable {
        override fun run() {
            if (!uiState.isStreaming || uiState.operatingMode != StreamOperatingMode.SCREEN_MIRROR) return
            val acc = GubCamAccessibilityService.instance
            if (acc != null) {
                for (i in 0 until 64) {
                    val ev = try { NativeBridge.pollScrcpyEvent() } catch (_: Throwable) { break }
                    if (ev.isEmpty()) break
                    acc.handleScrcpyEvent(ev)
                }
            }
            mainHandler.postDelayed(this, 8L)
        }
    }

    private fun startControlPoll() {
        mainHandler.removeCallbacks(controlPollRunnable)
        mainHandler.postDelayed(controlPollRunnable, CONTROL_POLL_INTERVAL_MS)
        mainHandler.removeCallbacks(scrcpyInputPollRunnable)
        mainHandler.postDelayed(scrcpyInputPollRunnable, 8L)
    }

    private fun stopControlPoll() {
        mainHandler.removeCallbacks(controlPollRunnable)
        mainHandler.removeCallbacks(scrcpyInputPollRunnable)
    }

    private fun startStreaming() {
        val opMode = uiState.operatingMode
        android.util.Log.i("GubCamMain", "startStreaming mode=$opMode transport=${uiState.transport}")
        val hasAudio = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        if (!hasAudio) {
            uiState = uiState.copy(errorText = currentStrings().errMicPermission)
            return
        }

        if (opMode == StreamOperatingMode.CAMERA_AUDIO) {
            val hasCamera = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.CAMERA,
            ) == PackageManager.PERMISSION_GRANTED
            if (!hasCamera) {
                uiState = uiState.copy(errorText = currentStrings().errCameraPermission)
                return
            }
        }

        val transport = uiState.transport
        val port = when {
            pendingPairIps.isNotEmpty() -> pendingPairPort
            transport == TransportMode.USB_ADB -> parsePortOrError(uiState.hostPort) ?: DEFAULT_PORT
            else -> parsePortOrError(uiState.hostPort)
        }
        val candidates = if (pendingPairIps.isNotEmpty()) {
            pendingPairIps.also { pendingPairIps = emptyList() }
        } else {
            listOf(uiState.hostIp.trim())
        }
        if (port == null || (transport == TransportMode.WIFI_TCP && candidates.firstOrNull().isNullOrEmpty())) {
            pendingPairToken = ""
            uiState = uiState.copy(errorText = currentStrings().errInvalidAddress)
            return
        }

        // Pause LAN UDP broadcast discovery while streaming so 3.5s broadcasts/UI updates
        // never contend with live Wi-Fi video or trigger periodic Compose recompositions.
        lanDiscovery?.stop()

        userStopped.set(false)
        capsSentForConn = false
        modeBeforeScreenPrompt = null
        val attemptId = connectAttemptSeq.incrementAndGet()
        val localMutedSnap = uiState.localMuted
        val tokenSnap = pendingPairToken
        val deviceName = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
        uiState = uiState.copy(
            isConnecting = true,
            errorText = null,
            statusText = if (transport == TransportMode.USB_ADB) {
                "Starting USB ADB listener..."
            } else {
                "Connecting to ${candidates.first()}:$port..."
            },
        )

        runIo {
            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                return@runIo
            }
            var connectedIp: String? = null
            val ok = if (transport == TransportMode.USB_ADB) {
                // First try dialing PC listener via `adb reverse tcp:51740 tcp:51740`;
                // if not ready yet, also open `localabstract:gubcam_stream` for `adb forward`.
                if (NativeBridge.connectWifi("127.0.0.1", port, deviceName)) {
                    true
                } else {
                    NativeBridge.startUsbListener(deviceName)
                }
            } else {
                var success = false
                for (ip in candidates) {
                    if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                        break
                    }
                    if (ip.isBlank()) continue
                    if (if (tokenSnap.isNotEmpty()) {
                            NativeBridge.connectWifiWithToken(ip, port, deviceName, tokenSnap)
                        } else {
                            NativeBridge.connectWifi(ip, port, deviceName)
                        }
                    ) {
                        connectedIp = ip
                        success = true
                        break
                    }
                }
                success
            }

            if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                if (ok) {
                    NativeBridge.disconnect()
                }
                return@runIo
            }

            if (!ok) {
                if (transport == TransportMode.WIFI_TCP) {
                    pendingPairToken = ""
                }
                userStopped.set(true)
                runOnUiThread {
                    if (connectAttemptSeq.get() != attemptId) return@runOnUiThread
                    lanDiscovery?.start()
                    uiState = uiState.copy(
                        isConnecting = false,
                        isStreaming = false,
                        statusText = "Disconnected",
                        errorText = if (transport == TransportMode.USB_ADB) {
                            currentStrings().errUsbTunnel
                        } else {
                            currentStrings().errConnectFailed(candidates.joinToString(", "), port)
                        },
                    )
                }
                return@runIo
            }

            if (NativeBridge.isConnected()) {
                NativeBridge.sendOperatingMode(opMode.protocolMode, true)
                NativeBridge.sendMuteState(localMutedSnap)
            }

            runOnUiThread {
                if (connectAttemptSeq.get() != attemptId || userStopped.get()) {
                    return@runOnUiThread
                }
                if (uiState.externalUsbScrcpy) {
                    runIo { NativeBridge.disconnect() }
                    uiState = uiState.copy(isConnecting = false)
                    return@runOnUiThread
                }
                val chosenHost = connectedIp ?: uiState.hostIp
                if (connectedIp != null) {
                    prefs.edit().putString("hostIp", chosenHost).apply()
                }
                uiState = uiState.copy(
                    hostIp = chosenHost,
                    isConnecting = false,
                    isStreaming = true,
                    statusText = if (NativeBridge.isConnected()) {
                        "Connected"
                    } else {
                        "Waiting for USB host..."
                    },
                )
                activatePipelinesForMode(opMode)
                startHealthMonitor()
                startControlPoll()
            }
        }
    }

    private fun activatePipelinesForMode(mode: StreamOperatingMode) {
        updateKeepScreenOn(mode)
        when (mode) {
            StreamOperatingMode.AUDIO_ONLY -> {
                if (mediaProjectionPromptPending) {
                    mediaProjectionPromptPending = false
                    startActivity(
                        Intent(this, MainActivity::class.java).apply {
                            addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                        },
                    )
                }
                GubCamCameraService.stop(applicationContext)
                cameraStreamer?.stop()
                cameraStreamer = null
                screenStreamer?.stop()
                screenStreamer = null
                stopService(Intent(this, GubCamScreenService::class.java))
                inProcessAudioStreamer?.stop()
                inProcessAudioStreamer = null

                // Wait for the USB PC host to connect before opening the microphone/WakeLock
                // so the phone does not hold mic hardware indefinitely while waiting for USB.
                if (uiState.transport == TransportMode.USB_ADB && !NativeBridge.isConnected()) {
                    if (GubCamAudioServiceBus.isRunning.get() || audioServiceStartAttemptedForConn) {
                        GubCamAudioService.stop(applicationContext)
                    }
                    audioServiceStartAttemptedForConn = false
                    liveStreamStats = StreamStats()
                    return
                }

                audioServiceStartAttemptedForConn = true
                GubCamAudioService.start(
                    context = applicationContext,
                    useOpus = uiState.audioCodec.useOpus,
                    source = uiState.micSource,
                    muted = uiState.localMuted,
                )
                liveStreamStats = StreamStats()
            }

            StreamOperatingMode.SCREEN_MIRROR -> {
                GubCamCameraService.stop(applicationContext)
                cameraStreamer?.stop()
                cameraStreamer = null
                inProcessAudioStreamer?.stop()
                inProcessAudioStreamer = null
                if (GubCamAudioServiceBus.isRunning.get() || audioServiceStartAttemptedForConn) {
                    GubCamAudioService.stop(applicationContext)
                }
                audioServiceStartAttemptedForConn = false
                liveAudioStats = AudioStats(
                    connected = liveAudioStats.connected,
                    remoteMuted = liveAudioStats.remoteMuted,
                )
                if (uiState.transport == TransportMode.USB_ADB) {
                    // Never launch MediaProjection in USB ADB mode; PC upgrades to native ADB scrcpy!
                    if (NativeBridge.isConnected()) {
                        ioExecutor.execute {
                            NativeBridge.sendOperatingMode(StreamOperatingMode.SCREEN_MIRROR.protocolMode, true)
                        }
                    }
                    return
                }
                if (screenStreamer == null) {
                    val mpm = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
                    mediaProjectionPromptPending = true
                    mediaProjectionLauncher.launch(mpm.createScreenCaptureIntent())
                } else {
                    mainHandler.removeCallbacks(scrcpyInputPollRunnable)
                    mainHandler.postDelayed(scrcpyInputPollRunnable, 8L)
                }
            }

            StreamOperatingMode.CAMERA_AUDIO -> {
                if (mediaProjectionPromptPending) {
                    mediaProjectionPromptPending = false
                    startActivity(
                        Intent(this, MainActivity::class.java).apply {
                            addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                        },
                    )
                }
                screenStreamer?.stop()
                screenStreamer = null
                stopService(Intent(this, GubCamScreenService::class.java))
                if (GubCamAudioServiceBus.isRunning.get() || audioServiceStartAttemptedForConn) {
                    GubCamAudioService.stop(applicationContext)
                }
                audioServiceStartAttemptedForConn = false

                // Wait for the USB PC host to connect before opening the camera/mic hardware
                // so the UI shows the clean "Waiting for USB" placeholder card like other tabs.
                if (uiState.transport == TransportMode.USB_ADB && !NativeBridge.isConnected()) {
                    return
                }

                // Start camera+mic foreground service so opening Settings never kills the stream!
                GubCamCameraService.start(applicationContext)

                val video = ensureCameraStreamerObject()
                video.setPreviewSurface(currentPreviewSurface, currentPreviewSurfaceTexture)
                video.startEncoding()

                if (inProcessAudioStreamer == null) {
                    val newAudio = AudioMicStreamer(
                        initialSource = uiState.micSource,
                        initialUseOpus = uiState.audioCodec.useOpus,
                        initialMuted = uiState.localMuted,
                        onStats = { audioStats ->
                            runOnUiThread {
                                if (uiState.isStreaming && uiState.operatingMode == StreamOperatingMode.CAMERA_AUDIO) {
                                    liveAudioStats = audioStats
                                    if (uiState.remoteMuted != audioStats.remoteMuted) {
                                        uiState = uiState.copy(remoteMuted = audioStats.remoteMuted)
                                    }
                                }
                            }
                        },
                        onError = { message ->
                            runOnUiThread { uiState = uiState.copy(errorText = message) }
                        },
                    )
                    inProcessAudioStreamer = newAudio
                    newAudio.start()
                }
            }
        }
    }

    private fun applyOperatingMode(mode: StreamOperatingMode, notifyHost: Boolean): Pair<Boolean, String> {
        if (uiState.operatingMode == mode) return true to ""
        if (uiState.isConnecting) return false to "Busy connecting"
        android.util.Log.i("GubCamMain", "applyOperatingMode ${uiState.operatingMode} -> $mode notifyHost=$notifyHost streaming=${uiState.isStreaming} extScrcpy=${uiState.externalUsbScrcpy}")

        if (uiState.externalUsbScrcpy && mode != StreamOperatingMode.SCREEN_MIRROR && notifyHost) {
            uiState = uiState.copy(
                externalUsbScrcpy = false,
                operatingMode = mode,
                statusText = "Waiting for USB host...",
                errorText = null,
            )
            updateKeepScreenOn(mode)
            mainHandler.removeCallbacks(exitExternalScrcpyTimeoutRunnable)
            mainHandler.postDelayed(exitExternalScrcpyTimeoutRunnable, 5000L)
            sendScrcpyControlByte(if (mode == StreamOperatingMode.AUDIO_ONLY) 'A' else 'C')
            return true to ""
        }

        if (uiState.isStreaming && mode == StreamOperatingMode.CAMERA_AUDIO) {
            val hasCamera = ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.CAMERA,
            ) == PackageManager.PERMISSION_GRANTED
            if (!hasCamera) {
                val err = currentStrings().errSwitchCameraPerm
                uiState = uiState.copy(errorText = err)
                return false to err
            }
        }

        val prevMode = uiState.operatingMode
        if (uiState.isStreaming && mode == StreamOperatingMode.SCREEN_MIRROR) {
            modeBeforeScreenPrompt = prevMode
        } else {
            modeBeforeScreenPrompt = null
            if (notifyHost) {
                pendingScreenModeAckReqId?.let { oldId ->
                    pendingScreenModeAckReqId = null
                    runIo { NativeBridge.sendOperatingModeAck(oldId, mode.protocolMode, false, "cancelled") }
                }
            }
        }
        uiState = uiState.copy(operatingMode = mode, errorText = null)
        if (mode == StreamOperatingMode.SCREEN_MIRROR) {
            liveAudioStats = AudioStats(
                connected = liveAudioStats.connected,
                remoteMuted = liveAudioStats.remoteMuted,
            )
        }
        updateKeepScreenOn(mode)

        if (uiState.isStreaming) {
            activatePipelinesForMode(mode)
            if (notifyHost) {
                runIo {
                    NativeBridge.sendOperatingMode(mode.protocolMode, true)
                }
            }
        } else if (mode != StreamOperatingMode.CAMERA_AUDIO) {
            cameraStreamer?.stop()
            cameraStreamer = null
        }
        return true to ""
    }

    private fun applyAudioCodec(codec: AudioCodecOption) {
        uiState = uiState.copy(audioCodec = codec, errorText = null)
        inProcessAudioStreamer?.setUseOpus(codec.useOpus)
        if (GubCamAudioServiceBus.isRunning.get()) {
            GubCamAudioService.setCodec(applicationContext, codec.useOpus)
        }
    }

    private fun applyMicSource(source: AndroidMicSourceOption) {
        uiState = uiState.copy(micSource = source, errorText = null)
        inProcessAudioStreamer?.setMicSource(source)
        if (GubCamAudioServiceBus.isRunning.get()) {
            GubCamAudioService.setSource(applicationContext, source)
        }
    }

    private fun applyMuteState(muted: Boolean) {
        uiState = uiState.copy(localMuted = muted)
        inProcessAudioStreamer?.setLocalMuted(muted)
        if (GubCamAudioServiceBus.isRunning.get()) {
            GubCamAudioService.setMuted(applicationContext, muted)
        } else {
            ioExecutor.execute { NativeBridge.sendMuteState(muted) }
        }
    }

    private fun startHealthMonitor() {
        healthMonitor?.stop()
        val monitor = DeviceHealthMonitor(applicationContext) {
            HealthStreamSnapshot(
                cpuPct = 0,
                fpsX10 = lastMeasuredFpsX10,
                bitrateKbps = lastBitrateKbps,
                droppedFrames = cameraStreamer?.totalDroppedFrames() ?: 0,
            )
        }
        healthMonitor = monitor
        monitor.start()
    }

    private fun stopHealthMonitor() {
        healthMonitor?.stop()
        healthMonitor = null
        lastMeasuredFpsX10 = 0
        lastBitrateKbps = 0
    }

    private fun drainCameraCommands() {
        for (i in 0 until 16) {
            val cmd = try { NativeBridge.pollCameraCommand() } catch (_: Throwable) { break }
            if (cmd.isEmpty()) break
            handleCameraCommand(cmd)
        }
    }

    private fun handleCameraCommand(cmd: String) {
        when {
            cmd.startsWith("LENS:") -> {
                val id = cmd.removePrefix("LENS:")
                selectCameraById(id)
            }
            cmd.startsWith("ZOOM:") -> {
                cmd.removePrefix("ZOOM:").toFloatOrNull()?.let { cameraStreamer?.setZoom(it) }
            }
            cmd.startsWith("TORCH:") -> {
                val parts = cmd.split(':')
                val enabled = parts.getOrNull(1) == "1"
                val strength = parts.getOrNull(2)?.toIntOrNull()?.takeIf { it > 0 }
                uiState = uiState.copy(torchEnabled = enabled)
                cameraStreamer?.setTorch(enabled, strength)
            }
            cmd.startsWith("FOCUS_TAP:") -> {
                val parts = cmd.split(':')
                val nx = parts.getOrNull(1)?.toFloatOrNull() ?: return
                val ny = parts.getOrNull(2)?.toFloatOrNull() ?: return
                val lock = parts.getOrNull(3) == "1"
                cameraStreamer?.setTapToFocus(nx, ny, lock, isRemoteCanonical = true)
            }
            cmd == "FOCUS_AUTO" -> cameraStreamer?.setFocusMode(auto = true, diopters = 0f)
            cmd.startsWith("FOCUS_MANUAL:") -> {
                cmd.removePrefix("FOCUS_MANUAL:").toFloatOrNull()?.let {
                    cameraStreamer?.setFocusMode(auto = false, diopters = it)
                }
            }
            cmd.startsWith("EV:") -> {
                cmd.removePrefix("EV:").toFloatOrNull()?.let { cameraStreamer?.setExposure(it) }
            }
            cmd.startsWith("ROT:") -> {
                val parts = cmd.split(':')
                val rot = parts.getOrNull(1)?.toIntOrNull() ?: 0
                val mx = parts.getOrNull(3) == "1"
                val my = parts.getOrNull(4) == "1"
                uiState = uiState.copy(rotationDeg = rot, mirrorX = mx, mirrorY = my)
                cameraStreamer?.setOrientationAndMirror(rot, mx, my, emitSync = false)
            }
            cmd.startsWith("FORMAT:") -> {
                val parts = cmd.split(':')
                val w = parts.getOrNull(1)?.toIntOrNull() ?: uiState.videoWidth
                val h = parts.getOrNull(2)?.toIntOrNull() ?: uiState.videoHeight
                val f = parts.getOrNull(3)?.toIntOrNull() ?: uiState.videoFps
                val br = parts.getOrNull(4)?.toIntOrNull() ?: uiState.videoBitrateKbps
                val hevc = parts.getOrNull(5)?.toIntOrNull() == 2 &&
                    (uiState.cameraCaps?.supportsHevc != false)
                applyVideoFormat(w, h, f, br, hevc)
            }
            cmd == "PRIVACY:1" -> {
                uiState = uiState.copy(privacyShield = true)
                cameraStreamer?.setPrivacyShield(true, emitSync = false)
            }
            cmd == "PRIVACY:0" -> {
                uiState = uiState.copy(privacyShield = false)
                cameraStreamer?.setPrivacyShield(false, emitSync = false)
            }
            cmd == "OLED:1" -> uiState = uiState.copy(oledBlackoutActive = true)
            cmd == "OLED:0" -> uiState = uiState.copy(oledBlackoutActive = false)
            cmd == "DISCONNECT" -> stopStreaming()
        }
    }

    private fun drainScrcpyAndClipboard() {
        val acc = GubCamAccessibilityService.instance
        for (i in 0 until 32) {
            val ev = try { NativeBridge.pollScrcpyEvent() } catch (_: Throwable) { break }
            if (ev.isEmpty()) break
            acc?.handleScrcpyEvent(ev)
        }

        val remoteClip = try { NativeBridge.takeRemoteClipboardText() } catch (_: Throwable) { "" }
        if (remoteClip.isNotEmpty()) {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("gubcam", remoteClip))
            lastClipboardText = remoteClip
        }
    }

    private fun stopStreaming() {
        android.util.Log.i("GubCamMain", "stopStreaming prevMode=${uiState.operatingMode}")
        cancelPendingUsbRestart()
        pendingPairToken = ""
        pendingPairIps = emptyList()
        connectAttemptSeq.incrementAndGet()
        mediaProjectionPromptPending = false
        screenProjectionNeedsRestart = false
        modeBeforeScreenPrompt = null
        pendingScreenModeAckReqId = null
        usbScrcpyHandoffPending = false
        mainHandler.removeCallbacks(usbScrcpyHandoffTimeoutRunnable)
        mainHandler.removeCallbacks(exitExternalScrcpyTimeoutRunnable)
        userStopped.set(true)
        reconnecting.set(false)
        capsSentForConn = false
        stopControlPoll()
        stopHealthMonitor()
        GubCamAccessibilityService.instance?.cancelActiveTouch()
        lanDiscovery?.start()
        GubCamScreenService.onForegroundReady = null
        GubCamScreenService.onForegroundFailed = null
        // Disconnect socket FIRST so any blocked native TX threads abort immediately
        // before we join & release MediaCodec / AudioRecord (prevents UAF & stalls).
        try {
            NativeBridge.disconnect()
        } catch (_: Throwable) {}
        GubCamCameraService.stop(applicationContext)
        // Always release camera hardware when stream stops so preview stays off while idle.
        cameraStreamer?.stop()
        cameraStreamer = null
        screenStreamer?.stop()
        screenStreamer = null
        stopService(Intent(this, GubCamScreenService::class.java))
        inProcessAudioStreamer?.stop()
        inProcessAudioStreamer = null
        if (GubCamAudioServiceBus.isRunning.get() || audioServiceStartAttemptedForConn) {
            GubCamAudioService.stop(applicationContext)
        }
        audioServiceStartAttemptedForConn = false
        liveStreamStats = StreamStats()
        liveAudioStats = AudioStats(
            localMuted = uiState.localMuted,
            useOpus = uiState.audioCodec.useOpus,
            activeSourceLabel = uiState.micSource.label,
        )
        uiState = uiState.copy(
            isConnecting = false,
            isStreaming = false,
            remoteMuted = false,
            torchEnabled = false,
            statusText = if (uiState.externalUsbScrcpy) "Connected" else "Disconnected",
        )
    }

    companion object {
        const val ACTION_USB_CONNECT = "com.gubcam.app.ACTION_USB_CONNECT"
        const val EXTRA_AUTO_START = "auto_start"
        const val EXTRA_MODE = "mode"
        private const val DEFAULT_PORT = 51740
        private const val CONTROL_POLL_INTERVAL_MS = 200L
    }
}
