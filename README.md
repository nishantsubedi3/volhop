<p align="center">
  <img src="assets/logo.svg" alt="Volhop logo" width="120" height="120" />
</p>

<h1 align="center">Volhop</h1>

<p align="center">
  <strong>Bidirectional hybrid Wi-Fi + Classic Bluetooth low-latency local audio bridge between Linux and Android.</strong>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-34d399?style=flat-square" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/Rust-2021-f97316?style=flat-square&logo=rust&logoColor=white" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/Android-API%2029%2B-3ddc84?style=flat-square&logo=android&logoColor=white" alt="Android API 29+" />
  <img src="https://img.shields.io/badge/Linux-PipeWire%20%26%20BlueZ-38bdf8?style=flat-square&logo=linux&logoColor=white" alt="Linux PipeWire & BlueZ" />
  <img src="https://img.shields.io/badge/protocol-v1-a78bfa?style=flat-square" alt="Wire Protocol v1" />
</p>

<p align="center">
  <a href="#features">Features</a> •
  <a href="#how-it-works">How It Works</a> •
  <a href="#requirements">Requirements</a> •
  <a href="#installation">Installation</a> •
  <a href="#quick-start">Quick Start</a> •
  <a href="#troubleshooting">Troubleshooting</a> •
  <a href="#documentation">Documentation</a> •
  <a href="#contributing">Contributing</a> •
  <a href="#license">License</a>
</p>

---

**Volhop** streams desktop and mobile audio locally between Linux and Android with no cloud relays, accounts, or internet connection required. It keeps both **Wi-Fi UDP** and **Classic Bluetooth RFCOMM** active side by side, measures link quality in real time, and smoothly recommends—or automatically switches to—the healthier transport without dropping your session.

## Features

- **Bidirectional Streaming** — Run **Linux → Android** (use your phone as a wireless speaker), **Android → Linux** (route phone audio to PC speakers or a virtual microphone), or **Full-Duplex** simultaneously.
- **Hybrid Dual Transport** — Runs **Wi-Fi UDP (`:48100`)** and **Classic Bluetooth RFCOMM (BlueZ channel 22)** concurrently with 4 Hz probing, 0–100 health scoring, and anti-flapping hysteresis switching.
- **3-Layer Wi-Fi Drop & Burst Protection** — MTU-safe 10 ms stereo IMA-ADPCM + piggyback FEC (`988 B < 1200 B`), a 64-packet selective `Nack` retransmission cache, and adaptive jitter buffering (`20–180 ms`).
- **Exclusive Linux Virtual Speaker** — Creates a PipeWire null sink (`volhop_out`) and routes desktop audio exclusively to your phone so laptop speakers stay silent; restores your original default sink when stopped.
- **Optional Virtual Microphone (`volhop_mic`)** — Exposes incoming Android audio as a PipeWire microphone source for calls, streaming, or recording.
- **Raw Output Pass** — Toggle bit-exact uncompressed 5 ms stereo `s16le` PCM (`48 kHz`, `960 B` frames, `1.536 Mbps`) over Wi-Fi, bypassing DSP and compression.
- **QR Pairing & In-App Scanning** — Generate ISO/IEC 18004 QR codes and scan directly inside both apps (webcam or image file via `zbar` on Linux, Camera2 + ZXing on Android).
- **Independent Disconnect & Auto-Failover** — Disconnect Wi-Fi or Bluetooth independently without breaking the other link; Volhop automatically promotes the surviving transport.
- **100% Local & Private** — Automatic LAN discovery over UDP broadcast (`:48101`), zero external servers, zero telemetry.

## How It Works

Volhop pairs a **Rust + PipeWire + BlueZ + GTK4/Libadwaita** desktop app with a **Kotlin + Jetpack Compose + AudioTrack / AudioPlaybackCapture** Android app over a shared 16-byte binary wire protocol (`v1`).

