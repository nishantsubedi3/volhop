//! Real PipeWire virtual sink/source manager and `pw-cat` PCM audio bridge.
//!
//! - Uses `pactl load-module module-null-sink` to create `volhop_out` (virtual speaker)
//!   and `volhop_mic` (virtual microphone source), unloading them cleanly on stop/Drop.
//! - In `VirtualSinkOut` mode, automatically switches the default sink to `volhop_out`
//!   and moves active app sink-inputs off the laptop speakers, restoring them cleanly on stop/Drop.
//! - Uses `pw-cat --record/--playback --raw --format s16 --rate 48000 --channels 2 --latency 5ms`
//!   to stream exact 960-byte 5 ms stereo frames into/out of [`LiveUdpEngine`].

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use volhop_net::{LiveUdpEngine, PCM_5MS_BYTES};
use volhop_proto::{PipeWireCaptureSource, StreamRole};

pub const VIRTUAL_SINK_NAME: &str = "volhop_out";
pub const VIRTUAL_MIC_NAME: &str = "volhop_mic";
const PLAYBACK_NODE_NAME: &str = "volhop_playback";

pub struct PipeWireAudioBridge {
    running: Arc<AtomicBool>,
    capture_child: Option<Child>,
    playback_child: Option<Child>,
    capture_thread: Option<JoinHandle<()>>,
    playback_thread: Option<JoinHandle<()>>,
    sink_module_id: Option<String>,
    mic_module_id: Option<String>,
    previous_default_sink: Option<String>,
}

impl Default for PipeWireAudioBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeWireAudioBridge {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            capture_child: None,
            playback_child: None,
            capture_thread: None,
            playback_thread: None,
            sink_module_id: None,
            mic_module_id: None,
            previous_default_sink: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn ensure_virtual_sink(&mut self) -> Result<(), String> {
        if self.sink_module_id.is_some() {
            return Ok(());
        }
        let id = load_null_sink(&[
            "load-module",
            "module-null-sink",
            "sink_name=volhop_out",
            "sink_properties=device.description=Volhop_Virtual_Speaker",
            "rate=48000",
            "channels=2",
        ])?;
        tracing::info!(module_id = %id, node = VIRTUAL_SINK_NAME, "created PipeWire virtual speaker");
        self.sink_module_id = Some(id);
        Ok(())
    }

    pub fn ensure_virtual_mic(&mut self, enabled: bool) -> Result<(), String> {
        if enabled && self.mic_module_id.is_none() {
            let id = load_null_sink(&[
                "load-module",
                "module-null-sink",
                "media.class=Audio/Source/Virtual",
                "sink_name=volhop_mic",
                "sink_properties=device.description=Volhop_Virtual_Mic",
                "channel_map=front-left,front-right",
                "rate=48000",
                "channels=2",
            ])?;
            tracing::info!(module_id = %id, node = VIRTUAL_MIC_NAME, "created PipeWire virtual mic");
            self.mic_module_id = Some(id);
        } else if !enabled {
            if let Some(id) = self.mic_module_id.take() {
                unload_module(&id);
            }
        }
        Ok(())
    }

    /// Start real `pw-cat` capture and/or playback pipelines bound to `live_engine`.
    pub fn start(
        &mut self,
        live_engine: Arc<LiveUdpEngine>,
        role: StreamRole,
        capture_source: PipeWireCaptureSource,
        virtual_mic: bool,
    ) -> Result<(), String> {
        self.stop();

        if matches!(role, StreamRole::Server | StreamRole::FullDuplex)
            && capture_source == PipeWireCaptureSource::VirtualSinkOut
        {
            if let Some(current) = get_default_sink() {
                if current != VIRTUAL_SINK_NAME {
                    self.previous_default_sink = Some(current);
                }
            }
            match self.ensure_virtual_sink() {
                Ok(()) => {
                    set_default_sink(VIRTUAL_SINK_NAME);
                    move_all_sink_inputs(VIRTUAL_SINK_NAME, PLAYBACK_NODE_NAME);
                    tracing::info!(
                        sink = VIRTUAL_SINK_NAME,
                        "routed system audio exclusively to virtual speaker"
                    );
                }
                Err(err) => {
                    tracing::warn!(%err, "failed to create virtual sink; falling back to default monitor");
                    self.previous_default_sink = None;
                }
            }
        }

        if matches!(role, StreamRole::Receiver | StreamRole::FullDuplex) {
            if let Err(err) = self.ensure_virtual_mic(virtual_mic) {
                tracing::warn!(%err, "failed to toggle virtual mic");
            }
        }

        self.running.store(true, Ordering::Relaxed);

        // TX: PipeWire capture -> UDP :48100 / BT RFCOMM
        if matches!(role, StreamRole::Server | StreamRole::FullDuplex) {
            let mut cmd = Command::new("pw-cat");
            cmd.args([
                "--record",
                "--raw",
                "--format",
                "s16",
                "--rate",
                "48000",
                "--channels",
                "2",
                "--latency",
                "10ms",
                "-P",
                "{ stream.capture.sink=true node.name=\"volhop_capture\" }",
            ]);
            if capture_source == PipeWireCaptureSource::VirtualSinkOut
                && self.sink_module_id.is_some()
            {
                cmd.args(["--target", VIRTUAL_SINK_NAME]);
            }
            cmd.arg("-")
                .stdout(Stdio::piped())
                .stderr(Stdio::null());

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("failed to spawn pw-cat --record: {e}"))?;
            let mut stdout = child
                .stdout
                .take()
                .ok_or_else(|| "pw-cat --record missing stdout".to_string())?;
            let run = Arc::clone(&self.running);
            let eng = Arc::clone(&live_engine);

            let th = thread::Builder::new()
                .name("volhop-pw-capture".into())
                .spawn(move || {
                    let mut buf = [0u8; PCM_5MS_BYTES];
                    while run.load(Ordering::Relaxed) {
                        if stdout.read_exact(&mut buf).is_err() {
                            break;
                        }
                        eng.send_pcm_5ms(&buf);
                    }
                })
                .map_err(|e| e.to_string())?;

            self.capture_child = Some(child);
            self.capture_thread = Some(th);
            tracing::info!(source = capture_source.node_name(), "PipeWire capture started");
        }

