// SPDX-License-Identifier: GPL-3.0-or-later
//! Structured, ingestion-ready turn tracing for Lume Dive.
//!
//! Every fact needed to explain a right or wrong click is one JSON object per line in
//! `~/.local/state/lumeos/dive/trace-YYYY-MM-DD.jsonl` (dir `0700`, file `0600`, kept 14 days).
//!
//! Envelope (stable, `v` bumps on breaking changes):
//! - `ts`   local RFC 3339 timestamp with milliseconds
//! - `boot` daemon run id, `seq` strictly increasing within a boot
//! - `turn` id shared by everything caused by one utterance / prompt
//! - `t_ms` milliseconds since the turn started
//! - `ev`   dotted event name (`speech.stopped`, `scene.built`, `aim.resolved`, `input.sent`, ...)
//! - every other key belongs to the event itself
//!
//! `turn.summary` condenses a whole turn (latencies, aims, outcome) so most analysis only needs
//! `jq 'select(.ev=="turn.summary")'`. Never pass secrets here: typed text into password fields
//! is redacted by the caller, and API keys are never part of any event.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Map, Value, json};

use crate::capture::CapturedFrame;
use crate::privacy::{NEUTRAL, in_json};

/// 2: written by a Dive that tells nothing of a private window. Only these may go to a model, so it goes
/// up again whenever what an event may have gets stricter.
const SCHEMA_VERSION: u32 = 2;
const RETENTION: Duration = Duration::from_secs(14 * 24 * 3600);
/// Folder next to the trace files with what the voice model saw.
const PICTURES: &str = "pictures";

struct Tracer {
    tx: Mutex<mpsc::Sender<String>>,
    boot: String,
    seq: AtomicU64,
    turn: Mutex<TurnState>,
}

/// Accumulates what `turn.summary` needs while a turn is running.
#[derive(Default)]
struct TurnState {
    id: String,
    number: u64,
    open: bool,
    started: Option<Instant>,
    origin: String,
    heard: String,
    speech_stopped: Option<Instant>,
    first_tool: Option<Instant>,
    first_input: Option<Instant>,
    first_reply: Option<Instant>,
    tools: Vec<String>,
    aims: Vec<Value>,
    errors: Vec<String>,
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
    responses: u32,
    /// Last turn that aimed at something, so a complaint can be tied to it.
    last_acted: Option<(String, Vec<Value>)>,
}

static TRACER: OnceLock<Tracer> = OnceLock::new();

/// Directory holding the daily trace files (`$XDG_STATE_HOME/lumeos/dive`).
pub fn trace_dir() -> PathBuf {
    // A test neither reads nor adds to what the user did.
    if cfg!(test) {
        return std::env::temp_dir().join(format!("lume-dived-no-trace-{}", std::process::id()));
    }
    std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
                .join(".local/state")
        })
        .join("lumeos/dive")
}

fn file_for_today(dir: &Path) -> PathBuf {
    dir.join(format!("trace-{}.jsonl", chrono::Local::now().format("%Y-%m-%d")))
}

