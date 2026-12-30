package com.gubcam.app

import android.content.Context
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build
import android.util.Log
import java.io.File
import java.text.SimpleDateFormat
import java.util.ArrayDeque
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors

/**
 * In-app diagnostic logger for zero-ADB bug reporting on tester devices.
 *
 * Writes timestamped entries to both an in-memory ring buffer (for instant Copy/Share)
 * and `cacheDir/gubcam_android.log` (rotated to `gubcam_android.prev.log` on launch)
 * asynchronously so disk I/O never stalls UI, Camera2, or MediaCodec threads,
 * while forwarding every line to `android.util.Log`.
 */
object GubCamLogger {
    private const val MAX_MEMORY_LINES = 600
    private const val MAX_FILE_BYTES = 512 * 1024L
    private const val LOG_FILE_NAME = "gubcam_android.log"
    private const val PREV_LOG_FILE_NAME = "gubcam_android.prev.log"

    private val lock = Any()
    private val lines = ArrayDeque<String>(MAX_MEMORY_LINES)
    private val timeFmt = SimpleDateFormat("HH:mm:ss.SSS", Locale.US)
    private val fileExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "gubcam-log-io").apply { isDaemon = true }
    }

    private var logFile: File? = null
    private var headerText: String = ""
    private var initialized = false

    fun init(context: Context) {
        synchronized(lock) {
            if (initialized) return
            initialized = true
            try {
                val dir = context.applicationContext.cacheDir
                val current = File(dir, LOG_FILE_NAME)
                val prev = File(dir, PREV_LOG_FILE_NAME)
                if (current.exists()) {
                    try {
                        prev.delete()
                        current.renameTo(prev)
                    } catch (_: Throwable) {
                    }
                }
                logFile = current
                headerText = buildDeviceHeader(context.applicationContext)
                current.writeText(headerText + "\n")
            } catch (t: Throwable) {
                Log.w("GubCamLogger", "Failed to initialize log file", t)
                headerText = "GubCam Android Log (memory only)\n"
            }
        }
        i("GubCamLogger", "Logger initialized")
    }

    private fun buildDeviceHeader(context: Context): String {
        val sb = StringBuilder()
        val version = try {
            val pi = context.packageManager.getPackageInfo(context.packageName, 0)
            "${pi.versionName ?: "?"} (${pi.longVersionCode})"
        } catch (_: Throwable) {
            "?"
        }
        sb.appendLine("=== GubCam Android Diagnostic Log ===")
        sb.appendLine("App: $version")
        sb.appendLine("Device: ${Build.MANUFACTURER} ${Build.MODEL} (${Build.DEVICE} / ${Build.HARDWARE})")
        sb.appendLine("OS: Android ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})")
        sb.appendLine("ABIs: ${Build.SUPPORTED_ABIS.joinToString(", ")}")
        sb.appendLine("Video encoders:")
        try {
            val infos = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            for (info in infos) {
                if (!info.isEncoder) continue
                for (type in info.supportedTypes) {
                    if (!type.equals("video/avc", ignoreCase = true) &&
                        !type.equals("video/hevc", ignoreCase = true)
                    ) continue
                    val ll = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        try {
                            info.getCapabilitiesForType(type)
                                .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
                        } catch (_: Throwable) {
                            false
                        }
                    } else {
                        false
                    }
                    sb.appendLine("  - ${info.name} [$type, lowLatency=$ll]")
                }
            }
        } catch (t: Throwable) {
            sb.appendLine("  (enumeration failed: ${formatThrowable(t)})")
        }
        sb.appendLine("=====================================")
        return sb.toString().trimEnd()
    }

    fun formatThrowable(t: Throwable): String {
        val parts = mutableListOf<String>()
        val typeName = t.javaClass.simpleName
        if (t is MediaCodec.CodecException) {
            parts.add("$typeName(errorCode=${t.errorCode}, recoverable=${t.isRecoverable}, transient=${t.isTransient}, diag=${t.diagnosticInfo})")
        } else {
            val msg = t.message?.takeIf { it.isNotBlank() }
            if (msg != null) parts.add("$typeName: $msg") else parts.add(typeName)
        }
        val cause = t.cause
        if (cause != null && cause !== t) {
            val cMsg = cause.message?.takeIf { it.isNotBlank() }
            parts.add("caused by ${cause.javaClass.simpleName}${if (cMsg != null) ": $cMsg" else ""}")
        }
        val top = t.stackTrace.take(3).joinToString(" <- ") { "${it.className.substringAfterLast('.')}.${it.methodName}:${it.lineNumber}" }
        if (top.isNotEmpty()) parts.add("[$top]")
        return parts.joinToString(" ")
    }

    fun i(tag: String, msg: String) {
        Log.i(tag, msg)
        append("I", tag, msg)
    }

    fun w(tag: String, msg: String, t: Throwable? = null) {
        if (t != null) Log.w(tag, msg, t) else Log.w(tag, msg)
        val full = if (t != null) "$msg | ${formatThrowable(t)}" else msg
        append("W", tag, full)
    }

    fun e(tag: String, msg: String, t: Throwable? = null) {
        if (t != null) Log.e(tag, msg, t) else Log.e(tag, msg)
        val full = if (t != null) "$msg | ${formatThrowable(t)}" else msg
        append("E", tag, full)
    }

    private fun append(level: String, tag: String, msg: String) {
        val line: String
        val file: File?
        synchronized(lock) {
            val ts = try {
                timeFmt.format(Date())
            } catch (_: Throwable) {
                "00:00:00.000"
            }
            line = "$ts $level/$tag: $msg"
            if (lines.size >= MAX_MEMORY_LINES) {
                lines.removeFirst()
            }
            lines.addLast(line)
            file = logFile
        }
        if (file != null) {
            try {
                fileExecutor.execute {
                    try {
                        if (file.length() < MAX_FILE_BYTES) {
                            file.appendText(line + "\n")
                        }
                    } catch (_: Throwable) {
                    }
                }
            } catch (_: Throwable) {
            }
        }
    }

    fun buildReport(maxChars: Int = 40_000): String {
        synchronized(lock) {
            val header = headerText.ifBlank { "=== GubCam Android Diagnostic Log ===" }
            val bodyBuilder = StringBuilder()
            val arr = lines.toTypedArray()
            var used = header.length + 2
            val selected = ArrayDeque<String>()
            for (idx in arr.indices.reversed()) {
                val entry = arr[idx]
                if (used + entry.length + 1 > maxChars) break
                selected.addFirst(entry)
                used += entry.length + 1
            }
            bodyBuilder.appendLine(header)
            for (entry in selected) {
                bodyBuilder.appendLine(entry)
            }
            return bodyBuilder.toString().trimEnd()
        }
    }
}
