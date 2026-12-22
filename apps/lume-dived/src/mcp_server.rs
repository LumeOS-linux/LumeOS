// SPDX-License-Identifier: GPL-3.0-or-later
//! Embedded MCP (Model Context Protocol) JSON-RPC 2.0 server over `stdio` (`lume-dived --mcp`).
//!
//! Bridges MCP tool calls (`dive_context`, `dive_see`, `dive_guide`, `dive_clear_overlay`,
//! `dive_act_batch`, `dive_window_action`) to the resident `lume-dived` Unix socket so
//! every tool call updates the live HUD and Guide Canvas and enforces compositor safety.

use std::io;
use std::path::Path;

use lume_dive_core::overlay::OverlayItem;
use lume_dive_core::protocol::{ClientRequest, DaemonReply};
use lume_wm::WmAction;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs the MCP JSON-RPC 2.0 server on stdin/stdout until EOF.
pub async fn run_stdio_server() -> io::Result<()> {
    let sock = crate::session::daemon_socket();
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = jsonrpc_error(Value::Null, -32700, &format!("Parse error: {err}"));
                write_json_line(&mut stdout, &resp).await?;
                continue;
            }
        };

        if let Some(resp) = handle_jsonrpc_message(&sock, req).await {
            write_json_line(&mut stdout, &resp).await?;
        }
    }
    Ok(())
}

async fn write_json_line(out: &mut tokio::io::Stdout, val: &Value) -> io::Result<()> {
    let mut line = serde_json::to_string(val).map_err(io::Error::other)?;
    line.push('\n');
    out.write_all(line.as_bytes()).await?;
    out.flush().await
}

/// Dispatches a single MCP JSON-RPC 2.0 request/notification.
pub async fn handle_jsonrpc_message(sock: &Path, msg: Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    // Notifications carry no `id` and expect no reply.
    let id = id?;

    let resp = match method {
        "initialize" => jsonrpc_result(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "lume-dive",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }),
        ),
        "ping" => jsonrpc_result(id, json!({})),
        "tools/list" => jsonrpc_result(id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call_tool(sock, name, args).await {
                Ok(result) => jsonrpc_result(id, result),
                Err(err) => jsonrpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": err }],
                        "isError": true
                    }),
                ),
            }
        }
        other => jsonrpc_error(id, -32601, &format!("Method not found: {other}")),
    };

    Some(resp)
}

