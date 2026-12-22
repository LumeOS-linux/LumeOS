// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Freedesktop / KDE System Tray (`org.kde.StatusNotifierItem` + `com.canonical.dbusmenu`)
//! for `lume-dived`.
//!
//! Appears directly in `lume-bar`'s topbar tray next to background apps:
//! - Left click: Show / Hide floating Lume Dive orb
//! - Middle click: Toggle live voice
//! - Right click menu: Show/Hide, Toggle Voice, Settings, Quit Lume Dive

use std::collections::HashMap;
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use lume_dive_core::protocol::ClientRequest;
use tokio::sync::mpsc;
use zbus::interface;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use crate::mcp_server::daemon_request;

const SNI_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const WATCHER_SERVICE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";

#[derive(Debug, Clone, Copy)]
enum TrayAction {
    ToggleHud,
    ToggleVoice,
    OpenSettings,
    Quit,
}

struct StatusNotifierItem {
    icon_theme_path: String,
    action_tx: mpsc::UnboundedSender<TrayAction>,
}

#[interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property, name = "Category")]
    fn category(&self) -> &str {
        "ApplicationStatus"
    }

    #[zbus(property, name = "Id")]
    fn id(&self) -> &str {
        "lume-dive"
    }

    #[zbus(property, name = "Title")]
    fn title(&self) -> &str {
        "Lume Dive"
    }

    #[zbus(property, name = "Status")]
    fn status(&self) -> &str {
        "Active"
    }

    #[zbus(property, name = "WindowId")]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property, name = "IconName")]
    fn icon_name(&self) -> &str {
        "lume-dive"
    }

    #[zbus(property, name = "IconThemePath")]
    fn icon_theme_path(&self) -> &str {
        &self.icon_theme_path
    }

    #[zbus(property, name = "ItemIsMenu")]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property, name = "Menu")]
    fn menu(&self) -> OwnedObjectPath {
        ObjectPath::from_static_str_unchecked(MENU_PATH).into()
    }

    #[zbus(property, name = "ToolTip")]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        (
            "lume-dive".to_string(),
            Vec::new(),
            "Lume Dive".to_string(),
            "AI Desktop Co-Pilot (click to show/hide)".to_string(),
        )
    }

    #[zbus(name = "Activate")]
    fn activate(&self, _x: i32, _y: i32) {
        let _ = self.action_tx.send(TrayAction::ToggleHud);
    }

    #[zbus(name = "SecondaryActivate")]
    fn secondary_activate(&self, _x: i32, _y: i32) {
        let _ = self.action_tx.send(TrayAction::ToggleVoice);
    }

    #[zbus(name = "ContextMenu")]
    fn context_menu(&self, _x: i32, _y: i32) {}

    #[zbus(name = "Scroll")]
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

type MenuProps = HashMap<String, OwnedValue>;
type MenuNode = (i32, MenuProps, Vec<OwnedValue>);

struct DiveDbusMenu {
    action_tx: mpsc::UnboundedSender<TrayAction>,
}

fn menu_item(id: i32, label: &str) -> OwnedValue {
    let mut props: MenuProps = HashMap::new();
    if let Ok(v) = OwnedValue::try_from(Value::from(label)) {
        props.insert("label".into(), v);
    }
    props.insert("enabled".into(), OwnedValue::from(true));
    props.insert("visible".into(), OwnedValue::from(true));
    let node: MenuNode = (id, props, Vec::new());
    OwnedValue::try_from(Value::from(node)).expect("valid menu node")
}

fn menu_separator(id: i32) -> OwnedValue {
    let mut props: MenuProps = HashMap::new();
    if let Ok(v) = OwnedValue::try_from(Value::from("separator")) {
        props.insert("type".into(), v);
    }
    props.insert("visible".into(), OwnedValue::from(true));
    let node: MenuNode = (id, props, Vec::new());
    OwnedValue::try_from(Value::from(node)).expect("valid menu separator")
}

#[interface(name = "com.canonical.dbusmenu")]
impl DiveDbusMenu {
    #[zbus(property, name = "Version")]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property, name = "Status")]
    fn status(&self) -> &str {
        "normal"
    }

