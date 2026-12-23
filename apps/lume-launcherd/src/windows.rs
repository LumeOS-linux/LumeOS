//! Windows mode: the open windows, asked from the compositor (lume-comp, or
//! Hyprland's request socket, `j/clients`), filtered by a substring of the
//! title or the class and listed by name.

use lume_wm::{CompositorKind, WmState};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use crate::util::collate;

/// How long the compositor has to answer: the person is typing.
const PATIENCE: Duration = Duration::from_millis(500);

/// The open windows, as the compositor tells them.
pub fn clients() -> Option<Vec<Value>> {
    let lume_comp = || of_lume_comp(lume_wm::lume_comp::socket_path(), PATIENCE);
    first_of(lume_wm::detect_compositor(), lume_comp, of_hyprland)
}

/// This program may outlive the session it was started in, with the variables of
/// that one: a compositor that does not answer is not the last word.
fn first_of<T>(kind: CompositorKind, lume_comp: impl FnOnce() -> Option<T>, hyprland: impl FnOnce() -> Option<T>) -> Option<T> {
    match kind {
        CompositorKind::LumeComp => lume_comp().or_else(hyprland),
        _ => hyprland().or_else(lume_comp),
    }
}

/// lume-wm waits for longer than that. Its thread ends by itself.
fn of_lume_comp(socket: PathBuf, patience: Duration) -> Option<Vec<Value>> {
    let (told, answer) = mpsc::channel();
    std::thread::spawn(move || told.send(lume_wm::lume_comp::snapshot_blocking_at(&socket)));
    Some(as_clients(&answer.recv_timeout(patience).ok()?.ok()?))
}

/// In Hyprland's words, those of [`results`].
fn as_clients(state: &WmState) -> Vec<Value> {
    let client = |w: &lume_wm::WmWindow| {
        json!({ "address": w.id, "class": w.app_id, "title": w.title, "workspace": { "id": w.workspace_id } })
    };
    state.windows.iter().map(client).collect()
}

