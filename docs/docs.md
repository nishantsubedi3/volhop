# Volhop — Technical Documentation

**Version:** `0.1.0`  
**Wire Protocol:** `v1`  
**Platforms:** Linux (`PipeWire` / `BlueZ` / `GTK4` + `Libadwaita`) ↔ Android (`Kotlin` / `Jetpack Compose` / `AudioTrack` + `AudioPlaybackCapture` / `Classic BT RFCOMM`)  
**License:** MIT

---

## 1. System Architecture & Bidirectional Data Flow

Volhop is a bidirectional, zero-cloud, hybrid local audio streaming bridge between Linux and Android. It maintains **Wi-Fi UDP (`:48100`)** and **Classic Bluetooth RFCOMM (BlueZ channel 22)** transport paths concurrently, continuously probes both links every `250 ms` (`4 Hz`), scores each transport on a `0–100` scale, and coordinates anti-flapping handoffs or independent transport failovers without dropping the surviving link.

### High-Level Pipeline

```text
  LINUX (apps/linux_daemon + crates/)              ANDROID (apps/android/app/)
  ┌──────────────────────────────────┐             ┌────────────────────────────────────┐
  │ PipeWire Audio Stack             │             │ Android Audio Stack                │
  │  • volhop_out (null sink, excl.) │             │  • AudioPlaybackCapture (Server)   │
  │  • @DEFAULT_AUDIO_SINK@.monitor  │             │    via MediaProjection consent     │
  │  • volhop_mic (virtual source)   │             │  • AudioTrack 48 kHz s16le (Rx)    │
  │  • pw-cat --raw 48kHz s16le      │             │  • URGENT_AUDIO playback thread    │
  └────────────────┬─────────────────┘             └─────────────────┬──────────────────┘
                   │ 960 B / 5 ms PCM                                │ 960 B / 5 ms PCM
                   ▼                                                 ▼
  ┌──────────────────────────────────┐             ┌────────────────────────────────────┐
  │ volhop_dsp + volhop_net          │             │ LiveAudioEngine + AdpcmCodec       │
  │  • Stereo IMA-ADPCM (0 ms delay) │             │  • Stereo IMA-ADPCM (0 ms delay)   │
  │    - Wi-Fi: 10 ms + piggyback FEC│             │    - Wi-Fi: 10 ms + piggyback FEC  │
  │    - BT:    20 ms batch (965 B)  │             │    - BT:    20 ms batch (965 B)    │
  │  • Raw PCM bypass (5 ms / 960 B) │             │  • Raw PCM bypass (5 ms / 960 B)   │
  │  • AdaptiveJitterBuffer          │             │  • TreeMap jitter buffer + PLC     │
  │  • PI DriftController & Hermite  │             │  • Soft burst catch-up             │
  └───────┬──────────────────┬───────┘             └─────────┬─────────────────┬────────┘
          │                  │                               │                 │
   Wi-Fi UDP :48100     BT RFCOMM ch 22               Wi-Fi UDP :48100    BT RFCOMM ch 22
   DSCP EF (0xB8)       2 B BE length                 WIFI_MODE_FULL_LL   2 B BE length
   256 KB buffers       24 KB SO_SNDBUF               256 KB buffers      RFCOMM socket
   64-pkt TX cache      80 ms stale-drop              64-pkt TX cache     Auto-failover
          │                  │                               │                 │
          └──────────────────┴── 4 Hz ProbePing / ProbePong ─┴─────────────────┘
                                 16 B TelemetryFeedback (250 ms)
                                 volhop_net Scorer + HysteresisArbiter
```

### Supported Session Roles

