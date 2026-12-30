package com.gubcam.app

import android.os.Handler
import android.os.Looper
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketTimeoutException
import java.util.concurrent.atomic.AtomicBoolean

data class DiscoveredHost(
    val name: String,
    val ip: String,
    val port: Int,
    val lastSeenMs: Long = System.currentTimeMillis(),
)

/**
 * Lightweight UDP LAN auto-discovery listening for Windows `GUBCAM_DISC_V1|<name>|<port>|<ips>`
 * beacons on port 51742 and sending active `GUBCAM_PROBE_V1` broadcasts.
 */
class LanDiscovery(
    private val onHostsUpdated: (List<DiscoveredHost>) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var rxThread: Thread? = null
    private var probeThread: Thread? = null
    @Volatile
    private var socket: DatagramSocket? = null
    private val hosts = LinkedHashMap<String, DiscoveredHost>()

    fun start() {
        if (!running.compareAndSet(false, true)) return
        rxThread = Thread({ listenLoop() }, "gubcam-lan-disc").apply {
            isDaemon = true
            start()
        }
        probeThread = Thread({ probeLoop() }, "gubcam-lan-probe").apply {
            isDaemon = true
            start()
        }
    }

    fun probeNow() {
        if (!running.get()) return
        Thread({ sendProbe() }, "gubcam-lan-probe-once").apply {
            isDaemon = true
            start()
        }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        try {
            socket?.close()
        } catch (_: Throwable) {}
        socket = null
        rxThread?.interrupt()
        probeThread?.interrupt()
        rxThread = null
        probeThread = null
    }

    private fun listenLoop() {
        var sock: DatagramSocket? = null
        try {
            val bound = DatagramSocket(null).apply {
                reuseAddress = true
                broadcast = true
                soTimeout = 1000
                bind(InetSocketAddress(DISCOVERY_PORT))
            }
            sock = bound
            if (!running.get()) {
                return
            }
            socket = bound
            val buf = ByteArray(512)
            while (running.get()) {
                try {
                    val pkt = DatagramPacket(buf, buf.size)
                    bound.receive(pkt)
                    val msg = String(pkt.data, pkt.offset, pkt.length, Charsets.UTF_8).trim()
                    if (msg.startsWith("GUBCAM_DISC_V1|")) {
                        val parts = msg.split('|')
                        if (parts.size >= 3) {
                            val name = parts[1].ifBlank { "GubCam PC" }
                            val port = parts[2].toIntOrNull()?.takeIf { it in 1..65535 } ?: 51740
                            val senderIp = pkt.address?.hostAddress?.takeIf { it.isNotBlank() }
                            val ipsField = parts.getOrNull(3).orEmpty()
                            val chosenIp = senderIp
                                ?: ipsField.split(',').firstOrNull { it.isNotBlank() }
                                ?: continue
                            val key = "$chosenIp:$port"
                            val now = System.currentTimeMillis()
                            val snapshot = synchronized(hosts) {
                                hosts[key] = DiscoveredHost(name = name, ip = chosenIp, port = port, lastSeenMs = now)
                                hosts.entries.removeAll { now - it.value.lastSeenMs > STALE_TIMEOUT_MS }
                                hosts.values.toList()
                            }
                            mainHandler.post { onHostsUpdated(snapshot) }
                        }
                    }
                } catch (_: SocketTimeoutException) {
                    val now = System.currentTimeMillis()
                    val pruned = synchronized(hosts) {
                        val before = hosts.size
                        hosts.entries.removeAll { now - it.value.lastSeenMs > STALE_TIMEOUT_MS }
                        if (hosts.size != before) hosts.values.toList() else null
                    }
                    if (pruned != null) {
                        mainHandler.post { onHostsUpdated(pruned) }
                    }
                } catch (_: Throwable) {
                    if (!running.get()) break
                }
            }
        } catch (_: Throwable) {
            // Best-effort LAN discovery; manual IP / QR remain available.
        } finally {
            try {
                sock?.close()
            } catch (_: Throwable) {}
            if (socket === sock) {
                socket = null
            }
        }
    }

    private fun probeLoop() {
        while (running.get()) {
            sendProbe()
            try {
                Thread.sleep(PROBE_INTERVAL_MS)
            } catch (_: InterruptedException) {
                break
            }
        }
    }

    private fun sendProbe() {
        try {
            val payload = "GUBCAM_PROBE_V1".toByteArray(Charsets.UTF_8)
            val bcast = InetAddress.getByName("255.255.255.255")
            val sock = socket ?: return
            if (!sock.isClosed) {
                sock.send(DatagramPacket(payload, payload.size, bcast, DISCOVERY_PORT))
            }
        } catch (_: Throwable) {}
    }

    companion object {
        const val DISCOVERY_PORT = 51742
        private const val PROBE_INTERVAL_MS = 3_500L
        private const val STALE_TIMEOUT_MS = 12_000L
    }
}
