package com.gubcam.app

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.graphics.Path
import android.graphics.Rect
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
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
 * Uses Android 8+ `StrokeDescription.continueStroke()` for real-time finger-follows-mouse
 * dragging/scrolling, plus editable-field keyboard controls (`Enter` send, `Shift+Enter` newline,
 * `Ctrl+A/C/X`, `Delete`, `Backspace`, arrows `←/→/↑/↓`, `Home/End`).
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

        internal const val CLIPBOARD_ORIGIN_PC = 1
        private const val MAX_CLIPBOARD_BYTES = 256 * 1024
        private const val META_SHIFT_ON = 0x01
        private const val META_CTRL_ON = 0x1000
        private const val LIVE_SEGMENT_MS = 20L
        private const val LIVE_KEEPALIVE_DELAY_MS = 120L
        private const val MAX_LIVE_KEEPALIVE_TICKS = 250 // ~30s safety cap against stuck holds
        private const val MAX_PENDING_GESTURES = 16
    }

    private data class PendingGesture(
        val startX: Float,
        val startY: Float,
        var endX: Float = startX,
        var endY: Float = startY,
        var upReceived: Boolean = false,
    )

    private val mainHandler = Handler(Looper.getMainLooper())

    // Edge-gesture buffer (used only when touch starts on system nav/status bars)
    private val gesturePoints = ArrayList<Pair<Float, Float>>(64)
    private var edgeHoldMode: Boolean = false
    private var lastDownTimeMs: Long = 0L
    private var downNormX: Float = 0f
    private var downNormY: Float = 0f

    // Real-time continueStroke() state (all accessed on main thread)
    private var liveStroke: GestureDescription.StrokeDescription? = null
    private var liveStrokeGen: Long = 0L
    private var strokeInFlight: Boolean = false
    private var liftInFlight: Boolean = false
    private val pendingGestures = ArrayDeque<PendingGesture>(8)
    private var pointerDown: Boolean = false
    private var pendingUp: Boolean = false
    private var hasPendingMove: Boolean = false
    private var strokeEndX: Float = 0f
    private var strokeEndY: Float = 0f
    private var latestX: Float = 0f
    private var latestY: Float = 0f

    private var lastScrollGestureAtMs: Long = 0L
    private var lastInjectedText: String = ""
    private var keepAliveTicks: Int = 0

    private val keepAliveRunnable = Runnable {
        if (pointerDown && !pendingUp && !strokeInFlight && liveStroke != null) {
            if (keepAliveTicks >= MAX_LIVE_KEEPALIVE_TICKS) {
                dispatchLiveContinuation(
                    toX = strokeEndX,
                    toY = strokeEndY,
                    durationMs = 12L,
                    willContinue = false,
                )
            } else {
                keepAliveTicks++
                dispatchLiveContinuation(
                    toX = strokeEndX,
                    toY = strokeEndY,
                    durationMs = 16L,
                    willContinue = true,
                )
            }
        }
    }

    /** Safely ends any active continued touch gesture (e.g., on disconnect or stream stop). */
    fun cancelActiveTouch() {
        mainHandler.post {
            mainHandler.removeCallbacks(keepAliveRunnable)
            pendingGestures.clear()
            if (edgeHoldMode) {
                resetLiveStrokeState()
            } else if (liveStroke != null) {
                pendingUp = true
                if (!strokeInFlight) {
                    dispatchLiveContinuation(strokeEndX, strokeEndY, 12L, willContinue = false)
                }
            } else {
                resetLiveStrokeState()
            }
        }
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        instance = this
        onConnectionChanged?.invoke(true)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        // Event-driven hooks unused; input is injected on demand from the host.
    }

    override fun onInterrupt() {
        resetLiveStrokeState()
    }

    override fun onDestroy() {
        resetLiveStrokeState()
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
            0x0601 -> handleClipboardSet(payload)
        }
    }

    private fun handleClipboardSet(payload: ByteArray) {
        // Wire layout (core-proto::scrcpy::ClipboardSet):
        // seq(8B LE), origin(1B), auto_paste(1B), reserved(2B), utf8_len(4B LE), utf8_bytes
        if (payload.size < 16) return
        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        bb.long // sequence_id
        val origin = bb.get().toInt() and 0xFF
        val autoPaste = bb.get().toInt() and 0xFF
        bb.short // reserved
        val len = bb.int
        if (origin != CLIPBOARD_ORIGIN_PC || len < 0 || len > MAX_CLIPBOARD_BYTES || payload.size < 16 + len) return
        val text = String(payload, 16, len, Charsets.UTF_8)
        if (text.isEmpty()) return
        try {
            val cm = getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("gubcam", text))
        } catch (_: Throwable) {}
        if (autoPaste != 0) {
            val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            if (focused != null && focused.isEditable) {
                insertTextAtCursor(focused, text)
            }
        }
    }

    private fun screenDims(): Pair<Int, Int> {
        val wm = getSystemService(WINDOW_SERVICE) as WindowManager
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(dm)
        return Pair(dm.widthPixels.coerceAtLeast(1), dm.heightPixels.coerceAtLeast(1))
    }

    private fun resetLiveStrokeState() {
        mainHandler.removeCallbacks(keepAliveRunnable)
        liveStrokeGen++
        liveStroke = null
        strokeInFlight = false
        liftInFlight = false
        pendingGestures.clear()
        pointerDown = false
        pendingUp = false
        hasPendingMove = false
        keepAliveTicks = 0
        edgeHoldMode = false
        gesturePoints.clear()
    }

    private fun drainNextPendingGesture() {
        val next = pendingGestures.removeFirstOrNull() ?: return
        startLiveStroke(next.startX, next.startY)
        val dist = hypot(next.endX - next.startX, next.endY - next.startY)
        if (dist >= 0.75f) {
            latestX = next.endX
            latestY = next.endY
            hasPendingMove = true
        }
        if (next.upReceived) {
            pendingUp = true
            pointerDown = false
            if (!strokeInFlight) {
                pumpLiveStroke()
            }
        }
    }

    private fun startLiveStroke(x: Float, y: Float) {
        mainHandler.removeCallbacks(keepAliveRunnable)
        liveStrokeGen++
        keepAliveTicks = 0
        val gen = liveStrokeGen
        val path = Path().apply { moveTo(x, y) }
        val stroke = GestureDescription.StrokeDescription(path, 0L, 16L, true)
        liveStroke = stroke
        strokeEndX = x
        strokeEndY = y
        latestX = x
        latestY = y
        pointerDown = true
        pendingUp = false
        hasPendingMove = false
        strokeInFlight = true
        dispatchLiveStroke(stroke, gen, expectContinuation = true)
    }

    private fun dispatchLiveContinuation(
        toX: Float,
        toY: Float,
        durationMs: Long,
        willContinue: Boolean,
    ) {
        val prev = liveStroke ?: return
        mainHandler.removeCallbacks(keepAliveRunnable)
        val gen = liveStrokeGen
        val dist = hypot(toX - strokeEndX, toY - strokeEndY)
        val path = Path().apply {
            moveTo(strokeEndX, strokeEndY)
            if (dist >= 0.75f) {
                lineTo(toX, toY)
            }
        }
        val next = try {
            prev.continueStroke(path, 0L, durationMs.coerceAtLeast(8L), willContinue)
        } catch (_: Throwable) {
            resetLiveStrokeState()
            return
        }
        if (willContinue) {
            liveStroke = next
            strokeEndX = if (dist >= 0.75f) toX else strokeEndX
            strokeEndY = if (dist >= 0.75f) toY else strokeEndY
            hasPendingMove = false
            strokeInFlight = true
            dispatchLiveStroke(next, gen, expectContinuation = true)
        } else {
            liveStrokeGen++
            val liftGen = liveStrokeGen
            liveStroke = null
            strokeInFlight = false
            liftInFlight = true
            pointerDown = false
            pendingUp = false
            hasPendingMove = false
            dispatchLiveStroke(next, liftGen, expectContinuation = false)
        }
    }

    private fun dispatchLiveStroke(
        stroke: GestureDescription.StrokeDescription,
        gen: Long,
        expectContinuation: Boolean,
    ) {
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        val cb = if (expectContinuation) {
            object : GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) {
                    if (gen != liveStrokeGen) return
                    strokeInFlight = false
                    pumpLiveStroke()
                }

                override fun onCancelled(gestureDescription: GestureDescription?) {
                    if (gen != liveStrokeGen) return
                    resetLiveStrokeState()
                }
            }
        } else {
            object : GestureResultCallback() {
                private fun finishLift() {
                    if (gen != liveStrokeGen) return
                    liftInFlight = false
                    drainNextPendingGesture()
                }

                override fun onCompleted(gestureDescription: GestureDescription?) = finishLift()
                override fun onCancelled(gestureDescription: GestureDescription?) = finishLift()
            }
        }
        val ok = try {
            dispatchGesture(gesture, cb, null)
        } catch (_: Throwable) {
            false
        }
        if (!ok && gen == liveStrokeGen) {
            if (expectContinuation) {
                resetLiveStrokeState()
            } else {
                liftInFlight = false
                drainNextPendingGesture()
            }
        }
    }

    private fun pumpLiveStroke() {
        if (strokeInFlight || liveStroke == null) return
        mainHandler.removeCallbacks(keepAliveRunnable)
        val dist = hypot(latestX - strokeEndX, latestY - strokeEndY)
        when {
            pendingUp -> {
                val dur = when {
                    dist >= 100f -> 60L
                    dist >= 1.0f -> 20L
                    else -> 12L
                }
                dispatchLiveContinuation(latestX, latestY, dur, willContinue = false)
            }
            hasPendingMove && dist >= 1.5f -> {
                dispatchLiveContinuation(latestX, latestY, LIVE_SEGMENT_MS, willContinue = true)
            }
            pointerDown -> {
                // Keep the continued stroke alive during stationary long-press or pause mid-scroll.
                mainHandler.postDelayed(keepAliveRunnable, LIVE_KEEPALIVE_DELAY_MS)
            }
        }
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
                // Queue rapid gestures behind any in-flight stroke or lift so fast double/triple
                // taps and swipes never cancel or overwrite an earlier gesture.
                if (liveStroke != null || liftInFlight || pendingGestures.isNotEmpty()) {
                    if (liveStroke != null && !pendingUp && pendingGestures.isEmpty()) {
                        pendingUp = true
                        if (!strokeInFlight) {
                            pumpLiveStroke()
                        }
                    }
                    pendingGestures.lastOrNull()?.let { prev ->
                        if (!prev.upReceived) {
                            prev.upReceived = true
                        }
                    }
                    if (pendingGestures.size >= MAX_PENDING_GESTURES) {
                        pendingGestures.removeFirst()
                    }
                    pendingGestures.addLast(PendingGesture(startX = x, startY = y))
                    downNormX = nx
                    downNormY = ny
                    lastDownTimeMs = System.currentTimeMillis()
                    pointerDown = true
                    edgeHoldMode = false
                    return
                }
                downNormX = nx
                downNormY = ny
                lastDownTimeMs = System.currentTimeMillis()
                // Only intercept the very outermost system gesture strips so bottom buttons
                // (e.g. Telegram voice/video record button at ny ~0.93-0.96) work with real-time
                // press-and-hold via continueStroke().
                val isSystemEdge = ny >= 0.975f || ny <= 0.03f || nx <= 0.025f || nx >= 0.975f
                if (isSystemEdge) {
                    edgeHoldMode = true
                    pointerDown = true
                    gesturePoints.clear()
                    gesturePoints.add(x to y)
                } else {
                    edgeHoldMode = false
                    startLiveStroke(x, y)
                }
            }
            2 -> { // Move
                if (!pointerDown) return
                if (edgeHoldMode) {
                    val last = gesturePoints.lastOrNull()
                    if (last != null && hypot(x - last.first, y - last.second) >= 10f && gesturePoints.size < 64) {
                        gesturePoints.add(x to y)
                    }
                    return
                }
                if (pendingGestures.isNotEmpty()) {
                    val tail = pendingGestures.last()
                    if (!tail.upReceived) {
                        tail.endX = x
                        tail.endY = y
                    }
                    return
                }
                latestX = x
                latestY = y
                hasPendingMove = true
                keepAliveTicks = 0
                if (!strokeInFlight && liveStroke != null) {
                    pumpLiveStroke()
                }
            }
            1 -> { // Up
                if (pendingGestures.isNotEmpty()) {
                    val tail = pendingGestures.last()
                    if (!tail.upReceived) {
                        tail.endX = x
                        tail.endY = y
                        tail.upReceived = true
                    }
                    pointerDown = false
                    return
                }
                if (edgeHoldMode) {
                    edgeHoldMode = false
                    pointerDown = false
                    if (gesturePoints.isEmpty()) return
                    val pts = ArrayList(gesturePoints)
                    gesturePoints.clear()
                    val elapsed = (System.currentTimeMillis() - lastDownTimeMs).coerceAtLeast(16L)
                    val dx = nx - downNormX
                    val dy = ny - downNormY

                    // System navigation edge gestures (Android blocks dispatchGesture on nav edges).
                    if (downNormY >= 0.975f && dy <= -0.07f) {
                        val globalAction = if (dy <= -0.25f && elapsed < 190L) {
                            GLOBAL_ACTION_HOME
                        } else {
                            GLOBAL_ACTION_RECENTS
                        }
                        performGlobalAction(globalAction)
                        return
                    }
                    if ((downNormX <= 0.025f && dx >= 0.08f) || (downNormX >= 0.975f && dx <= -0.08f)) {
                        performGlobalAction(GLOBAL_ACTION_BACK)
                        return
                    }
                    if (downNormY <= 0.03f && dy >= 0.08f) {
                        performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
                        return
                    }

                    val last = pts.last()
                    if (hypot(x - last.first, y - last.second) >= 2f) {
                        pts.add(x to y)
                    }
                    val travelPx = hypot(x - pts[0].first, y - pts[0].second)
                    if (travelPx < 18f) {
                        val tapPath = Path().apply {
                            moveTo(x, y)
                            lineTo(x + 0.5f, y + 0.5f)
                        }
                        val holdDur = if (elapsed >= 350L) elapsed.coerceIn(450L, 1500L) else 30L
                        dispatchSafe(tapPath, holdDur)
                        return
                    }
                    val duration = (elapsed / 2L).coerceIn(70L, 220L)
                    val path = Path().apply {
                        moveTo(pts[0].first, pts[0].second)
                        for (i in 1 until pts.size) {
                            lineTo(pts[i].first, pts[i].second)
                        }
                    }
                    dispatchSafe(path, duration)
                    return
                }

                if (!pointerDown && liveStroke == null) return
                latestX = x
                latestY = y
                pendingUp = true
                if (liveStroke == null) {
                    resetLiveStrokeState()
                } else if (!strokeInFlight) {
                    pumpLiveStroke()
                }
            }
            3 -> { // Cancel
                if (pendingGestures.isNotEmpty()) {
                    pendingGestures.last().upReceived = true
                    pointerDown = false
                }
                if (edgeHoldMode) {
                    resetLiveStrokeState()
                } else if (liveStroke != null) {
                    pendingUp = true
                    if (!strokeInFlight) {
                        pumpLiveStroke()
                    }
                } else if (pendingGestures.isEmpty()) {
                    resetLiveStrokeState()
                }
            }
        }
    }

    private fun handleScroll(payload: ByteArray) {
        if (payload.size < 20) return
        if (pointerDown || liveStroke != null) return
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

        // On API 26+ (minSdk = 26), standard EditText sets isShowingHintText = true above.
        // For custom fields that mirror hintText into node.text without setting isShowingHintText,
        // only treat it as placeholder when selection is unset (-1, -1) AND text equals hintText.
        // Never wipe real text when a cursor/selection is present or when hintText doesn't match.
        if (node.textSelectionStart < 0 && node.textSelectionEnd < 0 && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val hint = node.hintText?.toString()?.trim()
            if (!hint.isNullOrEmpty() && txt.trim() == hint) {
                return ""
            }
        }

        return txt
    }

    private fun snapToCodePointBoundary(text: String, pos: Int): Int {
        val clamped = pos.coerceIn(0, text.length)
        return if (clamped in 1 until text.length && Character.isLowSurrogate(text[clamped])) {
            clamped - 1
        } else {
            clamped
        }
    }

    private fun setNodeSelection(node: AccessibilityNodeInfo, start: Int, end: Int = start) {
        val selArgs = Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, start)
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, end)
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, selArgs)
    }

    private fun setNodeTextAndCursor(node: AccessibilityNodeInfo, value: String, cursorPos: Int = value.length) {
        val clampedCursor = snapToCodePointBoundary(value, cursorPos)
        val args = Bundle().apply {
            putCharSequence(
                AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,
                value,
            )
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
        setNodeSelection(node, clampedCursor, clampedCursor)
        lastInjectedText = value
    }

    private fun insertTextAtCursor(focused: AccessibilityNodeInfo, text: String) {
        val existing = getEditableText(focused)
        val selStart = focused.textSelectionStart
        val selEnd = focused.textSelectionEnd
        if (!focused.isPassword && existing.isNotEmpty() && selStart in 0..existing.length && selEnd in 0..existing.length) {
            val start = snapToCodePointBoundary(existing, minOf(selStart, selEnd))
            val end = snapToCodePointBoundary(existing, maxOf(selStart, selEnd))
            val updated = existing.substring(0, start) + text + existing.substring(end)
            setNodeTextAndCursor(focused, updated, start + text.length)
        } else {
            setNodeTextAndCursor(focused, existing + text, existing.length + text.length)
        }
    }

    /**
     * Finds a clickable Send button tightly associated with the focused input (within at most 3
     * ancestor containers and spatially aligned in the same composer band) so Enter never clicks
     * an unrelated Send button in another part of the screen.
     */
    private fun findAssociatedSendButton(focused: AccessibilityNodeInfo): AccessibilityNodeInfo? {
        val focusRect = Rect()
        focused.getBoundsInScreen(focusRect)
        val hasBounds = !focusRect.isEmpty
        val bandSlack = if (hasBounds) focusRect.height().coerceAtLeast(120) else 0

        var ancestor: AccessibilityNodeInfo? = focused.parent
        var depth = 0
        while (ancestor != null && depth < 3) {
            val queue = ArrayDeque<AccessibilityNodeInfo>()
            queue.add(ancestor)
            var visited = 0
            while (queue.isNotEmpty() && visited < 40) {
                val node = queue.removeFirst()
                visited++
                if (node == focused) continue
                if (node.isClickable && node.isEnabled && node.isVisibleToUser && !node.isEditable) {
                    val desc = node.contentDescription?.toString()?.trim()?.lowercase() ?: ""
                    val txt = node.text?.toString()?.trim()?.lowercase() ?: ""
                    val isSendLabel = desc == "send" || desc == "отправить" ||
                        desc == "send message" || desc == "отправить сообщение" ||
                        txt == "send" || txt == "отправить"
                    if (isSendLabel) {
                        if (!hasBounds) return node
                        val btnRect = Rect()
                        node.getBoundsInScreen(btnRect)
                        val verticallyAligned = !btnRect.isEmpty &&
                            btnRect.bottom >= focusRect.top - bandSlack &&
                            btnRect.top <= focusRect.bottom + bandSlack
                        if (verticallyAligned) return node
                    }
                }
                for (i in 0 until node.childCount) {
                    node.getChild(i)?.let { queue.add(it) }
                }
            }
            ancestor = ancestor.parent
            depth++
        }
        return null
    }

    private fun advanceCodePoints(text: String, lineStart: Int, lineEnd: Int, codePoints: Int): Int {
        var idx = snapToCodePointBoundary(text, lineStart)
        val safeEnd = snapToCodePointBoundary(text, lineEnd)
        var remaining = codePoints
        while (remaining > 0 && idx < safeEnd) {
            val cp = Character.codePointAt(text, idx)
            idx = (idx + Character.charCount(cp)).coerceAtMost(safeEnd)
            remaining--
        }
        return snapToCodePointBoundary(text, idx)
    }

    private fun moveCursorVertical(text: String, pos: Int, moveUp: Boolean): Int {
        val safePos = snapToCodePointBoundary(text, pos)
        val curLineStart = text.lastIndexOf('\n', (safePos - 1).coerceAtLeast(0)).let {
            if (safePos == 0 || it < 0) 0 else it + 1
        }
        val colCodePoints = text.codePointCount(curLineStart, safePos)
        if (moveUp) {
            if (curLineStart == 0) return 0
            val prevLineEnd = curLineStart - 1
            val prevLineStart = text.lastIndexOf('\n', (prevLineEnd - 1).coerceAtLeast(0)).let {
                if (prevLineEnd == 0 || it < 0) 0 else it + 1
            }
            return advanceCodePoints(text, prevLineStart, prevLineEnd, colCodePoints)
        } else {
            val curLineEnd = text.indexOf('\n', safePos)
            if (curLineEnd < 0) return text.length
            val nextLineStart = curLineEnd + 1
            val nextLineEnd = text.indexOf('\n', nextLineStart).let {
                if (it < 0) text.length else it
            }
            return advanceCodePoints(text, nextLineStart, nextLineEnd, colCodePoints)
        }
    }

    private fun handleCursorMove(focused: AccessibilityNodeInfo, keyCode: Int, shift: Boolean) {
        val cur = getEditableText(focused)
        if (cur.isEmpty()) return
        val rawStart = focused.textSelectionStart
        val rawEnd = focused.textSelectionEnd
        val selStart = snapToCodePointBoundary(cur, if (rawStart in 0..cur.length) rawStart else cur.length)
        val selEnd = snapToCodePointBoundary(cur, if (rawEnd in 0..cur.length) rawEnd else selStart)
        val hasSelection = selStart != selEnd

        val target = when (keyCode) {
            21 -> { // KEYCODE_DPAD_LEFT
                if (hasSelection && !shift) {
                    minOf(selStart, selEnd)
                } else if (selEnd > 0) {
                    val cp = Character.codePointBefore(cur, selEnd)
                    snapToCodePointBoundary(cur, selEnd - Character.charCount(cp))
                } else {
                    0
                }
            }
            22 -> { // KEYCODE_DPAD_RIGHT
                if (hasSelection && !shift) {
                    maxOf(selStart, selEnd)
                } else if (selEnd < cur.length) {
                    val cp = Character.codePointAt(cur, selEnd)
                    snapToCodePointBoundary(cur, selEnd + Character.charCount(cp))
                } else {
                    cur.length
                }
            }
            19 -> moveCursorVertical(cur, if (hasSelection && !shift) minOf(selStart, selEnd) else selEnd, moveUp = true)
            20 -> moveCursorVertical(cur, if (hasSelection && !shift) maxOf(selStart, selEnd) else selEnd, moveUp = false)
            122 -> { // KEYCODE_MOVE_HOME
                val p = selEnd.coerceIn(0, cur.length)
                if (p == 0) 0 else cur.lastIndexOf('\n', p - 1).let { if (it < 0) 0 else it + 1 }
            }
            123 -> { // KEYCODE_MOVE_END
                val p = selEnd.coerceIn(0, cur.length)
                cur.indexOf('\n', p).let { if (it < 0) cur.length else it }
            }
            else -> return
        }
        val safeTarget = snapToCodePointBoundary(cur, target)

        if (shift) {
            setNodeSelection(focused, selStart, safeTarget)
        } else {
            setNodeSelection(focused, safeTarget, safeTarget)
        }
    }

    private fun handleKeyCode(payload: ByteArray) {
        if (payload.size < 12) return
        val bb = ByteBuffer.wrap(payload).order(ByteOrder.LITTLE_ENDIAN)
        val action = bb.get().toInt() and 0xFF
        bb.get() // flags
        bb.short // repeat
        val keyCode = bb.int
        val metaState = bb.int
        if (action != 0) return

        val shift = (metaState and META_SHIFT_ON) != 0
        val ctrl = (metaState and META_CTRL_ON) != 0

        if (ctrl) {
            val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
            when (keyCode) {
                29 -> { // Ctrl+A (Select All)
                    val cur = getEditableText(focused)
                    if (cur.isNotEmpty()) {
                        setNodeSelection(focused, 0, cur.length)
                    }
                    return
                }
                31 -> { // Ctrl+C (Copy)
                    focused.performAction(AccessibilityNodeInfo.ACTION_COPY)
                    return
                }
                52 -> { // Ctrl+X (Cut)
                    focused.performAction(AccessibilityNodeInfo.ACTION_CUT)
                    lastInjectedText = ""
                    return
                }
            }
        }

        when (keyCode) {
            3 -> performGlobalAction(GLOBAL_ACTION_HOME)       // KEYCODE_HOME
            4 -> performGlobalAction(GLOBAL_ACTION_BACK)       // KEYCODE_BACK
            187 -> performGlobalAction(GLOBAL_ACTION_RECENTS)  // KEYCODE_APP_SWITCH
            279 -> {                                           // KEYCODE_PASTE
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                focused.performAction(AccessibilityNodeInfo.ACTION_PASTE)
            }
            66 -> {                                            // KEYCODE_ENTER
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                if (shift) {
                    // Shift+Enter: always insert a newline at the cursor.
                    insertTextAtCursor(focused, "\n")
                } else if (focused.isMultiLine) {
                    // Multiline chat box (Telegram/WhatsApp/Discord): prefer a Send button in
                    // the same composer container, then IME Enter, else newline.
                    val sendBtn = findAssociatedSendButton(focused)
                    if (sendBtn != null && sendBtn.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                        lastInjectedText = ""
                        return
                    }
                    val imeSent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        focused.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
                    } else {
                        false
                    }
                    if (imeSent) {
                        lastInjectedText = ""
                        return
                    }
                    if (focused.isEditable) {
                        insertTextAtCursor(focused, "\n")
                    }
                } else {
                    // Single-line field (Search/URL/Login): always submit via IME Enter first
                    // so Enter never clicks a Send button belonging to another form.
                    val imeSent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        focused.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
                    } else {
                        false
                    }
                    if (imeSent) {
                        lastInjectedText = ""
                        return
                    }
                    val sendBtn = findAssociatedSendButton(focused)
                    if (sendBtn != null && sendBtn.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                        lastInjectedText = ""
                        return
                    }
                    if (focused.isEditable) {
                        insertTextAtCursor(focused, "\n")
                    }
                }
            }
            19, 20, 21, 22, 122, 123 -> {                      // Arrows + Home/End
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                handleCursorMove(focused, keyCode, shift)
            }
            67 -> {                                            // KEYCODE_DEL (Backspace)
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                if (!focused.isEditable) return
                val cur = getEditableText(focused)
                if (cur.isEmpty()) return
                val rawStart = focused.textSelectionStart
                val rawEnd = focused.textSelectionEnd
                if (!focused.isPassword && rawStart in 0..cur.length && rawEnd in 0..cur.length) {
                    val selStart = snapToCodePointBoundary(cur, rawStart)
                    val selEnd = snapToCodePointBoundary(cur, rawEnd)
                    val start = minOf(selStart, selEnd)
                    val end = maxOf(selStart, selEnd)
                    if (end > start) {
                        val updated = cur.removeRange(start, end)
                        setNodeTextAndCursor(focused, updated, start)
                    } else if (start > 0) {
                        val cp = Character.codePointBefore(cur, start)
                        val delStart = snapToCodePointBoundary(cur, start - Character.charCount(cp))
                        val updated = cur.removeRange(delStart, start)
                        setNodeTextAndCursor(focused, updated, delStart)
                    }
                } else {
                    val cp = Character.codePointBefore(cur, cur.length)
                    val delStart = snapToCodePointBoundary(cur, cur.length - Character.charCount(cp))
                    setNodeTextAndCursor(focused, cur.substring(0, delStart), delStart)
                }
            }
            112 -> {                                           // KEYCODE_FORWARD_DEL (Delete)
                val focused = findFocus(AccessibilityNodeInfo.FOCUS_INPUT) ?: return
                if (!focused.isEditable) return
                val cur = getEditableText(focused)
                if (cur.isEmpty()) return
                val rawStart = focused.textSelectionStart
                val rawEnd = focused.textSelectionEnd
                if (!focused.isPassword && rawStart in 0..cur.length && rawEnd in 0..cur.length) {
                    val selStart = snapToCodePointBoundary(cur, rawStart)
                    val selEnd = snapToCodePointBoundary(cur, rawEnd)
                    val start = minOf(selStart, selEnd)
                    val end = maxOf(selStart, selEnd)
                    if (end > start) {
                        val updated = cur.removeRange(start, end)
                        setNodeTextAndCursor(focused, updated, start)
                    } else if (start < cur.length) {
                        val cp = Character.codePointAt(cur, start)
                        val delEnd = snapToCodePointBoundary(cur, start + Character.charCount(cp))
                        val updated = cur.removeRange(start, delEnd)
                        setNodeTextAndCursor(focused, updated, start)
                    }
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
        if (!focused.isEditable) return
        insertTextAtCursor(focused, text)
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
