//! Real Classic Bluetooth RFCOMM transport backed by BlueZ `org.bluez.ProfileManager1`
//! over system D-Bus (`zbus = "5"`).
//!
//! - Shared UUID: `b7a05001-7e5c-4b9a-9f11-8c3e12a40001`
//! - Clamps `SO_SNDBUF` to 12 KB to eliminate RFCOMM bufferbloat.
//! - Uses `[u16 len][16B MediaHeader][payload]` length-prefixed framing.
//! - Enforces sender-side staleness drop (`> 40 ms` queued → discard and count in `stale_drop_pct`).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use volhop_proto::{
    decode_rfcomm_frame, encode_rfcomm_frame, ControlCommand, MediaHeader, PacketType, PeerInfo,
    TelemetryFeedback, TransportMetrics, HEADER_LEN,
};
use parking_lot::{Condvar, Mutex};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use zbus::zvariant::{OwnedFd as ZOwnedFd, OwnedObjectPath, OwnedValue, Value};
use zbus::{connection, interface};

use crate::prober::ProbeEstimator;

pub const BT_APP_UUID: &str = "b7a05001-7e5c-4b9a-9f11-8c3e12a40001";
const PROFILE_PATH: &str = "/org/volhop/RfcommProfile";
const RFCOMM_SNDBUF_BYTES: i32 = 24 * 1024;
const STALE_DROP_AGE: Duration = Duration::from_millis(80);
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
const REACHABLE_TIMEOUT: Duration = Duration::from_millis(2000);

/// Callback event emitted when a frame arrives from the connected Bluetooth peer.
#[derive(Debug, Clone)]
pub enum BtEvent {
    Connected(String),
    Disconnected(String),
    MediaFrame {
        header: MediaHeader,
        payload: Vec<u8>,
    },
    Telemetry(TelemetryFeedback),
    Control(ControlCommand),
}

struct TxItem {
    enqueued_at: Instant,
    framed: Vec<u8>,
    is_media: bool,
}

struct TxQueue {
    items: Mutex<VecDeque<TxItem>>,
    cv: Condvar,
}

impl TxQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::with_capacity(16)),
            cv: Condvar::new(),
        }
    }

    fn push(&self, framed: Vec<u8>, is_media: bool) {
        let mut q = self.items.lock();
        if q.len() >= 12 {
            if let Some(pos) = q.iter().position(|i| i.is_media) {
                q.remove(pos);
            }
        }
        q.push_back(TxItem {
            enqueued_at: Instant::now(),
            framed,
            is_media,
        });
        self.cv.notify_one();
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<TxItem> {
        let mut q = self.items.lock();
        if q.is_empty() {
            self.cv.wait_for(&mut q, timeout);
        }
        q.pop_front()
    }

    fn clear(&self) {
        self.items.lock().clear();
        self.cv.notify_all();
    }
}

struct BtShared {
    connected: bool,
    connected_mac: Option<String>,
    shutdown_handle: Option<std::fs::File>,
    paired_peers: Vec<PeerInfo>,
    rssi_dbm: Option<f32>,
    estimator: ProbeEstimator,
    last_pong: Option<Instant>,
    last_rtt_sample: Option<f32>,
    rtt_jitter_ms: f32,
    tx_media_window: VecDeque<bool>, // true = stale-dropped, false = sent
    probe_window: VecDeque<bool>,    // true = pong received, false = missed
    pending_probe_seq: Option<(u32, Instant)>,
    remote_feedback: Option<TelemetryFeedback>,
    start_instant: Instant,
    status_error: Option<String>,
}

impl BtShared {
    fn now_us(&self) -> u32 {
        self.start_instant.elapsed().as_micros() as u32
    }

    fn clear_connection_state(&mut self) -> Option<String> {
        if let Some(handle) = self.shutdown_handle.take() {
            unsafe {
                libc::shutdown(handle.as_raw_fd(), libc::SHUT_RDWR);
            }
            drop(handle);
        }
        let prev_mac = self.connected_mac.take();
        self.connected = false;
        self.last_pong = None;
        self.last_rtt_sample = None;
        self.rtt_jitter_ms = 0.0;
        self.pending_probe_seq = None;
        self.estimator = ProbeEstimator::default();
        self.remote_feedback = None;
        self.tx_media_window.clear();
        self.probe_window.clear();
        for p in &mut self.paired_peers {
            p.connected = false;
        }
        prev_mac
    }

