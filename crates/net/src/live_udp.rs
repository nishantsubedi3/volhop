//! Real hybrid Wi-Fi UDP (`:48100`) + BlueZ Classic RFCOMM media & probing engine.
//!
//! Fixes sender-side `0.0%` loss / `0.0 ms` jitter blindness by exchanging 16-byte
//! `TelemetryFeedback` packets every 250 ms, tracking a sliding 200-packet loss window,
//! probe ping/pong loss %, and RTT variation jitter.

use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use volhop_dsp::{
    decode_stereo_ima_adpcm, encode_stereo_ima_adpcm, AdaptiveJitterBuffer, JitterPop,
};
use volhop_proto::{
    AudioBufferState, CodecTier, ControlCommand, EngineSnapshot, MediaHeader, NackRequest,
    PacketType, PeerInfo, PipeWireCaptureSource, PipeWireState, StreamRole, SwitchMode,
    TelemetryFeedback, TransportKind, TransportMetrics, FLAG_ADPCM, FLAG_HAS_FEC, FLAG_PCM,
    HEADER_LEN, NACK_REQ_LEN,
};
use parking_lot::{Condvar, Mutex};
use tokio::sync::mpsc::unbounded_channel;

use crate::bt_rfcomm::{BtEvent, BtRfcommTransport};
use crate::discovery::{detect_local_ip, LanDiscovery};
use crate::hysteresis::HysteresisArbiter;
use crate::prober::ProbeEstimator;
use crate::scoring::compute_score;

pub const UDP_MEDIA_PORT: u16 = 48100;
/// 5 ms @ 48 kHz stereo `s16le` = 240 frames * 2 channels * 2 bytes.
pub const PCM_5MS_BYTES: usize = 960;
const WIFI_BATCH_FRAMES: usize = 2; // 2 * 5 ms = 10 ms -> 485 B ADPCM (988 B w/ piggyback FEC)
const BT_BATCH_FRAMES: usize = 4; // 4 * 5 ms = 20 ms -> 965 B IMA-ADPCM (~386 kbps)
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
const REACHABLE_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_RX_QUEUE: usize = 64; // ~320 ms safety cap
const TX_RETX_CACHE_CAP: usize = 64;
const MAX_NACK_RETX_PER_REQ: usize = 12;
const NACK_RETRY_COOLDOWN: Duration = Duration::from_millis(25);
const NACK_MAX_RETRIES: u8 = 3;

struct SlidingLossWindow {
    outcomes: VecDeque<bool>, // true = lost, false = received
}

impl SlidingLossWindow {
    fn new() -> Self {
        Self {
            outcomes: VecDeque::with_capacity(200),
        }
    }

    fn record_received(&mut self) {
        if self.outcomes.len() == 200 {
            self.outcomes.pop_front();
        }
        self.outcomes.push_back(false);
    }

    fn record_lost(&mut self, count: usize) {
        for _ in 0..count.min(200) {
            if self.outcomes.len() == 200 {
                self.outcomes.pop_front();
            }
            self.outcomes.push_back(true);
        }
    }

    fn loss_pct(&self) -> f32 {
        if self.outcomes.is_empty() {
            return 0.0;
        }
        let lost = self.outcomes.iter().filter(|&&l| l).count();
        (lost as f32 / self.outcomes.len() as f32) * 100.0
    }

    fn rx_count(&self) -> u32 {
        self.outcomes.iter().filter(|&&l| !l).count() as u32
    }

    fn clear(&mut self) {
        self.outcomes.clear();
    }
}

struct SharedState {
    peer_addr: Option<SocketAddr>,
    role: StreamRole,
    active_transport: TransportKind,
    switch_mode: SwitchMode,
    epoch: u16,
    codec_tier: CodecTier,
    volume: f32,
    muted: bool,
    raw_output_pass: bool,
    pipewire: PipeWireState,
    estimator: ProbeEstimator,
    last_pong: Option<Instant>,
    last_rtt_sample: Option<f32>,
    rtt_jitter_ms: f32,
    probe_window: VecDeque<bool>, // true = pong received, false = timed out
    pending_probe: Option<(u32, Instant)>,
    last_rx_seq: Option<u32>,
    last_udp_rx_epoch: Option<u16>,
    udp_loss: SlidingLossWindow,
    bt_loss: SlidingLossWindow,
    bt_last_rx_seq: Option<u32>,
    bt_rx_jitter_ms: f32,
    bt_last_transit_ms: Option<f32>,
    prev_wifi_adpcm: Option<(u16, u32, Vec<u8>)>,
    tx_cache: VecDeque<(u16, u32, Vec<u8>)>,
    nack_sent_at: HashMap<u32, (Instant, u8)>,
    rx_bytes_window: u64,
    tx_packets_window: u64,
    rx_packets_window: u64,
    tx_pps: u32,
    rx_pps: u32,
    bw_window_start: Instant,
    measured_kbps: f32,
    wifi_remote_feedback: Option<TelemetryFeedback>,
    bt_remote_feedback: Option<TelemetryFeedback>,
    wifi_disconnect_suppress_until: Option<Instant>,
    local_underruns: u32,
    bt_batch_buf: Vec<u8>,
    jitter_buf: AdaptiveJitterBuffer,
    arbiter: HysteresisArbiter,
    tick: u64,
    local_ip: String,
    start_instant: Instant,
    status_hint: Option<String>,
    switch_on_bt_connect: bool,
}

impl SharedState {
    fn now_us(&self) -> u32 {
        self.start_instant.elapsed().as_micros() as u32
    }

    fn can_auto_adopt_wifi(&self) -> bool {
        self.peer_addr.is_none()
            && self
                .wifi_disconnect_suppress_until
                .map(|t| Instant::now() >= t)
                .unwrap_or(true)
    }

    fn clear_wifi_state(&mut self, suppress: bool) {
        self.peer_addr = None;
        self.last_pong = None;
        self.last_rx_seq = None;
        self.last_udp_rx_epoch = None;
        self.nack_sent_at.clear();
        self.prev_wifi_adpcm = None;
        self.tx_cache.clear();
        self.udp_loss.clear();
        self.probe_window.clear();
        self.pending_probe = None;
        self.last_rtt_sample = None;
        self.rtt_jitter_ms = 0.0;
        self.estimator = ProbeEstimator::default();
        self.wifi_remote_feedback = None;
        if suppress {
            self.wifi_disconnect_suppress_until = Some(Instant::now() + Duration::from_millis(1200));
        }
    }

    fn clear_bt_state(&mut self) {
        self.switch_on_bt_connect = false;
        self.bt_loss.clear();
        self.bt_last_rx_seq = None;
        self.bt_rx_jitter_ms = 0.0;
        self.bt_last_transit_ms = None;
        self.bt_remote_feedback = None;
    }

    fn record_probe_outcome(&mut self, ok: bool) {
        if self.probe_window.len() == 20 {
            self.probe_window.pop_front();
        }
        self.probe_window.push_back(ok);
    }

    fn probe_loss_pct(&self) -> f32 {
        if self.probe_window.is_empty() {
            return 0.0;
        }
        let missed = self.probe_window.iter().filter(|&&ok| !ok).count();
        (missed as f32 / self.probe_window.len() as f32) * 100.0
    }
}

struct RxAudioQueue {
    frames: Mutex<VecDeque<[u8; PCM_5MS_BYTES]>>,
    cv: Condvar,
}

impl RxAudioQueue {
    fn new() -> Self {
        Self {
            frames: Mutex::new(VecDeque::with_capacity(MAX_RX_QUEUE)),
            cv: Condvar::new(),
        }
    }

    fn push(&self, frame: [u8; PCM_5MS_BYTES]) {
        let mut q = self.frames.lock();
        if q.len() >= MAX_RX_QUEUE {
            q.pop_front();
        }
        q.push_back(frame);
        self.cv.notify_one();
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<[u8; PCM_5MS_BYTES]> {
        let mut q = self.frames.lock();
        if q.is_empty() {
            self.cv.wait_for(&mut q, timeout);
        }
        q.pop_front()
    }
}

/// Live hybrid Wi-Fi UDP + BlueZ RFCOMM engine matching `EngineSnapshot`.
pub struct LiveUdpEngine {
    socket: UdpSocket,
    local_addr: SocketAddr,
    tx_seq: AtomicU32,
    probe_seq: AtomicU32,
    rx_frame_count: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    state: Arc<Mutex<SharedState>>,
    rx_audio: Arc<RxAudioQueue>,
    discovery: Option<LanDiscovery>,
    bt: Option<Arc<BtRfcommTransport>>,
    rx_thread: Option<JoinHandle<()>>,
    probe_thread: Option<JoinHandle<()>>,
}

impl LiveUdpEngine {
    /// Bind on `0.0.0.0:48100` with LAN UDP discovery and BlueZ RFCOMM enabled.
    pub fn start_default() -> std::io::Result<Self> {
        let local_ip = detect_local_ip();
        let pid = std::process::id();
        let local_id = format!("linux-{pid}-{}", local_ip.replace('.', ""));
        let host = hostname_fallback();
        let discovery = LanDiscovery::start(
            local_id,
            host,
            UDP_MEDIA_PORT,
            StreamRole::Server.label().to_string(),
        );
        Self::bind_internal(&format!("0.0.0.0:{UDP_MEDIA_PORT}"), Some(discovery), true)
    }

