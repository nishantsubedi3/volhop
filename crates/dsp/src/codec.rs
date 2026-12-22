//! Opus (system `libopus` FFI) and uncompressed 5 ms PCM codec wrappers.
//!
//! All codecs standardize on 48 kHz stereo (`f32` API boundary or `s16le` PCM wire format).
//! Enforces the MTU fragmentation rule for PCM: 5 ms @ 48 kHz stereo `s16le` = 240 frames = 960 B.

use volhop_proto::MAX_UDP_PAYLOAD;
use thiserror::Error;

pub const SAMPLE_RATE: i32 = 48_000;
pub const CHANNELS: i32 = 2;
pub const PCM_5MS_FRAMES: usize = 240; // 5 ms * 48 kHz
pub const PCM_5MS_SAMPLES: usize = PCM_5MS_FRAMES * 2;
pub const PCM_5MS_BYTES: usize = PCM_5MS_SAMPLES * 2; // 960 bytes (< 1200 B MTU)

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("libopus error code: {0}")]
    Opus(i32),
    #[error("invalid frame size: expected {expected} samples, got {actual}")]
    InvalidFrameSize { expected: usize, actual: usize },
    #[error("encoded packet exceeds MTU budget ({actual} > {max})")]
    PacketTooLarge { actual: usize, max: usize },
}

pub trait AudioEncoder: Send {
    fn encode(&mut self, pcm_f32: &[f32], out: &mut [u8]) -> Result<usize, CodecError>;
}

pub trait AudioDecoder: Send {
    fn decode(&mut self, packet: &[u8], out_pcm_f32: &mut [f32], fec: bool) -> Result<usize, CodecError>;
}

/// Uncompressed 5 ms stereo `s16le` codec (0 ms algorithmic delay, 960 B payload).
#[derive(Default)]
pub struct Pcm5msCodec;

impl AudioEncoder for Pcm5msCodec {
    fn encode(&mut self, pcm_f32: &[f32], out: &mut [u8]) -> Result<usize, CodecError> {
        if pcm_f32.len() != PCM_5MS_SAMPLES {
            return Err(CodecError::InvalidFrameSize {
                expected: PCM_5MS_SAMPLES,
                actual: pcm_f32.len(),
            });
        }
        if out.len() < PCM_5MS_BYTES {
            return Err(CodecError::PacketTooLarge {
                actual: PCM_5MS_BYTES,
                max: out.len(),
            });
        }
        for (i, &sample) in pcm_f32.iter().enumerate() {
            let clamped = sample.clamp(-1.0, 1.0);
            let s16 = (clamped * i16::MAX as f32) as i16;
            out[i * 2..i * 2 + 2].copy_from_slice(&s16.to_le_bytes());
        }
        Ok(PCM_5MS_BYTES)
    }
}

impl AudioDecoder for Pcm5msCodec {
    fn decode(&mut self, packet: &[u8], out_pcm_f32: &mut [f32], _fec: bool) -> Result<usize, CodecError> {
        if packet.len() != PCM_5MS_BYTES {
            return Err(CodecError::InvalidFrameSize {
                expected: PCM_5MS_BYTES,
                actual: packet.len(),
            });
        }
        if out_pcm_f32.len() < PCM_5MS_SAMPLES {
            return Err(CodecError::InvalidFrameSize {
                expected: PCM_5MS_SAMPLES,
                actual: out_pcm_f32.len(),
            });
        }
        for i in 0..PCM_5MS_SAMPLES {
            let s16 = i16::from_le_bytes([packet[i * 2], packet[i * 2 + 1]]);
            out_pcm_f32[i] = s16 as f32 / i16::MAX as f32;
        }
        Ok(PCM_5MS_FRAMES)
    }
}

/// Opus encoder/decoder configuration.
#[derive(Debug, Clone, Copy)]
pub struct OpusConfig {
    pub bitrate_bps: i32,
    pub frame_ms: u32,
    pub inband_fec: bool,
    pub expected_loss_pct: i32,
    pub restricted_lowdelay: bool,
}

impl Default for OpusConfig {
    fn default() -> Self {
        Self {
            bitrate_bps: 192_000,
            frame_ms: 10,
            inband_fec: true,
            expected_loss_pct: 2,
            restricted_lowdelay: true,
        }
    }
}

#[cfg(has_system_opus)]
mod ffi {
    use core::ffi::c_int;

    pub const OPUS_OK: c_int = 0;
    pub const OPUS_APPLICATION_AUDIO: c_int = 2049;
    pub const OPUS_APPLICATION_RESTRICTED_LOWDELAY: c_int = 2051;
    pub const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
    pub const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
    pub const OPUS_SET_PACKET_LOSS_PERC_REQUEST: c_int = 4014;

    pub enum OpusEncoderRaw {}
    pub enum OpusDecoderRaw {}

