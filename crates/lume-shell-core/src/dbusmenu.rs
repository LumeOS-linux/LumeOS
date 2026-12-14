//! DBusMenu (`com.canonical.dbusmenu`) client for system-tray items:
//! on-demand layout reads, item activation, and the "quit app" lookup
//! mirrored from the QML bar's `TrayEntry.qml`.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zbus::zvariant::{OwnedValue, Value};

const IFACE: &str = "com.canonical.dbusmenu";
const QUIT_RETRIES: usize = 5;
const QUIT_RETRY_DELAY: Duration = Duration::from_millis(150);

type RawNode = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

#[derive(Debug, Clone, PartialEq)]
pub struct MenuEntry {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub separator: bool,
    pub toggle: Option<(String, i32)>,
    pub icon_name: String,
    pub children: Vec<MenuEntry>,
}

fn has_menu(service: &str, menu_path: &str) -> bool {
    !service.is_empty() && !menu_path.is_empty() && menu_path != "/"
}

fn decode_node(val: OwnedValue) -> Option<RawNode> {
    let mut v = Value::from(val);
    while let Value::Value(inner) = v {
        v = *inner;
    }
    let Value::Structure(s) = v else { return None };
    let mut fields = s.into_fields().into_iter();
    let id = i32::try_from(fields.next()?).ok()?;
    let props = HashMap::<String, OwnedValue>::try_from(fields.next()?).ok()?;
    let children = Vec::<OwnedValue>::try_from(fields.next()?).ok()?;
    Some((id, props, children))
}

fn parse_entry((id, props, raw_children): RawNode) -> MenuEntry {
    let label = crate::dbus::s(&props, "label");
    let enabled = props
        .get("enabled")
        .and_then(|v| bool::try_from(v.try_clone().ok()?).ok())
        .unwrap_or(true);
    let visible = props
        .get("visible")
        .and_then(|v| bool::try_from(v.try_clone().ok()?).ok())
        .unwrap_or(true);
    let separator = crate::dbus::s(&props, "type") == "separator";
    let toggle_type = crate::dbus::s(&props, "toggle-type");
    let toggle = if toggle_type == "checkmark" || toggle_type == "radio" {
        let state = props
            .get("toggle-state")
            .and_then(|v| i32::try_from(v.try_clone().ok()?).ok())
            .unwrap_or(-1);
        Some((toggle_type, state))
    } else {
        None
    };
    let icon_name = crate::dbus::s(&props, "icon-name");
    let children = raw_children.into_iter().filter_map(decode_node).map(parse_entry).collect();
    MenuEntry { id, label, enabled, visible, separator, toggle, icon_name, children }
}

async fn menu_on(conn: &zbus::Connection, service: &str, menu_path: &str) -> Option<Vec<MenuEntry>> {
    if !has_menu(service, menu_path) {
        return None;
    }
    let _ = conn.call_method(Some(service), menu_path, Some(IFACE), "AboutToShow", &(0i32,)).await;
    let empty: &[&str] = &[];
    let reply = match conn
        .call_method(Some(service), menu_path, Some(IFACE), "GetLayout", &(0i32, -1i32, empty))
        .await
    {
        Ok(r) => r,
        Err(err) => {
            log::warn!("dbusmenu GetLayout on {service}{menu_path}: {err}");
            return None;
        }
    };
    let (_revision, root): (u32, RawNode) = match reply.body().deserialize() {
        Ok(v) => v,
        Err(err) => {
            log::warn!("dbusmenu GetLayout decode on {service}{menu_path}: {err}");
            return None;
        }
    };
    Some(root.2.into_iter().filter_map(decode_node).map(parse_entry).collect())
}

async fn menu_click_on(conn: &zbus::Connection, service: &str, menu_path: &str, id: i32) {
    if !has_menu(service, menu_path) {
        return;
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    let r = conn
        .call_method(Some(service), menu_path, Some(IFACE), "Event", &(id, "clicked", Value::from(0i32), timestamp))
        .await;
    if let Err(err) = r {
        log::warn!("dbusmenu Event({id}) on {service}{menu_path}: {err}");
    }
}

/// `GetLayout(0, -1, [])` of the item's menu; calls `AboutToShow(0)` first.
/// `None` when the item has no menu.
pub async fn menu(service: &str, menu_path: &str) -> Option<Vec<MenuEntry>> {
    if !has_menu(service, menu_path) {
        return None;
    }
    let conn = zbus::Connection::session().await.ok()?;
    menu_on(&conn, service, menu_path).await
}

/// `Event(id, "clicked", Variant(0i32), timestamp)`.
pub async fn menu_click(service: &str, menu_path: &str, id: i32) {
    if !has_menu(service, menu_path) {
        return;
    }
    let Ok(conn) = zbus::Connection::session().await else { return };
    menu_click_on(&conn, service, menu_path, id).await;
}

/// Normalized label like `TrayEntry.menuLabel`: lowercase, `'&'` and `'_'` removed, trimmed.
pub fn menu_label(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| c != '&' && c != '_').collect();
    cleaned.trim().to_lowercase()
}

