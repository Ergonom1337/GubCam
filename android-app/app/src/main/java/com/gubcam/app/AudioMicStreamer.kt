package com.gubcam.app

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.os.Process
import android.os.SystemClock
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.abs
import kotlin.math.log10

enum class AndroidMicSourceOption(
    val label: String,
    val audioSource: Int,
    val protocolId: Int,
) {
    UNPROCESSED("UNPROCESSED", MediaRecorder.AudioSource.UNPROCESSED, 0),
    VOICE_COMM("VOICE_COMM", MediaRecorder.AudioSource.VOICE_COMMUNICATION, 4),
    VOICE_REC("VOICE_REC", MediaRecorder.AudioSource.VOICE_RECOGNITION, 1),
    MIC("MIC", MediaRecorder.AudioSource.MIC, 2),
    CAMCORDER("CAMCORDER", MediaRecorder.AudioSource.CAMCORDER, 3),
    ;

    companion object {
        fun fromNameOrDefault(name: String?): AndroidMicSourceOption {
            if (name == null) return UNPROCESSED
            return entries.firstOrNull { it.name == name } ?: UNPROCESSED
        }
    }
}

data class AudioStats(
    val connected: Boolean = false,
    val framesSent: Long = 0L,
    val peakDbfs: Float = -96f,
    val localMuted: Boolean = false,
    val remoteMuted: Boolean = false,
    val useOpus: Boolean = true,
    val activeSourceLabel: String = AndroidMicSourceOption.UNPROCESSED.label,
)

/**
 * Captures 48 kHz mono 16-bit PCM in 10 ms (480-sample / 960-byte) frames via [AudioRecord]
 * into a reusable direct [ByteBuffer] and submits them zero-copy to `NativeBridge.sendAudioPcmDirect`.
 */
