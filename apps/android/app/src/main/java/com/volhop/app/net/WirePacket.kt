package com.volhop.app.net

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Exact Kotlin mirror of Rust `crates/proto/src/packet.rs` (16-byte big-endian `MediaHeader`,
 * 16-byte `TelemetryFeedback`, and 2-byte `ControlCommand`).
 */
object WirePacket {
    const val PROTOCOL_VERSION: Int = 1
    const val HEADER_LEN: Int = 16
    const val TELEMETRY_FEEDBACK_LEN: Int = 16
    const val CONTROL_CMD_LEN: Int = 2
    const val NACK_REQ_LEN: Int = 8
    const val PCM_5MS_BYTES: Int = 960 // 240 frames * 2 channels * 2 bytes (48 kHz s16le)
    const val FLAG_HAS_FEC: Int = 1 shl 0
    const val FLAG_PCM: Int = 1 shl 1
    const val FLAG_ADPCM: Int = 1 shl 4

    const val UDP_MEDIA_PORT: Int = 48100
    const val UDP_DISCOVERY_PORT: Int = 48101

    const val TYPE_MEDIA: Int = 1
    const val TYPE_PROBE_PING: Int = 2
    const val TYPE_PROBE_PONG: Int = 3
    const val TYPE_TELEMETRY_ACK: Int = 4
    const val TYPE_CONTROL_MIRROR: Int = 5
    const val TYPE_NACK: Int = 6

    const val CMD_SWITCH_WIFI: Byte = 1
    const val CMD_SWITCH_BT: Byte = 2
    const val CMD_DISCONNECT_WIFI: Byte = 3

    data class Header(
        val version: Int,
        val packetType: Int,
        val flags: Int,
        val epoch: Int,
        val seq: Int,
        val mediaTs: Int,
        val sendTimeUs: Int,
    )

    data class TelemetryFeedback(
        val lossPct: Float,
        val jitterMs: Float,
        val underruns: Int,
        val bufferFillMs: Float,
        val rxKbps: Int,
        val rxPacketsWindow: Int,
    )

    data class NackRequest(
        val baseSeq: Int,
        val bitmap: Int,
    )

    data class PairingEndpoint(
        val ip: String,
        val tcpPort: Int = 48099,
        val udpPort: Int = UDP_MEDIA_PORT,
        val btMac: String? = null,
    )