pub fn tool_definitions() -> Value {
    json!([
        {
            "name": "dive_context",
            "description": "Inspect live LumeOS desktop state: connected monitors (logical coordinates & scale), workspaces, windows (id, app_id, title, geometry, focus), and optional AT-SPI interactive UI elements of the focused app. Prefer calling this before taking a screenshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_a11y": {
                        "type": "boolean",
                        "description": "Also list the clickable elements of the focused window with ids for dive_act_batch. Set true before clicking anything."
                    }
                }
            }
        },
        {
            "name": "dive_see",
            "description": "Capture the window in front as a compact JPEG image with logical coordinate metadata so you can inspect visual UI state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window_id": {
                        "type": "string",
                        "description": "Only the window in front can be seen: focus another one first."
                    },
                    "max_dim": {
                        "type": "integer",
                        "description": "Maximum pixel dimension (320..2560, default 1280)."
                    }
                }
            }
        },
        {
            "name": "dive_guide",
            "description": "Draw click-through GPU guide annotations (ghost_cursor, arrow, highlight_box, click_pulse, tooltip) in global logical desktop coordinates. Works in both Guide and Act modes without stealing focus.",
            "inputSchema": {
                "type": "object",
                "required": ["items"],
                "properties": {
                    "clear_previous": {
                        "type": "boolean",
                        "description": "Clear existing annotations before adding new ones (default: false)."
                    },
                    "items": {
                        "type": "array",
                        "description": "Array of overlay items with `kind`: ghost_cursor | arrow | highlight_box | click_pulse | tooltip.",
                        "items": { "type": "object" }
                    }
                }
            }
        },
        {
            "name": "dive_clear_overlay",
            "description": "Remove all currently displayed Lume Dive guide annotations from the screen.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "dive_act_batch",
            "description": "Execute a fast batched sequence of synthetic pointer, click, scroll, key combo, or UTF-8 text operations with a live visible Skydive agent cursor. Requires Act mode.",
            "inputSchema": {
                "type": "object",
                "required": ["ops"],
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "Short human-readable label displayed next to the agent cursor (e.g. 'Clicking search box', 'Scrolling down')."
                    },
                    "coord_space": {
                        "type": "string",
                        "enum": ["capture", "norm1000", "global"],
                        "description": "Only for ops that use x,y: 'capture' = pixels of the latest dive_see image, 'norm1000' = 0..1000 on that image, 'global' = logical desktop px."
                    },
                    "ops": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "description": "Steps run in order and stop at the first error.",
                        "items": {
                            "type": "object",
                            "required": ["type"],
                            "properties": {
                                "type": { "type": "string", "enum": ["click", "type_text", "key_combo", "scroll", "hover"] },
                                "element": { "type": "integer", "description": "PREFERRED: element id from dive_context (include_a11y) or a previous result. Exact, no aiming needed." },
                                "target": { "type": "string", "description": "Short visual description when the element is not listed; a vision specialist locates it." },
                                "x": { "type": "number", "description": "Last resort, with coord_space." },
                                "y": { "type": "number" },
                                "text": { "type": "string", "description": "type_text: replaces the content of a single-line field." },
                                "submit": { "type": "boolean", "description": "type_text: press Enter afterwards." },
                                "keys": { "type": "array", "items": { "type": "string" } },
                                "dx": { "type": "number" },
                                "dy": { "type": "number", "description": "scroll: pixels of the page, positive is down. One step is enough, it glides there by itself." },
                                "to": { "type": "string", "enum": ["start", "end"], "description": "scroll: go on until the page starts or ends, instead of dy." },
                                "speed": { "type": "string", "enum": ["slow", "normal", "fast"], "description": "scroll: slow is a reading pace." },
                                "button": { "type": "string", "enum": ["left", "right", "middle"] },
                                "count": { "type": "integer", "minimum": 1, "maximum": 3 }
                            }
                        }
                    }
                }
            }
        },
        {
            "name": "dive_open",
            "description": "FASTEST way to open a web URL, search Google, or launch a desktop app (e.g. chrome, firefox, lume-files). Terminals never open. Requires Act mode. Use this instead of clicking icons whenever the user asks to open an app or search the web!",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "http(s) URL to open (e.g. 'https://www.google.com/search?q=notebooks')."
                    },
                    "app": {
                        "type": "string",
                        "description": "Optional app: a Lume app (lume-files, lume-edit, lume-calc, lume-viewer, lume-player, lume-settings), a browser (chrome, firefox, chromium, brave) or an alias the user saved. Nothing else opens. If omitted with url, uses the default browser."
                    }
                }
            }
        },
        {
            "name": "dive_window_action",
            "description": "Perform a native lume-comp window management action: focus_window, focus_workspace, close_window, minimize_window, restore_window, move_window_to_workspace, toggle_float, toggle_fullscreen. When the user names a window by its title, use focus_by_name with `words` copied from their request: it works once per request, and only when one single window has them in its title.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "oneOf": [
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "focus_window" }, "id": { "type": "string" } } },
                            { "type": "object", "required": ["type", "words"], "properties": { "type": { "const": "focus_by_name" }, "words": { "type": "string" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "focus_workspace" }, "id": { "type": "integer" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "close_window" }, "id": { "type": "string" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "minimize_window" }, "id": { "type": "string" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "restore_window" }, "id": { "type": "string" } } },
                            { "type": "object", "required": ["type", "id", "workspace"], "properties": { "type": { "const": "move_window_to_workspace" }, "id": { "type": "string" }, "workspace": { "type": "integer" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "toggle_float" }, "id": { "type": "string" } } },
                            { "type": "object", "required": ["type", "id"], "properties": { "type": { "const": "toggle_fullscreen" }, "id": { "type": "string" } } }
                        ]
                    }
                }
            }
        }
    ])
}