| Role | Linux Behavior | Android Behavior |
| :--- | :--- | :--- |
| **`SERVER`** | Creates `volhop_out` (or monitors default sink), captures 48 kHz stereo `s16le`, encodes and transmits to Android. | Acquires `MediaProjection` consent, captures device playback via `AudioPlaybackCapture`, encodes and transmits to Linux. |
| **`RECEIVER`** | Decodes incoming frames, buffers via `AdaptiveJitterBuffer`, plays through default speakers and optionally `volhop_mic`. | Decodes incoming frames, buffers in sequence-ordered `TreeMap`, plays through `AudioTrack` (`WRITE_BLOCKING`). |
| **`FULL-DUPLEX`** | Runs capture and playback pipelines simultaneously. | Runs `AudioPlaybackCapture` and `AudioTrack` simultaneously. |

> **Android Capture Constraint:** Android's `AudioPlaybackCapture` API respects app opt-out policies (`ALLOW_CAPTURE_BY_NONE`). DRM-protected streaming apps cannot be captured and yield silence.

---

## 2. Wire Protocol Specification (`volhop_proto`)

Both Rust (`crates/proto/src/packet.rs`) and Kotlin (`apps/android/.../net/WirePacket.kt`) share an identical big-endian binary protocol (`PROTOCOL_VERSION = 1`). All UDP payloads stay below `MAX_UDP_PAYLOAD = 1200` bytes to prevent IP fragmentation on standard `1500 B` Ethernet/Wi-Fi MTUs.

### 16-Byte `MediaHeader` Layout

| Byte Offset | Field | Type | Description |
| :---: | :--- | :---: | :--- |
| `0` | `ver_type` | `u8` | High 3 bits: `version` (`1`). Low 5 bits: `PacketType` discriminant (`1..=6`). |
| `1` | `flags` | `u8` | Bitmask of frame attributes (`HAS_FEC`, `PCM`, `DUAL_CAST`, `END_EPOCH`, `ADPCM`). |
| `2..4` | `epoch` | `u16` (BE) | Monotonic transport/session generation counter; incremented on switches to isolate stale frames. |
| `4..8` | `seq` | `u32` (BE) | Per-epoch monotonic packet sequence number. |
| `8..12` | `media_ts` | `u32` (BE) | 48 kHz sample clock timestamp. |
| `12..16` | `send_time_us` | `u32` (BE) | Wrapping monotonic microseconds used for RTT probing and transit estimation. |

A compile-time assertion guarantees `size_of::<MediaHeader>() == 16`. The AEAD tag size constant is reserved at `AEAD_TAG_LEN = 16` (ChaCha20-Poly1305 associated data format).

### `PacketType` Discriminants

| Value | Name | Payload | Purpose |
| :---: | :--- | :--- | :--- |
| `1` | `Media` | PCM / ADPCM / Opus (+ optional FEC) | Audio payload frame. |
| `2` | `ProbePing` | `0 B` | Sender RTT probe emitted every `250 ms`. |
| `3` | `ProbePong` | `0 B` | Echo response mirroring sender `send_time_us`. |
| `4` | `TelemetryAck` | `16 B` (`TelemetryFeedback`) | Receiver-side loss, jitter, underruns, fill, and bitrate feedback. |
| `5` | `ControlMirror` | `2 B` (`ControlCommand`) | Immediate role/transport sync and explicit disconnect signaling. |
| `6` | `Nack` | `8 B` (`NackRequest`) | Selective UDP retransmission request bitmap. |

### Header Flag Bits

| Bit | Constant | Meaning |
| :---: | :--- | :--- |
| `1 << 0` | `FLAG_HAS_FEC` | Frame carries piggyback previous-frame FEC (or Opus LBRR FEC). |
| `1 << 1` | `FLAG_PCM` | Payload is uncompressed `48 kHz` stereo `s16le` PCM (`960 B` for 5 ms). |
| `1 << 2` | `FLAG_DUAL_CAST` | Packet emitted during a make-before-break dual-cast overlap window. |
| `1 << 3` | `FLAG_END_EPOCH` | Final packet emitted under the outgoing epoch before transport demotion. |
| `1 << 4` | `FLAG_ADPCM` | Payload is self-contained stereo IMA-ADPCM (`~386–392 kbps @ 48 kHz`). |

### `TelemetryFeedback` Payload (`16 B`, Big-Endian)