    /// Bind on a custom socket address (e.g. `127.0.0.1:0` for loopback testing).
    pub fn bind(bind_addr: &str, discovery: Option<LanDiscovery>) -> std::io::Result<Self> {
        Self::bind_internal(bind_addr, discovery, false)
    }

    fn bind_internal(
        bind_addr: &str,
        discovery: Option<LanDiscovery>,
        enable_bt: bool,
    ) -> std::io::Result<Self> {
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_read_timeout(Some(Duration::from_millis(80)))?;
        // Set DSCP EF (0xB8) for Wi-Fi WMM AC_VO voice queue priority and 256 KB socket buffers.
        unsafe {
            let tos: libc::c_int = 0xB8;
            let fd = socket.as_raw_fd();
            libc::setsockopt(
                fd,
                libc::IPPROTO_IP,
                libc::IP_TOS,
                &tos as *const _ as *const libc::c_void,
                core::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            let sock_buf: libc::c_int = 262_144;
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                &sock_buf as *const _ as *const libc::c_void,
                core::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                &sock_buf as *const _ as *const libc::c_void,
                core::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
        let local_addr = socket.local_addr()?;
        let local_ip = discovery
            .as_ref()
            .map(|d| d.local_ip().to_string())
            .unwrap_or_else(detect_local_ip);

        let state = Arc::new(Mutex::new(SharedState {
            peer_addr: None,
            role: StreamRole::FullDuplex,
            active_transport: TransportKind::Wifi,
            switch_mode: SwitchMode::RecommendOnly,
            epoch: 1,
            codec_tier: CodecTier::Tier4Pcm5ms,
            volume: 1.0,
            muted: false,
            raw_output_pass: false,
            pipewire: PipeWireState {
                capture_source: PipeWireCaptureSource::VirtualSinkOut,
                virtual_sink_active: true,
                virtual_mic_enabled: false,
                quantum_frames: 240,
                sample_rate_hz: 48_000,
            },
            estimator: ProbeEstimator::default(),
            last_pong: None,
            last_rtt_sample: None,
            rtt_jitter_ms: 0.0,
            probe_window: VecDeque::with_capacity(20),
            pending_probe: None,
            last_rx_seq: None,
            last_udp_rx_epoch: None,
            udp_loss: SlidingLossWindow::new(),
            bt_loss: SlidingLossWindow::new(),
            bt_last_rx_seq: None,
            bt_rx_jitter_ms: 0.0,
            bt_last_transit_ms: None,
            prev_wifi_adpcm: None,
            tx_cache: VecDeque::with_capacity(TX_RETX_CACHE_CAP),
            nack_sent_at: HashMap::new(),
            rx_bytes_window: 0,
            tx_packets_window: 0,
            rx_packets_window: 0,
            tx_pps: 0,
            rx_pps: 0,
            bw_window_start: Instant::now(),
            measured_kbps: 0.0,
            wifi_remote_feedback: None,
            bt_remote_feedback: None,
            wifi_disconnect_suppress_until: None,
            local_underruns: 0,
            bt_batch_buf: Vec::with_capacity(PCM_5MS_BYTES * BT_BATCH_FRAMES),
            jitter_buf: AdaptiveJitterBuffer::for_transport(TransportKind::Wifi),
            arbiter: HysteresisArbiter::default(),
            tick: 0,
            local_ip,
            start_instant: Instant::now(),
            status_hint: None,
            switch_on_bt_connect: false,
        }));

        let running = Arc::new(AtomicBool::new(true));
        let rx_audio = Arc::new(RxAudioQueue::new());
        let rx_frame_count = Arc::new(AtomicU64::new(0));

        // Optional real BlueZ RFCOMM transport
        let bt = if enable_bt {
            let (bt_tx, mut bt_rx) = unbounded_channel::<BtEvent>();
            let bt_arc = Arc::new(BtRfcommTransport::start(bt_tx));
            let bt_reply = Arc::clone(&bt_arc);
            let bt_sock_reply = socket.try_clone()?;
            let bt_state = Arc::clone(&state);
            let bt_q = Arc::clone(&rx_audio);
            let bt_cnt = Arc::clone(&rx_frame_count);
            let bt_run = Arc::clone(&running);
            thread::Builder::new()
                .name("volhop-bt-dispatch".into())
                .spawn(move || {
                    while bt_run.load(Ordering::Relaxed) {
                        match bt_rx.blocking_recv() {
                            Some(BtEvent::Connected(mac)) => {
                                let should_switch = {
                                    let mut g = bt_state.lock();
                                    let wifi_ok = g
                                        .last_pong
                                        .map(|t| t.elapsed() <= REACHABLE_TIMEOUT)
                                        .unwrap_or(false);
                                    if g.switch_on_bt_connect || !wifi_ok {
                                        g.switch_on_bt_connect = false;
                                        g.active_transport = TransportKind::Bluetooth;
                                        g.epoch = g.epoch.wrapping_add(1);
                                        g.bt_batch_buf.clear();
                                        g.prev_wifi_adpcm = None;
                                        g.nack_sent_at.clear();
                                        g.last_udp_rx_epoch = None;
                                        g.bt_last_transit_ms = None;
                                        g.jitter_buf.set_transport_bounds(TransportKind::Bluetooth);
                                        g.status_hint = Some(format!("BT RFCOMM active ({mac})"));
                                        true
                                    } else {
                                        g.status_hint = Some(format!("BT RFCOMM connected ({mac})"));
                                        false
                                    }
                                };
                                if should_switch {
                                    bt_reply.send_control(ControlCommand::SwitchToBluetooth);
                                }
                            }
                            Some(BtEvent::Disconnected(mac)) => {
                                let (switched_to_wifi, udp_addr, epoch, now_us) = {
                                    let mut g = bt_state.lock();
                                    g.clear_bt_state();
                                    if g.active_transport == TransportKind::Bluetooth {
                                        if let Some(addr) = g.peer_addr {
                                            g.active_transport = TransportKind::Wifi;
                                            g.epoch = g.epoch.wrapping_add(1);
                                            g.bt_batch_buf.clear();
                                            g.prev_wifi_adpcm = None;
                                            g.nack_sent_at.clear();
                                            g.last_udp_rx_epoch = None;
                                            g.jitter_buf.set_transport_bounds(TransportKind::Wifi);
                                            g.arbiter.reset_to_cooldown();
                                            g.status_hint =
                                                Some(format!("BT disconnected ({mac}) — switched to Wi-Fi"));
                                            (true, Some(addr), g.epoch, g.now_us())
                                        } else {
                                            g.active_transport = TransportKind::Wifi;
                                            g.bt_batch_buf.clear();
                                            g.status_hint = Some(format!("BT disconnected ({mac})"));
                                            (false, None, g.epoch, g.now_us())
                                        }
                                    } else {
                                        g.status_hint =
                                            Some(format!("BT disconnected ({mac}) — Wi-Fi still active"));
                                        (false, None, g.epoch, g.now_us())
                                    }
                                };
                                if switched_to_wifi {
                                    if let Some(addr) = udp_addr {
                                        let hdr = MediaHeader::new(
                                            PacketType::ControlMirror,
                                            0,
                                            epoch,
                                            0,
                                            0,
                                            now_us,
                                        );
                                        let mut pkt = [0u8; HEADER_LEN + 2];
                                        pkt[..HEADER_LEN].copy_from_slice(&hdr.to_bytes());
                                        pkt[HEADER_LEN..]
                                            .copy_from_slice(&ControlCommand::SwitchToWifi.to_bytes());
                                        let _ = bt_sock_reply.send_to(&pkt, addr);
                                    }
                                }
                            }
                            Some(BtEvent::MediaFrame { header, payload }) => {
                                if header.packet_type() == Ok(PacketType::ProbePong) {
                                    bt_reply.send_frame(header, &[], false);
                                } else {
                                    process_rx_media(
                                        header,
                                        &payload,
                                        true,
                                        &bt_state,
                                        &bt_q,
                                        &bt_cnt,
                                    );
                                }
                            }
                            Some(BtEvent::Telemetry(fb)) => {
                                bt_state.lock().bt_remote_feedback = Some(fb);
                            }
                            Some(BtEvent::Control(cmd)) => {
                                match cmd {
                                    ControlCommand::DisconnectWifi => {
                                        let mut g = bt_state.lock();
                                        g.clear_wifi_state(true);
                                        if g.active_transport == TransportKind::Wifi {
                                            g.active_transport = TransportKind::Bluetooth;
                                            g.epoch = g.epoch.wrapping_add(1);
                                            g.bt_batch_buf.clear();
                                            g.jitter_buf.set_transport_bounds(TransportKind::Bluetooth);
                                            g.arbiter.reset_to_cooldown();
                                            g.status_hint =
                                                Some("Peer disconnected Wi-Fi — switched to Bluetooth".into());
                                        } else {
                                            g.status_hint =
                                                Some("Peer disconnected Wi-Fi (BT still active)".into());
                                        }
                                    }
                                    ControlCommand::SwitchToWifi | ControlCommand::SwitchToBluetooth => {
                                        let target = match cmd {
                                            ControlCommand::SwitchToWifi => TransportKind::Wifi,
                                            ControlCommand::SwitchToBluetooth => TransportKind::Bluetooth,
                                            ControlCommand::DisconnectWifi => unreachable!(),
                                        };
                                        let mut g = bt_state.lock();
                                        g.active_transport = target;
                                        g.epoch = g.epoch.wrapping_add(1);
                                        g.bt_batch_buf.clear();
                                        g.prev_wifi_adpcm = None;
                                        g.nack_sent_at.clear();
                                        g.last_udp_rx_epoch = None;
                                        g.jitter_buf.set_transport_bounds(target);
                                        g.status_hint =
                                            Some(format!("Peer switched transport → {}", target.label()));
                                    }
                                }
                            }
                            None => break,
                        }
                    }
                })
                .ok();
            Some(bt_arc)
        } else {
            None
        };

        // UDP RX thread
        let rx_sock = socket.try_clone()?;
        let rx_state = Arc::clone(&state);
        let rx_q = Arc::clone(&rx_audio);
        let rx_run = Arc::clone(&running);
        let rx_cnt = Arc::clone(&rx_frame_count);
        let rx_bt = bt.clone();
        let rx_thread = thread::Builder::new()
            .name("volhop-udp-rx".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                while rx_run.load(Ordering::Relaxed) {
                    let (n, src) = match rx_sock.recv_from(&mut buf) {
                        Ok(pair) => pair,
                        Err(_) => continue,
                    };
                    if n < HEADER_LEN {
                        continue;
                    }
                    let Ok(hdr) = MediaHeader::from_bytes(&buf[..n]) else {
                        continue;
                    };
                    let Ok(ptype) = hdr.packet_type() else {
                        continue;
                    };
                    let payload = &buf[HEADER_LEN..n];

                    match ptype {
                        PacketType::ProbePing => {
                            let should_pong = {
                                let mut g = rx_state.lock();
                                if g.can_auto_adopt_wifi() {
                                    g.peer_addr = Some(src);
                                    g.status_hint = Some(format!("Auto-connected peer {}", src.ip()));
                                }
                                g.wifi_disconnect_suppress_until
                                    .map(|t| Instant::now() >= t)
                                    .unwrap_or(true)
                            };
                            if should_pong {
                                let pong = MediaHeader::new(
                                    PacketType::ProbePong,
                                    0,
                                    hdr.epoch,
                                    hdr.seq,
                                    hdr.media_ts,
                                    hdr.send_time_us,
                                );
                                let _ = rx_sock.send_to(&pong.to_bytes(), src);
                            }
                        }
                        PacketType::ProbePong => {
                            let mut g = rx_state.lock();
                            let rtt_ms = g.now_us().wrapping_sub(hdr.send_time_us) as f32 / 1000.0;
                            if rtt_ms < 5_000.0 {
                                g.estimator.observe_rtt(rtt_ms);
                                if let Some(prev) = g.last_rtt_sample {
                                    let d = (rtt_ms - prev).abs();
                                    g.rtt_jitter_ms += (d - g.rtt_jitter_ms) / 8.0;
                                }
                                g.last_rtt_sample = Some(rtt_ms);
                            }
                            g.last_pong = Some(Instant::now());
                            if g.pending_probe.map(|(s, _)| s) == Some(hdr.seq) {
                                g.pending_probe = None;
                                g.record_probe_outcome(true);
                            }
                        }
                        PacketType::TelemetryAck => {
                            if let Ok(fb) = TelemetryFeedback::from_bytes(payload) {
                                rx_state.lock().wifi_remote_feedback = Some(fb);
                            }
                        }
                        PacketType::ControlMirror => {
                            if let Some(cmd) = ControlCommand::from_bytes(payload) {
                                match cmd {
                                    ControlCommand::DisconnectWifi => {
                                        let bt_ok = rx_bt
                                            .as_ref()
                                            .map(|b| b.is_connected())
                                            .unwrap_or(false);
                                        let switched_to_bt = {
                                            let mut g = rx_state.lock();
                                            g.clear_wifi_state(true);
                                            if g.active_transport == TransportKind::Wifi {
                                                if bt_ok {
                                                    g.active_transport = TransportKind::Bluetooth;
                                                    g.epoch = g.epoch.wrapping_add(1);
                                                    g.bt_batch_buf.clear();
                                                    g.jitter_buf.set_transport_bounds(
                                                        TransportKind::Bluetooth,
                                                    );
                                                    g.arbiter.reset_to_cooldown();
                                                    g.status_hint = Some(
                                                        "Peer disconnected Wi-Fi — switched to Bluetooth".into(),
                                                    );
                                                    true
                                                } else {
                                                    g.bt_batch_buf.clear();
                                                    g.status_hint =
                                                        Some("Peer disconnected Wi-Fi".into());
                                                    false
                                                }
                                            } else {
                                                g.status_hint = Some(
                                                    "Peer disconnected Wi-Fi (BT still active)".into(),
                                                );
                                                false
                                            }
                                        };
                                        if switched_to_bt {
                                            if let Some(b) = &rx_bt {
                                                b.send_control(ControlCommand::SwitchToBluetooth);
                                            }
                                        }
                                    }
                                    ControlCommand::SwitchToWifi | ControlCommand::SwitchToBluetooth => {
                                        let target = match cmd {
                                            ControlCommand::SwitchToWifi => TransportKind::Wifi,
                                            ControlCommand::SwitchToBluetooth => {
                                                TransportKind::Bluetooth
                                            }
                                            ControlCommand::DisconnectWifi => unreachable!(),
                                        };
                                        let mut g = rx_state.lock();
                                        if g.can_auto_adopt_wifi() {
                                            g.peer_addr = Some(src);
                                        }
                                        g.active_transport = target;
                                        g.epoch = g.epoch.wrapping_add(1);
                                        g.bt_batch_buf.clear();
                                        g.prev_wifi_adpcm = None;
                                        g.nack_sent_at.clear();
                                        g.last_udp_rx_epoch = None;
                                        g.jitter_buf.set_transport_bounds(target);
                                        g.status_hint = Some(format!(
                                            "Peer switched transport → {}",
                                            target.label()
                                        ));
                                    }
                                }
                            }
                        }
                        PacketType::Nack => {
                            if let Ok(req) = NackRequest::from_bytes(payload) {
                                let packets_to_send: Vec<Vec<u8>> = {
                                    let g = rx_state.lock();
                                    let mut found = Vec::new();
                                    for k in 0u32..32 {
                                        if (req.bitmap & (1u32 << k)) == 0 {
                                            continue;
                                        }
                                        let target_seq = req.base_seq.wrapping_add(k);
                                        if let Some((_, _, pkt)) = g
                                            .tx_cache
                                            .iter()
                                            .rev()
                                            .find(|(ep, s, _)| *ep == hdr.epoch && *s == target_seq)
                                        {
                                            found.push(pkt.clone());
                                            if found.len() >= MAX_NACK_RETX_PER_REQ {
                                                break;
                                            }
                                        }
                                    }
                                    found
                                };
                                for pkt in packets_to_send {
                                    let _ = rx_sock.send_to(&pkt, src);
                                }
                            }
                        }
                        PacketType::Media => {
                            let (peer_for_nack, suppressed) = {
                                let mut g = rx_state.lock();
                                if g.can_auto_adopt_wifi() {
                                    g.peer_addr = Some(src);
                                    g.status_hint = Some(format!("Auto-connected peer {}", src.ip()));
                                }
                                let sup = g
                                    .wifi_disconnect_suppress_until
                                    .map(|t| Instant::now() < t)
                                    .unwrap_or(false)
                                    && g.peer_addr.is_none();
                                (src, sup)
                            };
                            if !suppressed {
                                if let Some((nack_hdr, nack_req)) =
                                    process_rx_media(hdr, payload, false, &rx_state, &rx_q, &rx_cnt)
                                {
                                    let mut pkt = [0u8; HEADER_LEN + NACK_REQ_LEN];
                                    pkt[..HEADER_LEN].copy_from_slice(&nack_hdr.to_bytes());
                                    pkt[HEADER_LEN..].copy_from_slice(&nack_req.to_bytes());
                                    let _ = rx_sock.send_to(&pkt, peer_for_nack);
                                }
                            }
                        }
                    }
                }
            })?;

        // Probe + TelemetryAck thread (every 250 ms)
        let p_sock = socket.try_clone()?;
        let p_state = Arc::clone(&state);
        let p_run = Arc::clone(&running);
        let p_bt = bt.clone();
        let p_seq = Arc::new(AtomicU32::new(1));
        let p_seq_clone = Arc::clone(&p_seq);
        let probe_thread = thread::Builder::new()
            .name("volhop-udp-probe".into())
            .spawn(move || {
                while p_run.load(Ordering::Relaxed) {
                    let (udp_target, ping_hdr, fb_packet, active, fb) = {
                        let mut g = p_state.lock();
                        if let Some((_, sent_at)) = g.pending_probe {
                            if sent_at.elapsed() > REACHABLE_TIMEOUT {
                                g.pending_probe = None;
                                g.record_probe_outcome(false);
                            }
                        }
                        let seq = p_seq_clone.fetch_add(1, Ordering::Relaxed);
                        let now_us = g.now_us();
                        let ping = MediaHeader::new(
                            PacketType::ProbePing,
                            0,
                            g.epoch,
                            seq,
                            0,
                            now_us,
                        );
                        if g.peer_addr.is_some() && g.pending_probe.is_none() {
                            g.pending_probe = Some((seq, Instant::now()));
                        }

                        let (loss, jit, win_rx) = match g.active_transport {
                            TransportKind::Wifi => (
                                g.udp_loss.loss_pct(),
                                g.estimator.jitter_ms(),
                                g.udp_loss.rx_count(),
                            ),
                            TransportKind::Bluetooth => (
                                g.bt_loss.loss_pct(),
                                g.bt_rx_jitter_ms,
                                g.bt_loss.rx_count(),
                            ),
                        };
                        let fb = TelemetryFeedback::from_floats(
                            loss,
                            jit,
                            g.local_underruns,
                            (g.jitter_buf.queued_packets() as f32) * 5.0,
                            g.measured_kbps,
                            win_rx,
                        );
                        let ack_hdr = MediaHeader::new(
                            PacketType::TelemetryAck,
                            0,
                            g.epoch,
                            seq,
                            0,
                            now_us,
                        );
                        let mut ack_pkt = [0u8; HEADER_LEN + 16];
                        ack_pkt[..HEADER_LEN].copy_from_slice(&ack_hdr.to_bytes());
                        ack_pkt[HEADER_LEN..].copy_from_slice(&fb.to_bytes());
                        (g.peer_addr, ping, ack_pkt, g.active_transport, fb)
                    };

                    if let Some(addr) = udp_target {
                        let _ = p_sock.send_to(&ping_hdr.to_bytes(), addr);
                        let _ = p_sock.send_to(&fb_packet, addr);
                    }
                    if let Some(bt_tx) = &p_bt {
                        if bt_tx.is_connected() && active == TransportKind::Bluetooth {
                            bt_tx.send_telemetry(fb);
                        }
                    }
                    thread::sleep(PROBE_INTERVAL);
                }
            })?;

        Ok(Self {
            socket,
            local_addr,
            tx_seq: AtomicU32::new(1),
            probe_seq: AtomicU32::new(1),
            rx_frame_count,
            running,
            state,
            rx_audio,
            discovery,
            bt,
            rx_thread: Some(rx_thread),
            probe_thread: Some(probe_thread),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn local_ip(&self) -> String {
        self.state.lock().local_ip.clone()
    }

    pub fn rx_frame_count(&self) -> u64 {
        self.rx_frame_count.load(Ordering::Relaxed)
    }

    pub fn pps(&self) -> (u32, u32) {
        let g = self.state.lock();
        (g.tx_pps, g.rx_pps)
    }

    pub fn is_peer_connected(&self) -> bool {
        self.state.lock().peer_addr.is_some()
    }

    pub fn connect_ip(&self, ip: &str, udp_port: u16) -> Result<(), String> {
        let addr: SocketAddr = format!("{ip}:{udp_port}")
            .parse()
            .map_err(|e| format!("Invalid peer address {ip}:{udp_port}: {e}"))?;
        let bt_connected = self.bt.as_ref().map(|b| b.is_connected()).unwrap_or(false);
        let mut g = self.state.lock();
        g.clear_wifi_state(false);
        g.wifi_disconnect_suppress_until = None;
        g.peer_addr = Some(addr);
        if g.active_transport == TransportKind::Wifi || !bt_connected {
            g.active_transport = TransportKind::Wifi;
            g.epoch = g.epoch.wrapping_add(1);
            g.bt_batch_buf.clear();
            g.jitter_buf.set_transport_bounds(TransportKind::Wifi);
            g.status_hint = Some(format!("Connecting Wi-Fi → {ip}"));
        } else {
            g.status_hint = Some(format!("Wi-Fi connected ({ip}) — BT still active"));
        }
        drop(g);
        self.send_probe_now();
        Ok(())
    }

    pub fn connect_bt_mac(&self, mac: &str) {
        if let Some(bt) = &self.bt {
            {
                let mut g = self.state.lock();
                g.switch_on_bt_connect = true;
                g.status_hint = Some(format!("Connecting BlueZ RFCOMM → {mac}"));
            }
            bt.connect_mac(mac);
        }
    }

    /// Disconnect ONLY Wi-Fi UDP without affecting an active Bluetooth RFCOMM session.
    pub fn disconnect_wifi(&self) {
        let bt_connected = self.bt.as_ref().map(|b| b.is_connected()).unwrap_or(false);
        let (old_addr, epoch, now_us, switched_to_bt) = {
            let mut g = self.state.lock();
            let old = g.peer_addr;
            let ep = g.epoch;
            let now = g.now_us();
            g.clear_wifi_state(true);
            let switched = if g.active_transport == TransportKind::Wifi {
                if bt_connected {
                    g.active_transport = TransportKind::Bluetooth;
                    g.epoch = g.epoch.wrapping_add(1);
                    g.bt_batch_buf.clear();
                    g.jitter_buf.set_transport_bounds(TransportKind::Bluetooth);
                    g.arbiter.reset_to_cooldown();
                    g.status_hint = Some("Wi-Fi disconnected — switched to Bluetooth".into());
                    true
                } else {
                    g.bt_batch_buf.clear();
                    g.status_hint = Some("Wi-Fi disconnected".into());
                    false
                }
            } else {
                g.status_hint = Some("Wi-Fi disconnected (BT still active)".into());
                false
            };
            (old, ep, now, switched)
        };

        if let Some(addr) = old_addr {
            let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
            let hdr = MediaHeader::new(PacketType::ControlMirror, 0, epoch, seq, 0, now_us);
            let mut pkt = [0u8; HEADER_LEN + 2];
            pkt[..HEADER_LEN].copy_from_slice(&hdr.to_bytes());
            pkt[HEADER_LEN..].copy_from_slice(&ControlCommand::DisconnectWifi.to_bytes());
            let _ = self.socket.send_to(&pkt, addr);
            let _ = self.socket.send_to(&pkt, addr);
        }
        if let Some(bt) = &self.bt {
            if bt_connected {
                bt.send_control(ControlCommand::DisconnectWifi);
                if switched_to_bt {
                    bt.send_control(ControlCommand::SwitchToBluetooth);
                }
            }
        }
    }

    /// Disconnect ONLY Bluetooth RFCOMM without affecting an active Wi-Fi UDP session.
    pub fn disconnect_bt(&self) {
        if let Some(bt) = &self.bt {
            bt.disconnect();
        }
        let (switched_to_wifi, udp_addr, epoch, now_us) = {
            let mut g = self.state.lock();
            g.clear_bt_state();
            if g.active_transport == TransportKind::Bluetooth {
                if let Some(addr) = g.peer_addr {
                    g.active_transport = TransportKind::Wifi;
                    g.epoch = g.epoch.wrapping_add(1);
                    g.bt_batch_buf.clear();
                    g.prev_wifi_adpcm = None;
                    g.nack_sent_at.clear();
                    g.last_udp_rx_epoch = None;
                    g.jitter_buf.set_transport_bounds(TransportKind::Wifi);
                    g.arbiter.reset_to_cooldown();
                    g.status_hint = Some("Bluetooth disconnected — switched to Wi-Fi".into());
                    (true, Some(addr), g.epoch, g.now_us())
                } else {
                    g.active_transport = TransportKind::Wifi;
                    g.bt_batch_buf.clear();
                    g.status_hint = Some("Bluetooth disconnected".into());
                    (false, None, g.epoch, g.now_us())
                }
            } else {
                g.status_hint = Some("Bluetooth disconnected (Wi-Fi still active)".into());
                (false, None, g.epoch, g.now_us())
            }
        };
        if switched_to_wifi {
            if let Some(addr) = udp_addr {
                let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
                let hdr = MediaHeader::new(PacketType::ControlMirror, 0, epoch, seq, 0, now_us);
                let mut pkt = [0u8; HEADER_LEN + 2];
                pkt[..HEADER_LEN].copy_from_slice(&hdr.to_bytes());
                pkt[HEADER_LEN..].copy_from_slice(&ControlCommand::SwitchToWifi.to_bytes());
                let _ = self.socket.send_to(&pkt, addr);
            }
        }
    }

    pub fn disconnect(&self) {
        self.disconnect_wifi();
        self.disconnect_bt();
    }

    pub fn switch_transport(&self, target: TransportKind) -> Result<(), String> {
        if target == TransportKind::Bluetooth {
            let bt_ready = self.bt.as_ref().map(|b| b.is_connected()).unwrap_or(false);
            if !bt_ready {
                let msg = "Connect a paired Bluetooth peer first (click Connect BT below)".to_string();
                self.state.lock().status_hint = Some(msg.clone());
                return Err(msg);
            }
        }
        let (peer_addr, epoch, now_us) = {
            let mut g = self.state.lock();
            g.active_transport = target;
            g.epoch = g.epoch.wrapping_add(1);
            g.bt_batch_buf.clear();
            g.prev_wifi_adpcm = None;
            g.nack_sent_at.clear();
            g.last_udp_rx_epoch = None;
            g.jitter_buf.set_transport_bounds(target);
            g.arbiter.reset_to_cooldown();
            g.status_hint = None;
            (g.peer_addr, g.epoch, g.now_us())
        };
        let cmd = match target {
            TransportKind::Wifi => ControlCommand::SwitchToWifi,
            TransportKind::Bluetooth => ControlCommand::SwitchToBluetooth,
        };
        let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let hdr = MediaHeader::new(PacketType::ControlMirror, 0, epoch, seq, 0, now_us);
        let mut pkt = [0u8; HEADER_LEN + 2];
        pkt[..HEADER_LEN].copy_from_slice(&hdr.to_bytes());
        pkt[HEADER_LEN..].copy_from_slice(&cmd.to_bytes());
        if let Some(addr) = peer_addr {
            let _ = self.socket.send_to(&pkt, addr);
        }
        if let Some(bt) = &self.bt {
            bt.send_control(cmd);
        }
        Ok(())
    }

    pub fn send_probe_now(&self) {
        let (addr, hdr) = {
            let g = self.state.lock();
            let Some(addr) = g.peer_addr else { return };
            let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
            (
                addr,
                MediaHeader::new(PacketType::ProbePing, 0, g.epoch, seq, 0, g.now_us()),
            )
        };
        let _ = self.socket.send_to(&hdr.to_bytes(), addr);
    }

    /// Wrap and send one 5 ms stereo `s16le` PCM frame (960 bytes) over the active transport.
    ///
    /// When `raw_output_pass` is OFF (default):
    /// - Wi-Fi UDP batches 2 × 5 ms frames (10 ms) into stereo IMA-ADPCM (`485 B`) with an in-band
    ///   piggyback copy of the previous 10 ms frame (`FLAG_ADPCM | FLAG_HAS_FEC`, `988 B` total,
    ///   strictly MTU-safe) and caches the primary packet for selective NACK retransmission.
    /// - Bluetooth RFCOMM batches 4 × 5 ms frames (20 ms) into stereo IMA-ADPCM (`965 B`).
    /// When `raw_output_pass` is ON, sends raw bit-exact 5 ms `FLAG_PCM` (960 B) frames on Wi-Fi
    /// and caches them for NACK recovery.
    pub fn send_pcm_5ms(&self, pcm_s16le: &[u8]) -> usize {
        if pcm_s16le.len() != PCM_5MS_BYTES {
            return 0;
        }
        let (active, addr, epoch, now_us, volume, muted, raw_pass, batch_opt) = {
            let mut g = self.state.lock();
            g.tx_packets_window += 1;
            if active_uses_adpcm(g.active_transport, g.raw_output_pass) {
                let mut scaled = [0u8; PCM_5MS_BYTES];
                scaled.copy_from_slice(pcm_s16le);
                if g.muted {
                    scaled.fill(0);
                } else if !g.raw_output_pass {
                    apply_volume_s16le(&mut scaled, g.volume, false);
                }
                g.bt_batch_buf.extend_from_slice(&scaled);
                let batch_frames = if g.active_transport == TransportKind::Bluetooth {
                    BT_BATCH_FRAMES
                } else {
                    WIFI_BATCH_FRAMES
                };
                let batch = if g.bt_batch_buf.len() >= PCM_5MS_BYTES * batch_frames {
                    let out = g.bt_batch_buf.clone();
                    g.bt_batch_buf.clear();
                    Some(out)
                } else {
                    None
                };
                (
                    g.active_transport,
                    g.peer_addr,
                    g.epoch,
                    g.now_us(),
                    g.volume,
                    g.muted,
                    g.raw_output_pass,
                    batch,
                )
            } else {
                (
                    g.active_transport,
                    g.peer_addr,
                    g.epoch,
                    g.now_us(),
                    g.volume,
                    g.muted,
                    g.raw_output_pass,
                    None,
                )
            }
        };

        if active_uses_adpcm(active, raw_pass) {
            if let Some(batch) = batch_opt {
                let adpcm = encode_stereo_ima_adpcm(&batch);
                let seq = self.tx_seq.fetch_add(1, Ordering::Relaxed);
                if active == TransportKind::Bluetooth {
                    let hdr = MediaHeader::new(
                        PacketType::Media,
                        FLAG_ADPCM,
                        epoch,
                        seq,
                        seq.wrapping_mul(960),
                        now_us,
                    );
                    if let Some(bt) = &self.bt {
                        if bt.send_frame(hdr, &adpcm, true) {
                            return HEADER_LEN + adpcm.len();
                        }
                    }
                } else if let Some(addr) = addr {
                    let media_ts = seq.wrapping_mul(480);
                    let primary_hdr = MediaHeader::new(
                        PacketType::Media,
                        FLAG_ADPCM,
                        epoch,
                        seq,
                        media_ts,
                        now_us,
                    );
                    let mut primary_pkt = Vec::with_capacity(HEADER_LEN + adpcm.len());
                    primary_pkt.extend_from_slice(&primary_hdr.to_bytes());
                    primary_pkt.extend_from_slice(&adpcm);

                    let prev_adpcm = {
                        let mut g = self.state.lock();
                        if g.tx_cache.len() >= TX_RETX_CACHE_CAP {
                            g.tx_cache.pop_front();
                        }
                        g.tx_cache.push_back((epoch, seq, primary_pkt));
                        let prev = g
                            .prev_wifi_adpcm
                            .as_ref()
                            .filter(|(ep, s, _)| *ep == epoch && *s == seq.wrapping_sub(1))
                            .map(|(_, _, data)| data.clone());
                        g.prev_wifi_adpcm = Some((epoch, seq, adpcm.clone()));
                        prev
                    };

                    let wire_hdr = MediaHeader::new(
                        PacketType::Media,
                        FLAG_ADPCM | FLAG_HAS_FEC,
                        epoch,
                        seq,
                        media_ts,
                        now_us,
                    );
                    let extra_len = prev_adpcm.as_ref().map(|v| v.len()).unwrap_or(0);
                    let mut packet = Vec::with_capacity(HEADER_LEN + 2 + adpcm.len() + extra_len);
                    packet.extend_from_slice(&wire_hdr.to_bytes());
                    packet.extend_from_slice(&(adpcm.len() as u16).to_be_bytes());
                    packet.extend_from_slice(&adpcm);
                    if let Some(prev) = prev_adpcm {
                        packet.extend_from_slice(&prev);
                    }
                    return self.socket.send_to(&packet, addr).unwrap_or(0);
                }
            }
            return 0;
        }

        let Some(addr) = addr else { return 0 };
        let seq = self.tx_seq.fetch_add(1, Ordering::Relaxed);
        let hdr = MediaHeader::new(
            PacketType::Media,
            FLAG_PCM,
            epoch,
            seq,
            seq.wrapping_mul(240),
            now_us,
        );
        let mut packet = [0u8; HEADER_LEN + PCM_5MS_BYTES];
        packet[..HEADER_LEN].copy_from_slice(&hdr.to_bytes());
        packet[HEADER_LEN..].copy_from_slice(pcm_s16le);
        if muted {
            packet[HEADER_LEN..].fill(0);
        } else if !raw_pass {
            apply_volume_s16le(&mut packet[HEADER_LEN..], volume, false);
        }
        {
            let mut g = self.state.lock();
            if g.tx_cache.len() >= TX_RETX_CACHE_CAP {
                g.tx_cache.pop_front();
            }
            g.tx_cache.push_back((epoch, seq, packet.to_vec()));
        }
        self.socket.send_to(&packet, addr).unwrap_or(0)
    }

    pub fn recv_pcm_5ms_timeout(&self, timeout: Duration) -> Option<[u8; PCM_5MS_BYTES]> {
        self.rx_audio.pop_timeout(timeout)
    }

    pub fn set_role(&self, role: StreamRole) {
        self.state.lock().role = role;
    }

    pub fn set_switch_mode(&self, mode: SwitchMode) {
        self.state.lock().switch_mode = mode;
        if let SwitchMode::ManualLock(target) = mode {
            let _ = self.switch_transport(target);
        }
    }

    pub fn set_codec_tier(&self, tier: CodecTier) {
        self.state.lock().codec_tier = tier;
    }

    pub fn set_volume(&self, volume: f32) {
        self.state.lock().volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_muted(&self, muted: bool) {
        self.state.lock().muted = muted;
    }

    pub fn set_raw_output_pass(&self, enabled: bool) {
        let mut g = self.state.lock();
        g.raw_output_pass = enabled;
        g.bt_batch_buf.clear();
        g.prev_wifi_adpcm = None;
        g.nack_sent_at.clear();
        g.last_udp_rx_epoch = None;
        g.bt_last_transit_ms = None;
        g.epoch = g.epoch.wrapping_add(1);
    }

    pub fn set_pipewire_capture(&self, source: PipeWireCaptureSource) {
        let mut g = self.state.lock();
        g.pipewire.capture_source = source;
        g.pipewire.virtual_sink_active = source == PipeWireCaptureSource::VirtualSinkOut;
    }

    pub fn set_virtual_mic(&self, enabled: bool) {
        self.state.lock().pipewire.virtual_mic_enabled = enabled;
    }

    /// Build a live `EngineSnapshot` combining local RX stats and remote `TelemetryAck` feedback.
    pub fn snapshot(&self, dt_s: f32) -> EngineSnapshot {
        let mut auto_switch_target = None;
        let snap = {
            let mut g = self.state.lock();
            g.tick = g.tick.wrapping_add(1);

            let wifi_reachable = g
                .last_pong
                .map(|t| t.elapsed() <= REACHABLE_TIMEOUT)
                .unwrap_or(false);

            let wifi_fb = g.wifi_remote_feedback;
            let bt_fb = g.bt_remote_feedback;
            let active_fb = match g.active_transport {
                TransportKind::Wifi => wifi_fb,
                TransportKind::Bluetooth => bt_fb,
            };
            let wifi_remote_loss = wifi_fb.map(|f| f.loss_pct()).unwrap_or(0.0);
            let wifi_remote_jit = wifi_fb.map(|f| f.jitter_ms()).unwrap_or(0.0);
            let wifi_remote_kbps = wifi_fb.map(|f| f.rx_kbps as f32).unwrap_or(0.0);
            let remote_fill = active_fb.map(|f| f.buffer_fill_ms()).unwrap_or(0.0);
            let remote_underruns = active_fb.map(|f| f.rx_underruns).unwrap_or(0);

            let wifi_loss = g
                .udp_loss
                .loss_pct()
                .max(wifi_remote_loss)
                .max(g.probe_loss_pct());
            let wifi_jitter = g
                .estimator
                .jitter_ms()
                .max(wifi_remote_jit)
                .max(g.rtt_jitter_ms);

            let effective_kbps = g.measured_kbps.max(wifi_remote_kbps);
            let tier_kbps = g.codec_tier.bitrate_kbps().max(48) as f32;
            let bw_ratio = if effective_kbps > 0.0 {
                (effective_kbps / tier_kbps).max(0.5)
            } else if wifi_reachable {
                4.5
            } else {
                0.5
            };

            let wifi_metrics = TransportMetrics {
                rtt_ms: g.estimator.rtt_ewma_ms(),
                rtt_p95_ms: g.estimator.rtt_p95_ms(),
                jitter_ms: wifi_jitter,
                loss_or_stale_drop_pct: wifi_loss,
                rssi_dbm: read_linux_wifi_rssi(),
                bw_headroom_ratio: bw_ratio,
                reachable: wifi_reachable,
                probe_hz: 4.0,
            };

            let bt_metrics = self
                .bt
                .as_ref()
                .map(|b| b.metrics(g.bt_loss.loss_pct(), g.bt_rx_jitter_ms))
                .unwrap_or(TransportMetrics {
                    rtt_ms: 0.0,
                    rtt_p95_ms: 0.0,
                    jitter_ms: 0.0,
                    loss_or_stale_drop_pct: 0.0,
                    rssi_dbm: None,
                    bw_headroom_ratio: 0.0,
                    reachable: false,
                    probe_hz: 0.0,
                });

            let wifi_score = compute_score(&wifi_metrics);
            let bt_score = compute_score(&bt_metrics);
            let active = g.active_transport;
            let switch_mode = g.switch_mode;
            let mut rec = g
                .arbiter
                .update(active, &wifi_score, &bt_score, switch_mode, dt_s);
            if let Some(hint) = &g.status_hint {
                rec.verdict = hint.clone();
            } else if let Some(bt_err) = self.bt.as_ref().and_then(|b| b.status_error()) {
                if !wifi_reachable || active == TransportKind::Bluetooth {
                    rec.verdict = bt_err;
                }
            }
            if matches!(switch_mode, SwitchMode::AutoSwitch)
                && rec.should_switch
                && rec.recommended_transport != active
            {
                auto_switch_target = Some(rec.recommended_transport);
            }

            let target_d = g.jitter_buf.target_delay_ms();
            let fill_ms = ((g.jitter_buf.queued_packets() as f32) * 5.0).max(remote_fill);
            let connected_ip = g.peer_addr.map(|a| a.ip().to_string());
            let mut peers: Vec<PeerInfo> = self
                .discovery
                .as_ref()
                .map(|d| d.peers(connected_ip.as_deref()))
                .unwrap_or_default();

            if let Some(addr) = g.peer_addr {
                let ip_str = addr.ip().to_string();
                if !peers.iter().any(|p| p.ip_addr == ip_str) {
                    peers.insert(
                        0,
                        PeerInfo {
                            id: format!("manual-{ip_str}"),
                            name: format!("Manual Peer ({ip_str})"),
                            ip_addr: ip_str,
                            tcp_port: 48099,
                            udp_port: addr.port(),
                            bt_mac: "—".into(),
                            connected: true,
                            discovery_source: "Manual IP".into(),
                        },
                    );
                }
            }

            if let Some(bt) = &self.bt {
                for bp in bt.paired_peers() {
                    if !peers.iter().any(|p| p.bt_mac == bp.bt_mac) {
                        peers.push(bp);
                    }
                }
            }

            let pairing_uri = format!(
                "volhop://{}:48099?udp={}&v=1",
                g.local_ip,
                self.local_addr.port()
            );

            EngineSnapshot {
                tick: g.tick,
                role: g.role,
                active_transport: active,
                switch_mode,
                epoch: g.epoch,
                codec_tier: g.codec_tier,
                volume: g.volume,
                muted: g.muted,
                raw_output_pass: g.raw_output_pass,
                wifi_metrics,
                bt_metrics,
                wifi_score,
                bt_score,
                recommendation: rec,
                buffer: AudioBufferState {
                    target_delay_ms: target_d,
                    current_fill_ms: fill_ms,
                    min_delay_ms: g.jitter_buf.min_delay_ms(),
                    max_delay_ms: g.jitter_buf.max_delay_ms(),
                    resample_ratio: 1.0,
                    drift_ppm: 0.0,
                    xruns: g.local_underruns.max(remote_underruns),
                    fec_recovered: g.jitter_buf.fec_recovered,
                    plc_concealed: g.jitter_buf.plc_concealed,
                },
                pipewire: g.pipewire.clone(),
                peers,
                pairing_uri,
                estimated_e2e_latency_ms: match active {
                    TransportKind::Wifi => 14.0 + target_d,
                    TransportKind::Bluetooth => 46.0 + target_d,
                },
            }
        };

        if let Some(target) = auto_switch_target {
            let _ = self.switch_transport(target);
        }
        snap
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(d) = &mut self.discovery {
            d.stop();
        }
        if let Some(h) = self.rx_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.probe_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LiveUdpEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn active_uses_adpcm(active: TransportKind, raw_output_pass: bool) -> bool {
    active == TransportKind::Bluetooth || !raw_output_pass
}

fn process_rx_media(
    hdr: MediaHeader,
    payload: &[u8],
    from_bt: bool,
    state: &Arc<Mutex<SharedState>>,
    rx_q: &Arc<RxAudioQueue>,
    rx_cnt: &Arc<AtomicU64>,
) -> Option<(MediaHeader, NackRequest)> {
    let (primary_pcm, redundant_adpcm) = if hdr.has_flag(FLAG_ADPCM) && hdr.has_flag(FLAG_HAS_FEC) {
        if payload.len() < 2 {
            return None;
        }
        let primary_len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
        if 2 + primary_len > payload.len() {
            return None;
        }
        let primary = &payload[2..2 + primary_len];
        let redundant = if 2 + primary_len < payload.len() {
            Some(&payload[2 + primary_len..])
        } else {
            None
        };
        (decode_stereo_ima_adpcm(primary), redundant)
    } else if hdr.has_flag(FLAG_ADPCM) {
        (decode_stereo_ima_adpcm(payload), None)
    } else {
        (payload.to_vec(), None)
    };
    if primary_pcm.is_empty() {
        return None;
    }

    let mut popped_frames = Vec::new();
    let mut nack_out = None;
    let (volume, muted, raw_pass) = {
        let mut g = state.lock();
        g.rx_bytes_window += (HEADER_LEN + payload.len()) as u64;
        g.rx_packets_window += 1;

        if !from_bt && g.last_udp_rx_epoch != Some(hdr.epoch) {
            g.last_rx_seq = None;
            g.nack_sent_at.clear();
            g.last_udp_rx_epoch = Some(hdr.epoch);
        }

        let prev_seq = if from_bt {
            g.bt_last_rx_seq
        } else {
            g.last_rx_seq
        };
        let mut is_late_or_retx = false;
        let mut forward_gap: Option<(u32, u32)> = None;
        if let Some(prev) = prev_seq {
            let fwd = hdr.seq.wrapping_sub(prev);
            let back = prev.wrapping_sub(hdr.seq);
            if fwd == 0 {
                // Duplicate
            } else if fwd < 10_000 {
                if fwd > 1 && fwd < 200 {
                    if from_bt {
                        g.bt_loss.record_lost((fwd - 1) as usize);
                    } else {
                        g.udp_loss.record_lost((fwd - 1) as usize);
                        forward_gap = Some((prev, fwd));
                    }
                }
                if from_bt {
                    g.bt_last_rx_seq = Some(hdr.seq);
                } else {
                    g.last_rx_seq = Some(hdr.seq);
                }
            } else if back < 200 {
                // Out-of-order arrival or NACK retransmission: never move last_rx_seq backwards!
                is_late_or_retx = true;
            } else {
                // Peer restart / large jump
                if from_bt {
                    g.bt_last_rx_seq = Some(hdr.seq);
                } else {
                    g.last_rx_seq = Some(hdr.seq);
                    g.nack_sent_at.clear();
                }
            }
        } else if from_bt {
            g.bt_last_rx_seq = Some(hdr.seq);
        } else {
            g.last_rx_seq = Some(hdr.seq);
        }

        if from_bt {
            g.bt_loss.record_received();
        } else {
            g.udp_loss.record_received();
        }

        if !is_late_or_retx {
            let now_ms = g.start_instant.elapsed().as_secs_f32() * 1000.0;
            let transit_ms = now_ms - (hdr.media_ts as f32 / 48.0);
            if from_bt {
                if let Some(prev) = g.bt_last_transit_ms {
                    let d = (transit_ms - prev).abs();
                    g.bt_rx_jitter_ms += (d - g.bt_rx_jitter_ms) / 16.0;
                }
                g.bt_last_transit_ms = Some(transit_ms);
            } else {
                g.estimator.observe_arrival(transit_ms);
            }
        }

        let elapsed = g.bw_window_start.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            g.measured_kbps = (g.rx_bytes_window as f32 * 8.0) / (elapsed * 1000.0);
            g.tx_pps = (g.tx_packets_window as f32 / elapsed).round() as u32;
            g.rx_pps = (g.rx_packets_window as f32 / elapsed).round() as u32;
            g.rx_bytes_window = 0;
            g.tx_packets_window = 0;
            g.rx_packets_window = 0;
            g.bw_window_start = Instant::now();
        }

        let jit = if from_bt {
            g.bt_rx_jitter_ms
        } else {
            g.estimator.jitter_ms()
        };

        // 1. Recover immediately preceding packet from in-band piggyback FEC if it was dropped.
        if let Some(red) = redundant_adpcm {
            if hdr.seq > 0 {
                let prev_pkt_seq = hdr.seq.wrapping_sub(1);
                let eligible = g
                    .jitter_buf
                    .next_play()
                    .map(|(ep, np)| ep != hdr.epoch || prev_pkt_seq >= np)
                    .unwrap_or(true);
                if eligible && !g.jitter_buf.has_seen(hdr.epoch, prev_pkt_seq) {
                    let red_pcm = decode_stereo_ima_adpcm(red);
                    if !red_pcm.is_empty()
                        && g.jitter_buf.push(hdr.epoch, prev_pkt_seq, jit, red_pcm)
                    {
                        g.jitter_buf.record_fec_recovery();
                    }
                }
            }
        }

        // 2. Insert primary packet (count NACK / late reorder recovery into fec_recovered).
        let pushed = g.jitter_buf.push(hdr.epoch, hdr.seq, jit, primary_pcm);
        if pushed && is_late_or_retx {
            g.jitter_buf.record_fec_recovery();
        }

        // 3. Emit selective NACK for any multi-packet Wi-Fi gap not covered by piggyback FEC.
        if let Some((prev, fwd)) = forward_gap {
            if !from_bt && fwd <= 32 {
                let now = Instant::now();
                let end_seq = if redundant_adpcm.is_some() {
                    hdr.seq.wrapping_sub(1)
                } else {
                    hdr.seq
                };
                let cur_max = hdr.seq;
                g.nack_sent_at
                    .retain(|&s, _| cur_max.wrapping_sub(s) < 64);

                let base_seq = prev.wrapping_add(1);
                let mut bitmap = 0u32;
                let count = end_seq.wrapping_sub(base_seq);
                if count > 0 && count <= 32 {
                    for k in 0..count {
                        let s = base_seq.wrapping_add(k);
                        if g.jitter_buf.has_seen(hdr.epoch, s) {
                            continue;
                        }
                        let should_send = match g.nack_sent_at.get(&s) {
                            None => true,
                            Some((sent_at, retries)) => {
                                *retries < NACK_MAX_RETRIES
                                    && sent_at.elapsed() >= NACK_RETRY_COOLDOWN
                            }
                        };
                        if should_send {
                            let retries = g
                                .nack_sent_at
                                .get(&s)
                                .map(|(_, r)| r.saturating_add(1))
                                .unwrap_or(1);
                            g.nack_sent_at.insert(s, (now, retries));
                            bitmap |= 1u32 << k;
                        }
                    }
                }
                if bitmap != 0 {
                    let nack_hdr =
                        MediaHeader::new(PacketType::Nack, 0, hdr.epoch, hdr.seq, 0, g.now_us());
                    nack_out = Some((nack_hdr, NackRequest { base_seq, bitmap }));
                }
            }
        }

        let drain_threshold = if g.raw_output_pass {
            0
        } else if from_bt {
            1
        } else {
            ((g.jitter_buf.target_delay_ms() / 10.0).round() as usize).clamp(2, 12)
        };
        while g.jitter_buf.queued_packets() > drain_threshold
            && (g.jitter_buf.peek_next_ready()
                || g.jitter_buf.queued_packets() > drain_threshold + 2)
        {
            if let JitterPop::Frame(frame) = g.jitter_buf.pop_next(10) {
                popped_frames.push(frame);
            } else {
                break;
            }
        }
        (g.volume, g.muted, g.raw_output_pass)
    };

    for frame in popped_frames {
        for chunk in frame.chunks_exact(PCM_5MS_BYTES) {
            let mut arr = [0u8; PCM_5MS_BYTES];
            arr.copy_from_slice(chunk);
            if muted {
                arr.fill(0);
            } else if !raw_pass {
                apply_volume_s16le(&mut arr, volume, false);
            }
            rx_q.push(arr);
            rx_cnt.fetch_add(1, Ordering::Relaxed);
        }
    }
    nack_out
}

fn apply_volume_s16le(bytes: &mut [u8], volume: f32, muted: bool) {
    if muted || volume <= 0.001 {
        bytes.fill(0);
        return;
    }
    if (volume - 1.0).abs() < 0.01 {
        return;
    }
    for chunk in bytes.chunks_exact_mut(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32;
        let scaled = (s * volume).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        chunk.copy_from_slice(&scaled.to_le_bytes());
    }
}

fn read_linux_wifi_rssi() -> Option<f32> {
    let text = std::fs::read_to_string("/proc/net/wireless").ok()?;
    for line in text.lines().skip(2) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 {
            let raw = parts[3].trim_end_matches('.');
            if let Ok(dbm) = raw.parse::<f32>() {
                if dbm < 0.0 {
                    return Some(dbm);
                }
            }
        }
    }
    None
}

fn hostname_fallback() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()))
        .unwrap_or_else(|_| "Linux Peer".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_pcm_and_probe_exchange() {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).expect("bind sender");
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).expect("bind receiver");

        let recv_port = receiver.local_addr().port();
        sender.connect_ip("127.0.0.1", recv_port).unwrap();
        receiver
            .connect_ip("127.0.0.1", sender.local_addr().port())
            .unwrap();

        thread::sleep(Duration::from_millis(320));

        let mut frame = [0u8; PCM_5MS_BYTES];
        for i in 0..240 {
            let s = ((i as f32 * 0.1).sin() * 12_000.0) as i16;
            let le = s.to_le_bytes();
            frame[i * 4..i * 4 + 2].copy_from_slice(&le);
            frame[i * 4 + 2..i * 4 + 4].copy_from_slice(&le);
        }
        let mut sent_packets = 0usize;
        for _ in 0..20 {
            let sent = sender.send_pcm_5ms(&frame);
            if sent > 0 {
                sent_packets += 1;
                let expected = if sent_packets == 1 {
                    HEADER_LEN + 2 + 485
                } else {
                    HEADER_LEN + 2 + 485 + 485
                };
                assert_eq!(sent, expected);
            }
            thread::sleep(Duration::from_millis(2));
        }

        let mut received = 0usize;
        while let Some(got) = receiver.recv_pcm_5ms_timeout(Duration::from_millis(40)) {
            assert!(got.iter().any(|&b| b != 0));
            received += 1;
        }

        // Verify TelemetryAck feedback propagates real loss back to sender.
        {
            let mut g = receiver.state.lock();
            g.udp_loss.record_lost(12);
            g.local_underruns = 4;
        }
        thread::sleep(Duration::from_millis(350));

        let snap = sender.snapshot(0.5);
        assert!(received >= 15, "expected >= 15 frames, got {received}");
        assert!(snap.wifi_metrics.reachable);
        assert!(snap.wifi_metrics.rtt_ms > 0.0);
        assert!(
            snap.wifi_metrics.loss_or_stale_drop_pct > 1.0,
            "expected sender to observe remote TelemetryAck loss, got {}",
            snap.wifi_metrics.loss_or_stale_drop_pct
        );
        assert!(snap.buffer.xruns >= 4, "expected remote underruns reported via TelemetryAck");
    }

    #[test]
    fn switch_to_bt_requires_connected_bt_peer() {
        let eng = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        assert!(eng.switch_transport(TransportKind::Bluetooth).is_err());
        assert!(eng.switch_transport(TransportKind::Wifi).is_ok());
    }

    #[test]
    fn raw_output_pass_is_bit_exact() {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        sender.connect_ip("127.0.0.1", receiver.local_addr().port()).unwrap();

        // Set aggressive software volume attenuation on both sides; raw pass MUST bypass it.
        sender.set_volume(0.25);
        receiver.set_volume(0.25);
        sender.set_raw_output_pass(true);
        receiver.set_raw_output_pass(true);

        let mut frame = [0u8; PCM_5MS_BYTES];
        for (i, b) in frame.iter_mut().enumerate() {
            *b = ((i * 37 + 13) & 0xFF) as u8;
        }
        assert_eq!(sender.send_pcm_5ms(&frame), HEADER_LEN + PCM_5MS_BYTES);
        let got = receiver
            .recv_pcm_5ms_timeout(Duration::from_millis(200))
            .expect("expected raw PCM frame");
        assert_eq!(got, frame, "raw_output_pass must preserve every single PCM byte");
    }

    #[test]
    fn default_wifi_batches_10ms_adpcm_with_fec() {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        sender.connect_ip("127.0.0.1", receiver.local_addr().port()).unwrap();

        let mut frame = [0u8; PCM_5MS_BYTES];
        for i in 0..240 {
            let s = ((i as f32 * 0.1).sin() * 10_000.0) as i16;
            let le = s.to_le_bytes();
            frame[i * 4..i * 4 + 2].copy_from_slice(&le);
            frame[i * 4 + 2..i * 4 + 4].copy_from_slice(&le);
        }
        assert_eq!(sender.send_pcm_5ms(&frame), 0);
        // First 10 ms packet: 16 B hdr + 2 B len + 485 B ADPCM = 503 B
        assert_eq!(sender.send_pcm_5ms(&frame), HEADER_LEN + 2 + 485);
        assert_eq!(sender.send_pcm_5ms(&frame), 0);
        // Subsequent 10 ms packet carries previous 485 B piggyback FEC = 988 B (< 1200 MTU)
        assert_eq!(sender.send_pcm_5ms(&frame), HEADER_LEN + 2 + 485 + 485);
    }

    #[test]
    fn wifi_piggyback_fec_recovers_single_dropped_packet() {
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let mut batch = vec![0u8; PCM_5MS_BYTES * WIFI_BATCH_FRAMES];
        for i in 0..(240 * WIFI_BATCH_FRAMES) {
            let s = ((i as f32 * 0.12).sin() * 12_000.0) as i16;
            let le = s.to_le_bytes();
            batch[i * 4..i * 4 + 2].copy_from_slice(&le);
            batch[i * 4 + 2..i * 4 + 4].copy_from_slice(&le);
        }
        let adpcm = encode_stereo_ima_adpcm(&batch);

        let build_fec_payload = |cur: &[u8], prev: Option<&[u8]>| -> Vec<u8> {
            let mut p = Vec::with_capacity(2 + cur.len() + prev.map(|x| x.len()).unwrap_or(0));
            p.extend_from_slice(&(cur.len() as u16).to_be_bytes());
            p.extend_from_slice(cur);
            if let Some(r) = prev {
                p.extend_from_slice(r);
            }
            p
        };

        let h1 = MediaHeader::new(PacketType::Media, FLAG_ADPCM | FLAG_HAS_FEC, 1, 1, 480, 1000);
        let h3 = MediaHeader::new(PacketType::Media, FLAG_ADPCM | FLAG_HAS_FEC, 1, 3, 1440, 21000);
        let h4 = MediaHeader::new(PacketType::Media, FLAG_ADPCM | FLAG_HAS_FEC, 1, 4, 1920, 31000);
        let h5 = MediaHeader::new(PacketType::Media, FLAG_ADPCM | FLAG_HAS_FEC, 1, 5, 2400, 41000);

        let p1 = build_fec_payload(&adpcm, None);
        // Drop seq=2 completely; seq=3 carries seq=2 in piggyback FEC.
        let p3 = build_fec_payload(&adpcm, Some(&adpcm));
        let p4 = build_fec_payload(&adpcm, Some(&adpcm));
        let p5 = build_fec_payload(&adpcm, Some(&adpcm));

        let n1 = process_rx_media(h1, &p1, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        assert!(n1.is_none());
        let n3 = process_rx_media(h3, &p3, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        assert!(n3.is_none(), "single dropped packet covered by piggyback FEC must not emit NACK");
        let _ = process_rx_media(h4, &p4, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        let _ = process_rx_media(h5, &p5, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);

        let snap = receiver.snapshot(0.1);
        assert!(snap.buffer.fec_recovered >= 1, "expected piggyback FEC recovery >= 1, got {}", snap.buffer.fec_recovered);
        // seq 1, 2 (recovered), 3 popped -> 6 frames (leaving 4 & 5 in buffer)
        assert!(receiver.rx_frame_count() >= 6, "expected >= 6 decoded 5ms frames, got {}", receiver.rx_frame_count());
    }

    #[test]
    fn wifi_nack_recovers_multi_packet_burst_drop() {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let probe_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        probe_sock.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        sender.connect_ip("127.0.0.1", probe_sock.local_addr().unwrap().port()).unwrap();

        let mut frame = [0u8; PCM_5MS_BYTES];
        for i in 0..240 {
            let s = ((i as f32 * 0.1).sin() * 11_000.0) as i16;
            let le = s.to_le_bytes();
            frame[i * 4..i * 4 + 2].copy_from_slice(&le);
            frame[i * 4 + 2..i * 4 + 4].copy_from_slice(&le);
        }
        // Send 6 packets (12 frames): seq 1..=6 cached in sender.tx_cache
        for _ in 0..12 {
            sender.send_pcm_5ms(&frame);
        }

        // Send a NACK requesting seq 2, 3, 4 on epoch 2 (connect_ip bumped epoch 1 -> 2)
        let epoch = sender.state.lock().epoch;
        let nack_hdr = MediaHeader::new(PacketType::Nack, 0, epoch, 6, 0, 0);
        let nack_req = NackRequest {
            base_seq: 2,
            bitmap: 0b0111, // seq 2, 3, 4
        };
        let mut nack_pkt = [0u8; HEADER_LEN + NACK_REQ_LEN];
        nack_pkt[..HEADER_LEN].copy_from_slice(&nack_hdr.to_bytes());
        nack_pkt[HEADER_LEN..].copy_from_slice(&nack_req.to_bytes());
        probe_sock.send_to(&nack_pkt, sender.local_addr()).unwrap();

        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        // Feed seq 1, then seq 6 (gap), then the retransmitted seq 2, 3, 4.
        let mut retx_seqs = Vec::new();
        let mut buf = [0u8; 2048];
        let deadline = Instant::now() + Duration::from_millis(500);
        while retx_seqs.len() < 3 && Instant::now() < deadline {
            if let Ok((n, _)) = probe_sock.recv_from(&mut buf) {
                if n >= HEADER_LEN {
                    if let Ok(hdr) = MediaHeader::from_bytes(&buf[..n]) {
                        if hdr.packet_type() == Ok(PacketType::Media) && matches!(hdr.seq, 2 | 3 | 4) && hdr.flags == FLAG_ADPCM {
                            retx_seqs.push((hdr, buf[HEADER_LEN..n].to_vec()));
                        }
                    }
                }
            }
        }
        assert_eq!(retx_seqs.len(), 3, "expected sender to retransmit all 3 NACKed packets");

        let sample_payload = retx_seqs[0].1.clone();
        let h1 = MediaHeader::new(PacketType::Media, FLAG_ADPCM, epoch, 1, 480, 1000);
        let h6 = MediaHeader::new(PacketType::Media, FLAG_ADPCM, epoch, 6, 2880, 51000);
        let _ = process_rx_media(h1, &sample_payload, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        let emitted = process_rx_media(h6, &sample_payload, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        assert!(emitted.is_some(), "expected receiver to emit NACK on multi-packet gap");

        for (hdr, pl) in retx_seqs {
            let _ = process_rx_media(hdr, &pl, false, &receiver.state, &receiver.rx_audio, &receiver.rx_frame_count);
        }
        let snap = receiver.snapshot(0.1);
        assert!(
            snap.buffer.fec_recovered >= 3,
            "expected >= 3 NACK recoveries, got {}",
            snap.buffer.fec_recovered
        );
    }

    #[test]
    fn auto_adopts_peer_on_one_sided_connect() {
        let host = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let phone = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        assert!(!host.is_peer_connected());
        // Only the phone connects to host — host must auto-adopt the phone.
        phone.connect_ip("127.0.0.1", host.local_addr().port()).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(host.is_peer_connected(), "host should auto-adopt connecting peer");
    }

    #[test]
    fn disconnect_wifi_notifies_peer_and_blocks_zombie_readopt() {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        sender.connect_ip("127.0.0.1", receiver.local_addr().port()).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert!(sender.is_peer_connected());
        assert!(receiver.is_peer_connected());

        sender.disconnect_wifi();
        thread::sleep(Duration::from_millis(250));
        assert!(!sender.is_peer_connected(), "sender Wi-Fi must be disconnected");
        assert!(!receiver.is_peer_connected(), "receiver must clear Wi-Fi on DisconnectWifi");
    }

    #[test]
    fn disconnect_bt_fails_over_to_connected_wifi_without_dropping_wifi() {
        let eng = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        let peer = LiveUdpEngine::bind("127.0.0.1:0", None).unwrap();
        eng.connect_ip("127.0.0.1", peer.local_addr().port()).unwrap();
        {
            let mut g = eng.state.lock();
            g.active_transport = TransportKind::Bluetooth;
            g.jitter_buf.set_transport_bounds(TransportKind::Bluetooth);
        }
        eng.disconnect_bt();
        assert!(eng.is_peer_connected(), "Wi-Fi peer must stay connected after BT disconnect");
        assert_eq!(
            eng.snapshot(0.1).active_transport,
            TransportKind::Wifi,
            "active transport must fail over from Bluetooth to Wi-Fi"
        );
    }
}