async fn call_tool(sock: &Path, name: &str, args: Value) -> Result<Value, String> {
    match name {
        "dive_context" => {
            let include_a11y = args
                .get("include_a11y")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let reply = daemon_request(sock, &ClientRequest::McpContext { include_a11y }).await?;
            let text = serde_json::to_string_pretty(&reply.payload.unwrap_or(Value::Null))
                .unwrap_or_else(|_| "{}".to_string());
            Ok(json!({
                "content": [{ "type": "text", "text": text }]
            }))
        }
        "dive_see" => {
            let window_id = args
                .get("window_id")
                .and_then(Value::as_str)
                .map(String::from);
            let max_dim = args
                .get("max_dim")
                .and_then(Value::as_u64)
                .map(|v| v as u32);
            let reply = daemon_request(
                sock,
                &ClientRequest::McpCapture { window_id, max_dim },
            )
            .await?;
            let payload = reply
                .payload
                .ok_or_else(|| "daemon returned empty capture payload".to_string())?;
            let b64 = payload
                .get("base64")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mime = payload
                .get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("image/jpeg")
                .to_string();
            let meta = json!({
                "target": payload.get("target"),
                "coord_hint": "To click, prefer element ids from dive_context(include_a11y=true) or `target` descriptions. If you must use pixels of THIS image, pass coord_space='capture'.",
                "image_width": payload.get("width"),
                "image_height": payload.get("height"),
                "logical_x": payload.get("logical_x"),
                "logical_y": payload.get("logical_y"),
                "logical_width": payload.get("logical_width"),
                "logical_height": payload.get("logical_height"),
            });
            Ok(json!({
                "content": [
                    {
                        "type": "text",
                        "text": serde_json::to_string(&meta).unwrap_or_default()
                    },
                    {
                        "type": "image",
                        "data": b64,
                        "mimeType": mime
                    }
                ]
            }))
        }
        "dive_guide" => {
            let clear_previous = args
                .get("clear_previous")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let raw_items = args
                .get("items")
                .cloned()
                .ok_or_else(|| "missing required 'items' array".to_string())?;
            let items: Vec<OverlayItem> = serde_json::from_value(raw_items)
                .map_err(|e| format!("invalid overlay items: {e}"))?;
            if clear_previous {
                let _ = daemon_request(sock, &ClientRequest::OverlayClear).await;
            }
            let count = items.len();
            daemon_request(sock, &ClientRequest::OverlayAdd { items }).await?;
            Ok(json!({
                "content": [{ "type": "text", "text": format!("Displayed {count} guide annotation(s).") }]
            }))
        }
        "dive_clear_overlay" => {
            daemon_request(sock, &ClientRequest::OverlayClear).await?;
            Ok(json!({
                "content": [{ "type": "text", "text": "Cleared all guide annotations." }]
            }))
        }
        "dive_act_batch" => {
            let raw_ops = args
                .get("ops")
                .cloned()
                .ok_or_else(|| "missing required 'ops' array".to_string())?;
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(String::from);
            let coord_space = args
                .get("coord_space")
                .and_then(Value::as_str)
                .map(String::from);
            let steps = raw_ops.as_array().cloned().ok_or("'ops' must be an array")?;
            let reply = daemon_request(sock, &ClientRequest::McpSteps { steps, reason, coord_space }).await?;
            Ok(json!({
                "content": [{ "type": "text", "text": reply.payload.unwrap_or_default().to_string() }]
            }))
        }
        "dive_open" => {
            let url = args.get("url").and_then(Value::as_str).map(String::from);
            let app = args.get("app").and_then(Value::as_str).map(String::from);
            // The model gives no arguments: the app gets only an address (B1).
            let extra_args: Vec<String> = Vec::new();
            if url.is_none() && app.is_none() {
                return Err("dive_open requires at least 'url' or 'app'".to_string());
            }
            let reply = daemon_request(
                sock,
                &ClientRequest::McpOpen {
                    url,
                    app,
                    args: extra_args,
                },
            )
            .await?;
            let detail = reply
                .payload
                .and_then(|p| p.get("launched").and_then(Value::as_str).map(String::from))
                .unwrap_or_else(|| "Launched.".to_string());
            Ok(json!({
                "content": [{ "type": "text", "text": detail }]
            }))
        }
        "dive_window_action" => {
            let raw_action = args
                .get("action")
                .cloned()
                .ok_or_else(|| "missing required 'action' object".to_string())?;
            if let Some(words) = crate::privacy::focus_by_name(&raw_action) {
                daemon_request(sock, &ClientRequest::McpFocusNamed { words }).await?;
                return Ok(json!({ "content": [{ "type": "text", "text": "Window action executed." }] }));
            }
            // Accept both canonical WmAction objects AND flat shorthand like {"action":"focus","window_id":"win-20"}.
            let action: WmAction = if let Some(shorthand) = raw_action.as_str() {
                let win_id = args
                    .get("window_id")
                    .or_else(|| args.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match shorthand.to_ascii_lowercase().as_str() {
                    "focus" | "focus_window" => WmAction::FocusWindow { id: win_id },
                    "close" | "close_window" => WmAction::CloseWindow { id: win_id },
                    "minimize" | "minimize_window" => WmAction::MinimizeWindow { id: win_id },
                    "restore" | "restore_window" => WmAction::RestoreWindow { id: win_id },
                    "toggle_float" | "float" => WmAction::ToggleFloat { id: win_id },
                    "toggle_fullscreen" | "fullscreen" => WmAction::ToggleFullscreen { id: win_id },
                    other => return Err(format!("unknown shorthand window action '{other}'")),
                }
            } else {
                serde_json::from_value(raw_action)
                    .map_err(|e| format!("invalid action: {e}"))?
            };
            // Disallow arbitrary shell exec or display/input config changes from MCP window tool.
            match &action {
                WmAction::FocusWindow { .. }
                | WmAction::FocusWorkspace { .. }
                | WmAction::CloseWindow { .. }
                | WmAction::MinimizeWindow { .. }
                | WmAction::RestoreWindow { .. }
                | WmAction::MoveWindowToWorkspace { .. }
                | WmAction::ToggleFloat { .. }
                | WmAction::ToggleFullscreen { .. } => {}
                other => {
                    return Err(format!(
                        "window action {:?} is not permitted via dive_window_action",
                        other
                    ));
                }
            }
            daemon_request(sock, &ClientRequest::McpWindowAction { action }).await?;
            Ok(json!({
                "content": [{ "type": "text", "text": "Window action executed." }]
            }))
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

/// Sends one request to the resident `lume-dived` Unix socket and parses the reply.
pub async fn daemon_request(sock: &Path, req: &ClientRequest) -> Result<DaemonReply, String> {
    let mut stream = UnixStream::connect(sock)
        .await
        .map_err(|e| format!("lume-dived is not running at {}: {e}", sock.display()))?;
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("socket write failed: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("socket flush failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut reply_line = String::new();
    let n = reader
        .read_line(&mut reply_line)
        .await
        .map_err(|e| format!("socket read failed: {e}"))?;
    if n == 0 {
        return Err("lume-dived closed connection before replying".to_string());
    }
    let reply: DaemonReply = serde_json::from_str(reply_line.trim())
        .map_err(|e| format!("invalid reply from lume-dived: {e}"))?;
    if reply.ok {
        Ok(reply)
    } else {
        Err(reply
            .error
            .unwrap_or_else(|| "lume-dived returned error".to_string()))
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    async fn mcp_initialize_and_tools_list() {
        let sock = PathBuf::from("/tmp/nonexistent-lume-dive-test.sock");
        let init = handle_jsonrpc_message(
            &sock,
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        )
        .await
        .unwrap();
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["serverInfo"]["name"], "lume-dive");

        let list = handle_jsonrpc_message(
            &sock,
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        )
        .await
        .unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "dive_context"));
        assert!(tools.iter().any(|t| t["name"] == "dive_see"));
        assert!(tools.iter().any(|t| t["name"] == "dive_guide"));
        assert!(tools.iter().any(|t| t["name"] == "dive_act_batch"));

        assert!(list.to_string().contains("focus_by_name"));

        // Notification returns None.
        let notif = handle_jsonrpc_message(
            &sock,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        assert!(notif.is_none());
    }

    #[tokio::test]
    async fn a_window_by_its_title_is_asked_of_the_daemon_by_words_alone() {
        let dir = std::env::temp_dir().join(format!("lume-dived-mcp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("dive.sock");
        let _ = std::fs::remove_file(&sock);
        let daemon = tokio::net::UnixListener::bind(&sock).unwrap();
        let asked = tokio::spawn(async move {
            let (stream, _) = daemon.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let line = BufReader::new(read).lines().next_line().await.unwrap().unwrap();
            write.write_all(b"{\"ok\":true}\n").await.unwrap();
            line
        });
        let action = json!({ "action": { "type": "focus_by_name", "words": "mapa" } });
        let answer = tokio::time::timeout(std::time::Duration::from_secs(10), call_tool(&sock, "dive_window_action", action)).await.unwrap().unwrap();
        assert_eq!(asked.await.unwrap(), r#"{"op":"mcp_focus_named","words":"mapa"}"#);
        assert_eq!(answer["content"][0]["text"], "Window action executed.");
    }
}
