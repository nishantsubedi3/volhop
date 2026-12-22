package com.volhop.app.model

import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/** Mirrors Rust `volhop_proto::StreamRole`. */
enum class StreamRole(val label: String) {
    SERVER("SERVER"),
    RECEIVER("RECEIVER"),
    FULL_DUPLEX("FULL-DUPLEX"),
}

/** Mirrors Rust `volhop_proto::TransportKind`. */
enum class TransportKind(val label: String) {
    WIFI("Wi-Fi"),
    BLUETOOTH("Bluetooth");

    fun other(): TransportKind = if (this == WIFI) BLUETOOTH else WIFI
}

/** Mirrors Rust `volhop_proto::SwitchMode`. */
sealed class SwitchMode(val label: String) {
    data object RecommendOnly : SwitchMode("Recommend Only")
    data object AutoSwitch : SwitchMode("Auto-Switch")
    data class ManualLock(val target: TransportKind) :
        SwitchMode(if (target == TransportKind.WIFI) "Lock Wi-Fi" else "Lock BT")
}

/** Mirrors Rust `volhop_proto::CodecTier`. */
enum class CodecTier(val shortLabel: String, val label: String, val bitrateKbps: Int) {
    TIER0_OPUS_48("Opus 48k", "Tier 0 • Opus 48 kbps (20 ms + FEC)", 48),
    TIER1_OPUS_96("Opus 96k", "Tier 1 • Opus 96 kbps (20 ms + FEC)", 96),
    TIER2_OPUS_160("Opus 160k", "Tier 2 • Opus 160 kbps (Balanced)", 160),
    TIER3_OPUS_256("Opus 256k", "Tier 3 • Opus 256 kbps (10 ms Low-Delay)", 256),
    TIER4_PCM_5MS("PCM 5ms", "Tier 4 • PCM s16le (5 ms / 960 B)", 1536);

    fun allowedOn(transport: TransportKind): Boolean = when {
        this == TIER4_PCM_5MS && transport == TransportKind.BLUETOOTH -> false
        this == TIER3_OPUS_256 && transport == TransportKind.BLUETOOTH -> false
        else -> true
    }
}

enum class HysteresisPhase(val label: String) {
    STABLE_HOLD("STABLE HOLD"),
    CANDIDATE_EVAL("CANDIDATE EVAL"),
    DUAL_CAST_SWITCH("DUAL-CAST SWITCH"),
    COOLDOWN("COOLDOWN"),
}

data class TransportMetrics(
    val rttMs: Float,
    val rttP95Ms: Float,
    val jitterMs: Float,
    val lossOrStaleDropPct: Float,
    val rssiDbm: Float?,
    val bwHeadroomRatio: Float,
    val reachable: Boolean,
    val probeHz: Float,
)

data class TransportScore(
    val score: Float,
    val disqualifiedReason: String? = null,
    val rssiRedistributed: Boolean = false,
)

data class RecommendationState(
    val phase: HysteresisPhase,
    val recommendedTransport: TransportKind,
    val shouldSwitch: Boolean,
    val emergency: Boolean,
    val scoreDelta: Float,
    val sustainElapsedS: Float,
    val sustainRequiredS: Float,
    val cooldownRemainingS: Float,
    val verdict: String,
)

data class AudioBufferState(
    val targetDelayMs: Float,
    val currentFillMs: Float,
    val minDelayMs: Float,
    val maxDelayMs: Float,
    val driftPpm: Float,
    val xruns: Int,
    val fecRecovered: Int,
    val plcConcealed: Int,
)

data class PeerInfo(
    val id: String,
    val name: String,
    val ipAddr: String,
    val tcpPort: Int,
    val udpPort: Int,
    val btMac: String,
    val connected: Boolean,
    val discoverySource: String,
)

data class EngineSnapshot(
    val tick: Long,
    val role: StreamRole,
    val activeTransport: TransportKind,
    val switchMode: SwitchMode,
    val epoch: Int,
    val codecTier: CodecTier,
    val volume: Float,
    val muted: Boolean,
    val rawOutputPass: Boolean = false,
    val wifiMetrics: TransportMetrics,
    val btMetrics: TransportMetrics,
    val wifiScore: TransportScore,
    val btScore: TransportScore,
    val recommendation: RecommendationState,
    val buffer: AudioBufferState,
    val peers: List<PeerInfo>,
    val pairingUri: String,
    val estimatedE2eLatencyMs: Float,
    val txPps: Int = 0,
    val rxPps: Int = 0,
)

/** Exact port of Rust `volhop_net::scoring::compute_score` (factors p95 RTT spikes). */
fun computeTransportScore(m: TransportMetrics): TransportScore {
    fun clamp0100(v: Float) = max(0f, min(100f, v))

    val reason = when {
        !m.reachable -> "DISQUALIFIED: Unreachable"
        m.lossOrStaleDropPct > 10f -> "DISQUALIFIED: Loss > 10%"
        m.rttMs > 200f || m.rttP95Ms > 400f -> "DISQUALIFIED: RTT > 200 ms"
        else -> null
    }
    if (reason != null) {
        return TransportScore(0f, reason, m.rssiDbm == null)
    }

    val effRtt = if (m.rttP95Ms > m.rttMs) 0.6f * m.rttMs + 0.4f * m.rttP95Ms else m.rttMs
    val fRtt = clamp0100(100f * (150f - effRtt) / 140f)
    val fJit = clamp0100(100f * (40f - m.jitterMs) / 38f)
    val fLoss = clamp0100(100f * (8f - m.lossOrStaleDropPct) / 8f)
    val fBw = clamp0100(100f * (m.bwHeadroomRatio - 1f) / 3f)

    val raw = if (m.rssiDbm != null) {
        val fRssi = clamp0100(100f * (m.rssiDbm + 90f) / 40f)
        0.30f * fRtt + 0.25f * fJit + 0.25f * fLoss + 0.10f * fRssi + 0.10f * fBw
    } else {
        (0.30f * fRtt + 0.25f * fJit + 0.25f * fLoss + 0.10f * fBw) / 0.90f
    }

    return TransportScore(
        score = (raw * 10f).roundToInt() / 10f,
        disqualifiedReason = null,
        rssiRedistributed = m.rssiDbm == null,
    )
}