| Offset | Field | Type | Encoding |
| :---: | :--- | :---: | :--- |
| `0..2` | `rx_loss_pct_x100` | `u16` | Packet loss percentage × 100 (`0..=10000`). |
| `2..4` | `rx_jitter_ms_x10` | `u16` | Inter-arrival jitter in ms × 10. |
| `4..8` | `rx_underruns` | `u32` | Cumulative playback underrun / xrun count. |
| `8..10` | `rx_buffer_fill_ms_x10` | `u16` | Current jitter buffer fill in ms × 10. |
| `10..12` | `rx_kbps` | `u16` | Measured incoming payload rate in kbps. |
| `12..16` | `rx_packets_window` | `u32` | Received packets in the current sliding window (`200` packets). |

### `ControlCommand` Payload (`2 B`)

| Byte 0 | Variant | Behavior |
| :---: | :--- | :--- |
| `1` | `SwitchToWifi` | Promote Wi-Fi UDP as active transport and bump epoch. |
| `2` | `SwitchToBluetooth` | Promote Bluetooth RFCOMM as active transport and bump epoch. |
| `3` | `DisconnectWifi` | Tear down peer Wi-Fi association immediately without disconnecting BT. |

### `NackRequest` Payload (`8 B`, Big-Endian)

- `base_seq: u32` (`0..4`) — Starting sequence number.
- `bitmap: u32` (`4..8`) — Bit `k` (`0..32`) requests retransmission of `(hdr.epoch, base_seq.wrapping_add(k))`.

### RFCOMM Framing

Because Bluetooth RFCOMM is a byte stream rather than message-oriented, frames are prefixed with a **2-byte big-endian length header**: `[u16 len][16 B MediaHeader][payload]`. `MAX_RFCOMM_FRAME_LEN = 4096`.

### QR Pairing URI Grammar

```text
volhop://pair?ip=<ipv4>&udp=<48100>&tcp=<48099>&mac=<XX:XX:XX:XX:XX:XX>&name=<peer>
```

Both `volhop_proto::parse_pairing_uri` and Android `WirePacket` accept the canonical `volhop://` scheme as well as legacy `btashare://` URIs, and automatically strip scanner prefixes such as `QR-Code:`.

---

## 3. DSP, Codecs & Synchronization

### Lock-Free SPSC Ring Buffer (`crates/dsp/src/ring_buffer.rs`)

Wait-free Single-Producer Single-Consumer ring buffer using power-of-two capacity masking and 64-byte cache-line-padded `head`/`tail` atomics (`CachePadded<AtomicUsize>`). Isolates OS real-time audio callbacks from networking/codec threads with zero heap allocations on push/pop.

### Stereo IMA-ADPCM Codec (`crates/dsp/src/adpcm.rs` & `AdpcmCodec.kt`)

Volhop uses a self-contained stereo IMA-ADPCM codec with **0 ms algorithmic lookahead** so every packet is independently decodable even under burst loss:

- Bytes `0..2`: `pred_l: i16` (little-endian)
- Byte `2`: `idx_l: u8` (`0..=88`)
- Bytes `3..5`: `pred_r: i16` (little-endian)
- Byte `5`: `idx_r: u8` (`0..=88`)
- Bytes `6..`: Interleaved 4-bit nibbles for frames `1..n_frames` (low nibble = Left, high nibble = Right)

| Batch Duration | Stereo Frames @ 48 kHz | ADPCM Payload | Effective Bitrate | Usage |
| :---: | :---: | :---: | :---: | :--- |
| `5 ms` | `240` | `245 B` | `392 kbps` | Unit frame / legacy low-delay |
| `10 ms` | `480` | `485 B` (`988 B` w/ FEC) | `388 kbps` | Default Wi-Fi UDP TX |
| `20 ms` | `960` | `965 B` | `386 kbps` | Classic Bluetooth RFCOMM TX |

### ABR Codec Ladder (`crates/proto/src/control.rs`)

