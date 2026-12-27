package com.gubcam.app.ui.m3e

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Bedtime
import androidx.compose.material.icons.rounded.BrightnessAuto
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.DarkMode
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material.icons.rounded.LightMode
import androidx.compose.material.icons.rounded.Mic
import androidx.compose.material.icons.rounded.MicOff
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.QrCode2
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material.icons.rounded.Stop
import androidx.compose.material.icons.rounded.Tune
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.graphics.shapes.Morph
import com.gubcam.app.ui.theme.GubCamExpressiveMotionScheme
import com.gubcam.app.ui.theme.ThemePreference

/**
 * Custom Material 3 Expressive morphing loading indicator built on `graphics-shapes:1.0.1`
 * (since `LoadingIndicator` is not public in `material3:1.4.0`).
 * Continuously morphs across `[Circle, Cookie8, SoftBurst, Clover4, Circle]` while rotating smoothly.
 */
@Composable
fun ExpressiveLoadingIndicator(
    modifier: Modifier = Modifier,
    color: Color = MaterialTheme.colorScheme.primary,
) {
    val morphs = remember {
        listOf(
            Morph(GubCamMaterialShapes.Circle, GubCamMaterialShapes.Cookie8),
            Morph(GubCamMaterialShapes.Cookie8, GubCamMaterialShapes.SoftBurst),
            Morph(GubCamMaterialShapes.SoftBurst, GubCamMaterialShapes.Clover4),
            Morph(GubCamMaterialShapes.Clover4, GubCamMaterialShapes.Circle),
        )
    }

    val infiniteTransition = rememberInfiniteTransition(label = "m3e_loading")
    val phase by infiniteTransition.animateFloat(
        initialValue = 0f,
        targetValue = morphs.size.toFloat(),
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 2800, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "m3e_loading_phase",
    )
    val rotation by infiniteTransition.animateFloat(
        initialValue = 0f,
        targetValue = 360f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 4800, easing = LinearEasing),
            repeatMode = RepeatMode.Restart,
        ),
        label = "m3e_loading_rot",
    )

    val index = phase.toInt().coerceIn(0, morphs.lastIndex)
    val fraction = (phase - index).coerceIn(0f, 1f)
    val shape = MorphPolygonShape(
        morph = morphs[index],
        percentage = fraction,
        rotationDegrees = rotation,
    )

    Box(
        modifier = modifier
            .size(32.dp)
            .clip(shape)
            .background(color),
    )
}

/**
 * Contained expressive loading indicator with tonal circular backdrop.
 */
@Composable
fun ExpressiveContainedLoadingIndicator(
    modifier: Modifier = Modifier,
    containerColor: Color = MaterialTheme.colorScheme.primaryContainer,
    indicatorColor: Color = MaterialTheme.colorScheme.onPrimaryContainer,
) {
    Surface(
        modifier = modifier.size(48.dp),
        shape = CircleShape,
        color = containerColor,
        tonalElevation = 2.dp,
    ) {
        Box(contentAlignment = Alignment.Center) {
            ExpressiveLoadingIndicator(
                modifier = Modifier.size(28.dp),
                color = indicatorColor,
            )
        }
    }
}

/**
 * Connected expressive toggle button group with spring-animated corner radii and
 * `Role.RadioButton` accessibility semantics.
 */