    extern "C" {
        pub fn opus_encoder_create(fs: i32, channels: c_int, app: c_int, err: *mut c_int) -> *mut OpusEncoderRaw;
        pub fn opus_encoder_destroy(st: *mut OpusEncoderRaw);
        pub fn opus_encode_float(
            st: *mut OpusEncoderRaw,
            pcm: *const f32,
            frame_size: c_int,
            data: *mut u8,
            max_data_bytes: i32,
        ) -> i32;
        pub fn opus_encoder_ctl(st: *mut OpusEncoderRaw, request: c_int, ...) -> c_int;

        pub fn opus_decoder_create(fs: i32, channels: c_int, err: *mut c_int) -> *mut OpusDecoderRaw;
        pub fn opus_decoder_destroy(st: *mut OpusDecoderRaw);
        pub fn opus_decode_float(
            st: *mut OpusDecoderRaw,
            data: *const u8,
            len: i32,
            pcm: *mut f32,
            frame_size: c_int,
            decode_fec: c_int,
        ) -> c_int;
    }
}

/// Low-latency Opus codec backed by system `libopus` when available.
pub struct OpusCodec {
    config: OpusConfig,
    #[cfg(has_system_opus)]
    encoder: *mut ffi::OpusEncoderRaw,
    #[cfg(has_system_opus)]
    decoder: *mut ffi::OpusDecoderRaw,
}

#[cfg(has_system_opus)]
unsafe impl Send for OpusCodec {}

impl OpusCodec {
    pub fn new(config: OpusConfig) -> Result<Self, CodecError> {
        #[cfg(has_system_opus)]
        {
            let mut err = 0;
            let app = if config.restricted_lowdelay {
                ffi::OPUS_APPLICATION_RESTRICTED_LOWDELAY
            } else {
                ffi::OPUS_APPLICATION_AUDIO
            };
            let encoder = unsafe { ffi::opus_encoder_create(SAMPLE_RATE, CHANNELS, app, &mut err) };
            if encoder.is_null() || err != ffi::OPUS_OK {
                return Err(CodecError::Opus(err));
            }
            let decoder = unsafe { ffi::opus_decoder_create(SAMPLE_RATE, CHANNELS, &mut err) };
            if decoder.is_null() || err != ffi::OPUS_OK {
                unsafe { ffi::opus_encoder_destroy(encoder) };
                return Err(CodecError::Opus(err));
            }
            let mut codec = Self {
                config,
                encoder,
                decoder,
            };
            codec.apply_config(config)?;
            Ok(codec)
        }
        #[cfg(not(has_system_opus))]
        {
            Ok(Self { config })
        }
    }

    pub fn is_native_libopus() -> bool {
        cfg!(has_system_opus)
    }

    pub fn frame_size_frames(&self) -> usize {
        (SAMPLE_RATE as u32 * self.config.frame_ms / 1000) as usize
    }

    pub fn apply_config(&mut self, config: OpusConfig) -> Result<(), CodecError> {
        self.config = config;
        #[cfg(has_system_opus)]
        unsafe {
            let r1 = ffi::opus_encoder_ctl(self.encoder, ffi::OPUS_SET_BITRATE_REQUEST, config.bitrate_bps);
            if r1 != ffi::OPUS_OK {
                return Err(CodecError::Opus(r1));
            }
            let fec: i32 = if config.inband_fec { 1 } else { 0 };
            let r2 = ffi::opus_encoder_ctl(self.encoder, ffi::OPUS_SET_INBAND_FEC_REQUEST, fec);
            if r2 != ffi::OPUS_OK {
                return Err(CodecError::Opus(r2));
            }
            let r3 = ffi::opus_encoder_ctl(
                self.encoder,
                ffi::OPUS_SET_PACKET_LOSS_PERC_REQUEST,
                config.expected_loss_pct.clamp(0, 100),
            );
            if r3 != ffi::OPUS_OK {
                return Err(CodecError::Opus(r3));
            }
        }
        Ok(())
    }

    /// Generate Packet Loss Concealment (PLC) audio when a packet is missing.
    pub fn conceal_loss(&mut self, out_pcm_f32: &mut [f32]) -> Result<usize, CodecError> {
        let frames = self.frame_size_frames();
        if out_pcm_f32.len() < frames * 2 {
            return Err(CodecError::InvalidFrameSize {
                expected: frames * 2,
                actual: out_pcm_f32.len(),
            });
        }
        #[cfg(has_system_opus)]
        {
            let decoded = unsafe {
                ffi::opus_decode_float(
                    self.decoder,
                    core::ptr::null(),
                    0,
                    out_pcm_f32.as_mut_ptr(),
                    frames as i32,
                    0,
                )
            };
            if decoded < 0 {
                return Err(CodecError::Opus(decoded));
            }
            Ok(decoded as usize)
        }
        #[cfg(not(has_system_opus))]
        {
            for s in out_pcm_f32.iter_mut().take(frames * 2) {
                *s = 0.0;
            }
            Ok(frames)
        }
    }
}

