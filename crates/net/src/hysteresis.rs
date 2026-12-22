//! Anti-flapping hysteresis state machine for Wi-Fi ↔ Bluetooth switching.

use volhop_proto::{HysteresisPhase, RecommendationState, SwitchMode, TransportKind, TransportScore};

pub const NORMAL_MARGIN: f32 = 15.0;
pub const NORMAL_SUSTAIN_S: f32 = 4.0;
pub const EMERGENCY_ACTIVE_CEIL: f32 = 45.0;
pub const EMERGENCY_STANDBY_FLOOR: f32 = 55.0;
pub const EMERGENCY_SUSTAIN_S: f32 = 1.5;
pub const COOLDOWN_S: f32 = 15.0;

#[derive(Debug, Clone)]
pub struct HysteresisArbiter {
    phase: HysteresisPhase,
    sustain_elapsed_s: f32,
    cooldown_remaining_s: f32,
    dual_cast_remaining_s: f32,
    emergency: bool,
}

impl Default for HysteresisArbiter {
    fn default() -> Self {
        Self {
            phase: HysteresisPhase::StableHold,
            sustain_elapsed_s: 0.0,
            cooldown_remaining_s: 0.0,
            dual_cast_remaining_s: 0.0,
            emergency: false,
        }
    }
}

impl HysteresisArbiter {
    pub fn reset_to_cooldown(&mut self) {
        self.phase = HysteresisPhase::Cooldown;
        self.sustain_elapsed_s = 0.0;
        self.dual_cast_remaining_s = 0.0;
        self.cooldown_remaining_s = COOLDOWN_S;
        self.emergency = false;
    }

