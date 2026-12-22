//! Adaptive NetEQ-style jitter buffer with `(epoch, seq)` dual-cast deduplication.

use std::collections::{BTreeMap, HashSet, VecDeque};

use volhop_proto::TransportKind;

/// Result of pulling the next scheduled frame from the jitter buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitterPop {
    Frame(Vec<u8>),
    Missing(LossRecovery),
}

/// Loss recovery action recommended when a sequence slot is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossRecovery {
    /// Recover using Opus LBRR FEC carried in the immediately following packet.
    UseFec,
    /// Use Opus Packet Loss Concealment (PLC).
    UsePlc,
    /// Apply 20 ms cosine fade-to-silence after >= 80 ms consecutive loss.
    FadeToSilence,
}

/// Adaptive jitter buffer supporting make-before-break dual-cast deduplication.
pub struct AdaptiveJitterBuffer {
    min_delay_ms: f32,
    max_delay_ms: f32,
    target_delay_ms: f32,
    delays_ms: VecDeque<f32>,
    seen_keys: HashSet<(u16, u32)>,
    seen_order: VecDeque<(u16, u32)>,
    packets: BTreeMap<(u16, u32), Vec<u8>>,
    next_play: Option<(u16, u32)>,
    consecutive_losses: u32,
    pub fec_recovered: u32,
    pub plc_concealed: u32,
}

impl AdaptiveJitterBuffer {
    pub fn for_transport(transport: TransportKind) -> Self {
        let (min_d, max_d, init_d) = match transport {
            TransportKind::Wifi => (20.0, 180.0, 20.0),
            TransportKind::Bluetooth => (25.0, 140.0, 30.0),
        };
        Self {
            min_delay_ms: min_d,
            max_delay_ms: max_d,
            target_delay_ms: init_d,
            delays_ms: VecDeque::with_capacity(200),
            seen_keys: HashSet::new(),
            seen_order: VecDeque::new(),
            packets: BTreeMap::new(),
            next_play: None,
            consecutive_losses: 0,
            fec_recovered: 0,
            plc_concealed: 0,
        }
    }

    pub fn set_transport_bounds(&mut self, transport: TransportKind) {
        let (min_d, max_d) = match transport {
            TransportKind::Wifi => (20.0, 180.0),
            TransportKind::Bluetooth => (25.0, 140.0),
        };
        self.min_delay_ms = min_d;
        self.max_delay_ms = max_d;
        self.target_delay_ms = self.target_delay_ms.clamp(min_d, max_d);
    }

    pub fn target_delay_ms(&self) -> f32 {
        self.target_delay_ms
    }

    pub fn min_delay_ms(&self) -> f32 {
        self.min_delay_ms
    }

    pub fn max_delay_ms(&self) -> f32 {
        self.max_delay_ms
    }

    pub fn queued_packets(&self) -> usize {
        self.packets.len()
    }

    pub fn has_seen(&self, epoch: u16, seq: u32) -> bool {
        self.seen_keys.contains(&(epoch, seq))
    }

    pub fn next_play(&self) -> Option<(u16, u32)> {
        self.next_play
    }

    pub fn peek_next_ready(&self) -> bool {
        match self.next_play {
            Some(key) => self.packets.contains_key(&key),
            None => !self.packets.is_empty(),
        }
    }

    pub fn record_fec_recovery(&mut self) {
        self.fec_recovered = self.fec_recovered.saturating_add(1);
    }

    /// Insert a received frame, ignoring duplicates emitted during dual-cast handoff.
    ///
    /// Automatically resets state on epoch change or large sequence discontinuity (e.g. peer restart).
    /// Returns `true` if inserted, `false` if duplicate or stale.
    pub fn push(&mut self, epoch: u16, seq: u32, arrival_delay_ms: f32, payload: Vec<u8>) -> bool {
        if let Some((cur_ep, cur_seq)) = self.next_play {
            let back = cur_seq.wrapping_sub(seq);
            let fwd = seq.wrapping_sub(cur_seq);
            let large_jump = back > 100 && fwd > 100;
            if epoch != cur_ep || large_jump {
                self.seen_keys.clear();
                self.seen_order.clear();
                self.packets.clear();
                self.next_play = Some((epoch, seq));
                self.consecutive_losses = 0;
            } else if seq < cur_seq && back <= 100 {
                return false;
            }
        }

        let key = (epoch, seq);
        if self.seen_keys.contains(&key) {
            return false;
        }
        self.seen_keys.insert(key);
        self.seen_order.push_back(key);
        if self.seen_order.len() > 2_048 {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_keys.remove(&old);
            }
        }

