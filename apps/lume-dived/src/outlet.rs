// SPDX-License-Identifier: GPL-3.0-or-later
//! The one way out of this program. What is not in the table below does not leave it: to a model, a program on
//! the socket, the HUD, the record on disk, the voice service or a terminal.
//!
//! [`tell`] makes a [`Told`] of the fields that [`may`] lists for that way and that thing, each one as its class
//! says ([`Is`]), and whatever writes takes nothing else. A field, a word or a phrase that is not listed is left
//! out: the record keeps the name of the field and never its value, and a test that meets one fails. Nothing here
//! looks for what is private to take it out; that a window may be read at all is for `privacy.rs`.
//!
//! What else leaves a process, and why nothing of the screen is in it: the arguments and the environment of the
//! programs the Dive starts are its own words and settings, and for [`crate::brake::Brake::start`] the app and the
//! address the user or the model gave; the one file for another program is the microphone filter of `ears.rs`; the
//! journal gets fixed lines with an error of the system. `nothing_leaves_around_the_outlet` counts them all.

use serde_json::{Map, Value, json};

use crate::daemon as d;
use crate::privacy::{self, without_addresses};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    Model,
    /// A tool of a model, or any program on the socket but the HUD.
    Client,
    /// The window of the Dive, which only the user reads.
    Hud,
    /// The files on disk. No text of the user or of the screen is in them, only its length.
    Record,
    Voice,
    /// Where the user typed `lume-dived --something`.
    Terminal,
}

/// What a field may hold.
#[derive(Clone, Copy)]
enum Is {
    /// A number, a yes or no, or nothing.
    Number,
    /// The id of a window, a turn or a request.
    Id,
    /// One of these, or of [`WORDS`].
    Word,
    /// The name of a program, of a window that is told of.
    App,
    /// The name of something on a page or a window that was proved to be a common one, or what the scene of one
    /// says of it (`scene.rs`): with nothing of an address but its domain.
    Seen,
    /// What the user or a model wrote, the same way.
    Said,
    /// What the user asked, as they wrote it.
    Asked,
    /// Something the Dive says itself, see [`OWN`].
    Own,
    /// The end of a turn: something of the Dive, or what a model answered.
    Answer,
    /// How long a text is, instead of it.
    Length,
    /// A picture, once it was let out: see [`approve`].
    Picture,
    /// What the microphone heard, for the service that writes it down.
    Sound,
    /// The settings of the user, as they are.
    Settings,
    /// What was told already, to the record or by another way.
    Again(Way),
    Each(&'static Is),
    Of(&'static [(&'static str, Is)]),
}
use Is::*;

const STATUS: Is = Of(&[
    ("phase", Word), ("engine", Word), ("mode", Word), ("compositor_connected", Number), ("lease_active", Number),
    ("voice_listening", Number), ("voice_reply", Number), ("elevenlabs_ready", Number), ("last_message", Answer),
]);
const ELEMENTS: Is = Each(&Of(&[
    ("id", Number), ("role", Word), ("name", Seen), ("rect", RECT), ("offscreen", Number), ("states", Number),
]));
const RECT: Is = Of(&[("x", Number), ("y", Number), ("w", Number), ("h", Number)]);
const WINDOWS: Is = Each(&Of(&[
    ("id", Id), ("app_id", App), ("workspace_id", Number), ("output", Id), ("x", Number), ("y", Number), ("width", Number), ("height", Number),
    ("focused", Number), ("floating", Number), ("fullscreen", Number), ("minimized", Number),
]));
/// Not the serial number of a monitor.
const OUTPUTS: Is = Each(&Of(&[
    ("id", Number), ("name", Id), ("x", Number), ("y", Number), ("width", Number), ("height", Number), ("refresh_hz", Number), ("scale", Number),
    ("focused", Number), ("active", Number),
]));
const WORKSPACES: Is = Each(&Of(&[("id", Number), ("name", Id), ("output", Id), ("active", Number), ("windows", Number)]));
const PICTURE: &[(&str, Is)] = &[
    ("base64", Picture), ("mime_type", Word), ("width", Number), ("height", Number), ("logical_x", Number), ("logical_y", Number),
    ("logical_width", Number), ("logical_height", Number), ("target", App),
];
/// The answers to the requests on the socket: what is on the screen, a picture, and what the steps did.
const PAYLOAD: Is = Of(&[
    ("mode", Word), ("compositor", Id), ("focused_output", Id), ("focused_window", Id), ("outputs", OUTPUTS), ("workspaces", WORKSPACES), ("windows", WINDOWS),
    ("a11y", Of(&[("text", Seen), ("elements", ELEMENTS), ("note", Own)])),
    PICTURE[0], PICTURE[1], PICTURE[2], PICTURE[3], PICTURE[4], PICTURE[5], PICTURE[6], PICTURE[7], PICTURE[8],
    ("ok", Number), ("done", Each(&Own)), ("changed", Seen), ("error", Own), ("screen_after", Seen), ("opened", Own), ("page", Seen),
]);
const REPLY: &[(&str, Is)] = &[("ok", Number), ("error", Own), ("status", STATUS), ("payload", PAYLOAD)];
const OVERLAYS: Is = Each(&Of(&[
    ("type", Word), ("id", Id), ("x", Number), ("y", Number), ("from_x", Number), ("from_y", Number), ("to_x", Number), ("to_y", Number),
    ("width", Number), ("height", Number), ("label", Said), ("text", Said), ("clicking", Number), ("color", Word), ("ttl_ms", Number),
]));
const ALIASES: Is = Each(&Of(&[("spoken", Said), ("command", Said)]));
const MARKS: Is = Each(&Of(&[("element", Number), ("label", Said), ("rows", Number), ("cols", Number)]));
/// What a model said of a turn it was told of.
const VERDICT: &[(&str, Is)] = &[
    ("intent", Said), ("intent_met", Word), ("actual_steps", Number), ("ideal_steps", Number), ("slowest_stage", Said), ("slowest_ms", Number),
    ("root_cause", Word), ("fix", Said), ("turn", Id), ("judge", Id),
];
const POINT: Is = Each(&Number);
const USAGE: Is = Of(&[("input_tokens", Number), ("output_tokens", Number), ("cache_read_input_tokens", Number), ("cache_creation_input_tokens", Number)]);
/// The element aimed at, without its name.
const TARGET: Is = Of(&[("id", Number), ("role", Word), ("rect", RECT)]);
const AIMS: Is = Each(&Of(&[("method", Word), ("element", TARGET), ("point", POINT), ("hit_test", Word), ("error", Own), ("target", Length)]));
const OPS: Is = Each(&Of(&[
    ("type", Word), ("x", Number), ("y", Number), ("dx", Number), ("dy", Number), ("count", Number), ("button", Word), ("text", Length), ("keys", Length),
    ("reach", Word), ("pace", Word), ("element", Number), ("submit", Number), ("target", Length), ("to", Word), ("speed", Word),
]));

