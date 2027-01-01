package com.gubcam.app

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Shared state/callback bridge allowing [MainActivity] to observe [GubCamAudioService]
 * without brittle service binding races during background/screen-off operation.
 */
object GubCamAudioServiceBus {
    val isRunning = AtomicBoolean(false)

    @Volatile
    var onStats: ((AudioStats) -> Unit)? = null

    @Volatile
    var onError: ((String) -> Unit)? = null

    @Volatile
    var onMuteChanged: ((Boolean) -> Unit)? = null

    @Volatile
    var onStoppedFromNotification: (() -> Unit)? = null

    @Volatile
    var activeService: GubCamAudioService? = null
}

/**
 * Persistent microphone ForegroundService holding a `PARTIAL_WAKE_LOCK` so Audio-Only mode
 * continues streaming uninterrupted with the display turned off.
 */
class GubCamAudioService : Service() {
    private val jniExecutor = java.util.concurrent.Executors.newSingleThreadExecutor { r ->
        Thread(r, "gubcam-audio-svc-jni").apply { isDaemon = true }
    }
    private var wakeLock: PowerManager.WakeLock? = null
    private var audioStreamer: AudioMicStreamer? = null
    private var currentMuted: Boolean = false
    private var currentUseOpus: Boolean = true
    private var currentSource: AndroidMicSourceOption = AndroidMicSourceOption.UNPROCESSED

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        GubCamAudioServiceBus.activeService = this
        ensureNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val action = intent?.action ?: ACTION_START
        when (action) {
            ACTION_START -> {
                currentUseOpus = intent?.getBooleanExtra(EXTRA_USE_OPUS, currentUseOpus) ?: currentUseOpus
                currentMuted = intent?.getBooleanExtra(EXTRA_MUTED, currentMuted) ?: currentMuted
                val sourceName = intent?.getStringExtra(EXTRA_MIC_SOURCE)
                currentSource = AndroidMicSourceOption.fromNameOrDefault(sourceName)

                // Promote promptly to satisfy Android 12+/14+/15 foreground service timeouts.
                if (!enterForeground(buildNotification())) {
                    stopCaptureAndRelease()
                    stopSelf()
                    return START_NOT_STICKY
                }
                acquireWakeLock()
                startOrUpdateStreamer()
                jniExecutor.execute {
                    try {
                        NativeBridge.sendMuteState(currentMuted)
                    } catch (_: Throwable) {}
                }
                GubCamAudioServiceBus.isRunning.set(true)
            }

            ACTION_TOGGLE_MUTE -> {
                val nextMuted = !currentMuted
                applyMute(nextMuted)
            }

            ACTION_SET_MUTE -> {
                val nextMuted = intent?.getBooleanExtra(EXTRA_MUTED, currentMuted) ?: currentMuted
                applyMute(nextMuted)
            }

            ACTION_SET_CODEC -> {
                val opus = intent?.getBooleanExtra(EXTRA_USE_OPUS, currentUseOpus) ?: currentUseOpus
                currentUseOpus = opus
                audioStreamer?.setUseOpus(opus)
                updateNotification()
            }

            ACTION_SET_SOURCE -> {
                val source = AndroidMicSourceOption.fromNameOrDefault(
                    intent?.getStringExtra(EXTRA_MIC_SOURCE),
                )
                currentSource = source
                audioStreamer?.setMicSource(source)
                updateNotification()
            }

            ACTION_STOP -> {
                val fromNotification = intent?.getBooleanExtra(EXTRA_FROM_NOTIFICATION, false) ?: false
                stopCaptureAndRelease()
                if (fromNotification) {
                    GubCamAudioServiceBus.onStoppedFromNotification?.invoke()
                }
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                    stopForeground(STOP_FOREGROUND_REMOVE)
                } else {
                    @Suppress("DEPRECATION")
                    stopForeground(true)
                }
                stopSelf()
            }
        }
        return START_NOT_STICKY
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        stopCaptureAndRelease()
        GubCamAudioServiceBus.onStoppedFromNotification?.invoke()
        try {
            NativeBridge.disconnect()
        } catch (_: Throwable) {}
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        if (GubCamAudioServiceBus.activeService === this) {
            GubCamAudioServiceBus.activeService = null
        }
        stopCaptureAndRelease()
        jniExecutor.shutdownNow()
        super.onDestroy()
    }

    private fun startOrUpdateStreamer() {
        val existing = audioStreamer
        if (existing != null) {
            existing.setUseOpus(currentUseOpus)
            existing.setLocalMuted(currentMuted)
            existing.setMicSource(currentSource)
            updateNotification()
            return
        }

        val streamer = AudioMicStreamer(
            initialSource = currentSource,
            initialUseOpus = currentUseOpus,
            initialMuted = currentMuted,
            onStats = { stats ->
                GubCamAudioServiceBus.onStats?.invoke(stats)
            },
            onError = { err ->
                GubCamAudioServiceBus.onError?.invoke(err)
            },
            onStopped = {
                stopCaptureAndRelease()
                GubCamAudioServiceBus.onStoppedFromNotification?.invoke()
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                    stopForeground(STOP_FOREGROUND_REMOVE)
                } else {
                    @Suppress("DEPRECATION")
                    stopForeground(true)
                }
                stopSelf()
            },
        )
        audioStreamer = streamer
        streamer.start()
        updateNotification()
    }

    private fun applyMute(muted: Boolean) {
        currentMuted = muted
        audioStreamer?.setLocalMuted(muted)
        jniExecutor.execute {
            try {
                NativeBridge.sendMuteState(muted)
            } catch (_: Throwable) {}
        }
        GubCamAudioServiceBus.onMuteChanged?.invoke(muted)
        updateNotification()
    }

    private fun applyCodec(opus: Boolean) {
        currentUseOpus = opus
        audioStreamer?.setUseOpus(opus)
        updateNotification()
    }

    private fun applySource(source: AndroidMicSourceOption) {
        currentSource = source
        audioStreamer?.setMicSource(source)
        updateNotification()
    }

    private fun stopCaptureAndRelease() {
        GubCamAudioServiceBus.isRunning.set(false)
        audioStreamer?.stop()
        audioStreamer = null
        releaseWakeLock()
    }

    private fun enterForeground(notification: Notification): Boolean {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            true
        } catch (t: SecurityException) {
            Log.e(TAG, "Missing permission for microphone foreground service", t)
            GubCamAudioServiceBus.onError?.invoke("Microphone permission required for Audio-Only service")
            false
        } catch (t: Throwable) {
            Log.e(TAG, "Failed entering foreground", t)
            GubCamAudioServiceBus.onError?.invoke(t.message ?: "Failed starting audio service")
            false
        }
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        val lock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, WAKE_LOCK_TAG).apply {
            setReferenceCounted(false)
        }
        try {
            lock.acquire(6 * 60 * 60 * 1000L)
            wakeLock = lock
        } catch (t: Throwable) {
            Log.w(TAG, "Failed acquiring PARTIAL_WAKE_LOCK", t)
        }
    }

    private fun releaseWakeLock() {
        try {
            wakeLock?.let {
                if (it.isHeld) it.release()
            }
        } catch (t: Throwable) {
            Log.w(TAG, "Failed releasing PARTIAL_WAKE_LOCK", t)
        } finally {
            wakeLock = null
        }
    }

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java) ?: return
            val existing = nm.getNotificationChannel(CHANNEL_ID)
            if (existing != null) return
            val channel = NotificationChannel(
                CHANNEL_ID,
                "GubCam Audio-Only Stream",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = "Keeps microphone streaming active when the screen is off"
                setShowBadge(false)
            }
            nm.createNotificationChannel(channel)
        }
    }

    private fun updateNotification() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        nm.notify(NOTIFICATION_ID, buildNotification())
    }

    private fun buildNotification(): Notification {
        val openIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val openPending = PendingIntent.getActivity(
            this,
            0,
            openIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val toggleMuteIntent = Intent(this, GubCamAudioService::class.java).apply {
            action = ACTION_TOGGLE_MUTE
        }
        val toggleMutePending = PendingIntent.getService(
            this,
            1,
            toggleMuteIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val stopIntent = Intent(this, GubCamAudioService::class.java).apply {
            action = ACTION_STOP
            putExtra(EXTRA_FROM_NOTIFICATION, true)
        }
        val stopPending = PendingIntent.getService(
            this,
            2,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        val codecLabel = if (currentUseOpus) "Opus 10ms" else "PCM 48kHz"
        val statusText = if (currentMuted) {
            "Muted • $codecLabel • ${currentSource.label}"
        } else {
            "Streaming • $codecLabel • ${currentSource.label}"
        }

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_btn_speak_now)
            .setContentTitle("GubCam Audio-Only Mic")
            .setContentText(statusText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(openPending)
            .addAction(
                if (currentMuted) android.R.drawable.ic_lock_silent_mode_off else android.R.drawable.ic_lock_silent_mode,
                if (currentMuted) "Unmute" else "Mute",
                toggleMutePending,
            )
            .addAction(
                android.R.drawable.ic_menu_close_clear_cancel,
                "Stop",
                stopPending,
            )
            .build()
    }

    companion object {
        private const val TAG = "GubCamAudioService"
        private const val CHANNEL_ID = "gubcam_audio_channel"
        private const val NOTIFICATION_ID = 4201
        private const val WAKE_LOCK_TAG = "gubcam:audio_only_wakelock"

        const val ACTION_START = "com.gubcam.app.action.AUDIO_START"
        const val ACTION_STOP = "com.gubcam.app.action.AUDIO_STOP"
        const val ACTION_TOGGLE_MUTE = "com.gubcam.app.action.AUDIO_TOGGLE_MUTE"
        const val ACTION_SET_MUTE = "com.gubcam.app.action.AUDIO_SET_MUTE"
        const val ACTION_SET_CODEC = "com.gubcam.app.action.AUDIO_SET_CODEC"
        const val ACTION_SET_SOURCE = "com.gubcam.app.action.AUDIO_SET_SOURCE"

        const val EXTRA_USE_OPUS = "use_opus"
        const val EXTRA_MUTED = "muted"
        const val EXTRA_MIC_SOURCE = "mic_source"
        const val EXTRA_FROM_NOTIFICATION = "from_notification"

        fun start(
            context: Context,
            useOpus: Boolean,
            source: AndroidMicSourceOption,
            muted: Boolean,
        ) {
            val intent = Intent(context, GubCamAudioService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_USE_OPUS, useOpus)
                putExtra(EXTRA_MIC_SOURCE, source.name)
                putExtra(EXTRA_MUTED, muted)
            }
            try {
                ContextCompat.startForegroundService(context, intent)
            } catch (t: Throwable) {
                Log.w(TAG, "Cannot start audio foreground service from current state", t)
                GubCamAudioServiceBus.onError?.invoke(t.message ?: "Audio service start blocked")
            }
        }

        fun setMuted(context: Context, muted: Boolean) {
            GubCamAudioServiceBus.activeService?.let {
                it.applyMute(muted)
                return
            }
            if (!GubCamAudioServiceBus.isRunning.get()) return
            try {
                val intent = Intent(context, GubCamAudioService::class.java).apply {
                    action = ACTION_SET_MUTE
                    putExtra(EXTRA_MUTED, muted)
                }
                context.startService(intent)
            } catch (_: Throwable) {}
        }

        fun setCodec(context: Context, useOpus: Boolean) {
            GubCamAudioServiceBus.activeService?.let {
                it.applyCodec(useOpus)
                return
            }
            if (!GubCamAudioServiceBus.isRunning.get()) return
            try {
                val intent = Intent(context, GubCamAudioService::class.java).apply {
                    action = ACTION_SET_CODEC
                    putExtra(EXTRA_USE_OPUS, useOpus)
                }
                context.startService(intent)
            } catch (_: Throwable) {}
        }

        fun setSource(context: Context, source: AndroidMicSourceOption) {
            GubCamAudioServiceBus.activeService?.let {
                it.applySource(source)
                return
            }
            if (!GubCamAudioServiceBus.isRunning.get()) return
            try {
                val intent = Intent(context, GubCamAudioService::class.java).apply {
                    action = ACTION_SET_SOURCE
                    putExtra(EXTRA_MIC_SOURCE, source.name)
                }
                context.startService(intent)
            } catch (_: Throwable) {}
        }

        fun stop(context: Context) {
            try {
                context.stopService(Intent(context, GubCamAudioService::class.java))
            } catch (_: Throwable) {}
        }
    }
}