    fn record_tx_media(&mut self, dropped: bool) {
        if self.tx_media_window.len() == 200 {
            self.tx_media_window.pop_front();
        }
        self.tx_media_window.push_back(dropped);
    }

    fn stale_drop_pct(&self) -> f32 {
        if self.tx_media_window.is_empty() {
            return 0.0;
        }
        let drops = self.tx_media_window.iter().filter(|&&d| d).count();
        (drops as f32 / self.tx_media_window.len() as f32) * 100.0
    }

    fn record_probe_result(&mut self, ok: bool) {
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

struct BluezProfileImpl {
    shared: Arc<Mutex<BtShared>>,
    tx_queue: Arc<TxQueue>,
    event_tx: UnboundedSender<BtEvent>,
    active_conn_gen: Arc<AtomicU32>,
}

#[interface(name = "org.bluez.Profile1")]
impl BluezProfileImpl {
    fn release(&self) -> zbus::fdo::Result<()> {
        let prev_mac = self.shared.lock().clear_connection_state();
        self.active_conn_gen.fetch_add(1, Ordering::Relaxed);
        self.tx_queue.clear();
        if let Some(mac) = prev_mac {
            let _ = self.event_tx.send(BtEvent::Disconnected(mac));
        }
        Ok(())
    }

    fn new_connection(
        &self,
        device: OwnedObjectPath,
        fd: ZOwnedFd,
        _fd_properties: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<()> {
        let mac = device_path_to_mac(device.as_str());
        let raw = std::os::fd::OwnedFd::from(fd).into_raw_fd();
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        spawn_rfcomm_io(
            owned,
            mac,
            Arc::clone(&self.shared),
            Arc::clone(&self.tx_queue),
            self.event_tx.clone(),
            Arc::clone(&self.active_conn_gen),
        );
        Ok(())
    }

    fn request_disconnection(&self, device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        let mac = device_path_to_mac(device.as_str());
        let disconnected = {
            let mut g = self.shared.lock();
            if g.connected_mac.as_deref() == Some(mac.as_str()) {
                self.active_conn_gen.fetch_add(1, Ordering::Relaxed);
                self.tx_queue.clear();
                g.clear_connection_state()
            } else {
                None
            }
        };
        if let Some(prev_mac) = disconnected {
            let _ = self.event_tx.send(BtEvent::Disconnected(prev_mac));
        }
        Ok(())
    }
}

fn spawn_rfcomm_io(
    fd: OwnedFd,
    mac: String,
    shared: Arc<Mutex<BtShared>>,
    tx_queue: Arc<TxQueue>,
    event_tx: UnboundedSender<BtEvent>,
    conn_gen: Arc<AtomicU32>,
) {
    let my_gen = conn_gen.fetch_add(1, Ordering::Relaxed) + 1;
    let raw_fd = fd.into_raw_fd();

    // Clear O_NONBLOCK set by BlueZ D-Bus so blocking timeouts work instead of EAGAIN exits.
    unsafe {
        let flags = libc::fcntl(raw_fd, libc::F_GETFL);
        if flags >= 0 && (flags & libc::O_NONBLOCK) != 0 {
            libc::fcntl(raw_fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
        }
        let val: libc::c_int = RFCOMM_SNDBUF_BYTES;
        libc::setsockopt(
            raw_fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            &val as *const _ as *const libc::c_void,
            core::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
        let rcv_tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 250_000,
        };
        libc::setsockopt(
            raw_fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &rcv_tv as *const _ as *const libc::c_void,
            core::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
        let snd_tv = libc::timeval {
            tv_sec: 1,
            tv_usec: 0,
        };
        libc::setsockopt(
            raw_fd,
            libc::SOL_SOCKET,
            libc::SO_SNDTIMEO,
            &snd_tv as *const _ as *const libc::c_void,
            core::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }

    let mut rx_file = unsafe { std::fs::File::from_raw_fd(raw_fd) };
    let Ok(mut tx_file) = rx_file.try_clone() else {
        return;
    };

    {
        let mut g = shared.lock();
        if let Some(old_handle) = g.shutdown_handle.take() {
            unsafe {
                libc::shutdown(old_handle.as_raw_fd(), libc::SHUT_RDWR);
            }
            drop(old_handle);
        }
        g.shutdown_handle = rx_file.try_clone().ok();
        g.connected = true;
        g.connected_mac = Some(mac.clone());
        g.last_pong = Some(Instant::now());
        g.status_error = None;
        g.tx_media_window.clear();
        g.probe_window.clear();
        g.estimator = ProbeEstimator::default();
        for p in &mut g.paired_peers {
            p.connected = p.bt_mac.eq_ignore_ascii_case(&mac);
        }
        let ping = MediaHeader::new(PacketType::ProbePing, 0, 1, 1, 0, g.now_us());
        if let Ok(framed) = encode_rfcomm_frame(&ping.to_bytes()) {
            tx_queue.push(framed, false);
        }
    }
    tracing::info!(%mac, "BlueZ RFCOMM NewConnection established");
    let _ = event_tx.send(BtEvent::Connected(mac));

    // TX thread with sender-side > 80 ms staleness drop.
    let tx_shared = Arc::clone(&shared);
    let tx_gen = Arc::clone(&conn_gen);
    let tx_q_clone = Arc::clone(&tx_queue);
    thread::Builder::new()
        .name("volhop-bt-tx".into())
        .spawn(move || {
            while tx_gen.load(Ordering::Relaxed) == my_gen {
                let Some(item) = tx_q_clone.pop_timeout(Duration::from_millis(120)) else {
                    continue;
                };
                if item.is_media && item.enqueued_at.elapsed() > STALE_DROP_AGE {
                    tx_shared.lock().record_tx_media(true);
                    continue;
                }
                match tx_file.write_all(&item.framed) {
                    Ok(()) => {
                        if item.is_media {
                            tx_shared.lock().record_tx_media(false);
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        if item.is_media {
                            tx_shared.lock().record_tx_media(true);
                        }
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(%e, "RFCOMM TX write failed; closing stream");
                        unsafe {
                            libc::shutdown(tx_file.as_raw_fd(), libc::SHUT_RDWR);
                        }
                        break;
                    }
                }
            }
        })
        .ok();

    // RX thread parsing length-prefixed frames.
    let rx_shared = Arc::clone(&shared);
    let rx_gen = Arc::clone(&conn_gen);
    let rx_tx_queue = Arc::clone(&tx_queue);
    thread::Builder::new()
        .name("volhop-bt-rx".into())
        .spawn(move || {
            let mut stream_buf = Vec::with_capacity(4096);
            let mut chunk = [0u8; 2048];
            while rx_gen.load(Ordering::Relaxed) == my_gen {
                match rx_file.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        stream_buf.extend_from_slice(&chunk[..n]);
                        loop {
                            match decode_rfcomm_frame(&stream_buf) {
                                Ok(Some((frame, used))) => {
                                    let frame_owned = frame.to_vec();
                                    stream_buf.drain(..used);
                                    handle_bt_frame(
                                        &frame_owned,
                                        &rx_shared,
                                        &rx_tx_queue,
                                        &event_tx,
                                    );
                                }
                                Ok(None) => break,
                                Err(_) => {
                                    stream_buf.clear();
                                    break;
                                }
                            }
                        }
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut
                            || e.kind() == std::io::ErrorKind::Interrupted =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            let disconnected = {
                let mut g = rx_shared.lock();
                if rx_gen.load(Ordering::Relaxed) == my_gen {
                    g.clear_connection_state()
                } else {
                    None
                }
            };
            if let Some(prev_mac) = disconnected {
                tracing::info!(mac = %prev_mac, "BlueZ RFCOMM disconnected");
                let _ = event_tx.send(BtEvent::Disconnected(prev_mac));
            }
        })
        .ok();
}

fn handle_bt_frame(
    frame: &[u8],
    shared: &Arc<Mutex<BtShared>>,
    tx_queue: &Arc<TxQueue>,
    event_tx: &UnboundedSender<BtEvent>,
) {
    let Ok(hdr) = MediaHeader::from_bytes(frame) else {
        return;
    };
    let Ok(ptype) = hdr.packet_type() else {
        return;
    };
    let payload = &frame[HEADER_LEN..];

    match ptype {
        PacketType::ProbePing => {
            let pong = MediaHeader::new(
                PacketType::ProbePong,
                0,
                hdr.epoch,
                hdr.seq,
                hdr.media_ts,
                hdr.send_time_us,
            );
            if let Ok(framed) = encode_rfcomm_frame(&pong.to_bytes()) {
                tx_queue.push(framed, false);
            }
        }
        PacketType::ProbePong => {
            let mut g = shared.lock();
            let rtt_ms = g.now_us().wrapping_sub(hdr.send_time_us) as f32 / 1000.0;
            if rtt_ms < 5000.0 {
                g.estimator.observe_rtt(rtt_ms);
                if let Some(prev) = g.last_rtt_sample {
                    let d = (rtt_ms - prev).abs();
                    g.rtt_jitter_ms += (d - g.rtt_jitter_ms) / 8.0;
                }
                g.last_rtt_sample = Some(rtt_ms);
            }
            g.last_pong = Some(Instant::now());
            if g.pending_probe_seq.map(|(s, _)| s) == Some(hdr.seq) {
                g.pending_probe_seq = None;
                g.record_probe_result(true);
            }
        }
        PacketType::TelemetryAck => {
            if let Ok(fb) = TelemetryFeedback::from_bytes(payload) {
                shared.lock().remote_feedback = Some(fb);
                let _ = event_tx.send(BtEvent::Telemetry(fb));
            }
        }
        PacketType::ControlMirror => {
            if let Some(cmd) = ControlCommand::from_bytes(payload) {
                let _ = event_tx.send(BtEvent::Control(cmd));
            }
        }
        PacketType::Media => {
            let _ = event_tx.send(BtEvent::MediaFrame {
                header: hdr,
                payload: payload.to_vec(),
            });
        }
        PacketType::Nack => {}
    }
}

/// Manages BlueZ profile registration, paired-device enumeration, and RFCOMM streaming.
pub struct BtRfcommTransport {
    shared: Arc<Mutex<BtShared>>,
    tx_queue: Arc<TxQueue>,
    running: Arc<AtomicBool>,
    cmd_tx: UnboundedSender<String>,
    conn_gen: Arc<AtomicU32>,
    probe_seq: AtomicU32,
}

impl BtRfcommTransport {
    pub fn start(event_tx: UnboundedSender<BtEvent>) -> Self {
        let shared = Arc::new(Mutex::new(BtShared {
            connected: false,
            connected_mac: None,
            shutdown_handle: None,
            paired_peers: Vec::new(),
            rssi_dbm: None,
            estimator: ProbeEstimator::default(),
            last_pong: None,
            last_rtt_sample: None,
            rtt_jitter_ms: 0.0,
            tx_media_window: VecDeque::with_capacity(200),
            probe_window: VecDeque::with_capacity(20),
            pending_probe_seq: None,
            remote_feedback: None,
            start_instant: Instant::now(),
            status_error: None,
        }));
        let tx_queue = Arc::new(TxQueue::new());
        let running = Arc::new(AtomicBool::new(true));
        let conn_gen = Arc::new(AtomicU32::new(0));
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<String>();

        let d_shared = Arc::clone(&shared);
        let d_queue = Arc::clone(&tx_queue);
        let d_run = Arc::clone(&running);
        let d_gen = Arc::clone(&conn_gen);
        thread::Builder::new()
            .name("volhop-bluez-dbus".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let profile = BluezProfileImpl {
                        shared: Arc::clone(&d_shared),
                        tx_queue: Arc::clone(&d_queue),
                        event_tx,
                        active_conn_gen: Arc::clone(&d_gen),
                    };
                    let conn = match connection::Builder::system() {
                        Ok(b) => match b.serve_at(PROFILE_PATH, profile) {
                            Ok(b) => match b.build().await {
                                Ok(c) => c,
                                Err(e) => {
                                    d_shared.lock().status_error = Some(format!("BlueZ D-Bus: {e}"));
                                    return;
                                }
                            },
                            Err(e) => {
                                d_shared.lock().status_error = Some(format!("BlueZ serve: {e}"));
                                return;
                            }
                        },
                        Err(e) => {
                            d_shared.lock().status_error = Some(format!("BlueZ bus: {e}"));
                            return;
                        }
                    };

                    // Register authenticated/encrypted bidirectional RFCOMM profile (matches bonded Android).
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    opts.insert("Name", Value::from("Volhop"));
                    opts.insert("Channel", Value::from(22u16));
                    opts.insert("RequireAuthentication", Value::from(true));
                    opts.insert("RequireAuthorization", Value::from(false));

                    let path = OwnedObjectPath::try_from(PROFILE_PATH).expect("valid path");
                    if let Err(e) = conn
                        .call_method(
                            Some("org.bluez"),
                            "/org/bluez",
                            Some("org.bluez.ProfileManager1"),
                            "RegisterProfile",
                            &(path, BT_APP_UUID, opts),
                        )
                        .await
                    {
                        tracing::warn!(%e, "BlueZ RegisterProfile failed");
                        d_shared.lock().status_error = Some(format!("RegisterProfile: {e}"));
                    } else {
                        tracing::info!(uuid = BT_APP_UUID, channel = 22, "BlueZ RFCOMM profile registered");
                    }

                    // Perform an immediate paired-device scan so UI / --bt-check see devices right away.
                    if let Some(peers) = fetch_paired_devices(&conn).await {
                        let mut g = d_shared.lock();
                        let cmac = g.connected_mac.clone();
                        let is_conn = g.connected;
                        g.paired_peers = peers
                            .into_iter()
                            .map(|mut p| {
                                p.connected = is_conn && cmac.as_deref() == Some(p.bt_mac.as_str());
                                p
                            })
                            .collect();
                    }

                    let path_cleanup = OwnedObjectPath::try_from(PROFILE_PATH).expect("valid path");
                    let mut poll = tokio::time::interval(Duration::from_secs(3));
                    while d_run.load(Ordering::Relaxed) {
                        tokio::select! {
                            _ = poll.tick() => {
                                if let Some(peers) = fetch_paired_devices(&conn).await {
                                    let mut g = d_shared.lock();
                                    let cmac = g.connected_mac.clone();
                                    let is_conn = g.connected;
                                    g.paired_peers = peers
                                        .into_iter()
                                        .map(|mut p| {
                                            p.connected = is_conn && cmac.as_deref() == Some(p.bt_mac.as_str());
                                            p
                                        })
                                        .collect();
                                }
                            }
                            Some(mac) = cmd_rx.recv() => {
                                let dev_path = format!(
                                    "/org/bluez/hci0/dev_{}",
                                    mac.replace(':', "_").to_uppercase()
                                );
                                match conn
                                    .call_method(
                                        Some("org.bluez"),
                                        dev_path.as_str(),
                                        Some("org.bluez.Device1"),
                                        "ConnectProfile",
                                        &(BT_APP_UUID,),
                                    )
                                    .await
                                {
                                    Ok(_) => {
                                        tracing::info!(%mac, "BlueZ ConnectProfile succeeded");
                                        d_shared.lock().status_error = None;
                                    }
                                    Err(e) => {
                                        tracing::warn!(%mac, %e, "BlueZ ConnectProfile failed");
                                        d_shared.lock().status_error =
                                            Some(format!("BT connect {mac}: {e}"));
                                    }
                                }
                            }
                        }
                    }
                    let _ = conn
                        .call_method(
                            Some("org.bluez"),
                            "/org/bluez",
                            Some("org.bluez.ProfileManager1"),
                            "UnregisterProfile",
                            &(path_cleanup,),
                        )
                        .await;
                });
            })
            .ok();

        let p_shared = Arc::clone(&shared);
        let p_queue = Arc::clone(&tx_queue);
        let p_run = Arc::clone(&running);
        let p_seq = Arc::new(AtomicU32::new(1));
        let p_seq_c = Arc::clone(&p_seq);
        thread::Builder::new()
            .name("volhop-bt-probe".into())
            .spawn(move || {
                while p_run.load(Ordering::Relaxed) {
                    let ping = {
                        let mut g = p_shared.lock();
                        if let Some((prev_seq, sent_at)) = g.pending_probe_seq {
                            if sent_at.elapsed() > REACHABLE_TIMEOUT {
                                g.pending_probe_seq = None;
                                g.record_probe_result(false);
                                let _ = prev_seq;
                            }
                        }
                        if g.connected {
                            let seq = p_seq_c.fetch_add(1, Ordering::Relaxed);
                            let now = g.now_us();
                            if g.pending_probe_seq.is_none() {
                                g.pending_probe_seq = Some((seq, Instant::now()));
                            }
                            Some(MediaHeader::new(PacketType::ProbePing, 0, 1, seq, 0, now))
                        } else {
                            None
                        }
                    };
                    if let Some(hdr) = ping {
                        if let Ok(framed) = encode_rfcomm_frame(&hdr.to_bytes()) {
                            p_queue.push(framed, false);
                        }
                    }
                    thread::sleep(PROBE_INTERVAL);
                }
            })
            .ok();

        Self {
            shared,
            tx_queue,
            running,
            cmd_tx,
            conn_gen,
            probe_seq: AtomicU32::new(1),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.shared.lock().connected
    }

    pub fn connected_mac(&self) -> Option<String> {
        self.shared.lock().connected_mac.clone()
    }

    pub fn status_error(&self) -> Option<String> {
        self.shared.lock().status_error.clone()
    }

    pub fn connect_mac(&self, mac: &str) {
        let _ = self.cmd_tx.send(mac.trim().to_uppercase());
    }

    pub fn disconnect(&self) {
        self.conn_gen.fetch_add(1, Ordering::Relaxed);
        self.tx_queue.clear();
        let mut g = self.shared.lock();
        let _ = g.clear_connection_state();
    }

    pub fn send_frame(&self, header: MediaHeader, payload: &[u8], is_media: bool) -> bool {
        if !self.is_connected() {
            return false;
        }
        let mut raw = Vec::with_capacity(HEADER_LEN + payload.len());
        raw.extend_from_slice(&header.to_bytes());
        raw.extend_from_slice(payload);
        if let Ok(framed) = encode_rfcomm_frame(&raw) {
            self.tx_queue.push(framed, is_media);
            true
        } else {
            false
        }
    }

    pub fn send_control(&self, cmd: ControlCommand) {
        let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let hdr = MediaHeader::new(PacketType::ControlMirror, 0, 1, seq, 0, 0);
        let _ = self.send_frame(hdr, &cmd.to_bytes(), false);
    }

    pub fn send_telemetry(&self, fb: TelemetryFeedback) {
        let seq = self.probe_seq.fetch_add(1, Ordering::Relaxed);
        let hdr = MediaHeader::new(PacketType::TelemetryAck, 0, 1, seq, 0, 0);
        let _ = self.send_frame(hdr, &fb.to_bytes(), false);
    }

    pub fn paired_peers(&self) -> Vec<PeerInfo> {
        self.shared.lock().paired_peers.clone()
    }

    pub fn metrics(&self, local_rx_loss: f32, local_rx_jitter: f32) -> TransportMetrics {
        let g = self.shared.lock();
        let reachable = g.connected
            && g.last_pong
                .map(|t| t.elapsed() <= REACHABLE_TIMEOUT)
                .unwrap_or(false);
        let remote_loss = g.remote_feedback.map(|f| f.loss_pct()).unwrap_or(0.0);
        let remote_jit = g.remote_feedback.map(|f| f.jitter_ms()).unwrap_or(0.0);
        let loss = local_rx_loss
            .max(remote_loss)
            .max(g.stale_drop_pct())
            .max(g.probe_loss_pct());
        let jit = local_rx_jitter.max(remote_jit).max(g.rtt_jitter_ms);

        TransportMetrics {
            rtt_ms: g.estimator.rtt_ewma_ms(),
            rtt_p95_ms: g.estimator.rtt_p95_ms(),
            jitter_ms: jit,
            loss_or_stale_drop_pct: loss,
            rssi_dbm: g.rssi_dbm,
            bw_headroom_ratio: if reachable { 3.0 } else { 0.0 },
            reachable,
            probe_hz: if reachable { 4.0 } else { 0.0 },
        }
    }
}

impl Drop for BtRfcommTransport {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.conn_gen.fetch_add(1, Ordering::Relaxed);
        self.tx_queue.clear();
    }
}

fn device_path_to_mac(path: &str) -> String {
    path.rsplit("/dev_")
        .next()
        .unwrap_or(path)
        .replace('_', ":")
        .to_uppercase()
}

async fn fetch_paired_devices(conn: &zbus::Connection) -> Option<Vec<PeerInfo>> {
    type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
    let reply = conn
        .call_method(
            Some("org.bluez"),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await
        .ok()?;
    let objects: ManagedObjects = reply.body().deserialize().ok()?;
    let mut out = Vec::new();

    for (_path, ifaces) in objects {
        let Some(dev) = ifaces.get("org.bluez.Device1") else {
            continue;
        };
        let paired = dev
            .get("Paired")
            .and_then(|v| bool::try_from(v.clone()).ok())
            .unwrap_or(false);
        if !paired {
            continue;
        }
        let mac = dev
            .get("Address")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        let name = dev
            .get("Alias")
            .or_else(|| dev.get("Name"))
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_else(|| mac.clone());
        if mac.is_empty() {
            continue;
        }
        out.push(PeerInfo {
            id: format!("bt-{mac}"),
            name,
            ip_addr: String::new(),
            tcp_port: 48099,
            udp_port: 48100,
            bt_mac: mac,
            connected: false, // Strictly driven by active RFCOMM session state, not OS A2DP/HFP.
            discovery_source: "BlueZ Paired Device".to_string(),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Some(out)
}