/// What may leave that way as that thing.
fn may(way: Way, what: &str) -> Option<&'static [(&'static str, Is)]> {
    use Way::*;
    Some(match (way, what) {
        (Client | Hud, "reply") => REPLY,
        (Client | Hud, "settings") => &[("ok", Number), ("error", Own), ("status", STATUS), ("payload", Settings)],
        (Client | Hud, "status") => &[("event", Word), ("status", STATUS)],
        (Client | Hud, "overlay_updated") => &[("event", Word), ("items", OVERLAYS)],
        (Client | Hud, "assistant_delta") => &[("event", Word), ("text", Answer)],
        (Client | Hud, "step_log") => &[("event", Word), ("step", Of(&[("kind", Word), ("detail", Answer)]))],
        (Client | Hud, "turn_finished") => &[("event", Word), ("ok", Number), ("summary", Answer)],
        (Client | Hud, "aborted") => &[("event", Word), ("reason", Own)],
        (Client | Hud, "voice_partial") => &[("event", Word), ("text", Said)],
        (Client | Hud, "voice_level") => &[("event", Word), ("level", Number)],
        (Client | Hud, "hud_visibility") => &[("event", Word), ("visible", Number)],
        (Client | Hud, "hud_open_settings") => &[("event", Word)],
        (Client | Hud, "config_updated") => &[("event", Word), ("config", Settings)],

        (Model, "request") => &[
            ("user", Asked), ("mode", Word), ("tier", Word), ("step", Number), ("continuing", Number), ("windows", WINDOWS), ("monitor", OUTPUTS), ("aliases", ALIASES), ("scene", Seen),
            ("picture", Of(PICTURE)),
        ],
        (Model, "look") => &[("question", Said), ("target", Said), ("picture", Of(PICTURE))],
        // The voice is off (`daemon::VOICE_READY`): what it hears and the list of the screen, in one text.
        (Model, "voice") => &[("text", Seen)],
        (Model, "turn") => &[("events", Each(&Again(Record)))],
        (Voice, "speech") => &[("text", Answer), ("model_id", Id), ("voice_settings", Settings), ("language_code", Id)],
        (Voice, "line") => &[
            ("type", Word), ("session", Of(&[
                ("type", Word), ("output_modalities", Settings), ("instructions", Seen), ("audio", Settings), ("tools", Settings), ("tool_choice", Settings),
            ])),
            ("item", Of(&[("type", Word), ("call_id", Id), ("output", Seen)])), ("audio", Sound), ("message_type", Word), ("audio_base_64", Sound), ("commit", Number),
            ("sample_rate", Number),
        ],
        (Voice, "tool") => &[
            ("ok", Number), ("done", Each(&Own)), ("changed", Seen), ("error", Own), ("screen_after", Seen), ("next", Settings), ("answer", Said), ("opened", Own), ("page", Seen),
            ("marks", MARKS), ("grids", MARKS), ("moves", Each(&Of(&[("element", Number), ("row", Number), ("col", Number), ("key", Said)]))),
        ],
        (Voice, "memory") => &[("done", Each(&Own)), ("answer", Said), ("error", Own)],

        (Terminal, "scene") => &[("text", Seen), ("event", Again(Record))],
        (Terminal, "check") => &[("verdict", Word), ("role", Word), ("name", Seen), ("covered", Number)],
        (Terminal, "event") => &[("event", Again(Record))],
        (Terminal, "verdict") => VERDICT,
        (Terminal, "error") => &[("error", Own)],
        (Record, _) => return record(what),
        _ => return None,
    })
}

