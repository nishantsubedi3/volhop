//! Self-contained stereo IMA-ADPCM codec (~384 kbps @ 48 kHz stereo, 0 ms lookahead).
//!
//! Wire format per packet (independently decodable under loss):
//! - Bytes `0..2`: `pred_l: i16` (little-endian)
//! - Byte `2`: `idx_l: u8` (`0..=88`)
//! - Bytes `3..5`: `pred_r: i16` (little-endian)
//! - Byte `5`: `idx_r: u8` (`0..=88`)
//! - Bytes `6..`: interleaved 4-bit nibbles for frames `1..n_frames` (low nibble = L, high nibble = R).
//!
//! Sizes:
//! - 5 ms (240 frames) → `6 + 239 = 245 bytes` (`392 kbps`)
//! - 20 ms (960 frames, batched on BT RFCOMM) → `6 + 959 = 965 bytes` (`386 kbps`)

pub const ADPCM_HEADER_LEN: usize = 6;

const INDEX_TABLE: [i8; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
];

const STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408,
    449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066,
    2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630,
    9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794,
    32767,
];

#[inline]
fn encode_nibble(sample: i16, pred: &mut i32, idx: &mut i32) -> u8 {
    let step = STEP_TABLE[*idx as usize];
    let mut diff = sample as i32 - *pred;
    let mut code = 0u8;
    if diff < 0 {
        code = 8;
        diff = -diff;
    }
    let mut delta = step >> 3;
    if diff >= step {
        code |= 4;
        diff -= step;
        delta += step;
    }
    let s2 = step >> 1;
    if diff >= s2 {
        code |= 2;
        diff -= s2;
        delta += s2;
    }
    let s3 = step >> 2;
    if diff >= s3 {
        code |= 1;
        delta += s3;
    }
    if (code & 8) != 0 {
        *pred -= delta;
    } else {
        *pred += delta;
    }
    *pred = (*pred).clamp(-32_768, 32_767);
    *idx = (*idx + INDEX_TABLE[code as usize] as i32).clamp(0, 88);
    code
}

#[inline]
fn decode_nibble(code: u8, pred: &mut i32, idx: &mut i32) -> i16 {
    let step = STEP_TABLE[*idx as usize];
    let mut delta = step >> 3;
    if (code & 4) != 0 {
        delta += step;
    }
    if (code & 2) != 0 {
        delta += step >> 1;
    }
    if (code & 1) != 0 {
        delta += step >> 2;
    }
    if (code & 8) != 0 {
        *pred -= delta;
    } else {
        *pred += delta;
    }
    *pred = (*pred).clamp(-32_768, 32_767);
    *idx = (*idx + INDEX_TABLE[(code & 0x0F) as usize] as i32).clamp(0, 88);
    *pred as i16
}

/// Encode interleaved stereo `s16le` PCM bytes into a self-contained IMA-ADPCM packet.
pub fn encode_stereo_ima_adpcm(pcm_s16le: &[u8]) -> Vec<u8> {
    let n_frames = pcm_s16le.len() / 4;
    if n_frames == 0 {
        return Vec::new();
    }
    let first_l = i16::from_le_bytes([pcm_s16le[0], pcm_s16le[1]]);
    let first_r = i16::from_le_bytes([pcm_s16le[2], pcm_s16le[3]]);
    let mut pred_l = first_l as i32;
    let mut pred_r = first_r as i32;
    let mut idx_l = 0i32;
    let mut idx_r = 0i32;

    let mut out = Vec::with_capacity(ADPCM_HEADER_LEN + n_frames.saturating_sub(1));
    out.extend_from_slice(&first_l.to_le_bytes());
    out.push(0);
    out.extend_from_slice(&first_r.to_le_bytes());
    out.push(0);

    for i in 1..n_frames {
        let base = i * 4;
        let sl = i16::from_le_bytes([pcm_s16le[base], pcm_s16le[base + 1]]);
        let sr = i16::from_le_bytes([pcm_s16le[base + 2], pcm_s16le[base + 3]]);
        let nl = encode_nibble(sl, &mut pred_l, &mut idx_l);
        let nr = encode_nibble(sr, &mut pred_r, &mut idx_r);
        out.push((nl & 0x0F) | ((nr & 0x0F) << 4));
    }
    out
}

/// Decode a self-contained stereo IMA-ADPCM packet back into interleaved `s16le` PCM bytes.
pub fn decode_stereo_ima_adpcm(adpcm: &[u8]) -> Vec<u8> {
    if adpcm.len() < ADPCM_HEADER_LEN {
        return Vec::new();
    }
    let mut pred_l = i16::from_le_bytes([adpcm[0], adpcm[1]]) as i32;
    let mut idx_l = (adpcm[2] as i32).clamp(0, 88);
    let mut pred_r = i16::from_le_bytes([adpcm[3], adpcm[4]]) as i32;
    let mut idx_r = (adpcm[5] as i32).clamp(0, 88);

    let extra = adpcm.len() - ADPCM_HEADER_LEN;
    let mut out = Vec::with_capacity((1 + extra) * 4);
    out.extend_from_slice(&(pred_l as i16).to_le_bytes());
    out.extend_from_slice(&(pred_r as i16).to_le_bytes());

    for &byte in &adpcm[ADPCM_HEADER_LEN..] {
        let sl = decode_nibble(byte & 0x0F, &mut pred_l, &mut idx_l);
        let sr = decode_nibble((byte >> 4) & 0x0F, &mut pred_r, &mut idx_r);
        out.extend_from_slice(&sl.to_le_bytes());
        out.extend_from_slice(&sr.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_sizes_and_sine_snr() {
        let frames = 960usize; // 20 ms @ 48 kHz
        let mut pcm = Vec::with_capacity(frames * 4);
        for i in 0..frames {
            let t = i as f32 / 48_000.0;
            let l = ((t * 440.0 * core::f32::consts::TAU).sin() * 16_000.0) as i16;
            let r = ((t * 660.0 * core::f32::consts::TAU).sin() * 14_000.0) as i16;
            pcm.extend_from_slice(&l.to_le_bytes());
            pcm.extend_from_slice(&r.to_le_bytes());
        }
        let enc = encode_stereo_ima_adpcm(&pcm);
        assert_eq!(enc.len(), 6 + 959); // 965 bytes for 20 ms (386 kbps)

        let dec = decode_stereo_ima_adpcm(&enc);
        assert_eq!(dec.len(), pcm.len());

        let mut sig_pow = 0.0f64;
        let mut err_pow = 0.0f64;
        for i in 0..(frames * 2) {
            let orig = i16::from_le_bytes([pcm[i * 2], pcm[i * 2 + 1]]) as f64;
            let rec = i16::from_le_bytes([dec[i * 2], dec[i * 2 + 1]]) as f64;
            sig_pow += orig * orig;
            err_pow += (orig - rec) * (orig - rec);
        }
        let snr_db = 10.0 * (sig_pow / err_pow.max(1.0)).log10();
        assert!(snr_db > 28.0, "expected ADPCM SNR > 28 dB, got {snr_db:.2} dB");
    }
}
