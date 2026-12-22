package com.volhop.app.net

import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import com.volhop.app.model.PeerInfo
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicBoolean

/**
 * UDP `:48101` LAN peer auto-discovery matching Rust `crates/net/src/discovery.rs`.
 * Broadcasts a JSON beacon every 2 s and expires unseen peers after 10 s.
 */
class LanDiscoveryManager(context: Context) {
    private val appContext = context.applicationContext
    private val localId = "android-${UUID.randomUUID().toString().take(8)}"
    private val deviceName = "${Build.MANUFACTURER} ${Build.MODEL}".trim()
    private val running = AtomicBoolean(false)
    private val peersMap = ConcurrentHashMap<String, Pair<PeerInfo, Long>>()
    private var worker: Thread? = null
    private var socket: DatagramSocket? = null
    private var multicastLock: WifiManager.MulticastLock? = null

    fun start() {
        if (!running.compareAndSet(false, true)) return
        runCatching {
            val wm = appContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            multicastLock = wm.createMulticastLock("Volhop::Discovery").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
        worker = Thread({ runLoop() }, "volhop-lan-discovery").apply { start() }
    }

    fun stop() {
        running.set(false)
        runCatching { socket?.close() }
        worker?.join(500)
        worker = null
        socket = null
        runCatching {
            if (multicastLock?.isHeld == true) multicastLock?.release()
        }
        multicastLock = null
    }

    fun getPeers(connectedIp: String?): List<PeerInfo> {
        val now = System.currentTimeMillis()
        peersMap.entries.removeIf { now - it.value.second > PEER_TTL_MS }
        return peersMap.values
            .map { (info, _) -> info.copy(connected = connectedIp != null && info.ipAddr == connectedIp) }
            .sortedBy { it.name }
    }

    fun detectLocalIp(): String {
        runCatching {
            val interfaces = NetworkInterface.getNetworkInterfaces()
            while (interfaces.hasMoreElements()) {
                val nif = interfaces.nextElement()
                if (!nif.isUp || nif.isLoopback) continue
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    val addr = addrs.nextElement()
                    if (addr is Inet4Address && !addr.isLoopbackAddress) {
                        return addr.hostAddress ?: continue
                    }
                }
            }
        }
        return "0.0.0.0"
    }

    private fun runLoop() {
        val sock = runCatching {
            DatagramSocket(null).apply {
                reuseAddress = true
                broadcast = true
                soTimeout = 400
                bind(InetSocketAddress(WirePacket.UDP_DISCOVERY_PORT))
            }
        }.getOrElse {
            runCatching { DatagramSocket().apply { broadcast = true; soTimeout = 400 } }.getOrNull()
        } ?: return

        socket = sock
        val beaconBytes = JSONObject()
            .put("app", "volhop")
            .put("v", 1)
            .put("id", localId)
            .put("name", deviceName)
            .put("udp_port", WirePacket.UDP_MEDIA_PORT)
            .put("tcp_port", 48099)
            .put("role", "RECEIVER")
            .put("bt_mac", "00:00:00:00:00:00")
            .toString()
            .toByteArray(Charsets.UTF_8)

        val broadcastAddr = InetAddress.getByName("255.255.255.255")
        val recvBuf = ByteArray(1024)
        var lastTx = 0L

        while (running.get()) {
            val now = System.currentTimeMillis()
            if (now - lastTx >= BEACON_INTERVAL_MS) {
                runCatching {
                    sock.send(DatagramPacket(beaconBytes, beaconBytes.size, broadcastAddr, WirePacket.UDP_DISCOVERY_PORT))
                }
                lastTx = now
            }
            runCatching {
                val pkt = DatagramPacket(recvBuf, recvBuf.size)
                sock.receive(pkt)
                val text = String(pkt.data, 0, pkt.length, Charsets.UTF_8)
                val json = JSONObject(text)
                if (json.optString("app") == "volhop" && json.optInt("v") == 1) {
                    val id = json.optString("id")
                    if (id.isNotEmpty() && id != localId) {
                        val peer = PeerInfo(
                            id = id,
                            name = json.optString("name", "Linux Peer"),
                            ipAddr = pkt.address.hostAddress ?: "",
                            tcpPort = json.optInt("tcp_port", 48099),
                            udpPort = json.optInt("udp_port", WirePacket.UDP_MEDIA_PORT),
                            btMac = json.optString("bt_mac", "—"),
                            connected = false,
                            discoverySource = "LAN UDP Beacon (:48101)",
                        )
                        peersMap[id] = peer to System.currentTimeMillis()
                    }
                }
            }
        }
    }

    companion object {
        private const val BEACON_INTERVAL_MS = 2_000L
        private const val PEER_TTL_MS = 10_000L
    }
}
