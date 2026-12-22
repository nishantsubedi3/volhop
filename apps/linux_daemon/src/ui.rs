//! GTK4 + Libadwaita dark companion UI wired to `AppController` (LIVE UDP+PipeWire / MOCK).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use volhop_net::UDP_MEDIA_PORT;
use volhop_proto::{
    CodecTier, EngineSnapshot, PipeWireCaptureSource, StreamRole, SwitchMode, TransportKind,
};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use parking_lot::Mutex;
use tokio::sync::mpsc::unbounded_channel;

use crate::controller::AppController;
use crate::pipewire_ctl::PipeWireAudioBridge;
use crate::qr;
use crate::tray::{spawn_tray_service, TrayCommand};

const APP_ID: &str = "io.volhop.Desktop";

pub fn run_gui(controller: Arc<Mutex<AppController>>) {
    let app = adw::Application::builder().application_id(APP_ID).build();

    app.connect_startup(|_| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        gtk4::Window::set_default_icon_name(APP_ID);
        let provider = gtk4::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        if let Some(display) = gdk::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
    });

    let ctl = Arc::clone(&controller);
    app.connect_activate(move |app| build_window(app, Arc::clone(&ctl)));
    app.run();
}

struct UiRefs {
    sub_lbl: gtk4::Label,
    audio_btn: gtk4::ToggleButton,
    role_btns: [gtk4::Button; 3],
    mode_btns: [gtk4::Button; 4],
    banner_box: gtk4::Box,
    verdict_lbl: gtk4::Label,
    phase_lbl: gtk4::Label,
    delta_lbl: gtk4::Label,
    switch_btn: gtk4::Button,
    wifi_card: gtk4::Box,
    wifi_score: gtk4::Label,
    wifi_bar: gtk4::ProgressBar,
    wifi_gate: gtk4::Label,
    wifi_active_pill: gtk4::Label,
    wifi_rtt: gtk4::Label,
    wifi_jit: gtk4::Label,
    wifi_loss: gtk4::Label,
    wifi_rssi: gtk4::Label,
    wifi_bw: gtk4::Label,
    bt_card: gtk4::Box,
    bt_score: gtk4::Label,
    bt_bar: gtk4::ProgressBar,
    bt_gate: gtk4::Label,
    bt_active_pill: gtk4::Label,
    bt_rtt: gtk4::Label,
    bt_jit: gtk4::Label,
    bt_loss: gtk4::Label,
    bt_rssi: gtk4::Label,
    bt_bw: gtk4::Label,
    buffer_bar: gtk4::ProgressBar,
    buffer_lbl: gtk4::Label,
    latency_lbl: gtk4::Label,
    pw_status_lbl: gtk4::Label,
    mute_btn: gtk4::ToggleButton,
    raw_pass_switch: gtk4::Switch,
    vol_scale: gtk4::Scale,
    peers_box: gtk4::Box,
    updating: bool,
}

