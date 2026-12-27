package com.gubcam.app

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.PowerManager
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean

data class HealthStreamSnapshot(
    val cpuPct: Int = 0,
    val fpsX10: Int = 0,
    val bitrateKbps: Int = 0,
    val droppedFrames: Int = 0,
)

/**
 * Periodically reports battery, temperature, thermal status, and stream telemetry
 * over Channel 5 (`MSG_DEVICE_HEALTH_REPORT`) while streaming.
 */
class DeviceHealthMonitor(
    context: Context,
    private val statsProvider: () -> HealthStreamSnapshot,
) {
    private val appContext = context.applicationContext
    private val powerManager = appContext.getSystemService(Context.POWER_SERVICE) as? PowerManager
    private val batteryFilter = IntentFilter(Intent.ACTION_BATTERY_CHANGED)
    private val running = AtomicBoolean(false)

    private var workerThread: HandlerThread? = null
    private var workerHandler: Handler? = null

    private val pollRunnable = object : Runnable {
        override fun run() {
            if (!running.get()) return
            try {
                if (NativeBridge.isConnected()) {
                    reportOnce()
                }
            } catch (t: Throwable) {
                Log.w(TAG, "Device health report failed", t)
            }
            if (running.get()) {
                workerHandler?.postDelayed(this, POLL_INTERVAL_MS)
            }
        }
    }

    fun start() {
        if (!running.compareAndSet(false, true)) return
        val thread = HandlerThread("gubcam-health").also { it.start() }
        val handler = Handler(thread.looper)
        workerThread = thread
        workerHandler = handler
        handler.postDelayed(pollRunnable, POLL_INTERVAL_MS)
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        workerHandler?.removeCallbacksAndMessages(null)
        workerThread?.quitSafely()
        workerHandler = null
        workerThread = null
    }

    private fun reportOnce() {
        val batteryIntent = try {
            appContext.registerReceiver(null, batteryFilter)
        } catch (_: Throwable) {
            null
        }
        val level = batteryIntent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = batteryIntent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
        val batteryPct = if (level >= 0 && scale > 0) {
            ((level * 100) / scale).coerceIn(0, 100)
        } else {
            0
        }
        val plugged = batteryIntent?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0
        val chargingState = plugged.coerceIn(0, 255)
        val tempDecidegC = batteryIntent?.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0) ?: 0
        val thermalStatus = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            powerManager?.currentThermalStatus ?: 0
        } else {
            0
        }

        val snap = statsProvider()
        NativeBridge.sendDeviceHealth(
            batteryPct = batteryPct,
            chargingState = chargingState,
            tempDecidegC = tempDecidegC,
            thermalStatus = thermalStatus,
            cpuPct = snap.cpuPct.coerceIn(0, 100),
            fpsX10 = snap.fpsX10.coerceIn(0, 65535),
            bitrateKbps = snap.bitrateKbps.coerceAtLeast(0),
            droppedFrames = snap.droppedFrames.coerceAtLeast(0),
        )
    }

    companion object {
        private const val TAG = "GubCamHealth"
        private const val POLL_INTERVAL_MS = 1_000L
    }
}
