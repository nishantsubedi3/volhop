//! Controller owning the live `LiveUdpEngine` (UDP + BlueZ RFCOMM) and `PipeWireAudioBridge`.

use std::sync::Arc;

use volhop_net::{detect_local_ip, LiveUdpEngine, UDP_MEDIA_PORT};
use volhop_proto::{
    parse_pairing_uri, CodecTier, EngineSnapshot, PipeWireCaptureSource, StreamRole, SwitchMode,
    TransportKind,
};

use crate::pipewire_ctl::PipeWireAudioBridge;

pub struct AppController {
    live: Option<Arc<LiveUdpEngine>>,
    pw: PipeWireAudioBridge,
    cached_snapshot: EngineSnapshot,
    last_error: Option<String>,
}

impl Default for AppController {
    fn default() -> Self {
        Self::new()
    }
}

impl AppController {
    pub fn new() -> Self {
        let (live, last_error) = match LiveUdpEngine::start_default() {
            Ok(eng) => (Some(Arc::new(eng)), None),
            Err(err) => {
                tracing::error!(%err, "failed to bind UDP :48100");
                let fallback = LiveUdpEngine::bind("127.0.0.1:0", None).ok().map(Arc::new);
                (fallback, Some(format!("UDP :48100 bind failed: {err}")))
            }
        };

        let cached_snapshot = live
            .as_ref()
            .expect("UDP loopback fallback bind must succeed")
            .snapshot(0.0);

        Self {
            live,
            pw: PipeWireAudioBridge::new(),
            cached_snapshot,
            last_error,
        }
    }

    pub fn is_audio_running(&self) -> bool {
        self.pw.is_running()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn local_ip(&self) -> String {
        self.live
            .as_ref()
            .map(|e| e.local_ip())
            .unwrap_or_else(detect_local_ip)
    }

    pub fn start_audio(&mut self) {
        let Some(live) = self.live.as_ref().map(Arc::clone) else {
            return;
        };
        let snap = live.snapshot(0.0);
        match self.pw.start(
            live,
            snap.role,
            snap.pipewire.capture_source,
            snap.pipewire.virtual_mic_enabled,
        ) {
            Ok(()) => self.last_error = None,
            Err(err) => {
                tracing::error!(%err, "failed to start PipeWire audio bridge");
                self.last_error = Some(err);
            }
        }
        self.tick(0.0);
    }

    pub fn stop_audio(&mut self) {
        self.pw.stop();
        self.tick(0.0);
    }

    pub fn pps(&self) -> (u32, u32) {
        self.live.as_ref().map(|e| e.pps()).unwrap_or((0, 0))
    }

    pub fn connect_manual_ip(&mut self, ip: &str, port: u16) {
        let trimmed = ip.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(live) = &self.live {
            match live.connect_ip(trimmed, port) {
                Ok(()) => {
                    self.last_error = None;
                    if !self.pw.is_running() {
                        self.start_audio();
                    }
                }
                Err(err) => self.last_error = Some(err),
            }
        }
        self.tick(0.0);
    }

    pub fn connect_from_pairing_uri(&mut self, raw: &str) -> Result<String, String> {
        let ep = parse_pairing_uri(raw)
            .ok_or_else(|| "Invalid pairing QR / URI (expected volhop://<ip>:48099?udp=48100)".to_string())?;
        self.connect_manual_ip(&ep.ip, ep.udp_port);
        if let Some(err) = self.last_error.clone() {
            return Err(err);
        }
        if let Some(mac) = &ep.bt_mac {
            if let Some(live) = &self.live {
                live.connect_bt_mac(mac);
            }
        }
        Ok(format!("Connected to {}:{}", ep.ip, ep.udp_port))
    }

    pub fn disconnect_wifi(&mut self) {
        if let Some(live) = &self.live {
            live.disconnect_wifi();
        }
        self.tick(0.0);
    }

    pub fn disconnect_bt(&mut self) {
        if let Some(live) = &self.live {
            live.disconnect_bt();
        }
        self.tick(0.0);
    }

    #[allow(dead_code)]
    pub fn disconnect_peer(&mut self) {
        if let Some(live) = &self.live {
            live.disconnect();
        }
        self.tick(0.0);
    }

    pub fn toggle_peer(&mut self, peer_id: &str) {
        let target = self
            .cached_snapshot
            .peers
            .iter()
            .find(|p| p.id == peer_id)
            .map(|p| (p.ip_addr.clone(), p.udp_port, p.bt_mac.clone(), p.connected));
        if let Some((ip, port, bt_mac, was_connected)) = target {
            let is_bt_only = !bt_mac.is_empty() && bt_mac != "—" && ip.is_empty();
            if was_connected {
                if is_bt_only {
                    self.disconnect_bt();
                } else {
                    self.disconnect_wifi();
                }
            } else if is_bt_only {
                if let Some(live) = &self.live {
                    live.connect_bt_mac(&bt_mac);
                    self.last_error = None;
                    if !self.pw.is_running() {
                        self.start_audio();
                    }
                }
            } else {
                self.connect_manual_ip(&ip, if port == 0 { UDP_MEDIA_PORT } else { port });
            }
        }
        self.tick(0.0);
    }

    pub fn set_role(&mut self, role: StreamRole) {
        if let Some(live) = &self.live {
            live.set_role(role);
        }
        if self.pw.is_running() {
            self.start_audio();
        }
        self.tick(0.0);
    }

    pub fn set_switch_mode(&mut self, mode: SwitchMode) {
        if let Some(live) = &self.live {
            live.set_switch_mode(mode);
        }
        self.tick(0.0);
    }

    pub fn switch_transport(&mut self, target: TransportKind) {
        if let Some(live) = &self.live {
            match live.switch_transport(target) {
                Ok(()) => self.last_error = None,
                Err(err) => self.last_error = Some(err),
            }
        }
        self.tick(0.0);
    }

    pub fn set_codec_tier(&mut self, tier: CodecTier) {
        if let Some(live) = &self.live {
            live.set_codec_tier(tier);
        }
        self.tick(0.0);
    }

    pub fn set_volume(&mut self, volume: f32) {
        if let Some(live) = &self.live {
            live.set_volume(volume);
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        if let Some(live) = &self.live {
            live.set_muted(muted);
        }
        self.tick(0.0);
    }

    pub fn set_raw_output_pass(&mut self, enabled: bool) {
        if let Some(live) = &self.live {
            live.set_raw_output_pass(enabled);
        }
        self.tick(0.0);
    }

    pub fn set_pipewire_capture(&mut self, source: PipeWireCaptureSource) {
        if let Some(live) = &self.live {
            live.set_pipewire_capture(source);
        }
        if self.pw.is_running() {
            self.start_audio();
        }
        self.tick(0.0);
    }

    pub fn set_virtual_mic(&mut self, enabled: bool) {
        if let Some(live) = &self.live {
            live.set_virtual_mic(enabled);
        }
        if let Err(err) = self.pw.ensure_virtual_mic(enabled) {
            self.last_error = Some(err);
        }
        if self.pw.is_running() {
            self.start_audio();
        }
        self.tick(0.0);
    }

    pub fn snapshot(&self) -> &EngineSnapshot {
        &self.cached_snapshot
    }

    pub fn tick(&mut self, dt_s: f32) -> &EngineSnapshot {
        if let Some(live) = &self.live {
            self.cached_snapshot = live.snapshot(dt_s);
        }
        &self.cached_snapshot
    }
}