fn build_window(app: &adw::Application, controller: Arc<Mutex<AppController>>) {
    let (tray_tx, mut tray_rx) = unbounded_channel::<TrayCommand>();
    spawn_tray_service(Arc::clone(&controller), tray_tx);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Volhop — Hybrid Control")
        .default_width(980)
        .default_height(820)
        .build();
    window.add_css_class("volhop-window");

    let header = adw::HeaderBar::new();
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    title_row.set_valign(gtk4::Align::Center);
    let logo_bytes = glib::Bytes::from_static(include_bytes!("../../../assets/logo.svg"));
    let logo_img = match gdk::Texture::from_bytes(&logo_bytes) {
        Ok(tex) => {
            let img = gtk4::Image::from_paintable(Some(&tex));
            img.set_pixel_size(28);
            img
        }
        Err(_) => {
            let img = gtk4::Image::from_icon_name(APP_ID);
            img.set_pixel_size(28);
            img
        }
    };
    let title_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    let title_lbl = gtk4::Label::new(Some("Volhop"));
    title_lbl.add_css_class("volhop-title");
    title_lbl.set_halign(gtk4::Align::Start);
    let local_ip = controller.lock().local_ip();
    let sub_lbl = gtk4::Label::new(Some(&format!("{local_ip}:{UDP_MEDIA_PORT} (UDP + PipeWire + BlueZ)")));
    sub_lbl.add_css_class("volhop-muted");
    sub_lbl.add_css_class("volhop-mono");
    sub_lbl.set_halign(gtk4::Align::Start);
    title_box.append(&title_lbl);
    title_box.append(&sub_lbl);
    title_row.append(&logo_img);
    title_row.append(&title_box);
    header.set_title_widget(Some(&title_row));

    let audio_btn = gtk4::ToggleButton::with_label("Start Audio");
    audio_btn.add_css_class("suggested-action");
    header.pack_end(&audio_btn);

    let qr_btn = gtk4::Button::with_label("QR Pair");
    header.pack_end(&qr_btn);

    let scan_qr_btn = gtk4::Button::with_label("Scan QR");
    header.pack_end(&scan_qr_btn);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vexpand(true)
        .build();

    let clamp = adw::Clamp::builder().maximum_size(940).build();
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    root.set_margin_top(16);
    root.set_margin_bottom(24);
    root.set_margin_start(16);
    root.set_margin_end(16);

    // 1. Role toggle row
    let role_card = make_card();
    let role_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let role_title = make_section_label("SESSION ROLE");
    role_title.set_hexpand(true);
    role_title.set_halign(gtk4::Align::Start);
    role_row.append(&role_title);
    let btn_server = gtk4::Button::with_label("SERVER");
    let btn_receiver = gtk4::Button::with_label("RECEIVER");
    let btn_duplex = gtk4::Button::with_label("FULL-DUPLEX");
    for b in [&btn_server, &btn_receiver, &btn_duplex] {
        role_row.append(b);
    }
    role_card.append(&role_row);
    root.append(&role_card);

    // 2. Recommendation banner
    let banner_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    banner_box.add_css_class("volhop-banner-ok");
    let banner_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let verdict_lbl = gtk4::Label::new(Some("Waiting for peer…"));
    verdict_lbl.add_css_class("volhop-title");
    verdict_lbl.set_halign(gtk4::Align::Start);
    verdict_lbl.set_hexpand(true);
    let phase_lbl = gtk4::Label::new(Some("STABLE HOLD"));
    phase_lbl.add_css_class("volhop-pill");
    phase_lbl.add_css_class("volhop-pill-ok");
    let delta_lbl = gtk4::Label::new(Some("Δ = 0.0"));
    delta_lbl.add_css_class("volhop-mono");
    let switch_btn = gtk4::Button::with_label("Switch Now");
    banner_top.append(&verdict_lbl);
    banner_top.append(&phase_lbl);
    banner_top.append(&delta_lbl);
    banner_top.append(&switch_btn);
    banner_box.append(&banner_top);

    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let btn_rec = gtk4::Button::with_label("Recommend Only");
    let btn_auto = gtk4::Button::with_label("Auto-Switch");
    let btn_lock_w = gtk4::Button::with_label("Lock Wi-Fi");
    let btn_lock_b = gtk4::Button::with_label("Lock BT");
    for b in [&btn_rec, &btn_auto, &btn_lock_w, &btn_lock_b] {
        mode_row.append(b);
    }
    banner_box.append(&mode_row);
    root.append(&banner_box);

    // 3. Dual-transport telemetry cards
    let cards_grid = gtk4::Grid::builder()
        .column_spacing(14)
        .row_spacing(14)
        .column_homogeneous(true)
        .build();
    let (wifi_card, wifi_score, wifi_bar, wifi_gate, wifi_active_pill, wifi_rtt, wifi_jit, wifi_loss, wifi_rssi, wifi_bw) =
        build_transport_card("Wi-Fi (UDP :48100)", "volhop-wifi", "volhop-card-wifi", "wifi-bar", "Packet Loss");
    let (bt_card, bt_score, bt_bar, bt_gate, bt_active_pill, bt_rtt, bt_jit, bt_loss, bt_rssi, bt_bw) =
        build_transport_card("Bluetooth (Classic RFCOMM)", "volhop-bt", "volhop-card-bt", "bt-bar", "Stale-Drop");
    cards_grid.attach(&wifi_card, 0, 0, 1, 1);
    cards_grid.attach(&bt_card, 1, 0, 1, 1);
    root.append(&cards_grid);

    // 4. Audio controls & buffer fill
    let audio_card = make_card();
    audio_card.append(&make_section_label("CODEC, BUFFER & OUTPUT CONTROLS"));
    let audio_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    let tier_labels: Vec<&str> = CodecTier::ALL.iter().map(|t| t.label()).collect();
    let tier_dd = gtk4::DropDown::from_strings(&tier_labels);
    tier_dd.set_selected(4); // PCM 5 ms default for live Wi-Fi streaming
    tier_dd.set_hexpand(true);
    let latency_lbl = gtk4::Label::new(Some("E2E ~32 ms"));
    latency_lbl.add_css_class("volhop-mono");
    latency_lbl.add_css_class("volhop-dsp");
    let mute_btn = gtk4::ToggleButton::with_label("Mute");
    audio_row.append(&tier_dd);
    audio_row.append(&latency_lbl);
    audio_row.append(&mute_btn);
    audio_card.append(&audio_row);

    let buffer_lbl = gtk4::Label::new(Some("Jitter Fill: 0.0 ms"));
    buffer_lbl.set_halign(gtk4::Align::Start);
    buffer_lbl.add_css_class("volhop-mono");
    buffer_lbl.add_css_class("volhop-muted");
    let buffer_bar = gtk4::ProgressBar::new();
    buffer_bar.add_css_class("dsp-bar");
    audio_card.append(&buffer_lbl);
    audio_card.append(&buffer_bar);

    let vol_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let vol_lbl = gtk4::Label::new(Some("Volume"));
    vol_lbl.add_css_class("volhop-muted");
    let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
    vol_scale.set_value(100.0);
    vol_scale.set_hexpand(true);
    vol_row.append(&vol_lbl);
    vol_row.append(&vol_scale);
    audio_card.append(&vol_row);

    let raw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    let raw_lbl = gtk4::Label::new(Some("Raw Output Pass (Bit-Exact PCM / Bypass DSP)"));
    raw_lbl.set_hexpand(true);
    raw_lbl.set_halign(gtk4::Align::Start);
    let raw_pass_switch = gtk4::Switch::new();
    raw_pass_switch.set_valign(gtk4::Align::Center);
    raw_row.append(&raw_lbl);
    raw_row.append(&raw_pass_switch);
    audio_card.append(&raw_row);
    root.append(&audio_card);

    // 5. PipeWire Routing Card
    let pw_card = make_card();
    pw_card.append(&make_section_label("PIPEWIRE VIRTUAL ROUTING (LINUX)"));
    let pw_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    let pw_dd = gtk4::DropDown::from_strings(&[
        PipeWireCaptureSource::VirtualSinkOut.label(),
        PipeWireCaptureSource::DefaultSinkMonitor.label(),
    ]);
    pw_dd.set_hexpand(true);
    let mic_lbl = gtk4::Label::new(Some("Virtual Mic (volhop_mic)"));
    let mic_switch = gtk4::Switch::new();
    mic_switch.set_valign(gtk4::Align::Center);
    pw_row.append(&pw_dd);
    pw_row.append(&mic_lbl);
    pw_row.append(&mic_switch);
    pw_card.append(&pw_row);
    let pw_status_lbl = gtk4::Label::new(Some(""));
    pw_status_lbl.set_halign(gtk4::Align::Start);
    pw_status_lbl.add_css_class("volhop-mono");
    pw_status_lbl.add_css_class("volhop-muted");
    pw_card.append(&pw_status_lbl);
    root.append(&pw_card);

    // 6. Peer Discovery + Manual IP Connect
    let peers_card = make_card();
    peers_card.append(&make_section_label("LAN PEERS (UDP :48101 AUTO-DISCOVERY + MANUAL IP)"));
    let manual_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ip_entry = gtk4::Entry::builder()
        .placeholder_text("Enter Android IP (e.g. 192.168.1.42)")
        .hexpand(true)
        .build();
    let connect_ip_btn = gtk4::Button::with_label("Connect IP");
    manual_row.append(&ip_entry);
    manual_row.append(&connect_ip_btn);
    peers_card.append(&manual_row);

    let peers_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    peers_card.append(&peers_box);
    root.append(&peers_card);

    clamp.set_child(Some(&root));
    scroller.set_child(Some(&clamp));
    toolbar.set_content(Some(&scroller));
    window.set_content(Some(&toolbar));

    let refs = Rc::new(RefCell::new(UiRefs {
        sub_lbl,
        audio_btn: audio_btn.clone(),
        role_btns: [btn_server.clone(), btn_receiver.clone(), btn_duplex.clone()],
        mode_btns: [btn_rec.clone(), btn_auto.clone(), btn_lock_w.clone(), btn_lock_b.clone()],
        banner_box,
        verdict_lbl,
        phase_lbl,
        delta_lbl,
        switch_btn: switch_btn.clone(),
        wifi_card,
        wifi_score,
        wifi_bar,
        wifi_gate,
        wifi_active_pill,
        wifi_rtt,
        wifi_jit,
        wifi_loss,
        wifi_rssi,
        wifi_bw,
        bt_card,
        bt_score,
        bt_bar,
        bt_gate,
        bt_active_pill,
        bt_rtt,
        bt_jit,
        bt_loss,
        bt_rssi,
        bt_bw,
        buffer_bar,
        buffer_lbl,
        latency_lbl,
        pw_status_lbl,
        mute_btn: mute_btn.clone(),
        raw_pass_switch: raw_pass_switch.clone(),
        vol_scale: vol_scale.clone(),
        peers_box,
        updating: false,
    }));

    render_from_controller(&controller, &refs);

    // Start / Stop Audio button
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        audio_btn.connect_toggled(move |b| {
            if r.borrow().updating {
                return;
            }
            {
                let mut g = c.lock();
                if b.is_active() {
                    g.start_audio();
                } else {
                    g.stop_audio();
                }
            }
            render_from_controller(&c, &r);
        });
    }

    // Manual IP connect
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        let entry = ip_entry.clone();
        connect_ip_btn.connect_clicked(move |_| {
            c.lock().connect_manual_ip(&entry.text(), UDP_MEDIA_PORT);
            render_from_controller(&c, &r);
        });
    }

    // Role buttons
    for (btn, role) in [
        (&btn_server, StreamRole::Server),
        (&btn_receiver, StreamRole::Receiver),
        (&btn_duplex, StreamRole::FullDuplex),
    ] {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        btn.connect_clicked(move |_| {
            c.lock().set_role(role);
            render_from_controller(&c, &r);
        });
    }

    // Switch mode buttons
    for (btn, mode) in [
        (&btn_rec, SwitchMode::RecommendOnly),
        (&btn_auto, SwitchMode::AutoSwitch),
        (&btn_lock_w, SwitchMode::ManualLock(TransportKind::Wifi)),
        (&btn_lock_b, SwitchMode::ManualLock(TransportKind::Bluetooth)),
    ] {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        btn.connect_clicked(move |_| {
            c.lock().set_switch_mode(mode);
            render_from_controller(&c, &r);
        });
    }

    // Switch Now
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        switch_btn.connect_clicked(move |_| {
            {
                let mut g = c.lock();
                let next = g.snapshot().active_transport.other();
                g.switch_transport(next);
            }
            render_from_controller(&c, &r);
        });
    }

    // Codec Tier selector
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        tier_dd.connect_selected_notify(move |dd| {
            c.lock().set_codec_tier(CodecTier::from_index(dd.selected() as usize));
            render_from_controller(&c, &r);
        });
    }

    // Mute & Volume
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        mute_btn.connect_toggled(move |b| {
            if r.borrow().updating {
                return;
            }
            c.lock().set_muted(b.is_active());
            render_from_controller(&c, &r);
        });
    }
    {
        let c = Arc::clone(&controller);
        vol_scale.connect_value_changed(move |s| {
            c.lock().set_volume((s.value() / 100.0) as f32);
        });
    }
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        raw_pass_switch.connect_state_set(move |_, enabled| {
            if !r.borrow().updating {
                c.lock().set_raw_output_pass(enabled);
                render_from_controller(&c, &r);
            }
            glib::Propagation::Proceed
        });
    }

    // PipeWire controls
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        pw_dd.connect_selected_notify(move |dd| {
            let src = if dd.selected() == 0 {
                PipeWireCaptureSource::VirtualSinkOut
            } else {
                PipeWireCaptureSource::DefaultSinkMonitor
            };
            c.lock().set_pipewire_capture(src);
            render_from_controller(&c, &r);
        });
    }
    {
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        mic_switch.connect_state_set(move |_, enabled| {
            c.lock().set_virtual_mic(enabled);
            render_from_controller(&c, &r);
            glib::Propagation::Proceed
        });
    }

    // QR Pairing dialog (real ISO/IEC 18004 QR via qrencode)
    {
        let win_weak = window.downgrade();
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        qr_btn.connect_clicked(move |_| {
            if let Some(parent) = win_weak.upgrade() {
                let uri = c.lock().snapshot().pairing_uri.clone();
                show_qr_dialog(&parent, &uri, Arc::clone(&c), Rc::clone(&r));
            }
        });
    }

    // QR Scanner dialog (webcam / image file / paste URI)
    {
        let win_weak = window.downgrade();
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        scan_qr_btn.connect_clicked(move |_| {
            if let Some(parent) = win_weak.upgrade() {
                show_qr_scan_dialog(&parent, Arc::clone(&c), Rc::clone(&r));
            }
        });
    }

    // Stop PipeWire cleanly on window close
    {
        let c = Arc::clone(&controller);
        window.connect_close_request(move |_| {
            c.lock().stop_audio();
            glib::Propagation::Proceed
        });
    }

    // 500 ms telemetry refresh & tray poll
    let c_tick = Arc::clone(&controller);
    let r_tick = Rc::clone(&refs);
    let win_weak = window.downgrade();
    let app_weak = app.downgrade();
    glib::timeout_add_local(Duration::from_millis(500), move || {
        while let Ok(cmd) = tray_rx.try_recv() {
            match cmd {
                TrayCommand::ShowWindow => {
                    if let Some(w) = win_weak.upgrade() {
                        w.present();
                    }
                }
                TrayCommand::SwitchWifi => c_tick.lock().switch_transport(TransportKind::Wifi),
                TrayCommand::SwitchBt => c_tick.lock().switch_transport(TransportKind::Bluetooth),
                TrayCommand::ToggleMute => {
                    let mut g = c_tick.lock();
                    let next = !g.snapshot().muted;
                    g.set_muted(next);
                }
                TrayCommand::Quit => {
                    c_tick.lock().stop_audio();
                    if let Some(a) = app_weak.upgrade() {
                        a.quit();
                    }
                    return glib::ControlFlow::Break;
                }
            }
        }
        c_tick.lock().tick(0.5);
        render_from_controller(&c_tick, &r_tick);
        glib::ControlFlow::Continue
    });

    window.present();
}

