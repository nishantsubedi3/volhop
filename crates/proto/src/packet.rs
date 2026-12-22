//! 16-byte fixed binary media header, telemetry feedback payload, control mirror command,
//! and RFCOMM length-prefixed framing helpers.
//!
//! Layout (big-endian on the wire, authenticated as AEAD Associated Data):
//! - Byte 0: `ver (high 3 bits) | type (low 5 bits)`
//! - Byte 1: `flags` (`HAS_FEC | PCM | DUAL_CAST | END_EPOCH | ADPCM`)
//! - Bytes 2..4: `epoch` (`u16`)
//! - Bytes 4..8: `seq` (`u32`)
//! - Bytes 8..12: `media_ts` (`u32`, 48 kHz sample clock)
//! - Bytes 12..16: `send_time_us` (`u32`, wrapping monotonic microseconds)

use thiserror::Error;

/// Current wire protocol version (3-bit field, values 0..=7).
pub const PROTOCOL_VERSION: u8 = 1;

/// Fixed header length in bytes.
pub const HEADER_LEN: usize = 16;

/// Fixed receiver-to-sender telemetry feedback payload length in bytes.
pub const TELEMETRY_FEEDBACK_LEN: usize = 16;

/// Fixed live control mirror command payload length in bytes.
pub const CONTROL_CMD_LEN: usize = 2;

/// Fixed selective NACK retransmission request payload length in bytes.
pub const NACK_REQ_LEN: usize = 8;

/// ChaCha20-Poly1305 authentication tag size in bytes.
pub const AEAD_TAG_LEN: usize = 16;

/// Safe maximum UDP payload size under 1500 B Ethernet/Wi-Fi MTU.
pub const MAX_UDP_PAYLOAD: usize = 1200;

/// Flag: payload includes Opus in-band LBRR Forward Error Correction.
pub const FLAG_HAS_FEC: u8 = 1 << 0;
/// Flag: payload is uncompressed 5 ms PCM (`s16le`) instead of Opus.
pub const FLAG_PCM: u8 = 1 << 1;
/// Flag: packet belongs to a make-before-break dual-cast overlap window.
pub const FLAG_DUAL_CAST: u8 = 1 << 2;
/// Flag: final frame emitted under this epoch before transport demotion.
pub const FLAG_END_EPOCH: u8 = 1 << 3;
/// Flag: payload is self-contained stereo IMA-ADPCM (384 kbps @ 48 kHz).
pub const FLAG_ADPCM: u8 = 1 << 4;

/// Errors encountered while encoding or decoding wire frames.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("buffer too short: need {expected} bytes, got {actual}")]
    BufferTooShort { expected: usize, actual: usize },
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),
    #[error("unknown packet type discriminant: {0}")]
    UnknownPacketType(u8),
    #[error("frame payload exceeds max length ({len} > {max})")]
    FrameTooLarge { len: usize, max: usize },
}

/// 5-bit packet type discriminant carried in byte 0.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketType {
    Media = 1,
    ProbePing = 2,
    ProbePong = 3,
    TelemetryAck = 4,
    ControlMirror = 5,
    Nack = 6,
}

impl PacketType {
    pub fn from_raw(value: u8) -> Result<Self, ProtoError> {
        match value & 0x1F {
            1 => Ok(Self::Media),
            2 => Ok(Self::ProbePing),
            3 => Ok(Self::ProbePong),
            4 => Ok(Self::TelemetryAck),
            5 => Ok(Self::ControlMirror),
            6 => Ok(Self::Nack),
            other => Err(ProtoError::UnknownPacketType(other)),
        }
    }
}

/// Fixed 16-byte wire header mirroring the `#[repr(C, packed)]` specification.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaHeader {
    pub ver_type: u8,
    pub flags: u8,
    pub epoch: u16,
    pub seq: u32,
    pub media_ts: u32,
    pub send_time_us: u32,
}

const _: () = assert!(core::mem::size_of::<MediaHeader>() == HEADER_LEN);

impl MediaHeader {
    /// Construct a new header using [`PROTOCOL_VERSION`].
    pub fn new(
        packet_type: PacketType,
        flags: u8,
        epoch: u16,
        seq: u32,
        media_ts: u32,
        send_time_us: u32,
    ) -> Self {
        let ver_type = ((PROTOCOL_VERSION & 0x07) << 5) | (packet_type as u8 & 0x1F);
        Self {
            ver_type,
            flags,
            epoch,
            seq,
            media_ts,
            send_time_us,
        }
    }