    pub fn update(
        &mut self,
        active: TransportKind,
        wifi_score: &TransportScore,
        bt_score: &TransportScore,
        mode: SwitchMode,
        dt_s: f32,
    ) -> RecommendationState {
        let (active_score, standby_score) = match active {
            TransportKind::Wifi => (wifi_score.score, bt_score.score),
            TransportKind::Bluetooth => (bt_score.score, wifi_score.score),
        };
        let standby = active.other();
        let delta = ((standby_score - active_score) * 10.0).round() / 10.0;

        // Manual lock suppresses switch proposals (still reports telemetry delta).
        if let SwitchMode::ManualLock(locked) = mode {
            self.phase = HysteresisPhase::StableHold;
            self.sustain_elapsed_s = 0.0;
            self.emergency = false;
            return RecommendationState {
                phase: self.phase,
                recommended_transport: locked,
                should_switch: false,
                emergency: false,
                score_delta: delta,
                sustain_elapsed_s: 0.0,
                sustain_required_s: NORMAL_SUSTAIN_S,
                cooldown_remaining_s: self.cooldown_remaining_s,
                verdict: format!("LOCKED on {} (manual override)", locked.label()),
            };
        }

        // Complete active dual-cast transition window.
        if self.phase == HysteresisPhase::DualCastSwitch {
            self.dual_cast_remaining_s = (self.dual_cast_remaining_s - dt_s).max(0.0);
            if self.dual_cast_remaining_s == 0.0 {
                self.reset_to_cooldown();
            }
            return RecommendationState {
                phase: HysteresisPhase::DualCastSwitch,
                recommended_transport: standby,
                should_switch: true,
                emergency: self.emergency,
                score_delta: delta,
                sustain_elapsed_s: 0.0,
                sustain_required_s: if self.emergency {
                    EMERGENCY_SUSTAIN_S
                } else {
                    NORMAL_SUSTAIN_S
                },
                cooldown_remaining_s: 0.0,
                verdict: format!("DUAL-CAST HANDOFF → {} (200 ms overlap)", standby.label()),
            };
        }

        // Handle post-switch cooldown (bypassed only on hard disqualification).
        if self.phase == HysteresisPhase::Cooldown {
            self.cooldown_remaining_s = (self.cooldown_remaining_s - dt_s).max(0.0);
            if !(active_score == 0.0 && standby_score > 0.0) {
                if self.cooldown_remaining_s == 0.0 {
                    self.phase = HysteresisPhase::StableHold;
                } else {
                    return RecommendationState {
                        phase: HysteresisPhase::Cooldown,
                        recommended_transport: active,
                        should_switch: false,
                        emergency: false,
                        score_delta: delta,
                        sustain_elapsed_s: 0.0,
                        sustain_required_s: NORMAL_SUSTAIN_S,
                        cooldown_remaining_s: self.cooldown_remaining_s,
                        verdict: format!(
                            "COOLDOWN on {} ({:.1} s remaining)",
                            active.label(),
                            self.cooldown_remaining_s
                        ),
                    };
                }
            }
        }

        // Hard disqualification on active path triggers instant failover.
        if active_score == 0.0 && standby_score > 0.0 {
            self.emergency = true;
            self.sustain_elapsed_s = EMERGENCY_SUSTAIN_S;
            if matches!(mode, SwitchMode::AutoSwitch) {
                self.phase = HysteresisPhase::DualCastSwitch;
                self.dual_cast_remaining_s = 0.2;
            } else {
                self.phase = HysteresisPhase::CandidateEval;
            }
            return RecommendationState {
                phase: self.phase,
                recommended_transport: standby,
                should_switch: true,
                emergency: true,
                score_delta: delta,
                sustain_elapsed_s: EMERGENCY_SUSTAIN_S,
                sustain_required_s: EMERGENCY_SUSTAIN_S,
                cooldown_remaining_s: 0.0,
                verdict: format!("EMERGENCY FAILOVER → {} (instant)", standby.label()),
            };
        }

        if active_score == 0.0 && standby_score == 0.0 {
            self.phase = HysteresisPhase::StableHold;
            self.sustain_elapsed_s = 0.0;
            self.emergency = false;
            return RecommendationState {
                phase: self.phase,
                recommended_transport: active,
                should_switch: false,
                emergency: true,
                score_delta: 0.0,
                sustain_elapsed_s: 0.0,
                sustain_required_s: EMERGENCY_SUSTAIN_S,
                cooldown_remaining_s: 0.0,
                verdict: "BOTH PATHS DISQUALIFIED — Mute / Reconnect".to_string(),
            };
        }

        let is_emergency = active_score < EMERGENCY_ACTIVE_CEIL && standby_score >= EMERGENCY_STANDBY_FLOOR;
        let is_normal_candidate = delta >= NORMAL_MARGIN;

        if is_emergency || is_normal_candidate {
            let required = if is_emergency {
                EMERGENCY_SUSTAIN_S
            } else {
                NORMAL_SUSTAIN_S
            };
            self.emergency = is_emergency;
            self.phase = HysteresisPhase::CandidateEval;
            self.sustain_elapsed_s = (self.sustain_elapsed_s + dt_s).min(required);
            let ready = self.sustain_elapsed_s >= required - f32::EPSILON;

            if ready && matches!(mode, SwitchMode::AutoSwitch) {
                self.phase = HysteresisPhase::DualCastSwitch;
                self.dual_cast_remaining_s = 0.2;
            }

            let prefix = if is_emergency {
                "EMERGENCY SWITCH"
            } else {
                "RECOMMEND SWITCH"
            };
            return RecommendationState {
                phase: self.phase,
                recommended_transport: standby,
                should_switch: ready,
                emergency: is_emergency,
                score_delta: delta,
                sustain_elapsed_s: self.sustain_elapsed_s,
                sustain_required_s: required,
                cooldown_remaining_s: 0.0,
                verdict: if ready {
                    format!("{prefix} → {} (ready)", standby.label())
                } else {
                    format!(
                        "{prefix} → {} ({:.1}/{:.1} s)",
                        standby.label(),
                        self.sustain_elapsed_s,
                        required
                    )
                },
            };
        }

        self.phase = HysteresisPhase::StableHold;
        self.sustain_elapsed_s = 0.0;
        self.emergency = false;
        RecommendationState {
            phase: self.phase,
            recommended_transport: active,
            should_switch: false,
            emergency: false,
            score_delta: delta,
            sustain_elapsed_s: 0.0,
            sustain_required_s: NORMAL_SUSTAIN_S,
            cooldown_remaining_s: 0.0,
            verdict: format!("HOLD on {} (within hysteresis)", active.label()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(val: f32) -> TransportScore {
        TransportScore {
            score: val,
            disqualified_reason: (val == 0.0).then(|| "gate".into()),
            rssi_redistributed: false,
            f_rtt: val,
            f_jitter: val,
            f_loss: val,
            f_rssi: Some(val),
            f_bw: val,
        }
    }

    #[test]
    fn normal_switch_requires_4s_sustain() {
        let mut arb = HysteresisArbiter::default();
        let r1 = arb.update(
            TransportKind::Wifi,
            &score(55.0),
            &score(80.0),
            SwitchMode::RecommendOnly,
            2.0,
        );
        assert_eq!(r1.phase, HysteresisPhase::CandidateEval);
        assert!(!r1.should_switch);

        let r2 = arb.update(
            TransportKind::Wifi,
            &score(55.0),
            &score(80.0),
            SwitchMode::RecommendOnly,
            2.0,
        );
        assert!(r2.should_switch);
        assert_eq!(r2.recommended_transport, TransportKind::Bluetooth);
    }

    #[test]
    fn instant_failover_on_zero_active_score() {
        let mut arb = HysteresisArbiter::default();
        let r = arb.update(
            TransportKind::Wifi,
            &score(0.0),
            &score(75.0),
            SwitchMode::AutoSwitch,
            0.5,
        );
        assert!(r.should_switch);
        assert!(r.emergency);
        assert_eq!(r.phase, HysteresisPhase::DualCastSwitch);
    }
}