fn render_from_controller(controller: &Arc<Mutex<AppController>>, refs: &Rc<RefCell<UiRefs>>) {
    let (snap, audio_running, local_ip, last_err, tx_pps, rx_pps): (EngineSnapshot, bool, String, Option<String>, u32, u32) = {
        let g = controller.lock();
        let (tx_p, rx_p) = g.pps();
        (
            g.snapshot().clone(),
            g.is_audio_running(),
            g.local_ip(),
            g.last_error().map(|s| s.to_string()),
            tx_p,
            rx_p,
        )
    };

    let mut r = refs.borrow_mut();
    r.updating = true;

    r.audio_btn.set_active(audio_running);
    r.audio_btn
        .set_label(if audio_running { "Stop Audio" } else { "Start Audio" });
    r.sub_lbl.set_text(&if let Some(err) = last_err {
        format!("ERR: {err}")
    } else {
        format!("{local_ip}:{UDP_MEDIA_PORT} (UDP + PipeWire + BlueZ)")
    });

    let role_idx = match snap.role {
        StreamRole::Server => 0,
        StreamRole::Receiver => 1,
        StreamRole::FullDuplex => 2,
    };
    for (i, b) in r.role_btns.iter().enumerate() {
        b.remove_css_class("volhop-seg-active");
        if i == role_idx {
            b.add_css_class("volhop-seg-active");
        }
    }

    let mode_idx = match snap.switch_mode {
        SwitchMode::RecommendOnly => 0,
        SwitchMode::AutoSwitch => 1,
        SwitchMode::ManualLock(TransportKind::Wifi) => 2,
        SwitchMode::ManualLock(TransportKind::Bluetooth) => 3,
    };
    for (i, b) in r.mode_btns.iter().enumerate() {
        b.remove_css_class("volhop-seg-active");
        b.remove_css_class("volhop-seg-active-bt");
        if i == mode_idx {
            b.add_css_class(if i == 3 { "volhop-seg-active-bt" } else { "volhop-seg-active" });
        }
    }

    for cls in ["volhop-banner-ok", "volhop-banner-warn", "volhop-banner-crit"] {
        r.banner_box.remove_css_class(cls);
    }
    if snap.recommendation.emergency {
        r.banner_box.add_css_class("volhop-banner-crit");
    } else if snap.recommendation.score_delta >= 15.0 {
        r.banner_box.add_css_class("volhop-banner-warn");
    } else {
        r.banner_box.add_css_class("volhop-banner-ok");
    }
    r.verdict_lbl.set_text(&snap.recommendation.verdict);
    r.phase_lbl.set_text(snap.recommendation.phase.label());
    r.delta_lbl.set_text(&format!("Δ = {:+.1}", snap.recommendation.score_delta));
    r.switch_btn
        .set_label(&format!("Switch → {}", snap.active_transport.other().label()));

    // Wi-Fi card
    r.wifi_score.set_text(&format!("{:.1}", snap.wifi_score.score));
    r.wifi_bar.set_fraction((snap.wifi_score.score / 100.0) as f64);
    set_gate_label(&r.wifi_gate, &snap.wifi_score.disqualified_reason, snap.wifi_score.rssi_redistributed);
    set_active_pill(&r.wifi_active_pill, snap.active_transport == TransportKind::Wifi, "volhop-pill-wifi");
    r.wifi_card.set_opacity(if snap.active_transport == TransportKind::Wifi { 1.0 } else { 0.85 });
    r.wifi_rtt.set_text(&format!("{:.1} ms (p95 {:.0})", snap.wifi_metrics.rtt_ms, snap.wifi_metrics.rtt_p95_ms));
    r.wifi_jit.set_text(&format!("{:.1} ms", snap.wifi_metrics.jitter_ms));
    r.wifi_loss.set_text(&format!("{:.1}%", snap.wifi_metrics.loss_or_stale_drop_pct));
    r.wifi_rssi.set_text(&match snap.wifi_metrics.rssi_dbm {
        Some(v) => format!("{:.0} dBm", v),
        None => "N/A (wt=0)".to_string(),
    });
    r.wifi_bw.set_text(&format!("{:.1}× tier", snap.wifi_metrics.bw_headroom_ratio));

    // BT card
    r.bt_score.set_text(&format!("{:.1}", snap.bt_score.score));
    r.bt_bar.set_fraction((snap.bt_score.score / 100.0) as f64);
    set_gate_label(&r.bt_gate, &snap.bt_score.disqualified_reason, snap.bt_score.rssi_redistributed);
    set_active_pill(&r.bt_active_pill, snap.active_transport == TransportKind::Bluetooth, "volhop-pill-bt");
    r.bt_card.set_opacity(if snap.active_transport == TransportKind::Bluetooth { 1.0 } else { 0.85 });
    r.bt_rtt.set_text(&format!("{:.1} ms (p95 {:.0})", snap.bt_metrics.rtt_ms, snap.bt_metrics.rtt_p95_ms));
    r.bt_jit.set_text(&format!("{:.1} ms", snap.bt_metrics.jitter_ms));
    r.bt_loss.set_text(&format!("{:.1}%", snap.bt_metrics.loss_or_stale_drop_pct));
    r.bt_rssi.set_text(&match snap.bt_metrics.rssi_dbm {
        Some(v) => format!("{:.0} dBm", v),
        None => "N/A (wt=0)".to_string(),
    });
    r.bt_bw.set_text(&format!("{:.1}× tier", snap.bt_metrics.bw_headroom_ratio));

    let fill_frac = (snap.buffer.current_fill_ms / snap.buffer.max_delay_ms).clamp(0.0, 1.0) as f64;
    r.buffer_bar.set_fraction(fill_frac);
    r.buffer_lbl.set_text(&format!(
        "Jitter Fill: {:.1} / {:.1} ms • TX {} pps / RX {} pps • FEC {} • PLC {} • Xruns {}",
        snap.buffer.current_fill_ms,
        snap.buffer.target_delay_ms,
        tx_pps,
        rx_pps,
        snap.buffer.fec_recovered,
        snap.buffer.plc_concealed,
        snap.buffer.xruns
    ));
    r.latency_lbl.set_text(&if snap.raw_output_pass {
        format!("E2E ~{:.0} ms ({}) [RAW PASS]", snap.estimated_e2e_latency_ms, snap.codec_tier.short_label())
    } else {
        format!("E2E ~{:.0} ms ({})", snap.estimated_e2e_latency_ms, snap.codec_tier.short_label())
    });
    r.raw_pass_switch.set_active(snap.raw_output_pass);
    r.vol_scale.set_sensitive(!snap.raw_output_pass);
    r.mute_btn.set_active(snap.muted);
    r.mute_btn.set_label(if snap.muted { "Unmute" } else { "Mute" });
    r.pw_status_lbl.set_text(&PipeWireAudioBridge::summary_line(
        snap.pipewire.capture_source,
        snap.pipewire.virtual_mic_enabled,
        audio_running,
    ));

    while let Some(child) = r.peers_box.first_child() {
        r.peers_box.remove(&child);
    }
    if snap.peers.is_empty() {
        let empty = gtk4::Label::new(Some("No LAN peers discovered yet — open Volhop on Android or enter its IP above."));
        empty.add_css_class("volhop-muted");
        empty.set_halign(gtk4::Align::Start);
        r.peers_box.append(&empty);
    }
    for peer in &snap.peers {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("volhop-subcard");
        let info = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        info.set_hexpand(true);
        let name = gtk4::Label::new(Some(&peer.name));
        name.set_halign(gtk4::Align::Start);
        let meta_text = if peer.ip_addr.is_empty() && peer.bt_mac != "—" {
            format!("BT {} • {}", peer.bt_mac, peer.discovery_source)
        } else {
            format!("{}:{} • {}", peer.ip_addr, peer.udp_port, peer.discovery_source)
        };
        let meta = gtk4::Label::new(Some(&meta_text));
        meta.add_css_class("volhop-muted");
        meta.add_css_class("volhop-mono");
        meta.set_halign(gtk4::Align::Start);
        info.append(&name);
        info.append(&meta);

        let is_bt_only = peer.ip_addr.is_empty() && peer.bt_mac != "—";
        let btn_label = if peer.connected {
            "Disconnect"
        } else if is_bt_only {
            "Connect BT"
        } else {
            "Connect"
        };
        let btn = gtk4::Button::with_label(btn_label);
        if peer.connected {
            btn.add_css_class("volhop-seg-active");
        }
        let peer_id = peer.id.clone();
        let c_peer = Arc::clone(controller);
        let r_peer = Rc::clone(refs);
        btn.connect_clicked(move |_| {
            c_peer.lock().toggle_peer(&peer_id);
            render_from_controller(&c_peer, &r_peer);
        });
        row.append(&info);
        row.append(&btn);
        r.peers_box.append(&row);
    }

    r.updating = false;
}