/// The events of the record. What the user wrote, what a model answered and the names on the screen are only
/// their length: a failure is understood by which element, how it was aimed at, and the reason.
fn record(event: &str) -> Option<&'static [(&'static str, Is)]> {
    Some(match event {
        "daemon.start" => &[("version", Id), ("pid", Number)],
        "a11y.enabled" | "voice.error" | "tts.failed" => &[("error", Own), ("retry", Number), ("model", Id)],
        "privacy.list_changed" | "speech.started" | "speech.stopped" => &[],
        "outlet.dropped" => &[("way", Word), ("what", Id), ("field", Id)],
        "lease.aborted" => &[("reason", Word), ("lease_id", Number)],
        "client.refused" => &[("op", Word), ("peer", Word), ("why", Own)],
        "window.refused" => &[("action", Word)],
        "open.refused" => &[("app", Length), ("error", Own)],
        "scene.injected" => &[("list", Length)],
        "scene.built" => &[
            ("trigger", Word), ("rev", Number), ("app", App), ("title", Length), ("build_ms", Number), ("elements", Number), ("visible", Number),
            ("mapping", Of(&[("origin_x", Number), ("origin_y", Number), ("inset", Number), ("titlebar", Number), ("content", RECT)])),
            ("note", Own), ("loading", Number),
        ],
        "shortcut.held" => &[("reason", Own)],
        "prompt.received" | "speech.heard" | "voice.stopped_by_user" => &[("text", Length)],
        "assistant.reply" => &[("text", Length)],
        "feedback.negative" => &[("text", Length), ("about_turn", Id), ("aims", AIMS)],
        "turn.begin" => &[("origin", Word)],
        "turn.summary" => &[
            ("origin", Word), ("outcome", Word), ("heard", Length), ("total_ms", Number), ("to_first_tool_ms", Number), ("to_first_input_ms", Number),
            ("to_first_reply_ms", Number), ("responses", Number), ("tools", Each(&Word)), ("aims", AIMS), ("errors", Each(&Of(&[("ev", Id), ("error", Own)]))), ("input_tokens", Number),
            ("output_tokens", Number), ("cost_usd", Number),
        ],
        "input.sent" => &[("backend", Word), ("ops", OPS), ("ms", Number), ("error", Own)],
        "scroll.done" => &[
            ("reach", Word), ("pace", Word), ("stop", Word), ("sent_px", Number), ("moved_px", Number), ("ticks", Number), ("ms", Number),
        ],
        "aim.resolved" | "aim.failed" => &[
            ("target", Length), ("asked", Of(&[("element", Number), ("text", Length), ("point", POINT)])), ("method", Word), ("app", App), ("element", TARGET),
            ("point", POINT), ("hit_test", Word), ("error", Own), ("ms", Number),
        ],
        "aim.vision" => &[
            ("target", Length), ("image", POINT), ("region", POINT), ("capture_ms", Number), ("model", Word), ("model_ms", Number), ("image_point", POINT), ("error", Own),
        ],
        "aim.mark" => &[("id", Number), ("label", Length), ("point", POINT)],
        "focus.checked" => &[("element", Length), ("focused", Number), ("retried", Number), ("ms", Number), ("error", Own)],
        "text.checked" => &[("element", Length), ("verified", Number), ("retried", Number), ("ms", Number), ("error", Own)],
        "guard.refused" => &[("intent", Length), ("error", Own)],
        "action.halted" => &[("done", Number), ("left", Number)],
        "action.effect" => &[("intent", Length), ("changed", Length), ("title", Length)],
        "picture.taken" => &[("trigger", Word), ("size", POINT), ("kb", Number), ("file", Id)],
        "picture.failed" => &[("error", Own), ("ms", Number)],
        "look" => &[("question", Length), ("careful", Number), ("image", POINT), ("ms", Number), ("answer", Length)],
        "hit_scale.measured" => &[("app", App), ("asked", Number), ("logical", Number), ("device", Number), ("unit", Number)],
        "tool.call" => &[("tool", Word), ("arguments", Length)],
        "tool.result" => &[("tool", Word), ("ms", Number), ("output", Length), ("error", Own)],
        "brain.asked" => &[("model", Id), ("chars", Number)],
        "brain.answer" => &[("ms", Number), ("model", Id), ("text", Length), ("usage", USAGE)],
        "model.response" => &[
            ("status", Word), ("voice", Number), ("audio_s", Number), ("usage", USAGE), ("input_tokens", Number), ("output_tokens", Number), ("cost_usd", Number),
        ],
        "voice.listening" | "voice.connected" => &[("model", Id), ("memory", Number)],
        "voice.connection" | "ears.connection" => &[("model", Id), ("seconds", Number), ("audio_s", Number), ("why", Word), ("credits", Number)],
        "voice.dropped" => &[("why", Word), ("tool", Word)],
        "tts.first_audio" | "tts.ended" | "tts.paused" => {
            &[("model", Id), ("ms", Number), ("at_ms", Number), ("interrupted", Number), ("pauses", Number), ("chars", Number)]
        }
        "mic.opened" | "mic.talk_over" | "echo.checked" => &[
            ("echo_cancel", Number), ("error", Own), ("ms", Number), ("level_db", Number), ("noise_db", Number), ("leftovers_db", Number), ("echo_db", Number),
            ("worst_left_db", Number), ("removed_chunks", Number), ("no_echo", Number), ("talked_over", Number),
        ],
        "verdict" => VERDICT,
        #[cfg(test)]
        "test" => &[("text", Said)],
        _ => return None,
    })
}

