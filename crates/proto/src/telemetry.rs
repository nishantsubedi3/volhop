//! Canonical UI/telemetry snapshot schema exported by `libaudio_core`.

use serde::{Deserialize, Serialize};

use crate::control::{CodecTier, StreamRole, SwitchMode, TransportKind};

/// Raw measured network metrics for one transport path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportMetrics {
    pub rtt_ms: f32,
    pub rtt_p95_ms: f32,
    pub jitter_ms: f32,
    /// Packet loss % on UDP, or sender-side stale-drop % on BT RFCOMM.
    pub loss_or_stale_drop_pct: f32,
    /// Optional RSSI in dBm (`None` when Android Classic ACL RSSI is unavailable).
    pub rssi_dbm: Option<f32>,
    /// Measured/estimated capacity divided by active codec tier bitrate.
    pub bw_headroom_ratio: f32,
    pub reachable: bool,
    pub probe_hz: f32,
}

/// Output of the 0–100 composite transport scorer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportScore {
    pub score: f32,
    pub disqualified_reason: Option<String>,
    pub rssi_redistributed: bool,
    pub f_rtt: f32,
    pub f_jitter: f32,
    pub f_loss: f32,
    pub f_rssi: Option<f32>,
    pub f_bw: f32,
}

/// Hysteresis anti-flapping state machine phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HysteresisPhase {
    StableHold,
    CandidateEval,
    DualCastSwitch,
    Cooldown,
}

impl HysteresisPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::StableHold => "STABLE HOLD",
            Self::CandidateEval => "CANDIDATE EVAL",
            Self::DualCastSwitch => "DUAL-CAST SWITCH",
            Self::Cooldown => "COOLDOWN",
        }
    }
}

/// Decision emitted by the recommendation/arbiter engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecommendationState {
    pub phase: HysteresisPhase,
    pub recommended_transport: TransportKind,
    pub should_switch: bool,
    pub emergency: bool,
    pub score_delta: f32,
    pub sustain_elapsed_s: f32,
    pub sustain_required_s: f32,
    pub cooldown_remaining_s: f32,
    pub verdict: String,
}

/// Real-time playback buffer & clock-drift compensation telemetry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioBufferState {
    pub target_delay_ms: f32,
    pub current_fill_ms: f32,
    pub min_delay_ms: f32,
    pub max_delay_ms: f32,
    pub resample_ratio: f64,
    pub drift_ppm: f32,
    pub xruns: u32,
    pub fec_recovered: u32,
    pub plc_concealed: u32,
}

/// Linux PipeWire capture source selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipeWireCaptureSource {
    VirtualSinkOut,
    DefaultSinkMonitor,
}

impl PipeWireCaptureSource {
    pub fn node_name(self) -> &'static str {
        match self {
            Self::VirtualSinkOut => "volhop_out",
            Self::DefaultSinkMonitor => "@DEFAULT_AUDIO_SINK@.monitor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::VirtualSinkOut => "Virtual Speaker (volhop_out — Phone Only)",
            Self::DefaultSinkMonitor => "Default Sink Monitor (Laptop + Phone Both)",
        }
    }
}

/// Linux PipeWire virtual node routing state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipeWireState {
    pub capture_source: PipeWireCaptureSource,
    pub virtual_sink_active: bool,
    pub virtual_mic_enabled: bool,
    pub quantum_frames: u32,
    pub sample_rate_hz: u32,
}

/// Discovered LAN / Bluetooth peer entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: String,
    pub name: String,
    pub ip_addr: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub bt_mac: String,
    pub connected: bool,
    pub discovery_source: String,
}

/// Complete telemetry & control snapshot consumed by Linux and Android UIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub tick: u64,
    pub role: StreamRole,
    pub active_transport: TransportKind,
    pub switch_mode: SwitchMode,
    pub epoch: u16,
    pub codec_tier: CodecTier,
    pub volume: f32,
    pub muted: bool,
    pub raw_output_pass: bool,
    pub wifi_metrics: TransportMetrics,
    pub bt_metrics: TransportMetrics,
    pub wifi_score: TransportScore,
    pub bt_score: TransportScore,
    pub recommendation: RecommendationState,
    pub buffer: AudioBufferState,
    pub pipewire: PipeWireState,
    pub peers: Vec<PeerInfo>,
    pub pairing_uri: String,
    pub estimated_e2e_latency_ms: f32,
}
