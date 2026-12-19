# Lume Dive Architecture (`lume-dive`)

**Lume Dive** is LumeOS's native, 100% Rust real-time desktop co-pilot and computer-use subsystem—completely separate from `plume` / `plumed`—combining compositor-level control in `lume-comp`, a GPU-accelerated click-through guide overlay, a headless Rust orchestrator daemon, native bidirectional MCP support, and **subscription-only AI backends** (zero paid API keys required).

---

## 1. Design Principles

1. **Compositor stays lean and crash-proof:** `lume-comp` never touches HTTP, LLMs, or MCP. It exposes only deterministic, low-latency OS primitives (control lease, logical-coordinate input injection, physical kill-switch, and window geometry).
2. **Physical user always wins (<1 ms kill-switch):** Any physical `libinput` pointer motion above threshold, physical pointer button press, or double-`Esc` immediately revokes an active `Act` lease inside `lume-comp`, releases any synthetically held keys/buttons, and broadcasts `dive_aborted`.
3. **3-tier Skydive-speed routing (100% subscription-only AI):**
   - **Tier 0 — Reflex (<20 ms, zero LLM):** unambiguous direct physical commands (`scroll to bottom/top`, `scroll down/up`) execute immediately in Rust with visible Skydive cursor feedback.
   - **Tier 1 — Fast Vision/Action (`gemini-4-hydrogen-low` / `haiku`, `effort: low`):** persistent conversation (`--conversation <id>`) with ~90% prompt-cache hit for clicks, visual UI interaction (`dive_see` + `dive_act_batch`), browsing, and launching apps.
   - **Tier 2 — Deep Planner (`gemini-4-neon-medium` / `sonnet`, `effort: medium`, full MCPs):** automatically selected for diagramming/architecture (e.g. Excalidraw), company/KB research (VFR/Omni/Jira), writing, comparisons, and multi-step workflows.
   - Zero paid LLM API keys required; voice uses PipeWire + ElevenLabs Scribe v2 Realtime STT + optional Flash v2.5 TTS with speaker-echo mic gating (`tts_speaking` + 400 ms tail guard).
4. **Semantics before pixels:** Before capturing a screenshot, the agent can inspect live window geometry from `lume-comp` (`lume-wm`) and UI elements via Linux AT-SPI (`zbus`). Screenshots are captured on demand as compact JPEGs (`<= 1280px`) and actions are executed in batched sequences (`dive_act_batch`) to minimize model round-trips.
5. **Two distinct operating modes:**
   - **Guide (`guide`):** Read-only screen/context observation + GPU click-through visual annotations (ghost cursor, arrows, highlight boxes, tooltips, click pulses). Cannot inject input.
   - **Act (`act`):** Full Guide capabilities + leased synthetic pointer/keyboard/scroll execution in `lume-comp`, guarded by the compositor physical kill-switch and sensitive-app blocklist.

---

## 2. System Topology

