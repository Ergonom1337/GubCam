package com.gubcam.app.ui

import java.net.URI
import java.net.URLDecoder
import java.nio.charset.StandardCharsets

/**
 * Parsed QR pairing payload matching `PROTOCOL.md §1.3`:
 * `gubcam://pair?v=1&ips=192.168.1.42,10.0.0.5&port=51740&tok=<b64url>&pk=<b64url>`
 */
data class QrPairConfig(
    val version: Int,
    val ips: List<String>,
    val port: Int,
    val token: String,
    val hostPublicKey: String,
) {
    /** Short human-readable host key fingerprint for visual confirmation. */
    fun shortFingerprint(): String {
        val clean = hostPublicKey.trim()
        return when {
            clean.isEmpty() -> "none"
            clean.length <= 12 -> clean
            else -> "${clean.take(6)}…${clean.takeLast(6)}"
        }
    }
}

object QrPairUri {
    private const val EXPECTED_SCHEME = "gubcam"
    private const val EXPECTED_HOST = "pair"
    private const val EXPECTED_VERSION = 1

    fun parse(raw: String): Result<QrPairConfig> {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) {
            return Result.failure(IllegalArgumentException("Pairing URI is empty"))
        }

        val uri = try {
            URI(trimmed)
        } catch (t: Throwable) {
            return Result.failure(IllegalArgumentException("Malformed URI: ${t.message}"))
        }

        if (!uri.scheme.equals(EXPECTED_SCHEME, ignoreCase = true)) {
            return Result.failure(
                IllegalArgumentException("Expected scheme '$EXPECTED_SCHEME://', got '${uri.scheme ?: "none"}'"),
            )
        }
        if (!uri.host.equals(EXPECTED_HOST, ignoreCase = true)) {
            return Result.failure(
                IllegalArgumentException("Expected host '$EXPECTED_HOST', got '${uri.host ?: "none"}'"),
            )
        }

        val rawQuery = uri.rawQuery
        if (rawQuery.isNullOrBlank()) {
            return Result.failure(IllegalArgumentException("Missing query parameters"))
        }

        val params = parseQueryParams(rawQuery)

        val versionRaw = params["v"]
            ?: return Result.failure(IllegalArgumentException("Missing protocol version 'v'"))
        val version = versionRaw.toIntOrNull()
            ?: return Result.failure(IllegalArgumentException("Invalid version '$versionRaw'"))
        if (version != EXPECTED_VERSION) {
            return Result.failure(
                IllegalArgumentException("Unsupported pairing version v$version (expected v$EXPECTED_VERSION)"),
            )
        }

        val portRaw = params["port"]
            ?: return Result.failure(IllegalArgumentException("Missing 'port' parameter"))
        val port = portRaw.toIntOrNull()
            ?: return Result.failure(IllegalArgumentException("Invalid port '$portRaw'"))
        if (port !in 1..65535) {
            return Result.failure(IllegalArgumentException("Port $port out of range (1–65535)"))
        }

        val ipsRaw = params["ips"]
            ?: return Result.failure(IllegalArgumentException("Missing 'ips' parameter"))
        val ips = ipsRaw
            .split(',')
            .map { it.trim() }
            .filter { it.isNotEmpty() }
            .filter { isPlausibleIpOrHost(it) }

        if (ips.isEmpty()) {
            return Result.failure(IllegalArgumentException("No valid host IP addresses found in 'ips'"))
        }

        val token = params["tok"].orEmpty().trim()
        val hostPublicKey = params["pk"].orEmpty().trim()

        return Result.success(
            QrPairConfig(
                version = version,
                ips = ips,
                port = port,
                token = token,
                hostPublicKey = hostPublicKey,
            ),
        )
    }

    private fun parseQueryParams(rawQuery: String): Map<String, String> {
        val result = linkedMapOf<String, String>()
        for (pair in rawQuery.split('&')) {
            if (pair.isEmpty()) continue
            val eqIdx = pair.indexOf('=')
            if (eqIdx <= 0) continue
            val key = decode(pair.substring(0, eqIdx)).lowercase()
            val value = decode(pair.substring(eqIdx + 1))
            result[key] = value
        }
        return result
    }

    private fun decode(s: String): String =
        try {
            URLDecoder.decode(s, StandardCharsets.UTF_8.name())
        } catch (_: Throwable) {
            s
        }

    private fun isPlausibleIpOrHost(value: String): Boolean {
        if (value.isBlank() || value.length > 253) return false
        if (value.any { it.isWhitespace() || it.isISOControl() }) return false
        // Accept IPv4 octets, IPv6 literals, or valid hostnames without path characters.
        if (value.contains('/') || value.contains('?') || value.contains('#')) return false
        return if (value.contains(':')) {
            value.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' || it == '[' || it == ']' }
        } else {
            val parts = value.split('.')
            if (parts.size == 4 && parts.all { p -> p.toIntOrNull()?.let { it in 0..255 } == true }) {
                true
            } else {
                parts.all { label ->
                    label.isNotEmpty() && label.all { ch -> ch.isLetterOrDigit() || ch == '-' }
                }
            }
        }
    }
}
