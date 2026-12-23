# Lume Dive Architecture (`lume-dive`)

**Lume Dive** is LumeOS's native, 100% Rust real-time desktop co-pilot and computer-use subsystem—completely separate from `plume` / `plumed`—combining compositor-level control in `lume-comp`, a GPU-accelerated click-through guide overlay, a headless Rust orchestrator daemon, native bidirectional MCP support, and AI backends that run on the user's subscriptions. The realtime voice is the exception: it uses the ElevenLabs key and is billed by the second (section 5, "What it costs").

---

## 1. Design Principles

1. **Compositor stays lean and crash-proof:** `lume-comp` never touches HTTP, LLMs, or MCP. It exposes only deterministic, low-latency OS primitives (control lease, logical-coordinate input injection, physical kill-switch, and window geometry).
2. **Physical user always wins:** a physical double-`Esc` (two presses within 450 ms) or a session lock immediately revokes an active `Act` lease inside `lume-comp`, releases any synthetically held keys/buttons, and broadcasts `dive_aborted`. The daemon holds the lease from the start of every `Act` task, so this works while the model thinks or looks, not only after its first input.
3. **Off until the user turns it on:** `lume-comp` lets the Dive act only when `$XDG_CONFIG_HOME/lumeos/dive.json` says `"enabled": true`; a missing, empty or invalid file, or one without the key, means off. Only the user turns it on, with "Control" in the HUD settings; nothing the model can call writes it. The daemon never turns it on by itself.
   - **Off is off.** Nothing is read or sent: no prompt, picture, window list, accessibility tree, MCP tool or voice, and no model waits warm. The daemon keeps it, in one place (`switch.rs`, asked by `dispatch_request` before anything is read); the HUD only shows it, and never gets the windows: of what `lume-comp` answers it keeps the monitors. A request turned down is not kept for later, and turning the Dive off ends whatever runs, with its model. One click on Turn on is enough: it then acts, or only looks, as the user had it.
   - **An update of the safety rules turns it off.** `"enabled"` counts only together with `"enabled_for"`, the `SAFETY_VERSION` (`lume-dive-core/config.rs`) in which the user turned it on. That number is raised by hand when what the Dive may do, or what stops it, changes; it is not the version of the package. With another number or none, the daemon starts off, writes `"enabled": false` before it opens its socket (because `lume-comp` reads only that key), and the HUD says why, with the button. `SetControl`, which only the HUD may send, is the only request that turns it on; `UpdateConfig` can only turn it off.
4. **The model opens only allowlisted apps:** `dive_open` takes no arguments and starts only a Lume app, a browser from a fixed list, or an alias the user saved; an address goes only to a browser, as `http(s)://host/...`.
   - **Terminals are out of reach**, whatever `dive.json` says (`is_terminal` in `lume-dive-core/safety.rs`): the Dive neither opens one, brings one up, clicks nor types in one, because a terminal runs what it is given. A window counts as one by its `app_id`, its X11 class or the program behind it.