```mermaid
flowchart LR
  subgraph Linux["Linux (PipeWire + BlueZ)"]
    L_AUDIO["volhop_out / volhop_mic<br/>(PipeWire 48 kHz s16le)"]
    L_DSP["volhop_dsp + AdaptiveJitterBuffer<br/>(IMA-ADPCM / FEC / Raw PCM)"]
    L_AUDIO <-->|"960 B / 5 ms PCM"| L_DSP
  end

  subgraph Android["Android (Jetpack Compose)"]
    A_DSP["LiveAudioEngine + AdpcmCodec<br/>(TreeMap Buffer + Reversed PLC)"]
    A_AUDIO["AudioTrack / AudioPlaybackCapture<br/>(MediaProjection + Foreground Service)"]
    A_DSP <-->|"960 B / 5 ms PCM"| A_AUDIO
  end

  L_DSP <-->|"Wi-Fi UDP :48100 (DSCP EF, NACK)"| A_DSP
  L_DSP <-->|"BT RFCOMM ch 22 (20 ms ADPCM)"| A_DSP
  L_DSP <-.->|"4 Hz Probes + 16 B TelemetryFeedback"| A_DSP
```

### Technical Specs at a Glance

| Spec | Value |
| :--- | :--- |
| **Audio Format** | `48 kHz`, stereo, `s16le` (`960 B` per `5 ms` frame) |
| **Default Codec** | Zero-lookahead stereo IMA-ADPCM (`10 ms` Wi-Fi + piggyback FEC `988 B`, `20 ms` BT `965 B`) |
| **Raw Output Pass** | Bit-exact uncompressed `5 ms` PCM over Wi-Fi (`1.536 Mbps`) |
| **Wi-Fi Ports** | `48100/udp` (media, probes, NACK, control) • `48101/udp` (LAN discovery) |
| **Bluetooth Profile** | Classic RFCOMM, BlueZ channel `22`, UUID `b7a05001-7e5c-4b9a-9f11-8c3e12a40001` |
| **Wire Header** | Fixed `16 B` big-endian `MediaHeader` (Protocol `v1`) |
| **Pairing URI** | `volhop://pair?ip=<ip>&udp=48100&tcp=48099&mac=<mac>&name=<peer>` |

<details>
<summary><strong>Scoring & Hysteresis Switch Logic</strong></summary>

Both transports are probed every **250 ms (`4 Hz`)** with `ProbePing` / `ProbePong` frames and 16-byte `TelemetryFeedback` packets carrying receiver-measured packet loss, jitter, underruns, and buffer fill.

Each transport receives a **0–100 composite score**:

| Metric | Weight | Full Score → Zero |
| :--- | :---: | :--- |
| **Effective RTT** (`0.6 × rtt + 0.4 × p95`) | `30%` | `10 ms` → `>= 150 ms` |
| **Jitter** | `25%` | `2 ms` → `>= 40 ms` |
| **Packet Loss / Stale-Drop** | `25%` | `0%` → `>= 8%` |
| **RSSI** *(redistributed `÷ 0.90` if unavailable)* | `10%` | `-50 dBm` → `<= -90 dBm` |
| **Bandwidth Headroom** | `10%` | `>= 4×` tier → `<= 1×` tier |

Hard disqualification gates (`unreachable`, `loss > 10%`, `RTT > 200 ms`, or `p95 > 400 ms`) force the score to `0`. To prevent flapping, routine switches require a **`+15.0` pt advantage sustained for `4.0 s`**; emergency switches trigger after **`1.5 s`** with a **`200 ms` dual-cast overlap**, followed by a **`15.0 s` cooldown**.

</details>

## Requirements

| Platform | Runtime | Building from Source |
| :--- | :--- | :--- |
| **Linux** (`x86_64`) | PipeWire + `pipewire-pulse`, BlueZ, GTK4 ≥ 4.14, Libadwaita ≥ 1.5, `opus`, `qrencode`, `zbar`, `hicolor-icon-theme` | Rust toolchain (`2021` edition), `pkg-config`, `librsvg`, dev headers for GTK4 / Libadwaita / Opus |
| **Android** (`arm64-v8a`, `x86_64`) | Android 10 (**API 29**) minimum, targeting Android 15 (**API 35**) | JDK 17, Gradle **8.13**, Android SDK 35 (or Android Studio) |

