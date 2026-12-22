package com.volhop.app.audio

import android.annotation.SuppressLint
import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.projection.MediaProjection
import android.net.wifi.WifiManager
import android.os.Process
import com.volhop.app.model.AudioBufferState
import com.volhop.app.model.CodecTier
import com.volhop.app.model.EngineSnapshot
import com.volhop.app.model.HysteresisPhase
import com.volhop.app.model.PeerInfo
import com.volhop.app.model.RecommendationState
import com.volhop.app.model.StreamRole
import com.volhop.app.model.SwitchMode
import com.volhop.app.model.TransportKind
import com.volhop.app.model.TransportMetrics
import com.volhop.app.model.computeTransportScore
import com.volhop.app.net.BluetoothRfcommTransport
import com.volhop.app.net.LanDiscoveryManager
import com.volhop.app.net.WirePacket
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import java.io.ByteArrayOutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.ArrayDeque
import java.util.TreeMap
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs
import kotlin.math.cos

object LiveAudioHolder {
    @Volatile
    private var instance: LiveAudioEngine? = null

    fun get(context: Context): LiveAudioEngine {
        return instance ?: synchronized(this) {
            instance ?: LiveAudioEngine(context.applicationContext).also { instance = it }
        }
    }
}

/**
 * Real bidirectional hybrid Wi-Fi UDP (`:48100`) + Classic Bluetooth RFCOMM audio engine.
 *
 * Key stability fixes:
 * - Holds `WifiManager.WIFI_MODE_FULL_LOW_LATENCY` directly in `start()`/`stop()` to eliminate DTIM spikes.
 * - Uses a dedicated `URGENT_AUDIO` playback thread fed by a sequence-ordered `TreeMap` jitter buffer
 *   (`35 ms` Wi-Fi / `60 ms` BT pre-fill, `WRITE_BLOCKING`, 80 ms `AudioTrack` headroom).
 * - Reports sliding-window loss %, jitter, underruns, and buffer fill back to Linux via `TelemetryAck` (250 ms).
 */
class LiveAudioEngine(private val context: Context) {
    private val discovery = LanDiscoveryManager(context)
    private val btTransport = BluetoothRfcommTransport(
        context = context,
        onConnected = { mac ->
            val wifiOk = lastPongMs > 0L && (System.currentTimeMillis() - lastPongMs) <= 1500L
            if (switchOnBtConnect || !wifiOk) {
                switchOnBtConnect = false
                activeTransport = TransportKind.BLUETOOTH
                epoch += 1
                lastBtTransitMs = null
                synchronized(jbLock) { resetJitterStateLocked() }
                sendControlMirror(WirePacket.CMD_SWITCH_BT)
                statusHint = "BT RFCOMM active ($mac)"
            } else {
                statusHint = "BT RFCOMM connected ($mac)"
            }
            publishSnapshot()
        },
        onDisconnected = { mac -> handleBtDisconnected(mac) },
        onMediaFrame = { hdr, payload -> handleIncomingMedia(hdr, payload, fromBt = true) },
        onTelemetry = { fb -> btRemoteFeedback = fb },
        onControl = { cmd -> handleRemoteControl(cmd) },
        onStatusChange = { msg -> statusHint = msg; publishSnapshot() },
    )

    private val running = AtomicBoolean(false)
    private val txSeq = AtomicInteger(1)
    private val probeSeq = AtomicInteger(1)
    private val rxBytesWindow = AtomicLong(0)
    private val localUnderruns = AtomicInteger(0)
    private val fecRecovered = AtomicInteger(0)
    private val plcConcealed = AtomicInteger(0)

    private var socket: DatagramSocket? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var rxThread: Thread? = null
    private var playbackThread: Thread? = null
    private var probeThread: Thread? = null
    private var captureThread: Thread? = null
    private var audioTrack: AudioTrack? = null
    private var audioRecord: AudioRecord? = null
    private var mediaProjection: MediaProjection? = null

    // Sequence-ordered jitter buffer (key = frame index = pktSeq * framesPerPacket + subFrame, value = 5 ms 960 B)
    private val jbLock = Object()
    private val jitterBuffer = TreeMap<Int, ByteArray>()
    private val seenPacketSeqs = HashSet<Int>()
    private val seenPacketOrder = ArrayDeque<Int>(512)
    private val nackHistory = HashMap<Int, Pair<Long, Int>>() // seq -> (lastSentMs, retryCount)
    private var framesPerPacket: Int = 2
    private var nextPlaySeq: Int? = null
    private var lastMediaEpoch: Int? = null
    private var prefilling = true
    private var lastPlayedFrame = ByteArray(WirePacket.PCM_5MS_BYTES)
    private val rxFramesWindow = AtomicInteger(0)
    private val txFramesWindow = AtomicInteger(0)
    @Volatile private var rxPps: Int = 0
    @Volatile private var txPps: Int = 0

    // Sender retransmission ring cache for Wi-Fi selective NACK recovery (key = (epoch << 32) | seq)
    private val txCacheLock = Object()
    private val txCache = LinkedHashMap<Long, ByteArray>(TX_RETX_CACHE_CAP, 0.75f, false)

    // Rolling loss & RTT windows
    private val udpLossWindow = ArrayDeque<Boolean>(200) // true = lost
    private val btLossWindow = ArrayDeque<Boolean>(200)
    private val probeWindow = ArrayDeque<Boolean>(20)   // true = pong received
    private val rttWindow = ArrayDeque<Float>(32)

    @Volatile private var peerAddr: InetSocketAddress? = null
    @Volatile private var role: StreamRole = StreamRole.RECEIVER
    @Volatile private var activeTransport: TransportKind = TransportKind.WIFI
    @Volatile private var switchMode: SwitchMode = SwitchMode.RecommendOnly
    @Volatile private var codecTier: CodecTier = CodecTier.TIER4_PCM_5MS
    @Volatile private var volume: Float = 1.0f
    @Volatile private var muted: Boolean = false
    @Volatile private var rawOutputPass: Boolean = false
    @Volatile private var epoch: Int = 1
    @Volatile private var adaptiveWifiTargetMs: Float = 80f
    @Volatile private var ewmaRttMs: Float = 0f
    @Volatile private var rttP95Ms: Float = 0f
    @Volatile private var rttJitterMs: Float = 0f
    @Volatile private var lastRttSample: Float? = null
    @Volatile private var udpJitterMs: Float = 0f
    @Volatile private var btJitterMs: Float = 0f
    @Volatile private var lastUdpTransitMs: Float? = null
    @Volatile private var lastBtTransitMs: Float? = null
    @Volatile private var lastPongMs: Long = 0L
    @Volatile private var pendingProbeSeq: Int? = null
    @Volatile private var pendingProbeAtMs: Long = 0L
    @Volatile private var lastUdpRxSeq: Int? = null
    @Volatile private var lastUdpRxEpoch: Int? = null
    @Volatile private var lastBtRxSeq: Int? = null
    @Volatile private var bwWindowStartMs: Long = System.currentTimeMillis()
    @Volatile private var measuredKbps: Float = 0f
    @Volatile private var wifiRemoteFeedback: WirePacket.TelemetryFeedback? = null
    @Volatile private var btRemoteFeedback: WirePacket.TelemetryFeedback? = null
    @Volatile private var wifiDisconnectSuppressUntilMs: Long = 0L
    @Volatile private var statusHint: String? = null
    @Volatile private var switchOnBtConnect: Boolean = false
    private var tick = 0L
    private val startNs = System.nanoTime()

    private val _snapshot = MutableStateFlow(buildSnapshot())
    val snapshot: StateFlow<EngineSnapshot> = _snapshot.asStateFlow()

