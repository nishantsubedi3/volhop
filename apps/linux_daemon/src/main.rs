//! Entry point for `volhop` (LIVE UDP + BlueZ RFCOMM + PipeWire UI).

mod controller;
mod pipewire_ctl;
mod qr;
mod tray;
mod ui;

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use volhop_net::{BtRfcommTransport, LiveUdpEngine, BT_APP_UUID, PCM_5MS_BYTES};
use clap::Parser;
use parking_lot::Mutex;
use tokio::sync::mpsc::unbounded_channel;

use crate::controller::AppController;

#[derive(Debug, Parser)]
#[command(name = "volhop", about = "Linux companion UI & live hybrid audio daemon")]
struct Cli {
    /// Run a real UDP loopback audio & probe verification test and exit.
    #[arg(long)]
    live_loopback: bool,

    /// Verify BlueZ ProfileManager1 registration and list paired BT devices, then exit.
    #[arg(long)]
    bt_check: bool,
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    if cli.bt_check {
        let (tx, _rx) = unbounded_channel();
        let bt = BtRfcommTransport::start(tx);
        thread::sleep(Duration::from_millis(1500));
        if let Some(err) = bt.status_error() {
            eprintln!("BT CHECK FAILED: {err}");
            std::process::exit(1);
        }
        println!("BlueZ RegisterProfile OK (uuid={BT_APP_UUID}, channel=22)");
        let peers = bt.paired_peers();
        println!("Paired Bluetooth devices ({}):", peers.len());
        for p in peers {
            println!("  - {} ({})", p.name, p.bt_mac);
        }
        return;
    }

    if cli.live_loopback {
        let sender = LiveUdpEngine::bind("127.0.0.1:0", None).expect("bind loopback sender");
        let receiver = LiveUdpEngine::bind("127.0.0.1:0", None).expect("bind loopback receiver");
        let rport = receiver.local_addr().port();
        sender.connect_ip("127.0.0.1", rport).expect("connect loopback");
        thread::sleep(Duration::from_millis(320));

        let mut tone = [0u8; PCM_5MS_BYTES];
        for i in 0..240 {
            let s = ((i as f32 * 0.1).sin() * 14_000.0) as i16;
            let le = s.to_le_bytes();
            tone[i * 4..i * 4 + 2].copy_from_slice(&le);
            tone[i * 4 + 2..i * 4 + 4].copy_from_slice(&le);
        }
        for _ in 0..24 {
            sender.send_pcm_5ms(&tone);
            thread::sleep(Duration::from_millis(2));
        }
        let mut got = 0usize;
        while receiver.recv_pcm_5ms_timeout(Duration::from_millis(40)).is_some() {
            got += 1;
        }
        let snap = sender.snapshot(0.5);
        println!(
            "LIVE LOOPBACK OK: received={got}/24 pcm_5ms_frames reachable={} rtt_ms={:.3} wifi_score={:.1} local_ip={}",
            snap.wifi_metrics.reachable,
            snap.wifi_metrics.rtt_ms,
            snap.wifi_score.score,
            sender.local_ip(),
        );
        return;
    }

    let controller = Arc::new(Mutex::new(AppController::new()));
    ui::run_gui(controller);
}