fn make_card() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    b.add_css_class("volhop-card");
    b
}

fn make_section_label(text: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class("volhop-section-label");
    l.set_halign(gtk4::Align::Start);
    l
}

#[allow(clippy::type_complexity)]
fn build_transport_card(
    title: &str,
    accent_class: &str,
    card_border_class: &str,
    bar_class: &str,
    loss_name: &str,
) -> (
    gtk4::Box,
    gtk4::Label,
    gtk4::ProgressBar,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
    gtk4::Label,
) {
    let card = make_card();
    card.add_css_class(card_border_class);
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class(accent_class);
    title_lbl.set_hexpand(true);
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.add_css_class("volhop-title");
    let active_pill = gtk4::Label::new(Some("STANDBY"));
    active_pill.add_css_class("volhop-pill");
    head.append(&title_lbl);
    head.append(&active_pill);
    card.append(&head);

    let score_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let score = gtk4::Label::new(Some("--"));
    score.add_css_class("volhop-score-big");
    score.add_css_class(accent_class);
    let gate = gtk4::Label::new(Some("GATES: PASS"));
    gate.add_css_class("volhop-pill");
    gate.add_css_class("volhop-pill-ok");
    gate.set_valign(gtk4::Align::Center);
    score_row.append(&score);
    score_row.append(&gate);
    card.append(&score_row);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class(bar_class);
    card.append(&bar);

    let grid = gtk4::Grid::builder()
        .row_spacing(6)
        .column_spacing(12)
        .column_homogeneous(true)
        .build();
    let rtt = metric_cell(&grid, "RTT (EWMA)", 0, 0);
    let jit = metric_cell(&grid, "Jitter", 1, 0);
    let loss = metric_cell(&grid, loss_name, 0, 1);
    let rssi = metric_cell(&grid, "RSSI", 1, 1);
    let bw = metric_cell(&grid, "BW Headroom", 0, 2);
    card.append(&grid);

    (card, score, bar, gate, active_pill, rtt, jit, loss, rssi, bw)
}