/// What the Dive says to whoever asks, a model too. `{n}` is a name (see [`Seen`]), `{#}` a number, `{o}` one more
/// of these, and `{_}` what somebody else wrote, as an error of the system: it stays here, and a `…` goes.
const OWN: &[&str] = &[
    privacy::NEUTRAL, privacy::NO_PICTURE, privacy::NOT_SEEN, privacy::NOT_LOOKED_AT, crate::capture::PICTURES_OFF, crate::model_cli::OVER, crate::engine::NO_ANSWER,
    crate::engine::CANCELLED, lume_dive_core::safety::AGENTS_OFF, lume_dive_core::safety::TERMINALS_OFF, d::SHOWN_ONLY, d::STOPPED, d::DIVE_OFF, d::OLD_SESSION,
    d::FRONT_CHANGED, d::FRONT_UNREAD, d::PRESSED_ALONE, d::VOICE_OFF, d::ESCAPED, d::LOCKED, d::ASKED, d::LIST_CHANGED, d::LOST, d::HIDDEN, d::TURNED_OFF,
    d::LOOKS_ONLY, d::BROKE_OFF, crate::peer::NOT_FOR_MODELS, crate::peer::ONLY_THE_HUD, crate::scene::MOVED, crate::scene::NOT_PROVEN,
    lume_dive_core::config::GEMINI_OFF, crate::actions::ADDRESS_BAR_ONLY,
    // the steps
    "clicked \"{n}\"", "pointed at \"{n}\"", "pressed {n}", "typed the text", "typed the text and pressed Enter",
    "{o}, but no known text field had the keyboard: check with dive_look",
    "scrolled {n}", "nothing moved: it is already at the {n}, or this spot does not scroll",
    "\"{n}\" is covered by \"{n}\"", "\"{n}\" did not receive keyboard focus", "\"{n}\" is not visible on this window",
    "\"{n}\" does not show the requested text ({#} characters there); Enter was not pressed",
    "element {#} is \"{n}\", not \"{n}\". Choose again from the list", "element {#} is not in the current list",
    "coordinates need a dive_see capture first", "step has no target", "the target window was closed", "the target window is not in front any more",
    "scene has no frame", "frame has no extents", "element no longer exists (page changed)", "window geometry changed, rebuild the scene",
    "element has no on-screen area", "element is out of view", "element vanished while scrolling", "element is outside the visible window",
    "mark {#} is too old: ask dive_look again", "mark {#} was on another window: ask dive_look again", "{#} is not a mark of the last dive_look",
    "grid {#} needs `row` and `col` of the cell, counted from 1", "grid {#} has {#} rows and {#} columns",
    "stopped before this step: the user took the controls back", "stopped: {#} action batches for one request. Tell the user where it got stuck",
    "stopped: {#} attempts in a row failed, the last one because: {o}. Do not act again; tell the user in one sentence what did not work",
    "already done: this exact action ran a moment ago and the screen is the same. Do not repeat it; tell the user what was done",
    "NOT done: this exact action failed a moment ago ({o}) and the screen is the same. Try a different way, or tell the user it did not work and why",
    "keyboard shortcuts are off ({n}): press ONE key per step, or click on the screen like a person", "ops must have 1 to {#} steps",
    "click needs `element` (id from the list) or `target` (description)", "hover needs `element` or `target`",
    "scroll needs `dy` in pixels (positive = down), or `to`: \"end\" or \"start\"", "scroll cannot go `to` \"{n}\": use \"end\" or \"start\"",
    "type_text needs a non-empty `text`", "key needs `key`, for example \"Enter\" or \"7\"", "key_combo needs `keys`, for example [\"ctrl\",\"t\"]",
    "unknown step type '{n}'", "Guide mode is on: switch the HUD to Act mode to allow control", "window actions need Act mode: Guide only looks",
    "dive_act_batch denied: currently in Guide mode. Switch HUD to Act mode to allow desktop control.",
    "the Dive only focuses, moves, minimizes, restores, closes, floats or fullscreens windows", "not a window action", "the step broke off before its end",
    "Action failed", "the compositor refused the input", "refused: that task is over", "prompt cannot be empty", "invalid request: {_}", "No focused window.",
    // the eyes
    "visual aiming timed out", "looking took too long", "no JSON in the answer", "bad answer: {_}", "answer outside the image", "aim worker exited",
    // the tree
    "no focused window", "tree has no interactive elements", "accessibility query timed out", "accessibility bus does not answer", "a page did not say what it is",
    "no application is exposing accessibility yet", "'{n}' exposes no accessibility tree", "geometry mismatch: client frame {_}, compositor window {_}",
    "no accessibility bus in tests", "session bus unavailable: {_}", "org.a11y.Bus unavailable: {_}", "accessibility bus connect failed: {_}",
    // the compositor
    "lume-comp refused the input: {_}", "lume-comp refused the scroll: {_}", "lume-comp input batch rejected: {_}", "lume-comp window action failed: {_}",
    // apps
    "Opened {n}", "Opening {n}", "Failed to open {n}", "failed to launch '{n}': {_}", "'{n}' is not installed", "'{n}' does not take an address",
    "'{n}' is not an app the Dive may open: the Lume apps, a browser, or an alias the user saved", "the alias '{n}' must name one app, not a command",
    "dive_open takes no arguments: name an app, and give a web address as url", "missing url or app", "no {n} in tests",
    "it was started, but no new window or page is there yet",
    // the models
    "Failed to start Claude ({n}): {o}. Make sure you are signed in with your subscription CLI.", "cannot start claude: {_}", "cannot prepare {_}",
    "Failed to send prompt to Claude: {_}", "warm Claude stdin write failed: {_}", "Claude stream read error: {_}", "stream read error: {_}",
    "lost the answer of Claude: {_}", "the warm Claude worker ({n}): {_}", "claude: {_}", "claude has no stdin", "claude has no stdout",
    "cannot find lume-dived", "The new list counts, but a model did not end: restart the Dive.",
    // the voice
    "Listening ({n})", "Transcribing speech…", "cannot connect: {_}", "cannot connect to Scribe: {_}", "Scribe {_}", "HTTP {_}", "the screen did not arrive in time",
];

/// What only the user reads: that something private is on the screen. Anybody else gets [`privacy::NEUTRAL`].
const TO_THE_USER: &[&str] = &[
    privacy::PRIVATE, privacy::NOT_SURE, privacy::OPEN_AGAIN, privacy::UNTRIED_BROWSER, privacy::OLD_COMPOSITOR, privacy::STILL_READING, privacy::NO_WINDOW,
    privacy::NO_SUCH_WINDOW, lume_dive_core::safety::UNKNOWN_PROGRAM,
];

