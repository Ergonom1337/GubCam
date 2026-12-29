package com.gubcam.app.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.BrightnessAuto
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.ContentCopy
import androidx.compose.material.icons.rounded.DarkMode
import androidx.compose.material.icons.rounded.LightMode
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material.icons.rounded.Share
import androidx.compose.material.icons.rounded.TouchApp
import androidx.compose.material.icons.rounded.Usb
import androidx.compose.material.icons.rounded.Wifi
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuAnchorType
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.gubcam.app.AndroidMicSourceOption
import com.gubcam.app.AudioCodecOption
import com.gubcam.app.GubCamAccessibilityService
import com.gubcam.app.TransportMode
import com.gubcam.app.UiState
import com.gubcam.app.ui.m3e.GubCamMaterialShapes
import com.gubcam.app.ui.m3e.RoundedPolygonShape
import com.gubcam.app.ui.theme.GubCamExpressiveMotionScheme
import com.gubcam.app.ui.theme.ThemePreference

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun SettingsSheet(
    state: UiState,
    strings: GubCamStrings,
    onDismiss: () -> Unit,
    onLanguageChange: (AppLanguage) -> Unit,
    onThemePreferenceChange: (ThemePreference) -> Unit,
    onToggleShowTelemetry: (Boolean) -> Unit,
    onTransportChange: (TransportMode) -> Unit,
    onHostIpChange: (String) -> Unit,
    onHostPortChange: (String) -> Unit,
    onMicSourceChange: (AndroidMicSourceOption) -> Unit,
    onSelectCameraId: (String) -> Unit,
    onSelectVideoFormat: (width: Int, height: Int, fps: Int, bitrateKbps: Int, useHevc: Boolean) -> Unit,
    onOpenQrFromSettings: () -> Unit,
    onOpenAccessibilitySettings: () -> Unit,
    onCopyLogs: () -> Unit,
    onShareLogs: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val connectionEditable = !state.isStreaming && !state.isConnecting
    val accessibilityActive = state.accessibilityEnabled
    val density = LocalDensity.current
    val handleDismissPx = with(density) { 32.dp.toPx() }
    val headerDismissPx = with(density) { 48.dp.toPx() }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        sheetGesturesEnabled = false,
        dragHandle = {
            var draggedPx by remember { mutableStateOf(0f) }
            var dismissed by remember { mutableStateOf(false) }
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(36.dp)
                    .clickable(onClick = onDismiss)
                    .pointerInput(Unit) {
                        detectVerticalDragGestures(
                            onDragStart = {
                                draggedPx = 0f
                                dismissed = false
                            },
                            onVerticalDrag = { _, dragAmount ->
                                if (dragAmount > 0f) {
                                    draggedPx += dragAmount
                                    if (!dismissed && draggedPx >= handleDismissPx) {
                                        dismissed = true
                                        onDismiss()
                                    }
                                }
                            },
                        )
                    },
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    modifier = Modifier
                        .size(width = 36.dp, height = 4.dp)
                        .clip(CircleShape)
                        .background(MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.42f)),
                )
            }
        },
        shape = RoundedCornerShape(topStart = 32.dp, topEnd = 32.dp),
        containerColor = MaterialTheme.colorScheme.surfaceContainerLow,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Sheet header (also supports downward drag to dismiss)
            var headerDragPx by remember { mutableStateOf(0f) }
            var headerDismissed by remember { mutableStateOf(false) }
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .pointerInput(Unit) {
                        detectVerticalDragGestures(
                            onDragStart = {
                                headerDragPx = 0f
                                headerDismissed = false
                            },
                            onVerticalDrag = { _, dragAmount ->
                                if (dragAmount > 0f) {
                                    headerDragPx += dragAmount
                                    if (!headerDismissed && headerDragPx >= headerDismissPx) {
                                        headerDismissed = true
                                        onDismiss()
                                    }
                                }
                            },
                        )
                    }
                    .padding(horizontal = 4.dp, vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Surface(
                    modifier = Modifier
                        .size(44.dp)
                        .clip(RoundedPolygonShape(GubCamMaterialShapes.Squircle)),
                    color = MaterialTheme.colorScheme.primaryContainer,
                    contentColor = MaterialTheme.colorScheme.onPrimaryContainer,
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.Rounded.Settings,
                            contentDescription = null,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                }
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = strings.settingsTitle,
                        style = MaterialTheme.typography.titleLarge,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = strings.settingsSubtitle,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                IconButton(onClick = onDismiss) {
                    Icon(
                        imageVector = Icons.Rounded.Close,
                        contentDescription = strings.actionDone,
                    )
                }
            }

            // 1. Appearance (Language & Theme)
            SettingsGroupCard(title = strings.sectionAppearance) {
                Text(
                    text = strings.settingLanguage,
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                SegmentedPillRow(
                    items = AppLanguage.entries,
                    selected = state.language,
                    onSelect = onLanguageChange,
                    label = strings::languageLabel,
                )

                Spacer(modifier = Modifier.height(4.dp))

                Text(
                    text = strings.settingTheme,
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                SegmentedPillRow(
                    items = ThemePreference.entries,
                    selected = state.themePreference,
                    onSelect = onThemePreferenceChange,
                    label = strings::themeLabel,
                    icon = { pref ->
                        when (pref) {
                            ThemePreference.SYSTEM -> Icons.Rounded.BrightnessAuto
                            ThemePreference.DARK -> Icons.Rounded.DarkMode
                            ThemePreference.LIGHT -> Icons.Rounded.LightMode
                        }
                    },
                )

                Spacer(modifier = Modifier.height(4.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = strings.settingShowTelemetry,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurface,
                    )
                    Switch(
                        checked = state.showTelemetry,
                        onCheckedChange = onToggleShowTelemetry,
                    )
                }
            }

            // 2. Connection (Transport, IP, Port / USB ADB hint)
            SettingsGroupCard(title = strings.sectionConnection) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = strings.settingTransport,
                        style = MaterialTheme.typography.labelLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    FilledTonalButton(
                        onClick = onOpenQrFromSettings,
                        shape = CircleShape,
                        modifier = Modifier.height(36.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.QrCode2,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = strings.actionPairQr,
                            style = MaterialTheme.typography.labelMedium,
                            maxLines = 1,
                        )
                    }
                }

                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    TransportMode.entries.forEach { mode ->
                        FilterChip(
                            selected = state.transport == mode,
                            onClick = { onTransportChange(mode) },
                            enabled = connectionEditable,
                            shape = CircleShape,
                            leadingIcon = {
                                Icon(
                                    imageVector = if (mode == TransportMode.WIFI_TCP) {
                                        Icons.Rounded.Wifi
                                    } else {
                                        Icons.Rounded.Usb
                                    },
                                    contentDescription = null,
                                    modifier = Modifier.size(FilterChipDefaults.IconSize),
                                )
                            },
                            label = { Text(strings.transportLabel(mode)) },
                        )
                    }
                }

                if (state.transport == TransportMode.WIFI_TCP) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        OutlinedTextField(
                            value = state.hostIp,
                            onValueChange = onHostIpChange,
                            modifier = Modifier.weight(2f),
                            label = { Text(strings.fieldHostIp) },
                            singleLine = true,
                            enabled = connectionEditable,
                            shape = RoundedCornerShape(16.dp),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        )
                        OutlinedTextField(
                            value = state.hostPort,
                            onValueChange = onHostPortChange,
                            modifier = Modifier.weight(1f),
                            label = { Text(strings.fieldPort) },
                            singleLine = true,
                            enabled = connectionEditable,
                            shape = RoundedCornerShape(16.dp),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        )
                    }
                } else {
                    Text(
                        text = strings.usbAdbHint,
                        modifier = Modifier
                            .fillMaxWidth()
                            .background(
                                color = MaterialTheme.colorScheme.secondaryContainer.copy(alpha = 0.65f),
                                shape = RoundedCornerShape(14.dp),
                            )
                            .padding(12.dp),
                        style = MaterialTheme.typography.bodySmall,
                        fontFamily = FontFamily.Monospace,
                        color = MaterialTheme.colorScheme.onSecondaryContainer,
                    )
                }

                if (!connectionEditable) {
                    Text(
                        text = strings.connectionLockedHint,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }

            // 2b. Video format (real device-supported dropdowns)
            SettingsGroupCard(title = strings.sectionVideoFormat) {
                val caps = state.cameraCaps
                val activeLens = caps?.lenses?.firstOrNull { it.cameraId == state.activeCameraId }
                    ?: caps?.lenses?.firstOrNull()
                val lenses = caps?.lenses.orEmpty()
                val resOptions = activeLens?.resolutions?.ifEmpty { null }
                    ?: listOf(640 to 480, 1280 to 720, 1920 to 1080)
                val fpsOptions = activeLens?.fpsOptions?.filter { it >= 30 }?.ifEmpty { null } ?: listOf(30, 60)
                val brOptions = listOf(0, 2000, 4000, 6000, 8000, 12000)

                if (lenses.isNotEmpty()) {
                    CompactDropdownField(
                        label = strings.fieldLens,
                        selectedText = strings.lensLabel(activeLens ?: lenses.first()),
                        options = lenses.map { it.cameraId to strings.lensLabel(it) },
                        onSelect = onSelectCameraId,
                    )
                }

                CompactDropdownField(
                    label = strings.fieldResolution,
                    selectedText = "${state.videoWidth}×${state.videoHeight}",
                    options = resOptions.map { (w, h) -> "${w}x${h}" to "${w}×${h}" },
                    onSelect = { key ->
                        val parts = key.split('x')
                        val w = parts.getOrNull(0)?.toIntOrNull() ?: state.videoWidth
                        val h = parts.getOrNull(1)?.toIntOrNull() ?: state.videoHeight
                        onSelectVideoFormat(w, h, state.videoFps, state.videoBitrateKbps, state.useHevc)
                    },
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    Box(modifier = Modifier.weight(1f)) {
                        CompactDropdownField(
                            label = strings.fieldFps,
                            selectedText = "${state.videoFps} FPS",
                            options = fpsOptions.map { it.toString() to "$it FPS" },
                            onSelect = { f ->
                                val fps = f.toIntOrNull() ?: state.videoFps
                                onSelectVideoFormat(state.videoWidth, state.videoHeight, fps, state.videoBitrateKbps, state.useHevc)
                            },
                        )
                    }
                    Box(modifier = Modifier.weight(1f)) {
                        CompactDropdownField(
                            label = strings.fieldBitrate,
                            selectedText = if (state.videoBitrateKbps <= 0) {
                                strings.bitrateAuto
                            } else {
                                "${state.videoBitrateKbps / 1000} Mbps"
                            },
                            options = brOptions.map {
                                it.toString() to if (it <= 0) strings.bitrateAuto else "${it / 1000} Mbps"
                            },
                            onSelect = { b ->
                                val br = b.toIntOrNull() ?: state.videoBitrateKbps
                                onSelectVideoFormat(state.videoWidth, state.videoHeight, state.videoFps, br, state.useHevc)
                            },
                        )
                    }
                }

                if (caps?.supportsHevc == true) {
                    CompactDropdownField(
                        label = strings.fieldVideoCodec,
                        selectedText = if (state.useHevc) "H.265 (HEVC)" else "H.264 (AVC)",
                        options = listOf("h264" to "H.264 (AVC)", "hevc" to "H.265 (HEVC)"),
                        onSelect = { sel ->
                            val hevc = sel == "hevc"
                            onSelectVideoFormat(state.videoWidth, state.videoHeight, state.videoFps, state.videoBitrateKbps, hevc)
                        },
                    )
                }
            }

            // 3. Audio (Auto Codec & Microphone Source)
            SettingsGroupCard(title = strings.sectionAudio) {
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = MaterialTheme.colorScheme.surfaceContainerHighest,
                ) {
                    Text(
                        text = if (state.transport == TransportMode.USB_ADB) {
                            strings.settingAutoAudioCodecUsb
                        } else {
                            strings.settingAutoAudioCodecWifi
                        },
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }

                Spacer(modifier = Modifier.height(2.dp))

                Text(
                    text = strings.settingMicSource,
                    style = MaterialTheme.typography.labelLarge,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                FlowRow(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    AndroidMicSourceOption.entries.forEach { source ->
                        FilterChip(
                            selected = state.micSource == source,
                            onClick = { onMicSourceChange(source) },
                            shape = CircleShape,
                            label = { Text(strings.micSourceLabel(source)) },
                        )
                    }
                }
            }

            // 4. Screen (Optional Android AccessibilityService input control)
            SettingsGroupCard(title = strings.sectionScreen) {
                Text(
                    text = strings.accessibilitySupporting,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Surface(
                    onClick = onOpenAccessibilitySettings,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(16.dp),
                    color = if (accessibilityActive) {
                        MaterialTheme.colorScheme.tertiaryContainer
                    } else {
                        MaterialTheme.colorScheme.surfaceContainerHighest
                    },
                    contentColor = if (accessibilityActive) {
                        MaterialTheme.colorScheme.onTertiaryContainer
                    } else {
                        MaterialTheme.colorScheme.onSurface
                    },
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Row(
                            modifier = Modifier.weight(1f),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                        ) {
                            Icon(
                                imageVector = if (accessibilityActive) {
                                    Icons.Rounded.CheckCircle
                                } else {
                                    Icons.Rounded.TouchApp
                                },
                                contentDescription = null,
                                modifier = Modifier.size(20.dp),
                            )
                            Text(
                                text = strings.settingAccessibility,
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                        Spacer(modifier = Modifier.width(8.dp))
                        Surface(
                            shape = CircleShape,
                            color = if (accessibilityActive) {
                                MaterialTheme.colorScheme.tertiary.copy(alpha = 0.2f)
                            } else {
                                MaterialTheme.colorScheme.outline.copy(alpha = 0.16f)
                            },
                        ) {
                            Text(
                                text = if (accessibilityActive) strings.badgeActive else strings.badgeOff,
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 4.dp),
                                style = MaterialTheme.typography.labelSmall,
                                fontWeight = FontWeight.Bold,
                            )
                        }
                    }
                }
            }

            // 5. Logs & Diagnostics (zero-ADB bug reporting)
            SettingsGroupCard(title = strings.settingLogsTitle) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    FilledTonalButton(
                        onClick = onCopyLogs,
                        modifier = Modifier.weight(1f),
                        shape = CircleShape,
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.ContentCopy,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = strings.actionCopyLogs,
                            maxLines = 1,
                        )
                    }
                    FilledTonalButton(
                        onClick = onShareLogs,
                        modifier = Modifier.weight(1f),
                        shape = CircleShape,
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Share,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = strings.actionShareLogs,
                            maxLines = 1,
                        )
                    }
                }
            }

            Button(
                onClick = onDismiss,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(50.dp),
                shape = CircleShape,
            ) {
                Text(
                    text = strings.actionDone,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun CompactDropdownField(
    label: String,
    selectedText: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    ExposedDropdownMenuBox(
        expanded = expanded,
        onExpandedChange = { expanded = !expanded },
    ) {
        OutlinedTextField(
            value = selectedText,
            onValueChange = {},
            readOnly = true,
            singleLine = true,
            label = { Text(label) },
            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = expanded) },
            shape = RoundedCornerShape(16.dp),
            modifier = Modifier
                .fillMaxWidth()
                .menuAnchor(ExposedDropdownMenuAnchorType.PrimaryNotEditable),
        )
        ExposedDropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
        ) {
            options.forEach { (id, text) ->
                DropdownMenuItem(
                    text = { Text(text) },
                    onClick = {
                        expanded = false
                        onSelect(id)
                    },
                )
            }
        }
    }
}