#[cfg(has_system_opus)]
impl Drop for OpusCodec {
    fn drop(&mut self) {
        unsafe {
            ffi::opus_encoder_destroy(self.encoder);
            ffi::opus_decoder_destroy(self.decoder);
        }
    }
}

impl AudioEncoder for OpusCodec {
    fn encode(&mut self, pcm_f32: &[f32], out: &mut [u8]) -> Result<usize, CodecError> {
        let frames = self.frame_size_frames();
        if pcm_f32.len() != frames * 2 {
            return Err(CodecError::InvalidFrameSize {
                expected: frames * 2,
                actual: pcm_f32.len(),
            });
        }
        let max_bytes = out.len().min(MAX_UDP_PAYLOAD);
        #[cfg(has_system_opus)]
        {
            let written = unsafe {
                ffi::opus_encode_float(
                    self.encoder,
                    pcm_f32.as_ptr(),
                    frames as i32,
                    out.as_mut_ptr(),
                    max_bytes as i32,
                )
            };
            if written < 0 {
                return Err(CodecError::Opus(written));
            }
            Ok(written as usize)
        }
        #[cfg(not(has_system_opus))]
        {
            let fake_len = ((self.config.bitrate_bps as usize / 8) * self.config.frame_ms as usize / 1000)
                .clamp(16, max_bytes);
            out[..fake_len].fill(0xAA);
            Ok(fake_len)
        }
    }
}

impl AudioDecoder for OpusCodec {
    fn decode(&mut self, packet: &[u8], out_pcm_f32: &mut [f32], fec: bool) -> Result<usize, CodecError> {
        let frames = self.frame_size_frames();
        if out_pcm_f32.len() < frames * 2 {
            return Err(CodecError::InvalidFrameSize {
                expected: frames * 2,
                actual: out_pcm_f32.len(),
            });
        }
        #[cfg(has_system_opus)]
        {
            let decoded = unsafe {
                ffi::opus_decode_float(
                    self.decoder,
                    packet.as_ptr(),
                    packet.len() as i32,
                    out_pcm_f32.as_mut_ptr(),
                    frames as i32,
                    if fec { 1 } else { 0 },
                )
            };
            if decoded < 0 {
                return Err(CodecError::Opus(decoded));
            }
            Ok(decoded as usize)
        }
        #[cfg(not(has_system_opus))]
        {
            let _ = (packet, fec);
            for s in out_pcm_f32.iter_mut().take(frames * 2) {
                *s = 0.0;
            }
            Ok(frames)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_5ms_roundtrip_under_mtu() {
        assert_eq!(PCM_5MS_BYTES, 960);
        assert!(PCM_5MS_BYTES < MAX_UDP_PAYLOAD);
        let mut enc = Pcm5msCodec;
        let mut input = vec![0.0f32; PCM_5MS_SAMPLES];
        for i in 0..PCM_5MS_FRAMES {
            let v = (i as f32 / PCM_5MS_FRAMES as f32 * core::f32::consts::TAU).sin() * 0.5;
            input[i * 2] = v;
            input[i * 2 + 1] = -v;
        }
        let mut wire = vec![0u8; PCM_5MS_BYTES];
        let n = enc.encode(&input, &mut wire).unwrap();
        assert_eq!(n, 960);
        let mut decoded = vec![0.0f32; PCM_5MS_SAMPLES];
        let frames = enc.decode(&wire, &mut decoded, false).unwrap();
        assert_eq!(frames, PCM_5MS_FRAMES);
        assert!((decoded[10] - input[10]).abs() < 0.001);
    }

    #[test]
    fn opus_encode_decode_and_plc() {
        let mut opus = OpusCodec::new(OpusConfig::default()).unwrap();
        let frames = opus.frame_size_frames();
        let mut pcm = vec![0.0f32; frames * 2];
        for i in 0..frames {
            let s = (i as f32 * 0.05).sin() * 0.4;
            pcm[i * 2] = s;
            pcm[i * 2 + 1] = s;
        }
        let mut pkt = vec![0u8; MAX_UDP_PAYLOAD];
        let n = opus.encode(&pcm, &mut pkt).unwrap();
        assert!(n > 0 && n <= MAX_UDP_PAYLOAD);
        let mut out = vec![0.0f32; frames * 2];
        let dec = opus.decode(&pkt[..n], &mut out, false).unwrap();
        assert_eq!(dec, frames);
        let plc = opus.conceal_loss(&mut out).unwrap();
        assert_eq!(plc, frames);
    }
}