/// Starts the background writer. Safe to skip (CLI modes, tests): `emit` is then a no-op.
pub fn init() {
    let dir = trace_dir();
    if let Err(err) = fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir) {
        log::warn!("trace disabled: cannot create {}: {err}", dir.display());
        return;
    }
    prune_old(&dir, "trace-", ".jsonl");
    prune_old(&dir.join(PICTURES), "", ".jpg");

    let (tx, rx) = mpsc::channel::<String>();
    let writer_dir = dir.clone();
    let spawned = std::thread::Builder::new()
        .name("dive-trace".into())
        .spawn(move || {
            let mut current: Option<(PathBuf, File)> = None;
            while let Ok(line) = rx.recv() {
                let path = file_for_today(&writer_dir);
                if current.as_ref().is_none_or(|(p, _)| *p != path) {
                    current = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .mode(0o600)
                        .open(&path)
                        .map_err(|e| log::warn!("trace write failed: {e}"))
                        .ok()
                        .map(|f| (path, f));
                }
                if let Some((_, file)) = current.as_mut() {
                    // One write per line keeps concurrent `tail -f | jq` readers consistent.
                    let _ = file.write_all(line.as_bytes());
                }
            }
        });
    if spawned.is_err() {
        return;
    }
    let boot = format!("{}-{}", chrono::Local::now().format("%m%d%H%M%S"), std::process::id());
    let _ = TRACER.set(Tracer {
        tx: Mutex::new(tx),
        boot,
        seq: AtomicU64::new(0),
        turn: Mutex::new(TurnState::default()),
    });
    log::info!("trace: writing {}", file_for_today(&dir).display());
    emit("daemon.start", json!({ "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id() }));
}

fn prune_old(dir: &Path, prefix: &str, suffix: &str) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Only ever touch files this module created.
        if !(name.starts_with(prefix) && name.ends_with(suffix)) {
            continue;
        }
        let expired = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age > RETENTION);
        if expired {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Opens a new turn (closing the previous one). Returns the new turn id.
pub fn begin_turn(origin: &str) -> String {
    end_turn("superseded");
    let Some(tracer) = TRACER.get() else { return String::new() };
    let id = {
        let Ok(mut turn) = tracer.turn.lock() else { return String::new() };
        let number = turn.number + 1;
        let last_acted = if turn.aims.is_empty() {
            turn.last_acted.take()
        } else {
            Some((turn.id.clone(), std::mem::take(&mut turn.aims)))
        };
        *turn = TurnState {
            last_acted,
            id: format!("{}-{number:04}", tracer.boot),
            number,
            open: true,
            started: Some(Instant::now()),
            origin: origin.to_string(),
            ..TurnState::default()
        };
        turn.id.clone()
    };
    emit("turn.begin", json!({ "origin": origin }));
    id
}

/// Closes the current turn with a `turn.summary`. No-op when no turn is open.
pub fn end_turn(outcome: &str) {
    let Some(tracer) = TRACER.get() else { return };
    let summary = {
        let Ok(mut turn) = tracer.turn.lock() else { return };
        if !turn.open {
            return;
        }
        turn.open = false;
        let since_speech = |at: Option<Instant>| {
            let from = turn.speech_stopped.or(turn.started)?;
            Some(at?.saturating_duration_since(from).as_millis() as u64)
        };
        json!({
            "origin": turn.origin,
            "outcome": outcome,
            "heard": turn.heard,
            "total_ms": turn.started.map(|s| s.elapsed().as_millis() as u64),
            // All three are measured from the moment the user stopped speaking.
            "to_first_tool_ms": since_speech(turn.first_tool),
            "to_first_input_ms": since_speech(turn.first_input),
            "to_first_reply_ms": since_speech(turn.first_reply),
            "responses": turn.responses,
            "tools": turn.tools,
            "aims": turn.aims,
            "errors": turn.errors,
            "input_tokens": turn.input_tokens,
            "output_tokens": turn.output_tokens,
            "cost_usd": (turn.cost_usd * 1e6).round() / 1e6,
        })
    };
    emit("turn.summary", summary);
}

/// Writes one event. `fields` must be a JSON object; its keys are merged into the envelope.
/// Addresses in them are cut to their domain.
pub fn emit(ev: &str, fields: Value) {
    let fields = in_json(fields);
    #[cfg(test)]
    tests::KEPT.lock().unwrap().push(format!("{ev} {fields}"));
    let Some(tracer) = TRACER.get() else { return };
    let mut line = Map::new();
    line.insert("v".into(), json!(SCHEMA_VERSION));
    line.insert(
        "ts".into(),
        json!(chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false)),
    );
    line.insert("boot".into(), json!(tracer.boot));
    if let Ok(mut turn) = tracer.turn.lock() {
        line.insert("turn".into(), json!(turn.id));
        line.insert(
            "t_ms".into(),
            json!(turn.started.map(|s| s.elapsed().as_millis() as u64)),
        );
        note_event(&mut turn, ev, &fields);
    }
    line.insert("ev".into(), json!(ev));
    if let Value::Object(map) = fields {
        for (k, v) in map {
            line.entry(k).or_insert(v);
        }
    }
    // `seq` is taken under the sender lock so file order and `seq` order always agree.
    if let Ok(tx) = tracer.tx.lock() {
        line.insert("seq".into(), json!(tracer.seq.fetch_add(1, Ordering::Relaxed)));
        let mut text = Value::Object(line).to_string();
        text.push('\n');
        let _ = tx.send(text);
    }
}

/// A copy of `v` without what would be typed: the `text` of every `type_text` step or op becomes
/// its length. A password said to the voice, or sent by an MCP client, never reaches the trace.
pub fn without_typing(v: &Value) -> Value {
    match v {
        Value::Array(items) => Value::Array(items.iter().map(without_typing).collect()),
        Value::Object(map) => {
            let typing = matches!(map.get("type").and_then(Value::as_str), Some("type_text" | "type"));
            Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        let v = if typing && k == "text" { hidden(v) } else { without_typing(v) };
                        (k.clone(), v)
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

fn hidden(v: &Value) -> Value {
    json!(format!("[redacted, {} chars]", v.as_str().map_or(0, |s| s.chars().count())))
}

/// An answer of the model with its typing hidden (see [`without_typing`]): the JSON in it is
/// rewritten and the words around it kept. One that cannot be read but types is left out.
pub fn answer_without_typing(text: &str) -> String {
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else { return text.to_string() };
    if end <= start {
        return text.to_string();
    }
    match serde_json::from_str::<Value>(&text[start..=end]) {
        Ok(v) => format!("{}{}{}", &text[..start], without_typing(&v), &text[end + 1..]),
        Err(_) if text.contains("type") => format!("[redacted, {} chars]", text.chars().count()),
        Err(_) => text.to_string(),
    }
}

/// Files a picture the voice model is about to see, so a wrong decision can be understood later.
pub fn picture(frame: &CapturedFrame, trigger: &str, keep: bool) {
    let mut event = json!({
        "trigger": trigger,
        "size": [frame.width, frame.height],
        "kb": frame.base64.len() * 3 / 4 / 1024,
    });
    if keep && TRACER.get().is_some() {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "{}-{:03}.jpg",
            chrono::Local::now().format("%Y-%m-%d-%H%M%S"),
            COUNT.fetch_add(1, Ordering::Relaxed) % 1000
        );
        event["file"] = json!(format!("{PICTURES}/{name}"));
        let (dir, encoded) = (trace_dir().join(PICTURES), frame.base64.clone());
        std::thread::spawn(move || {
            let saved = BASE64.decode(encoded).map_err(std::io::Error::other).and_then(|jpeg| {
                fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
                let path = dir.join(name);
                OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?.write_all(&jpeg)
            });
            if let Err(err) = saved {
                log::warn!("could not keep the picture: {err}");
            }
        });
    }
    emit("picture.taken", event);
}

fn note_event(turn: &mut TurnState, ev: &str, f: &Value) {
    let now = Instant::now();
    match ev {
        "speech.stopped" => turn.speech_stopped = Some(now),
        "speech.heard" | "prompt.received" => {
            turn.heard = f["text"].as_str().unwrap_or_default().to_string();
        }
        "tool.call" => {
            turn.first_tool.get_or_insert(now);
            turn.tools.push(f["tool"].as_str().unwrap_or_default().to_string());
        }
        "input.sent" => {
            turn.first_input.get_or_insert(now);
        }
        "assistant.reply" => {
            turn.first_reply.get_or_insert(now);
        }
        "aim.resolved" | "aim.failed" => turn.aims.push(json!({
            "target": f["target"],
            "method": f["method"],
            "element": f["element"],
            "point": f["point"],
            "hit_test": f["hit_test"],
            "error": f["error"],
        })),
        "model.response" => {
            turn.responses += 1;
            turn.input_tokens += f["input_tokens"].as_u64().unwrap_or(0);
            turn.output_tokens += f["output_tokens"].as_u64().unwrap_or(0);
            turn.cost_usd += f["cost_usd"].as_f64().unwrap_or(0.0);
        }
        _ => {}
    }
    if let Some(err) = f["error"].as_str().filter(|e| !e.is_empty()) {
        turn.errors.push(format!("{ev}: {err}"));
    }
}

/// Records what the user said and, when it is a complaint, labels the turn being complained about.
pub fn heard(text: &str) {
    emit("speech.heard", json!({ "text": text }));
    if !is_negative_feedback(text) {
        return;
    }
    let about = TRACER
        .get()
        .and_then(|t| t.turn.lock().ok())
        .and_then(|t| t.last_acted.clone());
    if let Some((turn, aims)) = about {
        emit("feedback.negative", json!({ "text": text, "about_turn": turn, "aims": aims }));
    }
}

/// `true` when an utterance complains about the previous action, which labels that turn as a miss.
fn is_negative_feedback(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "errou", "errando", "errado", "errada", "lugar errado", "não era", "nao era", "não é isso",
        "nao e isso", "não foi isso", "clicou no", "wrong", "not that", "missed",
    ]
    .iter()
    .any(|needle| t.contains(needle))
}

/// The list of private apps changed: nothing kept for the summary of a turn was read under the new one,
/// and [`for_a_model`] leaves out all that is written before this.
pub fn list_changed() {
    if let Some(mut turn) = TRACER.get().and_then(|tracer| tracer.turn.lock().ok()) {
        (turn.aims, turn.errors, turn.last_acted) = (Vec::new(), Vec::new(), None);
    }
    emit(LIST_CHANGED, json!({}));
}

const LIST_CHANGED: &str = "privacy.list_changed";

/// What of the trace may go to a model: only events of this version, and only turns that began after the
/// list of private apps last changed. What an older Dive wrote stays on this computer, as it is.
pub fn for_a_model(events: Vec<Value>) -> Vec<Value> {
    let ours: Vec<Value> = events.into_iter().filter(|e| e["v"] == json!(SCHEMA_VERSION)).collect();
    let after = ours.iter().rposition(|e| e["ev"] == LIST_CHANGED).map_or(0, |at| at + 1);
    let old: HashSet<String> = ours[..after].iter().filter_map(|e| e["turn"].as_str()).map(String::from).collect();
    ours.into_iter().skip(after).filter(|e| !e["turn"].as_str().is_some_and(|turn| old.contains(turn))).collect()
}

/// Traces of before `privacy.rs` have the title of a private window in these two refusals. For the
/// user's own terminal; to a model goes only what [`for_a_model`] lets.
fn without_old_titles(v: Value) -> Value {
    match v {
        Value::String(s) if s.contains("blocked: sensitive window '") || s.contains("blocked: focused window '") => {
            json!(NEUTRAL)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(without_old_titles).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, without_old_titles(v))).collect()),
        other => other,
    }
}

