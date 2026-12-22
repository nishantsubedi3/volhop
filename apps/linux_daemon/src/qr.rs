//! Real ISO/IEC 18004 QR code generation (`qrencode`) and scanning (`zbarcam` / `zbarimg`).

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

/// Generate a crisp ISO/IEC 18004 QR boolean matrix (`true` = dark module) using `qrencode`.
pub fn generate_qr_matrix(payload: &str) -> Result<Vec<Vec<bool>>, String> {
    let out = Command::new("qrencode")
        .args(["-t", "ASCII", "-m", "2", "-l", "M", "-o", "-", payload])
        .output()
        .map_err(|e| format!("qrencode not available: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "qrencode failed".to_string()
        } else {
            format!("qrencode failed: {err}")
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut matrix = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let bytes = line.as_bytes();
        let mut row = Vec::with_capacity(bytes.len() / 2);
        let mut i = 0;
        while i + 1 < bytes.len() {
            row.push(bytes[i] == b'#');
            i += 2;
        }
        if !row.is_empty() {
            matrix.push(row);
        }
    }
    if matrix.is_empty() {
        return Err("qrencode produced empty matrix".to_string());
    }
    Ok(matrix)
}

/// Find the first available V4L2 video capture device (`/dev/video0`, `/dev/video1`, ...).
pub fn find_webcam_device() -> Option<PathBuf> {
    let primary = PathBuf::from("/dev/video0");
    if primary.exists() {
        return Some(primary);
    }
    let entries = std::fs::read_dir("/dev").ok()?;
    let mut devs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("video"))
                .unwrap_or(false)
        })
        .collect();
    devs.sort();
    devs.into_iter().next()
}

/// Scan a single QR code from the laptop webcam via `zbarcam` until decoded or `cancel` is set.
pub fn scan_qr_from_webcam(cancel: Arc<AtomicBool>) -> Result<String, String> {
    let device = find_webcam_device().ok_or_else(|| "No webcam device found under /dev/video*".to_string())?;
    let dev_str = device.to_string_lossy().to_string();

    // Try with live preview window first; fall back to --nodisplay if display init fails quickly.
    match run_zbarcam(&dev_str, false, &cancel) {
        Ok(code) => Ok(code),
        Err(e) if !cancel.load(Ordering::Relaxed) && e.contains("exited before") => {
            run_zbarcam(&dev_str, true, &cancel)
        }
        Err(e) => Err(e),
    }
}

fn run_zbarcam(dev: &str, nodisplay: bool, cancel: &Arc<AtomicBool>) -> Result<String, String> {
    let mut cmd = Command::new("zbarcam");
    cmd.args([
        "--raw",
        "--oneshot",
        "--quiet",
        "--prescale=640x480",
        "-Sdisable",
        "-Sqrcode.enable",
    ]);
    if nodisplay {
        cmd.arg("--nodisplay");
    }
    cmd.arg(dev)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start zbarcam: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "zbarcam missing stdout".to_string())?;

    let (tx, rx) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("volhop-zbarcam-read".into())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let _ = tx.send(trimmed.to_string());
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Scan cancelled".to_string());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(decoded) => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(decoded);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    // Drain in case output arrived right before exit
                    if let Ok(decoded) = rx.try_recv() {
                        return Ok(decoded);
                    }
                    return Err(format!("zbarcam exited before decoding ({status})"));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = child.wait();
                return Err("zbarcam exited before decoding".to_string());
            }
        }
    }
}

/// Decode a QR code from an image file (`PNG`, `JPG`, `BMP`, `WebP`, etc.) via `zbarimg`.
pub fn scan_qr_from_image(path: &Path) -> Result<String, String> {
    let out = Command::new("zbarimg")
        .args(["--raw", "--quiet", "-Sdisable", "-Sqrcode.enable"])
        .arg(path)
        .output()
        .map_err(|e| format!("Failed to run zbarimg: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if let Some(first) = stdout.lines().find(|l| !l.trim().is_empty()) {
        return Ok(first.trim().to_string());
    }
    if !out.status.success() {
        return Err("No QR code found in image".to_string());
    }
    Err("No QR code found in image".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use volhop_proto::parse_pairing_uri;

    #[test]
    fn qrencode_and_zbarimg_roundtrip_pairing_uri() {
        let uri = "volhop://192.168.8.18:48099?udp=48100&v=1";
        let matrix = generate_qr_matrix(uri).expect("qrencode ASCII matrix must succeed");
        assert!(matrix.len() >= 25, "expected real QR matrix >= 25x25");
        assert_eq!(matrix.len(), matrix[0].len(), "QR matrix must be square");

        let tmp = std::env::temp_dir().join(format!("volhop_qr_test_{}.png", std::process::id()));
        let status = Command::new("qrencode")
            .args(["-o", tmp.to_str().unwrap(), "-m", "4", "-s", "8", "-l", "M", uri])
            .status()
            .expect("qrencode PNG must run");
        assert!(status.success(), "qrencode PNG failed");

        let decoded = scan_qr_from_image(&tmp);
        let _ = std::fs::remove_file(&tmp);

        let raw = decoded.expect("zbarimg must decode generated QR PNG");
        let ep = parse_pairing_uri(&raw).expect("decoded URI must parse");
        assert_eq!(ep.ip, "192.168.8.18");
        assert_eq!(ep.udp_port, 48100);
    }
}
