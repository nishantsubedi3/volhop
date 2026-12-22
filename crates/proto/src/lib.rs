//! Shared wire protocol, control messages, and telemetry schema for `Volhop`.

pub mod control;
pub mod packet;
pub mod telemetry;

pub use control::{CodecTier, ControlMessage, StreamRole, SwitchMode, TransportKind};
pub use packet::{
    decode_rfcomm_frame, encode_rfcomm_frame, parse_pairing_uri, ControlCommand, MediaHeader,
    NackRequest, PacketType, PairingEndpoint, ProtoError, TelemetryFeedback, AEAD_TAG_LEN,
    CONTROL_CMD_LEN, FLAG_ADPCM, FLAG_DUAL_CAST, FLAG_END_EPOCH, FLAG_HAS_FEC, FLAG_PCM,
    HEADER_LEN, MAX_RFCOMM_FRAME_LEN, MAX_UDP_PAYLOAD, NACK_REQ_LEN, PROTOCOL_VERSION,
    TELEMETRY_FEEDBACK_LEN,
};
pub use telemetry::{
    AudioBufferState, EngineSnapshot, HysteresisPhase, PeerInfo, PipeWireCaptureSource,
    PipeWireState, RecommendationState, TransportMetrics, TransportScore,
};
