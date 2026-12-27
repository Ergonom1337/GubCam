package com.gubcam.app.ui

import android.app.Activity
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

/**
 * Pure `#000000` OLED Blackout overlay to cut display power draw & heat during long streams
 * without interrupting Camera/Audio/Screen pipelines.
 *
 * - Forces window `screenBrightness = 0.01f` while active and restores the original brightness on dispose.
 * - Slowly drifts the dim status indicator by `±24.dp` to prevent OLED burn-in.
 * - Consumes single taps; double-tap anywhere or press Back to wake.
 */
@Composable
fun OledBlackoutOverlay(
    strings: GubCamStrings,
    modeLabel: String,
    isStreaming: Boolean,
    muted: Boolean,
    onWake: () -> Unit,
) {
    val view = LocalView.current

    DisposableEffect(Unit) {
        val window = (view.context as? Activity)?.window
        val originalBrightness = window?.attributes?.screenBrightness
            ?: WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_NONE
        if (window != null) {
            val lp = window.attributes
            lp.screenBrightness = 0.15f
            window.attributes = lp
        }
        onDispose {
            if (window != null) {
                val lp = window.attributes
                lp.screenBrightness = originalBrightness
                window.attributes = lp
            }
        }
    }

    BackHandler { onWake() }

    val driftTransition = rememberInfiniteTransition(label = "oled_drift")
    val driftX by driftTransition.animateFloat(
        initialValue = -24f,
        targetValue = 24f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 19_000, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "oled_drift_x",
    )
    val driftY by driftTransition.animateFloat(
        initialValue = -24f,
        targetValue = 24f,
        animationSpec = infiniteRepeatable(
            animation = tween(durationMillis = 27_000, easing = LinearEasing),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "oled_drift_y",
    )

    val dimText = Color.White.copy(alpha = 0.80f)
    val statusDotColor = when {
        muted -> Color(0xFFE57373).copy(alpha = 0.90f)
        isStreaming -> Color(0xFF81C784).copy(alpha = 0.90f)
        else -> Color.White.copy(alpha = 0.72f)
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
            .semantics {
                contentDescription = strings.oledA11yDescription
            }
            .pointerInput(Unit) {
                detectTapGestures(
                    onTap = { /* Intentionally consumed so single accidental taps never wake */ },
                    onDoubleTap = { onWake() },
                )
            },
        contentAlignment = Alignment.Center,
    ) {
        Column(
            modifier = Modifier
                .offset {
                    IntOffset(
                        x = driftX.dp.toPx().roundToInt(),
                        y = driftY.dp.toPx().roundToInt(),
                    )
                }
                .padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(8.dp)
                        .clip(CircleShape)
                        .background(statusDotColor),
                )
                Text(
                    text = buildString {
                        append(modeLabel)
                        if (isStreaming) append(" • ${strings.liveBadge}")
                        if (muted) append(" • ${strings.mutedBadge.uppercase()}")
                    },
                    style = MaterialTheme.typography.labelMedium,
                    fontWeight = FontWeight.Medium,
                    color = dimText,
                )
            }
            Text(
                text = strings.oledWakeHint,
                style = MaterialTheme.typography.bodySmall,
                color = dimText,
            )
        }
    }
}