pub fn read_events(days: usize) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(trace_dir()) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("trace-") && n.ends_with(".jsonl"))
        })
        .collect();
    files.sort();
    let skip = files.len().saturating_sub(days.max(1));
    files
        .into_iter()
        .skip(skip)
        .filter_map(|p| File::open(p).ok())
        .flat_map(|f| BufReader::new(f).lines().map_while(Result::ok))
        .filter_map(|l| serde_json::from_str(&l).ok())
        .map(|event| without_old_titles(in_json(event)))
        .collect()
}

/// Turn ids in chronological order.
pub fn turn_ids(events: &[Value]) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for id in events.iter().filter_map(|e| e["turn"].as_str()).filter(|id| !id.is_empty()) {
        if order.last().is_none_or(|last| last != id) && !order.iter().any(|o| o == id) {
            order.push(id.to_string());
        }
    }
    order
}

/// `lume-dived --trace [N]`: human-readable timeline of the last `N` turns.
pub fn print_last_turns(count: usize) {
    let events = read_events(2);
    let order = turn_ids(&events);
    for id in order.iter().skip(order.len().saturating_sub(count)) {
        println!("\n── turn {id} ──");
        for e in events.iter().filter(|e| e["turn"] == json!(id)) {
            let mut rest = e.as_object().cloned().unwrap_or_default();
            for k in ["v", "ts", "boot", "seq", "turn", "t_ms", "ev"] {
                rest.remove(k);
            }
            let detail: String = Value::Object(rest).to_string().chars().take(420).collect();
            println!(
                "{:>7} ms  {:<18} {detail}",
                e["t_ms"].as_u64().unwrap_or(0),
                e["ev"].as_str().unwrap_or("?")
            );
        }
    }
}

