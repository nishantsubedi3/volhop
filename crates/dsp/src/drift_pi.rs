//! Closed-loop PI clock-drift controller and 4-point cubic Hermite ASRC resampler.

/// Proportional-Integral controller keeping smoothed buffer fill locked to `target_frames`.
///
/// Output ratio is strictly clamped to `[0.9985, 1.0015]` (±1500 ppm, below pitch JND).
#[derive(Debug, Clone)]
pub struct DriftController {
    kp: f64,
    ki: f64,
    integral: f64,
    smoothed_fill: f64,
    last_ratio: f64,
}

impl Default for DriftController {
    fn default() -> Self {
        Self::new(1.5e-5, 2.0e-7, 864.0)
    }
}

impl DriftController {
    pub fn new(kp: f64, ki: f64, initial_fill_frames: f64) -> Self {
        Self {
            kp,
            ki,
            integral: 0.0,
            smoothed_fill: initial_fill_frames,
            last_ratio: 1.0,
        }
    }

    pub fn last_ratio(&self) -> f64 {
        self.last_ratio
    }

    pub fn drift_ppm(&self) -> f32 {
        ((self.last_ratio - 1.0) * 1_000_000.0) as f32
    }

    /// Update controller (call every ~100 ms); returns fractional input/output resample ratio.
    pub fn update(&mut self, target_frames: f64, current_fill_frames: f64, dt_s: f64) -> f64 {
        self.smoothed_fill = 0.85 * self.smoothed_fill + 0.15 * current_fill_frames;
        let err = self.smoothed_fill - target_frames;
        self.integral = (self.integral + err * dt_s).clamp(-5_000.0, 5_000.0);
        let ratio = (1.0 + self.kp * err + self.ki * self.integral).clamp(0.9985, 1.0015);
        self.last_ratio = ratio;
        ratio
    }
}

/// Stereo 4-point cubic Hermite fractional resampler for click-free drift compensation.
#[derive(Debug, Clone, Default)]
pub struct CubicResampler {
    phase: f64,
    history_l: [f32; 4],
    history_r: [f32; 4],
}

impl CubicResampler {
    /// Process interleaved stereo `input` at fractional `ratio` (input frames per output frame).
    pub fn process_stereo(&mut self, input: &[f32], ratio: f64, output: &mut Vec<f32>) {
        let clamped_ratio = ratio.clamp(0.9985, 1.0015);
        let frames = input.len() / 2;
        if frames == 0 {
            return;
        }
        output.clear();
        let mut idx = 0usize;
        while idx < frames {
            while self.phase < 1.0 {
                output.push(hermite4(&self.history_l, self.phase as f32));
                output.push(hermite4(&self.history_r, self.phase as f32));
                self.phase += clamped_ratio;
            }
            self.phase -= 1.0;
            self.history_l.rotate_left(1);
            self.history_r.rotate_left(1);
            self.history_l[3] = input[idx * 2];
            self.history_r[3] = input[idx * 2 + 1];
            idx += 1;
        }
    }
}

#[inline]
fn hermite4(y: &[f32; 4], t: f32) -> f32 {
    let c0 = y[1];
    let c1 = 0.5 * (y[2] - y[0]);
    let c2 = y[0] - 2.5 * y[1] + 2.0 * y[2] - 0.5 * y[3];
    let c3 = 0.5 * (y[3] - y[0]) + 1.5 * (y[1] - y[2]);
    ((c3 * t + c2) * t + c1) * t + c0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_controller_clamps_ratio_and_tracks_sign() {
        let mut pi = DriftController::default();
        let over = pi.update(864.0, 2_000.0, 0.1);
        assert!(over > 1.0 && over <= 1.0015);

        let mut pi_low = DriftController::default();
        let under = pi_low.update(864.0, 0.0, 0.1);
        assert!(under < 1.0 && under >= 0.9985);
    }

    #[test]
    fn cubic_resampler_adjusts_frame_count() {
        let mut resampler = CubicResampler::default();
        let input = vec![0.25f32; 960 * 2]; // 960 stereo frames
        let mut out = Vec::new();
        resampler.process_stereo(&input, 1.0015, &mut out);
        let out_frames = out.len() / 2;
        assert!(out_frames >= 956 && out_frames <= 962);
    }
}
