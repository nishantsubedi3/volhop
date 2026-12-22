//! Transport scoring, hysteresis anti-flapping arbiter, probe estimator, LAN discovery,
//! and live UDP + BlueZ RFCOMM hybrid engine.

pub mod bt_rfcomm;
pub mod discovery;
pub mod hysteresis;
pub mod live_udp;
pub mod prober;
pub mod scoring;

pub use bt_rfcomm::{BtRfcommTransport, BT_APP_UUID};
pub use discovery::{detect_local_ip, DiscoveryBeacon, LanDiscovery, UDP_DISCOVERY_PORT};
pub use hysteresis::HysteresisArbiter;
pub use live_udp::{LiveUdpEngine, PCM_5MS_BYTES, UDP_MEDIA_PORT};
pub use prober::{ProbeCadence, ProbeEstimator};
pub use scoring::compute_score;