fn percentile(values: &mut [u64], p: f64) -> u64 {
    if values.is_empty() {
        return 0;
    }
    values.sort_unstable();
    let idx = ((values.len() - 1) as f64 * p).round() as usize;
    values[idx]
}

/// What each day spent on the paid APIs. The eyes and the Scribe mode run on the Claude or
/// Gemini subscription.
fn print_costs(events: &[Value]) {
    #[derive(Default)]
    struct Day {
        credits: u64,
        connected: f64,
        connections: u32,
        answers: u32,
        looks: u32,
        spoken: usize,
    }
    let mut days: BTreeMap<String, Day> = BTreeMap::new();
    for e in events {
        let date = e["ts"].as_str().unwrap_or_default().chars().take(10).collect::<String>();
        let day = days.entry(date).or_default();
        match e["ev"].as_str().unwrap_or_default() {
            "voice.connection" => {
                day.connections += 1;
                day.connected += e["seconds"].as_f64().unwrap_or(0.0);
                day.credits += e["credits"].as_u64().unwrap_or(0);
            }
            "model.response" => day.answers += 1,
            "look" => day.looks += 1,
            "assistant.reply" => day.spoken += e["text"].as_str().unwrap_or_default().chars().count(),
            _ => {}
        }
    }
    println!("\nday         Eleven credits  connected s  connections  answers  looks  letters spoken");
    for (date, d) in days {
        println!(
            "{date:<12}{:>14}{:>13.0}{:>13}{:>9}{:>7}{:>16}",
            d.credits, d.connected, d.connections, d.answers, d.looks, d.spoken
        );
    }
}

