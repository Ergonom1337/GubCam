package com.gubcam.app.ui

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.Matrix
import android.graphics.Outline
import android.graphics.SurfaceTexture
import android.os.Build
import android.os.SystemClock
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.TextureView
import android.view.View
import android.view.ViewOutlineProvider
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.SharedTransitionLayout
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.animateContentSize
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.scaleIn
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.RotateRight
import androidx.compose.material.icons.automirrored.rounded.ScreenShare
import androidx.compose.material.icons.rounded.ArrowDropDown
import androidx.compose.material.icons.rounded.Bedtime
import androidx.compose.material.icons.rounded.Computer
import androidx.compose.material.icons.rounded.ErrorOutline
import androidx.compose.material.icons.rounded.FlashOff
import androidx.compose.material.icons.rounded.FlashOn
import androidx.compose.material.icons.rounded.Flip
import androidx.compose.material.icons.rounded.Mic
import androidx.compose.material.icons.rounded.MicOff
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.material.icons.rounded.Usb
import androidx.compose.material.icons.rounded.Videocam
import androidx.compose.material.icons.rounded.VideocamOff
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledTonalIconButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import com.gubcam.app.AndroidMicSourceOption
import com.gubcam.app.AudioCodecOption
import com.gubcam.app.AudioStats
import com.gubcam.app.CameraCapabilitiesHelper
import com.gubcam.app.DiscoveredHost
import com.gubcam.app.GubCamAccessibilityService
import com.gubcam.app.R
import com.gubcam.app.StreamOperatingMode
import com.gubcam.app.StreamStats
import com.gubcam.app.TransportMode
import com.gubcam.app.UiState
import kotlin.math.max
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import com.gubcam.app.ui.m3e.ExpressiveConnectedButtonGroup
import com.gubcam.app.ui.m3e.ExpressiveContainedLoadingIndicator
import com.gubcam.app.ui.m3e.GubCamMaterialShapes
import com.gubcam.app.ui.m3e.RoundedPolygonShape
import com.gubcam.app.ui.theme.GubCamExpressiveMotionScheme
import com.gubcam.app.ui.theme.ThemePreference