    val localIp: String
        get() = discovery.detectLocalIp()

    fun start() {
        if (!running.compareAndSet(false, true)) return
        acquireWifiLowLatencyLock()
        discovery.start()
        btTransport.start()

        val sock = runCatching {
            DatagramSocket(null).apply {
                reuseAddress = true
                receiveBufferSize = 256 * 1024
                sendBufferSize = 256 * 1024
                trafficClass = 0xB8 // DSCP EF: WMM AC_VO voice queue priority
                soTimeout = 80
                bind(InetSocketAddress(WirePacket.UDP_MEDIA_PORT))
            }
        }.getOrElse {
            runCatching { DatagramSocket().apply { soTimeout = 80 } }.getOrNull()
        } ?: run {
            running.set(false)
            return
        }
        socket = sock
        initAudioTrack()

        rxThread = Thread({ runRxLoop(sock) }, "volhop-udp-rx").apply { start() }
        playbackThread = Thread({ runPlaybackLoop() }, "volhop-audio-play").apply { start() }
        probeThread = Thread({ runProbeLoop(sock) }, "volhop-udp-probe").apply { start() }
        maybeStartCapture()
    }

    fun stop() {
        running.set(false)
        stopCapture()
        discovery.stop()
        btTransport.stop()
        runCatching { socket?.close() }
        synchronized(jbLock) {
            resetJitterStateLocked()
            jbLock.notifyAll()
        }
        rxThread?.join(350)
        playbackThread?.join(350)
        probeThread?.join(350)
        rxThread = null
        playbackThread = null
        probeThread = null
        socket = null
        runCatching { audioTrack?.stop() }
        runCatching { audioTrack?.release() }
        audioTrack = null
        releaseWifiLowLatencyLock()
    }

    fun attachMediaProjection(projection: MediaProjection?) {
        mediaProjection?.stop()
        mediaProjection = projection
        if (running.get() && projection != null) maybeStartCapture()
    }

    fun connectPeer(ip: String, udpPort: Int = WirePacket.UDP_MEDIA_PORT) {
        val trimmed = ip.trim()
        if (trimmed.isEmpty()) return
        runCatching {
            val addr = InetSocketAddress(InetAddress.getByName(trimmed), udpPort)
            clearWifiState(suppress = false)
            wifiDisconnectSuppressUntilMs = 0L
            peerAddr = addr
            if (activeTransport == TransportKind.WIFI || !btTransport.isConnected) {
                activeTransport = TransportKind.WIFI
                epoch += 1
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "Connecting Wi-Fi → $trimmed"
            } else {
                statusHint = "Wi-Fi connected ($trimmed) — BT still active"
            }
            socket?.let { sendProbe(it, addr) }
            publishSnapshot()
        }
    }

    fun connectBluetooth(mac: String) {
        switchOnBtConnect = true
        btTransport.ensureStarted()
        btTransport.connectMac(mac)
    }

    fun ensureBtStarted() {
        btTransport.ensureStarted()
    }

    fun disconnectWifi() {
        val oldAddr = peerAddr
        val curEpoch = epoch
        val btConnected = btTransport.isConnected
        clearWifiState(suppress = true)

        val switchedToBt = if (activeTransport == TransportKind.WIFI) {
            if (btConnected) {
                activeTransport = TransportKind.BLUETOOTH
                epoch += 1
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "Wi-Fi disconnected — switched to Bluetooth"
                true
            } else {
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "Wi-Fi disconnected"
                false
            }
        } else {
            statusHint = "Wi-Fi disconnected (BT still active)"
            false
        }

        oldAddr?.let { addr ->
            socket?.let { s ->
                val pkt = ByteArray(WirePacket.HEADER_LEN + WirePacket.CONTROL_CMD_LEN)
                WirePacket.encodeHeader(WirePacket.TYPE_CONTROL_MIRROR, 0, curEpoch, probeSeq.getAndIncrement(), 0, nowUs(), pkt, 0)
                pkt[WirePacket.HEADER_LEN] = WirePacket.CMD_DISCONNECT_WIFI
                pkt[WirePacket.HEADER_LEN + 1] = 0
                runCatching { s.send(DatagramPacket(pkt, pkt.size, addr)) }
                runCatching { s.send(DatagramPacket(pkt, pkt.size, addr)) }
            }
        }
        if (btConnected) {
            btTransport.sendControl(WirePacket.CMD_DISCONNECT_WIFI)
            if (switchedToBt) {
                btTransport.sendControl(WirePacket.CMD_SWITCH_BT)
            }
        }
        publishSnapshot()
    }

    fun disconnectBluetooth() {
        btTransport.disconnect()
        clearBtState()
        val switchedToWifi = if (activeTransport == TransportKind.BLUETOOTH) {
            if (peerAddr != null) {
                activeTransport = TransportKind.WIFI
                epoch += 1
                lastUdpRxEpoch = null
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "Bluetooth disconnected — switched to Wi-Fi"
                true
            } else {
                activeTransport = TransportKind.WIFI
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "Bluetooth disconnected"
                false
            }
        } else {
            statusHint = "Bluetooth disconnected (Wi-Fi still active)"
            false
        }
        if (switchedToWifi) {
            peerAddr?.let { addr ->
                socket?.let { s ->
                    val pkt = ByteArray(WirePacket.HEADER_LEN + WirePacket.CONTROL_CMD_LEN)
                    WirePacket.encodeHeader(WirePacket.TYPE_CONTROL_MIRROR, 0, epoch, probeSeq.getAndIncrement(), 0, nowUs(), pkt, 0)
                    pkt[WirePacket.HEADER_LEN] = WirePacket.CMD_SWITCH_WIFI
                    pkt[WirePacket.HEADER_LEN + 1] = 0
                    runCatching { s.send(DatagramPacket(pkt, pkt.size, addr)) }
                }
            }
        }
        publishSnapshot()
    }

    fun disconnectPeer() {
        disconnectWifi()
        disconnectBluetooth()
    }

    fun togglePeer(peerId: String) {
        val peer = _snapshot.value.peers.firstOrNull { it.id == peerId } ?: return
        val isBtOnly = peer.btMac.isNotEmpty() && peer.btMac != "—" && peer.ipAddr.isEmpty()
        if (isBtOnly) {
            if (peer.connected) {
                disconnectBluetooth()
            } else {
                switchOnBtConnect = true
                btTransport.ensureStarted()
                btTransport.connectMac(peer.btMac)
            }
        } else {
            if (peer.connected) disconnectWifi() else connectPeer(peer.ipAddr, peer.udpPort)
        }
        publishSnapshot()
    }

    private fun handleBtDisconnected(mac: String) {
        clearBtState()
        if (activeTransport == TransportKind.BLUETOOTH) {
            if (peerAddr != null) {
                activeTransport = TransportKind.WIFI
                epoch += 1
                lastUdpRxEpoch = null
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "BT disconnected ($mac) — switched to Wi-Fi"
                peerAddr?.let { addr ->
                    socket?.let { s ->
                        val pkt = ByteArray(WirePacket.HEADER_LEN + WirePacket.CONTROL_CMD_LEN)
                        WirePacket.encodeHeader(WirePacket.TYPE_CONTROL_MIRROR, 0, epoch, probeSeq.getAndIncrement(), 0, nowUs(), pkt, 0)
                        pkt[WirePacket.HEADER_LEN] = WirePacket.CMD_SWITCH_WIFI
                        pkt[WirePacket.HEADER_LEN + 1] = 0
                        runCatching { s.send(DatagramPacket(pkt, pkt.size, addr)) }
                    }
                }
            } else {
                activeTransport = TransportKind.WIFI
                synchronized(jbLock) { resetJitterStateLocked() }
                statusHint = "BT disconnected ($mac)"
            }
        } else {
            statusHint = "BT disconnected ($mac) — Wi-Fi still active"
        }
        publishSnapshot()
    }