/// `lume-dived --stats [DAYS]`: latency percentiles and aim quality, per method and per app.
pub fn print_stats(days: usize) {
    let events = read_events(days);
    let summaries: Vec<&Value> = events.iter().filter(|e| e["ev"] == "turn.summary").collect();
    println!("turns: {}  (last {days} day file(s))", summaries.len());
    for key in ["to_first_tool_ms", "to_first_input_ms", "to_first_reply_ms"] {
        let mut v: Vec<u64> = summaries.iter().filter_map(|s| s[key].as_u64()).collect();
        println!(
            "{key:<20} n={:<4} p50={:>6} p95={:>6} max={:>6}",
            v.len(),
            percentile(&mut v, 0.5),
            percentile(&mut v, 0.95),
            v.last().copied().unwrap_or(0)
        );
    }
    print_costs(&events);
    let mut by: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    for e in &events {
        let ev = e["ev"].as_str().unwrap_or_default();
        if ev != "aim.resolved" && ev != "aim.failed" {
            continue;
        }
        let key = format!(
            "{} / {}",
            e["method"].as_str().unwrap_or("none"),
            e["app"].as_str().unwrap_or("?")
        );
        let slot = by.entry(key).or_default();
        slot.0 += 1;
        slot.1 += u32::from(e["hit_test"] == "pass");
        slot.2 += u32::from(ev == "aim.failed");
    }
    println!("\naims by method / app          total  hit-test-pass  failed");
    for (key, (total, pass, failed)) in by {
        println!("{key:<30}{total:>5}{pass:>15}{failed:>8}");
    }
    let complaints = events.iter().filter(|e| e["ev"] == "feedback.negative").count();
    println!("\nuser complaints (\"errou\", \"não era\"): {complaints}");
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What all the tests of this run wrote to the trace.
    pub(crate) static KEPT: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[test]
    fn recognizes_complaints_from_real_sessions() {
        assert!(is_negative_feedback("Você está errando."));
        assert!(is_negative_feedback("Não, você abriu no lugar errado"));
        assert!(!is_negative_feedback("Consegue abrir o Mercado Livre?"));
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let mut v = vec![400, 100, 300, 200];
        assert_eq!(percentile(&mut v, 0.5), 300);
        assert_eq!(percentile(&mut v, 1.0), 400);
        assert_eq!(percentile(&mut [], 0.5), 0);
    }

    #[test]
    fn summary_measures_from_end_of_speech() {
        let mut turn = TurnState { started: Some(Instant::now()), ..TurnState::default() };
        note_event(&mut turn, "speech.stopped", &json!({}));
        note_event(&mut turn, "tool.call", &json!({ "tool": "dive_act" }));
        note_event(&mut turn, "aim.failed", &json!({ "target": "Buscar", "error": "not found" }));
        assert!(turn.first_tool >= turn.speech_stopped);
        assert_eq!(turn.aims.len(), 1);
        assert_eq!(turn.errors, ["aim.failed: not found"]);
    }

    #[test]
    fn an_old_trace_tells_no_title_or_address() {
        let events = [
            json!({ "turn": "a", "ev": "tool.result", "output": { "error": "capture blocked: sensitive window 'conta-secreta' (x) is on the privacy blocklist" } }),
            json!({ "turn": "a", "ev": "turn.summary", "errors": ["input: dive_act_batch blocked: focused window 'conta-secreta' (x) is on it"], "heard": "abre https://a.com/conta-secreta" }),
        ];
        let text = json!(events.map(|e| without_old_titles(in_json(e)))).to_string();
        assert!(!text.contains("conta-secreta") && text.contains("a.com") && text.contains("tool.result"), "{text}");
        assert!(text.contains(NEUTRAL) && !text.contains("private window"), "{text}");
    }

    #[test]
    fn what_an_older_dive_wrote_goes_to_no_model() {
        // R-SAIDAS2 S6: three events as the main `df5107c2` wrote them, with no mark, and an old mark
        let old = [
            json!({ "v": 1, "turn": "a", "ev": "aim.failed", "error": "'org.keepassxc.KeePassXC' is on the sensitive-app blocklist" }),
            json!({ "v": 1, "turn": "a", "ev": "scene.built", "app": "org.keepassxc.KeePassXC", "title": "cofre-secreto.kdbx" }),
            json!({ "turn": "a", "ev": "turn.summary", "heard": "abre o cofre-secreto" }),
        ];
        assert_eq!(for_a_model(old.to_vec()), Vec::<Value>::new());
        let new = json!({ "v": SCHEMA_VERSION, "turn": "b", "ev": "turn.begin" });
        let mut events = old.to_vec();
        events.push(new.clone());
        assert_eq!(for_a_model(events), [new]);
    }

    #[test]
    fn turns_of_before_a_new_list_go_to_no_model() {
        let of = |turn: &str, ev: &str| json!({ "v": SCHEMA_VERSION, "turn": turn, "ev": ev });
        let events = vec![
            of("a", "turn.begin"), of("a", "turn.summary"), of("b", "turn.begin"), of("b", LIST_CHANGED),
            of("b", "turn.summary"), of("c", "turn.begin"), of("c", "turn.summary"),
        ];
        assert_eq!(for_a_model(events), [of("c", "turn.begin"), of("c", "turn.summary")]);
    }

    #[test]
    fn typed_text_never_reaches_the_trace() {
        // B7: tool.call, brain.answer and input.sent
        let call = json!({ "ops": [{ "type": "type_text", "element": 7, "text": "hunter2" }, { "type": "click", "element": 3, "name": "Entrar" }] });
        let shown = without_typing(&call).to_string();
        assert!(!shown.contains("hunter2") && shown.contains("[redacted, 7 chars]") && shown.contains("Entrar"), "{shown}");
        let op = json!([{ "type": "type_text", "text": "s3nha" }, { "type": "key_combo", "keys": ["Return"] }]);
        assert!(!without_typing(&op).to_string().contains("s3nha"));
        let answer = r#"Vou digitar. {"act":[{"type":"type","element":4,"text":"s3nha"}],"why":"login"}"#;
        let shown = answer_without_typing(answer);
        assert!(!shown.contains("s3nha") && shown.starts_with("Vou digitar.") && shown.contains("login"), "{shown}");
        assert!(!answer_without_typing(r#"{"act":[{"type":"type","text":"s3nha"}"#).contains("s3nha"));
        assert_eq!(answer_without_typing(r#"{"say":"Pronto."}"#), r#"{"say":"Pronto."}"#);
    }
}
