//! Windows mode: the open windows, asked from Hyprland's request socket
//! (`j/clients`), filtered by a substring of the title or the class and
//! listed by name.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::util::collate;

fn clients() -> Option<Vec<Value>> {
    let run = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let mut s = UnixStream::connect(format!("{run}/hypr/{sig}/.socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    s.write_all(b"j/clients").ok()?;
    let mut text = String::new();
    s.read_to_string(&mut text).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.as_array().cloned()
}

pub fn results(query: &str) -> Vec<Value> {
    let q = query.trim().to_lowercase();
    let mut rows: Vec<(String, Value)> = Vec::new();
    for c in clients().unwrap_or_default() {
        let address = c["address"].as_str().unwrap_or("");
        if address.is_empty() {
            continue;
        }
        let title = c["title"].as_str().unwrap_or("");
        let class = c["class"].as_str().unwrap_or("");
        if !q.is_empty() && !title.to_lowercase().contains(&q) && !class.to_lowercase().contains(&q) {
            continue;
        }
        let ws = c["workspace"]["id"].as_i64().unwrap_or(0);
        let name = if !title.is_empty() {
            title
        } else if !class.is_empty() {
            class
        } else {
            "(window)"
        };
        let sub = if ws != 0 { format!("{class}  ·  workspace {ws}") } else { class.to_string() };
        let ws_key = if ws != 0 { ws.to_string() } else { String::new() };
        rows.push((
            name.to_string(),
            json!({
                "kind": "running",
                // Everything the row paints: a window's title and class change
                // under a fixed address.
                "key": format!("win:{address}|{class}|{title}|{ws_key}"),
                "name": name, "sub": sub, "cls": class, "address": address,
            }),
        ));
    }
    rows.sort_by(|a, b| collate(&a.0, &b.0));
    rows.into_iter().map(|(_, v)| v).collect()
}