fn of_hyprland() -> Option<Vec<Value>> {
    let run = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let mut s = UnixStream::connect(format!("{run}/hypr/{sig}/.socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    s.write_all(b"j/clients").ok()?;
    let mut text = String::new();
    s.read_to_string(&mut text).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.as_array().cloned()
}

/// The program a window is of.
pub struct Program {
    pub name: String,
    pub icon_file: Option<String>,
}

/// `whose` knows a program by a window's class. Of one it does not know, the
/// class is not shown: it is for programs to read.
pub fn results(clients: Vec<Value>, query: &str, whose: impl Fn(&str) -> Option<Program>) -> Vec<Value> {
    let q = query.trim().to_lowercase();
    let mut rows: Vec<(String, Value)> = Vec::new();
    for c in clients {
        let address = c["address"].as_str().unwrap_or("");
        if address.is_empty() {
            continue;
        }
        let title = c["title"].as_str().unwrap_or("");
        let class = c["class"].as_str().unwrap_or("");
        let program = whose(class);
        let known = program.as_ref().map(|p| p.name.as_str()).unwrap_or("");
        if !q.is_empty() && ![title, class, known].iter().any(|s| s.to_lowercase().contains(&q)) {
            continue;
        }
        let ws = c["workspace"]["id"].as_i64().unwrap_or(0);
        let name = if !title.is_empty() {
            title
        } else if !known.is_empty() {
            known
        } else {
            "(window)"
        };
        // A title that is the program's name says it already.
        let sub = match (known.is_empty() || name.to_lowercase() == known.to_lowercase(), ws != 0) {
            (false, true) => format!("{known}  ·  workspace {ws}"),
            (false, false) => known.to_string(),
            (true, true) => format!("workspace {ws}"),
            (true, false) => String::new(),
        };
        let ws_key = if ws != 0 { ws.to_string() } else { String::new() };
        let mut row = json!({
            "kind": "running",
            // Everything the row paints: a window's title and class change
            // under a fixed address.
            "key": format!("win:{address}|{class}|{known}|{title}|{ws_key}"),
            "name": name, "sub": sub, "cls": class, "address": address,
        });
        if let Some(f) = program.as_ref().and_then(|p| p.icon_file.as_ref()) {
            row["iconFile"] = json!(f);
        }
        rows.push((name.to_string(), row));
    }
    rows.sort_by(|a, b| collate(&a.0, &b.0));
    rows.into_iter().map(|(_, v)| v).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whose(class: &str) -> Option<Program> {
        (class == "org.lumeos.Files").then(|| Program { name: "Files".into(), icon_file: Some("/icons/files.png".into()) })
    }

    fn client(address: &str, class: &str, title: &str, ws: i64) -> Value {
        json!({ "address": address, "class": class, "title": title, "workspace": { "id": ws } })
    }

    #[test]
    fn lume_comp_tells_its_windows_and_is_not_waited_for() {
        use std::io::{BufRead, BufReader};
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("lume-launcherd-windows-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // Nothing there, and at once.
        assert!(of_lume_comp(path.clone(), Duration::from_secs(5)).is_none());

        let listener = UnixListener::bind(&path).unwrap();
        let comp = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut asked = String::new();
            BufReader::new(conn.try_clone().unwrap()).read_line(&mut asked).unwrap();
            assert_eq!(asked.trim(), r#"{"op":"snapshot"}"#);
            let windows = json!([
                { "id": "7", "app_id": "org.lumeos.Files", "title": "Documents", "workspace_id": 2 },
                { "id": "9", "app_id": "an.unknown.Program", "title": "Notes", "workspace_id": 1, "minimized": true },
            ]);
            writeln!(conn, "{}", json!({ "ok": true, "state": { "windows": windows } })).unwrap();
            // The second one is taken, and never answered.
            listener.accept().unwrap()
        });
        let rows = results(of_lume_comp(path.clone(), Duration::from_secs(5)).unwrap(), "", whose);
        let said = |r: &Value| ["name", "sub", "address"].map(|k| r[k].as_str().unwrap().to_string());
        assert_eq!(said(&rows[0]), ["Documents", "Files  ·  workspace 2", "7"]);
        assert_eq!(said(&rows[1]), ["Notes", "workspace 1", "9"]);

        let since = std::time::Instant::now();
        assert!(of_lume_comp(path.clone(), Duration::from_millis(50)).is_none());
        assert!(since.elapsed() < Duration::from_secs(1), "{:?}", since.elapsed());
        drop(comp.join().unwrap());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_other_compositor_is_asked_when_the_first_is_gone() {
        use CompositorKind::{Hyprland, LumeComp, Unknown};
        let ask = |kind, lume: Option<&'static str>, hypr| first_of(kind, || lume, || hypr);
        assert_eq!(ask(LumeComp, Some("lume"), Some("hypr")), Some("lume"));
        assert_eq!(ask(LumeComp, None, Some("hypr")), Some("hypr"));
        assert_eq!(ask(Hyprland, Some("lume"), Some("hypr")), Some("hypr"));
        assert_eq!(ask(Hyprland, Some("lume"), None), Some("lume"), "left from a session of Hyprland");
        assert_eq!(ask(Unknown, Some("lume"), None), Some("lume"));
        assert_eq!(ask(Unknown, None, None), None);
    }

    #[test]
    fn a_window_says_its_program_by_name_and_never_by_class() {
        let all = vec![
            client("0x1", "org.lumeos.Files", "Documents", 1),
            client("0x2", "an.unknown.Program", "Notes", 2),
            client("0x3", "org.lumeos.Files", "", 0),
            client("0x4", "an.unknown.Program", "", 0),
            client("0x5", "org.lumeos.Files", "", 3),
            client("0x6", "org.lumeos.Files", "files", 4),
        ];
        let said = |q: &str| {
            let text = |r: &Value, k: &str| r[k].as_str().unwrap_or("-").to_string();
            results(all.clone(), q, whose).iter().map(|r| (text(r, "name"), text(r, "sub"), text(r, "iconFile"))).collect::<Vec<_>>()
        };
        let has = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        let mut every = said("");
        every.sort();
        assert_eq!(every, [
            has("(window)", "", "-"),
            has("Documents", "Files  ·  workspace 1", "/icons/files.png"),
            // Its name once, when the title is none or that one.
            has("Files", "", "/icons/files.png"),
            has("Files", "workspace 3", "/icons/files.png"),
            has("Notes", "workspace 2", "-"),
            has("files", "workspace 4", "/icons/files.png"),
        ]);
        // Found by any of the three.
        assert_eq!(said("notes").len(), 1);
        assert_eq!(said("files").len(), 4);
        assert_eq!(said("unknown").len(), 2);
    }
}