        // RX: UDP :48100 / BT RFCOMM -> PipeWire playback
        if matches!(role, StreamRole::Receiver | StreamRole::FullDuplex) {
            let mut cmd = Command::new("pw-cat");
            cmd.args([
                "--playback",
                "--raw",
                "--format",
                "s16",
                "--rate",
                "48000",
                "--channels",
                "2",
                "--latency",
                "20ms",
                "-P",
                "{ node.name=\"volhop_playback\" }",
            ]);
            if virtual_mic && self.mic_module_id.is_some() {
                cmd.args(["--target", VIRTUAL_MIC_NAME]);
            } else if let Some(hw) = &self.previous_default_sink {
                // Keep Android -> Linux playback on real speakers to avoid feedback loop.
                cmd.args(["--target", hw]);
            }
            cmd.arg("-")
                .stdin(Stdio::piped())
                .stderr(Stdio::null());

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("failed to spawn pw-cat --playback: {e}"))?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "pw-cat --playback missing stdin".to_string())?;
            let run = Arc::clone(&self.running);
            let eng = Arc::clone(&live_engine);

            let th = thread::Builder::new()
                .name("volhop-pw-playback".into())
                .spawn(move || {
                    while run.load(Ordering::Relaxed) {
                        if let Some(frame) = eng.recv_pcm_5ms_timeout(Duration::from_millis(50)) {
                            if stdin.write_all(&frame).is_err() {
                                break;
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?;

            self.playback_child = Some(child);
            self.playback_thread = Some(th);
            tracing::info!(virtual_mic, "PipeWire playback started");
        }

        Ok(())
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(mut c) = self.capture_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = self.playback_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(h) = self.capture_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.playback_thread.take() {
            let _ = h.join();
        }
        // Restore original default sink & move apps back BEFORE unloading virtual sink.
        if let Some(orig) = self.previous_default_sink.take() {
            set_default_sink(&orig);
            move_all_sink_inputs(&orig, "");
            tracing::info!(sink = %orig, "restored original PipeWire default sink");
        }
        if let Some(id) = self.sink_module_id.take() {
            unload_module(&id);
        }
        if let Some(id) = self.mic_module_id.take() {
            unload_module(&id);
        }
    }

    pub fn summary_line(source: PipeWireCaptureSource, virtual_mic: bool, active: bool) -> String {
        format!(
            "PipeWire [{}] capture={} | virtual_mic={} ({})",
            if active { "STREAMING" } else { "IDLE" },
            source.node_name(),
            if virtual_mic { "ON" } else { "OFF" },
            VIRTUAL_MIC_NAME
        )
    }
}

impl Drop for PipeWireAudioBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn get_default_sink() -> Option<String> {
    let out = Command::new("pactl").arg("get-default-sink").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if name.is_empty() { None } else { Some(name) }
}

fn set_default_sink(name: &str) {
    let _ = Command::new("pactl")
        .args(["set-default-sink", name])
        .status();
}

/// Extract sink-input IDs from `pactl list sink-inputs`, skipping any block containing `skip_substr`.
pub fn parse_sink_input_ids(pactl_output: &str, skip_substr: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut current_id: Option<String> = None;
    let mut skip_current = false;

    for line in pactl_output.lines() {
        if let Some(rest) = line.strip_prefix("Sink Input #") {
            if let Some(id) = current_id.take() {
                if !skip_current {
                    ids.push(id);
                }
            }
            current_id = Some(rest.trim().to_string());
            skip_current = false;
        } else if !skip_substr.is_empty() && line.contains(skip_substr) {
            skip_current = true;
        }
    }
    if let Some(id) = current_id {
        if !skip_current {
            ids.push(id);
        }
    }
    ids
}

fn move_all_sink_inputs(target_sink: &str, skip_substr: &str) {
    let Ok(out) = Command::new("pactl").args(["list", "sink-inputs"]).output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for id in parse_sink_input_ids(&text, skip_substr) {
        let _ = Command::new("pactl")
            .args(["move-sink-input", &id, target_sink])
            .status();
    }
}

fn load_null_sink(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pactl")
        .args(args)
        .output()
        .map_err(|e| format!("pactl failed: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn unload_module(id: &str) {
    let _ = Command::new("pactl")
        .args(["unload-module", id])
        .status();
    tracing::info!(module_id = %id, "unloaded PipeWire null-sink module");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sink_inputs_and_skips_own_playback() {
        let sample = "\
Sink Input #1397
\tDriver: PipeWire
\tProperties:
\t\tnode.name = \"firefox\"
Sink Input #1402
\tDriver: PipeWire
\tProperties:
\t\tnode.name = \"volhop_playback\"
Sink Input #1410
\tDriver: PipeWire
\tProperties:
\t\tnode.name = \"spotify\"
";
        let ids = parse_sink_input_ids(sample, PLAYBACK_NODE_NAME);
        assert_eq!(ids, vec!["1397", "1410"]);

        let all = parse_sink_input_ids(sample, "");
        assert_eq!(all, vec!["1397", "1402", "1410"]);
    }
}