fn metric_cell(grid: &gtk4::Grid, label: &str, col: i32, row: i32) -> gtk4::Label {
    let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    cell.add_css_class("volhop-subcard");
    let k = gtk4::Label::new(Some(label));
    k.add_css_class("volhop-muted");
    k.set_halign(gtk4::Align::Start);
    let v = gtk4::Label::new(Some("--"));
    v.add_css_class("volhop-mono");
    v.set_halign(gtk4::Align::Start);
    cell.append(&k);
    cell.append(&v);
    grid.attach(&cell, col, row, 1, 1);
    v
}

fn set_gate_label(lbl: &gtk4::Label, reason: &Option<String>, rssi_redistributed: bool) {
    lbl.remove_css_class("volhop-pill-ok");
    lbl.remove_css_class("volhop-pill-crit");
    match reason {
        Some(msg) => {
            lbl.set_text(msg);
            lbl.add_css_class("volhop-pill-crit");
        }
        None if rssi_redistributed => {
            lbl.set_text("GATES: PASS • RSSI wt=0");
            lbl.add_css_class("volhop-pill-ok");
        }
        None => {
            lbl.set_text("GATES: PASS");
            lbl.add_css_class("volhop-pill-ok");
        }
    }
}

fn set_active_pill(lbl: &gtk4::Label, active: bool, active_class: &str) {
    lbl.remove_css_class("volhop-pill-wifi");
    lbl.remove_css_class("volhop-pill-bt");
    if active {
        lbl.set_text("ACTIVE");
        lbl.add_css_class(active_class);
    } else {
        lbl.set_text("STANDBY");
    }
}