```mermaid
flowchart TB
    USER["User (Global Hotkey / HUD Prompt / Local Voice)"]
    UI["apps/lume-dive<br/>Wayland Layer::Overlay (wgpu + lume-ui)<br/>1. Fullscreen click-through Guide Canvas<br/>2. Floating Liquid Glass HUD Pill"]
    DAEMON["apps/lume-dived<br/>Headless Rust Daemon<br/>• Persistent warm agy / claude stream-json<br/>• Embedded MCP Server (--mcp)<br/>• AT-SPI + Window Context + Capture<br/>• Safety / Blocklist / Action Batching"]
    MCP_EXT["External MCP Servers<br/>(configured in agy / claude)"]
    COMP["lume-comp (Wayland Compositor)<br/>$XDG_RUNTIME_DIR/lume-comp.sock<br/>• Dive Control Lease (Guide | Act)<br/>• Input Injection (Pointer/Scroll/Keys/UTF-8)<br/>• Hardware Kill-Switch (InputBackendId::Normal)<br/>• WmState + ext-image-copy-capture"]

    USER --> UI
    UI <-->|"$XDG_RUNTIME_DIR/lume-dive.sock<br/>(NDJSON)"| DAEMON
    DAEMON <-->|"stdio stream-json + MCP"| MCP_EXT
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
  - `{"event":"dive_aborted","lease_id":<u64>,"reason":"physical_pointer_motion"|"physical_pointer_button"|"double_escape"|"client_disconnected"|"manual_release"}`

### 3.2 Physical Kill-Switch (`lume-comp/src/input/mod.rs`)

Whenever an `Act` lease is active, `State::process_input_event` inspects events whose `backend_id == InputBackendId::Normal`:
1. **Physical pointer motion:** cumulative physical delta > `12.0` logical px within `250 ms` immediately revokes the lease (`physical_pointer_motion`).
2. **Physical pointer button press:** immediate revocation (`physical_pointer_button`).
3. **Physical double-`Esc`:** two physical `Escape` presses within `450 ms` immediately revokes the lease (`double_escape`).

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
   - Manages persistent warm subscription sessions (`agy` for Gemini, `claude` for Claude) over `--input-format stream-json --output-format stream-json`, automatically injecting the local `lume-dive` MCP server config so the model can call desktop tools alongside the user's existing MCPs.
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
- **Guide Canvas surface** (`Layer::Overlay`, `KeyboardInteractivity::None`, `input_zone: Some(Vec::new())`): spans the focused/active outputs, 100% click-through, renders animated `GhostCursor`, `Arrow`, `HighlightBox`, `ClickPulse`, and `Tooltip` primitives on GPU.
- **Floating HUD Pill surface** (`Layer::Overlay`, `KeyboardInteractivity::OnDemand` when open): Liquid Glass bar using `lume-ui` palette with prompt entry, `Gemini | Claude` engine switcher, `Guide | Act` mode toggle, live step feed, and instant `Stop` button.
- Supports `--demo` mode to visually verify click-through guide rendering immediately without requiring an active AI turn.

---

## 5. Aiming

The realtime voice model cannot point: asked for coordinates it misses by hundreds of pixels (`apps/lume-dived/bench/README.md`). So it never emits any. It decides **what** to click and Dive works out **where**:

| Specialist | Job | Typical time |
|---|---|---|
| `gpt-realtime-2.1` | hear, decide, pick an element id | 0.5–0.9 s after speech ends |
| AT-SPI scene (`scene.rs`) | list clickable elements with exact geometry | 5–30 ms |
| Claude Haiku, two warm CLI workers (`aim.rs`) | find a target in pixels when the app has no tree | 0.6–1.5 s |
| `gpt-6.1-terra` | visual backup, started only if Haiku takes over 1.4 s | ~2 s |
| Claude Sonnet (`review.rs`) | judge finished turns, offline | n/a |

- The scene is built while the user is still talking, so the list is already there when the request ends.
- Each pointer step is resolved, re-checked live (moved, scrolled away, covered), executed and confirmed (`actions.rs`). Text is typed only after the field has focus, and Enter is pressed only after the field was read back and holds that text.
- A repeated action on an unchanged screen is refused. The refusal says whether the previous attempt worked or failed, because the assistant repeats it to the user.
- Without `dive_*` IPC in the running `lume-comp`, clicks go through the app's own accessibility action and keys through `wtype`. Clicks that still need a pointer use uinput, which lands on the monitor that holds the mouse.
- Apps opened by Dive get their own systemd scope, so restarting the daemon never closes them.

**Which apps publish a tree:** Firefox and GTK/Qt/libcosmic apps once `org.a11y.Status IsEnabled` is on (the daemon sets it for the session; apps already open need a restart). Chrome and Electron apps need `--force-renderer-accessibility=basic`. Use `basic`, not the full mode: both publish the same elements, but on a deliberately heavy page the full mode dropped Chrome from 60 to 25 frames per second and `basic` to 44 (no measurable cost on an ordinary page). Everything else uses the visual specialist.

---

## 6. Trace and improvement loop

Everything is measured in `~/.local/state/lumeos/dive/trace-YYYY-MM-DD.jsonl` (mode 0600, kept 14 days): one JSON event per line with `boot`, `turn`, `seq` and `t_ms` since the turn began. Passwords are redacted; API keys are never written. The trace does contain what was said and the names of on-screen elements, so treat it as private.

| Stage | Events |
|---|---|
| Intent | `speech.*`, `prompt.received`, `feedback.negative` (the user complained about a turn) |
| What the model saw | `scene.built`, `scene.injected` |
| Decision | `tool.call`, `guard.refused` |
| Aim | `aim.resolved`, `aim.vision`, `aim.failed` |
| Effect | `input.sent`, `focus.checked`, `text.checked`, `action.effect`, `tool.result` |
| Reply | `assistant.reply`, `tts.first_audio`, `tts.failed` |
| Total | `turn.summary`, with latencies counted from the end of speech |

The loop:

1. **Measure:** `lume-dived --stats 7` (latency percentiles, aims by method and app, complaints) and `--trace 3` (step by step).
2. **Judge:** `lume-dived --review 10` asks what the user meant, whether it was met, the ideal path and the root cause, then ranks the causes.
3. **Change one thing**, starting with the most frequent cause.
4. **Gate:** `apps/lume-dived/bench/lab/run.py` must pass. A failure seen in real use becomes a new case.

`lume-dived --scene --check` shows what Dive can click in the focused window without sending input.

---

## 7. Phased Implementation Plan

- **Phase 1 (Compositor & Overlay Foundation):** `lume-comp` lease/input/kill-switch + `lume-wm` protocol updates + `lume-dive-core` + `apps/lume-dive` click-through canvas & HUD.
- **Phase 2 (Headless Daemon, Subscription Engines & Embedded MCP):** `apps/lume-dived` daemon, persistent `agy` (Gemini) & `claude` (Claude) `stream-json` backends, embedded `--mcp` server (`dive_context`, `dive_see`, `dive_guide`, `dive_act_batch`, `dive_window_action`), AT-SPI reader, blocklist, and `systemd/lume-dived.service`.
- **Phase 3 (Real-Time Voice via ElevenLabs):** PipeWire live microphone capture (`pw-record` 16 kHz mono s16 PCM) -> **ElevenLabs Scribe v2 Realtime WebSocket** (`commit_strategy=vad`) with live partial captions in the HUD, Skydive-style barge-in interruption (speaking a new command or `"stop"`/`"para"` interrupts an active turn and releases the `lume-comp` lease), and optional low-latency **ElevenLabs Flash v2.5 TTS** voice replies streamed as raw `pcm_24000` into `pw-play`. Auto-discovers `ELEVENLABS_API_KEY` or `~/.config/{lumeos,dive,plume,mt,pyxis-ai}/elevenlabs.key`.
- **Phase 4 (Compositor-Level Capture Masking & Approval Cards):** Pixel-level privacy masking of sensitive surfaces inside `lume-comp`'s `image_copy_capture` pipeline + interactive per-action approval cards in the `lume-dive` HUD.