        if self.next_play.is_none() {
            self.next_play = Some(key);
        }

        self.record_delay(arrival_delay_ms);
        self.packets.insert(key, payload);
        true
    }

    /// Pop the next frame in playback order or emit a loss recovery directive.
    pub fn pop_next(&mut self, frame_duration_ms: u32) -> JitterPop {
        let Some((epoch, seq)) = self.next_play else {
            return JitterPop::Missing(LossRecovery::UsePlc);
        };

        // Advance epoch cleanly if a newer epoch has already arrived and current slot is absent.
        if let Some((&(first_ep, first_seq), _)) = self.packets.first_key_value() {
            if first_ep > epoch && !self.packets.contains_key(&(epoch, seq)) {
                self.next_play = Some((first_ep, first_seq));
                return self.pop_next(frame_duration_ms);
            }
        }

        if let Some(frame) = self.packets.remove(&(epoch, seq)) {
            self.next_play = Some((epoch, seq.wrapping_add(1)));
            self.consecutive_losses = 0;
            return JitterPop::Frame(frame);
        }

        self.next_play = Some((epoch, seq.wrapping_add(1)));
        self.consecutive_losses += 1;
        let consecutive_ms = self.consecutive_losses * frame_duration_ms;

        if consecutive_ms >= 80 {
            JitterPop::Missing(LossRecovery::FadeToSilence)
        } else if self.packets.contains_key(&(epoch, seq.wrapping_add(1))) {
            self.fec_recovered += 1;
            JitterPop::Missing(LossRecovery::UseFec)
        } else {
            self.plc_concealed += 1;
            JitterPop::Missing(LossRecovery::UsePlc)
        }
    }

    fn record_delay(&mut self, delay_ms: f32) {
        if self.delays_ms.len() == 200 {
            self.delays_ms.pop_front();
        }
        self.delays_ms.push_back(delay_ms.max(0.0));

        let n = self.delays_ms.len() as f32;
        let mean = self.delays_ms.iter().sum::<f32>() / n;
        let var = self
            .delays_ms
            .iter()
            .map(|d| (d - mean) * (d - mean))
            .sum::<f32>()
            / n;
        let desired = (mean + 3.0 * var.sqrt()).clamp(self.min_delay_ms, self.max_delay_ms);

        // Fast expansion on late bursts, slow contraction to avoid pitch artifacts.
        if desired > self.target_delay_ms {
            self.target_delay_ms = desired;
        } else {
            self.target_delay_ms = (self.target_delay_ms - 0.05).max(desired);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_dual_cast_packets() {
        let mut jb = AdaptiveJitterBuffer::for_transport(TransportKind::Wifi);
        assert!(jb.push(2, 10, 14.0, vec![1, 2]));
        assert!(!jb.push(2, 10, 26.0, vec![1, 2])); // duplicate over backup path
        assert_eq!(jb.queued_packets(), 1);
        assert_eq!(jb.pop_next(10), JitterPop::Frame(vec![1, 2]));
    }

    #[test]
    fn triggers_fec_then_fade_on_consecutive_loss() {
        let mut jb = AdaptiveJitterBuffer::for_transport(TransportKind::Wifi);
        assert!(jb.push(1, 1, 10.0, vec![1]));
        assert!(jb.push(1, 3, 12.0, vec![3])); // seq 2 missing; seq 3 present -> FEC
        assert_eq!(jb.pop_next(10), JitterPop::Frame(vec![1]));
        assert_eq!(jb.pop_next(10), JitterPop::Missing(LossRecovery::UseFec));
        assert_eq!(jb.pop_next(10), JitterPop::Frame(vec![3]));
        for _ in 0..7 {
            assert_eq!(jb.pop_next(10), JitterPop::Missing(LossRecovery::UsePlc));
        }
        assert_eq!(
            jb.pop_next(10),
            JitterPop::Missing(LossRecovery::FadeToSilence)
        );
    }

    #[test]
    fn resets_cleanly_on_peer_restart() {
        let mut jb = AdaptiveJitterBuffer::for_transport(TransportKind::Wifi);
        assert!(jb.push(1, 500, 12.0, vec![10]));
        assert_eq!(jb.pop_next(5), JitterPop::Frame(vec![10]));
        // Peer restarts with epoch=1, seq=1 (499 behind -> large discontinuity)
        assert!(jb.push(1, 1, 12.0, vec![20]));
        assert_eq!(jb.pop_next(5), JitterPop::Frame(vec![20]));
        // Epoch bump resets immediately too
        assert!(jb.push(2, 1, 12.0, vec![30]));
        assert_eq!(jb.pop_next(5), JitterPop::Frame(vec![30]));
    }
}