class AudioMicStreamer(
    initialSource: AndroidMicSourceOption = AndroidMicSourceOption.UNPROCESSED,
    initialUseOpus: Boolean = true,
    initialMuted: Boolean = false,
    private val onStats: (AudioStats) -> Unit = {},
    private val onError: (String) -> Unit = {},
    private val onStopped: (() -> Unit)? = null,
) {
    private val running = AtomicBoolean(false)
    private val configDirty = AtomicBoolean(true)
    private val sourceDirty = AtomicBoolean(false)
    private val requestedSource = AtomicReference(initialSource)

    @Volatile
    private var useOpus: Boolean = initialUseOpus

    @Volatile
    private var localMuted: Boolean = initialMuted

    @Volatile
    private var activeSourceLabel: String = initialSource.label

    @Volatile
    private var activeRecord: AudioRecord? = null

    private var captureThread: Thread? = null

    fun setUseOpus(opus: Boolean) {
        if (useOpus != opus) {
            useOpus = opus
            configDirty.set(true)
        }
    }

    fun isUsingOpus(): Boolean = useOpus

    fun setLocalMuted(muted: Boolean) {
        localMuted = muted
    }

    fun isLocalMuted(): Boolean = localMuted

    fun setMicSource(source: AndroidMicSourceOption) {
        if (requestedSource.getAndSet(source) != source) {
            sourceDirty.set(true)
        }
    }

    fun getRequestedMicSource(): AndroidMicSourceOption = requestedSource.get()

    fun start() {
        if (!running.compareAndSet(false, true)) return
        configDirty.set(true)
        sourceDirty.set(false)
        captureThread = Thread(::captureLoop, "gubcam-audio-tx").apply {
            start()
        }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        val record = activeRecord
        try {
            record?.stop()
        } catch (t: Throwable) {
            Log.w(TAG, "Error stopping AudioRecord", t)
        }
        val t = captureThread
        try {
            t?.join(1_500L)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        captureThread = null
        // Let captureLoop()'s finally own releaseRecord() if it is still running.
        if (t?.isAlive != true) {
            releaseRecord(activeRecord)
            activeRecord = null
        }
    }

    private fun captureLoop() {
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO)
        } catch (t: Throwable) {
            Log.w(TAG, "Could not elevate audio thread priority", t)
        }

        val frameBuf = ByteBuffer.allocateDirect(FRAME_BYTES).order(ByteOrder.LITTLE_ENDIAN)
        val scratchBuf = ByteBuffer.allocateDirect(FRAME_BYTES).order(ByteOrder.LITTLE_ENDIAN)

        var record = openBestAudioRecord(requestedSource.get())
        if (record == null) {
            val wasRunning = running.getAndSet(false)
            onError("Failed to initialize AudioRecord at ${SAMPLE_RATE_HZ} Hz")
            if (wasRunning) {
                onStopped?.invoke()
            }
            return
        }
        activeRecord = record
        if (!running.get()) {
            releaseRecord(record)
            activeRecord = null
            return
        }

        var fatalExit = false
        try {
            record.startRecording()
        } catch (t: Throwable) {
            Log.e(TAG, "AudioRecord.startRecording failed", t)
            val wasRunning = running.getAndSet(false)
            onError(t.message ?: "Failed to start microphone capture")
            releaseRecord(record)
            activeRecord = null
            if (wasRunning) {
                onStopped?.invoke()
            }
            return
        }

        var wasConnected = false
        var configSentForConn = false
        var framesSent = 0L
        var lastStatsNs = SystemClock.elapsedRealtimeNanos()
        var windowPeakDbfs = -96f
        var partialFilled = 0

        try {
            while (running.get()) {
                if (sourceDirty.compareAndSet(true, false)) {
                    val desired = requestedSource.get()
                    val prevSource = AndroidMicSourceOption.entries.firstOrNull {
                        it.label == activeSourceLabel
                    } ?: desired
                    // Always stop & release the previous AudioRecord BEFORE opening the new one
                    // so OEM audio HALs that disallow concurrent capture never fail switching.
                    try {
                        record?.stop()
                    } catch (_: Throwable) {
                    }
                    releaseRecord(record)
                    record = null
                    activeRecord = null
                    partialFilled = 0
                    val replacement = openBestAudioRecord(desired) ?: openBestAudioRecord(prevSource)
                    if (replacement != null) {
                        record = replacement
                        activeRecord = replacement
                        try {
                            replacement.startRecording()
                        } catch (t: Throwable) {
                            Log.e(TAG, "Failed starting switched AudioRecord", t)
                            onError(t.message ?: "Failed to switch microphone source")
                            fatalExit = running.getAndSet(false)
                            break
                        }
                    } else {
                        onError("Microphone source ${desired.label} unavailable")
                        fatalExit = running.getAndSet(false)
                        break
                    }
                }

                val currentRecord = record ?: break
                val connected = NativeBridge.isConnected()
                if (connected && (!wasConnected || configDirty.get() || !configSentForConn)) {
                    val opus = useOpus
                    val bitrate = if (opus) DEFAULT_OPUS_BITRATE_BPS else 0
                    val ok = NativeBridge.sendAudioConfig(
                        useOpus = opus,
                        channels = CHANNELS,
                        frameSamples = FRAME_SAMPLES,
                        opusBitrateBps = bitrate,
                    )
                    configSentForConn = ok
                    if (ok) {
                        configDirty.set(false)
                    }
                } else if (!connected && wasConnected) {
                    configSentForConn = false
                }
                wasConnected = connected

                val readBytes: Int
                val targetBuf: ByteBuffer
                if (partialFilled == 0) {
                    frameBuf.clear()
                    val n = currentRecord.read(frameBuf, FRAME_BYTES, AudioRecord.READ_BLOCKING)
                    if (n < 0) {
                        if (!running.get()) break
                        Log.w(TAG, "AudioRecord.read error code: $n")
                        if (n == AudioRecord.ERROR_DEAD_OBJECT || n == AudioRecord.ERROR_INVALID_OPERATION) {
                            onError("Microphone capture interrupted (code $n)")
                            fatalExit = running.getAndSet(false)
                            break
                        }
                        continue
                    }
                    if (n == 0) continue
                    if (n == FRAME_BYTES) {
                        readBytes = FRAME_BYTES
                        targetBuf = frameBuf
                    } else {
                        partialFilled = n
                        continue
                    }
                } else {
                    val needed = FRAME_BYTES - partialFilled
                    scratchBuf.clear()
                    val n = currentRecord.read(scratchBuf, needed, AudioRecord.READ_BLOCKING)
                    if (n < 0) {
                        if (!running.get()) break
                        Log.w(TAG, "AudioRecord.read error code: $n")
                        if (n == AudioRecord.ERROR_DEAD_OBJECT || n == AudioRecord.ERROR_INVALID_OPERATION) {
                            onError("Microphone capture interrupted (code $n)")
                            fatalExit = running.getAndSet(false)
                            break
                        }
                        continue
                    }
                    if (n == 0) continue
                    scratchBuf.limit(n)
                    scratchBuf.position(0)
                    frameBuf.limit(FRAME_BYTES)
                    frameBuf.position(partialFilled)
                    frameBuf.put(scratchBuf)
                    partialFilled += n
                    if (partialFilled < FRAME_BYTES) {
                        continue
                    }
                    partialFilled = 0
                    readBytes = FRAME_BYTES
                    targetBuf = frameBuf
                }

                val ptsUs = SystemClock.elapsedRealtimeNanos() / 1_000L
                val remoteMuted = if (connected) NativeBridge.isRemoteMuted() else false
                val effectiveMuted = localMuted || remoteMuted

                val framePeakDbfs = if (connected && configSentForConn) {
                    val sent = NativeBridge.sendAudioPcmDirect(
                        buffer = targetBuf,
                        offset = 0,
                        len = readBytes,
                        ptsUs = ptsUs,
                        muted = effectiveMuted,
                    )
                    if (sent) {
                        framesSent += 1L
                    } else {
                        configSentForConn = false
                    }
                    if (effectiveMuted) -96f else NativeBridge.getLastMicPeakDbfsX100() / 100f
                } else {
                    if (effectiveMuted) -96f else computePeakDbfs(targetBuf, readBytes)
                }
                if (effectiveMuted) {
                    windowPeakDbfs = -96f
                } else if (framePeakDbfs > windowPeakDbfs) {
                    windowPeakDbfs = framePeakDbfs
                }

                val nowNs = SystemClock.elapsedRealtimeNanos()
                if (nowNs - lastStatsNs >= STATS_INTERVAL_NS) {
                    lastStatsNs = nowNs
                    val reportedPeak = windowPeakDbfs
                    windowPeakDbfs = -96f
                    onStats(
                        AudioStats(
                            connected = NativeBridge.isConnected(),
                            framesSent = framesSent,
                            peakDbfs = reportedPeak,
                            localMuted = localMuted,
                            remoteMuted = remoteMuted,
                            useOpus = useOpus,
                            activeSourceLabel = activeSourceLabel,
                        ),
                    )
                }
            }
        } finally {
            try {
                record?.stop()
            } catch (_: Throwable) {
            }
            releaseRecord(record)
            if (activeRecord === record) {
                activeRecord = null
            }
            onStats(
                AudioStats(
                    connected = false,
                    framesSent = framesSent,
                    peakDbfs = -96f,
                    localMuted = localMuted,
                    remoteMuted = false,
                    useOpus = useOpus,
                    activeSourceLabel = activeSourceLabel,
                ),
            )
            if (fatalExit) {
                onStopped?.invoke()
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun openBestAudioRecord(preferred: AndroidMicSourceOption): AudioRecord? {
        val minBufBytes = AudioRecord.getMinBufferSize(
            SAMPLE_RATE_HZ,
            CHANNEL_CONFIG,
            AUDIO_FORMAT,
        )
        if (minBufBytes <= 0) {
            Log.e(TAG, "AudioRecord.getMinBufferSize failed: $minBufBytes")
            return null
        }
        val bufferSize = maxOf(minBufBytes * 2, FRAME_BYTES * 8)

        val candidates = if (preferred == AndroidMicSourceOption.UNPROCESSED) {
            listOf(
                AndroidMicSourceOption.UNPROCESSED,
                AndroidMicSourceOption.VOICE_REC,
                AndroidMicSourceOption.MIC,
            )
        } else {
            listOf(preferred, AndroidMicSourceOption.MIC)
        }

        for (candidate in candidates) {
            try {
                val rec = AudioRecord.Builder()
                    .setAudioSource(candidate.audioSource)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AUDIO_FORMAT)
                            .setSampleRate(SAMPLE_RATE_HZ)
                            .setChannelMask(CHANNEL_CONFIG)
                            .build(),
                    )
                    .setBufferSizeInBytes(bufferSize)
                    .build()
                if (rec.state == AudioRecord.STATE_INITIALIZED) {
                    activeSourceLabel = if (candidate != preferred) {
                        "${candidate.label} (fallback)"
                    } else {
                        candidate.label
                    }
                    Log.i(TAG, "Opened AudioRecord source=$activeSourceLabel buf=$bufferSize")
                    return rec
                }
                rec.release()
            } catch (t: Throwable) {
                Log.w(TAG, "AudioRecord init failed for ${candidate.label}: ${t.message}")
            }
        }
        return null
    }

    private fun releaseRecord(record: AudioRecord?) {
        try {
            record?.release()
        } catch (t: Throwable) {
            Log.w(TAG, "Error releasing AudioRecord", t)
        }
    }

    private fun computePeakDbfs(buf: ByteBuffer, byteLen: Int): Float {
        val samples = byteLen / 2
        if (samples <= 0) return -96f
        var maxAbs = 0
        for (i in 0 until samples) {
            val s = buf.getShort(i * 2).toInt()
            val a = abs(s)
            if (a > maxAbs) maxAbs = a
        }
        if (maxAbs == 0) return -96f
        val norm = maxAbs / 32768.0
        return (20.0 * log10(norm)).toFloat().coerceIn(-96f, 0f)
    }

    companion object {
        private const val TAG = "GubCamAudio"
        const val SAMPLE_RATE_HZ = 48_000
        const val CHANNELS = 1
        const val FRAME_SAMPLES = 480 // 10 ms @ 48 kHz
        const val FRAME_BYTES = FRAME_SAMPLES * 2 // 960 bytes PCM s16le
        const val DEFAULT_OPUS_BITRATE_BPS = 64_000
        private const val CHANNEL_CONFIG = AudioFormat.CHANNEL_IN_MONO
        private const val AUDIO_FORMAT = AudioFormat.ENCODING_PCM_16BIT
        private const val STATS_INTERVAL_NS = 40_000_000L
    }
}