    #[zbus(name = "AboutToShow")]
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(name = "GetLayout")]
    fn get_layout(
        &self,
        _parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuNode) {
        let mut root_props: MenuProps = HashMap::new();
        if let Ok(v) = OwnedValue::try_from(Value::from("submenu")) {
            root_props.insert("children-display".into(), v);
        }
        let children = vec![
            menu_item(1, "Show / Hide Lume Dive"),
            menu_item(2, "Toggle Voice"),
            menu_item(3, "Settings"),
            menu_separator(4),
            menu_item(5, "Quit Lume Dive"),
        ];
        (1, (0, root_props, children))
    }

    #[zbus(name = "Event")]
    fn event(&self, id: i32, event_id: &str, _data: Value<'_>, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        match id {
            1 => {
                let _ = self.action_tx.send(TrayAction::ToggleHud);
            }
            2 => {
                let _ = self.action_tx.send(TrayAction::ToggleVoice);
            }
            3 => {
                let _ = self.action_tx.send(TrayAction::OpenSettings);
            }
            5 => {
                let _ = self.action_tx.send(TrayAction::Quit);
            }
            _ => {}
        }
    }
}

/// Spawns the background SNI tray icon + DBusMenu task so Lume Dive stays accessible in `lume-bar`.
pub fn spawn_tray_icon() {
    if crate::session::reach("tray icon").is_err() {
        return;
    }
    tokio::spawn(async move {
        let (action_tx, mut action_rx) = mpsc::unbounded_channel::<TrayAction>();

        // Dispatch tray clicks cleanly onto our own daemon socket.
        tokio::spawn(async move {
            let sock = crate::session::daemon_socket();
            while let Some(action) = action_rx.recv().await {
                match action {
                    TrayAction::ToggleHud => {
                        let _ = daemon_request(&sock, &ClientRequest::HudToggle).await;
                    }
                    TrayAction::ToggleVoice => {
                        let _ = daemon_request(&sock, &ClientRequest::VoiceToggle).await;
                    }
                    TrayAction::OpenSettings => {
                        let _ = daemon_request(&sock, &ClientRequest::HudSettings).await;
                    }
                    TrayAction::Quit => {
                        let _ = daemon_request(&sock, &ClientRequest::VoiceStop).await;
                        let _ = daemon_request(&sock, &ClientRequest::Stop).await;
                        let _ = StdCommand::new("systemctl")
                            .args(["--user", "stop", "lume-dive.service", "lume-dived.service"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn();
                    }
                }
            }
        });

        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
        let icon_theme_path = format!("{home}/.local/share/icons/hicolor/scalable/apps");

        let conn = match zbus::Connection::session().await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("lume-dived tray: session D-Bus unavailable: {err}");
                return;
            }
        };

        let sni = StatusNotifierItem {
            icon_theme_path,
            action_tx: action_tx.clone(),
        };
        let menu = DiveDbusMenu { action_tx };

        if let Err(err) = conn.object_server().at(SNI_PATH, sni).await {
            log::warn!("lume-dived tray: failed to export SNI: {err}");
            return;
        }
        if let Err(err) = conn.object_server().at(MENU_PATH, menu).await {
            log::warn!("lume-dived tray: failed to export DBusMenu: {err}");
            return;
        }

        // Register with `org.kde.StatusNotifierWatcher` and periodically re-check in case
        // `lume-bar` restarts.
        let mut registered_once = false;
        let mut retry = tokio::time::interval(Duration::from_secs(6));
        loop {
            retry.tick().await;
            let res = conn
                .call_method(
                    Some(WATCHER_SERVICE),
                    WATCHER_PATH,
                    Some(WATCHER_IFACE),
                    "RegisterStatusNotifierItem",
                    &(SNI_PATH,),
                )
                .await;
            if res.is_ok() && !registered_once {
                log::info!("lume-dived tray: registered StatusNotifierItem in topbar tray");
                registered_once = true;
            }
        }
    });
}
