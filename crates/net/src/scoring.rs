//! Exact 0–100 composite transport scorer matching `plan.html` Section 05,
//! updated to factor p95 RTT spikes so unstable links cannot report artificially perfect scores.
//!
//! Weights:
//! - Effective RTT (`0.6*rtt + 0.4*p95`): `0.30` (`10 ms -> 100`, `>= 150 ms -> 0`)
//! - Jitter: `0.25` (`2 ms -> 100`, `>= 40 ms -> 0`)
//! - Loss / stale-drop: `0.25` (`0% -> 100`, `>= 8% -> 0`)
//! - RSSI: `0.10` (`-50 dBm -> 100`, `<= -90 dBm -> 0`; redistributed `÷ 0.90` when `None`)
//! - Bandwidth headroom: `0.10` (`>= 4× -> 100`, `<= 1× -> 0`)
//!
//! Hard Disqualification Gates (`score = 0`): `!reachable || loss > 10% || rtt > 200 ms || p95 > 400 ms`.

use volhop_proto::{TransportMetrics, TransportScore};

pub fn compute_score(m: &TransportMetrics) -> TransportScore {
    let eff_rtt = if m.rtt_p95_ms > m.rtt_ms {
        0.6 * m.rtt_ms + 0.4 * m.rtt_p95_ms
    } else {
        m.rtt_ms
    };
    let f_rtt = clamp_0_100(100.0 * (150.0 - eff_rtt) / 140.0);
    let f_jitter = clamp_0_100(100.0 * (40.0 - m.jitter_ms) / 38.0);
    let f_loss = clamp_0_100(100.0 * (8.0 - m.loss_or_stale_drop_pct) / 8.0);
    let f_bw = clamp_0_100(100.0 * (m.bw_headroom_ratio - 1.0) / 3.0);
    let f_rssi = m.rssi_dbm.map(|r| clamp_0_100(100.0 * (r + 90.0) / 40.0));

    let disqualified_reason = if !m.reachable {
        Some("DISQUALIFIED: Unreachable".to_string())
    } else if m.loss_or_stale_drop_pct > 10.0 {
        Some("DISQUALIFIED: Loss > 10%".to_string())
    } else if m.rtt_ms > 200.0 || m.rtt_p95_ms > 400.0 {
        Some("DISQUALIFIED: RTT > 200 ms".to_string())
    } else {
        None
    };

    if disqualified_reason.is_some() {
        return TransportScore {
            score: 0.0,
            disqualified_reason,
            rssi_redistributed: f_rssi.is_none(),
            f_rtt,
            f_jitter,
            f_loss,
            f_rssi,
            f_bw,
        };
    }

    let raw = match f_rssi {
        Some(rssi) => 0.30 * f_rtt + 0.25 * f_jitter + 0.25 * f_loss + 0.10 * rssi + 0.10 * f_bw,
        None => (0.30 * f_rtt + 0.25 * f_jitter + 0.25 * f_loss + 0.10 * f_bw) / 0.90,
    };

    TransportScore {
        score: (raw * 10.0).round() / 10.0,
        disqualified_reason: None,
        rssi_redistributed: f_rssi.is_none(),
        f_rtt,
        f_jitter,
        f_loss,
        f_rssi,
        f_bw,
    }
}

#[inline]
fn clamp_0_100(v: f32) -> f32 {
    v.clamp(0.0, 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_wifi() -> TransportMetrics {
        TransportMetrics {
            rtt_ms: 14.0,
            rtt_p95_ms: 18.0,
            jitter_ms: 3.0,
            loss_or_stale_drop_pct: 0.0,
            rssi_dbm: Some(-54.0),
            bw_headroom_ratio: 5.0,
            reachable: true,
            probe_hz: 0.0,
        }
    }

    #[test]
    fn clean_wifi_scores_high() {
        let s = compute_score(&good_wifi());
        assert!(s.disqualified_reason.is_none());
        assert!(s.score > 94.0);
    }

    #[test]
    fn p95_spike_penalizes_score() {
        let mut spiky = good_wifi();
        spiky.rtt_ms = 21.1;
        spiky.rtt_p95_ms = 111.0;
        let s = compute_score(&spiky);
        assert!(s.score < 90.0, "expected p95=111ms to pull score below 90, got {}", s.score);
    }

    #[test]
    fn disqualification_gates_zero_score() {
        let mut m = good_wifi();
        m.loss_or_stale_drop_pct = 12.0;
        let s = compute_score(&m);
        assert_eq!(s.score, 0.0);
        assert!(s.disqualified_reason.unwrap().contains("Loss"));

        let mut m2 = good_wifi();
        m2.rtt_ms = 210.0;
        assert_eq!(compute_score(&m2).score, 0.0);

        let mut m3 = good_wifi();
        m3.reachable = false;
        assert_eq!(compute_score(&m3).score, 0.0);

        let mut m4 = good_wifi();
        m4.rtt_p95_ms = 420.0;
        assert_eq!(compute_score(&m4).score, 0.0);
    }

    #[test]
    fn missing_rssi_redistributes_weights_fairly() {
        let mut m = good_wifi();
        m.rssi_dbm = None;
        let s = compute_score(&m);
        assert!(s.rssi_redistributed);
        assert!(s.score > 94.0);
    }
}