@Composable
internal fun GubCamExpressiveScreen(
    state: UiState,
    streamStatsProvider: () -> StreamStats,
    audioStatsProvider: () -> AudioStats,
    onLanguageChange: (AppLanguage) -> Unit,
    onThemePreferenceChange: (ThemePreference) -> Unit,
    onToggleShowTelemetry: (Boolean) -> Unit,
    onTransportChange: (TransportMode) -> Unit,
    onOperatingModeChange: (StreamOperatingMode) -> Unit,
    onMicSourceChange: (AndroidMicSourceOption) -> Unit,
    onToggleMute: () -> Unit,
    onHostIpChange: (String) -> Unit,
    onHostPortChange: (String) -> Unit,
    onSelectDiscoveredHost: (DiscoveredHost) -> Unit,
    onToggleStream: () -> Unit,
    onOpenSettingsSheet: () -> Unit,
    onDismissSettingsSheet: () -> Unit,
    onOpenQrSheet: () -> Unit,
    onDismissQrSheet: () -> Unit,
    onPairConfig: (QrPairConfig) -> Unit,
    onSetOledBlackout: (Boolean) -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
    onOpenDeveloperOptions: () -> Unit,
    onPermissionError: (String) -> Unit,
    onPreviewSurfaceChanged: (Surface?, SurfaceTexture?) -> Unit,
    onSelectCameraId: (String) -> Unit,
    onSelectVideoFormat: (width: Int, height: Int, fps: Int, bitrateKbps: Int, useHevc: Boolean) -> Unit,
    onRotateQuick: () -> Unit,
    onToggleMirrorX: () -> Unit,
    onToggleTorch: () -> Unit,
    onTogglePrivacy: () -> Unit,
    onTapToFocus: (Float, Float) -> Unit,
    onCopyLogs: () -> Unit,
    onShareLogs: () -> Unit,
) {
    val strings = remember(state.language) { resolveGubCamStrings(state.language) }
    var pendingActionAfterPermissions by remember { mutableStateOf<(() -> Unit)?>(null) }
    var showInlineAddress by remember { mutableStateOf(state.hostIp.isBlank()) }
    val context = LocalContext.current

    // Auto-expand inline IP editor whenever an error occurs or host IP is empty in Wi-Fi mode.
    LaunchedEffect(state.errorText, state.hostIp, state.transport) {
        if (state.transport == TransportMode.WIFI_TCP && (state.hostIp.isBlank() || state.errorText != null)) {
            showInlineAddress = true
        }
    }

    val hasCameraPerm = ContextCompat.checkSelfPermission(
        context,
        Manifest.permission.CAMERA,
    ) == PackageManager.PERMISSION_GRANTED

    val permissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestMultiplePermissions(),
    ) { results ->
        val action = pendingActionAfterPermissions ?: return@rememberLauncherForActivityResult
        pendingActionAfterPermissions = null

        val hasAudio = results[Manifest.permission.RECORD_AUDIO]
            ?: (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED)
        val needsCamera = state.operatingMode == StreamOperatingMode.CAMERA_AUDIO
        val hasCamera = !needsCamera || (
            results[Manifest.permission.CAMERA]
                ?: (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED)
            )

        if (hasAudio && hasCamera) {
            action()
        } else if (!hasAudio) {
            onPermissionError(strings.errMicPermission)
        } else {
            onPermissionError(strings.errCameraPermission)
        }
    }

    fun runWithPermissions(action: () -> Unit) {
        val needed = mutableListOf<String>()
        if (ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.RECORD_AUDIO,
            ) != PackageManager.PERMISSION_GRANTED
        ) {
            needed += Manifest.permission.RECORD_AUDIO
        }
        if (state.operatingMode == StreamOperatingMode.CAMERA_AUDIO &&
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.CAMERA,
            ) != PackageManager.PERMISSION_GRANTED
        ) {
            needed += Manifest.permission.CAMERA
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) != PackageManager.PERMISSION_GRANTED
        ) {
            needed += Manifest.permission.POST_NOTIFICATIONS
        }

        if (needed.isEmpty()) {
            action()
        } else {
            pendingActionAfterPermissions = action
            permissionLauncher.launch(needed.toTypedArray())
        }
    }

    fun handlePrimaryStreamToggle() {
        if (state.isStreaming || state.isConnecting || state.externalUsbScrcpy) {
            onToggleStream()
        } else {
            runWithPermissions(onToggleStream)
        }
    }

    val effectiveMuted = state.localMuted || state.remoteMuted
    val effectiveStreaming = state.isStreaming || state.externalUsbScrcpy
    val micActive = state.isStreaming && state.operatingMode != StreamOperatingMode.SCREEN_MIRROR
    val waitingForConnection = !state.externalUsbScrcpy && (
        state.isConnecting ||
            state.statusText.startsWith("Waiting for USB") ||
            state.statusText.startsWith("Starting USB") ||
            state.statusText.startsWith("Reconnecting")
        )
    val isLiveConnected = (state.isStreaming && state.statusText == "Connected") || state.externalUsbScrcpy

    Surface(
        modifier = Modifier.fillMaxSize(),
        color = MaterialTheme.colorScheme.background,
    ) {
        Box(modifier = Modifier.fillMaxSize()) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .safeDrawingPadding()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 18.dp, vertical = 10.dp)
                    .animateContentSize(
                        animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
                    ),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                // Clean 1-row header: Brand emblem + "GubCam" + QR & Settings icons
                TopAppHeader(
                    strings = strings,
                    onOpenQrSheet = onOpenQrSheet,
                    onOpenSettingsSheet = onOpenSettingsSheet,
                )

                // Hero stage + Screen banner with smooth directional horizontal slide between modes
                AnimatedContent(
                    targetState = state.operatingMode,
                    transitionSpec = {
                        val forward = targetState.ordinal >= initialState.ordinal
                        val enter = slideInHorizontally(
                            animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
                        ) { fullW -> if (forward) fullW / 3 else -fullW / 3 } +
                            fadeIn(GubCamExpressiveMotionScheme.defaultEffectsSpec())
                        val exit = slideOutHorizontally(
                            animationSpec = GubCamExpressiveMotionScheme.fastSpatialSpec(),
                        ) { fullW -> if (forward) -fullW / 3 else fullW / 3 } +
                            fadeOut(GubCamExpressiveMotionScheme.fastEffectsSpec())
                        enter togetherWith exit
                    },
                    label = "mode_stage_slide",
                ) { targetMode ->
                    Column(
                        modifier = Modifier.fillMaxWidth(),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        if (isLiveConnected && targetMode == StreamOperatingMode.CAMERA_AUDIO && hasCameraPerm) {
                            LiveCameraPreviewCard(
                                state = state,
                                streamStatsProvider = streamStatsProvider,
                                strings = strings,
                                isLiveConnected = isLiveConnected,
                                waitingForConnection = waitingForConnection,
                                onPreviewSurfaceChanged = onPreviewSurfaceChanged,
                                onSelectCameraId = onSelectCameraId,
                                onSelectVideoFormat = onSelectVideoFormat,
                                onRotate = onRotateQuick,
                                onToggleMirrorX = onToggleMirrorX,
                                onToggleTorch = onToggleTorch,
                                onTogglePrivacy = onTogglePrivacy,
                                onTapToFocus = onTapToFocus,
                                onEnterBlackout = { onSetOledBlackout(true) },
                            )
                        } else {
                            HeroStatusCard(
                                mode = targetMode,
                                state = state,
                                streamStatsProvider = streamStatsProvider,
                                strings = strings,
                                isLiveConnected = isLiveConnected,
                                waitingForConnection = waitingForConnection,
                            )
                        }

                        // Helpful Accessibility banner ONLY in Wi-Fi Screen mode when service is off
                        if (targetMode == StreamOperatingMode.SCREEN_MIRROR &&
                            state.transport != TransportMode.USB_ADB &&
                            !state.accessibilityEnabled
                        ) {
                            Surface(
                                modifier = Modifier.fillMaxWidth(),
                                shape = RoundedCornerShape(20.dp),
                                color = MaterialTheme.colorScheme.secondaryContainer,
                                contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                            ) {
                                Column(
                                    modifier = Modifier.padding(14.dp),
                                    verticalArrangement = Arrangement.spacedBy(8.dp),
                                ) {
                                    Text(
                                        text = strings.screenA11yBannerTitle,
                                        style = MaterialTheme.typography.titleSmall,
                                        fontWeight = FontWeight.Bold,
                                    )
                                    Text(
                                        text = strings.screenA11yBannerBody,
                                        style = MaterialTheme.typography.bodySmall,
                                    )
                                    TextButton(
                                        onClick = onOpenAccessibilitySettings,
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                                    ) {
                                        Text(strings.actionOpenAccessibility)
                                    }
                                }
                            }
                        }
                    }
                }

                // Helpful USB Debugging banner when USB ADB is selected and ADB is turned off
                if (state.transport == TransportMode.USB_ADB &&
                    !state.usbDebuggingEnabled &&
                    !effectiveStreaming
                ) {
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(20.dp),
                        color = MaterialTheme.colorScheme.secondaryContainer,
                        contentColor = MaterialTheme.colorScheme.onSecondaryContainer,
                    ) {
                        Column(
                            modifier = Modifier.padding(14.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = strings.usbDebugBannerTitle,
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                            )
                            Text(
                                text = strings.usbDebugBannerBody,
                                style = MaterialTheme.typography.bodySmall,
                            )
                            TextButton(
                                onClick = onOpenDeveloperOptions,
                                contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp),
                            ) {
                                Text(strings.actionOpenDevOptions)
                            }
                        }
                    }
                }

                // Inline Connection & Auto-Discovery Card (hidden while streaming to maximize space)
                if (!effectiveStreaming) {
                    InlineConnectionBar(
                        state = state,
                        strings = strings,
                        expanded = showInlineAddress,
                        onToggleExpand = { showInlineAddress = !showInlineAddress },
                        onTransportChange = onTransportChange,
                        onHostIpChange = onHostIpChange,
                        onHostPortChange = onHostPortChange,
                        onSelectDiscoveredHost = { host ->
                            showInlineAddress = false
                            onSelectDiscoveredHost(host)
                        },
                    )
                }

                // Compact Audio VU-Meter bar (isolated recomposition scope so 20 Hz VU updates
                // never recompose GubCamExpressiveScreen or LiveCameraPreviewCard)
                CalmAudioVuBar(
                    strings = strings,
                    peakDbfsProvider = { if (micActive) audioStatsProvider().peakDbfs else -96f },
                    isStreaming = micActive,
                    localMuted = state.localMuted,
                    remoteMuted = state.remoteMuted,
                )

                // Inline error feedback banner
                AnimatedVisibility(
                    visible = state.errorText != null,
                    enter = fadeIn(GubCamExpressiveMotionScheme.defaultEffectsSpec()),
                    exit = fadeOut(GubCamExpressiveMotionScheme.fastEffectsSpec()),
                ) {
                    val err = state.errorText ?: return@AnimatedVisibility
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(18.dp),
                        color = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    ) {
                        Row(
                            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                imageVector = Icons.Rounded.ErrorOutline,
                                contentDescription = null,
                                modifier = Modifier.size(20.dp),
                            )
                            Text(
                                text = err,
                                style = MaterialTheme.typography.bodySmall,
                            )
                        }
                    }
                }

                // Prominent Start / Stop pill button + quick mute circle button
                PrimaryActionRow(
                    strings = strings,
                    isStreaming = effectiveStreaming,
                    isConnecting = state.isConnecting,
                    effectiveMuted = effectiveMuted,
                    onToggleStream = ::handlePrimaryStreamToggle,
                    onToggleMute = onToggleMute,
                )

                // Bottom clearance above the floating mode navigation bar
                Spacer(modifier = Modifier.height(86.dp))
            }

            // Sleek Floating Bottom Navigation Bar: ONLY [Камера | Звук | Экран]
            Surface(
                modifier = Modifier
                    .align(Alignment.BottomCenter)
                    .safeDrawingPadding()
                    .padding(horizontal = 24.dp, vertical = 14.dp),
                shape = CircleShape,
                color = MaterialTheme.colorScheme.surfaceContainerHigh,
                tonalElevation = 6.dp,
                shadowElevation = 8.dp,
            ) {
                Box(modifier = Modifier.padding(4.dp)) {
                    ExpressiveConnectedButtonGroup(
                        items = StreamOperatingMode.entries,
                        selected = state.operatingMode,
                        onSelect = onOperatingModeChange,
                        label = strings::modeShortLabel,
                        icon = { mode ->
                            when (mode) {
                                StreamOperatingMode.CAMERA_AUDIO -> Icons.Rounded.Videocam
                                StreamOperatingMode.AUDIO_ONLY -> Icons.Rounded.Mic
                                StreamOperatingMode.SCREEN_MIRROR -> Icons.AutoMirrored.Rounded.ScreenShare
                            }
                        },
                    )
                }
            }

            // Settings modal bottom sheet
            if (state.settingsSheetOpen) {
                SettingsSheet(
                    state = state,
                    strings = strings,
                    onDismiss = onDismissSettingsSheet,
                    onLanguageChange = onLanguageChange,
                    onThemePreferenceChange = onThemePreferenceChange,
                    onToggleShowTelemetry = onToggleShowTelemetry,
                    onTransportChange = onTransportChange,
                    onHostIpChange = onHostIpChange,
                    onHostPortChange = onHostPortChange,
                    onMicSourceChange = onMicSourceChange,
                    onSelectCameraId = onSelectCameraId,
                    onSelectVideoFormat = onSelectVideoFormat,
                    onOpenQrFromSettings = {
                        onDismissSettingsSheet()
                        onOpenQrSheet()
                    },
                    onOpenAccessibilitySettings = onOpenAccessibilitySettings,
                    onCopyLogs = onCopyLogs,
                    onShareLogs = onShareLogs,
                )
            }

            // Real Camera2 + ZXing QR Pairing modal bottom sheet
            if (state.qrSheetOpen) {
                QrPairingSheet(
                    strings = strings,
                    onDismiss = onDismissQrSheet,
                    onPairConfig = { config ->
                        runWithPermissions {
                            onPairConfig(config)
                        }
                    },
                )
            }

            // Full-screen OLED Blackout overlay (preserves streaming pipelines underneath)
            if (state.oledBlackoutActive) {
                OledBlackoutOverlay(
                    strings = strings,
                    modeLabel = strings.modeFullLabel(state.operatingMode),
                    isStreaming = state.isStreaming,
                    muted = effectiveMuted,
                    onWake = { onSetOledBlackout(false) },
                )
            }
        }
    }
}