| Tier | Enum | Bitrate | Frame Duration | BT Allowed? |
| :---: | :--- | :---: | :---: | :---: |
| Tier 0 | `Tier0Opus48` | `48 kbps` | `20 ms + FEC` | Yes |
| Tier 1 | `Tier1Opus96` | `96 kbps` | `20 ms + FEC` | Yes |
| Tier 2 | `Tier2Opus160` | `160 kbps` | `10 ms` Wi-Fi / `20 ms` BT | Yes |
| Tier 3 | `Tier3Opus256` | `256 kbps` | `10 ms` | No |
| Tier 4 | `Tier4Pcm5ms` | `1536 kbps` | `5 ms` (`960 B s16le`) | No |

`crates/dsp/src/codec.rs` wraps `libopus` (`pkg-config` linked via `build.rs`) for Opus encoding/decoding, while **Raw Output Pass** sends bit-exact uncompressed `5 ms` stereo `s16le` PCM (`960 B`) over Wi-Fi bypassing compression and DSP processing.

### Adaptive Jitter Buffer (`crates/dsp/src/jitter_buffer.rs`)

NetEQ-style jitter buffer keyed by `(epoch, seq)` in a `BTreeMap` with a bounded `seen_keys` set for make-before-break dual-cast deduplication and stale-epoch rejection:

| Transport | Min Delay | Max Delay | Initial Delay |
| :--- | :---: | :---: | :---: |
| **Wi-Fi UDP** | `20.0 ms` | `180.0 ms` | `20.0 ms` |
| **Bluetooth RFCOMM** | `25.0 ms` | `140.0 ms` | `30.0 ms` |

When a scheduled slot is missing, `AdaptiveJitterBuffer` emits one of three `LossRecovery` actions: `UseFec`, `UsePlc`, or `FadeToSilence` (after `>= 80 ms` consecutive loss).

On Android (`LiveAudioEngine.kt`), the playback engine adds:
- `140 ms` normal `AudioTrack` buffer (low-latency sizing in Raw mode).
- Adaptive Wi-Fi prefill targeting `60–180 ms` during jitter spikes.
- `20 ms` late-packet wait window before declaring a frame lost.
- Time-reversed cosine-faded Packet Loss Concealment (`buildReversedPlcFade`) to eliminate clicks.
- Soft burst catch-up when accumulated backlog exceeds target delay.

### Clock Drift Compensation (`crates/dsp/src/drift_pi.rs`)

Because Linux and Android audio DACs run on independent crystal oscillators, `DriftController` executes a closed-loop PI controller every `~100 ms`:

- Default gains: `kp = 1.5e-5`, `ki = 2.0e-7`, integral clamped to `[-5000, 5000]`.
- Output resample ratio strictly clamped to `[0.9985, 1.0015]` (`±1500 ppm`, below the human pitch JND).
- `CubicResampler` applies 4-point cubic Hermite interpolation (`hermite4`) across interleaved stereo frames for click-free fractional rate adjustment.

---

## 4. Hybrid Transport Layer (`volhop_net` + Android `net/`)

### Wi-Fi UDP Pipeline (`:48100`)

Volhop protects Wi-Fi audio against packet loss and bursty 802.11 contention using **three complementary layers**:

1. **MTU-Safe Piggyback FEC (`988 B < 1200 B`):** Each 10 ms Wi-Fi `Media` packet carries the current `485 B` stereo IMA-ADPCM batch plus the immediately previous `485 B` frame marked with `FLAG_ADPCM | FLAG_HAS_FEC`, fitting comfortably inside a single UDP datagram with zero IP fragmentation. Any isolated single-packet drop is recovered instantly with zero retransmission RTT delay.
2. **Selective NACK Retransmission:** Senders retain the last `TX_RETX_CACHE_CAP = 64` transmitted packets. When a receiver detects a sequence gap, it emits `PacketType::Nack` with a 32-bit bitmap (`NACK_RETRY_COOLDOWN = 25 ms`, `NACK_MAX_RETRIES = 3`, `MAX_NACK_RETX_PER_REQ = 12`).
3. **Socket Tuning & Adaptive Buffering:** Both sides allocate `256 KB` `SO_RCVBUF` and `SO_SNDBUF`, tag outgoing UDP traffic with **DSCP EF (`0xB8`)** for Wi-Fi WMM `AC_VO` voice-queue priority, and adapt jitter delay up to `180 ms` under bursty conditions. On Android, `LiveAudioEngine` acquires `WifiManager.WIFI_MODE_FULL_LOW_LATENCY` during active streaming to suppress DTIM sleep spikes.