    private fun canAutoAdoptWifi(): Boolean =
        peerAddr == null && System.currentTimeMillis() >= wifiDisconnectSuppressUntilMs

    private fun clearWifiState(suppress: Boolean) {
        peerAddr = null
        lastPongMs = 0L
        lastUdpRxSeq = null
        lastUdpRxEpoch = null
        ewmaRttMs = 0f
        rttP95Ms = 0f
        rttJitterMs = 0f
        lastRttSample = null
        udpJitterMs = 0f
        lastUdpTransitMs = null
        pendingProbeSeq = null
        adaptiveWifiTargetMs = 80f
        wifiRemoteFeedback = null
        synchronized(udpLossWindow) { udpLossWindow.clear() }
        synchronized(probeWindow) { probeWindow.clear() }
        synchronized(rttWindow) { rttWindow.clear() }
        synchronized(txCacheLock) { txCache.clear() }
        if (suppress) {
            wifiDisconnectSuppressUntilMs = System.currentTimeMillis() + 1200L
        }
    }

    private fun clearBtState() {
        switchOnBtConnect = false
        btJitterMs = 0f
        lastBtRxSeq = null
        lastBtTransitMs = null
        btRemoteFeedback = null
        synchronized(btLossWindow) { btLossWindow.clear() }
    }

    fun switchTransport(target: TransportKind) {
        if (target == TransportKind.BLUETOOTH && !btTransport.isConnected) {
            statusHint = "Connect a paired Bluetooth peer first (tap Connect on BT device)"
            publishSnapshot()
            return
        }
        activeTransport = target
        epoch += 1
        lastUdpRxEpoch = null
        synchronized(jbLock) { resetJitterStateLocked() }
        statusHint = null
        val cmd = if (target == TransportKind.BLUETOOTH) WirePacket.CMD_SWITCH_BT else WirePacket.CMD_SWITCH_WIFI
        sendControlMirror(cmd)
        publishSnapshot()
    }

    fun setRole(next: StreamRole) {
        role = next
        if (next == StreamRole.SERVER || next == StreamRole.FULL_DUPLEX) maybeStartCapture()
        else stopCapture()
        publishSnapshot()
    }

    fun setSwitchMode(next: SwitchMode) {
        switchMode = next
        if (next is SwitchMode.ManualLock) {
            switchTransport(next.target)
        } else {
            publishSnapshot()
        }
    }

    fun setCodecTier(next: CodecTier) {
        codecTier = next
        publishSnapshot()
    }

    fun setVolume(v: Float) {
        volume = v.coerceIn(0f, 1f)
        publishSnapshot()
    }

    fun toggleMute() {
        muted = !muted
        publishSnapshot()
    }

    fun setRawOutputPass(enabled: Boolean) {
        if (rawOutputPass == enabled) return
        rawOutputPass = enabled
        lastUdpTransitMs = null
        lastBtTransitMs = null
        lastUdpRxEpoch = null
        epoch += 1
        synchronized(jbLock) { resetJitterStateLocked() }
        if (running.get()) {
            initAudioTrack()
        }
        publishSnapshot()
    }

    fun publishSnapshot() {
        _snapshot.value = buildSnapshot()
    }

