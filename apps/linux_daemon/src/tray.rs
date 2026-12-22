//! Native D-Bus `org.kde.StatusNotifierItem` system tray service via `zbus = "5"`.

use std::collections::HashMap;
use std::sync::Arc;

use volhop_proto::TransportKind;
use parking_lot::Mutex;
use tokio::sync::mpsc::UnboundedSender;
use zbus::zvariant::Value;
use zbus::{connection, interface};

use crate::controller::AppController;

#[derive(Debug, Clone, Copy)]
pub enum TrayCommand {
    ShowWindow,
    SwitchWifi,
    SwitchBt,
    ToggleMute,
    Quit,
}

struct StatusNotifierItem {
    controller: Arc<Mutex<AppController>>,
    tx: UnboundedSender<TrayCommand>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &str {
        "volhop"
    }

    #[zbus(property)]
    fn title(&self) -> &str {
        "Volhop"
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &str {
        "io.volhop.Desktop"
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        let g = self.controller.lock();
        let s = g.snapshot();
        let body = format!(
            "{} | Wi-Fi {:.1} | BT {:.1} | {}",
            s.active_transport.label(),
            s.wifi_score.score,
            s.bt_score.score,
            if s.muted { "Muted" } else { "On" }
        );
        (
            "io.volhop.Desktop".to_string(),
            Vec::new(),
            "Volhop".to_string(),
            body,
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> zbus::zvariant::OwnedObjectPath {
        "/MenuBar".try_into().expect("valid object path")
    }

    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ShowWindow);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ToggleMute);
    }

    fn context_menu(&self, _x: i32, _y: i32) {
        let _ = self.tx.send(TrayCommand::ShowWindow);
    }

    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

struct DbusMenu {
    controller: Arc<Mutex<AppController>>,
    tx: UnboundedSender<TrayCommand>,
}

#[interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }

    fn get_layout(
        &self,
        _parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, (i32, HashMap<String, Value<'_>>, Vec<Value<'_>>)) {
        let (active, muted) = {
            let g = self.controller.lock();
            let s = g.snapshot();
            (s.active_transport, s.muted)
        };
        let items = vec![
            menu_item(1, "Show Window"),
            menu_item(
                2,
                if active == TransportKind::Wifi {
                    "✓ Use Wi-Fi (Active)"
                } else {
                    "Switch to Wi-Fi"
                },
            ),
            menu_item(
                3,
                if active == TransportKind::Bluetooth {
                    "✓ Use Bluetooth (Active)"
                } else {
                    "Switch to Bluetooth"
                },
            ),
            menu_item(4, if muted { "Unmute Audio" } else { "Mute Audio" }),
            menu_item(5, "Quit"),
        ];
        let mut root_props = HashMap::new();
        root_props.insert("children-display".to_string(), Value::from("submenu"));
        (1, (0, root_props, items))
    }

    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        let cmd = match id {
            1 => Some(TrayCommand::ShowWindow),
            2 => Some(TrayCommand::SwitchWifi),
            3 => Some(TrayCommand::SwitchBt),
            4 => Some(TrayCommand::ToggleMute),
            5 => Some(TrayCommand::Quit),
            _ => None,
        };
        if let Some(c) = cmd {
            let _ = self.tx.send(c);
        }
    }
}

fn menu_item<'a>(id: i32, label: &'a str) -> Value<'a> {
    let mut props: HashMap<String, Value<'a>> = HashMap::new();
    props.insert("label".to_string(), Value::from(label));
    props.insert("enabled".to_string(), Value::from(true));
    props.insert("visible".to_string(), Value::from(true));
    Value::from((id, props, Vec::<Value<'a>>::new()))
}

pub fn spawn_tray_service(
    controller: Arc<Mutex<AppController>>,
    tx: UnboundedSender<TrayCommand>,
) {
    std::thread::Builder::new()
        .name("volhop-tray-dbus".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(_) => return,
            };
            rt.block_on(async move {
                let sni = StatusNotifierItem {
                    controller: Arc::clone(&controller),
                    tx: tx.clone(),
                };
                let menu = DbusMenu { controller, tx };
                let bus_name = "org.kde.StatusNotifierItem-volhop";
                if let Ok(builder) = connection::Builder::session() {
                    if let Ok(b) = builder
                        .name(bus_name)
                        .and_then(|b| b.serve_at("/StatusNotifierItem", sni))
                        .and_then(|b| b.serve_at("/MenuBar", menu))
                    {
                        if let Ok(conn) = b.build().await {
                            let _ = conn
                                .call_method(
                                    Some("org.kde.StatusNotifierWatcher"),
                                    "/StatusNotifierWatcher",
                                    Some("org.kde.StatusNotifierWatcher"),
                                    "RegisterStatusNotifierItem",
                                    &(bus_name,),
                                )
                                .await;
                            std::future::pending::<()>().await;
                        }
                    }
                }
            });
        })
        .ok();
}