    pub fn version(&self) -> u8 {
        self.ver_type >> 5
    }

    pub fn packet_type(&self) -> Result<PacketType, ProtoError> {
        PacketType::from_raw(self.ver_type)
    }

    pub fn has_flag(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    /// Serialize into a big-endian 16-byte wire array.
    pub fn to_bytes(self) -> [u8; HEADER_LEN] {
        let mut buf = [0u8; HEADER_LEN];
        buf[0] = self.ver_type;
        buf[1] = self.flags;
        let epoch = self.epoch;
        let seq = self.seq;
        let media_ts = self.media_ts;
        let send_time_us = self.send_time_us;
        buf[2..4].copy_from_slice(&epoch.to_be_bytes());
        buf[4..8].copy_from_slice(&seq.to_be_bytes());
        buf[8..12].copy_from_slice(&media_ts.to_be_bytes());
        buf[12..16].copy_from_slice(&send_time_us.to_be_bytes());
        buf
    }

    /// Parse and validate a big-endian 16-byte header from a slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < HEADER_LEN {
            return Err(ProtoError::BufferTooShort {
                expected: HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let ver = bytes[0] >> 5;
        if ver != PROTOCOL_VERSION {
            return Err(ProtoError::UnsupportedVersion(ver));
        }
        let _ = PacketType::from_raw(bytes[0])?;
        Ok(Self {
            ver_type: bytes[0],
            flags: bytes[1],
            epoch: u16::from_be_bytes([bytes[2], bytes[3]]),
            seq: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            media_ts: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            send_time_us: u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
        })
    }

    /// Derive a 12-byte ChaCha20-Poly1305 nonce from `(epoch, seq)`.
    pub fn derive_nonce(self) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        let epoch = self.epoch;
        let seq = self.seq;
        nonce[0..2].copy_from_slice(&epoch.to_be_bytes());
        nonce[4..8].copy_from_slice(&seq.to_be_bytes());
        nonce
    }
}

/// Fixed 16-byte receiver-to-sender telemetry feedback sent inside `PacketType::TelemetryAck`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TelemetryFeedback {
    /// Sliding-window packet loss percentage multiplied by 100 (e.g. `425` = `4.25%`).
    pub rx_loss_pct_x100: u16,
    /// RFC 3550 receiver inter-arrival jitter in ms multiplied by 10 (e.g. `124` = `12.4 ms`).
    pub rx_jitter_ms_x10: u16,
    /// Cumulative AudioTrack / playback underruns + jitter-buffer dropped frames.
    pub rx_underruns: u32,
    /// Live receiver jitter buffer fill in ms multiplied by 10.
    pub rx_buffer_fill_ms_x10: u16,
    /// Measured receiver throughput in kbps.
    pub rx_kbps: u16,
    /// Packets received in recent sliding window.
    pub rx_packets_window: u32,
}

impl TelemetryFeedback {
    pub fn from_floats(
        loss_pct: f32,
        jitter_ms: f32,
        underruns: u32,
        buffer_fill_ms: f32,
        rx_kbps: f32,
        rx_packets_window: u32,
    ) -> Self {
        Self {
            rx_loss_pct_x100: (loss_pct.clamp(0.0, 100.0) * 100.0).round() as u16,
            rx_jitter_ms_x10: (jitter_ms.clamp(0.0, 6000.0) * 10.0).round() as u16,
            rx_underruns: underruns,
            rx_buffer_fill_ms_x10: (buffer_fill_ms.clamp(0.0, 6000.0) * 10.0).round() as u16,
            rx_kbps: rx_kbps.clamp(0.0, u16::MAX as f32).round() as u16,
            rx_packets_window,
        }
    }

    pub fn loss_pct(self) -> f32 {
        self.rx_loss_pct_x100 as f32 / 100.0
    }

    pub fn jitter_ms(self) -> f32 {
        self.rx_jitter_ms_x10 as f32 / 10.0
    }

    pub fn buffer_fill_ms(self) -> f32 {
        self.rx_buffer_fill_ms_x10 as f32 / 10.0
    }