/// Every word a [`Is::Word`] may be, or be made of with `+`, `:` or a space between them.
const WORDS: &[&str] = &[
    // states
    "idle", "thinking", "guiding", "acting", "aborted", "error", "gemini", "claude", "guide", "act", "Guide", "Act", "Fast", "Deep", "ok", "completed",
    "cancelled", "failed", "incomplete", "superseded", "prompt", "voice", "done", "stopped", "finished", "timeout", "interrupted",
    // events
    "status", "overlay_updated", "assistant_delta", "step_log", "turn_finished", "voice_partial", "voice_level", "hud_visibility", "hud_open_settings",
    "config_updated", "eyes", "tool", "route", "wm", "app", "open", "engine", "config", "say", "brain", "plan", "look",
    // overlays
    "ghost_cursor", "arrow", "highlight_box", "click_pulse", "tooltip", "cyan", "accent", "green", "amber", "red", "magenta", "yellow", "white", "purple",
    // elements
    "checkbox", "menuitem", "combo", "item", "menu", "tab", "password", "button", "radio", "slider", "spin", "text", "toggle", "entry", "link", "switch",
    "image/jpeg", "image/png",
    // aims
    "element", "renamed", "relocated", "name", "old-id", "vision", "haiku", "sonnet", "snap", "scroll", "mark", "cell", "coords", "auto", "global", "capture",
    "norm1000", "pass", "covered", "unknown", "none",
    // steps
    "lume-comp", "click", "hover", "key", "keys", "type", "type_text", "key_combo", "key_sym", "pointer_click", "pointer_move_abs", "pointer_scroll",
    "pointer_button", "glide", "left", "right", "middle", "end", "start", "top", "bottom", "slow", "normal", "fast", "Slow", "Normal", "Fast", "By", "Start",
    "End", "Arrived", "Edge", "Halted", "Takeover", "TooLong", "Left",
    // why a scene was read
    "speech", "mcp_context", "lookup", "relocate", "after_opening", "after_action", "claude_fast", "cli", "test",
    // peers, requests and leases
    "Hud", "Model", "Other", "Client", "Record", "Terminal", "Voice", "PhysicalPointerMotion", "PhysicalPointerButton", "DoubleEscape", "ClientDisconnected", "ManualRelease", "Superseded", "SessionLocked", "subscribe", "get_status", "get_config", "update_config", "prompt", "set_mode", "set_engine", "voice_start", "voice_stop",
    "voice_toggle", "set_voice_reply", "hud_toggle", "hud_show", "hud_settings", "hud_hide", "stop", "overlay_add", "overlay_clear", "mcp_capture", "mcp_steps",
    "mcp_window_action", "mcp_open",
    // the tools, and the ends of the voice
    "dive_context", "dive_see", "dive_guide", "dive_clear_overlay", "dive_act_batch", "dive_open", "dive_window_action", "dive_act", "dive_look", "closed", "by",
    "Scribe", "off", "stopped after it was heard", "stopped before the step", "stopped while the screen was read",
    "session.update", "realtime", "response.create", "response.cancel", "input_audio_buffer.append", "input_audio_buffer.commit", "input_audio_buffer.clear",
    "conversation.item.create", "function_call_output", "input_audio_chunk",
    // the verdict of a review
    "yes", "no", "partial", "unclear", "none", "misheard", "misunderstood", "wrong_element", "missing_element_list", "visual_aim", "covered_or_moved", "focus",
    "extra_round_trip", "tool_error", "slow_model", "no_action", "not_a_command",
];

/// What may be written, and only by what takes one.
#[derive(Debug, Clone)]
pub(crate) struct Told {
    value: Value,
    /// The list of private apps it was told under.
    list: u64,
    /// The window it is of, if any.
    window: Option<String>,
}

impl Told {
    /// It, unless the list of private apps changed since, or its window is a private one by now. Whatever writes
    /// asks for it right before.
    pub(crate) fn now(&self) -> Option<&Value> {
        let holds = self.list == privacy::list_version() && self.window.as_deref().is_none_or(|id| !privacy::is_known_private(id));
        holds.then_some(&self.value)
    }

    /// The text to write.
    pub(crate) fn line(&self) -> Option<String> {
        self.now().map(|value| value.as_str().map_or_else(|| value.to_string(), String::from))
    }

    /// Written out as `text` says. A plain function has nothing but what was told.
    pub(crate) fn written(self, text: fn(&Value) -> Value) -> Self {
        Self { value: text(&self.value), ..self }
    }

    /// Of the window `id`: when it turns out to be a private one, this is not written any more.
    pub(crate) fn of_window(self, id: &str) -> Self {
        Self { window: (!id.is_empty()).then(|| id.to_string()), ..self }
    }
}

/// The pictures `actions::picture` let through, the last ones: what each one is, the window it shows, and the
/// version of the list of private apps from before it was taken.
#[derive(Default)]
struct Approved(Vec<(u64, String, u64)>);