Additional Wi-Fi safeguards:
- Out-of-order `last_rx_seq` protection so retransmitted/reordered packets do not corrupt loss stats.
- Sliding `200`-packet loss window (`SlidingLossWindow`) exchanged every `250 ms` via `TelemetryFeedback`.
- `REACHABLE_TIMEOUT = 1500 ms` based on incoming `ProbePong` / traffic freshness.

### Classic Bluetooth RFCOMM Pipeline

Implemented in `crates/net/src/bt_rfcomm.rs` (Linux BlueZ via `zbus = "5"`) and `BluetoothRfcommTransport.kt` (Android):

- Registers BlueZ `org.bluez.ProfileManager1` profile at `/org/volhop/RfcommProfile` with UUID **`b7a05001-7e5c-4b9a-9f11-8c3e12a40001`** on **RFCOMM channel `22`**.
- Batches `4 × 5 ms = 20 ms` stereo IMA-ADPCM frames (`965 B`, `~386 kbps`) to respect Classic BT ACL throughput.
- Clamps `SO_SNDBUF` to `24 KB` (`RFCOMM_SNDBUF_BYTES`) to prevent RFCOMM bufferbloat.
- Clears `O_NONBLOCK` on accepted sockets for reliable blocking framing I/O.
- Enforces sender-side staleness drop (`STALE_DROP_AGE = 80 ms`): queued media older than `80 ms` is discarded and counted toward `loss_or_stale_drop_pct`.
- `REACHABLE_TIMEOUT = 2000 ms`, probe interval `250 ms` (`4 Hz`).
- Explicit disconnects invoke immediate `shutdown(SHUT_RDWR)` (Linux) / `socket.close()` (Android) so teardown completes cleanly without dangling reads.

### Independent Disconnect & Automatic Failover

- Feedback state is strictly partitioned into `wifi_remote_feedback` and `bt_remote_feedback` so metrics from a disconnected transport never poison the surviving link.
- Calling `disconnect_wifi()` sends `ControlCommand::DisconnectWifi`, clears Wi-Fi peer state, and activates a **`1200 ms` zombie-readopt suppression window** so in-flight UDP packets do not immediately resurrect the closed link.
- Calling `disconnect_bt()` tears down only the RFCOMM socket and emits `BtEvent::Disconnected` / `onDisconnected`.
- Whenever the **active** transport disconnects while the other transport is reachable, Volhop automatically promotes the surviving transport and bumps `epoch` without interrupting the session.

### LAN Discovery (`:48101`)

`crates/net/src/discovery.rs` and `LanDiscoveryManager.kt` broadcast a compact JSON `DiscoveryBeacon` to `255.255.255.255:48101` every `2 s` and expire unseen peers after `10 s`:

```json
{
  "app": "volhop",
  "v": 1,
  "id": "<peer-id>",
  "name": "<hostname-or-model>",
  "udp_port": 48100,
  "tcp_port": 48099,
  "role": "SERVER",
  "bt_mac": "00:00:00:00:00:00"
}
```

---

## 5. Probing, 0–100 Scoring & Hysteresis Engine

### Composite Transport Scorer (`crates/net/src/scoring.rs`)

Both transports are scored on a `0–100` scale using five linear sub-factors clamped to `[0, 100]`:

- **Effective RTT (`0.30`):** `eff_rtt = 0.6 × rtt_ms + 0.4 × rtt_p95_ms` (when `p95 > rtt`), mapping `10 ms → 100` and `>= 150 ms → 0`.
- **Jitter (`0.25`):** `2 ms → 100`, `>= 40 ms → 0`.
- **Loss / Stale-Drop (`0.25`):** `0% → 100`, `>= 8% → 0`.
- **RSSI (`0.10`):** `-50 dBm → 100`, `<= -90 dBm → 0`. When `rssi_dbm` is `None` (e.g., Android Classic ACL RSSI unavailable), weight is redistributed by dividing the remaining weighted sum by `0.90`.
- **Bandwidth Headroom (`0.10`):** `>= 4× tier bitrate → 100`, `<= 1× → 0`.

**Hard Disqualification Gates** (immediately force `score = 0.0`):

1. `!reachable` → `"DISQUALIFIED: Unreachable"`
2. `loss_or_stale_drop_pct > 10.0` → `"DISQUALIFIED: Loss > 10%"`
3. `rtt_ms > 200.0 || rtt_p95_ms > 400.0` → `"DISQUALIFIED: RTT > 200 ms"`

### Anti-Flapping Hysteresis Arbiter (`crates/net/src/hysteresis.rs`)

| Constant | Value | Meaning |
| :--- | :---: | :--- |
| `NORMAL_MARGIN` | `15.0` pts | Minimum score advantage required for a routine switch. |
| `NORMAL_SUSTAIN_S` | `4.0 s` | Duration advantage must persist before initiating handoff. |
| `EMERGENCY_ACTIVE_CEIL` | `45.0` pts | Active transport score below which emergency evaluation engages. |
| `EMERGENCY_STANDBY_FLOOR` | `55.0` pts | Minimum standby score required to permit emergency switch. |
| `EMERGENCY_SUSTAIN_S` | `1.5 s` | Shortened sustain window during emergency degradation. |
| `DualCastSwitch` overlap | `200 ms` | Make-before-break dual transmission overlap window. |
| `COOLDOWN_S` | `15.0 s` | Post-switch holdoff (bypassed only on hard disqualification). |

State machine phases: `StableHold` → `CandidateEval` → `DualCastSwitch` → `Cooldown` → `StableHold`.

---

## 6. Platform Audio & UI Implementations

### Linux Companion (`apps/linux_daemon/`)

- **PipeWire Integration (`pipewire_ctl.rs`):** Loads `module-null-sink` via `pactl` for `volhop_out` (`Volhop_Virtual_Speaker`, `48 kHz`, stereo) and optional `volhop_mic`. In `VirtualSinkOut` mode, automatically switches the PipeWire default sink to `volhop_out` and moves existing sink-inputs off laptop speakers so audio plays exclusively on Android. Restores the original default sink and unloads modules cleanly on stop or `Drop`. Uses `pw-cat --record/--playback --raw --format s16 --rate 48000 --channels 2`.
- **GTK4 / Libadwaita UI (`ui.rs`, `style.css`):** Deep slate/charcoal dark aesthetic (`#0b0f17` / `#111827`), elevated `#182234` cards with `#25324a` borders, semantic accents (`#38bdf8` Wi-Fi cyan, `#a78bfa` BT violet, `#34d399` healthy emerald, `#fbbf24` warn amber, `#fb7185` critical rose), live telemetry cards, recommendation banner, mode chips, `Raw Output Pass` switch, PipeWire source selector, and `volhop_mic` toggle.
- **System Tray (`tray.rs`):** Compact companion tray controls.
- **QR Code Engine (`qr.rs`):** Generates ISO/IEC 18004 matrices via `qrencode -t ASCII -m 2 -l M` rendered directly in Cairo; scans via `zbarcam --raw --oneshot --prescale=640x480 -Sdisable -Sqrcode.enable` (with `--nodisplay` fallback and atomic cancel flag) or `zbarimg` for image files.
- **CLI Self-Tests (`main.rs`):** `--live-loopback` (verifies real UDP PCM audio + RTT probe) and `--bt-check` (verifies BlueZ `ProfileManager1` registration and lists paired devices).

### Android App (`apps/android/`)