3. **3-tier Skydive-speed routing (100% subscription-only AI):**
   - **Tier 0 — Reflex (<20 ms, zero LLM):** unambiguous direct physical commands (`scroll to bottom/top`, `scroll down/up`) execute immediately in Rust with visible Skydive cursor feedback.
   - **Tier 1 — Fast Vision/Action (`haiku`, `effort: low`):** one warm `claude` that gets the screen and answers with a plan, which the daemon carries out. It has no tool of its own.
   - **Tier 2 — Deep Planner (`sonnet`, `effort: medium`, Dive's own MCP tools only):** automatically selected for diagramming/architecture (e.g. Excalidraw), company/KB research (VFR/Omni/Jira), writing, comparisons, and multi-step workflows.
   - Zero paid LLM API keys required; voice uses PipeWire + ElevenLabs Scribe v2 Realtime STT + optional Flash v2.5 TTS. The echo of its own voice is cancelled locally (section 5).
   - **A model is harmless even when it obeys a hostile page.** Every model process starts in `lume-dived/src/model_cli.rs`: no shell, file or web tool, an allowlist with Dive's own MCP tools (Deep) or nothing at all (all others), none of the user's settings, hooks, plugins or MCP servers, a minimal environment and an empty folder. The daemon's socket also knows who asks (`peer.rs`): only the HUD changes settings, and a descendant of a model gets the tools and nothing else.
   - **Gemini is off**, because `agy` has no option that lists the tools a session may use. A Dive set to Gemini keeps its setting, answers with Claude and says why.
4. **Semantics before pixels:** Before capturing a screenshot, the agent can inspect live window geometry from `lume-comp` (`lume-wm`) and UI elements via Linux AT-SPI (`zbus`). Screenshots are captured on demand as compact JPEGs (`<= 1280px`) and actions are executed in batched sequences (`dive_act_batch`) to minimize model round-trips.
5. **Two distinct operating modes:**
   - **Guide (`guide`):** Read-only screen/context observation + GPU click-through visual annotations (ghost cursor, arrows, highlight boxes, tooltips, click pulses). Cannot inject input.
   - **Act (`act`):** Full Guide capabilities + leased synthetic pointer/keyboard/scroll execution in `lume-comp`, guarded by the compositor physical kill-switch and sensitive-app blocklist.

---

## 2. System Topology

```mermaid
flowchart TB
    USER["User (Global Hotkey / HUD Prompt / Local Voice)"]
    UI["apps/lume-dive<br/>Wayland Layer::Overlay (wgpu + lume-ui)<br/>1. Click-through Guide Canvas, only while guiding<br/>2. Floating Liquid Glass HUD Pill"]
    DAEMON["apps/lume-dived<br/>Headless Rust Daemon<br/>• Persistent warm claude stream-json<br/>• Embedded MCP Server (--mcp)<br/>• AT-SPI + Window Context + Capture<br/>• Safety / Blocklist / Action Batching"]
    MODEL["claude, isolated<br/>(only the dive_* tools)"]
    COMP["lume-comp (Wayland Compositor)<br/>$XDG_RUNTIME_DIR/lume-comp.sock<br/>• Dive Control Lease (Guide | Act)<br/>• Input Injection (Pointer/Scroll/Keys/UTF-8)<br/>• Hardware Kill-Switch (InputBackendId::Normal)<br/>• WmState + ext-image-copy-capture"]

    USER --> UI
    UI <-->|"$XDG_RUNTIME_DIR/lume-dive.sock<br/>(NDJSON)"| DAEMON
    DAEMON <-->|"stdio stream-json + MCP"| MODEL
    DAEMON <-->|"$XDG_RUNTIME_DIR/lume-comp.sock<br/>(NDJSON + 0600 + SO_PEERCRED)"| COMP
```

---

## 3. Compositor Control Plane (`lume-comp`)

Extensions live isolated under `lume-comp/src/lume/dive.rs` with minimal hooks in `lume-comp/src/lume/ipc.rs`, `lume-comp/src/lume/mod.rs`, and `lume-comp/src/input/mod.rs`.

### 3.1 IPC Requests & Events (`$XDG_RUNTIME_DIR/lume-comp.sock`)

Backward-compatible additions to `IpcRequest` / `WmEvent` (mirrored in `LumeOS/crates/lume-wm/src/protocol.rs`):

- `{"op":"dive_acquire","mode":"guide"|"act","holder":"lume-dived"}`
  - Verifies socket peer UID (`SO_PEERCRED`) matches the compositor UID.
  - Grants a single-holder control lease tied to the IPC `client_id`. If the client disconnects, the lease is revoked and all held synthetic keys/buttons are released automatically.
  - Returns `{"ok":true,"lease_id":<u64>}`.
- `{"op":"dive_release","lease_id":<u64>}`
  - Releases the lease cleanly and releases any synthetically held buttons/keys.
- `{"op":"dive_input","lease_id":<u64>,"ops":[<DiveInputOp>, ...]}`
  - Requires an active `Act` lease owned by the requesting `client_id`.
  - Executes the batch sequentially inside the compositor event loop:
    - `pointer_move_abs { x: f64, y: f64 }` (global logical coordinates across all outputs)
    - `pointer_button { button: "left"|"right"|"middle", pressed: bool }`
    - `pointer_click { x: Option<f64>, y: Option<f64>, button: "left"|"right"|"middle", count: u8 }`
    - `pointer_scroll { dx: f64, dy: f64 }`
    - `key_sym { keysym: String, pressed: bool }` / `key_combo { keys: Vec<String> }`
    - `type_text { text: String }` (reuses `State::inject_ei_text` for instant UTF-8 / spare-keymap injection)
  - Schedules KMS redraws on affected outputs.
- Broadcast events to all subscribed IPC clients:
  - `{"event":"dive_lease","active":bool,"mode":Option<"guide"|"act">,"lease_id":Option<u64>,"holder":Option<String>}`
  - `{"event":"dive_aborted","lease_id":<u64>,"reason":"double_escape"|"session_locked"|"client_disconnected"|"manual_release"|"superseded"}`

### 3.2 Physical Kill-Switch (`lume-comp/src/input/mod.rs`)

Whenever an `Act` lease is active, `State::process_input_event` inspects keyboard events whose `backend_id == InputBackendId::Normal`: two physical `Escape` presses within `450 ms` immediately revoke the lease (`double_escape`). Locking the session revokes it too (`session_locked`), and no lease is granted nor input accepted while locked. The physical mouse is not a kill-switch: the user's pointer is put back after each synthetic op instead.

Revocation happens synchronously before processing further IPC ops, releases all synthetically held buttons/keys on the `Dive` input source, and emits `dive_aborted`.

---

## 4. LumeOS Workspace Crates

### 4.1 `crates/lume-dive-core`
Shared zero-UI crate defining:
- `DiveConfig` (`~/.config/lumeos/dive.toml` or JSON): default engine (`gemini` | `claude`), model overrides, effort level, default mode (`guide` | `act`), sensitive `app_id` blocklist, max batch size, and capture downscale bounds.
- `OverlayItem`: GPU guide primitives (`GhostCursor`, `Arrow`, `HighlightBox`, `ClickPulse`, `Tooltip`) with logical coordinates, colors, and TTLs.
- `DiveUiCommand` / `DiveDaemonEvent`: NDJSON IPC protocol over `$XDG_RUNTIME_DIR/lume-dive.sock` between `lume-dive` (UI) and `lume-dived` (daemon).
- `Blocklist`: default protection against password managers, polkit agents, lockscreens, and user-configured sensitive apps.

### 4.2 `apps/lume-dived`
Headless Tokio daemon with two modes:
1. **Daemon mode (`lume-dived`):**
   - Listens on `$XDG_RUNTIME_DIR/lume-dive.sock` (`0600`) for `lume-dive` HUD/overlay connections and CLI one-shot commands.
   - Maintains live `WmState` subscription to `lume-comp.sock` (via `lume-wm`) and forwards `dive_aborted` / `dive_lease` events to the HUD.
   - Manages persistent warm subscription sessions (`claude`) over `--input-format stream-json --output-format stream-json`. Deep turns also get the local `lume-dive` MCP server, and no other.
   - Reaches Claude only through Keyper (`keyper.rs`), at `127.0.0.1:14746`. Its key is in `~/.config/lumeos/keyper.key` (0600, written by `lume-dive-key`) and is read each time a `claude` starts, so a new one is for the next request. Accounts, addresses and proxies of the session are not handed on, and there is no other login to fall back on: without Keyper Dive says why and does nothing. The tunnel is waited for up to 3 s before a question. A question of the Fast path, an aim, a look or a review that stumbles goes out once more, for nothing of its answer was used; a long request never does, for its tools may have acted: it stops and asks the user to check the screen.
   - Enforces the sensitive-app blocklist before granting or executing `Act` batches.
2. **Embedded MCP Server mode (`lume-dived --mcp`):**
   - Speaks MCP JSON-RPC 2.0 over `stdio` (`initialize`, `tools/list`, `tools/call`).
   - Connects to the running `lume-dived` daemon socket so every tool call updates the live HUD and Guide Canvas:
     - `dive_context`: returns outputs, active workspace, windows (with geometry/focus/app_id), and optional AT-SPI accessibility snapshot of the focused window.
     - `dive_see`: captures the focused output or a specific window as a compact base64 JPEG (`max_dim <= 1280`, skipping blocklisted windows).
     - `dive_guide`: draws GPU click-through annotations (`arrow`, `highlight`, `tooltip`, `ghost_cursor`, `pulse`) on the screen with optional TTL.
     - `dive_clear_overlay`: clears active guide annotations.
     - `dive_act_batch`: acquires/uses an `Act` lease and executes a validated batch of pointer/scroll/key/text operations in `lume-comp` (denied in `Guide` mode or on blocklisted windows).
     - `dive_window_action`: focus, close, minimize, maximize, float, or switch workspace via `lume-comp`.

### 4.3 `apps/lume-dive`
Native Rust Wayland overlay built on `libcosmic` / `iced` (`wgpu`) + `lume-ui`:
- **Guide canvas** (one full screen `Layer::Overlay` surface per monitor, 100% click-through): draws `GhostCursor`, `Arrow`, `HighlightBox`, `ClickPulse` and `Tooltip`. It exists only on the monitors an item touches, and goes away shortly after the last one.
- **Pill** (`Layer::Overlay`, keyboard on demand when the settings are open): a surface just large enough for the pill, its bubble and its settings card, placed by its margins. Hidden, it stays as an empty surface, because iced drops the GPU context with its last window and takes half a second to come back.
- **Dragging**: Wayland reports the pointer relative to the surface that was pressed, so that surface stays still and a second one, the ghost, moves. On release the ghost becomes the pill's surface. Crossing monitors opens a new ghost there.
- **Why not one full screen surface:** iced redraws every surface after every message. With the pill in a 4K one, just passing the pointer over it cost 135 ms of GPU per second, plus 83 in the compositor; now it costs 0.3 and 4.3. `bench/lab/hud.py` guards this.
- Supports `--demo` mode to visually verify click-through guide rendering immediately without requiring an active AI turn.

---

## 5. Aiming

The model that decides never points: asked for coordinates, a realtime voice model missed by hundreds of pixels (`apps/lume-dived/bench/README.md`). It decides **what** to click and Dive works out **where**:

| Specialist | Job | Typical time |
|---|---|---|
| ElevenLabs Scribe v2 Realtime (`scribe.rs`) | write down what the user said | ~0.1 s after Dive closes the sentence |
| Claude Sonnet, one warm CLI process (`brain.rs`) | decide every step, pick an element id, write the last word | 1.0–1.2 s a step |
| Eleven Realtime Mini (`eleven_realtime.rs`), the other voice | hear, decide, pick an element id, talk | 0.4–0.7 s from the end of speech to the tool call |
| AT-SPI scene (`scene.rs`) | list clickable elements with exact geometry | 5–30 ms |
| Claude Haiku, two warm CLI workers (`aim.rs`) | find a target in pixels when the app has no tree | 0.6–1.5 s |
| Claude Haiku or Sonnet, warm workers (`look.rs`) | the eyes: answer about what the list does not show, mark what to click | 1.4–3.7 s |
| Claude Sonnet (`review.rs`) | judge finished turns, offline | n/a |

- The list of the focused window is read when the user starts to talk, and again in the first 0.2 s of a pause if it changed, and goes into the instructions of the session at once. Instructions sent just before the answer cost 1.1 s more; sent while the user talks, nothing.
- After an action the new list rides in the tool result (`screen_after`): the model reads it there and calls the next tool 0.4 s later, against 2 s and a confused model when it went into the instructions.
- The model also sends the name of the element it picked. If the id belongs to something else, Dive looks for the name instead of clicking.
- Where a guess from pixels lands on several elements, the app says which one is in front. The smallest one used to win, which typed into a list next to the field.
- Between steps Dive waits for the page to react and to finish loading, up to 6 s. Each result says what appeared, what went away, or that nothing happened.
- Each pointer step is resolved, re-checked live (moved, scrolled away, covered), executed and confirmed (`actions.rs`). Text is typed only after the field has focus, and Enter is pressed only after the field was read back and holds that text.
- Positions are converted per window and per page: on a scaled monitor Chromium reports pages in device pixels and Firefox adds the frame's offset. The unit of the hit test is measured once per app and scale (`hit_scale.measured`).
- After three failures in a row the batch is refused and the assistant must say what did not work.
- A repeated action on an unchanged screen is refused. The refusal says whether the previous attempt worked or failed, because the assistant repeats it to the user.
- Without `dive_*` IPC in the running `lume-comp`, or with one that does not name `pinned_target` and `dive_turn` in the `features` of its answer to `dive_acquire` (up to comp25), Dive does not act: it lets go at once and says that the user has to sign out and in again. The process that runs tells, with each lease, because a new one on disk only starts at the next login. Whatever it does goes through one door, `brake.rs`, and through `lume-comp`, which knows on which window the input lands and lets go of everything on a stop.
- Apps opened by Dive get their own systemd scope, so restarting the daemon never closes them.

**The voice, by default Scribe + Claude (`scribe.rs`, `brain.rs`):** the voice only listens. Scribe writes down what the user said, and Claude decides; Dive carries out each step and tells Claude what happened. There is no other agent behind it: when the user starts to talk the next step waits, and "para" ends the task between two steps.

- **Only speech goes to Scribe**, from half a second before it starts. Dive closes each sentence itself (`Turns`, below) and the text is back about 0.1 s later; the VAD of Scribe would wait 1.1 s. A commit of less than 0.3 s of audio closes the Scribe session, so a short sound is never committed alone. The socket opens when someone talks and closes after a minute of quiet.
- **Claude answers one step at a time, as JSON:** `act` (the steps of `dive_act`), `look` (`dive_look`), `open` (`dive_open`) or `say`, the last word. The same hands as the other voice carry the steps out (`run_voice_tool`), with the same refusals. Each result goes back with the new screen when it changed.
- **One warm `claude` process on the subscription**, with no tools of its own, keeps the conversation, so it remembers what was asked before. After 80 messages the next request starts a fresh one, which gets the last 16 lines. Sonnet takes 1.0–1.2 s a step and Haiku 0.7–1.0 s (December 2026); Sonnet is used (`claude_smart_model`).
- **The user has the floor.** A step that Claude picks while the user talks is kept until their sentence is written down: a noise lets it go on, anything else replaces it. A result that arrives then waits too and goes with the next request.
- **The last word** shows on the HUD and is spoken by ElevenLabs TTS when "Voice reply" is on.

**The other voice, Eleven Realtime (`eleven_realtime.rs`):** one Eleven Realtime model hears the user, talks in its own voice (`elevenlabs_voice_id`) and acts with three tools: `dive_act` (click, type into a field, one key, scroll), `dive_look` and `dive_open` (an app by name). It is faster to the first click and costs more, and its mini model plans worse than Claude.

- **Connected only while needed.** Eleven bills each connected second, about 7.3 credits, the same in silence and for Max and Mini. The socket opens when the user starts to talk (minting a one-use secret and connecting take ~0.7 s, hidden behind the sentence) and closes after 12 s without anything going on. The last 16 lines said and done go to the next connection in its instructions.
- **Dive hears the end of the sentence** (`Turns`): 600 ms of quiet after at least 300 ms of voice, judged on the level of the microphone before the gain. Shorter sounds are dropped. Eleven offers only its semantic VAD, which takes ~1.1 s and answers by itself before the screen is there.
- **Mini is the default.** Max follows the rules a bit better, but always says what it is about to do before it does it ("Vou clicar em…"), even when told not to and with `tool_choice: required`: 3.5–4 s to the first action, against 0.4–0.7 s for Mini. `realtime_model` and the HUD switch between them.
- **Only the last word is heard** (`Voiceover`). The answer to what the user said plays at once. An answer that follows a tool is held until it ends: if it calls another tool, its words only announced that call ("agora vou digitar o 4") and are dropped; if not, it is the result and is heard. Mini announces every move of a long task, and in a game those words piled up 90 s behind the moves and kept the microphone shut where there is no echo cancellation. `model.response` says what became of each answer's voice (`voice`, `audio_s`).
- **Limits found on the API (December 2026):** images are dropped without a word, a text-only session gets no events, and a list sent as a message is ignored (the model invents ids). Hence the eyes, the audio replies and the list in the instructions.

**Like a person, without shortcuts:** the voice clicks, types into fields, presses one key at a time and scrolls. A step with Ctrl, Alt, Super or Shift, or two keys at once, is refused (`shortcut`). Text typed into a browser's address bar must be the address of a site: a search there, or a search address put together by the model, is refused, so a site is searched through its own search field (`is_address`). No more than 6 steps per batch (three moves of a game, a click on the cell and its key each) and 80 batches per request. Nothing in the open window is started again without being asked: no new game, level, reset or clear. When the user starts to talk, a batch stops before its next step.

**The eyes (`look.rs`):** for what the list does not show, the voice asks `dive_look` a question. Claude looks at a 1536 px picture of the focused window, answers in two sentences and marks what can be clicked: single points, and grids for boards, calendars and keypads. Marks get ids from 100001 on and grids take `row` and `col`, so `dive_act` clicks them like elements; an id is never reused, and marks expire after 3 minutes or on another window. `careful: true` takes Sonnet: for a game or puzzle it reads the board once and returns `moves`, every move that is certainly right, in order and ready for `dive_act` (cell of the board grid and key). The voice plays them without looking between moves and looks again only when they run out. There is no picture of a window from the blocklist, of one that overlaps such a window, or of a browser with such a tab selected. Two settings control it, both on: `share_pictures` ("Let it look" in the HUD) and `keep_pictures`, which keeps a copy for 14 days in `~/.local/state/lumeos/dive/pictures` (mode 0600) so that a bad turn can be judged.

**What Eleven Realtime costs:** only the connected time. Measured against the account's counter: one 15 s connection, 110 credits; two, 221; 70 s, 513. A click request in the lab takes 30 to 60 credits. The creator plan has about 155,000 credits a month, some 5.9 hours connected. `lume-dived --stats` shows credits, connected seconds, answers and looks per day. With Scribe + Claude, Eleven bills only the seconds of speech sent to Scribe (`ears.connection` in the trace); Claude, the eyes and the aim run on the Claude subscription.

**Scrolling (`glide.rs`):** `dy` is in pixels of the page, or `to` is `start` or `end`, with `speed` `slow` (260 px/s, to read along), `normal` (1100 px/s) or `fast`. Dive sends one small wheel move per frame, speeding up and braking, and follows a few elements of the page to know how far it went and when it ended. It stops as soon as the user talks, presses Stop or takes the mouse. Steps that follow each other are joined into one.

**Its own voice (`ears.rs`, `speaker.rs`):** the user can talk over a reply, and Dive does not take its own voice for a request.

- While the voice is on, a child `pipewire` process runs the WebRTC echo canceller. It subtracts everything the speakers play, music and videos included. No sound setting of the user changes and no extra microphone shows up.
- A little echo is left, so during a reply the microphone still sends silence until something is clearly louder than the room and than the usual leftovers. That only counts after the same reply has proved that the echo is being removed, or that there is none (headphones).
- Then the reply pauses at once and the microphone opens, with the half second before it. If the voice service hears speech, the reply is dropped and the request is served. After 0.8 s without sound, the reply goes on from where it was.
- "Stop" or "cancel" alone silences it without a spoken answer.
- If the canceller is missing or not working, the microphone stays muted during replies.
- "Para", "pode parar", "espera" and the like stop what is moving, cancel the answer and refuse any tool the model still asks for, until the user talks again.

**Which apps publish a tree:** Firefox and GTK/Qt/libcosmic apps once `org.a11y.Status IsEnabled` is on (the daemon sets it; apps already open need a restart). Chrome and Electron apps need `--force-renderer-accessibility=basic`. Use `basic`, not the full mode: both publish the same elements, but on a deliberately heavy page the full mode dropped Chrome from 60 to 25 frames per second and `basic` to 44 (no measurable cost on an ordinary page). Everything else uses the visual specialist.

**Accessibility stays on after the Dive.** `at-spi-bus-launcher` also writes it into `org.gnome.desktop.interface toolkit-accessibility`, so neither turning the Dive off nor signing out takes that setting back; a new session comes up without telling the apps, until something turns it on again. While it is on, every program of the account can read what the windows describe. When the user clicks Turn on, the daemon writes down what it was like before it changes anything (`dive-accessibility.json`, beside `dive.json`). At a login with the Dive on it turns accessibility on first and reads nothing, for an app that opens with the session asks once only; with no note from before, it then says once that it cannot tell what it was like and will not offer to take it back. Turned off, the Dive offers to take it back, and never does so by itself. A note is made too when accessibility was already on, and then nothing is offered (somebody else may need it). Nor is it while the screen reader is on, or when nobody can tell whether it is. Once all of it is seen to be off, the note goes. Turned off and on again by hand between two looks of the Dive, it still counts as the Dive's own. A Dive that was on already when it was updated turns accessibility on without the notice of the button. A Dive older than this left no such note, so there it looks as if it had always been on. By hand:

```sh
gsettings set org.gnome.desktop.interface toolkit-accessibility false
busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b false
```

---

## 6. Trace and improvement loop

Everything is measured in `~/.local/state/lumeos/dive/trace-YYYY-MM-DD.jsonl` (mode 0600, kept 14 days): one JSON event per line with `boot`, `turn`, `seq` and `t_ms` since the turn began. Passwords are redacted; API keys are never written. The trace does contain what was said and the names of on-screen elements, so treat it as private.

| Stage | Events |
|---|---|
| Intent | `speech.*`, `prompt.received`, `feedback.negative` (the user complained about a turn) |
| What the model saw | `scene.built`, `scene.injected`, `picture.taken` (with the file), `picture.failed` |
| Decision | `tool.call`, `guard.refused`, `action.halted`, `model.response` (tokens) |
| Voice | `voice.listening`, `voice.connected`, `voice.connection` (Eleven Realtime: seconds and credits), `ears.connection` (Scribe: seconds and audio sent), `voice.stopped_by_user`, `voice.error` |
| Mind | `brain.asked` (size of the message), `brain.answer` (ms, model, the JSON, usage) |
| Eyes | `look` (question, answer, marks), `aim.mark` |
| Aim | `hit_scale.measured`, `aim.resolved`, `aim.vision`, `aim.failed` |
| Effect | `input.sent`, `scroll.done`, `focus.checked`, `text.checked`, `action.effect`, `tool.result` |
| Reply | `assistant.reply`, `tts.first_audio`, `tts.paused`, `tts.ended`, `tts.failed` |
| Microphone | `mic.opened` (is the echo canceller on?), `mic.talk_over`, `echo.checked` (per reply: echo, what was left of it) |
| Total | `turn.summary`, with latencies counted from the end of speech |

The loop:

1. **Measure:** `lume-dived --stats 7` (latency percentiles, cost per day, aims by method and app, complaints) and `--trace 3` (step by step).
2. **Judge:** `lume-dived --review 10` asks what the user meant, whether it was met, the ideal path and the root cause, then ranks the causes.
3. **Change one thing**, starting with the most frequent cause.
4. **Gate:** `run.py`, `steps.py`, `places.py` and `scroll.py` in `apps/lume-dived/bench/lab` must pass. A failure seen in real use becomes a new case.

`lume-dived --scene --check` shows what Dive can click in the focused window without sending input.

---

## 7. Phased Implementation Plan

- **Phase 1 (Compositor & Overlay Foundation):** `lume-comp` lease/input/kill-switch + `lume-wm` protocol updates + `lume-dive-core` + `apps/lume-dive` click-through canvas & HUD.
- **Phase 2 (Headless Daemon, Subscription Engines & Embedded MCP):** `apps/lume-dived` daemon, persistent `agy` (Gemini) & `claude` (Claude) `stream-json` backends, embedded `--mcp` server (`dive_context`, `dive_see`, `dive_guide`, `dive_act_batch`, `dive_window_action`), AT-SPI reader, blocklist, and `systemd/lume-dived.service`.
- **Phase 3 (Real-Time Voice via ElevenLabs):** PipeWire live microphone capture (`pw-record` 16 kHz mono s16 PCM) -> **ElevenLabs Scribe v2 Realtime WebSocket** (`commit_strategy=vad`) with live partial captions in the HUD, Skydive-style barge-in interruption (speaking a new command or `"stop"`/`"para"` interrupts an active turn and releases the `lume-comp` lease), and optional low-latency **ElevenLabs Flash v2.5 TTS** voice replies streamed as raw `pcm_24000` into `pw-play`. Auto-discovers `ELEVENLABS_API_KEY` or `~/.config/{lumeos,dive,plume,mt,pyxis-ai}/elevenlabs.key`.
- **Phase 4 (Compositor-Level Capture Masking & Approval Cards):** Pixel-level privacy masking of sensitive surfaces inside `lume-comp`'s `image_copy_capture` pipeline + interactive per-action approval cards in the `lume-dive` HUD.
