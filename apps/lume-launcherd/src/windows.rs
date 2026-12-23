//! Windows mode: the open windows, asked from Hyprland's request socket
//! (`j/clients`), filtered by a substring of the title or the class and
//! listed by name.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::util::collate;

/// The open windows, as the compositor tells them.
pub fn clients() -> Option<Vec<Value>> {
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
        let sub = match (known.is_empty(), ws != 0) {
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
    fn a_window_says_its_program_by_name_and_never_by_class() {
        let all = vec![
            client("0x1", "org.lumeos.Files", "Documents", 1),
            client("0x2", "an.unknown.Program", "Notes", 2),
            client("0x3", "org.lumeos.Files", "", 0),
            client("0x4", "an.unknown.Program", "", 0),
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
            has("Files", "Files", "/icons/files.png"),
            has("Notes", "workspace 2", "-"),
        ]);
        // Found by any of the three.
        assert_eq!(said("notes").len(), 1);
        assert_eq!(said("files").len(), 2);
        assert_eq!(said("unknown").len(), 2);
    }
}