    private fun acquireWifiLowLatencyLock() {
        runCatching {
            val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            wifiLock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Volhop::EngineLowLat").apply {
                setReferenceCounted(false)
                acquire()
            }
        }
    }

    private fun releaseWifiLowLatencyLock() {
        runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
        wifiLock = null
    }

    private fun initAudioTrack() {
        val minBuf = AudioTrack.getMinBufferSize(
            48_000,
            AudioFormat.CHANNEL_OUT_STEREO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        // Normal mode uses 140 ms buffer + PERFORMANCE_MODE_NONE so waiting up to 20 ms for a NACK
        // retransmit never starves the Android Audio HAL.
        val bufSize = if (rawOutputPass) {
            maxOf(minBuf, WirePacket.PCM_5MS_BYTES * 8)
        } else {
            maxOf(minBuf, WirePacket.PCM_5MS_BYTES * 28)
        }
        val perfMode = if (rawOutputPass) {
            AudioTrack.PERFORMANCE_MODE_LOW_LATENCY
        } else {
            AudioTrack.PERFORMANCE_MODE_NONE
        }

        runCatching {
            audioTrack?.stop()
            audioTrack?.release()
        }
        runCatching {
            audioTrack = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build()
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setSampleRate(48_000)
                        .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .build()
                )
                .setBufferSizeInBytes(bufSize)
                .setPerformanceMode(perfMode)
                .build()
                .apply { play() }
        }
    }

    private fun runPlaybackLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val silenceDecay = ByteArray(WirePacket.PCM_5MS_BYTES)
        var consecutiveMiss = 0
        var catchupStep = 0

        while (running.get()) {
            if (role != StreamRole.RECEIVER && role != StreamRole.FULL_DUPLEX) {
                try { Thread.sleep(20L) } catch (_: InterruptedException) { break }
                continue
            }

            val prefillFrames = when {
                activeTransport == TransportKind.BLUETOOTH -> 16 // 80 ms BT
                rawOutputPass -> 4                               // 20 ms raw direct pass
                else -> (adaptiveWifiTargetMs / 5f).toInt().coerceIn(12, 36) // 60–180 ms adaptive Wi-Fi
            }
            var frameToPlay: ByteArray? = null
            var emitOneFade = false
            var nackBatch: Pair<Int, List<Int>>? = null

            synchronized(jbLock) {
                if (prefilling) {
                    if (jitterBuffer.size < prefillFrames) {
                        try { jbLock.wait(20L) } catch (_: InterruptedException) { return }
                        if (jitterBuffer.size < prefillFrames) {
                            return@synchronized
                        }
                    }
                    prefilling = false
                    consecutiveMiss = 0
                    if (nextPlaySeq == null && jitterBuffer.isNotEmpty()) {
                        nextPlaySeq = jitterBuffer.firstKey()
                    }
                }

                // Soft latency catch-up after large Wi-Fi burst recovery (bleeds excess gently).
                if (!prefilling && !rawOutputPass && jitterBuffer.size > prefillFrames + 24) {
                    catchupStep += 1
                    if (catchupStep >= 12) {
                        catchupStep = 0
                        val dropped = jitterBuffer.pollFirstEntry()
                        if (dropped != null && jitterBuffer.isNotEmpty()) {
                            nextPlaySeq = jitterBuffer.firstKey()
                        }
                    }
                } else {
                    catchupStep = 0
                }

                val expected = nextPlaySeq
                if (expected == null) {
                    val first = jitterBuffer.firstEntry()
                    if (first != null) {
                        frameToPlay = first.value
                        jitterBuffer.remove(first.key)
                        nextPlaySeq = first.key + 1
                    } else {
                        prefilling = true
                    }
                } else {
                    val exact = jitterBuffer.remove(expected)
                    if (exact != null) {
                        frameToPlay = exact
                        nextPlaySeq = expected + 1
                    } else if (jitterBuffer.isNotEmpty() && jitterBuffer.firstKey() > expected) {
                        // On Wi-Fi, send a rate-limited selective NACK for the missing packet(s) before waiting.
                        if (activeTransport == TransportKind.WIFI) {
                            val ep = lastMediaEpoch ?: epoch
                            val fpp = framesPerPacket.coerceAtLeast(1)
                            val firstPkt = expected / fpp
                            val nextPkt = jitterBuffer.firstKey() / fpp
                            val missing = collectEligibleNacksLocked(firstPkt, nextPkt.coerceAtMost(firstPkt + 8), curMax = nextPkt)
                            if (missing.isNotEmpty()) {
                                nackBatch = ep to missing
                            }
                        }
                        // Release jbLock outside wait? Wait releases jbLock! So emit NACK on next tick if urgent,
                        // or wait up to 20 ms while AudioTrack's 140 ms buffer plays smoothly.
                        try { jbLock.wait(20L) } catch (_: InterruptedException) { return }
                        val late = jitterBuffer.remove(expected)
                        if (late != null) {
                            frameToPlay = late
                            nextPlaySeq = expected + 1
                            fecRecovered.incrementAndGet()
                        } else if (jitterBuffer.isNotEmpty() && jitterBuffer.firstKey() - expected > 36) {
                            val first = jitterBuffer.firstEntry()!!
                            frameToPlay = first.value
                            jitterBuffer.remove(first.key)
                            nextPlaySeq = first.key + 1
                            localUnderruns.incrementAndGet()
                        } else {
                            nextPlaySeq = expected + 1
                            plcConcealed.incrementAndGet()
                            consecutiveMiss += 1
                            if (consecutiveMiss >= 2) {
                                localUnderruns.incrementAndGet()
                            }
                        }
                    } else {
                        // Completely empty queue: wait up to 20 ms WITHOUT advancing nextPlaySeq.
                        try { jbLock.wait(20L) } catch (_: InterruptedException) { return }
                        val arrived = jitterBuffer.remove(expected)
                        if (arrived != null) {
                            frameToPlay = arrived
                            nextPlaySeq = expected + 1
                        } else if (jitterBuffer.isEmpty()) {
                            prefilling = true
                            emitOneFade = true
                            consecutiveMiss = 0
                        }
                    }
                }
            }

            nackBatch?.let { (ep, missing) -> sendWifiNacks(ep, missing) }

            val track = audioTrack ?: continue
            val pcm = if (frameToPlay != null) {
                consecutiveMiss = 0
                val out = frameToPlay!!
                if (muted) out.fill(0)
                else if (!rawOutputPass) applyVolumeS16Le(out, 0, out.size)
                System.arraycopy(out, 0, lastPlayedFrame, 0, minOf(out.size, lastPlayedFrame.size))
                out
            } else if (!prefilling || emitOneFade) {
                if (rawOutputPass) {
                    silenceDecay.fill(0)
                } else {
                    val scale = cos((consecutiveMiss.coerceAtMost(8) / 8.0) * (Math.PI / 2.0)).toFloat()
                    buildReversedPlcFade(lastPlayedFrame, silenceDecay, scale)
                }
                silenceDecay
            } else {
                continue
            }

            val written = track.write(pcm, 0, pcm.size, AudioTrack.WRITE_BLOCKING)
            if (written < 0) {
                // Auto-reopen AudioTrack on ERROR_DEAD_OBJECT / route change.
                initAudioTrack()
            }
        }
    }

    private fun handleIncomingMedia(hdr: WirePacket.Header, payload: ByteArray, fromBt: Boolean) {
        val hasAdpcm = (hdr.flags and WirePacket.FLAG_ADPCM) != 0
        val hasFec = (hdr.flags and WirePacket.FLAG_HAS_FEC) != 0
        val primaryPcm: ByteArray
        var redundantAdpcm: ByteArray? = null

        if (hasAdpcm && hasFec) {
            if (payload.size < 2) return
            val pLen = ((payload[0].toInt() and 0xFF) shl 8) or (payload[1].toInt() and 0xFF)
            if (2 + pLen > payload.size) return
            primaryPcm = AdpcmCodec.decodeStereo(payload, 2, pLen)
            if (2 + pLen < payload.size) {
                redundantAdpcm = payload.copyOfRange(2 + pLen, payload.size)
            }
        } else if (hasAdpcm) {
            primaryPcm = AdpcmCodec.decodeStereo(payload, 0, payload.size)
        } else {
            primaryPcm = payload
        }
        if (primaryPcm.isEmpty()) return

        rxBytesWindow.addAndGet((WirePacket.HEADER_LEN + payload.size).toLong())
        if (!fromBt && lastUdpRxEpoch != hdr.epoch) {
            lastUdpRxSeq = null
            lastUdpRxEpoch = hdr.epoch
            synchronized(jbLock) { nackHistory.clear() }
        }

        val lossWin = if (fromBt) btLossWindow else udpLossWindow
        val prevSeq = if (fromBt) lastBtRxSeq else lastUdpRxSeq
        var isLateOrRetx = false
        var forwardGap: Pair<Int, Int>? = null
        if (prevSeq != null) {
            val fwd = hdr.seq - prevSeq
            val back = prevSeq - hdr.seq
            when {
                fwd == 0 -> Unit
                fwd in 1..9_999 -> {
                    if (fwd in 2..199) {
                        synchronized(lossWin) {
                            repeat(fwd - 1) {
                                if (lossWin.size == 200) lossWin.removeFirst()
                                lossWin.addLast(true)
                            }
                        }
                        if (!fromBt) forwardGap = prevSeq to fwd
                    }
                    if (fromBt) lastBtRxSeq = hdr.seq else lastUdpRxSeq = hdr.seq
                }
                back in 1..199 -> {
                    // Late reorder or NACK retransmission: never move lastUdpRxSeq backwards!
                    isLateOrRetx = true
                }
                else -> {
                    // Peer restart / large discontinuity
                    if (fromBt) lastBtRxSeq = hdr.seq else {
                        lastUdpRxSeq = hdr.seq
                        synchronized(jbLock) { nackHistory.clear() }
                    }
                }
            }
        } else {
            if (fromBt) lastBtRxSeq = hdr.seq else lastUdpRxSeq = hdr.seq
        }
        synchronized(lossWin) {
            if (lossWin.size == 200) lossWin.removeFirst()
            lossWin.addLast(false)
        }

        if (!isLateOrRetx) {
            val nowMs = ((System.nanoTime() - startNs) / 1_000_000.0).toFloat()
            val transit = nowMs - (hdr.mediaTs.toUInt().toLong() / 48f)
            if (fromBt) {
                lastBtTransitMs?.let { btJitterMs += (abs(transit - it) - btJitterMs) / 16f }
                lastBtTransitMs = transit
            } else {
                lastUdpTransitMs?.let { udpJitterMs += (abs(transit - it) - udpJitterMs) / 16f }
                lastUdpTransitMs = transit
            }
        }

        val elapsed = System.currentTimeMillis() - bwWindowStartMs
        if (elapsed >= 1000L) {
            measuredKbps = (rxBytesWindow.getAndSet(0) * 8f) / elapsed.toFloat()
            rxPps = ((rxFramesWindow.getAndSet(0) * 1000L) / elapsed).toInt()
            txPps = ((txFramesWindow.getAndSet(0) * 1000L) / elapsed).toInt()
            bwWindowStartMs = System.currentTimeMillis()
        }
        rxFramesWindow.incrementAndGet()

        // Slice decoded payload into exact 5 ms (960 B) frames for the jitter buffer.
        val count = (primaryPcm.size / WirePacket.PCM_5MS_BYTES).coerceAtLeast(1)
        val maxCap = if (fromBt) MAX_JB_FRAMES_BT else MAX_JB_FRAMES_WIFI
        var nackToSend: List<Int> = emptyList()

        synchronized(jbLock) {
            val baseKey = hdr.seq * count
            val curExp = nextPlaySeq
            val epochChanged = lastMediaEpoch != null && lastMediaEpoch != hdr.epoch
            val largeJump = curExp != null && abs(baseKey - curExp) > 120
            if (epochChanged || largeJump) {
                resetJitterStateLocked()
                nextPlaySeq = baseKey
                if (fromBt) lastBtTransitMs = null else lastUdpTransitMs = null
            }
            lastMediaEpoch = hdr.epoch
            framesPerPacket = count

            // 1. Recover immediately preceding packet from in-band piggyback FEC if missing.
            val red = redundantAdpcm
            if (red != null && hdr.seq > 0) {
                val prevPktSeq = hdr.seq - 1
                val prevBaseKey = prevPktSeq * count
                val expNow = nextPlaySeq
                if (!seenPacketSeqs.contains(prevPktSeq) && (expNow == null || prevBaseKey + count - 1 >= expNow)) {
                    val redPcm = AdpcmCodec.decodeStereo(red, 0, red.size)
                    val redCount = redPcm.size / WirePacket.PCM_5MS_BYTES
                    if (redCount > 0) {
                        var insertedAny = false
                        for (i in 0 until redCount) {
                            val key = prevBaseKey + i
                            if (expNow != null && key < expNow && (expNow - key) <= 120) continue
                            if (!jitterBuffer.containsKey(key)) {
                                jitterBuffer[key] = redPcm.copyOfRange(i * WirePacket.PCM_5MS_BYTES, (i + 1) * WirePacket.PCM_5MS_BYTES)
                                insertedAny = true
                            }
                        }
                        if (insertedAny) {
                            recordSeenPacketLocked(prevPktSeq)
                            fecRecovered.incrementAndGet()
                        }
                    }
                }
            }

            // 2. Insert primary packet frames.
            var recoveredLate = false
            for (i in 0 until count) {
                val key = baseKey + i
                val expected = nextPlaySeq
                if (expected != null && key < expected && (expected - key) <= 120) {
                    continue // Drop stale late arrival
                }
                val frame = primaryPcm.copyOfRange(i * WirePacket.PCM_5MS_BYTES, (i + 1) * WirePacket.PCM_5MS_BYTES)
                while (jitterBuffer.size >= maxCap) {
                    jitterBuffer.pollFirstEntry()
                    localUnderruns.incrementAndGet()
                    if (jitterBuffer.isNotEmpty()) {
                        nextPlaySeq = jitterBuffer.firstKey()
                    }
                }
                if (jitterBuffer.put(key, frame) == null && isLateOrRetx) {
                    recoveredLate = true
                }
            }
            recordSeenPacketLocked(hdr.seq)
            if (recoveredLate) {
                fecRecovered.incrementAndGet()
            }

            // 3. Collect selective NACK targets for any multi-packet Wi-Fi gap not covered by piggyback FEC.
            val gap = forwardGap
            if (!fromBt && gap != null && gap.second <= 32) {
                val endSeq = if (redundantAdpcm != null) hdr.seq - 1 else hdr.seq
                nackToSend = collectEligibleNacksLocked(gap.first + 1, endSeq, curMax = hdr.seq)
            }
            jbLock.notifyAll()
        }

        if (nackToSend.isNotEmpty()) {
            sendWifiNacks(hdr.epoch, nackToSend)
        }
    }

    private fun handleRemoteControl(cmd: Byte) {
        if (cmd == WirePacket.CMD_DISCONNECT_WIFI) {
            clearWifiState(suppress = true)
            if (activeTransport == TransportKind.WIFI) {
                if (btTransport.isConnected) {
                    activeTransport = TransportKind.BLUETOOTH
                    epoch += 1
                    synchronized(jbLock) { resetJitterStateLocked() }
                    btTransport.sendControl(WirePacket.CMD_SWITCH_BT)
                    statusHint = "Peer disconnected Wi-Fi — switched to Bluetooth"
                } else {
                    synchronized(jbLock) { resetJitterStateLocked() }
                    statusHint = "Peer disconnected Wi-Fi"
                }
            } else {
                statusHint = "Peer disconnected Wi-Fi (BT still active)"
            }
            publishSnapshot()
            return
        }
        val target = when (cmd) {
            WirePacket.CMD_SWITCH_WIFI -> TransportKind.WIFI
            WirePacket.CMD_SWITCH_BT -> TransportKind.BLUETOOTH
            else -> return
        }
        activeTransport = target
        epoch += 1
        lastUdpRxEpoch = null
        synchronized(jbLock) { resetJitterStateLocked() }
        statusHint = "Peer switched transport → ${target.label}"
        publishSnapshot()
    }

    @SuppressLint("MissingPermission")
    private fun maybeStartCapture() {
        val proj = mediaProjection ?: return
        if (role != StreamRole.SERVER && role != StreamRole.FULL_DUPLEX) return
        if (captureThread != null) return

        val config = runCatching {
            AudioPlaybackCaptureConfiguration.Builder(proj)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
        }.getOrNull() ?: return

        val minBuf = AudioRecord.getMinBufferSize(
            48_000,
            AudioFormat.CHANNEL_IN_STEREO,
            AudioFormat.ENCODING_PCM_16BIT,
        ).coerceAtLeast(WirePacket.PCM_5MS_BYTES * 2)

        val record = runCatching {
            AudioRecord.Builder()
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setSampleRate(48_000)
                        .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .build()
                )
                .setAudioPlaybackCaptureConfig(config)
                .setBufferSizeInBytes(minBuf)
                .build()
        }.getOrNull() ?: return

        audioRecord = record
        runCatching { record.startRecording() }.onFailure {
            record.release()
            audioRecord = null
            return
        }

        captureThread = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            val pcm = ByteArray(WirePacket.PCM_5MS_BYTES)
            val pktBuf = ByteArray(WirePacket.HEADER_LEN + WirePacket.PCM_5MS_BYTES)
            val batchOut = ByteArrayOutputStream(WirePacket.PCM_5MS_BYTES * 4)
            var prevWifiEpoch = -1
            var prevWifiSeq = -1
            var prevWifiAdpcm: ByteArray? = null

            while (running.get() && (role == StreamRole.SERVER || role == StreamRole.FULL_DUPLEX)) {
                val read = record.read(pcm, 0, WirePacket.PCM_5MS_BYTES, AudioRecord.READ_BLOCKING)
                if (read != WirePacket.PCM_5MS_BYTES) continue

                if (activeTransport == TransportKind.BLUETOOTH || !rawOutputPass) {
                    if (muted) pcm.fill(0) else if (!rawOutputPass) applyVolumeS16Le(pcm, 0, pcm.size)
                    batchOut.write(pcm)
                    val batchFrames = if (activeTransport == TransportKind.BLUETOOTH) 4 else 2
                    if (batchOut.size() >= WirePacket.PCM_5MS_BYTES * batchFrames) {
                        val batchBytes = batchOut.toByteArray()
                        batchOut.reset()
                        val adpcm = AdpcmCodec.encodeStereo(batchBytes)
                        val seq = txSeq.getAndIncrement()
                        val curEpoch = epoch
                        if (activeTransport == TransportKind.BLUETOOTH) {
                            val hdr = WirePacket.Header(1, WirePacket.TYPE_MEDIA, WirePacket.FLAG_ADPCM, curEpoch, seq, seq * 960, nowUs())
                            btTransport.sendMediaFrame(hdr, adpcm)
                        } else {
                            val mediaTs = seq * 480
                            val tsUs = nowUs()
                            val primaryPkt = ByteArray(WirePacket.HEADER_LEN + adpcm.size)
                            WirePacket.encodeHeader(WirePacket.TYPE_MEDIA, WirePacket.FLAG_ADPCM, curEpoch, seq, mediaTs, tsUs, primaryPkt)
                            System.arraycopy(adpcm, 0, primaryPkt, WirePacket.HEADER_LEN, adpcm.size)
                            cacheTxPacket(curEpoch, seq, primaryPkt)

                            val prev = if (prevWifiEpoch == curEpoch && prevWifiSeq == seq - 1) prevWifiAdpcm else null
                            prevWifiEpoch = curEpoch
                            prevWifiSeq = seq
                            prevWifiAdpcm = adpcm

                            val target = peerAddr
                            val sock = socket
                            if (target != null && sock != null) {
                                val extraLen = prev?.size ?: 0
                                val outPkt = ByteArray(WirePacket.HEADER_LEN + 2 + adpcm.size + extraLen)
                                WirePacket.encodeHeader(
                                    WirePacket.TYPE_MEDIA,
                                    WirePacket.FLAG_ADPCM or WirePacket.FLAG_HAS_FEC,
                                    curEpoch,
                                    seq,
                                    mediaTs,
                                    tsUs,
                                    outPkt,
                                )
                                outPkt[WirePacket.HEADER_LEN] = ((adpcm.size ushr 8) and 0xFF).toByte()
                                outPkt[WirePacket.HEADER_LEN + 1] = (adpcm.size and 0xFF).toByte()
                                System.arraycopy(adpcm, 0, outPkt, WirePacket.HEADER_LEN + 2, adpcm.size)
                                if (prev != null) {
                                    System.arraycopy(prev, 0, outPkt, WirePacket.HEADER_LEN + 2 + adpcm.size, prev.size)
                                }
                                runCatching { sock.send(DatagramPacket(outPkt, outPkt.size, target)) }
                            }
                        }
                        txFramesWindow.addAndGet(batchFrames)
                    }
                } else {
                    val target = peerAddr
                    val sock = socket
                    if (target != null && sock != null) {
                        val seq = txSeq.getAndIncrement()
                        val curEpoch = epoch
                        WirePacket.encodeHeader(WirePacket.TYPE_MEDIA, WirePacket.FLAG_PCM, curEpoch, seq, seq * 240, nowUs(), pktBuf)
                        System.arraycopy(pcm, 0, pktBuf, WirePacket.HEADER_LEN, WirePacket.PCM_5MS_BYTES)
                        if (muted) pktBuf.fill(0, WirePacket.HEADER_LEN, WirePacket.HEADER_LEN + WirePacket.PCM_5MS_BYTES)
                        else if (!rawOutputPass) applyVolumeS16Le(pktBuf, WirePacket.HEADER_LEN, WirePacket.PCM_5MS_BYTES)
                        cacheTxPacket(curEpoch, seq, pktBuf.copyOf())
                        runCatching { sock.send(DatagramPacket(pktBuf, pktBuf.size, target)) }
                        txFramesWindow.incrementAndGet()
                    }
                }
            }
        }, "volhop-audio-capture").apply { start() }
    }

    private fun stopCapture() {
        val th = captureThread
        captureThread = null
        runCatching { audioRecord?.stop() }
        th?.join(300)
        runCatching { audioRecord?.release() }
        audioRecord = null
    }

    private fun runRxLoop(sock: DatagramSocket) {
        val buf = ByteArray(2048)
        val pongBuf = ByteArray(WirePacket.HEADER_LEN)
        while (running.get()) {
            val pkt = DatagramPacket(buf, buf.size)
            try { sock.receive(pkt) } catch (_: Exception) { continue }
            val hdr = WirePacket.decodeHeader(pkt.data, pkt.length) ?: continue
            val payloadLen = pkt.length - WirePacket.HEADER_LEN
            when (hdr.packetType) {
                WirePacket.TYPE_PROBE_PING -> {
                    if (canAutoAdoptWifi() && pkt.socketAddress is InetSocketAddress) {
                        peerAddr = pkt.socketAddress as InetSocketAddress
                        statusHint = "Auto-connected peer ${peerAddr?.address?.hostAddress}"
                    }
                    if (System.currentTimeMillis() >= wifiDisconnectSuppressUntilMs) {
                        WirePacket.encodeHeader(WirePacket.TYPE_PROBE_PONG, 0, hdr.epoch, hdr.seq, hdr.mediaTs, hdr.sendTimeUs, pongBuf)
                        runCatching { sock.send(DatagramPacket(pongBuf, pongBuf.size, pkt.socketAddress)) }
                    }
                }
                WirePacket.TYPE_PROBE_PONG -> {
                    val rttMs = ((nowUs() - hdr.sendTimeUs).toUInt().toLong() / 1000.0).toFloat()
                    if (rttMs in 0f..5000f) {
                        ewmaRttMs = if (lastPongMs == 0L) rttMs else 0.8f * ewmaRttMs + 0.2f * rttMs
                        lastRttSample?.let { rttJitterMs += (abs(rttMs - it) - rttJitterMs) / 8f }
                        lastRttSample = rttMs
                        synchronized(rttWindow) {
                            if (rttWindow.size == 32) rttWindow.removeFirst()
                            rttWindow.addLast(rttMs)
                            val sorted = rttWindow.sorted()
                            rttP95Ms = sorted[((sorted.size * 0.95f).toInt()).coerceIn(0, sorted.lastIndex)]
                        }
                        updateAdaptiveWifiTarget()
                    }
                    lastPongMs = System.currentTimeMillis()
                    if (pendingProbeSeq == hdr.seq) {
                        pendingProbeSeq = null
                        synchronized(probeWindow) {
                            if (probeWindow.size == 20) probeWindow.removeFirst()
                            probeWindow.addLast(true)
                        }
                    }
                }
                WirePacket.TYPE_TELEMETRY_ACK -> {
                    WirePacket.decodeTelemetryFeedback(pkt.data, WirePacket.HEADER_LEN, payloadLen)?.let {
                        wifiRemoteFeedback = it
                    }
                }
                WirePacket.TYPE_CONTROL_MIRROR -> {
                    if (payloadLen >= 1) {
                        val cmd = pkt.data[WirePacket.HEADER_LEN]
                        if (cmd != WirePacket.CMD_DISCONNECT_WIFI && canAutoAdoptWifi() && pkt.socketAddress is InetSocketAddress) {
                            peerAddr = pkt.socketAddress as InetSocketAddress
                        }
                        handleRemoteControl(cmd)
                    }
                }
                WirePacket.TYPE_NACK -> {
                    handleIncomingNack(sock, pkt.socketAddress, hdr, pkt.data, payloadLen)
                }
                WirePacket.TYPE_MEDIA -> {
                    if (canAutoAdoptWifi() && pkt.socketAddress is InetSocketAddress) {
                        peerAddr = pkt.socketAddress as InetSocketAddress
                        statusHint = "Auto-connected peer ${peerAddr?.address?.hostAddress}"
                    }
                    val suppressed = peerAddr == null && System.currentTimeMillis() < wifiDisconnectSuppressUntilMs
                    if (!suppressed && payloadLen > 0) {
                        val payload = pkt.data.copyOfRange(WirePacket.HEADER_LEN, pkt.length)
                        handleIncomingMedia(hdr, payload, fromBt = false)
                    }
                }
            }
        }
    }

    private fun runProbeLoop(sock: DatagramSocket) {
        val ackBuf = ByteArray(WirePacket.HEADER_LEN + WirePacket.TELEMETRY_FEEDBACK_LEN)
        while (running.get()) {
            val now = System.currentTimeMillis()
            if (pendingProbeSeq != null && now - pendingProbeAtMs > 1500L) {
                pendingProbeSeq = null
                synchronized(probeWindow) {
                    if (probeWindow.size == 20) probeWindow.removeFirst()
                    probeWindow.addLast(false)
                }
            }
            val fb = currentLocalFeedback()
            peerAddr?.let { addr ->
                sendProbe(sock, addr)
                WirePacket.encodeHeader(WirePacket.TYPE_TELEMETRY_ACK, 0, epoch, probeSeq.getAndIncrement(), 0, nowUs(), ackBuf, 0)
                WirePacket.encodeTelemetryFeedback(fb, ackBuf, WirePacket.HEADER_LEN)
                runCatching { sock.send(DatagramPacket(ackBuf, ackBuf.size, addr)) }
            }
            if (btTransport.isConnected && activeTransport == TransportKind.BLUETOOTH) {
                btTransport.sendTelemetry(fb)
            }
            updateAdaptiveWifiTarget()
            publishSnapshot()
            try { Thread.sleep(250L) } catch (_: InterruptedException) { break }
        }
    }

    private fun sendControlMirror(cmd: Byte) {
        val pkt = ByteArray(WirePacket.HEADER_LEN + WirePacket.CONTROL_CMD_LEN)
        WirePacket.encodeHeader(WirePacket.TYPE_CONTROL_MIRROR, 0, epoch, probeSeq.getAndIncrement(), 0, nowUs(), pkt, 0)
        pkt[WirePacket.HEADER_LEN] = cmd
        pkt[WirePacket.HEADER_LEN + 1] = 0
        peerAddr?.let { addr -> socket?.let { s -> runCatching { s.send(DatagramPacket(pkt, pkt.size, addr)) } } }
        btTransport.sendControl(cmd)
    }

    private fun currentLocalFeedback(): WirePacket.TelemetryFeedback {
        val lossWin = if (activeTransport == TransportKind.BLUETOOTH) btLossWindow else udpLossWindow
        val (loss, rxCnt) = synchronized(lossWin) {
            if (lossWin.isEmpty()) 0f to 0
            else ((lossWin.count { it } * 100f) / lossWin.size) to lossWin.count { !it }
        }
        val jit = if (activeTransport == TransportKind.BLUETOOTH) btJitterMs else udpJitterMs
        val fillMs = synchronized(jbLock) { jitterBuffer.size * 5f }
        return WirePacket.TelemetryFeedback(loss, jit, localUnderruns.get(), fillMs, measuredKbps.toInt(), rxCnt)
    }

    private fun sendProbe(sock: DatagramSocket, addr: InetSocketAddress) {
        val seq = probeSeq.getAndIncrement()
        if (pendingProbeSeq == null) {
            pendingProbeSeq = seq
            pendingProbeAtMs = System.currentTimeMillis()
        }
        val buf = ByteArray(WirePacket.HEADER_LEN)
        WirePacket.encodeHeader(WirePacket.TYPE_PROBE_PING, 0, epoch, seq, 0, nowUs(), buf)
        runCatching { sock.send(DatagramPacket(buf, buf.size, addr)) }
    }

    private fun applyVolumeS16Le(buf: ByteArray, offset: Int, length: Int) {
        if (muted || volume <= 0.001f) { buf.fill(0, offset, offset + length); return }
        if (abs(volume - 1.0f) < 0.01f) return
        val bb = ByteBuffer.wrap(buf, offset, length).order(ByteOrder.LITTLE_ENDIAN)
        var i = 0
        while (i + 1 < length) {
            val s = bb.getShort(offset + i).toFloat()
            bb.putShort(offset + i, (s * volume).coerceIn(Short.MIN_VALUE.toFloat(), Short.MAX_VALUE.toFloat()).toInt().toShort())
            i += 2
        }
    }

    private fun resetJitterStateLocked() {
        jitterBuffer.clear()
        seenPacketSeqs.clear()
        seenPacketOrder.clear()
        nackHistory.clear()
        nextPlaySeq = null
        prefilling = true
    }

    private fun recordSeenPacketLocked(seq: Int) {
        if (seenPacketSeqs.add(seq)) {
            seenPacketOrder.addLast(seq)
            if (seenPacketOrder.size > 512) {
                val old = seenPacketOrder.removeFirst()
                seenPacketSeqs.remove(old)
            }
        }
    }

    private fun collectEligibleNacksLocked(startSeq: Int, endSeqExclusive: Int, curMax: Int): List<Int> {
        val now = System.currentTimeMillis()
        val it = nackHistory.entries.iterator()
        while (it.hasNext()) {
            val e = it.next()
            if (curMax - e.key >= 64) it.remove()
        }
        val missing = mutableListOf<Int>()
        val count = endSeqExclusive - startSeq
        if (count <= 0 || count > 32) return missing
        for (k in 0 until count) {
            val s = startSeq + k
            if (seenPacketSeqs.contains(s)) continue
            val prev = nackHistory[s]
            val shouldSend = prev == null || (prev.second < NACK_MAX_RETRIES && now - prev.first >= NACK_RETRY_COOLDOWN_MS)
            if (shouldSend) {
                nackHistory[s] = now to ((prev?.second ?: 0) + 1)
                missing.add(s)
            }
        }
        return missing
    }

    private fun sendWifiNacks(ep: Int, missingSeqs: List<Int>) {
        if (missingSeqs.isEmpty()) return
        val target = peerAddr ?: return
        val sock = socket ?: return
        val baseSeq = missingSeqs.first()
        var bitmap = 0
        for (s in missingSeqs) {
            val bit = s - baseSeq
            if (bit in 0..31) bitmap = bitmap or (1 shl bit)
        }
        if (bitmap == 0) return
        val buf = ByteArray(WirePacket.HEADER_LEN + WirePacket.NACK_REQ_LEN)
        WirePacket.encodeHeader(WirePacket.TYPE_NACK, 0, ep, probeSeq.getAndIncrement(), 0, nowUs(), buf, 0)
        WirePacket.encodeNackRequest(WirePacket.NackRequest(baseSeq, bitmap), buf, WirePacket.HEADER_LEN)
        runCatching { sock.send(DatagramPacket(buf, buf.size, target)) }
    }

    private fun cacheTxPacket(ep: Int, seq: Int, pkt: ByteArray) {
        val key = (ep.toLong() shl 32) or (seq.toLong() and 0xFFFF_FFFFL)
        synchronized(txCacheLock) {
            if (txCache.size >= TX_RETX_CACHE_CAP) {
                val iter = txCache.entries.iterator()
                if (iter.hasNext()) {
                    iter.next()
                    iter.remove()
                }
            }
            txCache[key] = pkt
        }
    }

    private fun handleIncomingNack(
        sock: DatagramSocket,
        srcAddr: java.net.SocketAddress,
        hdr: WirePacket.Header,
        data: ByteArray,
        payloadLen: Int,
    ) {
        val req = WirePacket.decodeNackRequest(data, WirePacket.HEADER_LEN, payloadLen) ?: return
        val toSend = mutableListOf<ByteArray>()
        synchronized(txCacheLock) {
            for (k in 0 until 32) {
                if ((req.bitmap and (1 shl k)) == 0) continue
                val key = (hdr.epoch.toLong() shl 32) or ((req.baseSeq + k).toLong() and 0xFFFF_FFFFL)
                txCache[key]?.let {
                    toSend.add(it)
                    if (toSend.size >= MAX_NACK_RETX_PER_REQ) return@synchronized
                }
            }
        }
        for (pkt in toSend) {
            runCatching { sock.send(DatagramPacket(pkt, pkt.size, srcAddr)) }
        }
    }

    private fun updateAdaptiveWifiTarget() {
        val spikeMs = (rttP95Ms - ewmaRttMs).coerceAtLeast(0f)
        val desired = maxOf(60f, udpJitterMs * 4f + 30f, spikeMs * 1.15f + 35f).coerceIn(60f, 180f)
        adaptiveWifiTargetMs = if (desired > adaptiveWifiTargetMs) {
            desired
        } else {
            (adaptiveWifiTargetMs - 0.5f).coerceAtLeast(desired)
        }
    }

    private fun buildReversedPlcFade(src: ByteArray, dst: ByteArray, scale: Float) {
        val inBb = ByteBuffer.wrap(src).order(ByteOrder.LITTLE_ENDIAN)
        val outBb = ByteBuffer.wrap(dst).order(ByteOrder.LITTLE_ENDIAN)
        val frames = src.size / 4
        for (i in 0 until frames) {
            val revIdx = (frames - 1 - i) * 4
            val outIdx = i * 4
            val l = (inBb.getShort(revIdx) * scale).toInt().toShort()
            val r = (inBb.getShort(revIdx + 2) * scale).toInt().toShort()
            outBb.putShort(outIdx, l)
            outBb.putShort(outIdx + 2, r)
        }
    }

    private fun readWifiRssiDbm(): Float? = runCatching {
        val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
        @Suppress("DEPRECATION")
        val rssi = wm.connectionInfo?.rssi ?: return null
        if (rssi in -120..-1) rssi.toFloat() else null
    }.getOrNull()

    private fun nowUs(): Int = ((System.nanoTime() - startNs) / 1000L).toInt()

    private fun lossPct(win: ArrayDeque<Boolean>): Float = synchronized(win) {
        if (win.isEmpty()) 0f else (win.count { it } * 100f) / win.size
    }

    private fun probeLossPct(): Float = synchronized(probeWindow) {
        if (probeWindow.isEmpty()) 0f else (probeWindow.count { !it } * 100f) / probeWindow.size
    }

    private fun buildSnapshot(): EngineSnapshot {
        tick += 1
        val wifiReachable = lastPongMs > 0L && (System.currentTimeMillis() - lastPongMs) <= 1500L
        val activeFb = if (activeTransport == TransportKind.BLUETOOTH) btRemoteFeedback else wifiRemoteFeedback
        val wifiRemoteLoss = wifiRemoteFeedback?.lossPct ?: 0f
        val wifiRemoteJit = wifiRemoteFeedback?.jitterMs ?: 0f
        val wifiRemoteKbps = (wifiRemoteFeedback?.rxKbps ?: 0).toFloat()
        val remoteFill = activeFb?.bufferFillMs ?: 0f
        val remoteUnderruns = activeFb?.underruns ?: 0

        val wifiLoss = maxOf(lossPct(udpLossWindow), wifiRemoteLoss, probeLossPct())
        val wifiJit = maxOf(udpJitterMs, wifiRemoteJit, rttJitterMs)
        val effKbps = maxOf(measuredKbps, wifiRemoteKbps)
        val bwRatio = if (effKbps > 0f) (effKbps / codecTier.bitrateKbps.coerceAtLeast(48)).coerceAtLeast(0.5f)
        else if (wifiReachable) 4.5f else 0.5f

        val wifi = TransportMetrics(
            rttMs = ewmaRttMs,
            rttP95Ms = rttP95Ms,
            jitterMs = wifiJit,
            lossOrStaleDropPct = wifiLoss,
            rssiDbm = readWifiRssiDbm(),
            bwHeadroomRatio = bwRatio,
            reachable = wifiReachable,
            probeHz = 4f,
        )
        val bt = btTransport.metrics(lossPct(btLossWindow), btJitterMs)
        val wifiScore = computeTransportScore(wifi)
        val btScore = computeTransportScore(bt)

        val connectedIp = peerAddr?.address?.hostAddress
        val peers = discovery.getPeers(connectedIp).toMutableList()
        if (connectedIp != null && peers.none { it.ipAddr == connectedIp }) {
            peers.add(0, PeerInfo("manual-$connectedIp", "Manual Peer ($connectedIp)", connectedIp, 48099, peerAddr?.port ?: WirePacket.UDP_MEDIA_PORT, "—", true, "Manual IP"))
        }
        btTransport.bondedDevices().forEach { bp ->
            if (peers.none { it.btMac == bp.btMac }) peers.add(bp)
        }

        val fillMs = maxOf(synchronized(jbLock) { jitterBuffer.size * 5f }, remoteFill)
        val verdict = statusHint ?: when {
            activeTransport == TransportKind.BLUETOOTH && bt.reachable -> "LIVE on BT RFCOMM (${"%.1f".format(bt.rttMs)} ms) • TX $txPps / RX $rxPps pps"
            peerAddr == null && !bt.reachable -> "Select a peer or enter Linux IP"
            wifiReachable -> "LIVE on Wi-Fi (${"%.1f".format(ewmaRttMs)} ms) • TX $txPps / RX $rxPps pps"
            else -> "Probing ${connectedIp}:${peerAddr?.port} — check firewall :48100"
        }

        return EngineSnapshot(
            tick = tick,
            role = role,
            activeTransport = activeTransport,
            switchMode = switchMode,
            epoch = epoch,
            codecTier = codecTier,
            volume = volume,
            muted = muted,
            rawOutputPass = rawOutputPass,
            wifiMetrics = wifi,
            btMetrics = bt,
            wifiScore = wifiScore,
            btScore = btScore,
            recommendation = RecommendationState(
                phase = HysteresisPhase.STABLE_HOLD,
                recommendedTransport = activeTransport,
                shouldSwitch = false,
                emergency = (activeTransport == TransportKind.WIFI && peerAddr != null && !wifiReachable),
                scoreDelta = if (activeTransport == TransportKind.WIFI) btScore.score - wifiScore.score else wifiScore.score - btScore.score,
                sustainElapsedS = 0f,
                sustainRequiredS = 4f,
                cooldownRemainingS = 0f,
                verdict = verdict,
            ),
            buffer = AudioBufferState(
                targetDelayMs = when {
                    activeTransport == TransportKind.BLUETOOTH -> 80f
                    rawOutputPass -> 20f
                    else -> adaptiveWifiTargetMs
                },
                currentFillMs = fillMs,
                minDelayMs = 20f,
                maxDelayMs = 180f,
                driftPpm = 0f,
                xruns = maxOf(localUnderruns.get(), remoteUnderruns),
                fecRecovered = fecRecovered.get(),
                plcConcealed = plcConcealed.get(),
            ),
            peers = peers,
            pairingUri = "volhop://$localIp:48099?udp=${WirePacket.UDP_MEDIA_PORT}&v=1",
            estimatedE2eLatencyMs = when {
                activeTransport == TransportKind.BLUETOOTH -> 80f + bt.rttMs * 0.5f
                rawOutputPass -> 20f + ewmaRttMs * 0.5f
                else -> adaptiveWifiTargetMs + ewmaRttMs * 0.5f
            },
            txPps = txPps,
            rxPps = rxPps,
        )
    }

    companion object {
        private const val MAX_JB_FRAMES_WIFI = 64 // 320 ms cap
        private const val MAX_JB_FRAMES_BT = 64   // 320 ms cap
        private const val TX_RETX_CACHE_CAP = 64
        private const val MAX_NACK_RETX_PER_REQ = 12
        private const val NACK_RETRY_COOLDOWN_MS = 25L
        private const val NACK_MAX_RETRIES = 3
    }
}