private fun applySurfaceFrameRate(surface: Surface, fps: Int) {
    val targetHz = if (fps >= 50) 60f else 30f
    try {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            surface.setFrameRate(
                targetHz,
                Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS,
            )
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            surface.setFrameRate(targetHz, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
        }
    } catch (_: Throwable) {}
}

private data class PreviewTransformParams(
    val width: Int,
    val height: Int,
    val sensorRotDeg: Int,
    val rotationDeg: Int,
    val mirrorX: Boolean,
    val mirrorY: Boolean,
)

@Composable
private fun CameraTelemetryPill(
    statusBadgeText: String,
    badgeBg: Color,
    isLiveConnected: Boolean,
    videoWidth: Int,
    videoHeight: Int,
    streamStatsProvider: () -> StreamStats,
) {
    val streamStats = streamStatsProvider()
    Surface(
        shape = CircleShape,
        color = badgeBg,
    ) {
        val brText = if (streamStats.bitrateKbps > 0) {
            if (streamStats.bitrateKbps >= 1000) {
                " · ${"%.1f".format(streamStats.bitrateKbps / 1000f)} Mbps"
            } else {
                " · ${streamStats.bitrateKbps} kbps"
            }
        } else {
            ""
        }
        Text(
            text = if (isLiveConnected) {
                "$statusBadgeText · ${videoWidth}×${videoHeight} · ${"%.0f".format(streamStats.measuredFps)} FPS$brText"
            } else {
                statusBadgeText
            },
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 5.dp),
            style = MaterialTheme.typography.labelSmall,
            color = Color.White,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

@Composable
private fun LiveCameraPreviewCard(
    state: UiState,
    streamStatsProvider: () -> StreamStats,
    strings: GubCamStrings,
    isLiveConnected: Boolean,
    waitingForConnection: Boolean,
    onPreviewSurfaceChanged: (Surface?, SurfaceTexture?) -> Unit,
    onSelectCameraId: (String) -> Unit,
    onSelectVideoFormat: (width: Int, height: Int, fps: Int, bitrateKbps: Int, useHevc: Boolean) -> Unit,
    onRotate: () -> Unit,
    onToggleMirrorX: () -> Unit,
    onToggleTorch: () -> Unit,
    onTogglePrivacy: () -> Unit,
    onTapToFocus: (Float, Float) -> Unit,
    onEnterBlackout: () -> Unit,
) {
    var focusTapPoint by remember { mutableStateOf<Offset?>(null) }
    var focusTapNonce by remember { mutableStateOf(0) }
    LaunchedEffect(focusTapNonce) {
        if (focusTapPoint != null) {
            delay(900L)
            focusTapPoint = null
        }
    }
    val activeLens = state.cameraCaps?.lenses?.firstOrNull { it.cameraId == state.activeCameraId }
    val statusBadgeText = resolveDisplayStatus(state, strings)
    val badgeBg = when {
        isLiveConnected -> Color(0xCC1B5E20)
        waitingForConnection -> Color(0xCC4A3B00)
        else -> Color(0xAA1C1B1F)
    }
    val totalRot = ((state.sensorRotDeg + state.rotationDeg) % 360 + 360) % 360
    val swapped = totalRot == 90 || totalRot == 270
    val dispW = (if (swapped) state.videoHeight else state.videoWidth).coerceAtLeast(1)
    val dispH = (if (swapped) state.videoWidth else state.videoHeight).coerceAtLeast(1)
    val targetAspect = (dispW.toFloat() / dispH.toFloat()).coerceIn(0.50f, 2.0f)
    val animatedAspect by animateFloatAsState(
        targetValue = targetAspect,
        animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
        label = "preview_aspect",
    )

    val targetPreviewHeight = when {
        targetAspect < 0.85f -> 292.dp
        targetAspect < 1.15f -> 236.dp
        else -> 196.dp
    }
    val animatedPreviewHeight by animateDpAsState(
        targetValue = targetPreviewHeight,
        animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
        label = "preview_height",
    )

    val (previewBufW, previewBufH) = remember(
        activeLens,
        state.videoWidth,
        state.videoHeight,
        state.previewBufWidth,
        state.previewBufHeight,
    ) {
        if (state.previewBufWidth > 0 && state.previewBufHeight > 0) {
            state.previewBufWidth to state.previewBufHeight
        } else {
            CameraCapabilitiesHelper.choosePreviewBufferSize(activeLens, state.videoWidth, state.videoHeight)
        }
    }
    val latestTransform by rememberUpdatedState(
        PreviewTransformParams(
            width = previewBufW,
            height = previewBufH,
            sensorRotDeg = state.sensorRotDeg,
            rotationDeg = state.rotationDeg,
            mirrorX = state.mirrorX,
            mirrorY = state.mirrorY,
        ),
    )

    val useHardwareSurfaceView = state.rotationDeg == 0 && !state.mirrorX && !state.mirrorY
    var activeBoundSurface by remember { mutableStateOf<Surface?>(null) }

    Column(
        modifier = Modifier.fillMaxWidth(),
        verticalArrangement = Arrangement.spacedBy(8.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        // Optional telemetry pill placed ABOVE the video preview (isolated scope so 1 Hz stats never recompose preview)
        if (state.showTelemetry) {
            CameraTelemetryPill(
                statusBadgeText = statusBadgeText,
                badgeBg = badgeBg,
                isLiveConnected = isLiveConnected,
                videoWidth = state.videoWidth,
                videoHeight = state.videoHeight,
                streamStatsProvider = streamStatsProvider,
            )
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(animatedPreviewHeight),
            contentAlignment = Alignment.Center,
        ) {
            Surface(
                modifier = Modifier
                    .fillMaxHeight()
                    .aspectRatio(animatedAspect, matchHeightConstraintsFirst = true)
                    .widthIn(max = 360.dp)
                    .clip(RoundedCornerShape(24.dp))
                    .pointerInput(state.privacyShield) {
                        if (!state.privacyShield) {
                            detectTapGestures { offset ->
                                val nx = (offset.x / size.width.toFloat().coerceAtLeast(1f)).coerceIn(0f, 1f)
                                val ny = (offset.y / size.height.toFloat().coerceAtLeast(1f)).coerceIn(0f, 1f)
                                focusTapPoint = offset
                                focusTapNonce += 1
                                onTapToFocus(nx, ny)
                            }
                        }
                    },
                shape = RoundedCornerShape(24.dp),
                color = Color(0xFF0B0E13),
            ) {
            Box(modifier = Modifier.fillMaxSize()) {
                if (useHardwareSurfaceView) {
                    val latestFps by rememberUpdatedState(state.videoFps)
                    AndroidView(
                        modifier = Modifier.fillMaxSize(),
                        factory = { ctx ->
                            SurfaceView(ctx).apply {
                                setZOrderOnTop(false)
                                setZOrderMediaOverlay(false)
                                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                    val cornerPx = 24f * ctx.resources.displayMetrics.density
                                    outlineProvider = object : ViewOutlineProvider() {
                                        override fun getOutline(view: View, outline: Outline) {
                                            outline.setRoundRect(0, 0, view.width, view.height, cornerPx)
                                        }
                                    }
                                    clipToOutline = true
                                }
                                val t0 = latestTransform
                                holder.setFixedSize(t0.width, t0.height)
                                tag = Triple(t0.width, t0.height, latestFps)
                                holder.addCallback(object : SurfaceHolder.Callback {
                                    override fun surfaceCreated(h: SurfaceHolder) {
                                        val t = latestTransform
                                        h.setFixedSize(t.width, t.height)
                                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                            invalidateOutline()
                                        }
                                        val surf = h.surface
                                        applySurfaceFrameRate(surf, latestFps)
                                        activeBoundSurface = surf
                                        onPreviewSurfaceChanged(surf, null)
                                    }

                                    override fun surfaceChanged(h: SurfaceHolder, format: Int, width: Int, height: Int) {
                                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                            invalidateOutline()
                                        }
                                    }

                                    override fun surfaceDestroyed(h: SurfaceHolder) {
                                        if (activeBoundSurface === h.surface) {
                                            activeBoundSurface = null
                                            onPreviewSurfaceChanged(null, null)
                                        }
                                    }
                                })
                            }
                        },
                        update = { sv ->
                            val desired = Triple(previewBufW, previewBufH, state.videoFps)
                            if (sv.tag != desired) {
                                val prev = sv.tag as? Triple<*, *, *>
                                sv.tag = desired
                                if (prev?.first != previewBufW || prev?.second != previewBufH) {
                                    sv.holder.setFixedSize(previewBufW, previewBufH)
                                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                        sv.invalidateOutline()
                                    }
                                }
                                val surf = sv.holder.surface
                                if (surf != null && surf.isValid) {
                                    applySurfaceFrameRate(surf, state.videoFps)
                                }
                            }
                        },
                    )
                } else {
                    AndroidView(
                        modifier = Modifier.fillMaxSize(),
                        factory = { ctx ->
                            TextureView(ctx).apply {
                                val cornerPx = 24f * ctx.resources.displayMetrics.density
                                outlineProvider = object : ViewOutlineProvider() {
                                    override fun getOutline(view: View, outline: Outline) {
                                        outline.setRoundRect(0, 0, view.width, view.height, cornerPx)
                                    }
                                }
                                clipToOutline = true
                                var activeSurface: Surface? = null
                                var reapplyTransformOnNextFrame = false
                                surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                                    override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                                        val t = latestTransform
                                        st.setDefaultBufferSize(t.width, t.height)
                                        this@apply.tag = t.width to t.height
                                        reapplyTransformOnNextFrame = true
                                        invalidateOutline()
                                        applyPreviewTransform(
                                            this@apply,
                                            w,
                                            h,
                                            t.width,
                                            t.height,
                                            t.sensorRotDeg,
                                            t.rotationDeg,
                                            t.mirrorX,
                                            t.mirrorY,
                                        )
                                        post {
                                            if (width > 0 && height > 0) {
                                                val pt = latestTransform
                                                applyPreviewTransform(
                                                    this@apply,
                                                    width,
                                                    height,
                                                    pt.width,
                                                    pt.height,
                                                    pt.sensorRotDeg,
                                                    pt.rotationDeg,
                                                    pt.mirrorX,
                                                    pt.mirrorY,
                                                )
                                            }
                                        }
                                        activeSurface?.release()
                                        val surf = Surface(st)
                                        activeSurface = surf
                                        activeBoundSurface = surf
                                        onPreviewSurfaceChanged(surf, st)
                                    }

                                    override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {
                                        val t = latestTransform
                                        // AOSP TextureView.onSizeChanged() overwrites defaultBufferSize with portrait
                                        // view pixel dimensions; immediately restore the HAL-matched landscape buffer.
                                        st.setDefaultBufferSize(t.width, t.height)
                                        this@apply.tag = t.width to t.height
                                        reapplyTransformOnNextFrame = true
                                        invalidateOutline()
                                        applyPreviewTransform(
                                            this@apply,
                                            w,
                                            h,
                                            t.width,
                                            t.height,
                                            t.sensorRotDeg,
                                            t.rotationDeg,
                                            t.mirrorX,
                                            t.mirrorY,
                                        )
                                    }

                                    override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                                        if (activeBoundSurface === activeSurface) {
                                            activeBoundSurface = null
                                            onPreviewSurfaceChanged(null, null)
                                        }
                                        activeSurface?.release()
                                        activeSurface = null
                                        this@apply.tag = null
                                        return true
                                    }

                                    override fun onSurfaceTextureUpdated(st: SurfaceTexture) {
                                        if (reapplyTransformOnNextFrame && width > 0 && height > 0) {
                                            reapplyTransformOnNextFrame = false
                                            val t = latestTransform
                                            applyPreviewTransform(
                                                this@apply,
                                                width,
                                                height,
                                                t.width,
                                                t.height,
                                                t.sensorRotDeg,
                                                t.rotationDeg,
                                                t.mirrorX,
                                                t.mirrorY,
                                            )
                                        }
                                    }
                                }
                            }
                        },
                        update = { tv ->
                            if (tv.width > 0 && tv.height > 0) {
                                val desiredKey = listOf(
                                    tv.width,
                                    tv.height,
                                    previewBufW,
                                    previewBufH,
                                    state.sensorRotDeg,
                                    state.rotationDeg,
                                    state.mirrorX,
                                    state.mirrorY,
                                )
                                if (tv.tag != desiredKey) {
                                    tv.tag = desiredKey
                                    tv.surfaceTexture?.setDefaultBufferSize(previewBufW, previewBufH)
                                    tv.invalidateOutline()
                                    applyPreviewTransform(
                                        tv,
                                        tv.width,
                                        tv.height,
                                        previewBufW,
                                        previewBufH,
                                        state.sensorRotDeg,
                                        state.rotationDeg,
                                        state.mirrorX,
                                        state.mirrorY,
                                    )
                                }
                            }
                        },
                    )
                }

                // Sleek Privacy Shield overlay (mirrors Windows host redesign)
                androidx.compose.animation.AnimatedVisibility(
                    visible = state.privacyShield,
                    enter = fadeIn(GubCamExpressiveMotionScheme.defaultEffectsSpec()),
                    exit = fadeOut(GubCamExpressiveMotionScheme.fastEffectsSpec()),
                ) {
                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .background(Color(0xFF0E131B)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Column(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 16.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            Surface(
                                modifier = Modifier.size(64.dp),
                                shape = RoundedCornerShape(20.dp),
                                color = Color.White.copy(alpha = 0.08f),
                                contentColor = Color.White.copy(alpha = 0.92f),
                            ) {
                                Box(contentAlignment = Alignment.Center) {
                                    Icon(
                                        imageVector = Icons.Rounded.VideocamOff,
                                        contentDescription = strings.privacyTitle,
                                        modifier = Modifier.size(30.dp),
                                    )
                                }
                            }
                            Text(
                                text = strings.privacyTitle,
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold,
                                color = Color.White.copy(alpha = 0.92f),
                                textAlign = TextAlign.Center,
                            )
                            Text(
                                text = strings.privacySubtitle,
                                style = MaterialTheme.typography.bodySmall,
                                color = Color.White.copy(alpha = 0.62f),
                                textAlign = TextAlign.Center,
                            )
                        }
                    }
                }

                // Animated tap-to-focus reticle ring
                focusTapPoint?.let { pt ->
                    Box(
                        modifier = Modifier
                            .offset {
                                IntOffset(
                                    (pt.x - 24.dp.toPx()).roundToInt(),
                                    (pt.y - 24.dp.toPx()).roundToInt(),
                                )
                            }
                            .size(48.dp)
                            .border(2.dp, MaterialTheme.colorScheme.primary, CircleShape),
                    )
                }
            }
        }
        }

        // Quick camera controls placed BELOW the video preview with crisp M3 tonal contrast
        Surface(
            shape = CircleShape,
            color = MaterialTheme.colorScheme.surfaceContainerLow,
        ) {
            Row(
                modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                FilledTonalIconButton(
                    onClick = onRotate,
                    modifier = Modifier.size(42.dp),
                    colors = IconButtonDefaults.filledTonalIconButtonColors(
                        containerColor = if (state.rotationDeg != 0) {
                            MaterialTheme.colorScheme.primaryContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceContainerHigh
                        },
                        contentColor = if (state.rotationDeg != 0) {
                            MaterialTheme.colorScheme.onPrimaryContainer
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                    ),
                ) {
                    Icon(Icons.AutoMirrored.Rounded.RotateRight, strings.actionRotate, modifier = Modifier.size(20.dp))
                }
                FilledTonalIconButton(
                    onClick = onToggleMirrorX,
                    modifier = Modifier.size(42.dp),
                    colors = IconButtonDefaults.filledTonalIconButtonColors(
                        containerColor = if (state.mirrorX) {
                            MaterialTheme.colorScheme.primaryContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceContainerHigh
                        },
                        contentColor = if (state.mirrorX) {
                            MaterialTheme.colorScheme.onPrimaryContainer
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                    ),
                ) {
                    Icon(Icons.Rounded.Flip, strings.actionMirror, modifier = Modifier.size(20.dp))
                }
                if (activeLens?.hasFlash != false) {
                    FilledTonalIconButton(
                        onClick = onToggleTorch,
                        modifier = Modifier.size(42.dp),
                        colors = IconButtonDefaults.filledTonalIconButtonColors(
                            containerColor = if (state.torchEnabled) {
                                MaterialTheme.colorScheme.tertiaryContainer
                            } else {
                                MaterialTheme.colorScheme.surfaceContainerHigh
                            },
                            contentColor = if (state.torchEnabled) {
                                MaterialTheme.colorScheme.onTertiaryContainer
                            } else {
                                MaterialTheme.colorScheme.onSurface
                            },
                        ),
                    ) {
                        Icon(
                            if (state.torchEnabled) Icons.Rounded.FlashOn else Icons.Rounded.FlashOff,
                            strings.actionTorch,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                }
                FilledTonalIconButton(
                    onClick = onTogglePrivacy,
                    modifier = Modifier.size(42.dp),
                    colors = IconButtonDefaults.filledTonalIconButtonColors(
                        containerColor = if (state.privacyShield) {
                            MaterialTheme.colorScheme.errorContainer
                        } else {
                            MaterialTheme.colorScheme.surfaceContainerHigh
                        },
                        contentColor = if (state.privacyShield) {
                            MaterialTheme.colorScheme.onErrorContainer
                        } else {
                            MaterialTheme.colorScheme.onSurface
                        },
                    ),
                ) {
                    Icon(
                        if (state.privacyShield) Icons.Rounded.VideocamOff else Icons.Rounded.Videocam,
                        strings.actionPrivacy,
                        modifier = Modifier.size(20.dp),
                    )
                }
                FilledTonalIconButton(
                    onClick = onEnterBlackout,
                    modifier = Modifier.size(42.dp),
                    colors = IconButtonDefaults.filledTonalIconButtonColors(
                        containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                        contentColor = MaterialTheme.colorScheme.onSurface,
                    ),
                ) {
                    Icon(Icons.Rounded.Bedtime, strings.actionOledBlackout, modifier = Modifier.size(19.dp))
                }
            }
        }

        // Quick Lens / Resolution / FPS inline pills right under the preview!
        QuickCameraFormatBar(
            state = state,
            strings = strings,
            onSelectCameraId = onSelectCameraId,
            onSelectVideoFormat = onSelectVideoFormat,
        )
    }
}

@Composable
private fun QuickCameraFormatBar(
    state: UiState,
    strings: GubCamStrings,
    onSelectCameraId: (String) -> Unit,
    onSelectVideoFormat: (width: Int, height: Int, fps: Int, bitrateKbps: Int, useHevc: Boolean) -> Unit,
) {
    val lenses = state.cameraCaps?.lenses.orEmpty()
    val activeLens = lenses.firstOrNull { it.cameraId == state.activeCameraId }
    val resolutions = activeLens?.resolutions.orEmpty()
    val fpsList = activeLens?.fpsOptions.orEmpty().filter { it >= 30 }

    var lensMenu by remember { mutableStateOf(false) }
    var resMenu by remember { mutableStateOf(false) }
    var fpsMenu by remember { mutableStateOf(false) }

    val lensLabel = activeLens?.let { strings.lensLabel(it) } ?: "Main"
    val resLabel = "${state.videoHeight}p"
    val fpsLabel = "${state.videoFps} FPS"

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .horizontalScroll(rememberScrollState()),
        horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (lenses.size > 1) {
            Box {
                QuickFormatPill(label = lensLabel, onClick = { lensMenu = true })
                DropdownMenu(expanded = lensMenu, onDismissRequest = { lensMenu = false }) {
                    lenses.forEach { lens ->
                        DropdownMenuItem(
                            text = { Text(strings.lensLabel(lens)) },
                            onClick = {
                                lensMenu = false
                                onSelectCameraId(lens.cameraId)
                            },
                        )
                    }
                }
            }
        }
        if (resolutions.isNotEmpty()) {
            Box {
                QuickFormatPill(label = resLabel, onClick = { resMenu = true })
                DropdownMenu(expanded = resMenu, onDismissRequest = { resMenu = false }) {
                    resolutions.forEach { res ->
                        DropdownMenuItem(
                            text = { Text("${res.first}×${res.second}") },
                            onClick = {
                                resMenu = false
                                onSelectVideoFormat(res.first, res.second, state.videoFps, state.videoBitrateKbps, state.useHevc)
                            },
                        )
                    }
                }
            }
        }
        if (fpsList.isNotEmpty()) {
            Box {
                QuickFormatPill(label = fpsLabel, onClick = { fpsMenu = true })
                DropdownMenu(expanded = fpsMenu, onDismissRequest = { fpsMenu = false }) {
                    fpsList.forEach { f ->
                        DropdownMenuItem(
                            text = { Text("$f FPS") },
                            onClick = {
                                fpsMenu = false
                                onSelectVideoFormat(state.videoWidth, state.videoHeight, f, state.videoBitrateKbps, state.useHevc)
                            },
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun QuickFormatPill(label: String, onClick: () -> Unit) {
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
        contentColor = MaterialTheme.colorScheme.onSurface,
    ) {
        Row(
            modifier = Modifier.padding(start = 12.dp, end = 6.dp, top = 6.dp, bottom = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.Medium,
            )
            Icon(
                imageVector = Icons.Rounded.ArrowDropDown,
                contentDescription = null,
                modifier = Modifier.size(16.dp),
            )
        }
    }
}

private fun applyPreviewTransform(
    tv: TextureView,
    viewW: Int,
    viewH: Int,
    bufW: Int,
    bufH: Int,
    sensorRotDeg: Int,
    rotDeg: Int,
    mirrorX: Boolean,
    mirrorY: Boolean,
) {
    if (viewW <= 0 || viewH <= 0 || bufW <= 0 || bufH <= 0) return
    val sensorSwapped = (sensorRotDeg % 180) != 0
    val uprightW = if (sensorSwapped) bufH.toFloat() else bufW.toFloat()
    val uprightH = if (sensorSwapped) bufW.toFloat() else bufH.toFloat()
    val userSwapped = (rotDeg % 180) != 0
    val finalW = if (userSwapped) uprightH else uprightW
    val finalH = if (userSwapped) uprightW else uprightH
    val fillScale = max(viewW / finalW, viewH / finalH)
    val sx = (uprightW * fillScale) / viewW
    val sy = (uprightH * fillScale) / viewH

    val cx = viewW / 2f
    val cy = viewH / 2f
    val matrix = Matrix()
    matrix.postScale(sx, sy, cx, cy)
    if (rotDeg != 0) {
        matrix.postRotate(rotDeg.toFloat(), cx, cy)
    }
    if (mirrorX) {
        matrix.postScale(-1f, 1f, cx, cy)
    }
    if (mirrorY) {
        matrix.postScale(1f, -1f, cx, cy)
    }
    tv.setTransform(matrix)
}

@Composable
private fun InlineConnectionBar(
    state: UiState,
    strings: GubCamStrings,
    expanded: Boolean,
    onToggleExpand: () -> Unit,
    onTransportChange: (TransportMode) -> Unit,
    onHostIpChange: (String) -> Unit,
    onHostPortChange: (String) -> Unit,
    onSelectDiscoveredHost: (DiscoveredHost) -> Unit,
) {
    val editable = !state.isStreaming && !state.isConnecting
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(22.dp),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    TransportMode.entries.forEach { mode ->
                        FilterChip(
                            selected = state.transport == mode,
                            onClick = { onTransportChange(mode) },
                            enabled = editable,
                            shape = CircleShape,
                            leadingIcon = {
                                Icon(
                                    imageVector = if (mode == TransportMode.WIFI_TCP) Icons.Rounded.Wifi else Icons.Rounded.Usb,
                                    contentDescription = null,
                                    modifier = Modifier.size(FilterChipDefaults.IconSize),
                                )
                            },
                            label = { Text(strings.transportLabel(mode), style = MaterialTheme.typography.labelMedium) },
                        )
                    }
                }
                if (state.transport == TransportMode.WIFI_TCP) {
                    TextButton(onClick = onToggleExpand, enabled = editable) {
                        Text(
                            text = if (expanded) strings.actionSave else strings.actionEditIp,
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                        )
                    }
                }
            }

            // Discovered PCs on LAN (name only — never leak local IP when collapsed/mirroring!)
            if (state.transport == TransportMode.WIFI_TCP) {
                if (state.discoveredHosts.isNotEmpty()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .horizontalScroll(rememberScrollState()),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        state.discoveredHosts.forEach { host ->
                            val selected = state.hostIp == host.ip && state.hostPort == host.port.toString()
                            FilterChip(
                                selected = selected,
                                onClick = { if (editable) onSelectDiscoveredHost(host) },
                                shape = CircleShape,
                                leadingIcon = {
                                    Icon(Icons.Rounded.Computer, null, modifier = Modifier.size(16.dp))
                                },
                                label = { Text(host.name, style = MaterialTheme.typography.labelSmall) },
                            )
                        }
                    }
                } else if (state.hostIp.isBlank()) {
                    Text(
                        text = strings.lblNoPcFound,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }

                AnimatedVisibility(visible = expanded && editable) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        OutlinedTextField(
                            value = state.hostIp,
                            onValueChange = onHostIpChange,
                            modifier = Modifier.weight(2f),
                            label = { Text(strings.fieldHostIp) },
                            placeholder = { Text("192.168.x.x") },
                            singleLine = true,
                            shape = RoundedCornerShape(16.dp),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        )
                        OutlinedTextField(
                            value = state.hostPort,
                            onValueChange = onHostPortChange,
                            modifier = Modifier.weight(1f),
                            label = { Text(strings.fieldPort) },
                            singleLine = true,
                            shape = RoundedCornerShape(16.dp),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun TopAppHeader(
    strings: GubCamStrings,
    onOpenQrSheet: () -> Unit,
    onOpenSettingsSheet: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Surface(
                modifier = Modifier
                    .size(40.dp)
                    .clip(RoundedPolygonShape(GubCamMaterialShapes.Squircle)),
                color = Color(0xFF172113),
            ) {
                Image(
                    painter = painterResource(R.drawable.ic_gubcam_logo),
                    contentDescription = strings.appName,
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(3.dp),
                )
            }
            Text(
                text = strings.appName,
                style = MaterialTheme.typography.headlineSmall,
                fontWeight = FontWeight.Bold,
            )
        }

        Row(
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            FilledTonalIconButton(
                onClick = onOpenQrSheet,
                modifier = Modifier.size(42.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.QrCode2,
                    contentDescription = strings.actionPairQr,
                    modifier = Modifier.size(20.dp),
                )
            }
            FilledTonalIconButton(
                onClick = onOpenSettingsSheet,
                modifier = Modifier.size(42.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.Settings,
                    contentDescription = strings.actionSettings,
                    modifier = Modifier.size(20.dp),
                )
            }
        }
    }
}

@Composable
private fun HeroStatusCard(
    mode: StreamOperatingMode,
    state: UiState,
    streamStatsProvider: () -> StreamStats,
    strings: GubCamStrings,
    isLiveConnected: Boolean,
    waitingForConnection: Boolean,
    modifier: Modifier = Modifier,
    emblemModifier: Modifier = Modifier,
) {
    val containerColor by animateColorAsState(
        targetValue = when {
            isLiveConnected -> MaterialTheme.colorScheme.primaryContainer
            waitingForConnection -> MaterialTheme.colorScheme.secondaryContainer
            else -> MaterialTheme.colorScheme.surfaceContainerLow
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "hero_bg",
    )
    val contentColor by animateColorAsState(
        targetValue = when {
            isLiveConnected -> MaterialTheme.colorScheme.onPrimaryContainer
            waitingForConnection -> MaterialTheme.colorScheme.onSecondaryContainer
            else -> MaterialTheme.colorScheme.onSurface
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "hero_fg",
    )

    val modeIcon = when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> Icons.Rounded.Videocam
        StreamOperatingMode.AUDIO_ONLY -> Icons.Rounded.Mic
        StreamOperatingMode.SCREEN_MIRROR -> Icons.AutoMirrored.Rounded.ScreenShare
    }
    val emblemShape = when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> RoundedPolygonShape(GubCamMaterialShapes.Squircle)
        StreamOperatingMode.AUDIO_ONLY -> RoundedPolygonShape(GubCamMaterialShapes.Cookie8)
        StreamOperatingMode.SCREEN_MIRROR -> RoundedPolygonShape(GubCamMaterialShapes.SoftBurst)
    }

    val statusTitle = resolveDisplayStatus(state, strings)
    val subtitleLine = resolveHeroSubtitle(mode, state, streamStatsProvider(), strings, isLiveConnected, waitingForConnection)

    Card(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(30.dp),
        colors = CardDefaults.cardColors(
            containerColor = containerColor,
            contentColor = contentColor,
        ),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp, vertical = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (waitingForConnection) {
                ExpressiveContainedLoadingIndicator(
                    modifier = emblemModifier.size(80.dp),
                    containerColor = contentColor.copy(alpha = 0.12f),
                    indicatorColor = contentColor,
                )
            } else {
                Surface(
                    modifier = emblemModifier
                        .size(80.dp)
                        .clip(emblemShape),
                    color = contentColor.copy(alpha = 0.12f),
                    contentColor = contentColor,
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = modeIcon,
                            contentDescription = null,
                            modifier = Modifier.size(36.dp),
                        )
                    }
                }
            }

            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Text(
                    text = statusTitle,
                    style = MaterialTheme.typography.headlineSmall,
                    fontWeight = FontWeight.Bold,
                    textAlign = TextAlign.Center,
                )
                Text(
                    text = subtitleLine,
                    style = MaterialTheme.typography.bodyMedium,
                    color = contentColor.copy(alpha = 0.78f),
                    textAlign = TextAlign.Center,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

@Composable
private fun CalmAudioVuBar(
    strings: GubCamStrings,
    peakDbfsProvider: () -> Float,
    isStreaming: Boolean,
    localMuted: Boolean,
    remoteMuted: Boolean,
) {
    val peakDbfs = peakDbfsProvider()
    val effectiveMuted = localMuted || remoteMuted
    val active = isStreaming && !effectiveMuted
    val emphasized = isStreaming
    val rawNorm = if (active) {
        val norm = ((peakDbfs + 50f) / 50f).coerceIn(0f, 1f)
        if (norm < 0.03f) 0f else norm
    } else {
        0f
    }
    val rawPct = (rawNorm * 100f).roundToInt().coerceIn(0, 100)
    val latestRawPct by rememberUpdatedState(rawPct)

    val barAnim = remember { Animatable(0f) }
    LaunchedEffect(rawNorm, active) {
        if (!active) {
            barAnim.animateTo(0f, animationSpec = tween(durationMillis = 100, easing = FastOutSlowInEasing))
        } else if (rawNorm >= barAnim.value) {
            barAnim.animateTo(rawNorm, animationSpec = tween(durationMillis = 25, easing = LinearEasing))
        } else {
            barAnim.animateTo(rawNorm, animationSpec = tween(durationMillis = 130, easing = FastOutSlowInEasing))
        }
    }

    val peakHoldState = remember { mutableFloatStateOf(0f) }
    var peakHoldSetMs by remember { mutableLongStateOf(0L) }
    LaunchedEffect(rawNorm, active) {
        if (!active) {
            peakHoldState.floatValue = 0f
            peakHoldSetMs = 0L
        } else if (rawNorm >= peakHoldState.floatValue) {
            peakHoldState.floatValue = rawNorm
            peakHoldSetMs = SystemClock.elapsedRealtime()
        }
    }
    LaunchedEffect(active) {
        if (!active) return@LaunchedEffect
        var lastTickMs = SystemClock.elapsedRealtime()
        while (true) {
            delay(33L)
            val nowMs = SystemClock.elapsedRealtime()
            val dtSec = ((nowMs - lastTickMs).coerceAtLeast(1L)) / 1000f
            lastTickMs = nowMs
            val curPeak = peakHoldState.floatValue
            if (curPeak > 0.01f && nowMs - peakHoldSetMs >= 450L) {
                val decayed = (curPeak - 0.95f * dtSec).coerceAtLeast(barAnim.value)
                peakHoldState.floatValue = if (decayed < 0.01f) 0f else decayed
            }
        }
    }

    var displayedPct by remember { mutableIntStateOf(0) }
    var pendingWindowMaxPct by remember { mutableIntStateOf(0) }
    var lastPctUpdateMs by remember { mutableLongStateOf(0L) }
    var silenceSinceMs by remember { mutableLongStateOf(0L) }
    LaunchedEffect(rawPct, active) {
        if (!active) {
            displayedPct = 0
            pendingWindowMaxPct = 0
            silenceSinceMs = 0L
            lastPctUpdateMs = SystemClock.elapsedRealtime()
            return@LaunchedEffect
        }
        val nowMs = SystemClock.elapsedRealtime()
        if (rawPct > pendingWindowMaxPct) {
            pendingWindowMaxPct = rawPct
        }
        if (rawPct > 0) {
            silenceSinceMs = 0L
        }
        val isRapidOnset = displayedPct == 0 && rawPct >= 3
        val isSharpJump = rawPct >= displayedPct + 10
        if (isRapidOnset || isSharpJump) {
            displayedPct = rawPct
            pendingWindowMaxPct = rawPct
            lastPctUpdateMs = nowMs
            silenceSinceMs = 0L
        }
    }
    LaunchedEffect(active) {
        if (!active) {
            displayedPct = 0
            pendingWindowMaxPct = 0
            silenceSinceMs = 0L
            return@LaunchedEffect
        }
        lastPctUpdateMs = SystemClock.elapsedRealtime()
        while (true) {
            delay(40L)
            val nowMs = SystemClock.elapsedRealtime()
            val current = latestRawPct
            if (current == 0) {
                if (silenceSinceMs == 0L) {
                    silenceSinceMs = nowMs
                }
                if (displayedPct > 0 && nowMs - silenceSinceMs >= 140L) {
                    displayedPct = 0
                    pendingWindowMaxPct = 0
                    lastPctUpdateMs = nowMs
                }
            } else {
                silenceSinceMs = 0L
                if (nowMs - lastPctUpdateMs >= 160L) {
                    val winMax = pendingWindowMaxPct
                    displayedPct = (displayedPct * 0.25f + winMax * 0.75f).roundToInt().coerceIn(0, 100)
                    pendingWindowMaxPct = current
                    lastPctUpdateMs = nowMs
                }
            }
        }
    }

    val trackColor = MaterialTheme.colorScheme.surfaceContainerHighest
    val mutedColor = MaterialTheme.colorScheme.outline
    val nominalColor = MaterialTheme.colorScheme.tertiary
    val clipColor = MaterialTheme.colorScheme.error
    val hotColor = Color(0xFFFFB300)

    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .alpha(if (emphasized) 1f else 0.72f),
        shape = RoundedCornerShape(22.dp),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = strings.micLevel,
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurface,
                )
                val levelText = when {
                    remoteMuted -> strings.mutedByPcBadge
                    localMuted -> strings.mutedBadge
                    !isStreaming -> strings.standbyBadge
                    else -> "$displayedPct%"
                }
                Text(
                    text = levelText,
                    style = MaterialTheme.typography.labelMedium.copy(
                        fontFeatureSettings = "tnum",
                    ),
                    color = if (effectiveMuted) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                )
            }

            Canvas(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(10.dp),
            ) {
                // Read animated states inside DrawScope so 60 Hz bar/peak animation only redraws Canvas
                // without recomposing CalmAudioVuBar or the surrounding screen.
                val smoothNorm = barAnim.value
                val peakHold = peakHoldState.floatValue
                val radius = CornerRadius(size.height / 2f, size.height / 2f)
                drawRoundRect(
                    color = trackColor,
                    size = size,
                    cornerRadius = radius,
                )
                if (smoothNorm > 0.005f) {
                    val fillWidth = (size.width * smoothNorm).coerceAtLeast(size.height)
                    val fillColor = when {
                        effectiveMuted -> mutedColor
                        smoothNorm >= 0.94f -> clipColor
                        smoothNorm >= 0.78f -> hotColor
                        else -> nominalColor
                    }
                    drawRoundRect(
                        color = fillColor,
                        size = Size(fillWidth.coerceAtMost(size.width), size.height),
                        cornerRadius = radius,
                    )
                }
                val tickColor = Color.Black.copy(alpha = 0.14f)
                for (frac in listOf(0.25f, 0.50f, 0.75f, 0.90f)) {
                    val x = size.width * frac
                    drawLine(
                        color = tickColor,
                        start = Offset(x, 1f),
                        end = Offset(x, size.height - 1f),
                        strokeWidth = 1.5f,
                    )
                }
                if (active && peakHold > 0.02f) {
                    val markerW = 2.5.dp.toPx()
                    val markerX = (size.width * peakHold - markerW / 2f)
                        .coerceIn(0f, (size.width - markerW).coerceAtLeast(0f))
                    val markerColor = when {
                        peakHold >= 0.94f -> clipColor
                        peakHold >= 0.78f -> hotColor
                        else -> nominalColor
                    }
                    drawRoundRect(
                        color = markerColor,
                        topLeft = Offset(markerX, 0f),
                        size = Size(markerW, size.height),
                        cornerRadius = CornerRadius(markerW / 2f, markerW / 2f),
                    )
                }
            }
        }
    }
}

@Composable
private fun PrimaryActionRow(
    strings: GubCamStrings,
    isStreaming: Boolean,
    isConnecting: Boolean,
    effectiveMuted: Boolean,
    onToggleStream: () -> Unit,
    onToggleMute: () -> Unit,
) {
    val active = isStreaming || isConnecting
    val containerColor by animateColorAsState(
        targetValue = if (active) {
            MaterialTheme.colorScheme.error
        } else {
            MaterialTheme.colorScheme.primary
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "primary_btn_bg",
    )
    val contentColor by animateColorAsState(
        targetValue = if (active) {
            MaterialTheme.colorScheme.onError
        } else {
            MaterialTheme.colorScheme.onPrimary
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "primary_btn_fg",
    )

    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Button(
            onClick = onToggleStream,
            modifier = Modifier
                .weight(1f)
                .height(58.dp),
            shape = CircleShape,
            colors = ButtonDefaults.buttonColors(
                containerColor = containerColor,
                contentColor = contentColor,
            ),
            contentPadding = PaddingValues(horizontal = 24.dp),
        ) {
            Icon(
                imageVector = if (active) Icons.Rounded.Stop else Icons.Rounded.PlayArrow,
                contentDescription = null,
                modifier = Modifier.size(22.dp),
            )
            Spacer(modifier = Modifier.width(10.dp))
            Text(
                text = when {
                    isStreaming -> strings.actionStopStream
                    isConnecting -> strings.actionCancel
                    else -> strings.actionStartStream
                },
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        FilledTonalIconButton(
            onClick = onToggleMute,
            modifier = Modifier.size(58.dp),
            shape = CircleShape,
            colors = if (effectiveMuted) {
                IconButtonDefaults.filledIconButtonColors(
                    containerColor = MaterialTheme.colorScheme.errorContainer,
                    contentColor = MaterialTheme.colorScheme.onErrorContainer,
                )
            } else {
                IconButtonDefaults.filledTonalIconButtonColors(
                    containerColor = MaterialTheme.colorScheme.surfaceContainerHigh,
                    contentColor = MaterialTheme.colorScheme.onSurface,
                )
            },
        ) {
            Icon(
                imageVector = if (effectiveMuted) Icons.Rounded.MicOff else Icons.Rounded.Mic,
                contentDescription = if (effectiveMuted) strings.actionUnmute else strings.actionMute,
                modifier = Modifier.size(24.dp),
            )
        }
    }
}

private fun resolveDisplayStatus(state: UiState, strings: GubCamStrings): String = when {
    state.statusText.startsWith("Received:") -> {
        val fileName = state.statusText.removePrefix("Received:").trim()
        strings.statusReceived(fileName)
    }
    state.statusText.startsWith("Reconnecting") -> strings.statusReconnecting
    state.externalUsbScrcpy -> strings.statusLive
    state.isConnecting -> strings.statusConnecting
    state.isStreaming && state.statusText == "Connected" -> strings.statusLive
    state.statusText.startsWith("Waiting for USB") ||
        state.statusText.startsWith("Starting USB") -> strings.statusWaitingUsb
    state.isStreaming -> strings.statusDisconnected
    else -> strings.statusReady
}

private fun resolveHeroSubtitle(
    mode: StreamOperatingMode,
    state: UiState,
    streamStats: StreamStats,
    strings: GubCamStrings,
    isLiveConnected: Boolean,
    waitingForConnection: Boolean,
): String = when {
    state.isConnecting && state.transport == TransportMode.WIFI_TCP ->
        strings.hintConnectingWifi(state.hostIp, state.hostPort)
    waitingForConnection -> strings.hintWaitingUsb
    isLiveConnected -> when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> strings.hintLiveCamera(
            streamStats.measuredFps,
            streamStats.bitrateKbps,
            streamStats.framesSent,
        )
        StreamOperatingMode.AUDIO_ONLY -> strings.hintLiveAudio(
            strings.codecLabel(state.audioCodec),
        )
        StreamOperatingMode.SCREEN_MIRROR -> strings.hintLiveScreen(
            strings.transportLabel(state.transport),
        )
    }
    else -> when (mode) {
        StreamOperatingMode.CAMERA_AUDIO -> strings.hintCameraIdle
        StreamOperatingMode.AUDIO_ONLY -> strings.hintAudioIdle
        StreamOperatingMode.SCREEN_MIRROR -> strings.hintScreenIdle
    }
}