    pub fn to_bytes(self) -> [u8; TELEMETRY_FEEDBACK_LEN] {
        let mut buf = [0u8; TELEMETRY_FEEDBACK_LEN];
        buf[0..2].copy_from_slice(&self.rx_loss_pct_x100.to_be_bytes());
        buf[2..4].copy_from_slice(&self.rx_jitter_ms_x10.to_be_bytes());
        buf[4..8].copy_from_slice(&self.rx_underruns.to_be_bytes());
        buf[8..10].copy_from_slice(&self.rx_buffer_fill_ms_x10.to_be_bytes());
        buf[10..12].copy_from_slice(&self.rx_kbps.to_be_bytes());
        buf[12..16].copy_from_slice(&self.rx_packets_window.to_be_bytes());
        buf
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < TELEMETRY_FEEDBACK_LEN {
            return Err(ProtoError::BufferTooShort {
                expected: TELEMETRY_FEEDBACK_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            rx_loss_pct_x100: u16::from_be_bytes([bytes[0], bytes[1]]),
            rx_jitter_ms_x10: u16::from_be_bytes([bytes[2], bytes[3]]),
            rx_underruns: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            rx_buffer_fill_ms_x10: u16::from_be_bytes([bytes[8], bytes[9]]),
            rx_kbps: u16::from_be_bytes([bytes[10], bytes[11]]),
            rx_packets_window: u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
        })
    }
}

/// Compact 2-byte live control command sent inside `PacketType::ControlMirror`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlCommand {
    SwitchToWifi = 1,
    SwitchToBluetooth = 2,
    DisconnectWifi = 3,
}

impl ControlCommand {
    pub fn to_bytes(self) -> [u8; CONTROL_CMD_LEN] {
        [self as u8, 0]
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match *bytes.first()? {
            1 => Some(Self::SwitchToWifi),
            2 => Some(Self::SwitchToBluetooth),
            3 => Some(Self::DisconnectWifi),
            _ => None,
        }
    }
}

/// Selective NACK request payload sent inside `PacketType::Nack`.
///
/// Bit `k` (`0..32`) set in `bitmap` requests retransmission of `(hdr.epoch, base_seq.wrapping_add(k))`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NackRequest {
    pub base_seq: u32,
    pub bitmap: u32,
}

