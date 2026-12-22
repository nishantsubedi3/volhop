//! Zero-dependency UDP broadcast LAN peer discovery (`:48101`).
//!
//! Peers broadcast a compact JSON beacon every 2 seconds on `255.255.255.255:48101`
//! and expire unseen entries after 10 seconds.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use volhop_proto::PeerInfo;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

pub const UDP_DISCOVERY_PORT: u16 = 48101;
const BEACON_INTERVAL: Duration = Duration::from_secs(2);
const PEER_TTL: Duration = Duration::from_secs(10);

/// JSON beacon broadcast on the LAN every 2 seconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryBeacon {
    pub app: String,
    pub v: u8,
    pub id: String,
    pub name: String,
    pub udp_port: u16,
    pub tcp_port: u16,
    pub role: String,
    pub bt_mac: String,
}

/// Best-effort local LAN IPv4 detection without emitting any packets.
pub fn detect_local_ip() -> String {
    for target in ["8.8.8.8:80", "192.168.1.1:80", "10.0.0.1:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(v4) = addr.ip() {
                        if !v4.is_loopback() && !v4.is_unspecified() {
                            return v4.to_string();
                        }
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

struct PeerEntry {
    info: PeerInfo,
    last_seen: Instant,
}

/// Background LAN discovery broadcaster and listener on UDP `:48101`.
pub struct LanDiscovery {
    running: Arc<AtomicBool>,
    peers: Arc<Mutex<HashMap<String, PeerEntry>>>,
    local_id: String,
    local_ip: String,
    thread: Option<JoinHandle<()>>,
}

impl LanDiscovery {
    pub fn start(local_id: String, device_name: String, udp_port: u16, role_label: String) -> Self {
        let local_ip = detect_local_ip();
        let running = Arc::new(AtomicBool::new(true));
        let peers = Arc::new(Mutex::new(HashMap::<String, PeerEntry>::new()));

        let run_flag = Arc::clone(&running);
        let peers_ref = Arc::clone(&peers);
        let id_clone = local_id.clone();

        let thread = thread::Builder::new()
            .name("volhop-lan-discovery".into())
            .spawn(move || {
                let bind_addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, UDP_DISCOVERY_PORT));
                let sock = match UdpSocket::bind(bind_addr)
                    .or_else(|_| UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))))
                {
                    Ok(s) => s,
                    Err(_) => return,
                };
                let _ = sock.set_broadcast(true);
                let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));

                let beacon = DiscoveryBeacon {
                    app: "volhop".into(),
                    v: 1,
                    id: id_clone.clone(),
                    name: device_name,
                    udp_port,
                    tcp_port: 48099,
                    role: role_label,
                    bt_mac: "00:00:00:00:00:00".into(),
                };
                let beacon_bytes = serde_json::to_vec(&beacon).unwrap_or_default();
                let bcast_addr = SocketAddr::from((Ipv4Addr::BROADCAST, UDP_DISCOVERY_PORT));
                let mut last_tx = Instant::now() - BEACON_INTERVAL;
                let mut buf = [0u8; 1024];

                while run_flag.load(Ordering::Relaxed) {
                    if last_tx.elapsed() >= BEACON_INTERVAL && !beacon_bytes.is_empty() {
                        let _ = sock.send_to(&beacon_bytes, bcast_addr);
                        last_tx = Instant::now();
                    }

                    if let Ok((n, src)) = sock.recv_from(&mut buf) {
                        if let Ok(msg) = serde_json::from_slice::<DiscoveryBeacon>(&buf[..n]) {
                            if msg.app == "volhop" && msg.v == 1 && msg.id != id_clone {
                                let info = PeerInfo {
                                    id: msg.id.clone(),
                                    name: msg.name,
                                    ip_addr: src.ip().to_string(),
                                    tcp_port: msg.tcp_port,
                                    udp_port: msg.udp_port,
                                    bt_mac: msg.bt_mac,
                                    connected: false,
                                    discovery_source: "LAN UDP Beacon (:48101)".into(),
                                };
                                peers_ref.lock().insert(
                                    msg.id,
                                    PeerEntry {
                                        info,
                                        last_seen: Instant::now(),
                                    },
                                );
                            }
                        }
                    }

                    peers_ref
                        .lock()
                        .retain(|_, entry| entry.last_seen.elapsed() <= PEER_TTL);
                }
            })
            .ok();

        Self {
            running,
            peers,
            local_id,
            local_ip,
            thread,
        }
    }

    pub fn local_id(&self) -> &str {
        &self.local_id
    }

    pub fn local_ip(&self) -> &str {
        &self.local_ip
    }

    pub fn peers(&self, connected_ip: Option<&str>) -> Vec<PeerInfo> {
        let map = self.peers.lock();
        let mut out: Vec<PeerInfo> = map
            .values()
            .map(|entry| {
                let mut info = entry.info.clone();
                if let Some(ip) = connected_ip {
                    info.connected = info.ip_addr == ip;
                }
                info
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LanDiscovery {
    fn drop(&mut self) {
        self.stop();
    }
}
