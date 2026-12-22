//! Real-time audio DSP primitives for `Volhop`.

pub mod adpcm;
pub mod codec;
pub mod drift_pi;
pub mod jitter_buffer;
pub mod ring_buffer;

pub use adpcm::{decode_stereo_ima_adpcm, encode_stereo_ima_adpcm, ADPCM_HEADER_LEN};
pub use codec::{AudioDecoder, AudioEncoder, CodecError, OpusCodec, Pcm5msCodec};
pub use drift_pi::{CubicResampler, DriftController};
pub use jitter_buffer::{AdaptiveJitterBuffer, JitterPop, LossRecovery};
pub use ring_buffer::{Consumer, Producer, SpscRingBuffer};
