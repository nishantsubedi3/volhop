//! Control-plane enums and negotiation messages shared by Linux and Android.

use serde::{Deserialize, Serialize};

/// Reversible role assigned to a peer in the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamRole {
    Server,
    Receiver,
    FullDuplex,
}

impl StreamRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Server => "SERVER",
            Self::Receiver => "RECEIVER",
            Self::FullDuplex => "FULL-DUPLEX",
        }
    }
}

/// Physical media transport layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Wifi,
    Bluetooth,
}

impl TransportKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "Bluetooth",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Wifi => Self::Bluetooth,
            Self::Bluetooth => Self::Wifi,
        }
    }
}

/// Switching policy governing the recommendation/arbiter engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", content = "target", rename_all = "snake_case")]
pub enum SwitchMode {
    RecommendOnly,
    AutoSwitch,
    ManualLock(TransportKind),
}

impl SwitchMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::RecommendOnly => "Recommend Only",
            Self::AutoSwitch => "Auto-Switch",
            Self::ManualLock(TransportKind::Wifi) => "Lock Wi-Fi",
            Self::ManualLock(TransportKind::Bluetooth) => "Lock BT",
        }
    }
}

/// Adaptive Bitrate (ABR) ladder matching the specification in `plan.html`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodecTier {
    Tier0Opus48,
    Tier1Opus96,
    Tier2Opus160,
    Tier3Opus256,
    Tier4Pcm5ms,
}

impl CodecTier {
    pub const ALL: [CodecTier; 5] = [
        Self::Tier0Opus48,
        Self::Tier1Opus96,
        Self::Tier2Opus160,
        Self::Tier3Opus256,
        Self::Tier4Pcm5ms,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::Tier0Opus48 => 0,
            Self::Tier1Opus96 => 1,
            Self::Tier2Opus160 => 2,
            Self::Tier3Opus256 => 3,
            Self::Tier4Pcm5ms => 4,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL.get(idx).copied().unwrap_or(Self::Tier3Opus256)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tier0Opus48 => "Tier 0 • Opus 48 kbps (20 ms + FEC)",
            Self::Tier1Opus96 => "Tier 1 • Opus 96 kbps (20 ms + FEC)",
            Self::Tier2Opus160 => "Tier 2 • Opus 160 kbps (Balanced)",
            Self::Tier3Opus256 => "Tier 3 • Opus 256 kbps (10 ms Low-Delay)",
            Self::Tier4Pcm5ms => "Tier 4 • PCM s16le (5 ms / 960 B)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Tier0Opus48 => "Opus 48k",
            Self::Tier1Opus96 => "Opus 96k",
            Self::Tier2Opus160 => "Opus 160k",
            Self::Tier3Opus256 => "Opus 256k",
            Self::Tier4Pcm5ms => "PCM 5ms",
        }
    }

    pub fn bitrate_kbps(self) -> u32 {
        match self {
            Self::Tier0Opus48 => 48,
            Self::Tier1Opus96 => 96,
            Self::Tier2Opus160 => 160,
            Self::Tier3Opus256 => 256,
            Self::Tier4Pcm5ms => 1_536,
        }
    }

    pub fn frame_duration_ms(self, transport: TransportKind) -> u32 {
        match self {
            Self::Tier0Opus48 | Self::Tier1Opus96 => 20,
            Self::Tier2Opus160 => match transport {
                TransportKind::Wifi => 10,
                TransportKind::Bluetooth => 20,
            },
            Self::Tier3Opus256 => 10,
            Self::Tier4Pcm5ms => 5,
        }
    }

    pub fn uses_pcm(self) -> bool {
        matches!(self, Self::Tier4Pcm5ms)
    }

    pub fn default_fec(self) -> bool {
        matches!(self, Self::Tier0Opus48 | Self::Tier1Opus96)
    }

    pub fn allowed_on(self, transport: TransportKind) -> bool {
        match (self, transport) {
            (Self::Tier4Pcm5ms, TransportKind::Bluetooth) => false,
            (Self::Tier3Opus256, TransportKind::Bluetooth) => false,
            _ => true,
        }
    }
}

/// Reliable control-plane message exchanged over TCP `:48099` and BT RFCOMM mirror.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    Hello {
        peer_id: String,
        device_name: String,
        bt_mac: String,
        udp_port: u16,
        caps: Vec<String>,
    },
    SetRole {
        role: StreamRole,
    },
    SetCodecTier {
        tier: CodecTier,
    },
    SwitchPrepare {
        target: TransportKind,
        next_epoch: u16,
        tier: CodecTier,
    },
    SwitchReady {
        target: TransportKind,
        next_epoch: u16,
    },
    SwitchCommit {
        active: TransportKind,
        epoch: u16,
    },
    EmergencySwitch {
        target: TransportKind,
        reason: String,
    },
    ProbeSummary {
        transport: TransportKind,
        rtt_ms: f32,
        jitter_ms: f32,
        loss_pct: f32,
        bw_headroom_ratio: f32,
    },
}