## Installation

### Arch Linux (`PKGBUILD`)

Build and install the native `pacman` package from [`packaging/arch/PKGBUILD`](packaging/arch/PKGBUILD):

```bash
cargo fetch
cd packaging/arch
makepkg -si
```

Launch **Volhop** from your application menu or run `volhop` in a terminal.

### Linux from Source

Install the required system libraries for your distribution:

```bash
# Arch Linux
sudo pacman -S gtk4 libadwaita opus pipewire pipewire-pulse qrencode zbar bluez hicolor-icon-theme rust pkgconf librsvg

# Debian / Ubuntu
sudo apt install libgtk-4-dev libadwaita-1-dev libopus-dev pipewire pipewire-pulse qrencode zbar-tools bluez pkg-config librsvg2-bin

# Fedora
sudo dnf install gtk4-devel libadwaita-devel opus-devel pipewire pipewire-pulseaudio qrencode zbar bluez pkgconf-pkg-config librsvg2-tools
```

Then build and run:

```bash
cargo build --release -p volhop
./target/release/volhop
```

### Android APK

Open `apps/android/` in **Android Studio**, or build and install from the command line:

```bash
gradle -p apps/android :app:assembleDebug
adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
```

> [!NOTE]
> `apps/android/` uses Android Gradle Plugin `8.11.1`, which requires **Gradle 8.13** (configured in [`apps/android/gradle/wrapper/gradle-wrapper.properties`](apps/android/gradle/wrapper/gradle-wrapper.properties)). System Gradle 9.x is not compatible.

On first launch, open the **Permissions & Service** sheet on Android to grant `BLUETOOTH_CONNECT`, `POST_NOTIFICATIONS`, and exempt **Volhop** from battery optimization so background audio stays uninterrupted.

## Quick Start

### 1. Pair & Connect

Keep your Linux PC and Android phone on the same Wi-Fi network (and/or paired in OS Bluetooth settings).

- **LAN Auto-Discovery:** Open Volhop on both devices. Peers broadcast UDP beacons on `:48101` every 2 seconds and appear automatically.
- **QR Code Pairing:** Open the **QR icon** on either device to display a `volhop://...` code, then click **Scan QR** on the other (webcam/file via `zbar` on Linux, Camera2 + ZXing on Android). Manual URI paste is also supported.
- **Bluetooth RFCOMM:** Pair and trust your phone in BlueZ (`bluetoothctl`) first, then connect Bluetooth inside Volhop.

### 2. Choose Audio Direction

#### Linux → Android *(Phone as Wireless Speaker)*
1. On **Linux**, select **`SERVER`** and click **Start Audio**.
   - By default, **Capture Source** is `Virtual Speaker (volhop_out — Phone Only)`, routing desktop audio exclusively to your phone so laptop speakers stay silent.
   - Choose `Default Sink Monitor` if you want playback on both devices simultaneously.
   - Stopping audio automatically restores your original PipeWire default sink.
2. On **Android**, select **`RECEIVER`** and tap **Start Audio**.

#### Android → Linux *(Phone Audio to PC)*
1. On **Android**, select **`SERVER`**, tap **Start Audio**, and approve the **MediaProjection** screen/audio capture prompt.
2. On **Linux**, select **`RECEIVER`** and click **Start Audio**.
   - Enable the **`volhop_mic` Virtual Mic** toggle to expose phone audio as a PipeWire microphone input.

> [!IMPORTANT]
> Android's `AudioPlaybackCapture` API respects app opt-out flags (`ALLOW_CAPTURE_BY_NONE`). DRM-protected streaming apps cannot be captured by third-party apps on Android and will output silence.

#### Full-Duplex
Select **`FULL-DUPLEX`** on both devices to stream audio in both directions simultaneously.

### 3. Switching, Failover & Audio Quality