fn show_qr_dialog(
    parent: &adw::ApplicationWindow,
    uri: &str,
    controller: Arc<Mutex<AppController>>,
    refs: Rc<RefCell<UiRefs>>,
) {
    let dialog = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Pair Android Peer via QR")
        .default_width(370)
        .default_height(460)
        .build();
    let box_v = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    box_v.set_margin_top(18);
    box_v.set_margin_bottom(18);
    box_v.set_margin_start(18);
    box_v.set_margin_end(18);
    box_v.set_halign(gtk4::Align::Center);
    let title = gtk4::Label::new(Some("Scan with Volhop (Android)"));
    title.add_css_class("volhop-title");
    box_v.append(&title);

    match qr::generate_qr_matrix(uri) {
        Ok(matrix) => {
            let area = gtk4::DrawingArea::builder()
                .content_width(240)
                .content_height(240)
                .build();
            area.set_draw_func(move |_, cr, w, h| {
                cr.set_source_rgb(0.95, 0.97, 1.0);
                let _ = cr.paint();
                let rows = matrix.len();
                let cols = matrix[0].len();
                let pad = 8.0;
                let cell = ((w.min(h) as f64) - pad * 2.0) / rows.max(cols) as f64;
                cr.set_source_rgb(0.04, 0.06, 0.10);
                for (y, row) in matrix.iter().enumerate() {
                    for (x, &dark) in row.iter().enumerate() {
                        if dark {
                            cr.rectangle(
                                pad + x as f64 * cell,
                                pad + y as f64 * cell,
                                cell + 0.35,
                                cell + 0.35,
                            );
                            let _ = cr.fill();
                        }
                    }
                }
            });
            box_v.append(&area);
        }
        Err(err) => {
            let msg = gtk4::Label::new(Some(&format!("QR render error: {err}")));
            msg.add_css_class("volhop-crit");
            msg.set_wrap(true);
            box_v.append(&msg);
        }
    }

    let uri_lbl = gtk4::Label::new(Some(uri));
    uri_lbl.set_wrap(true);
    uri_lbl.set_selectable(true);
    uri_lbl.add_css_class("volhop-mono");
    uri_lbl.add_css_class("volhop-muted");
    box_v.append(&uri_lbl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    btn_row.set_halign(gtk4::Align::Center);
    let scan_btn = gtk4::Button::with_label("Scan Peer QR");
    scan_btn.add_css_class("suggested-action");
    let dw_scan = dialog.downgrade();
    let pw_scan = parent.downgrade();
    scan_btn.connect_clicked(move |_| {
        if let Some(d) = dw_scan.upgrade() {
            d.close();
        }
        if let Some(p) = pw_scan.upgrade() {
            show_qr_scan_dialog(&p, Arc::clone(&controller), Rc::clone(&refs));
        }
    });
    let close_btn = gtk4::Button::with_label("Close");
    let dw = dialog.downgrade();
    close_btn.connect_clicked(move |_| {
        if let Some(d) = dw.upgrade() {
            d.close();
        }
    });
    btn_row.append(&scan_btn);
    btn_row.append(&close_btn);
    box_v.append(&btn_row);
    dialog.set_content(Some(&box_v));
    dialog.present();
}

fn show_qr_scan_dialog(
    parent: &adw::ApplicationWindow,
    controller: Arc<Mutex<AppController>>,
    refs: Rc<RefCell<UiRefs>>,
) {
    let dialog = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title("Scan Peer QR Code")
        .default_width(420)
        .default_height(310)
        .build();

    let box_v = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    box_v.set_margin_top(18);
    box_v.set_margin_bottom(18);
    box_v.set_margin_start(18);
    box_v.set_margin_end(18);

    let title = gtk4::Label::new(Some("Scan Android QR to Pair"));
    title.add_css_class("volhop-title");
    title.set_halign(gtk4::Align::Start);
    box_v.append(&title);

    let status_lbl = gtk4::Label::new(Some(
        "Use your webcam, select a QR screenshot, or paste a volhop:// URI.",
    ));
    status_lbl.add_css_class("volhop-muted");
    status_lbl.set_wrap(true);
    status_lbl.set_halign(gtk4::Align::Start);
    box_v.append(&status_lbl);

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let scanning_active = Rc::new(RefCell::new(false));

    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let webcam_btn = gtk4::Button::with_label("Scan with Webcam");
    webcam_btn.add_css_class("suggested-action");
    webcam_btn.set_hexpand(true);
    let image_btn = gtk4::Button::with_label("Scan Image File…");
    image_btn.set_hexpand(true);
    action_row.append(&webcam_btn);
    action_row.append(&image_btn);
    box_v.append(&action_row);

    let sep_lbl = gtk4::Label::new(Some("OR PASTE PAIRING URI"));
    sep_lbl.add_css_class("volhop-section-label");
    sep_lbl.set_margin_top(6);
    box_v.append(&sep_lbl);

    let paste_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let uri_entry = gtk4::Entry::builder()
        .placeholder_text("volhop://192.168.x.x:48099?udp=48100&v=1")
        .hexpand(true)
        .build();
    let connect_btn = gtk4::Button::with_label("Connect");
    paste_row.append(&uri_entry);
    paste_row.append(&connect_btn);
    box_v.append(&paste_row);

    let close_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    close_row.set_halign(gtk4::Align::End);
    let close_btn = gtk4::Button::with_label("Close");
    close_row.append(&close_btn);
    box_v.append(&close_row);

    // Stop any running zbarcam child when dialog closes.
    {
        let cf = Arc::clone(&cancel_flag);
        dialog.connect_close_request(move |_| {
            cf.store(true, Ordering::Relaxed);
            glib::Propagation::Proceed
        });
    }
    {
        let dw = dialog.downgrade();
        let cf = Arc::clone(&cancel_flag);
        close_btn.connect_clicked(move |_| {
            cf.store(true, Ordering::Relaxed);
            if let Some(d) = dw.upgrade() {
                d.close();
            }
        });
    }

    // Paste URI Connect handler
    {
        let entry = uri_entry.clone();
        let status = status_lbl.clone();
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        let dw = dialog.downgrade();
        connect_btn.connect_clicked(move |_| {
            let text = entry.text().to_string();
            match c.lock().connect_from_pairing_uri(&text) {
                Ok(_) => {
                    render_from_controller(&c, &r);
                    if let Some(d) = dw.upgrade() {
                        d.close();
                    }
                }
                Err(err) => {
                    status.set_text(&err);
                    status.add_css_class("volhop-crit");
                }
            }
        });
    }

    // Webcam scan handler
    {
        let status = status_lbl.clone();
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        let cf = Arc::clone(&cancel_flag);
        let sa = Rc::clone(&scanning_active);
        let dw = dialog.downgrade();
        let wb = webcam_btn.clone();
        webcam_btn.connect_clicked(move |_| {
            if *sa.borrow() {
                cf.store(true, Ordering::Relaxed);
                *sa.borrow_mut() = false;
                wb.set_label("Scan with Webcam");
                status.set_text("Scan cancelled.");
                return;
            }
            cf.store(false, Ordering::Relaxed);
            *sa.borrow_mut() = true;
            wb.set_label("Stop Webcam");
            status.remove_css_class("volhop-crit");
            status.set_text("Hold Android QR in front of webcam…");

            let (tx, rx) = std::sync::mpsc::channel::<Result<String, String>>();
            let cf_bg = Arc::clone(&cf);
            std::thread::Builder::new()
                .name("volhop-qr-webcam".into())
                .spawn(move || {
                    let _ = tx.send(qr::scan_qr_from_webcam(cf_bg));
                })
                .ok();

            let status_cb = status.clone();
            let c_cb = Arc::clone(&c);
            let r_cb = Rc::clone(&r);
            let dw_cb = dw.clone();
            let sa_cb = Rc::clone(&sa);
            let wb_cb = wb.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || match rx.try_recv() {
                Ok(Ok(decoded)) => {
                    *sa_cb.borrow_mut() = false;
                    wb_cb.set_label("Scan with Webcam");
                    match c_cb.lock().connect_from_pairing_uri(&decoded) {
                        Ok(_) => {
                            render_from_controller(&c_cb, &r_cb);
                            if let Some(d) = dw_cb.upgrade() {
                                d.close();
                            }
                        }
                        Err(err) => {
                            status_cb.set_text(&format!("Scanned '{decoded}', but: {err}"));
                            status_cb.add_css_class("volhop-crit");
                        }
                    }
                    glib::ControlFlow::Break
                }
                Ok(Err(err)) => {
                    *sa_cb.borrow_mut() = false;
                    wb_cb.set_label("Scan with Webcam");
                    status_cb.set_text(&err);
                    if err != "Scan cancelled" {
                        status_cb.add_css_class("volhop-crit");
                    }
                    glib::ControlFlow::Break
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    *sa_cb.borrow_mut() = false;
                    wb_cb.set_label("Scan with Webcam");
                    glib::ControlFlow::Break
                }
            });
        });
    }

    // Image file picker handler
    {
        let status = status_lbl.clone();
        let c = Arc::clone(&controller);
        let r = Rc::clone(&refs);
        let dw = dialog.downgrade();
        image_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("QR Image Files"));
            filter.add_mime_type("image/png");
            filter.add_mime_type("image/jpeg");
            filter.add_mime_type("image/bmp");
            filter.add_mime_type("image/webp");
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let fd = gtk4::FileDialog::builder()
                .title("Select QR Code Image")
                .filters(&filters)
                .build();
            let parent_opt = dw.upgrade();
            let status_cb = status.clone();
            let c_cb = Arc::clone(&c);
            let r_cb = Rc::clone(&r);
            let dw_cb = dw.clone();
            fd.open(
                parent_opt.as_ref(),
                gtk4::gio::Cancellable::NONE,
                move |res| {
                    let Ok(file) = res else { return };
                    let Some(path) = file.path() else { return };
                    match qr::scan_qr_from_image(&path) {
                        Ok(decoded) => match c_cb.lock().connect_from_pairing_uri(&decoded) {
                            Ok(_) => {
                                render_from_controller(&c_cb, &r_cb);
                                if let Some(d) = dw_cb.upgrade() {
                                    d.close();
                                }
                            }
                            Err(err) => {
                                status_cb.set_text(&format!("Decoded '{decoded}', but: {err}"));
                                status_cb.add_css_class("volhop-crit");
                            }
                        },
                        Err(err) => {
                            status_cb.set_text(&err);
                            status_cb.add_css_class("volhop-crit");
                        }
                    }
                },
            );
        });
    }

    dialog.set_content(Some(&box_v));
    dialog.present();
}
