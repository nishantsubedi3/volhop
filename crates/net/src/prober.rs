//! Probing cadence controller and RFC 3550 jitter / EWMA RTT estimator.

use std::collections::VecDeque;

/// Probe frequency tier for active and standby transports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProbeCadence {
    /// Active path piggybacks timestamps on media frames (0 extra packets).
    PassivePiggyback,
    /// Standby healthy path probes at 0.2 Hz when active score > 90 for 60 s.
    BatterySaverHz(f32),
    /// Normal standby probe rate (1 Hz).
    NormalHz(f32),
    /// Pre-handoff verification burst (5 Hz).
    VerificationBurstHz(f32),
}

impl ProbeCadence {
    pub fn choose(is_active: bool, active_score: f32, healthy_streak_s: f32, evaluating: bool) -> Self {
        if is_active {
            Self::PassivePiggyback
        } else if evaluating || active_score < 65.0 {
            Self::VerificationBurstHz(5.0)
        } else if active_score > 90.0 && healthy_streak_s >= 60.0 {
            Self::BatterySaverHz(0.2)
        } else {
            Self::NormalHz(1.0)
        }
    }

    pub fn hz(self) -> f32 {
        match self {
            Self::PassivePiggyback => 0.0,
            Self::BatterySaverHz(hz) | Self::NormalHz(hz) | Self::VerificationBurstHz(hz) => hz,
        }
    }
}

/// Rolling EWMA RTT, p95 RTT, and RFC 3550 inter-arrival jitter estimator.
#[derive(Debug, Clone)]
pub struct ProbeEstimator {
    ewma_rtt_ms: f32,
    jitter_ms: f32,
    last_transit_ms: Option<f32>,
    window: VecDeque<f32>,
}

impl Default for ProbeEstimator {
    fn default() -> Self {
        Self {
            ewma_rtt_ms: 0.0,
            jitter_ms: 0.0,
            last_transit_ms: None,
            window: VecDeque::with_capacity(64),
        }
    }
}

impl ProbeEstimator {
    pub fn observe_rtt(&mut self, rtt_ms: f32) {
        let clamped = rtt_ms.max(0.0);
        if self.window.is_empty() {
            self.ewma_rtt_ms = clamped;
        } else {
            self.ewma_rtt_ms = 0.8 * self.ewma_rtt_ms + 0.2 * clamped;
        }
        if self.window.len() == 64 {
            self.window.pop_front();
        }
        self.window.push_back(clamped);
    }

    /// Update RFC 3550 smoothed jitter `J += (|D| - J) / 16`.
    pub fn observe_arrival(&mut self, transit_ms: f32) {
        if let Some(prev) = self.last_transit_ms {
            let d = (transit_ms - prev).abs();
            self.jitter_ms += (d - self.jitter_ms) / 16.0;
        }
        self.last_transit_ms = Some(transit_ms);
    }

    pub fn rtt_ewma_ms(&self) -> f32 {
        self.ewma_rtt_ms
    }

    pub fn rtt_p95_ms(&self) -> f32 {
        if self.window.is_empty() {
            return 0.0;
        }
        let mut sorted: Vec<f32> = self.window.iter().copied().collect();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let idx = ((sorted.len() as f32 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        sorted[idx]
    }

    pub fn jitter_ms(&self) -> f32 {
        self.jitter_ms
    }
}