- **Mode Chips:** Choose `Recommend Only`, `Auto-Switch`, `Lock Wi-Fi`, or `Lock BT` in the recommendation banner.
- **Independent Disconnect:** Disconnect Wi-Fi or Bluetooth without affecting the other link. If you disconnect the active transport while the other is reachable, Volhop automatically promotes the surviving transport.
- **Raw Output Pass:** Toggle **Raw Output Pass (Bit-Exact PCM / Bypass DSP)** to send uncompressed `5 ms` stereo `s16le` PCM over Wi-Fi (Classic BT remains on `20 ms` IMA-ADPCM due to bandwidth limits).

<details>
<summary><strong>Developer Tests & CLI Diagnostics</strong></summary>

```bash
# Run the full Rust workspace unit test suite
cargo test --workspace

# Verify real UDP loopback PCM audio & RTT probing
./target/debug/volhop --live-loopback

# Verify BlueZ ProfileManager1 registration and list paired devices
./target/debug/volhop --bt-check
```

</details>

## Troubleshooting

| Symptom | Fix |
| :--- | :--- |
| **Wi-Fi RTT spikes or periodic micro-stutters** | Disable Wi-Fi power saving on Linux: `sudo iw dev wlan0 set power_save off` (replace `wlan0` with your interface name). |
| **Peers do not auto-discover on LAN** | Allow UDP ports `48100` and `48101` through your firewall (e.g., `sudo ufw allow 48100/udp && sudo ufw allow 48101/udp`). Ensure AP/client isolation is disabled on your router. |
| **Bluetooth fails with `br-connection-unknown`** | Pair and trust the phone in BlueZ first (`bluetoothctl devices`), enable Bluetooth on both devices, and keep Volhop open on Android so RFCOMM channel `22` is listening. |
| **Android stops audio when the screen turns off** | Grant `POST_NOTIFICATIONS` and disable battery optimization for **Volhop** (especially on HyperOS/MIUI, One UI, and ColorOS). |
| **Laptop speakers still play in Server mode** | Confirm Capture Source is `Virtual Speaker (volhop_out — Phone Only)` instead of `Default Sink Monitor`. |
| **QR webcam scanner will not open on Linux** | Ensure `/dev/video0` exists and `zbar` is installed; alternatively, scan a saved image file or paste the `volhop://...` URI. |

<details>
<summary><strong>Repository Structure</strong></summary>

```text
.
├── Cargo.toml                  # Rust workspace root (version 0.1.0)
├── assets/logo.svg             # Master vector logo (512×512)
├── crates/
│   ├── proto/                  # 16 B MediaHeader, TelemetryFeedback, ControlCommand, NACK, URI parser
│   ├── dsp/                    # SPSC ring buffer, IMA-ADPCM, Opus FFI, jitter buffer, PI drift resampler
│   ├── net/                    # Hybrid Wi-Fi UDP :48100, BlueZ RFCOMM, discovery :48101, scorer, hysteresis
│   └── core_ffi/               # C ABI bindings (include/audio_core.h)
├── apps/
│   ├── linux_daemon/           # GTK4/Libadwaita UI, PipeWire bridge, tray, QR encode/scan
│   └── android/                # Kotlin + Jetpack Compose app, AudioTrack/PlaybackCapture, Camera2 QR
├── packaging/arch/             # PKGBUILD & FreeDesktop launcher entry (io.volhop.Desktop)
└── docs/
    ├── docs.md                 # Full technical documentation (Markdown)
    └── docs.pdf                # Printable PDF edition
```

</details>

## Documentation

For the complete wire protocol specification, DSP internals, FEC/NACK design, scoring equations, module-by-module reference, and packaging guide:

- [**`docs/docs.md`**](docs/docs.md) — Full single-file technical manual (Markdown)
- [**`docs/docs.pdf`**](docs/docs.pdf) — Printable 10-page PDF edition

## Contributing

Issues and pull requests are welcome. Before opening a PR, please ensure:

1. Rust tests pass: `cargo test --workspace`
2. Any wire-protocol changes update both `crates/proto/` and `apps/android/app/src/main/java/com/volhop/app/net/WirePacket.kt` in lockstep.
3. Relevant sections of [`docs/docs.md`](docs/docs.md) stay in sync with behavior changes.

## License

Licensed under the [MIT License](LICENSE).