    /**
     * Exact Kotlin mirror of Rust `volhop_proto::parse_pairing_uri`.
     * Supports `volhop://<ip>[:<tcp>][?udp=<port>&bt=<mac>&v=1]` and plain `<ip>[:<udp>]`.
     */
    fun parsePairingUri(raw: String): PairingEndpoint? {
        var s = raw.trim()
        if (s.startsWith("QR-Code:")) {
            s = s.removePrefix("QR-Code:").trim()
        }
        if (s.isEmpty()) return null

        var tcpPort = 48099
        var udpPort = UDP_MEDIA_PORT
        var btMac: String? = null
        val isUri = s.startsWith("volhop://") || s.startsWith("btashare://")

        val hostPort: String
        val query: String?
        if (isUri) {
            val rest = if (s.startsWith("volhop://")) s.removePrefix("volhop://") else s.removePrefix("btashare://")
            val qIdx = rest.indexOf('?')
            if (qIdx >= 0) {
                hostPort = rest.substring(0, qIdx).trimEnd('/')
                query = rest.substring(qIdx + 1)
            } else {
                hostPort = rest.trimEnd('/')
                query = null
            }
        } else {
            hostPort = s
            query = null
        }

        if (query != null) {
            for (pair in query.split('&')) {
                val eqIdx = pair.indexOf('=')
                if (eqIdx <= 0) continue
                val key = pair.substring(0, eqIdx).trim()
                val value = pair.substring(eqIdx + 1).trim()
                when (key) {
                    "udp" -> value.toIntOrNull()?.takeIf { it in 1..65535 }?.let { udpPort = it }
                    "tcp" -> value.toIntOrNull()?.takeIf { it in 1..65535 }?.let { tcpPort = it }
                    "bt" -> if (value.isNotEmpty()) btMac = value.uppercase()
                }
            }
        }

        val ipStr = when {
            hostPort.startsWith('[') -> {
                val end = hostPort.indexOf(']')
                if (end < 0) return null
                val addr = hostPort.substring(1, end)
                val after = hostPort.substring(end + 1)
                if (after.startsWith(':')) {
                    val parsed = after.substring(1).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
                    if (isUri) tcpPort = parsed else udpPort = parsed
                }
                addr
            }
            hostPort.count { it == ':' } == 1 -> {
                val cIdx = hostPort.indexOf(':')
                val addr = hostPort.substring(0, cIdx)
                val parsed = hostPort.substring(cIdx + 1).toIntOrNull()?.takeIf { it in 1..65535 } ?: return null
                if (isUri) tcpPort = parsed else udpPort = parsed
                addr
            }
            else -> hostPort
        }.trim()

        val ipv4 = Regex("""^(\d{1,3}\.){3}\d{1,3}$""")
        val validIp = if (ipv4.matches(ipStr)) {
            ipStr.split('.').all { it.toIntOrNull() in 0..255 }
        } else {
            ipStr.contains(':') && ipStr.all { it.isDigit() || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' }
        }
        if (!validIp) return null

        return PairingEndpoint(ip = ipStr, tcpPort = tcpPort, udpPort = udpPort, btMac = btMac)
    }

    fun encodeHeader(
        packetType: Int,
        flags: Int,
        epoch: Int,
        seq: Int,
        mediaTs: Int,
        sendTimeUs: Int,
        dst: ByteArray,
        offset: Int = 0,
    ) {
        val verType = ((PROTOCOL_VERSION and 0x07) shl 5) or (packetType and 0x1F)
        val buf = ByteBuffer.wrap(dst, offset, HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
        buf.put(verType.toByte())
        buf.put((flags and 0xFF).toByte())
        buf.putShort((epoch and 0xFFFF).toShort())
        buf.putInt(seq)
        buf.putInt(mediaTs)
        buf.putInt(sendTimeUs)
    }

    fun decodeHeader(src: ByteArray, length: Int, offset: Int = 0): Header? {
        if (length < HEADER_LEN) return null
        val buf = ByteBuffer.wrap(src, offset, HEADER_LEN).order(ByteOrder.BIG_ENDIAN)
        val verType = buf.get().toInt() and 0xFF
        val version = verType ushr 5
        if (version != PROTOCOL_VERSION) return null
        val packetType = verType and 0x1F
        val flags = buf.get().toInt() and 0xFF
        val epoch = buf.short.toInt() and 0xFFFF
        val seq = buf.int
        val mediaTs = buf.int
        val sendTimeUs = buf.int
        return Header(version, packetType, flags, epoch, seq, mediaTs, sendTimeUs)
    }

    fun encodeTelemetryFeedback(fb: TelemetryFeedback, dst: ByteArray, offset: Int = 0) {
        val buf = ByteBuffer.wrap(dst, offset, TELEMETRY_FEEDBACK_LEN).order(ByteOrder.BIG_ENDIAN)
        buf.putShort((fb.lossPct.coerceIn(0f, 100f) * 100f).toInt().toShort())
        buf.putShort((fb.jitterMs.coerceIn(0f, 6000f) * 10f).toInt().toShort())
        buf.putInt(fb.underruns)
        buf.putShort((fb.bufferFillMs.coerceIn(0f, 6000f) * 10f).toInt().toShort())
        buf.putShort(fb.rxKbps.coerceIn(0, 65535).toShort())
        buf.putInt(fb.rxPacketsWindow)
    }

    fun decodeTelemetryFeedback(src: ByteArray, offset: Int, length: Int): TelemetryFeedback? {
        if (length < TELEMETRY_FEEDBACK_LEN) return null
        val buf = ByteBuffer.wrap(src, offset, TELEMETRY_FEEDBACK_LEN).order(ByteOrder.BIG_ENDIAN)
        val lossX100 = buf.short.toInt() and 0xFFFF
        val jitX10 = buf.short.toInt() and 0xFFFF
        val underruns = buf.int
        val fillX10 = buf.short.toInt() and 0xFFFF
        val kbps = buf.short.toInt() and 0xFFFF
        val pktWin = buf.int
        return TelemetryFeedback(
            lossPct = lossX100 / 100f,
            jitterMs = jitX10 / 10f,
            underruns = underruns,
            bufferFillMs = fillX10 / 10f,
            rxKbps = kbps,
            rxPacketsWindow = pktWin,
        )
    }

    fun encodeNackRequest(req: NackRequest, dst: ByteArray, offset: Int = 0) {
        val buf = ByteBuffer.wrap(dst, offset, NACK_REQ_LEN).order(ByteOrder.BIG_ENDIAN)
        buf.putInt(req.baseSeq)
        buf.putInt(req.bitmap)
    }

    fun decodeNackRequest(src: ByteArray, offset: Int, length: Int): NackRequest? {
        if (length < NACK_REQ_LEN) return null
        val buf = ByteBuffer.wrap(src, offset, NACK_REQ_LEN).order(ByteOrder.BIG_ENDIAN)
        return NackRequest(baseSeq = buf.int, bitmap = buf.int)
    }
}