- **Jetpack Compose Material 3 Dark UI:** Edge-to-edge layout (`enableEdgeToEdge()`), exact visual/semantic parity with the Linux GTK4 dashboard, responsive `BoxWithConstraints` (`>= 600.dp` side-by-side telemetry cards), tabular monospace numerals (`fontFeatureSettings = "tnum"`), animated borders/bars, and a flush `36.dp` Top App Bar with `32.dp` Volhop logo badge.
- **Foreground Service (`AudioStreamForegroundService.kt`):** Keeps streaming alive with screen off using Android foreground media/microphone/connectedDevice semantics.
- **Permissions Sheet:** Consolidates Android 12–14 runtime permissions (`BLUETOOTH_CONNECT`, `POST_NOTIFICATIONS`, `CAMERA` on demand, battery optimization ignore) and `MediaProjection` consent.
- **QR Pairing & Scanner (`ModalsAndControls.kt`, `QrScannerDialog.kt`):** Uses `com.google.zxing:core:3.5.3` (`QRCodeWriter`) to generate pairing QR codes and a Camera2 + ZXing live viewfinder with cyan reticle and manual paste fallback.
- **Native Bridge (`cpp/oboe_bridge.cpp`, `crates/core_ffi/include/audio_core.h`):** C ABI / Oboe scaffold aligning with the shared `EngineSnapshot` schema.

---

## 7. Repository Structure & Module Reference

### Rust Workspace (`Cargo.toml`)

| Crate / File | Responsibility |
| :--- | :--- |
| `crates/proto/src/packet.rs` | `MediaHeader`, `PacketType`, `TelemetryFeedback`, `ControlCommand`, `NackRequest`, RFCOMM framing, `parse_pairing_uri`. |
| `crates/proto/src/control.rs` | `StreamRole`, `TransportKind`, `SwitchMode`, `CodecTier` ABR ladder. |
| `crates/proto/src/telemetry.rs` | Canonical `EngineSnapshot`, `TransportMetrics`, `TransportScore`, `PipeWireState`, `PeerInfo`. |
| `crates/dsp/src/ring_buffer.rs` | Cache-padded wait-free `SpscRingBuffer<T>`. |
| `crates/dsp/src/adpcm.rs` | Zero-lookahead stereo IMA-ADPCM encoder/decoder. |
| `crates/dsp/src/codec.rs` | `libopus` FFI wrapper (linked via `crates/dsp/build.rs`). |
| `crates/dsp/src/jitter_buffer.rs` | `AdaptiveJitterBuffer` with `(epoch, seq)` deduplication and loss recovery actions. |
| `crates/dsp/src/drift_pi.rs` | `DriftController` PI loop and `CubicResampler` Hermite ASRC. |
| `crates/net/src/live_udp.rs` | Hybrid UDP `:48100` + RFCOMM coordinator, FEC, NACK cache, DSCP EF, independent disconnect. |
| `crates/net/src/bt_rfcomm.rs` | BlueZ `ProfileManager1` RFCOMM transport (UUID `b7a05001-...`, ch `22`). |
| `crates/net/src/discovery.rs` | Zero-dependency UDP broadcast LAN discovery (`:48101`). |
| `crates/net/src/prober.rs` | EWMA/p95 RTT and jitter estimator. |
| `crates/net/src/scoring.rs` | 0–100 composite scorer and hard disqualification gates. |
| `crates/net/src/hysteresis.rs` | Anti-flapping `HysteresisArbiter` state machine. |
| `crates/core_ffi/src/lib.rs` | C FFI exports matching `include/audio_core.h`. |

### Linux Daemon (`apps/linux_daemon/src/`)

| File | Responsibility |
| :--- | :--- |
| `main.rs` | CLI (`--live-loopback`, `--bt-check`), tracing init, daemon launch. |
| `controller.rs` | Bridges UI actions, `LiveUdpEngine`, and `PipeWireAudioBridge`. |
| `pipewire_ctl.rs` | `volhop_out` / `volhop_mic` null-sink lifecycle and `pw-cat` PCM bridge. |
| `qr.rs` | `qrencode` matrix generator and `zbarcam`/`zbarimg` QR scanner. |
| `ui.rs` & `style.css` | GTK4/Libadwaita dark dashboard, QR modal, telemetry cards. |
| `tray.rs` | System tray integration. |