@Composable
private fun SettingsGroupCard(
    title: String,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        color = MaterialTheme.colorScheme.surfaceContainer,
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
                color = MaterialTheme.colorScheme.primary,
            )
            content()
        }
    }
}

@Composable
private fun <T> SegmentedPillRow(
    items: List<T>,
    selected: T,
    onSelect: (T) -> Unit,
    label: (T) -> String,
    icon: ((T) -> ImageVector)? = null,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHighest,
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(4.dp)
                .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            items.forEach { item ->
                val isSelected = item == selected
                val bg by animateColorAsState(
                    targetValue = if (isSelected) {
                        MaterialTheme.colorScheme.primaryContainer
                    } else {
                        Color.Transparent
                    },
                    animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec(),
                    label = "pill_seg_bg",
                )
                val fg by animateColorAsState(
                    targetValue = if (isSelected) {
                        MaterialTheme.colorScheme.onPrimaryContainer
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                    animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec(),
                    label = "pill_seg_fg",
                )

                Row(
                    modifier = Modifier
                        .weight(1f)
                        .height(40.dp)
                        .clip(CircleShape)
                        .background(bg)
                        .selectable(
                            selected = isSelected,
                            role = Role.RadioButton,
                            onClick = { onSelect(item) },
                        )
                        .padding(horizontal = 8.dp),
                    horizontalArrangement = Arrangement.Center,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (icon != null) {
                        Icon(
                            imageVector = icon(item),
                            contentDescription = null,
                            tint = fg,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                    }
                    Text(
                        text = label(item),
                        style = MaterialTheme.typography.labelMedium,
                        fontWeight = if (isSelected) FontWeight.Bold else FontWeight.Medium,
                        color = fg,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}