/// The quit entry, by the QML's priority groups (exact match first, then substring):
/// `["quit","sair"]`, `["exit","encerrar","beenden","quitter","salir"]`, `["fechar","close"]`;
/// only enabled, visible, non-separator entries; searches the top level only (like the QML).
pub fn find_quit(entries: &[MenuEntry]) -> Option<i32> {
    const GROUPS: &[&[&str]] = &[
        &["quit", "sair"],
        &["exit", "encerrar", "beenden", "quitter", "salir"],
        &["fechar", "close"],
    ];
    let usable: Vec<(i32, String)> = entries
        .iter()
        .filter(|e| e.enabled && e.visible && !e.separator)
        .map(|e| (e.id, menu_label(&e.label)))
        .collect();
    for group in GROUPS {
        // 1st: exact match (avoids variants like Teams' "Quit (Clear Storage)").
        for (id, label) in &usable {
            if group.iter().any(|&term| label == term) {
                return Some(*id);
            }
        }
        // 2nd: substring match (covers "Quit Discord", "Sair do WhatsApp", etc.).
        for (id, label) in &usable {
            if group.iter().any(|&term| label.contains(term)) {
                return Some(*id);
            }
        }
    }
    None
}

/// Loads the menu, retries up to 5 times 150 ms apart while it comes back empty,
/// and clicks the quit entry. Returns `false` when there is none (the caller then
/// shows the native menu).
pub async fn quit_app(service: &str, menu_path: &str) -> bool {
    if !has_menu(service, menu_path) {
        return false;
    }
    let Ok(conn) = zbus::Connection::session().await else { return false };
    for attempt in 0..=QUIT_RETRIES {
        let Some(entries) = menu_on(&conn, service, menu_path).await else {
            return false;
        };
        if let Some(id) = find_quit(&entries) {
            menu_click_on(&conn, service, menu_path, id).await;
            return true;
        }
        if !entries.is_empty() || attempt == QUIT_RETRIES {
            return false;
        }
        tokio::time::sleep(QUIT_RETRY_DELAY).await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::StructureBuilder;

    fn entry(id: i32, label: &str) -> MenuEntry {
        MenuEntry {
            id,
            label: label.to_string(),
            enabled: true,
            visible: true,
            separator: false,
            toggle: None,
            icon_name: String::new(),
            children: Vec::new(),
        }
    }

    #[test]
    fn menu_label_normalizes_accelerators_case_and_whitespace() {
        assert_eq!(menu_label("_Quit"), "quit");
        assert_eq!(menu_label("&Sair"), "sair");
        assert_eq!(menu_label("  _Quit & Exit  "), "quit  exit");
        assert_eq!(menu_label("  _  &Sair do WhatsApp  "), "sair do whatsapp");
        assert_eq!(menu_label("Quit (Clear Storage)"), "quit (clear storage)");
        assert_eq!(menu_label(""), "");
    }

    #[test]
    fn find_quit_prefers_exact_quit_over_teams_clear_storage() {
        let items = vec![
            entry(1, "Open"),
            entry(2, "Quit (Clear Storage)"),
            entry(3, "_Quit"),
        ];
        assert_eq!(find_quit(&items), Some(3));
    }

    #[test]
    fn find_quit_matches_whatsapp_by_substring() {
        let items = vec![entry(1, "Abrir"), entry(2, "Sair do WhatsApp")];
        assert_eq!(find_quit(&items), Some(2));
    }

    #[test]
    fn find_quit_uses_fechar_only_without_quit_or_exit() {
        let with_exit = vec![entry(1, "Fechar janela"), entry(2, "Exit app")];
        assert_eq!(find_quit(&with_exit), Some(2));

        let with_encerrar = vec![entry(1, "Fechar"), entry(2, "&Encerrar")];
        assert_eq!(find_quit(&with_encerrar), Some(2));

        let only_fechar = vec![entry(1, "Abrir"), entry(2, "Fechar janela")];
        assert_eq!(find_quit(&only_fechar), Some(2));
    }

    #[test]
    fn find_quit_supports_localized_exit_terms() {
        assert_eq!(find_quit(&[entry(1, "Beenden")]), Some(1));
        assert_eq!(find_quit(&[entry(2, "Quitter")]), Some(2));
        assert_eq!(find_quit(&[entry(3, "&Salir")]), Some(3));
        assert_eq!(find_quit(&[entry(4, "Close")]), Some(4));
    }

    #[test]
    fn find_quit_skips_disabled_hidden_separators_and_submenus() {
        let mut disabled = entry(1, "Quit");
        disabled.enabled = false;

        let mut hidden = entry(2, "Quit");
        hidden.visible = false;

        let mut sep = entry(3, "Quit");
        sep.separator = true;

        let mut submenu = entry(4, "More");
        submenu.children = vec![entry(5, "Quit")];

        assert_eq!(find_quit(&[disabled, hidden, sep, submenu]), None);
    }

    #[test]
    fn decode_and_parse_entry_reads_properties_defaults_and_submenus() {
        use zbus::zvariant::serialized::Context;
        use zbus::zvariant::{Endian, to_bytes};

        let mut leaf_props: HashMap<String, Value<'_>> = HashMap::new();
        leaf_props.insert("label".into(), Value::from("_Quit"));
        leaf_props.insert("toggle-type".into(), Value::from("checkmark"));
        leaf_props.insert("toggle-state".into(), Value::from(1i32));
        leaf_props.insert("icon-name".into(), Value::from("application-exit"));
        let leaf = StructureBuilder::new()
            .add_field(7i32)
            .add_field(leaf_props)
            .add_field(Vec::<Value<'_>>::new())
            .build()
            .unwrap();

        let mut submenu_props: HashMap<String, Value<'_>> = HashMap::new();
        submenu_props.insert("label".into(), Value::from("File"));
        submenu_props.insert("children-display".into(), Value::from("submenu"));
        let submenu = StructureBuilder::new()
            .add_field(1i32)
            .add_field(submenu_props)
            .add_field(vec![Value::from(leaf)])
            .build()
            .unwrap();

        let mut sep_props: HashMap<String, Value<'_>> = HashMap::new();
        sep_props.insert("type".into(), Value::from("separator"));
        let sep = StructureBuilder::new()
            .add_field(2i32)
            .add_field(sep_props)
            .add_field(Vec::<Value<'_>>::new())
            .build()
            .unwrap();

        let mut hidden_props: HashMap<String, Value<'_>> = HashMap::new();
        hidden_props.insert("label".into(), Value::from("Hidden"));
        hidden_props.insert("enabled".into(), Value::from(false));
        hidden_props.insert("visible".into(), Value::from(false));
        hidden_props.insert("toggle-type".into(), Value::from("radio"));
        hidden_props.insert("toggle-state".into(), Value::from(0i32));
        let hidden = StructureBuilder::new()
            .add_field(3i32)
            .add_field(hidden_props)
            .add_field(Vec::<Value<'_>>::new())
            .build()
            .unwrap();

        // Roundtrip through actual D-Bus wire encoding of GetLayout's (u(ia{sv}av)).
        let root_wire = (
            1u32,
            (
                0i32,
                HashMap::<String, Value<'_>>::new(),
                vec![Value::from(submenu), Value::from(sep), Value::from(hidden)],
            ),
        );
        let ctxt = Context::new_dbus(Endian::Little, 0);
        let bytes = to_bytes(ctxt, &root_wire).expect("encode dbusmenu layout");
        let (rev, root): (u32, RawNode) = bytes.deserialize().expect("decode dbusmenu layout").0;
        assert_eq!(rev, 1);

        let entries: Vec<MenuEntry> = root.2.into_iter().filter_map(decode_node).map(parse_entry).collect();
        assert_eq!(entries.len(), 3);

        assert_eq!(entries[0].id, 1);
        assert_eq!(entries[0].label, "File");
        assert!(entries[0].enabled);
        assert!(entries[0].visible);
        assert!(!entries[0].separator);
        assert_eq!(entries[0].toggle, None);
        assert_eq!(entries[0].children.len(), 1);
        assert_eq!(entries[0].children[0].id, 7);
        assert_eq!(entries[0].children[0].label, "_Quit");
        assert_eq!(entries[0].children[0].toggle, Some(("checkmark".to_string(), 1)));
        assert_eq!(entries[0].children[0].icon_name, "application-exit");

        assert_eq!(entries[1].id, 2);
        assert!(entries[1].separator);
        assert!(entries[1].enabled);
        assert!(entries[1].visible);

        assert_eq!(entries[2].id, 3);
        assert!(!entries[2].enabled);
        assert!(!entries[2].visible);
        assert_eq!(entries[2].toggle, Some(("radio".to_string(), 0)));
    }
}
