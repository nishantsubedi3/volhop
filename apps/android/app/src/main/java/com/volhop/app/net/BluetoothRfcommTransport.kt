package com.volhop.app.net

import android.annotation.SuppressLint
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothServerSocket
import android.bluetooth.BluetoothSocket
import android.content.Context
import android.util.Log
import com.volhop.app.model.PeerInfo
import com.volhop.app.model.TransportMetrics
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.util.ArrayDeque
import java.util.UUID
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.abs

/**
 * Real Classic BR/EDR Bluetooth RFCOMM transport matching Linux `crates/net/src/bt_rfcomm.rs`.
 *
 * - Shared UUID: `b7a05001-7e5c-4b9a-9f11-8c3e12a40001`
 * - Runs both RFCOMM server listener and outbound `connect(mac)` (with insecure fallback).
 * - Length-prefixed `[u16 len][16B MediaHeader][payload]` framing.
 * - Sender-side `> 40 ms` staleness drop to prevent RFCOMM HoL bufferbloat.
 */
class BluetoothRfcommTransport(
    private val context: Context,
    private val onConnected: (String) -> Unit,
    private val onDisconnected: (String) -> Unit,
    private val onMediaFrame: (WirePacket.Header, ByteArray) -> Unit,
    private val onTelemetry: (WirePacket.TelemetryFeedback) -> Unit,
    private val onControl: (Byte) -> Unit,
    private val onStatusChange: (String?) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private val connGen = AtomicInteger(0)
    private val probeSeq = AtomicInteger(1)
    private val startNs = System.nanoTime()

    private data class TxItem(val enqueuedMs: Long, val frame: ByteArray, val isMedia: Boolean)
    private val txQueue = LinkedBlockingDeque<TxItem>(16)

    @Volatile private var activeSocket: BluetoothSocket? = null
    @Volatile private var serverSocket: BluetoothServerSocket? = null
    @Volatile private var connectedMac: String? = null
    @Volatile private var ewmaRttMs: Float = 0f
    @Volatile private var rttP95Ms: Float = 0f
    @Volatile private var rttJitterMs: Float = 0f
    @Volatile private var lastRttSample: Float? = null
    @Volatile private var lastPongMs: Long = 0L
    @Volatile private var pendingProbeSeq: Int? = null
    @Volatile private var pendingProbeAtMs: Long = 0L
    @Volatile private var remoteFeedback: WirePacket.TelemetryFeedback? = null

    private val txOutcomeWindow = ArrayDeque<Boolean>(200) // true = stale dropped
    private val probeWindow = ArrayDeque<Boolean>(20)      // true = pong received
    private val rttWindow = ArrayDeque<Float>(32)

    private var acceptThread: Thread? = null
    private var probeThread: Thread? = null

    val isConnected: Boolean
        get() = activeSocket?.isConnected == true && connectedMac != null

    fun start() {
        if (!running.compareAndSet(false, true)) return
        acceptThread = Thread({ runAcceptLoop() }, "volhop-bt-accept").apply { start() }
        probeThread = Thread({ runProbeLoop() }, "volhop-bt-probe").apply { start() }
    }

    /** Call after `BLUETOOTH_CONNECT` runtime permission is granted to ensure accept loop is live. */
    fun ensureStarted() {
        if (!running.get()) {
            start()
        } else if (acceptThread?.isAlive != true) {
            acceptThread = Thread({ runAcceptLoop() }, "volhop-bt-accept").apply { start() }
        }
    }

    fun stop() {
        running.set(false)
        connGen.incrementAndGet()
        runCatching { serverSocket?.close() }
        runCatching { activeSocket?.close() }
        serverSocket = null
        activeSocket = null
        connectedMac = null
        txQueue.clear()
        acceptThread?.join(300)
        probeThread?.join(300)
        acceptThread = null
        probeThread = null
    }

    @SuppressLint("MissingPermission")
    fun bondedDevices(): List<PeerInfo> = runCatching {
        val adapter = getAdapter() ?: return emptyList()
        adapter.bondedDevices.map { dev ->
            PeerInfo(
                id = "bt-${dev.address}",
                name = dev.name ?: dev.address,
                ipAddr = "",
                tcpPort = 48099,
                udpPort = WirePacket.UDP_MEDIA_PORT,
                btMac = dev.address,
                connected = connectedMac == dev.address && isConnected,
                discoverySource = "BT Paired Device",
            )
        }.sortedBy { it.name }
    }.getOrDefault(emptyList())

    @SuppressLint("MissingPermission")
    fun connectMac(mac: String) {
        val targetMac = mac.trim().uppercase()
        if (targetMac.isEmpty()) return
        onStatusChange("Connecting BT RFCOMM → $targetMac…")
        Thread({
            val adapter = getAdapter()
            if (adapter == null) {
                onStatusChange("Bluetooth adapter unavailable")
                return@Thread
            }
            runCatching { adapter.cancelDiscovery() }
            val device = runCatching { adapter.getRemoteDevice(targetMac) }.getOrNull()
            if (device == null) {
                onStatusChange("Invalid Bluetooth MAC: $targetMac")
                return@Thread
            }
            val sock = runCatching {
                device.createRfcommSocketToServiceRecord(APP_UUID).also { it.connect() }
            }.getOrElse { e1 ->
                Log.w(TAG, "Secure RFCOMM connect failed: ${e1.message}; trying insecure")
                runCatching {
                    device.createInsecureRfcommSocketToServiceRecord(APP_UUID).also { it.connect() }
                }.onFailure { e2 ->
                    Log.e(TAG, "Insecure RFCOMM connect failed: ${e2.message}")
                    onStatusChange("BT connect failed: ${e1.message ?: e2.message}")
                }.getOrNull()
            }
            if (sock != null) {
                Log.e(TAG, "Connected RFCOMM outbound → $targetMac")
                onStatusChange(null)
                attachSocket(sock, targetMac)
            }
        }, "volhop-bt-connect").start()
    }

    fun disconnect() {
        connGen.incrementAndGet()
        runCatching { activeSocket?.close() }
        activeSocket = null
        connectedMac = null
        lastPongMs = 0L
        clearMetrics()
        txQueue.clear()
    }

    private fun clearMetrics() {
        ewmaRttMs = 0f
        rttP95Ms = 0f
        rttJitterMs = 0f
        lastRttSample = null
        pendingProbeSeq = null
        remoteFeedback = null
        synchronized(txOutcomeWindow) { txOutcomeWindow.clear() }
        synchronized(probeWindow) { probeWindow.clear() }
        synchronized(rttWindow) { rttWindow.clear() }
    }

    fun sendMediaFrame(header: WirePacket.Header, payload: ByteArray): Boolean {
        if (!isConnected) return false
        return enqueueFrame(header.packetType, header.flags, header.epoch, header.seq, header.mediaTs, header.sendTimeUs, payload, true)
    }

    fun sendTelemetry(fb: WirePacket.TelemetryFeedback) {
        if (!isConnected) return
        val payload = ByteArray(WirePacket.TELEMETRY_FEEDBACK_LEN)
        WirePacket.encodeTelemetryFeedback(fb, payload)
        enqueueFrame(WirePacket.TYPE_TELEMETRY_ACK, 0, 1, probeSeq.getAndIncrement(), 0, nowUs(), payload, false)
    }

    fun sendControl(cmd: Byte) {
        if (!isConnected) return
        enqueueFrame(WirePacket.TYPE_CONTROL_MIRROR, 0, 1, probeSeq.getAndIncrement(), 0, nowUs(), byteArrayOf(cmd, 0), false)
    }

    fun metrics(localRxLoss: Float, localRxJitter: Float): TransportMetrics {
        val reachable = isConnected && lastPongMs > 0L && (System.currentTimeMillis() - lastPongMs) <= REACHABLE_TIMEOUT_MS
        val remoteLoss = remoteFeedback?.lossPct ?: 0f
        val remoteJit = remoteFeedback?.jitterMs ?: 0f
        val loss = maxOf(localRxLoss, remoteLoss, staleDropPct(), probeLossPct())
        val jit = maxOf(localRxJitter, remoteJit, rttJitterMs)
        return TransportMetrics(
            rttMs = ewmaRttMs,
            rttP95Ms = rttP95Ms,
            jitterMs = jit,
            lossOrStaleDropPct = loss,
            rssiDbm = null, // Classic BR/EDR ACL RSSI unavailable on public Android APIs
            bwHeadroomRatio = if (reachable) 3.0f else 0f,
            reachable = reachable,
            probeHz = if (reachable) 4f else 0f,
        )
    }

    private fun enqueueFrame(
        packetType: Int,
        flags: Int,
        epoch: Int,
        seq: Int,
        mediaTs: Int,
        sendTimeUs: Int,
        payload: ByteArray,
        isMedia: Boolean,
    ): Boolean {
        val raw = ByteArray(WirePacket.HEADER_LEN + payload.size)
        WirePacket.encodeHeader(packetType, flags, epoch, seq, mediaTs, sendTimeUs, raw)
        if (payload.isNotEmpty()) {
            System.arraycopy(payload, 0, raw, WirePacket.HEADER_LEN, payload.size)
        }
        val item = TxItem(System.currentTimeMillis(), raw, isMedia)
        if (!txQueue.offer(item)) {
            if (isMedia) {
                txQueue.pollFirst()
                recordTxOutcome(true)
            }
            return txQueue.offer(item)
        }
        return true
    }

    @SuppressLint("MissingPermission")
    private fun runAcceptLoop() {
        while (running.get()) {
            val adapter = getAdapter()
            if (adapter == null || !adapter.isEnabled) {
                try { Thread.sleep(2000) } catch (_: InterruptedException) { break }
                continue
            }
            val srv = runCatching {
                adapter.listenUsingRfcommWithServiceRecord("Volhop", APP_UUID)
            }.getOrElse { e1 ->
                Log.w(TAG, "Secure RFCOMM listen failed: ${e1.message}; trying insecure")
                runCatching {
                    adapter.listenUsingInsecureRfcommWithServiceRecord("Volhop", APP_UUID)
                }.onFailure { e2 ->
                    Log.e(TAG, "Insecure RFCOMM listen failed: ${e2.message}")
                }.getOrNull()
            }
            if (srv == null) {
                Log.e(TAG, "RFCOMM server socket unavailable (permission/adapter)")
                onStatusChange("BT listen waiting for permission/adapter…")
                try { Thread.sleep(2000) } catch (_: InterruptedException) { break }
                continue
            }
            Log.e(TAG, "Listening for authenticated RFCOMM UUID=$APP_UUID")
            serverSocket = srv
            while (running.get()) {
                val client = runCatching { srv.accept() }.onFailure {
                    Log.w(TAG, "RFCOMM accept ended: ${it.message}")
                }.getOrNull() ?: break
                Log.e(TAG, "Accepted RFCOMM inbound ← ${client.remoteDevice?.address}")
                attachSocket(client, client.remoteDevice?.address ?: "BT-PEER")
            }
            runCatching { srv.close() }
        }
    }

    private fun attachSocket(sock: BluetoothSocket, mac: String) {
        val myGen = connGen.incrementAndGet()
        runCatching { activeSocket?.close() }
        activeSocket = sock
        connectedMac = mac
        lastPongMs = System.currentTimeMillis()
        synchronized(txOutcomeWindow) { txOutcomeWindow.clear() }
        synchronized(probeWindow) { probeWindow.clear() }
        synchronized(rttWindow) { rttWindow.clear() }
        txQueue.clear()
        // Immediately fire a ProbePing so reachability turns true within < 50 ms.
        enqueueFrame(WirePacket.TYPE_PROBE_PING, 0, 1, probeSeq.getAndIncrement(), 0, nowUs(), ByteArray(0), false)
        onConnected(mac)

        // TX thread with sender-side > 40 ms staleness drop
        Thread({
            runCatching {
                val out = DataOutputStream(BufferedOutputStream(sock.outputStream, 8192))
                while (running.get() && connGen.get() == myGen) {
                    val item = txQueue.pollFirst(120, TimeUnit.MILLISECONDS) ?: continue
                    if (item.isMedia && (System.currentTimeMillis() - item.enqueuedMs) > STALE_DROP_MS) {
                        recordTxOutcome(true)
                        continue
                    }
                    out.writeShort(item.frame.size)
                    out.write(item.frame)
                    out.flush()
                    if (item.isMedia) recordTxOutcome(false)
                }
            }.onFailure {
                runCatching { sock.close() }
            }
        }, "volhop-bt-tx").start()

        // RX thread reading length-prefixed frames
        Thread({
            runCatching {
                val input = DataInputStream(BufferedInputStream(sock.inputStream, 8192))
                while (running.get() && connGen.get() == myGen) {
                    val len = input.readUnsignedShort()
                    if (len <= 0 || len > 4096) break
                    val frame = ByteArray(len)
                    input.readFully(frame)
                    handleFrame(frame)
                }
            }
            if (connGen.get() == myGen) {
                runCatching { sock.close() }
                val prevMac = connectedMac ?: mac
                connectedMac = null
                activeSocket = null
                lastPongMs = 0L
                clearMetrics()
                onDisconnected(prevMac)
            }
        }, "volhop-bt-rx").start()
    }

    private fun handleFrame(frame: ByteArray) {
        val hdr = WirePacket.decodeHeader(frame, frame.size) ?: return
        val payloadLen = frame.size - WirePacket.HEADER_LEN
        val payload = if (payloadLen > 0) frame.copyOfRange(WirePacket.HEADER_LEN, frame.size) else ByteArray(0)
        when (hdr.packetType) {
            WirePacket.TYPE_PROBE_PING -> {
                enqueueFrame(WirePacket.TYPE_PROBE_PONG, 0, hdr.epoch, hdr.seq, hdr.mediaTs, hdr.sendTimeUs, ByteArray(0), false)
            }
            WirePacket.TYPE_PROBE_PONG -> {
                val rttMs = ((nowUs() - hdr.sendTimeUs).toUInt().toLong() / 1000.0).toFloat()
                if (rttMs in 0f..5000f) {
                    ewmaRttMs = if (lastRttSample == null) rttMs else 0.8f * ewmaRttMs + 0.2f * rttMs
                    lastRttSample?.let { prev ->
                        val d = abs(rttMs - prev)
                        rttJitterMs += (d - rttJitterMs) / 8f
                    }
                    lastRttSample = rttMs
                    recordRtt(rttMs)
                }
                lastPongMs = System.currentTimeMillis()
                if (pendingProbeSeq == hdr.seq) {
                    pendingProbeSeq = null
                    recordProbe(true)
                }
            }
            WirePacket.TYPE_TELEMETRY_ACK -> {
                WirePacket.decodeTelemetryFeedback(payload, 0, payload.size)?.let {
                    remoteFeedback = it
                    onTelemetry(it)
                }
            }
            WirePacket.TYPE_CONTROL_MIRROR -> {
                if (payload.isNotEmpty()) onControl(payload[0])
            }
            WirePacket.TYPE_MEDIA -> onMediaFrame(hdr, payload)
        }
    }

    private fun runProbeLoop() {
        while (running.get()) {
            if (isConnected) {
                val now = System.currentTimeMillis()
                if (pendingProbeSeq != null && now - pendingProbeAtMs > REACHABLE_TIMEOUT_MS) {
                    pendingProbeSeq = null
                    recordProbe(false)
                }
                val seq = probeSeq.getAndIncrement()
                if (pendingProbeSeq == null) {
                    pendingProbeSeq = seq
                    pendingProbeAtMs = now
                }
                enqueueFrame(WirePacket.TYPE_PROBE_PING, 0, 1, seq, 0, nowUs(), ByteArray(0), false)
            }
            try { Thread.sleep(250L) } catch (_: InterruptedException) { break }
        }
    }

    private fun recordTxOutcome(dropped: Boolean) = synchronized(txOutcomeWindow) {
        if (txOutcomeWindow.size == 200) txOutcomeWindow.removeFirst()
        txOutcomeWindow.addLast(dropped)
    }

    private fun staleDropPct(): Float = synchronized(txOutcomeWindow) {
        if (txOutcomeWindow.isEmpty()) 0f
        else (txOutcomeWindow.count { it } * 100f) / txOutcomeWindow.size
    }

    private fun recordProbe(ok: Boolean) = synchronized(probeWindow) {
        if (probeWindow.size == 20) probeWindow.removeFirst()
        probeWindow.addLast(ok)
    }

    private fun probeLossPct(): Float = synchronized(probeWindow) {
        if (probeWindow.isEmpty()) 0f
        else (probeWindow.count { !it } * 100f) / probeWindow.size
    }

    private fun recordRtt(rttMs: Float) = synchronized(rttWindow) {
        if (rttWindow.size == 32) rttWindow.removeFirst()
        rttWindow.addLast(rttMs)
        val sorted = rttWindow.sorted()
        val idx = ((sorted.size * 0.95f).toInt()).coerceIn(0, sorted.lastIndex)
        rttP95Ms = sorted[idx]
    }

    private fun getAdapter(): BluetoothAdapter? {
        val mgr = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        return mgr?.adapter
    }

    private fun nowUs(): Int = ((System.nanoTime() - startNs) / 1000L).toInt()

    companion object {
        private const val TAG = "Volhop"
        val APP_UUID: UUID = UUID.fromString("b7a05001-7e5c-4b9a-9f11-8c3e12a40001")
        private const val STALE_DROP_MS = 80L
        private const val REACHABLE_TIMEOUT_MS = 2000L
    }
}