#[cfg(not(test))]
fn approved<R>(look: impl FnOnce(&mut Approved) -> R) -> R {
    static ALL: std::sync::Mutex<Approved> = std::sync::Mutex::new(Approved(Vec::new()));
    look(&mut ALL.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Each test has pictures of its own.
#[cfg(test)]
fn approved<R>(look: impl FnOnce(&mut Approved) -> R) -> R {
    thread_local!(static ALL: std::cell::RefCell<Approved> = std::cell::RefCell::default());
    ALL.with(|all| look(&mut all.borrow_mut()))
}

fn mark(picture: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    picture.hash(&mut hasher);
    hasher.finish()
}

/// Lets a picture of `window` out. Only `actions::picture` does, once the window was read again after the picture
/// was taken. `list` is the version of the list from before that.
pub(crate) fn approve(picture: &str, window: &str, list: u64) {
    const KEPT: usize = 32;
    approved(|all| {
        all.0.retain(|(known, ..)| *known != mark(picture));
        all.0.push((mark(picture), window.into(), list));
        if all.0.len() > KEPT {
            all.0.remove(0);
        }
    });
}

/// `picture` for the disk, while it may be seen.
pub(crate) fn picture_now(picture: &str) -> Option<&str> {
    let (_, window, list) = approved(|all| all.0.iter().find(|(known, ..)| *known == mark(picture)).cloned())?;
    (list == privacy::list_version() && !privacy::is_known_private(&window)).then_some(picture)
}

/// What of `value` may leave `way` as `what`.
pub(crate) fn tell(way: Way, what: &str, value: Value) -> Told {
    let mut out = Out::new(way);
    let told = match may(way, what) {
        Some(fields) => out.let_out(&Of(fields), &value, ""),
        None => {
            out.left_out.push(String::new());
            json!({})
        }
    };
    for field in &out.left_out {
        dropped(way, what, field);
    }
    Told { value: told, list: out.list, window: out.window }
}

/// An event of the record as this version would write it, whatever wrote it. What it has no place for is gone,
/// and nobody hears of it.
pub(crate) fn as_recorded(event: &Value) -> Option<Value> {
    let told = Out::new(Way::Terminal).let_out(&Again(Way::Record), event, "");
    told.is_object().then_some(told)
}

/// One thing on its way out.
struct Out {
    way: Way,
    left_out: Vec<String>,
    /// What a picture in it brings along, see [`Told`].
    list: u64,
    window: Option<String>,
}

impl Out {
    fn new(way: Way) -> Self {
        Self { way, left_out: Vec::new(), list: privacy::list_version(), window: None }
    }

    /// `value` as `is` says, or `null`. What is not listed goes into `left_out`, by the name of its `field`.
    fn let_out(&mut self, is: &Is, value: &Value, field: &str) -> Value {
        if value.is_null() {
            return Value::Null;
        }
        let way = self.way;
        let text = value.as_str();
        let told: Option<Value> = match is {
            Number => (value.is_number() || value.is_boolean()).then(|| value.clone()),
            Id => text.filter(|t| t.len() <= 80 && !t.contains("//") && t.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/ @+".contains(c))).map(Value::from),
            App => text.filter(|t| t.len() <= 160).map(|t| without_addresses(t).into()),
            Word => text.filter(|t| is_a_word(t)).map(Value::from),
            Sound => text.filter(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c))).map(Value::from),
            Seen | Said => text.map(|t| without_addresses(t).into()),
            Asked => text.map(Value::from),
            Own => text.map(|t| {
                said(way, t).unwrap_or_else(|| {
                    self.left_out.push(format!("{field} (a phrase)"));
                    neutral(way)
                }).into()
            }),
            Answer => text.map(|t| said(way, t).unwrap_or_else(|| without_addresses(t)).into()),
            Length => Some(match value {
                Value::Number(_) => value.clone(),
                Value::String(text) => json!(text.chars().count()),
                Value::Array(items) => json!(items.len()),
                other => json!(other.to_string().chars().count()),
            }),
            Settings => Some(value.clone()),
            Again(other) => self.again(*other, value, field),
            Picture => text.and_then(|t| if t.is_empty() { Some(value.clone()) } else { self.picture(t) }),
            Each(one) => value.as_array().map(|items| items.iter().map(|item| self.let_out(one, item, field)).collect()),
            Of(fields) => value.as_object().map(|object| self.fields(fields, object, field)),
        };
        told.unwrap_or_else(|| {
            self.left_out.push(field.to_string());
            Value::Null
        })
    }

    fn fields(&mut self, fields: &[(&str, Is)], object: &Map<String, Value>, field: &str) -> Value {
        let mut told = Map::new();
        for (name, value) in object {
            let inside = if field.is_empty() { name.clone() } else { format!("{field}.{name}") };
            match fields.iter().find(|(listed, _)| listed == name) {
                Some((_, is)) => drop(told.insert(name.clone(), self.let_out(is, value, &inside))),
                None => self.left_out.push(inside),
            }
        }
        told.into()
    }

    fn picture(&mut self, picture: &str) -> Option<Value> {
        let (_, window, list) = approved(|all| all.0.iter().find(|(known, ..)| *known == mark(picture)).cloned())?;
        (self.list, self.window) = (self.list.min(list), Some(window));
        Some(picture.into())
    }

    /// A whole event of the record, with what `trace.rs` puts around it.
    fn again(&mut self, way: Way, event: &Value, field: &str) -> Option<Value> {
        const AROUND: &[(&str, Is)] = &[("v", Number), ("ts", Id), ("boot", Id), ("seq", Number), ("turn", Id), ("t_ms", Number), ("ev", Id)];
        let fields = may(way, event["ev"].as_str()?)?;
        let is_around = |name: &str| AROUND.iter().any(|(around, _)| *around == name);
        let (around, own): (Map<_, _>, Map<_, _>) = event.as_object()?.clone().into_iter().partition(|(name, _)| is_around(name));
        let way = std::mem::replace(&mut self.way, way);
        let (mut told, own) = (self.fields(AROUND, &around, field), self.fields(fields, &own, field));
        self.way = way;
        told.as_object_mut()?.extend(own.as_object()?.clone());
        Some(told)
    }
}

fn neutral(way: Way) -> String {
    if way == Way::Record { "another error".into() } else { privacy::NEUTRAL.into() }
}

fn is_a_word(text: &str) -> bool {
    WORDS.contains(&text) || text.is_empty() || !text.is_empty() && text.split(['+', ':']).all(|part| WORDS.contains(&part))
}

/// `text` as it may be said that way, when it is something of the Dive.
fn said(way: Way, text: &str) -> Option<String> {
    let text = text.trim();
    if TO_THE_USER.contains(&text) {
        return Some(if matches!(way, Way::Hud | Way::Terminal) { text.into() } else { privacy::NEUTRAL.into() });
    }
    // `no picture: <reason>` and the like end with one of those
    OWN.iter().find_map(|phrase| filled(way, phrase, text))
}

/// `text` when it is `phrase` with something in its holes, each one as it may be told.
fn filled(way: Way, phrase: &str, text: &str) -> Option<String> {
    let Some((before, rest)) = phrase.split_once('{').filter(|(_, rest)| rest.get(1..2) == Some("}")) else {
        return (phrase == text).then(|| text.to_string());
    };
    let (hole, after) = (&rest[..1], &rest[2..]);
    let text = text.strip_prefix(before)?;
    // up to where the words after the hole begin
    let next = after.split('{').next().unwrap_or_default();
    let ends: Vec<usize> = if next.is_empty() { vec![text.len()] } else { text.match_indices(next).map(|(at, _)| at).collect() };
    ends.into_iter().find_map(|end| {
        let inside = &text[..end];
        let inside = match hole {
            "#" => inside.chars().all(|c| c.is_ascii_digit()).then(|| inside.to_string())?,
            "o" => said(way, inside)?,
            "n" if way != Way::Record => without_addresses(inside),
            _ => "…".into(),
        };
        Some(format!("{before}{inside}{}", filled(way, after, &text[end..])?))
    })
}

/// Notes the name of what was left out: without it a function would be lost and nobody would know.
fn dropped(way: Way, what: &str, field: &str) {
    #[cfg(test)]
    tests::on_dropped(way, what, field);
    log::warn!("outlet: {way:?} may not have {what} {field}");
    if what != "outlet.dropped" {
        crate::trace::emit("outlet.dropped", json!({ "way": format!("{way:?}"), "what": what, "field": field }));
    }
}

/// Writes a line on the terminal of the user.
pub(crate) fn print(told: &Told) {
    if let Some(line) = told.line() {
        println!("{line}");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::code_in;

    thread_local!(static LENIENT: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) });

    pub(super) fn on_dropped(way: Way, what: &str, field: &str) {
        let name = format!("{way:?} {what} {field}");
        let expected = LENIENT.with(|names| names.borrow_mut().as_mut().map(|names| names.push(name.clone())).is_some());
        assert!(expected || std::thread::panicking(), "not in the table of outlet.rs: {name}");
    }

    /// What is left out in `work`, which would fail any other test.
    pub(crate) fn left_out_in<T>(work: impl FnOnce() -> T) -> (T, Vec<String>) {
        LENIENT.with(|names| *names.borrow_mut() = Some(Vec::new()));
        let done = work();
        (done, LENIENT.with(|names| names.borrow_mut().take().unwrap_or_default()))
    }

    /// For a whole test that sends what is not listed on purpose.
    pub(crate) fn lenient() {
        LENIENT.with(|names| *names.borrow_mut() = Some(Vec::new()));
    }

    impl Told {
        pub(crate) fn made_up(text: &str) -> Self {
            Self { value: text.into(), list: privacy::list_version(), window: None }
        }

        pub(crate) fn text(&self) -> String {
            self.line().unwrap_or_default()
        }
    }

    const WAYS: [Way; 6] = [Way::Model, Way::Client, Way::Hud, Way::Record, Way::Voice, Way::Terminal];

    #[test]
    fn what_is_not_in_the_table_stays_here_and_is_noticed() {
        const SECRET: &str = "girafa-segredo-9";
        for way in WAYS {
            let (told, left_out) = left_out_in(|| tell(way, "something new", json!({ "text": SECRET })));
            assert!(!told.text().contains(SECRET) && left_out.len() == 1 && !left_out[0].contains(SECRET), "{way:?} {left_out:?}");
        }
        // a new field, deep inside too, a word that is none, and a phrase nobody wrote down
        for (way, what, value) in [
            (Way::Client, "reply", json!({ "ok": true, "secret": SECRET })),
            (Way::Client, "reply", json!({ "ok": true, "payload": { "windows": [{ "id": "1", "title": SECRET }] } })),
            (Way::Client, "reply", json!({ "ok": true, "payload": { "windows": [{ "id": "1", "pid": 7 }], "mode": SECRET } })),
            (Way::Client, "reply", json!({ "ok": false, "error": SECRET })),
            (Way::Hud, "reply", json!({ "ok": false, "error": SECRET })),
            (Way::Record, "scene.built", json!({ "trigger": SECRET })),
            (Way::Record, "input.sent", json!({ "error": SECRET })),
            (Way::Record, "tool.result", json!({ "error": { "why": SECRET } })),
        ] {
            let (told, left_out) = left_out_in(|| tell(way, what, value.clone()));
            assert!(!told.text().contains(SECRET), "{value}");
            assert!(!left_out.is_empty() && left_out.iter().all(|name| !name.contains(SECRET)), "{left_out:?}");
        }
    }

    #[test]
    fn the_record_keeps_no_text_of_the_user_or_the_screen() {
        const SECRET: &str = "girafa-segredo-9";
        for (event, value) in [
            ("prompt.received", json!({ "text": SECRET })),
            ("scene.built", json!({ "title": SECRET, "app": "firefox" })),
            ("aim.resolved", json!({ "target": SECRET, "asked": { "text": SECRET, "element": 4 }, "element": { "id": 1, "role": "link" } })),
            ("aim.failed", json!({ "error": format!("\"{SECRET}\" is covered by \"{SECRET}\"") })),
            ("action.effect", json!({ "intent": [SECRET], "changed": SECRET, "title": SECRET })),
            ("look", json!({ "question": SECRET, "answer": { "answer": SECRET } })),
            ("input.sent", json!({ "ops": [{ "type": "type_text", "text": SECRET }], "error": format!("lume-comp input batch rejected: {SECRET}") })),
        ] {
            let told = tell(Way::Record, event, value).text();
            assert!(!told.contains(SECRET) && told.len() > 4, "{told}");
        }
    }

    #[test]
    fn only_the_user_reads_that_something_private_is_there() {
        for why in TO_THE_USER {
            let reply = json!({ "ok": false, "error": why, "status": { "last_message": why } });
            assert_eq!(tell(Way::Hud, "reply", reply.clone()).now().unwrap()["error"], *why);
            let others = tell(Way::Client, "reply", reply);
            assert_eq!(others.now().unwrap()["error"], privacy::NEUTRAL, "{why}");
            assert_eq!(others.now().unwrap()["status"]["last_message"], privacy::NEUTRAL, "{why}");
            assert_eq!(tell(Way::Voice, "speech", json!({ "text": why })).now().unwrap()["text"], privacy::NEUTRAL, "{why}");
        }
    }

    #[test]
    fn a_phrase_is_told_with_nothing_of_others_in_it() {
        let error = |way, text: &str| tell(way, if way == Way::Record { "input.sent" } else { "reply" }, json!({ "error": text })).now().unwrap()["error"].clone();
        assert_eq!(error(Way::Client, "\"Comprar\" is covered by \"Menu\""), "\"Comprar\" is covered by \"Menu\"");
        assert_eq!(error(Way::Record, "\"Comprar\" is covered by \"Menu\""), "\"…\" is covered by \"…\"");
        assert_eq!(error(Way::Client, "\"https://a.banco.com.br/x?t=1\" is not visible on this window"), "\"banco.com.br\" is not visible on this window");
        assert_eq!(error(Way::Client, "lume-comp refused the input: cofre.kdbx"), "lume-comp refused the input: …");
        assert_eq!(
            error(Way::Client, &format!("stopped: 3 attempts in a row failed, the last one because: {}. Do not act again; tell the user in one sentence what did not work", privacy::PRIVATE)),
            format!("stopped: 3 attempts in a row failed, the last one because: {}. Do not act again; tell the user in one sentence what did not work", privacy::NEUTRAL)
        );
    }

    #[test]
    fn what_was_told_under_another_list_is_not_written() {
        let told = tell(Way::Client, "reply", json!({ "ok": true }));
        approve("Zm90bw==", "1", privacy::list_version());
        let look = || tell(Way::Model, "look", json!({ "question": "x", "picture": { "base64": "Zm90bw==" } }));
        let seen = look();
        assert!(told.now().is_some() && picture_now("Zm90bw==").is_some() && seen.line().unwrap().contains("Zm90bw=="));
        privacy::list_changed();
        assert!(told.now().is_none() && picture_now("Zm90bw==").is_none() && seen.line().is_none());
        assert!(look().now().is_none(), "one that was taken before is not told after either");
    }

    #[test]
    fn a_picture_nobody_approved_is_not_told() {
        let look = || tell(Way::Client, "reply", json!({ "ok": true, "payload": { "base64": "Zm90bw==", "width": 3 } }));
        let (told, left_out) = left_out_in(look);
        assert!(!told.text().contains("Zm90bw==") && left_out == ["Client reply payload.base64"], "{left_out:?}");
        approve("Zm90bw==", "1", privacy::list_version());
        assert!(look().text().contains("Zm90bw=="));
    }

    /// The calls that write where somebody may read, by file and how many there are. `outlet.rs` prints and the
    /// others are of what the module says at the top: nothing of the screen is in them.
    const WRITES: &[(&str, &[(&str, usize)])] = &[
        ("actions.rs", &[("log::debug!", 1), ("approve(", 1)]),
        ("aim.rs", &[("log::warn!", 1)]),
        ("daemon.rs", &[("log::warn!", 4), ("log::info!", 1), ("log::debug!", 1), (".write_all(", 1)]),
        ("ears.rs", &[("log::warn!", 1), ("fs::write(", 1)]),
        ("eleven_realtime.rs", &[("Message::Text(", 2)]),
        ("main.rs", &[("println!", 6), ("eprintln!", 10)]),
        ("mcp_server.rs", &[(".write_all(", 2)]),
        ("model_cli.rs", &[(".write_all(", 2)]),
        ("outlet.rs", &[("println!", 1), ("log::warn!", 1), ("approve(", 1)]),
        ("review.rs", &[("println!", 5), ("eprintln!", 1)]),
        ("scribe.rs", &[("log::warn!", 1), ("Message::Text(", 2)]),
        ("speaker.rs", &[("log::warn!", 1)]),
        ("trace.rs", &[("println!", 9), ("log::warn!", 3), ("log::info!", 1), (".write_all(", 2), (".create_new(", 1)]),
        ("tray.rs", &[("log::warn!", 3), ("log::info!", 1)]),
        ("voice.rs", &[("log::warn!", 2)]),
        ("worker_pool.rs", &[("log::warn!", 1), ("log::info!", 1)]),
    ];

    fn around(name: &str, code: &str) -> Vec<String> {
        const CALLS: [&str; 14] = [
            "println!", "print!", "eprintln!", "eprint!", "log::error!", "log::warn!", "log::info!", "log::debug!", "log::trace!", ".write_all(", "fs::write(", "Message::Text(",
            ".create_new(", "approve(",
        ];
        let may = WRITES.iter().find(|(file, _)| *file == name).map_or(&[][..], |(_, calls)| calls);
        let times = |call: &str| {
            let whole = |at: usize| !code[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            code.match_indices(call).filter(|(at, _)| call.starts_with('.') || whole(*at)).count()
        };
        let counted = CALLS.iter().filter_map(|call| {
            let (is, listed) = (times(call), may.iter().find(|(known, _)| known == call).map_or(0, |(_, times)| *times));
            (is != listed).then(|| format!("{name}: {call} {is} times, not {listed}"))
        });
        counted.collect()
    }

    #[test]
    fn nothing_leaves_around_the_outlet() {
        let found: Vec<String> = code_in("src").iter().flat_map(|(name, code)| around(name, code)).collect();
        assert!(found.is_empty(), "take a Told of outlet::tell to what writes, or say here why not: {found:#?}");
    }

    #[test]
    fn a_new_way_out_is_noticed() {
        // one of each, planted in a file that has none
        for bad in [
            "println!(\"{}\", w.title);", "print!(\"x\");", "eprintln!(\"x\");", "log::info!(\"{win:?}\");", "log::debug!(\"x\");",
            "stdin.write_all(line).await;", "std::fs::write(\"/tmp/x\", title);", "ws.send(Message::Text(title.into())).await;",
            "OpenOptions::new().create_new(true);", "outlet::approve(jpeg, id, 0);",
        ] {
            assert_eq!(around("router.rs", &format!("fn f() {{\n    {bad}\n}}\n")).len(), 1, "{bad}");
        }
    }
}
