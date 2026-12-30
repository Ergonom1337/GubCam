package com.gubcam.app

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Intent
import android.graphics.Path
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.DisplayMetrics
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.hypot

/**
 * Optional AccessibilityService for Mode 3B (In-App Wi-Fi Screen fallback without ADB).
 *
 * Disabled by default; users opt in explicitly from Android Accessibility settings.
 */
class GubCamAccessibilityService : AccessibilityService() {
    companion object {
        @Volatile
        var instance: GubCamAccessibilityService? = null
            private set

        @Volatile
        var onConnectionChanged: ((Boolean) -> Unit)? = null
    }

    private val gesturePoints = ArrayList<Pair<Float, Float>>(64)
    private var lastDownTimeMs: Long = 0L
    private var lastScrollGestureAtMs: Long = 0L
    private var downNormX: Float = 0f
    private var downNormY: Float = 0f
    private var lastInjectedText: String = ""

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
        onConnectionChanged?.invoke(true)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Event-driven hooks unused; input is injected on demand from the host.
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        if (instance === this) {
            instance = null
        }
        onConnectionChanged?.invoke(false)
        super.onDestroy()
    }

    fun handleScrcpyEvent(packet: ByteArray) {
        if (packet.size < 2) return
        val msgType = (packet[0].toInt() and 0xFF) or ((packet[1].toInt() and 0xFF) shl 8)
        val payload = packet.copyOfRange(2, packet.size)
        when (msgType) {
            0x0401 -> handleTouch(payload)
            0x0402 -> handleScroll(payload)
            0x0403 -> handleKeyCode(payload)
            0x0404 -> handleText(payload)
            0x0405 -> handleSystemControl(payload)
        }
    }

    private fun screenDims(): Pair<Int, Int> {
        val wm = getSystemService(WINDOW_SERVICE) as WindowManager
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(dm)
        return Pair(dm.widthPixels.coerceAtLeast(1), dm.heightPixels.coerceAtLeast(1))
    }

    private fun handleTouch(payload: ByteArray) {
        if (payload.size < 28) return
        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        val action = bb.get().toInt() and 0xFF
        bb.get() // buttons
        bb.short // pressure
        val pointerId = bb.long
        if (pointerId != -1L) return // Basic single-finger fallback
        val (w, h) = screenDims()
        val rawNx = bb.float
        val rawNy = bb.float
        if (!rawNx.isFinite() || !rawNy.isFinite()) return
        val nx = rawNx.coerceIn(0f, 1f)
        val ny = rawNy.coerceIn(0f, 1f)
        val x = (nx * w).coerceIn(0f, (w - 1).coerceAtLeast(0).toFloat())
        val y = (ny * h).coerceIn(0f, (h - 1).coerceAtLeast(0).toFloat())

        when (action) {
            0 -> { // Down
                gesturePoints.clear()
                gesturePoints.add(x to y)
                downNormX = nx
                downNormY = ny
                lastDownTimeMs = System.currentTimeMillis()
            }
            2 -> { // Move
                val last = gesturePoints.lastOrNull()
                if (last != null && hypot(x - last.first, y - last.second) >= 10f && gesturePoints.size < 64) {
                    gesturePoints.add(x to y)
                }
            }
            1 -> { // Up -> system edge gestures or fast decimated touch/swipe
                lastInjectedText = ""
                if (gesturePoints.isEmpty()) return
                val pts = ArrayList(gesturePoints)
                gesturePoints.clear()
                val elapsed = (System.currentTimeMillis() - lastDownTimeMs).coerceAtLeast(16L)
                val dx = nx - downNormX
                val dy = ny - downNormY

                // System navigation edge gestures (Android blocks dispatchGesture on nav edges).
                if (downNormY >= 0.88f && dy <= -0.07f) {
                    val globalAction = if (dy <= -0.25f && elapsed < 190L) {
                        GLOBAL_ACTION_HOME
                    } else {
                        GLOBAL_ACTION_RECENTS
                    }
                    performGlobalAction(globalAction)
                    return
                }
                if ((downNormX <= 0.06f && dx >= 0.08f) || (downNormX >= 0.94f && dx <= -0.08f)) {
                    performGlobalAction(GLOBAL_ACTION_BACK)
                    return
                }
                if (downNormY <= 0.06f && dy >= 0.08f) {
                    performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
                    return
                }

                val last = pts.last()
                if (hypot(x - last.first, y - last.second) >= 2f) {
                    pts.add(x to y)
                }
                val travelPx = hypot(x - pts[0].first, y - pts[0].second)
                if (travelPx < 18f) {
                    // Snappy tap
                    val tapPath = Path().apply {
                        moveTo(x, y)
                        lineTo(x + 0.5f, y + 0.5f)
                    }
                    dispatchSafe(tapPath, 30L)
                    return
                }

                // Decimate path to <= 24 points for crisp, responsive swipes.
                val sampled = if (pts.size <= 24) {
                    pts
                } else {
                    val step = (pts.size - 1).toFloat() / 23f
                    (0..23).map { idx -> pts[(idx * step).toInt().coerceIn(0, pts.lastIndex)] }
                }
                val duration = (elapsed / 2L).coerceIn(70L, 220L)
                val path = Path().apply {
                    moveTo(sampled[0].first, sampled[0].second)
                    for (i in 1 until sampled.size) {
                        lineTo(sampled[i].first, sampled[i].second)
                    }
                }
                dispatchSafe(path, duration)
            }
            3 -> { // Cancel
                gesturePoints.clear()
            }
        }
    }

    private fun handleScroll(payload: ByteArray) {
        if (payload.size < 20) return
        val nowMs = System.currentTimeMillis()
        // Coalesce rapid wheel ticks (> 160ms gesture duration) so a new gesture never cancels
        // an in-flight swipe (which Android interprets as a tiny DOWN+UP tap!).
        if (nowMs - lastScrollGestureAtMs < 210L) return

        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        val rawNx = bb.float
        val rawNy = bb.float
        val hscroll = bb.float
        val vscroll = bb.float
        if (!rawNx.isFinite() || !rawNy.isFinite() || !hscroll.isFinite() || !vscroll.isFinite()) return
        val nx = rawNx.coerceIn(0.15f, 0.85f)
        val ny = rawNy.coerceIn(0.18f, 0.82f)
        if (abs(hscroll) < 0.01f && abs(vscroll) < 0.01f) return
        val (w, h) = screenDims()

        val startX = nx * w
        val startY = ny * h
        val minSwipeY = maxOf(240f, h * 0.16f)
        val minSwipeX = maxOf(180f, w * 0.18f)
        val rawDx = (hscroll.coerceIn(-4f, 4f) / 4f) * (w * 0.28f)
        val rawDy = (vscroll.coerceIn(-4f, 4f) / 4f) * (h * 0.26f)

        val dx = when {
            abs(hscroll) < 0.05f -> 0f
            hscroll > 0f -> maxOf(rawDx, minSwipeX)
            else -> minOf(rawDx, -minSwipeX)
        }
        val dy = when {
            abs(vscroll) < 0.05f -> 0f
            vscroll > 0f -> maxOf(rawDy, minSwipeY)
            else -> minOf(rawDy, -minSwipeY)
        }
        if (abs(dx) < 8f && abs(dy) < 8f) return

        val endX = (startX + dx).coerceIn(24f, w - 24f)
        val endY = (startY + dy).coerceIn(48f, h - 48f)
        if (hypot(endX - startX, endY - startY) < 80f) return

        lastScrollGestureAtMs = nowMs
        val path = Path().apply {
            moveTo(startX, startY)
            lineTo(endX, endY)
        }
        dispatchSafe(path, 160L)
    }

    private fun getEditableText(node: AccessibilityNodeInfo): String {
        node.refresh()
        if (node.isPassword) {
            // Never read masked bullets (••••) back into ACTION_SET_TEXT; only edit our own tracked value.
            return lastInjectedText
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && node.isShowingHintText) {
            return ""
        }
        val txt = node.text?.toString() ?: return ""
        if (txt.isEmpty()) return ""

        // Never treat text we just injected ourselves as a placeholder.
        if (lastInjectedText.isNotEmpty() && txt == lastInjectedText) {
            return txt
        }

        val trimmed = txt.trim()
        val hintCandidates = ArrayList<String>(6)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            node.hintText?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
            node.parent?.hintText?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            node.tooltipText?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
        }
        node.labeledBy?.text?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
        node.contentDescription?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
        for (i in 0 until node.childCount) {
            node.getChild(i)?.text?.toString()?.takeIf { it.isNotBlank() }?.let { hintCandidates.add(it.trim()) }
        }
        if (hintCandidates.any { it == trimmed }) {
            return ""
        }

        // Custom EditTexts (Telegram, Chrome, Compose, Search bars) often expose placeholder text
        // via node.text while keeping selection unset (-1, -1). Do NOT wipe real text when cursor
        // is explicitly placed at position 0 (0, 0).
        if (node.textSelectionStart < 0 && node.textSelectionEnd < 0) {
            return ""
        }

        return txt
    }

    private fun setNodeTextAndCursor(node: AccessibilityNodeInfo, value: String, cursorPos: Int = value.length) {
        val clampedCursor = cursorPos.coerceIn(0, value.length)
        val args = Bundle().apply {
            putCharSequence(
                AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,
                value,
            )
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
        val selArgs = Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, clampedCursor)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, clampedCursor)
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, selArgs)
        lastInjectedText = value
    }

    private fun handleKeyCode(payload: ByteArray) {
        if (payload.size < 12) return
        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        val action = bb.get().toInt() and 0xFF
        bb.get() // flags
        bb.short // repeat
        val keyCode = bb.int
        if (action != 0) return

        when (keyCode) {
            3 -> performGlobalAction(GLOBAL_ACTION_HOME)       // KEYCODE_HOME
            4 -> performGlobalAction(GLOBAL_ACTION_BACK)       // KEYCODE_BACK
            187 -> performGlobalAction(GLOBAL_ACTION_RECENTS)  // KEYCODE_APP_SWITCH
            67 -> {                                            // KEYCODE_DEL (Backspace)
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                val cur = getEditableText(focused)
                if (cur.isEmpty()) return
                val selStart = focused.textSelectionStart
                val selEnd = focused.textSelectionEnd
                if (!focused.isPassword && selStart in 0..cur.length && selEnd in 0..cur.length) {
                    val start = minOf(selStart, selEnd)
                    val end = maxOf(selStart, selEnd)
                    if (end > start) {
                        val updated = cur.removeRange(start, end)
                        setNodeTextAndCursor(focused, updated, start)
                    } else if (start > 0) {
                        val cp = Character.codePointBefore(cur, start)
                        val delStart = (start - Character.charCount(cp)).coerceAtLeast(0)
                        val updated = cur.removeRange(delStart, start)
                        setNodeTextAndCursor(focused, updated, delStart)
                    }
                } else {
                    val cp = Character.codePointBefore(cur, cur.length)
                    val delStart = (cur.length - Character.charCount(cp)).coerceAtLeast(0)
                    setNodeTextAndCursor(focused, cur.substring(0, delStart), delStart)
                }
            }
        }
    }

    private fun handleText(payload: ByteArray) {
        if (payload.size < 2) return
        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        val len = bb.short.toInt() and 0xFFFF
        if (payload.size < 2 + len) return
        val text = String(payload, 2, len, Charsets.UTF_8)
        val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
        val existing = getEditableText(focused)
        val selStart = focused.textSelectionStart
        val selEnd = focused.textSelectionEnd
        if (!focused.isPassword && existing.isNotEmpty() && selStart in 0..existing.length && selEnd in 0..existing.length) {
            val start = minOf(selStart, selEnd)
            val end = maxOf(selStart, selEnd)
            val updated = existing.substring(0, start) + text + existing.substring(end)
            setNodeTextAndCursor(focused, updated, start + text.length)
        } else {
            setNodeTextAndCursor(focused, existing + text, existing.length + text.length)
        }
    }

    private fun rotateDeviceOrientation() {
        if (Settings.System.canWrite(this)) {
            try {
                Settings.System.putInt(contentResolver, Settings.System.ACCELEROMETER_ROTATION, 0)
                val cur = Settings.System.getInt(contentResolver, Settings.System.USER_ROTATION, 0)
                val next = if (cur == 0 || cur == 2) 1 else 0
                Settings.System.putInt(contentResolver, Settings.System.USER_ROTATION, next)
            } catch (_: Throwable) {}
        } else {
            try {
                startActivity(
                    Intent(
                        Settings.ACTION_MANAGE_WRITE_SETTINGS,
                        Uri.parse("package:$packageName"),
                    ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
            } catch (_: Throwable) {}
        }
    }

    private fun handleSystemControl(payload: ByteArray) {
        if (payload.isEmpty()) return
        when (payload[0].toInt() and 0xFF) {
            1 -> performGlobalAction(GLOBAL_ACTION_HOME)
            2 -> performGlobalAction(GLOBAL_ACTION_BACK)
            3 -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            4 -> performGlobalAction(GLOBAL_ACTION_LOCK_SCREEN)
            7 -> performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
            8 -> performGlobalAction(GLOBAL_ACTION_QUICK_SETTINGS)
            10 -> rotateDeviceOrientation()
        }
    }

    private fun dispatchSafe(path: Path, durationMs: Long) {
        try {
            val stroke = GestureDescription.StrokeDescription(path, 0, durationMs)
            val gesture = GestureDescription.Builder().addStroke(stroke).build()
            dispatchGesture(gesture, null, null)
        } catch (_: Throwable) {}
    }
}