### Android Application (`apps/android/app/src/main/`)

| File | Responsibility |
| :--- | :--- |
| `MainActivity.kt` | Edge-to-edge host, responsive layout, Top App Bar, service wiring. |
| `audio/LiveAudioEngine.kt` | Full bidirectional UDP/BT engine, FEC/NACK, jitter buffer, PLC, scoring. |
| `audio/AdpcmCodec.kt` | Kotlin stereo IMA-ADPCM codec matching Rust bit-for-bit. |
| `net/WirePacket.kt` | Binary `MediaHeader`, `TelemetryFeedback`, `NackRequest`, URI parser. |
| `net/BluetoothRfcommTransport.kt` | Classic BT RFCOMM server/client transport (UUID `b7a05001-...`). |
| `net/LanDiscoveryManager.kt` | UDP `:48101` beacon broadcaster and peer list expiry. |
| `service/AudioStreamForegroundService.kt` | Foreground service lifecycle for background audio capture/playback. |
| `model/AudioCoreSchema.kt` | Kotlin mirrors of `EngineSnapshot`, enums, and `computeTransportScore`. |
| `ui/AudioShareViewModel.kt` | Reactive `StateFlow` bridge between engine and Compose UI. |
| `ui/theme/Theme.kt` | `VolhopColors`, `VolhopRadii`, tabular `VolhopTextStyles`. |
| `ui/components/TelemetryCards.kt` | Dual-transport telemetry cards and hysteresis banner. |
| `ui/components/ModalsAndControls.kt` | Role bar, codec/buffer card, `Raw Output Pass`, QR generator & permissions sheet. |
| `ui/components/QrScannerDialog.kt` | Camera2 + ZXing in-app QR scanner with reticle and paste fallback. |
| `cpp/oboe_bridge.cpp` | Native Oboe audio bridge scaffold. |

### Brand Assets & Arch Packaging

| Path | Purpose |
| :--- | :--- |
| `assets/logo.svg` | 512×512 master vector icon (dark slate squircle, cyan Wi-Fi arcs, 5-bar waveform, violet BT rune). |
| `packaging/arch/PKGBUILD` | Arch Linux package definition (`volhop 0.1.0-1`, `x86_64`). |
| `packaging/arch/io.volhop.Desktop.desktop` | FreeDesktop launcher entry (`io.volhop.Desktop`). |

---

## 8. Build, Verification & Packaging Guide

### Rust Workspace Tests & Diagnostics

```bash
# Run all unit tests across proto, dsp, net, core_ffi, and linux_daemon
cargo test --workspace --offline

# Real UDP loopback PCM + RTT probe check
./target/debug/volhop --live-loopback

# BlueZ ProfileManager1 registration + paired device list
./target/debug/volhop --bt-check
```

### Arch Linux Package (`pacman`)

`packaging/arch/PKGBUILD` builds `volhop` in release mode (`--offline`), installs `/usr/bin/volhop`, the `.desktop` entry, scalable SVG icon, and rasterized PNG icons (`48`, `128`, `256`, `512` px via `rsvg-convert`).

```bash
cd packaging/arch
makepkg -f
sudo pacman -U volhop-0.1.0-1-x86_64.pkg.tar.zst
```

Dependencies: `gtk4`, `libadwaita`, `opus`, `pipewire`, `pipewire-pulse`, `qrencode`, `zbar`, `bluez`, `hicolor-icon-theme`. Build deps: `cargo`, `librsvg`.

### Android APK Build & Install

Use **Gradle 8.13** (compatible with AGP 8.11.1; system Gradle 9.x is incompatible):

```bash
/path/to/gradle-8.13/bin/gradle -p apps/android :app:assembleDebug --offline
adb install -r apps/android/app/build/outputs/apk/debug/app-debug.apk
```