impl NackRequest {
    pub fn to_bytes(self) -> [u8; NACK_REQ_LEN] {
        let mut buf = [0u8; NACK_REQ_LEN];
        buf[0..4].copy_from_slice(&self.base_seq.to_be_bytes());
        buf[4..8].copy_from_slice(&self.bitmap.to_be_bytes());
        buf
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtoError> {
        if bytes.len() < NACK_REQ_LEN {
            return Err(ProtoError::BufferTooShort {
                expected: NACK_REQ_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            base_seq: u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            bitmap: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        })
    }
}

/// Parsed pairing endpoint decoded from a `volhop://` QR code or manual IP input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingEndpoint {
    pub ip: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub bt_mac: Option<String>,
}

/// Parse a `volhop://<ip>[:<tcp_port>][?udp=<port>&bt=<mac>&v=1]` URI or plain `<ip>[:<udp_port>]`.
///
/// Strips leading/trailing whitespace and an optional `QR-Code:` prefix emitted by `zbar`.
pub fn parse_pairing_uri(raw: &str) -> Option<PairingEndpoint> {
    let mut s = raw.trim();
    if let Some(rest) = s.strip_prefix("QR-Code:") {
        s = rest.trim();
    }
    if s.is_empty() {
        return None;
    }

    let mut tcp_port: u16 = 48099;
    let mut udp_port: u16 = 48100;
    let mut bt_mac: Option<String> = None;

    let (host_port, query) = if let Some(rest) = s.strip_prefix("volhop://").or_else(|| s.strip_prefix("btashare://")) {
        match rest.split_once('?') {
            Some((hp, q)) => (hp.trim_end_matches('/'), Some(q)),
            None => (rest.trim_end_matches('/'), None),
        }
    } else {
        (s, None)
    };

    if let Some(q) = query {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                match k.trim() {
                    "udp" => {
                        if let Ok(p) = v.trim().parse::<u16>() {
                            if p > 0 {
                                udp_port = p;
                            }
                        }
                    }
                    "tcp" => {
                        if let Ok(p) = v.trim().parse::<u16>() {
                            if p > 0 {
                                tcp_port = p;
                            }
                        }
                    }
                    "bt" => {
                        let mac = v.trim();
                        if !mac.is_empty() {
                            bt_mac = Some(mac.to_uppercase());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let is_uri = s.starts_with("volhop://") || s.starts_with("btashare://");
    let ip_str = if let Some(rest) = host_port.strip_prefix('[') {
        // Bracketed IPv6 literal, e.g. [::1]:48099
        let (addr, after) = rest.split_once(']')?;
        if let Some(port_str) = after.strip_prefix(':') {
            let parsed = port_str.parse::<u16>().ok()?;
            if is_uri {
                tcp_port = parsed;
            } else {
                udp_port = parsed;
            }
        }
        addr
    } else if host_port.matches(':').count() == 1 {
        let (addr, port_str) = host_port.split_once(':')?;
        let parsed = port_str.parse::<u16>().ok()?;
        if is_uri {
            tcp_port = parsed;
        } else {
            udp_port = parsed;
        }
        addr
    } else {
        host_port
    };

    let ip: core::net::IpAddr = ip_str.trim().parse().ok()?;
    Some(PairingEndpoint {
        ip: ip.to_string(),
        tcp_port,
        udp_port,
        bt_mac,
    })
}

/// Prefix a wire frame with a big-endian `u16` length for Classic BT RFCOMM stream delivery.
pub fn encode_rfcomm_frame(frame: &[u8]) -> Result<Vec<u8>, ProtoError> {
    if frame.len() > u16::MAX as usize {
        return Err(ProtoError::FrameTooLarge {
            len: frame.len(),
            max: u16::MAX as usize,
        });
    }
    let mut out = Vec::with_capacity(2 + frame.len());
    out.extend_from_slice(&(frame.len() as u16).to_be_bytes());
    out.extend_from_slice(frame);
    Ok(out)
}

/// Maximum RFCOMM frame length in bytes (generous for raw/control frames).
pub const MAX_RFCOMM_FRAME_LEN: usize = 4096;

/// Attempt to decode one length-prefixed RFCOMM frame from `stream_buf`.
///
/// Returns `Ok(Some((frame, bytes_consumed)))` when a complete frame is available.
pub fn decode_rfcomm_frame(stream_buf: &[u8]) -> Result<Option<(&[u8], usize)>, ProtoError> {
    if stream_buf.len() < 2 {
        return Ok(None);
    }
    let len = u16::from_be_bytes([stream_buf[0], stream_buf[1]]) as usize;
    if len == 0 || len > MAX_RFCOMM_FRAME_LEN {
        return Err(ProtoError::FrameTooLarge {
            len,
            max: MAX_RFCOMM_FRAME_LEN,
        });
    }
    let total = 2 + len;
    if stream_buf.len() < total {
        return Ok(None);
    }
    Ok(Some((&stream_buf[2..total], total)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_size_and_roundtrip() {
        assert_eq!(core::mem::size_of::<MediaHeader>(), 16);
        let hdr = MediaHeader::new(
            PacketType::Media,
            FLAG_HAS_FEC | FLAG_DUAL_CAST | FLAG_ADPCM,
            7,
            42_001,
            480_000,
            1_234_567,
        );
        let bytes = hdr.to_bytes();
        let parsed = MediaHeader::from_bytes(&bytes).expect("header must parse");
        assert_eq!(parsed, hdr);
        assert_eq!(parsed.version(), PROTOCOL_VERSION);
        assert_eq!(parsed.packet_type().unwrap(), PacketType::Media);
        assert!(parsed.has_flag(FLAG_HAS_FEC));
        assert!(parsed.has_flag(FLAG_DUAL_CAST));
        assert!(parsed.has_flag(FLAG_ADPCM));
        assert!(!parsed.has_flag(FLAG_PCM));
    }

    #[test]
    fn telemetry_feedback_roundtrip() {
        let fb = TelemetryFeedback::from_floats(4.25, 18.7, 9, 32.5, 1536.0, 192);
        let bytes = fb.to_bytes();
        let decoded = TelemetryFeedback::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, fb);
        assert!((decoded.loss_pct() - 4.25).abs() < 0.01);
        assert!((decoded.jitter_ms() - 18.7).abs() < 0.1);
        assert!((decoded.buffer_fill_ms() - 32.5).abs() < 0.1);
        assert_eq!(decoded.rx_underruns, 9);
        assert_eq!(decoded.rx_packets_window, 192);
    }

    #[test]
    fn control_command_roundtrip() {
        assert_eq!(
            ControlCommand::from_bytes(&ControlCommand::SwitchToBluetooth.to_bytes()),
            Some(ControlCommand::SwitchToBluetooth)
        );
        assert_eq!(
            ControlCommand::from_bytes(&ControlCommand::SwitchToWifi.to_bytes()),
            Some(ControlCommand::SwitchToWifi)
        );
        assert_eq!(
            ControlCommand::from_bytes(&ControlCommand::DisconnectWifi.to_bytes()),
            Some(ControlCommand::DisconnectWifi)
        );
    }

    #[test]
    fn rejects_bad_version_and_short_buffer() {
        let short = [0u8; 10];
        assert!(matches!(
            MediaHeader::from_bytes(&short),
            Err(ProtoError::BufferTooShort { .. })
        ));
        let mut bad = MediaHeader::new(PacketType::Media, 0, 1, 1, 0, 0).to_bytes();
        bad[0] = (2 << 5) | (PacketType::Media as u8);
        assert_eq!(
            MediaHeader::from_bytes(&bad),
            Err(ProtoError::UnsupportedVersion(2))
        );
    }

    #[test]
    fn rfcomm_framing_roundtrip() {
        let hdr = MediaHeader::new(PacketType::ProbePing, 0, 1, 9, 0, 500).to_bytes();
        let framed = encode_rfcomm_frame(&hdr).unwrap();
        assert_eq!(framed.len(), 18);
        assert_eq!(decode_rfcomm_frame(&framed[..5]).unwrap(), None);
        let (decoded, used) = decode_rfcomm_frame(&framed).unwrap().unwrap();
        assert_eq!(used, 18);
        assert_eq!(decoded, &hdr);
    }

    #[test]
    fn rfcomm_framing_accepts_large_4096_frame() {
        let big = vec![0x42u8; MAX_RFCOMM_FRAME_LEN];
        let framed = encode_rfcomm_frame(&big).unwrap();
        let (decoded, used) = decode_rfcomm_frame(&framed).unwrap().unwrap();
        assert_eq!(used, 2 + MAX_RFCOMM_FRAME_LEN);
        assert_eq!(decoded.len(), MAX_RFCOMM_FRAME_LEN);
    }

    #[test]
    fn nack_request_roundtrip() {
        let req = NackRequest {
            base_seq: 1024,
            bitmap: 0b0000_0101_0001,
        };
        let bytes = req.to_bytes();
        assert_eq!(bytes.len(), NACK_REQ_LEN);
        let parsed = NackRequest::from_bytes(&bytes).expect("nack must parse");
        assert_eq!(parsed, req);
        assert_eq!(PacketType::from_raw(6).unwrap(), PacketType::Nack);
        assert!(matches!(
            NackRequest::from_bytes(&bytes[..4]),
            Err(ProtoError::BufferTooShort { .. })
        ));
    }

    #[test]
    fn pairing_uri_parsing_variants() {
        let full = parse_pairing_uri("volhop://192.168.8.18:48099?udp=48200&bt=3c:af:b7:11:8c:07&v=1")
            .expect("full URI must parse");
        assert_eq!(full.ip, "192.168.8.18");
        assert_eq!(full.tcp_port, 48099);
        assert_eq!(full.udp_port, 48200);
        assert_eq!(full.bt_mac.as_deref(), Some("3C:AF:B7:11:8C:07"));

        let prefixed = parse_pairing_uri("QR-Code:volhop://192.168.8.5:48099?udp=48100&v=1\n")
            .expect("QR-Code prefix must strip");
        assert_eq!(prefixed.ip, "192.168.8.5");
        assert_eq!(prefixed.udp_port, 48100);
        assert_eq!(prefixed.bt_mac, None);

        let plain = parse_pairing_uri("10.0.0.42").expect("plain IP must parse");
        assert_eq!(plain.ip, "10.0.0.42");
        assert_eq!(plain.udp_port, 48100);

        let plain_port = parse_pairing_uri("10.0.0.42:49001").expect("plain IP:port must parse");
        assert_eq!(plain_port.ip, "10.0.0.42");
        assert_eq!(plain_port.udp_port, 49001);

        let legacy = parse_pairing_uri("btashare://192.168.1.9:48099?udp=48105&v=1").expect("legacy btashare URI must parse");
        assert_eq!(legacy.ip, "192.168.1.9");
        assert_eq!(legacy.udp_port, 48105);

        assert!(parse_pairing_uri("not-a-valid-uri").is_none());
        assert!(parse_pairing_uri("").is_none());
    }
}