@Composable
fun <T> ExpressiveConnectedButtonGroup(
    items: List<T>,
    selected: T,
    onSelect: (T) -> Unit,
    label: (T) -> String,
    icon: (T) -> ImageVector,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    Row(
        modifier = modifier
            .fillMaxWidth()
            .selectableGroup(),
        horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        items.forEachIndexed { index, item ->
            val isSelected = item == selected
            val isFirst = index == 0
            val isLast = index == items.lastIndex

            val startRadius by animateDpAsState(
                targetValue = when {
                    isSelected -> 28.dp
                    isFirst -> 24.dp
                    else -> 8.dp
                },
                animationSpec = GubCamExpressiveMotionScheme.fastSpatialSpec(),
                label = "seg_start_$index",
            )
            val endRadius by animateDpAsState(
                targetValue = when {
                    isSelected -> 28.dp
                    isLast -> 24.dp
                    else -> 8.dp
                },
                animationSpec = GubCamExpressiveMotionScheme.fastSpatialSpec(),
                label = "seg_end_$index",
            )

            val containerColor by animateColorAsState(
                targetValue = if (isSelected) {
                    MaterialTheme.colorScheme.primaryContainer
                } else {
                    MaterialTheme.colorScheme.surfaceContainerHigh
                },
                animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
                label = "seg_bg_$index",
            )
            val contentColor by animateColorAsState(
                targetValue = if (isSelected) {
                    MaterialTheme.colorScheme.onPrimaryContainer
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
                animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
                label = "seg_fg_$index",
            )

            val shape = RoundedCornerShape(
                topStart = startRadius,
                bottomStart = startRadius,
                topEnd = endRadius,
                bottomEnd = endRadius,
            )

            Surface(
                modifier = Modifier
                    .weight(if (isSelected) 1.15f else 1f)
                    .height(52.dp)
                    .clip(shape)
                    .selectable(
                        selected = isSelected,
                        enabled = enabled,
                        role = Role.RadioButton,
                        onClick = { onSelect(item) },
                    ),
                shape = shape,
                color = containerColor,
                contentColor = contentColor,
            ) {
                Row(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(horizontal = 10.dp),
                    horizontalArrangement = Arrangement.Center,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        imageVector = icon(item),
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = label(item),
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = if (isSelected) FontWeight.Bold else FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

data class SplitMenuAction(
    val label: String,
    val icon: ImageVector,
    val supportingText: String? = null,
    val selected: Boolean = false,
    val onClick: () -> Unit,
)

/**
 * Connected expressive Split Button: leading primary action paired with a trailing
 * chevron button whose arrow rotates smoothly on expand to reveal a `DropdownMenu`.
 */
@Composable
fun ExpressiveSplitButton(
    primaryText: String,
    primaryIcon: ImageVector,
    isDestructive: Boolean,
    enabled: Boolean = true,
    onPrimaryClick: () -> Unit,
    menuItems: List<SplitMenuAction>,
    menuContentDescription: String = "More connection options",
    modifier: Modifier = Modifier,
) {
    var menuExpanded by remember { mutableStateOf(false) }

    val containerColor by animateColorAsState(
        targetValue = if (isDestructive) {
            MaterialTheme.colorScheme.error
        } else {
            MaterialTheme.colorScheme.primary
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "split_bg",
    )
    val contentColor by animateColorAsState(
        targetValue = if (isDestructive) {
            MaterialTheme.colorScheme.onError
        } else {
            MaterialTheme.colorScheme.onPrimary
        },
        animationSpec = GubCamExpressiveMotionScheme.defaultEffectsSpec(),
        label = "split_fg",
    )
    val chevronRotation by animateFloatAsState(
        targetValue = if (menuExpanded) 180f else 0f,
        animationSpec = GubCamExpressiveMotionScheme.fastSpatialSpec(),
        label = "split_chevron",
    )
    val innerCorner by animateDpAsState(
        targetValue = if (menuExpanded) 18.dp else 6.dp,
        animationSpec = GubCamExpressiveMotionScheme.fastSpatialSpec(),
        label = "split_inner_corner",
    )

    Row(
        modifier = modifier
            .fillMaxWidth()
            .height(56.dp),
        horizontalArrangement = Arrangement.spacedBy(2.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Button(
            onClick = onPrimaryClick,
            enabled = enabled,
            modifier = Modifier
                .weight(1f)
                .fillMaxHeight(),
            shape = RoundedCornerShape(
                topStart = 28.dp,
                bottomStart = 28.dp,
                topEnd = innerCorner,
                bottomEnd = innerCorner,
            ),
            colors = ButtonDefaults.buttonColors(
                containerColor = containerColor,
                contentColor = contentColor,
            ),
            contentPadding = PaddingValues(horizontal = 20.dp),
        ) {
            Icon(
                imageVector = primaryIcon,
                contentDescription = null,
                modifier = Modifier.size(20.dp),
            )
            Spacer(modifier = Modifier.width(8.dp))
            Text(
                text = primaryText,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }

        Box {
            Button(
                onClick = { menuExpanded = !menuExpanded },
                enabled = enabled,
                modifier = Modifier
                    .width(56.dp)
                    .fillMaxHeight()
                    .semantics { contentDescription = menuContentDescription },
                shape = RoundedCornerShape(
                    topStart = innerCorner,
                    bottomStart = innerCorner,
                    topEnd = 28.dp,
                    bottomEnd = 28.dp,
                ),
                colors = ButtonDefaults.buttonColors(
                    containerColor = containerColor,
                    contentColor = contentColor,
                ),
                contentPadding = PaddingValues(0.dp),
            ) {
                Icon(
                    imageVector = Icons.Rounded.KeyboardArrowDown,
                    contentDescription = null,
                    modifier = Modifier
                        .size(22.dp)
                        .rotate(chevronRotation),
                )
            }

            DropdownMenu(
                expanded = menuExpanded,
                onDismissRequest = { menuExpanded = false },
            ) {
                menuItems.forEach { action ->
                    DropdownMenuItem(
                        leadingIcon = {
                            Icon(
                                imageVector = action.icon,
                                contentDescription = null,
                                tint = if (action.selected) {
                                    MaterialTheme.colorScheme.primary
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                },
                            )
                        },
                        text = {
                            Text(
                                text = if (action.supportingText != null) {
                                    "${action.label} • ${action.supportingText}"
                                } else {
                                    action.label
                                },
                                fontWeight = if (action.selected) FontWeight.Bold else FontWeight.Normal,
                            )
                        },
                        onClick = {
                            menuExpanded = false
                            action.onClick()
                        },
                    )
                }
            }
        }
    }
}

/**
 * Calm floating horizontal quick-action dock anchored at the bottom center of the screen.
 * Holds only 4 quick actions (`Microphone`, `QR`, expandable `OLED`, `Settings`) without
 * duplicating the primary Start/Stop control.
 */
@Composable
fun ExpressiveHorizontalFloatingToolbar(
    localMuted: Boolean,
    remoteMuted: Boolean,
    expanded: Boolean,
    onToggleExpanded: () -> Unit,
    onToggleMute: () -> Unit,
    onOpenQr: () -> Unit,
    onEnterBlackout: () -> Unit,
    onOpenSettings: () -> Unit,
    muteDescription: String = "Toggle microphone",
    qrDescription: String = "Open QR Pairing",
    oledDescription: String = "OLED Blackout Mode",
    settingsDescription: String = "Open Settings",
    expandDescription: String = if (expanded) "Collapse toolbar" else "Expand toolbar",
    modifier: Modifier = Modifier,
) {
    val effectiveMuted = localMuted || remoteMuted

    Surface(
        modifier = modifier,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHighest,
        tonalElevation = 6.dp,
        shadowElevation = 8.dp,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(
                onClick = onToggleMute,
                colors = if (effectiveMuted) {
                    IconButtonDefaults.filledIconButtonColors(
                        containerColor = MaterialTheme.colorScheme.errorContainer,
                        contentColor = MaterialTheme.colorScheme.onErrorContainer,
                    )
                } else {
                    IconButtonDefaults.iconButtonColors(
                        contentColor = MaterialTheme.colorScheme.onSurface,
                    )
                },
            ) {
                Icon(
                    imageVector = if (effectiveMuted) Icons.Rounded.MicOff else Icons.Rounded.Mic,
                    contentDescription = muteDescription,
                )
            }

            IconButton(onClick = onOpenQr) {
                Icon(
                    imageVector = Icons.Rounded.QrCode2,
                    contentDescription = qrDescription,
                )
            }

            AnimatedVisibility(
                visible = expanded,
                enter = expandHorizontally(
                    animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
                ) + fadeIn(animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec()),
                exit = shrinkHorizontally(
                    animationSpec = GubCamExpressiveMotionScheme.defaultSpatialSpec(),
                ) + fadeOut(animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec()),
            ) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    IconButton(onClick = onEnterBlackout) {
                        Icon(
                            imageVector = Icons.Rounded.Bedtime,
                            contentDescription = oledDescription,
                        )
                    }

                    IconButton(onClick = onOpenSettings) {
                        Icon(
                            imageVector = Icons.Rounded.Settings,
                            contentDescription = settingsDescription,
                        )
                    }
                }
            }

            IconButton(onClick = onToggleExpanded) {
                Icon(
                    imageVector = if (expanded) Icons.Rounded.Close else Icons.Rounded.Tune,
                    contentDescription = expandDescription,
                )
            }
        }
    }
}

/**
 * Compact 3-way Theme switcher pill (`System` / `Dark` / `Light`).
 */
@Composable
fun ThemeModePill(
    current: ThemePreference,
    onSelect: (ThemePreference) -> Unit,
    modifier: Modifier = Modifier,
) {
    Surface(
        modifier = modifier,
        shape = CircleShape,
        color = MaterialTheme.colorScheme.surfaceContainerHigh,
    ) {
        Row(
            modifier = Modifier
                .padding(3.dp)
                .selectableGroup(),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ThemePreference.entries.forEach { pref ->
                val selected = pref == current
                val bg by animateColorAsState(
                    targetValue = if (selected) {
                        MaterialTheme.colorScheme.primaryContainer
                    } else {
                        Color.Transparent
                    },
                    animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec(),
                    label = "theme_pill_${pref.name}",
                )
                val fg by animateColorAsState(
                    targetValue = if (selected) {
                        MaterialTheme.colorScheme.onPrimaryContainer
                    } else {
                        MaterialTheme.colorScheme.onSurfaceVariant
                    },
                    animationSpec = GubCamExpressiveMotionScheme.fastEffectsSpec(),
                    label = "theme_fg_${pref.name}",
                )
                val icon = when (pref) {
                    ThemePreference.SYSTEM -> Icons.Rounded.BrightnessAuto
                    ThemePreference.DARK -> Icons.Rounded.DarkMode
                    ThemePreference.LIGHT -> Icons.Rounded.LightMode
                }

                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(bg)
                        .selectable(
                            selected = selected,
                            role = Role.RadioButton,
                            onClick = { onSelect(pref) },
                        )
                        .semantics { contentDescription = "Theme: ${pref.label}" },
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = icon,
                        contentDescription = null,
                        tint = fg,
                        modifier = Modifier.size(18.dp),
                    )
                }
            }
        }
    }
}
