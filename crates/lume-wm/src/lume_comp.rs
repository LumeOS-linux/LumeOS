// SPDX-License-Identifier: GPL-3.0-or-later
//! Client backend for `lume-comp` over `$XDG_RUNTIME_DIR/lume-comp.sock`
//! (or `$LUME_COMP_SOCK` when overridden).

use std::io::{self, BufRead as _, BufReader as StdBufReader, Write as _};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{broadcast, watch};

use crate::dive_feed::{DiveHearer, dive_feed};

use crate::protocol::{
    DiveAbortReason, DiveInputOp, DiveLeaseSnapshot, DiveMode, DiveReason, PopupTone, PopupTonesReply, TouchGesture, WmAction, WmEvent,
    WmLayerGeometry, WmOutput, WmRequest, WmResponse, WmState,
};

const IO_TIMEOUT: Duration = Duration::from_secs(2);
/// A text is answered once it is typed: `lume-comp` means to take 1.2 s for any, and waits 1 s more for a key
/// that the user holds.
const TYPING_TIMEOUT: Duration = Duration::from_secs(5);

/// How long to wait for the answer to `ops`. A busy `lume-comp` may type slower than it means to (some
/// 2500 letters had come when 2 s were over), so each byte of text gives it 1 ms more. A stop does not wait for any of this.
fn answer_within(ops: &[DiveInputOp]) -> Duration {
    let texts = ops.iter().filter_map(|op| if let DiveInputOp::TypeText { text } = op { Some(text.len() as u64) } else { None });
    texts.map(Duration::from_millis).reduce(|all, more| all + more).map_or(IO_TIMEOUT, |typing| TYPING_TIMEOUT + typing)
}
const RECONNECT_DELAY: Duration = Duration::from_millis(500);
const FIRST_RECONNECT: Duration = Duration::from_millis(50);

/// Returns the `lume-comp` IPC Unix socket path (`$LUME_COMP_SOCK` if set and
/// non-empty, otherwise `$XDG_RUNTIME_DIR/lume-comp.sock`).
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("LUME_COMP_SOCK") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(runtime).join("lume-comp.sock")
}

/// Why a `dive_*` request failed, as far as the caller must care.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiveFailure {
    /// No `lume-comp` socket at all, or the one that runs is too old to be given input: it predates
    /// `dive_*`, or cannot do all of [`NEEDED`]. Only a new login helps.
    NoDiveProtocol,
    /// `lume-comp` said no (`refused: ...`: session locked, the Dive off, no seat, another window):
    /// nothing else may try.
    Refused(String),
    /// Anything else (timeout, broken socket, a rejected op): fail closed as well.
    Other(String),
}

/// Sorts a `dive_*` error (see [`DiveFailure`]).
pub fn classify_dive_error(err: &io::Error) -> DiveFailure {
    let text = err.to_string();
    let gone = matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused | io::ErrorKind::Unsupported);
    if gone || text.contains("unknown variant `dive_") {
        DiveFailure::NoDiveProtocol
    } else if let Some(why) = text.strip_prefix("refused: ") {
        DiveFailure::Refused(why.to_string())
    } else {
        DiveFailure::Other(text)
    }
}

/// The one refusal over the lease itself that comes without a reason.
const NOT_AN_ACT_LEASE: &str = "refused: dive_input requires an 'act' lease";

/// What `lume-comp` answered to a `dive_input` that it turned down or broke off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputRefused {
    /// None for a batch that is wrong in itself: an unknown key, over a limit.
    pub reason: Option<DiveReason>,
    pub error: String,
    pub ops_done: u64,
    pub typed: u64,
    /// It said both numbers: only then is 0 the word of `lume-comp` that nothing went out.
    pub counted: bool,
}

impl InputRefused {
    /// The answer inside an error of [`DiveLeaseClient::send_input_to`]. None when no answer came, and then
    /// nobody knows how much of the batch went out.
    pub fn of(err: &io::Error) -> Option<&Self> {
        err.get_ref()?.downcast_ref()
    }

    pub fn reason_of(err: &io::Error) -> Option<DiveReason> {
        Self::of(err)?.reason
    }
}

impl std::fmt::Display for InputRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)?;
        // Who reads this must not send again what is already there.
        if self.ops_done + self.typed > 0 {
            write!(f, " (after {} operations and {} characters, which already went out)", self.ops_done, self.typed)?;
        }
        Ok(())
    }
}

impl std::error::Error for InputRefused {}

/// `lume-comp` answered `ok`, and that fewer letters went out than were in the text.
pub const SHORT_TEXT: &str = "the text did not go out whole: lume-comp counts fewer letters than were sent";

fn letters_in(ops: &[DiveInputOp]) -> u64 {
    ops.iter().map(|op| if let DiveInputOp::TypeText { text } = op { text.chars().count() as u64 } else { 0 }).sum()
}

/// Whether the lease is still good after `dive_input` failed: a batch `lume-comp` turned down
/// (a bad op, another window) leaves it held, while a broken socket, a timeout or any word about
/// the lease itself (revoked, unknown) means it is gone. The reason says it when there is one; a batch without its
/// window ends it too. One that this version does not know is a refusal like any other, unless its sentence speaks of
/// the lease: a newer lume-comp is no reason to give the controls up, and one that is gone is refused the next time.
/// Without any reason the batch was wrong
/// in itself (an unknown key, over a limit): it is not sent again, and Esc twice is still watched for.
pub fn lease_survives(err: &io::Error) -> bool {
    use DiveReason as R;
    if let Some(reason) = InputRefused::reason_of(err) {
        return match reason {
            R::TargetGone | R::FocusElsewhere | R::PointerElsewhere | R::PointerGrabbed | R::WindowDragged | R::BatchRunning | R::KeyHeld | R::NotConfirmed | R::NoTextInput | R::FieldChanged | R::InputMethodInUse | R::UserInWindow | R::LinesInTerminal => true,
            R::TargetNotPinned | R::LeaseLost | R::SessionLocked => false,
            R::Unknown => InputRefused::of(err).is_some_and(|refused| !refused.error.to_ascii_lowercase().contains("lease")),
        };
    }
    if let Some(refused) = InputRefused::of(err) {
        // The sentence may repeat what was asked for: "unknown keysym 'release'" has a lease in it.
        return !refused.error.starts_with(NOT_AN_ACT_LEASE);
    }
    err.kind() == io::ErrorKind::Other && !err.to_string().to_ascii_lowercase().contains("lease")
}

/// Client handle bound to a `lume-comp` IPC socket path.
#[derive(Debug, Clone)]
pub struct LumeCompBackend {
    socket: PathBuf,
}

impl Default for LumeCompBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LumeCompBackend {
    /// Creates a backend targeting the default [`socket_path`].
    pub fn new() -> Self {
        Self { socket: socket_path() }
    }

    /// Creates a backend targeting an explicit Unix socket path.
    pub fn with_socket(socket: impl Into<PathBuf>) -> Self {
        Self { socket: socket.into() }
    }

    /// Returns the configured socket path.
    pub fn socket_path(&self) -> &Path {
        &self.socket
    }

    /// Fetches a one-shot [`WmState`] snapshot asynchronously.
    pub async fn snapshot(&self) -> io::Result<WmState> {
        snapshot_at(&self.socket).await
    }

    /// Fetches a one-shot [`WmState`] snapshot synchronously (for non-async callers).
    pub fn snapshot_blocking(&self) -> io::Result<WmState> {
        snapshot_blocking_at(&self.socket)
    }

    /// Sends a [`WmAction`] asynchronously and verifies the compositor's acknowledgement.
    pub async fn send_action(&self, action: WmAction) -> io::Result<()> {
        send_action_at(&self.socket, action).await
    }

    /// The same for the Dive, which says the turn that `action` is of, if one is open: `lume-comp` turns it down once the user
    /// stopped that one.
    pub async fn send_action_of_turn(&self, action: WmAction, turn: Option<u64>) -> io::Result<()> {
        send_action_of_turn_at(&self.socket, action, turn).await
    }

    /// Takes the window `id` to the output of this name (as in [`WmState::outputs`]), and gives back the name of the one it is on then.
    /// An error of the kind `Unsupported` says that this `lume-comp` is too old for it.
    pub async fn move_window_to_output(&self, id: &str, output: &str, turn: Option<u64>) -> io::Result<String> {
        let action = WmAction::MoveWindowToOutput { id: id.into(), output: output.into() };
        let resp = send_request_at(&self.socket, &WmRequest::Action { action, turn }).await?;
        match (resp.ok, resp.output, resp.error) {
            (true, Some(output), _) => Ok(output),
            (false, _, Some(why)) if why.contains("unknown variant `move_window_to_output`") => Err(io::Error::new(io::ErrorKind::Unsupported, "this lume-comp cannot take a window to another output")),
            (_, _, why) => Err(io::Error::other(why.unwrap_or_else(|| "lume-comp did not say where the window is".into()))),
        }
    }

    /// Sends a [`WmAction`] synchronously (for non-async callers).
    pub fn send_action_blocking(&self, action: WmAction) -> io::Result<()> {
        send_action_blocking_at(&self.socket, action)
    }

    /// Subscribes to live [`WmState`] updates with automatic reconnection.
    pub fn subscribe(&self) -> watch::Receiver<WmState> {
        subscribe_at(self.socket.clone(), None)
    }

    /// Subscribes to live [`WmState`] updates and [`TouchGesture`] events with
    /// automatic reconnection.
    pub fn subscribe_with_gestures(&self) -> (watch::Receiver<WmState>, broadcast::Receiver<TouchGesture>) {
        let (gtx, grx) = broadcast::channel(64);
        let state_rx = subscribe_at(self.socket.clone(), Some(gtx));
        (state_rx, grx)
    }

    /// Subscribes to live [`WmState`] updates and invokes `on_gesture` for every
    /// [`TouchGesture`] received on the stream.
    pub fn subscribe_with_callback<F>(&self, on_gesture: F) -> watch::Receiver<WmState>
    where
        F: Fn(TouchGesture) + Send + 'static,
    {
        subscribe_with_callback_at(self.socket.clone(), on_gesture)
    }
}

/// Fetches a one-shot [`WmState`] snapshot from the default `lume-comp` socket.
pub async fn snapshot() -> io::Result<WmState> {
    snapshot_at(&socket_path()).await
}

/// Fetches a one-shot [`WmState`] snapshot from `path`.
pub async fn snapshot_at(path: &Path) -> io::Result<WmState> {
    let resp = send_request_at(path, &WmRequest::Snapshot).await?;
    if resp.ok {
        resp.state.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "lume-comp snapshot missing state"))
    } else {
        Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp snapshot failed".into())))
    }
}

/// Synchronous one-shot [`WmState`] snapshot from the default `lume-comp` socket.
pub fn snapshot_blocking() -> io::Result<WmState> {
    snapshot_blocking_at(&socket_path())
}

/// The monitors, for whoever must not know the windows.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Monitors {
    #[serde(default)]
    pub outputs: Vec<WmOutput>,
    #[serde(default)]
    focused_output: String,
}

impl Monitors {
    /// The focused monitor, or the first one.
    pub fn focused(&self) -> Option<&WmOutput> {
        let named = |o: &&WmOutput| o.focused || (!self.focused_output.is_empty() && o.name == self.focused_output);
        self.outputs.iter().find(named).or_else(|| self.outputs.first())
    }
}

/// `lume-comp` tells the monitors only together with the windows, so those are skipped as the answer
/// is read: no title is kept, nor can be asked for later.
pub fn monitors_blocking() -> io::Result<Monitors> {
    monitors_blocking_at(&socket_path())
}

pub fn monitors_blocking_at(path: &Path) -> io::Result<Monitors> {
    #[derive(serde::Deserialize)]
    struct Answer {
        state: Option<Monitors>,
    }
    let line = request_line_blocking_at(path, &WmRequest::Snapshot)?;
    // without the line in the error: the titles are in it
    let answer = serde_json::from_str::<Answer>(line.trim());
    answer.ok().and_then(|a| a.state).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "lume-comp told no monitors"))
}

/// Synchronous one-shot [`WmState`] snapshot from `path`.
pub fn snapshot_blocking_at(path: &Path) -> io::Result<WmState> {
    let resp = send_request_blocking_at(path, &WmRequest::Snapshot)?;
    if resp.ok {
        resp.state.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "lume-comp snapshot missing state"))
    } else {
        Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp snapshot failed".into())))
    }
}

/// Outcome of delegating a command to `lume-comp` via `WmAction::Exec`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecOutcome { Executed, NotExecuted, Uncertain }
impl ExecOutcome {
    pub fn handled(self) -> bool { !matches!(self, Self::NotExecuted) }
}

/// POSIX single-quote `arg` for `/bin/sh -c` (`'` -> `'\''`); `None` on NUL.
pub fn shell_quote_arg(arg: &str) -> Option<String> {
    if arg.bytes().any(|b| b == 0) { return None; }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for (i, part) in arg.split('\'').enumerate() {
        if i > 0 { out.push_str("'\\''"); }
        out.push_str(part);
    }
    out.push('\'');
    Some(out)
}

/// Formats `exec 'program' 'arg'...` (or `command --` if leading `-`) for `/bin/sh -c`.
pub fn shell_command<I, S>(program: &str, args: I) -> Option<String>
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    if program.is_empty() { return None; }
    let mut cmd = format!("{}{}", if program.starts_with('-') { "command -- " } else { "exec " }, shell_quote_arg(program)?);
    for arg in args { cmd.push(' '); cmd.push_str(&shell_quote_arg(arg.as_ref().to_str()?)?); }
    Some(cmd)
}

fn read_exec_reply(stream: StdUnixStream) -> ExecOutcome {
    let _ = stream.set_nonblocking(false); let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let mut line = String::new();
    match StdBufReader::new(stream).read_line(&mut line) {
        Ok(n) if n > 0 => match serde_json::from_str::<WmResponse>(line.trim()) {
            Ok(resp) if resp.ok => ExecOutcome::Executed,
            Ok(_) => ExecOutcome::NotExecuted,
            Err(_) => ExecOutcome::Uncertain,
        },
        _ => ExecOutcome::Uncertain,
    }
}

fn exec_payload(cmd: &str) -> Option<String> {
    if cmd.trim().is_empty() { return None; }
    let mut s = serde_json::to_string(&WmRequest::Action { action: WmAction::Exec { cmd: cmd.to_string() }, turn: None }).ok()?;
    s.push('\n');
    Some(s)
}

/// Sends `WmAction::Exec { cmd }` to `path`, never logging `cmd`.
pub fn try_exec_at(path: &Path, cmd: &str) -> ExecOutcome {
    let Some(payload) = exec_payload(cmd) else { return ExecOutcome::NotExecuted; };
    let Ok(mut s) = StdUnixStream::connect(path) else { return ExecOutcome::NotExecuted; };
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    if s.write_all(payload.as_bytes()).is_err() || s.flush().is_err() { return ExecOutcome::NotExecuted; }
    read_exec_reply(s)
}

/// Delegates `program` + `args` to `lume-comp` via `WmAction::Exec` when active.
pub fn try_exec_command<I, S>(program: &str, args: I) -> ExecOutcome
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    if crate::detect_compositor() != crate::CompositorKind::LumeComp { return ExecOutcome::NotExecuted; }
    let Some(cmd) = shell_command(program, args) else { return ExecOutcome::NotExecuted; };
    try_exec_at(&socket_path(), &cmd)
}

/// `command` as a line of shell for lume-comp, in its folder. None: no such
/// program (lume-comp would not say), something in it is not UTF-8, or it has
/// an environment of its own.
fn command_line(command: &std::process::Command) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    if command.get_envs().next().is_some() { return None; }
    let runnable = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    let name = Path::new(command.get_program());
    let program = if name.components().count() > 1 {
        Some(name.to_path_buf()).filter(|p| p.is_absolute() && runnable(p))
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_absolute() && runnable(p))
    }?;
    let run = shell_command(program.to_str()?, command.get_args())?;
    match command.get_current_dir() {
        Some(dir) => Some(format!("cd -- {} && {run}", shell_quote_arg(dir.to_str()?)?)),
        None => Some(run),
    }
}

/// Has lume-comp start `command`, which gives each app a systemd scope of its
/// own: started by another app it would run in that one's. False: it is the
/// caller's to start.
pub fn start(command: &std::process::Command) -> bool {
    crate::detect_compositor() == crate::CompositorKind::LumeComp && start_at(&socket_path(), command)
}

fn start_at(path: &Path, command: &std::process::Command) -> bool {
    command_line(command).is_some_and(|line| try_exec_at(path, &line).handled())
}

/// Writes `WmAction::Exec` non-blocking right away (before UI hide) and reads reply / runs `fallback` off-thread.
pub fn spawn_exec_command<I, S>(program: &str, args: I, fallback: impl FnOnce() + Send + 'static)
where I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr> {
    let sent = if crate::detect_compositor() == crate::CompositorKind::LumeComp
        && let Some(payload) = shell_command(program, args).and_then(|c| exec_payload(&c))
        && let Ok(mut s) = StdUnixStream::connect(socket_path())
    {
        let _ = s.set_nonblocking(true);
        match s.write(payload.as_bytes()) {
            Ok(n) if n == payload.len() => Some((s, None)),
            Ok(n) => Some((s, Some((payload, n)))),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Some((s, Some((payload, 0)))),
            Err(_) => None,
        }
    } else { None };
    std::thread::spawn(move || {
        let out = match sent {
            Some((s, None)) => read_exec_reply(s),
            Some((mut s, Some((p, off)))) => {
                let _ = s.set_nonblocking(false); let _ = s.set_write_timeout(Some(IO_TIMEOUT));
                if s.write_all(&p.as_bytes()[off..]).is_ok() { read_exec_reply(s) } else { ExecOutcome::NotExecuted }
            }
            None => ExecOutcome::NotExecuted,
        };
        if !out.handled() { fallback(); }
    });
}

/// Sends a [`WmAction`] to the default `lume-comp` socket.
pub async fn send_action(action: WmAction) -> io::Result<()> {
    send_action_at(&socket_path(), action).await
}

/// Sends a [`WmAction`] to `path`.
pub async fn send_action_at(path: &Path, action: WmAction) -> io::Result<()> {
    send_action_of_turn_at(path, action, None).await
}

/// The same for the turn of the Dive that it is of, if there is one: see [`WmRequest::Action`].
async fn send_action_of_turn_at(path: &Path, action: WmAction, turn: Option<u64>) -> io::Result<()> {
    let resp = send_request_at(path, &WmRequest::Action { action, turn }).await?;
    if resp.ok {
        Ok(())
    } else {
        Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp action failed".into())))
    }
}

/// Synchronous [`WmAction`] send to the default `lume-comp` socket.
pub fn send_action_blocking(action: WmAction) -> io::Result<()> {
    send_action_blocking_at(&socket_path(), action)
}

/// Synchronous [`WmAction`] send to `path`.
pub fn send_action_blocking_at(path: &Path, action: WmAction) -> io::Result<()> {
    let resp = send_request_blocking_at(path, &WmRequest::Action { action, turn: None })?;
    if resp.ok {
        Ok(())
    } else {
        Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp action failed".into())))
    }
}

/// Subscribes to live [`WmState`] updates from the default `lume-comp` socket,
/// reconnecting automatically when the compositor restarts.
pub fn subscribe() -> watch::Receiver<WmState> {
    subscribe_at(socket_path(), None)
}

/// Subscribes to live [`WmState`] updates and [`TouchGesture`] events from the
/// default `lume-comp` socket, reconnecting automatically.
pub fn subscribe_with_gestures() -> (watch::Receiver<WmState>, broadcast::Receiver<TouchGesture>) {
    let (gtx, grx) = broadcast::channel(64);
    let state_rx = subscribe_at(socket_path(), Some(gtx));
    (state_rx, grx)
}

/// Subscribes to live [`WmState`] updates and invokes `on_gesture` for every
/// [`TouchGesture`] event received from the default `lume-comp` socket.
pub fn subscribe_with_callback<F>(on_gesture: F) -> watch::Receiver<WmState>
where
    F: Fn(TouchGesture) + Send + 'static,
{
    subscribe_with_callback_at(socket_path(), on_gesture)
}

/// Subscribes to `path`, publishing [`WmState`] changes to the returned watch
/// receiver and optional [`TouchGesture`] events to `gesture_tx`.
pub fn subscribe_at(
    path: PathBuf,
    gesture_tx: Option<broadcast::Sender<TouchGesture>>,
) -> watch::Receiver<WmState> {
    subscribe_with_callback_at(path, move |gesture| {
        if let Some(tx) = &gesture_tx {
            let _ = tx.send(gesture);
        }
    })
}

/// Subscribes to `path`, publishing [`WmState`] changes to the returned watch
/// receiver and passing every [`TouchGesture`] event to `on_gesture`.
pub fn subscribe_with_callback_at<F>(path: PathBuf, on_gesture: F) -> watch::Receiver<WmState>
where
    F: Fn(TouchGesture) + Send + 'static,
{
    let (tx, rx) = watch::channel(WmState::default());
    tokio::spawn(async move {
        let subscribe_line = match serde_json::to_string(&WmRequest::Subscribe) {
            Ok(mut s) => {
                s.push('\n');
                s
            }
            Err(err) => {
                log::error!("lume-comp subscribe serialize failed: {err}");
                return;
            }
        };

        loop {
            if tx.is_closed() {
                return;
            }

            // Seed state immediately in case the subscribe stream only pushes diffs.
            if let Ok(state) = snapshot_at(&path).await {
                publish_if_changed(&tx, state);
            }

            let stream = match UnixStream::connect(&path).await {
                Ok(s) => s,
                Err(_) => {
                    tokio::select! {
                        _ = tx.closed() => return,
                        _ = tokio::time::sleep(RECONNECT_DELAY) => continue,
                    }
                }
            };

            let (read_half, mut write_half) = stream.into_split();
            if let Err(err) = write_half.write_all(subscribe_line.as_bytes()).await {
                log::warn!("lume-comp subscribe write failed: {err}");
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep(RECONNECT_DELAY) => continue,
                }
            }
            let _ = write_half.flush().await;

            let mut lines = BufReader::new(read_half).lines();
            loop {
                let next = tokio::select! {
                    _ = tx.closed() => return,
                    line = lines.next_line() => line,
                };
                match next {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<WmEvent>(trimmed) {
                            Ok(WmEvent::State { state }) => publish_if_changed(&tx, state),
                            Ok(WmEvent::TouchGesture { gesture }) => on_gesture(gesture),
                            Ok(WmEvent::DiveLease { .. } | WmEvent::DiveAborted { .. } | WmEvent::PopupTone { .. }) => {}
                            Err(err) => {
                                log::debug!("lume-comp ignoring unrecognized event line: {err}");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        log::warn!("lume-comp subscribe read error: {err}");
                        break;
                    }
                }
            }

            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(RECONNECT_DELAY) => {}
            }
        }
    });
    rx
}

fn publish_if_changed(tx: &watch::Sender<WmState>, state: WmState) {
    tx.send_if_modified(|cur| {
        if *cur == state {
            false
        } else {
            *cur = state;
            true
        }
    });
}

async fn send_request_at(path: &Path, req: &WmRequest) -> io::Result<WmResponse> {
    ask_at(path, req).await
}

/// Asks `lume-comp` for one thing, on a connection of its own.
async fn ask_at<T: serde::de::DeserializeOwned>(path: &Path, req: &WmRequest) -> io::Result<T> {
    let mut payload = serde_json::to_string(req).map_err(io::Error::other)?;
    payload.push('\n');

    tokio::time::timeout(IO_TIMEOUT, async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "lume-comp closed socket before responding",
            ));
        }
        serde_json::from_str::<T>(line.trim())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp IPC request timed out"))?
}

/// What `lume-comp` says of the last press on the window of the Dive.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct LastPress {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    /// A device of this computer pressed it and let it go, the same one, with nothing else in between.
    #[serde(default)]
    pub counts: bool,
    /// Why it does not, in a word of `who_pressed.rs` of `lume-comp`.
    #[serde(default)]
    pub why: Option<String>,
    /// When, as CLOCK_MONOTONIC in ms, and where on the surface.
    #[serde(default)]
    pub pressed: Option<(u64, f64, f64)>,
    #[serde(default)]
    pub released: Option<(u64, f64, f64)>,
}

/// What pressed the window of the process `pid` last. To ask spends it. A `lume-comp` that cannot tell is an error of the kind
/// `Unsupported`.
pub async fn last_press_at(path: &Path, pid: u32) -> io::Result<LastPress> {
    let said: LastPress = ask_at(path, &WmRequest::DiveLastPress { pid }).await?;
    match said.error {
        _ if said.ok => Ok(said),
        Some(why) if why.contains("unknown variant `dive_last_press`") => Err(io::Error::new(io::ErrorKind::Unsupported, why)),
        why => Err(io::Error::other(why.unwrap_or_else(|| "lume-comp dive_last_press failed".into()))),
    }
}

/// Reply to [`WmRequest::LayerGeometry`].
#[derive(Debug, serde::Deserialize)]
struct LayerGeometryReply {
    ok: bool,
    #[serde(default)]
    layer: Option<WmLayerGeometry>,
    #[serde(default)]
    error: Option<String>,
}

/// Where the layer surface of `namespace` is, from the default `lume-comp` socket.
pub fn layer_geometry_blocking(namespace: &str) -> io::Result<WmLayerGeometry> {
    layer_geometry_blocking_at(&socket_path(), namespace)
}

/// Where the layer surface of `namespace` is, from `path`.
pub fn layer_geometry_blocking_at(path: &Path, namespace: &str) -> io::Result<WmLayerGeometry> {
    let line = request_line_blocking_at(path, &WmRequest::LayerGeometry { namespace: namespace.to_string() })?;
    layer_geometry_from(&line)
}

/// Where the layer surface of `namespace` is, from the default `lume-comp` socket (async).
pub async fn layer_geometry(namespace: &str) -> io::Result<WmLayerGeometry> {
    Connection::open().await?.layer_geometry(namespace).await
}

fn layer_geometry_from(line: &str) -> io::Result<WmLayerGeometry> {
    let reply: LayerGeometryReply = serde_json::from_str(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))?;
    match (reply.ok, reply.layer) {
        (true, Some(layer)) => Ok(layer),
        (_, _) => Err(io::Error::other(reply.error.unwrap_or_else(|| "lume-comp layer_geometry failed".into()))),
    }
}

/// A connection to `lume-comp` kept open, one request after the other. What is asked on it that
/// lasts (a layer surface kept out of captures) lasts as long as it is open.
pub struct Connection {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

impl Connection {
    /// Opens one to the default `lume-comp` socket.
    pub async fn open() -> io::Result<Self> {
        Self::open_at(&socket_path()).await
    }

    pub async fn open_at(path: &Path) -> io::Result<Self> {
        let stream = tokio::time::timeout(IO_TIMEOUT, UnixStream::connect(path))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp did not answer"))??;
        let (reader, writer) = stream.into_split();
        Ok(Connection { reader: BufReader::new(reader), writer })
    }

    async fn request_line(&mut self, req: &WmRequest) -> io::Result<String> {
        let mut payload = serde_json::to_string(req).map_err(io::Error::other)?;
        payload.push('\n');
        tokio::time::timeout(IO_TIMEOUT, async {
            self.writer.write_all(payload.as_bytes()).await?;
            let mut line = String::new();
            if self.reader.read_line(&mut line).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "lume-comp closed socket before responding",
                ));
            }
            Ok(line)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp IPC request timed out"))?
    }

    /// Sends a [`WmAction`] and checks the acknowledgement.
    pub async fn send_action(&mut self, action: WmAction) -> io::Result<()> {
        let line = self.request_line(&WmRequest::Action { action, turn: None }).await?;
        let resp: WmResponse = serde_json::from_str(line.trim())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))?;
        if resp.ok {
            Ok(())
        } else {
            Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp action failed".into())))
        }
    }

    /// Where this process's layer surface of `namespace` is.
    pub async fn layer_geometry(&mut self, namespace: &str) -> io::Result<WmLayerGeometry> {
        let line = self
            .request_line(&WmRequest::LayerGeometry { namespace: namespace.to_string() })
            .await?;
        layer_geometry_from(&line)
    }
}

fn send_request_blocking_at(path: &Path, req: &WmRequest) -> io::Result<WmResponse> {
    let line = request_line_blocking_at(path, req)?;
    serde_json::from_str::<WmResponse>(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))
}

fn request_line_blocking_at(path: &Path, req: &WmRequest) -> io::Result<String> {
    let mut payload = serde_json::to_string(req).map_err(io::Error::other)?;
    payload.push('\n');

    let mut stream = StdUnixStream::connect(path)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;

    let mut reader = StdBufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "lume-comp closed socket before responding",
        ));
    }
    Ok(line)
}

/// Live compositor event relevant to Lume Dive.
#[derive(Debug, Clone, PartialEq)]
pub enum DiveStreamEvent {
    State(WmState),
    Lease(DiveLeaseSnapshot),
    Aborted { lease_id: u64, reason: DiveAbortReason, turn: Option<u64> },
    /// The connection was lost: until the next one nobody hears of a lease that ends, or that
    /// `lume-comp` itself is another one now.
    Disconnected,
}

/// A turn `lume-comp` knows of (`dive_turn`): Esc twice stops it with a lease or without one. It is
/// over once this is dropped.
pub struct DiveTurnClient {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    _writer: tokio::net::unix::OwnedWriteHalf,
}

impl DiveTurnClient {
    /// `since_ms`: when the request was taken (`WmRequest::DiveTurn`). Without it only what comes from now on stops it.
    pub async fn open_at(path: &Path, turn: u64, since_ms: Option<u64>) -> io::Result<Self> {
        let stream = tokio::time::timeout(IO_TIMEOUT, UnixStream::connect(path))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp connect timed out"))??;
        let (read_half, mut writer) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let resp = roundtrip_persistent(&mut reader, &mut writer, &WmRequest::DiveTurn { turn, since_ms }).await?;
        if !resp.ok {
            return Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp dive_turn failed".into())));
        }
        Ok(Self { reader, _writer: writer })
    }

    /// Whether `turn`, which another connection holds, still goes on. An Esc that `lume-comp` did not see yet is not in the answer.
    pub async fn goes_on_at(path: &Path, turn: u64) -> io::Result<()> {
        let resp = send_request_at(path, &WmRequest::DiveTurnCheck { turn }).await?;
        if resp.ok { Ok(()) } else { Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp dive_turn_check failed".into()))) }
    }

    /// Returns when `lume-comp` is no longer there.
    pub async fn closed(&mut self) {
        let mut line = String::new();
        while matches!(self.reader.read_line(&mut line).await, Ok(n) if n > 0) {
            line.clear();
        }
    }
}

/// What `lume-comp` answers to all that is of the Dive while `dive.json` says that it is off. To the Dive that is installed
/// it names what it can do as well.
pub const DIVE_IS_OFF: &str = "refused: dive is off in dive.json";

/// What the `lume-comp` that runs is to the Dive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Serves {
    /// It can do all of [`NEEDED`], and listens for Esc twice.
    Listens,
    /// It can do all of it, and listens for nothing until `dive.json` says that the Dive is on.
    Off,
    TooOld,
}

fn no_lease_id() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "lume-comp dive_acquire missing lease_id")
}

/// The number of a turn that nobody has, see [`DiveLeaseClient::is_open_at`].
pub const ONLY_ASKS: u64 = u64::MAX;
/// What `lume-comp` answers to that, word for word, while the screen is open.
pub const NO_SUCH_TURN: &str = "refused: the turn is over";

/// Persistent Unix-socket client owning a Lume Dive control lease on `lume-comp`.
///
/// Keeping the socket open binds the lease lifetime to this handle: dropping it closes
/// the socket and causes `lume-comp` to revoke the lease and release any held inputs.
pub struct DiveLeaseClient {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
    lease_id: u64,
    mode: DiveMode,
    one_escape: bool,
    asks_who_scrolls: bool,
    puts_text: bool,
    counts_hands: bool,
    settled: Option<bool>,
    /// For the next batch alone, see [`DiveLeaseClient::only_after`].
    hand: Option<u64>,
}

/// A batch with what is no key and no pointer, see [`DiveLeaseClient::prepare_text`]. It is none of [`DiveInputOp`], so nothing else can send it.
#[derive(serde::Serialize)]
struct TextBatch<'a> {
    op: &'static str,
    lease_id: u64,
    ops: [TextOp<'a>; 1],
    target_window_id: &'a str,
    target_pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    hand: Option<u64>,
}

#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TextOp<'a> {
    PrepareText,
    InsertText { text: &'a str, field: u64 },
}

impl DiveLeaseClient {
    /// Connects to `path` and acquires a control lease in `mode`.
    pub async fn acquire_at(path: &Path, mode: DiveMode, holder: &str) -> io::Result<Self> {
        Self::acquire_for(path, mode, holder, None).await
    }

    /// The same for a turn that has a [`DiveTurnClient`].
    pub async fn acquire_for(path: &Path, mode: DiveMode, holder: &str, turn: Option<u64>) -> io::Result<Self> {
        let (reader, writer, answer) = Self::ask_for(path, mode, holder, turn).await?;
        let resp = read_response(&answer)?;
        if !resp.ok {
            return Err(io::Error::other(
                resp.error.unwrap_or_else(|| "lume-comp dive_acquire failed".into()),
            ));
        }
        let lease_id = resp.lease_id.ok_or_else(no_lease_id)?;
        if !can_all(&answer) {
            // The connection closes here, and the lease goes with it before anything was sent.
            return Err(io::Error::new(io::ErrorKind::Unsupported, "this lume-comp is too old for Dive"));
        }
        Ok(Self { reader, writer, lease_id, mode, one_escape: names(&answer, "one_escape"), asks_who_scrolls: names(&answer, "pointer_settled"), puts_text: names(&answer, "insert_text"), counts_hands: names(&answer, "hand"), settled: None, hand: None })
    }

    /// Asks for a lease and gives back the line that answers it, and its connection.
    async fn ask_for(
        path: &Path,
        mode: DiveMode,
        holder: &str,
        turn: Option<u64>,
    ) -> io::Result<(BufReader<tokio::net::unix::OwnedReadHalf>, tokio::net::unix::OwnedWriteHalf, String)> {
        let stream = tokio::time::timeout(IO_TIMEOUT, UnixStream::connect(path))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp connect timed out"))??;
        let (read_half, mut writer) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let req = WmRequest::DiveAcquire { mode, holder: holder.to_string(), turn };
        let answer = exchange(IO_TIMEOUT, &mut reader, &mut writer, &req).await?;
        Ok((reader, writer, answer))
    }

    /// Whether the `lume-comp` at `path` can do all of [`NEEDED`]. It is asked with a lease that only looks, which
    /// is given back at once: that one sends nothing, moves no focus, and needs no Dive that is on. An error says
    /// that nobody knows. The user may wait for it, so all of it has the time of one request, and nobody waits
    /// until it is given back.
    pub async fn can_act_at(path: &Path) -> io::Result<bool> {
        Ok(Self::serves_at(path).await? != Serves::TooOld)
    }

    /// Whether the screen is open. It is asked with a lease for a turn that nobody has: `lume-comp` looks at the lock first and at the turn
    /// next, so nothing is given, nothing is taken from whoever has a lease, and nobody is told. One from before `dive_turn` gives it, and it
    /// is given back. Any other answer, and none, is an error.
    pub async fn is_open_at(path: &Path) -> io::Result<()> {
        let asked = async {
            let (_reader, writer, answer) = Self::ask_for(path, DiveMode::Guide, "lume-dived", Some(ONLY_ASKS)).await?;
            let resp = read_response(&answer)?;
            if !resp.ok {
                let why = resp.error.unwrap_or_else(|| "lume-comp dive_acquire failed".into());
                return if why == NO_SUCH_TURN { Ok(()) } else { Err(io::Error::other(why)) };
            }
            let back = serde_json::to_string(&WmRequest::DiveRelease { lease_id: resp.lease_id.ok_or_else(no_lease_id)? }).map_err(io::Error::other)?;
            let _ = writer.try_write(format!("{back}\n").as_bytes());
            Ok(())
        };
        tokio::time::timeout(IO_TIMEOUT, asked).await.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "lume-comp did not answer")))
    }

    /// The same, and whether it listens for the Dive already.
    pub async fn serves_at(path: &Path) -> io::Result<Serves> {
        let asked = tokio::time::timeout(IO_TIMEOUT, Self::ask_what_it_can(path)).await;
        asked.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "lume-comp did not answer")))
    }

    async fn ask_what_it_can(path: &Path) -> io::Result<Serves> {
        let (_reader, writer, answer) = Self::ask_for(path, DiveMode::Guide, "lume-dived", None).await?;
        let resp = read_response(&answer)?;
        if resp.ok {
            let lease_id = resp.lease_id.ok_or_else(no_lease_id)?;
            if !can_all(&answer) {
                return Ok(Serves::TooOld);
            }
            // Said before anything else is asked for. It ends with its connection too, which closes here.
            let back = serde_json::to_string(&WmRequest::DiveRelease { lease_id }).map_err(io::Error::other)?;
            let _ = writer.try_write(format!("{back}\n").as_bytes());
            return Ok(Serves::Listens);
        }
        let why = resp.error.unwrap_or_else(|| "lume-comp dive_acquire failed".into());
        match why.as_str() {
            _ if why.contains("unknown variant `dive_") => Ok(Serves::TooOld),
            // One that does not name what it can do may be any.
            DIVE_IS_OFF if names_any(&answer) => Ok(if can_all(&answer) { Serves::Off } else { Serves::TooOld }),
            _ => Err(io::Error::other(why)),
        }
    }

    /// Acquires a control lease on the default `lume-comp` socket.
    pub async fn acquire(mode: DiveMode, holder: &str) -> io::Result<Self> {
        Self::acquire_at(&socket_path(), mode, holder).await
    }

    pub const fn lease_id(&self) -> u64 {
        self.lease_id
    }

    pub const fn mode(&self) -> DiveMode {
        self.mode
    }

    /// Whether one Esc stops a turn of this `lume-comp`. Without that it takes two.
    pub const fn one_escape(&self) -> bool {
        self.one_escape
    }

    /// Whether this `lume-comp` keeps the pointer where it scrolled until the program says that it read all that came before.
    pub const fn asks_who_scrolls(&self) -> bool {
        self.asks_who_scrolls
    }

    /// Whether this `lume-comp` can give a field a text that is no keys.
    pub const fn puts_text(&self) -> bool {
        self.puts_text
    }

    /// Whether this `lume-comp` knows how often the hand of the user was in a window.
    pub const fn counts_hands(&self) -> bool {
        self.counts_hands
    }

    /// How often the hand of the user was in the window: a button or a key that they pressed there. To move the mouse is none, and neither is what
    /// `lume-comp` keeps for itself or what a lease sent.
    pub async fn hand_in(&mut self, target_window_id: &str) -> io::Result<u64> {
        let req = WmRequest::DiveHand { lease_id: self.lease_id, target_window_id: target_window_id.into() };
        let resp = roundtrip_persistent(&mut self.reader, &mut self.writer, &req).await?;
        match resp.hand.filter(|_| resp.ok) {
            Some(hand) => Ok(hand),
            None => Err(io::Error::other(resp.error.unwrap_or_else(|| "lume-comp dive_hand failed".into()))),
        }
    }

    /// The next batch goes out only if the hand of the user was in its window just so often: looked at as it goes out, so none comes in between.
    pub fn only_after(&mut self, hand: Option<u64>) {
        self.hand = hand;
    }

    /// The count that the next batch goes out for.
    pub(crate) const fn meant(&self) -> Option<u64> {
        self.hand
    }

    /// Has the window say which of its fields takes a text, and gives back the number of that one. It is another one once the field, what it
    /// says of itself or the text around its caret is, so whoever asks looks at the window next, and then the text goes in.
    pub async fn prepare_text(&mut self, target_window_id: &str) -> io::Result<u64> {
        let resp = self.send_text_op(TextOp::PrepareText, target_window_id).await?;
        resp.field.ok_or_else(|| io::Error::other("lume-comp prepared a field and did not say which"))
    }

    /// Puts `text` in that field, all of it or none: a button that has the keyboard by now is not pressed by it. That it was given to the field
    /// is all that is known: a program may lose it. No line break and no other control character may be in it.
    pub async fn insert_text(&mut self, text: &str, field: u64, target_window_id: &str) -> io::Result<()> {
        let resp = self.send_text_op(TextOp::InsertText { text, field }, target_window_id).await?;
        let (all, gone) = (text.chars().count() as u64, resp.inserted.unwrap_or(0));
        if gone == all {
            return Ok(());
        }
        Err(io::Error::other(InputRefused { reason: None, error: SHORT_TEXT.into(), ops_done: resp.ops_done.unwrap_or(0), typed: gone, counted: resp.inserted.is_some() }))
    }

    async fn send_text_op(&mut self, op: TextOp<'_>, target_window_id: &str) -> io::Result<WmResponse> {
        self.settled = None;
        let req = TextBatch { op: "dive_input", lease_id: self.lease_id, ops: [op], target_window_id, target_pinned: true, hand: self.hand.take() };
        let resp = read_response(&exchange(IO_TIMEOUT, &mut self.reader, &mut self.writer, &req).await?)?;
        if resp.ok {
            return Ok(resp);
        }
        Err(io::Error::other(InputRefused {
            reason: resp.reason,
            error: resp.error.unwrap_or_else(|| "lume-comp dive_input failed".into()),
            ops_done: resp.ops_done.unwrap_or(0),
            typed: resp.inserted.unwrap_or(0),
            counted: resp.ops_done.is_some(),
        }))
    }

    /// What the last batch that went out whole was answered about itself: see [`WmResponse::settled`].
    pub const fn settled(&self) -> Option<bool> {
        self.settled
    }

    /// Sends a batch of synthetic input under this active `Act` lease, for the window that the step chose
    /// when it began: `lume-comp` refuses the batch when a pointer op would land elsewhere or the keyboard
    /// focus is on another window. There is no way to send one without a window.
    pub async fn send_input_to(&mut self, ops: Vec<DiveInputOp>, target_window_id: &str) -> io::Result<()> {
        let limit = answer_within(&ops);
        let letters = letters_in(&ops);
        self.settled = None;
        let target_window_id = Some(target_window_id.to_string());
        let req = WmRequest::DiveInput { lease_id: self.lease_id, ops, target_window_id, target_pinned: true, hand: self.hand.take() };
        let resp = roundtrip_within(limit, &mut self.reader, &mut self.writer, &req).await?;
        if resp.ok {
            self.settled = resp.settled;
            // It counts the letters that the program was sent. A program with a keyboard of its own before this may leave it none.
            match resp.typed.filter(|typed| *typed < letters) {
                Some(typed) => Err(io::Error::other(InputRefused { reason: None, error: SHORT_TEXT.into(), ops_done: resp.ops_done.unwrap_or(0), typed, counted: resp.ops_done.is_some() })),
                None => Ok(()),
            }
        } else {
            Err(io::Error::other(InputRefused {
                reason: resp.reason,
                error: resp.error.unwrap_or_else(|| "lume-comp dive_input failed".into()),
                ops_done: resp.ops_done.unwrap_or(0),
                typed: resp.typed.unwrap_or(0),
                counted: resp.ops_done.is_some() && resp.typed.is_some(),
            }))
        }
    }

    /// Its connection once more, for who has to close it while this one waits for an answer.
    pub(crate) fn line(&self) -> io::Result<std::os::unix::net::UnixStream> {
        let line: &UnixStream = self.writer.as_ref();
        Ok(line.as_fd().try_clone_to_owned()?.into())
    }

    /// Explicitly releases this control lease cleanly.
    pub async fn release(mut self) -> io::Result<()> {
        let req = WmRequest::DiveRelease { lease_id: self.lease_id };
        let resp = roundtrip_persistent(&mut self.reader, &mut self.writer, &req).await?;
        if resp.ok {
            Ok(())
        } else {
            Err(io::Error::other(
                resp.error.unwrap_or_else(|| "lume-comp dive_release failed".into()),
            ))
        }
    }
}

/// What `lume-comp` must be able to do before the Dive acts through it, as its answer to `dive_acquire`
/// names it: the input stays on the window it is for, Esc twice counts from the request on, a click lands
/// where the pointer is seen to be, also right after a menu closed, a window keeps its id for as long as it is open,
/// also while the user drags it, Esc twice turns down a window action that comes after it, and counts from when the request was
/// taken, also before `lume-comp` was told of it.
pub const NEEDED: [&str; 7] =
    ["pinned_target", "dive_turn", "pointer_confirmed", "window_id_lives", "action_turn", "dive_turn_since", "dive_turn_check"];

/// Whether `answer` has a list of what `lume-comp` can do, be it empty.
fn names_any(answer: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(answer.trim()).is_ok_and(|answer| answer["features"].is_array())
}

/// Whether `answer`, which gave a lease or says that the Dive is off, names all of [`NEEDED`]. Only the process that runs can tell: a
/// newer one on disk starts at the next login.
fn can_all(answer: &str) -> bool {
    NEEDED.into_iter().all(|name| names(answer, name))
}

fn names(answer: &str, feature: &str) -> bool {
    let answer: serde_json::Value = serde_json::from_str(answer.trim()).unwrap_or_default();
    answer["features"].as_array().is_some_and(|all| all.iter().any(|f| f == feature))
}

async fn roundtrip_persistent(
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    req: &WmRequest,
) -> io::Result<WmResponse> {
    roundtrip_within(IO_TIMEOUT, reader, writer, req).await
}

async fn roundtrip_within(
    limit: Duration,
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    req: &WmRequest,
) -> io::Result<WmResponse> {
    read_response(&exchange(limit, reader, writer, req).await?)
}

fn read_response(line: &str) -> io::Result<WmResponse> {
    serde_json::from_str::<WmResponse>(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))
}

/// Sends `req` and gives back the line that answers it.
async fn exchange(
    limit: Duration,
    reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: &mut tokio::net::unix::OwnedWriteHalf,
    req: &impl serde::Serialize,
) -> io::Result<String> {
    let mut payload = serde_json::to_string(req).map_err(io::Error::other)?;
    payload.push('\n');

    tokio::time::timeout(limit, async {
        writer.write_all(payload.as_bytes()).await?;
        writer.flush().await?;

        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "lume-comp closed socket before responding",
            ));
        }
        Ok(line)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "lume-comp IPC request timed out"))?
}

/// What a client of the popups' material hears from `lume-comp` (F70).
#[derive(Debug, Clone, PartialEq)]
pub enum ToneNews {
    /// Whether the running `lume-comp` has the material: its `popup_tones` answered `ok` (an
    /// older one refuses the request) and its glass is of this build's values
    /// (`lume_tokens::glass_agrees`), or it went away. Told on every connection, the same or
    /// not: what the client knew of the tones is to be forgotten then. With it, from the same
    /// answer, how opaque it takes a popup's card for while settings.json does not say.
    Material { has: bool, popup_default: Option<f32> },
    /// A surface's tone. Those of `popup_tones` (where every surface is now) come with no fade.
    Tone(PopupTone),
}

/// The tones of the popups of the shell (F70): on every connection whether `lume-comp` has the
/// material and the latest tone of each (`popup_tones`), then every `popup_tone` event as it comes,
/// from the default `lume-comp` socket, reconnecting when the compositor restarts. Ends when the
/// receiver is dropped.
pub fn subscribe_popup_tones() -> tokio::sync::mpsc::UnboundedReceiver<ToneNews> {
    subscribe_popup_tones_at(socket_path())
}

/// Whether a line of the event stream is a `popup_tone` event: the rest (every `WmState`) is let
/// go unread.
fn is_popup_tone_line(line: &str) -> bool {
    line.trim_start().starts_with(r#"{"event":"popup_tone""#)
}

/// [`subscribe_popup_tones`] from `path`.
pub fn subscribe_popup_tones_at(path: PathBuf) -> tokio::sync::mpsc::UnboundedReceiver<ToneNews> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let subscribe_line = match serde_json::to_string(&WmRequest::Subscribe) {
            Ok(s) => s + "\n",
            Err(_) => return,
        };
        // Told on every connection made, the same or not (2m2 of R-F70: a lume-comp that went
        // and came back between two tries is a new one, whose tones all come again); while it
        // cannot be reached, once.
        let mut told: Option<bool> = None;
        let mut tell = move |tx: &tokio::sync::mpsc::UnboundedSender<ToneNews>, reply: Option<&PopupTonesReply>, connected: bool| {
            let has = reply.is_some_and(|r| lume_tokens::glass_heard(r.popup_glass.as_deref()));
            if !connected && told == Some(has) {
                return true;
            }
            told = Some(has);
            tx.send(ToneNews::Material { has, popup_default: reply.and_then(|r| r.popup_default) }).is_ok()
        };
        loop {
            if tx.is_closed() {
                return;
            }
            // Subscribed first, asked after: a tone decided in between comes twice, never not at all.
            let stream = match UnixStream::connect(&path).await {
                Ok(s) => s,
                Err(_) => {
                    // No lume-comp (yet): no material.
                    if !tell(&tx, None, false) {
                        return;
                    }
                    tokio::select! {
                        _ = tx.closed() => return,
                        _ = tokio::time::sleep(RECONNECT_DELAY) => continue,
                    }
                }
            };
            let (read_half, mut write_half) = stream.into_split();
            if write_half.write_all(subscribe_line.as_bytes()).await.is_err() {
                tokio::select! {
                    _ = tx.closed() => return,
                    _ = tokio::time::sleep(RECONNECT_DELAY) => continue,
                }
            }
            let _ = write_half.flush().await;
            match popup_tones_at(&path).await {
                Ok(reply) => {
                    if !tell(&tx, Some(&reply), true) {
                        return;
                    }
                    for mut tone in reply.tones {
                        tone.fade_ms = 0;
                        if tx.send(ToneNews::Tone(tone)).is_err() {
                            return;
                        }
                    }
                }
                // An older lume-comp: no material, the popups as before.
                Err(err) => {
                    log::debug!("lume-comp popup_tones: {err}");
                    if !tell(&tx, None, true) {
                        return;
                    }
                }
            }
            let mut lines = BufReader::new(read_half).lines();
            loop {
                let next = tokio::select! {
                    _ = tx.closed() => return,
                    line = lines.next_line() => line,
                };
                let Ok(Some(line)) = next else { break };
                if !is_popup_tone_line(&line) {
                    continue;
                }
                if let Ok(WmEvent::PopupTone { tone }) = serde_json::from_str::<WmEvent>(line.trim())
                    && tx.send(ToneNews::Tone(tone)).is_err()
                {
                    return;
                }
            }
            tokio::select! {
                _ = tx.closed() => return,
                _ = tokio::time::sleep(RECONNECT_DELAY) => {}
            }
        }
    });
    rx
}

/// The latest tone of every popup on the screen and how opaque one is by default
/// (`{"op":"popup_tones"}`), from `path`.
pub async fn popup_tones_at(path: &Path) -> io::Result<PopupTonesReply> {
    let line = Connection::open_at(path).await?.request_line(&WmRequest::PopupTones).await?;
    let reply: PopupTonesReply = serde_json::from_str(line.trim())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid lume-comp response: {e}")))?;
    if reply.ok {
        Ok(reply)
    } else {
        Err(io::Error::other(reply.error.unwrap_or_else(|| "lume-comp popup_tones failed".into())))
    }
}

/// Subscribes to live [`WmState`], [`DiveLeaseSnapshot`], and `DiveAborted` events
/// from `path`, reconnecting automatically when `lume-comp` restarts.
pub fn subscribe_dive_events_at(path: PathBuf) -> DiveHearer {
    let (tx, rx) = dive_feed();
    tokio::spawn(async move {
        let subscribe_line = match serde_json::to_string(&WmRequest::Subscribe) {
            Ok(mut s) => {
                s.push('\n');
                s
            }
            Err(_) => return,
        };

        let mut wait = FIRST_RECONNECT;
        loop {
            if tx.is_over() {
                return;
            }
            let stream = match UnixStream::connect(&path).await {
                Ok(s) => s,
                Err(_) => {
                    tokio::time::sleep(wait).await;
                    wait = longer(wait);
                    continue;
                }
            };
            let (read_half, mut write_half) = stream.into_split();
            if write_half.write_all(subscribe_line.as_bytes()).await.is_err() {
                tokio::time::sleep(wait).await;
                wait = longer(wait);
                continue;
            }
            let _ = write_half.flush().await;

            let mut lines = BufReader::new(read_half).lines();
            loop {
                // Nobody listens any more: the windows are not read either.
                let line = tokio::select! {
                    biased;
                    () = tx.over() => return,
                    line = lines.next_line() => line,
                };
                let Ok(Some(line)) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                wait = FIRST_RECONNECT;
                match serde_json::from_str::<WmEvent>(trimmed) {
                    Ok(WmEvent::State { state }) => {
                        tx.tell(DiveStreamEvent::State(state));
                    }
                    Ok(WmEvent::DiveLease { lease }) => {
                        tx.tell(DiveStreamEvent::Lease(lease));
                    }
                    Ok(WmEvent::DiveAborted { lease_id, reason, turn }) => {
                        tx.tell(DiveStreamEvent::Aborted { lease_id, reason, turn });
                    }
                    Ok(WmEvent::TouchGesture { .. } | WmEvent::PopupTone { .. }) | Err(_) => {}
                }
            }
            tx.tell(DiveStreamEvent::Disconnected);
            tokio::time::sleep(wait).await;
            wait = longer(wait);
        }
    });
    rx
}

/// How long after `wait` to wait the next time: `lume-comp` is asked again soon after it was heard, for it
/// may only have started again, and less often while it does not speak.
fn longer(wait: Duration) -> Duration {
    (wait * 2).min(RECONNECT_DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{WmOutput, WmWindow, WmWorkspace};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::UnixListener;

    #[test]
    fn only_a_missing_protocol_allows_another_input_path() {
        // B3: an old lume-comp, or none at all
        let old = io::Error::other("invalid request: unknown variant `dive_acquire`, expected one of `snapshot`");
        assert_eq!(classify_dive_error(&old), DiveFailure::NoDiveProtocol);
        assert_eq!(classify_dive_error(&io::Error::from(io::ErrorKind::NotFound)), DiveFailure::NoDiveProtocol);
        // a refusal, a timeout or a rejected op fail closed
        let locked = io::Error::other("refused: session locked");
        assert_eq!(classify_dive_error(&locked), DiveFailure::Refused("session locked".into()));
        let timeout = io::Error::new(io::ErrorKind::TimedOut, "lume-comp connect timed out");
        assert!(matches!(classify_dive_error(&timeout), DiveFailure::Other(_)));
        assert!(matches!(classify_dive_error(&io::Error::other("unknown keysym 'foo'")), DiveFailure::Other(_)));
    }

    #[test]
    fn a_turned_down_batch_keeps_the_lease() {
        // B4: a bad op must not drop the lease (that would read as `ClientDisconnected`)
        assert!(lease_survives(&io::Error::other("unknown keysym 'foo'")));
        assert!(lease_survives(&io::Error::other("refused: the pointer would land on another window")));
        assert!(!lease_survives(&io::Error::other("dive lease 7 is not active")));
        assert!(!lease_survives(&io::Error::new(io::ErrorKind::UnexpectedEof, "closed")));
        assert!(!lease_survives(&io::Error::new(io::ErrorKind::TimedOut, "timed out")));
    }

    #[test]
    fn what_lume_comp_turned_down_is_told_by_its_reason() {
        let refused = |answer: &str| {
            let resp: WmResponse = serde_json::from_str(answer).unwrap();
            io::Error::other(InputRefused {
                reason: resp.reason,
                error: resp.error.unwrap(),
                ops_done: resp.ops_done.unwrap_or(0),
                typed: resp.typed.unwrap_or(0),
                counted: resp.ops_done.is_some() && resp.typed.is_some(),
            })
        };
        // the sentence says the opposite each time
        for (reason, keeps) in [
            ("target_gone", true),
            ("focus_elsewhere", true),
            ("pointer_elsewhere", true),
            ("pointer_grabbed", true),
            ("window_dragged", true),
            ("batch_running", true),
            ("key_held", true),
            ("target_not_pinned", false),
            ("lease_lost", false),
            ("session_locked", false),
        ] {
            let error = if keeps { "refused: the lease" } else { "refused: no" };
            let err = refused(&format!(r#"{{"ok":false,"error":"{error}","reason":"{reason}","ops_done":0,"typed":0}}"#));
            assert_eq!(lease_survives(&err), keeps, "{reason}");
            assert_eq!(err.to_string(), error);
        }
        // a reason from a newer lume-comp is a plain refusal, unless its sentence is about the lease
        for (error, keeps) in [("refused: the pen is down", true), ("refused: dive lease 7 is not active", false)] {
            let answer = format!(r#"{{"ok":false,"error":"{error}","reason":"one_from_the_future","ops_done":0,"typed":0}}"#);
            assert_eq!(lease_survives(&refused(&answer)), keeps, "{error}");
        }
        // no reason at all: the batch was wrong, not the lease
        assert!(lease_survives(&refused(r#"{"ok":false,"error":"refused: limits: 65 ops","ops_done":0,"typed":0}"#)));
        assert!(lease_survives(&refused(r#"{"ok":false,"error":"unknown keysym 'release'","ops_done":0,"typed":0}"#)));
        assert!(!lease_survives(&refused(
            r#"{"ok":false,"error":"refused: dive_input requires an 'act' lease (current mode is 'guide')","ops_done":0,"typed":0}"#
        )));
        let half = refused(r#"{"ok":false,"error":"refused: x","reason":"key_held","ops_done":1,"typed":7,"focused_window_id":"3"}"#);
        assert!(half.to_string().contains("7 characters"), "{half}");
    }

    /// Word for word what lume-comp reads, for nothing else of this crate says it.
    #[test]
    fn a_text_for_a_field_is_a_batch_of_its_own() {
        let line = |op| serde_json::to_string(&TextBatch { op: "dive_input", lease_id: 7, ops: [op], target_window_id: "3", target_pinned: true, hand: None }).unwrap();
        assert_eq!(line(TextOp::PrepareText), r#"{"op":"dive_input","lease_id":7,"ops":[{"type":"prepare_text"}],"target_window_id":"3","target_pinned":true}"#);
        let insert = line(TextOp::InsertText { text: "ação", field: 4 });
        assert_eq!(insert, r#"{"op":"dive_input","lease_id":7,"ops":[{"type":"insert_text","text":"ação","field":4}],"target_window_id":"3","target_pinned":true}"#);
        let answer = read_response(r#"{"ok":true,"ops_done":1,"typed":0,"inserted":4,"field":9}"#).unwrap();
        assert_eq!((answer.inserted, answer.field), (Some(4), Some(9)));
        for reason in ["no_text_input", "field_changed", "input_method_in_use", "user_in_window", "lines_in_terminal"] {
            let refused = read_response(&format!(r#"{{"ok":false,"error":"refused","reason":"{reason}","ops_done":0,"typed":0}}"#)).unwrap().reason.unwrap();
            assert_ne!(refused, DiveReason::Unknown, "{reason}");
            assert!(lease_survives(&io::Error::other(InputRefused { reason: Some(refused), error: "refused".into(), ops_done: 0, typed: 0, counted: true })), "{reason}");
        }
    }

    /// Word for word as well: what goes out for a count of the hand of the user, and what asks for one.
    #[tokio::test]
    async fn a_batch_goes_out_for_the_hand_that_it_was_meant_for() {
        let sock = temp_sock("dive_hand");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let heard = std::sync::Arc::clone(&told);
        let srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let asks = line.contains("dive_acquire");
                heard.lock().unwrap().push(line);
                let features: Vec<&str> = NEEDED.into_iter().chain(["insert_text", "hand"]).collect();
                let answer = if asks { serde_json::json!({ "ok": true, "lease_id": 7, "features": features }) } else { serde_json::json!({ "ok": true, "hand": 5, "field": 2, "inserted": 2, "ops_done": 1, "typed": 0 }) };
                w.write_all(format!("{answer}\n").as_bytes()).await.unwrap();
            }
        });
        let mut client = DiveLeaseClient::acquire_at(&sock, DiveMode::Act, "test").await.unwrap();
        assert!(client.counts_hands());
        assert_eq!(client.hand_in("3").await.unwrap(), 5);
        client.only_after(Some(5));
        client.insert_text("oi", 2, "3").await.unwrap();
        client.only_after(Some(5));
        client.send_input_to(Vec::new(), "3").await.unwrap();
        client.send_input_to(Vec::new(), "3").await.unwrap();
        drop(client);
        srv.await.unwrap();
        let told = told.lock().unwrap();
        assert_eq!(told[1], r#"{"op":"dive_hand","lease_id":7,"target_window_id":"3"}"#);
        assert_eq!(told[2], r#"{"op":"dive_input","lease_id":7,"ops":[{"type":"insert_text","text":"oi","field":2}],"target_window_id":"3","target_pinned":true,"hand":5}"#);
        assert_eq!(told[3], r#"{"op":"dive_input","lease_id":7,"ops":[],"target_window_id":"3","target_pinned":true,"hand":5}"#);
        assert!(!told[4].contains("hand"), "it is for one batch alone");
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn the_wait_for_a_text_grows_with_it() {
        let text = |len: usize| DiveInputOp::TypeText { text: "a".repeat(len) };
        let key = || DiveInputOp::KeyCombo { keys: vec!["Return".into()] };
        assert_eq!(answer_within(&[key()]), IO_TIMEOUT);
        assert_eq!(answer_within(&[key(), text(0), key()]), TYPING_TIMEOUT);
        // the most in one batch, at 2500 letters in 2 s
        assert!(answer_within(&[key(), text(8192)]) > Duration::from_millis(8192 * 1000 / 1250));
    }

    #[test]
    fn a_batch_names_its_window_and_a_lock_is_a_user_stop() {
        let req = WmRequest::DiveInput { lease_id: 3, ops: vec![], target_window_id: Some("42".into()), target_pinned: true, hand: None };
        let line = serde_json::to_value(&req).unwrap();
        assert_eq!((&line["target_window_id"], &line["target_pinned"]), (&"42".into(), &true.into()));
        let ev: WmEvent = serde_json::from_str(r#"{"event":"dive_aborted","lease_id":3,"reason":"session_locked"}"#).unwrap();
        assert_eq!(ev, WmEvent::DiveAborted { lease_id: 3, reason: DiveAbortReason::SessionLocked, turn: None });
        let stopped: WmEvent =
            serde_json::from_str(r#"{"event":"dive_aborted","lease_id":0,"reason":"double_escape","turn":42}"#).unwrap();
        assert_eq!(stopped, WmEvent::DiveAborted { lease_id: 0, reason: DiveAbortReason::DoubleEscape, turn: Some(42) });
        let turn = serde_json::to_value(WmRequest::DiveTurn { turn: 42, since_ms: None }).unwrap();
        assert_eq!(turn, serde_json::json!({ "op": "dive_turn", "turn": 42 }));
        let acquire = |turn| serde_json::to_value(WmRequest::DiveAcquire { mode: DiveMode::Act, holder: "x".into(), turn }).unwrap();
        assert_eq!(acquire(Some(42))["turn"], 42);
        assert!(acquire(None).get("turn").is_none(), "an older lume-comp reads what it knows");
        assert!(DiveAbortReason::SessionLocked.is_user_stop() && DiveAbortReason::DoubleEscape.is_user_stop());
        assert!(!DiveAbortReason::ClientDisconnected.is_user_stop() && !DiveAbortReason::Superseded.is_user_stop());
    }

    fn sample_state(active_ws: i32, focused_win: Option<&str>) -> WmState {
        WmState {
            compositor: "lume-comp".into(),
            outputs: vec![WmOutput {
                id: 0,
                name: "eDP-1".into(),
                make: "BOE".into(),
                model: "0x095F".into(),
                serial: "SN123".into(),
                x: 0,
                y: 0,
                width: 2880,
                height: 1800,
                refresh_hz: 120.0,
                scale: 2.0,
                transform: 0,
                focused: true,
                active_workspace: active_ws,
                modes: vec![],
            }],
            workspaces: vec![WmWorkspace {
                id: active_ws,
                name: active_ws.to_string(),
                output: "eDP-1".into(),
                active: true,
                windows: 1,
            }],
            windows: vec![WmWindow {
                id: "win-1".into(),
                app_id: "org.lumeos.Files".into(),
                title: "Home".into(),
                workspace_id: active_ws,
                output: "eDP-1".into(),
                x: 100,
                y: 80,
                width: 900,
                height: 600,
                focused: focused_win == Some("win-1"),
                floating: false,
                fullscreen: false,
                minimized: false,
                pid: 0,
            }],
            focused_output: "eDP-1".into(),
            focused_window: focused_win.map(str::to_string),
            popup_window: None,
        }
    }

    fn temp_sock(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("lume-wm-test-{name}-{}-{nanos}.sock", std::process::id()))
    }

    #[tokio::test]
    async fn a_connection_asks_one_thing_after_the_other_on_the_same_socket() {
        let sock = temp_sock("conn");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = tokio::spawn(async move {
            // One connection only: everything has to come on it.
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            let mut seen = Vec::new();
            while let Ok(Some(line)) = lines.next_line().await {
                let req: WmRequest = serde_json::from_str(&line).unwrap();
                let reply = match &req {
                    WmRequest::LayerGeometry { namespace } => format!(
                        r#"{{"ok":true,"layer":{{"namespace":"{namespace}","output":"V-2","x":164,"y":202,"width":900,"height":824,"scale":1.5}}}}"#
                    ),
                    WmRequest::Action { action: WmAction::SetLayerCaptureHidden { hidden: false, .. }, .. } => {
                        r#"{"ok":false,"error":"refused: test"}"#.to_string()
                    }
                    _ => r#"{"ok":true}"#.to_string(),
                };
                seen.push(req);
                w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
            seen
        });

        let mut conn = Connection::open_at(&sock).await.unwrap();
        conn.send_action(WmAction::SetLayerCaptureHidden { namespace: "lume_plume".into(), hidden: true })
            .await
            .unwrap();
        let geo = conn.layer_geometry("lume_plume").await.unwrap();
        assert_eq!((geo.output.as_str(), geo.x, geo.y, geo.scale), ("V-2", 164, 202, 1.5));
        let refused = conn
            .send_action(WmAction::SetLayerCaptureHidden { namespace: "lume_plume".into(), hidden: false })
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("refused"));
        drop(conn);
        assert_eq!(srv.await.unwrap().len(), 3);
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn the_answer_tells_where_a_moved_window_is() {
        let sock = temp_sock("to-output");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        tokio::spawn(async move {
            for reply in [
                r#"{"ok":true,"output":"DP-1"}"#,
                r#"{"ok":false,"error":"no output «X»: there are DP-1, eDP-1"}"#,
                r#"{"ok":false,"error":"invalid request: unknown variant `move_window_to_output`, expected one of `focus_window`"}"#,
                r#"{"ok":true}"#,
            ] {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let line = BufReader::new(r).lines().next_line().await.unwrap().unwrap();
                let action = WmAction::MoveWindowToOutput { id: "7".into(), output: "DP-1".into() };
                assert_eq!(serde_json::from_str::<WmRequest>(&line).unwrap(), WmRequest::Action { action, turn: Some(3) });
                w.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
            }
        });
        let comp = LumeCompBackend::with_socket(&sock);
        let ask = async || comp.move_window_to_output("7", "DP-1", Some(3)).await;
        assert_eq!(ask().await.unwrap(), "DP-1");
        assert_eq!(ask().await.unwrap_err().to_string(), "no output «X»: there are DP-1, eDP-1");
        assert_eq!(ask().await.unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert!(ask().await.is_err(), "nobody knows where it is");
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn mock_unix_socket_snapshot_and_action_roundtrip() {
        let sock = temp_sock("snap-act");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let actions_seen = Arc::new(tokio::sync::Mutex::new(Vec::<WmAction>::new()));
        let actions_srv = Arc::clone(&actions_seen);

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                if let Ok(Some(line)) = lines.next_line().await {
                    let req: WmRequest = serde_json::from_str(&line).unwrap();
                    let resp = match req {
                        WmRequest::Snapshot => WmResponse {
                            ok: true,
                            state: Some(sample_state(2, Some("win-1"))),
                            ..WmResponse::default()
                        },
                        WmRequest::Action { action, .. } => {
                            let ok = !matches!(&action, WmAction::CloseWindow { id } if id == "missing");
                            actions_srv.lock().await.push(action);
                            if ok {
                                WmResponse { ok: true, ..WmResponse::default() }
                            } else {
                                WmResponse { ok: false, error: Some("window not found".into()), ..WmResponse::default() }
                            }
                        }
                        WmRequest::Subscribe
                        | WmRequest::DiveAcquire { .. }
                        | WmRequest::DiveTurn { .. }
                        | WmRequest::DiveTurnCheck { .. }
                        | WmRequest::DiveLastPress { .. }
                        | WmRequest::DiveRelease { .. }
                        | WmRequest::DiveInput { .. }
                        | WmRequest::DiveHand { .. }
                        | WmRequest::LayerGeometry { .. }
                        | WmRequest::PopupTones => {
                            WmResponse { ok: false, error: Some("unexpected".into()), ..WmResponse::default() }
                        }
                    };
                    let mut out = serde_json::to_string(&resp).unwrap();
                    out.push('\n');
                    w.write_all(out.as_bytes()).await.unwrap();
                }
            }
        });

        let backend = LumeCompBackend::with_socket(&sock);

        // 1. Async snapshot
        let st = backend.snapshot().await.unwrap();
        assert_eq!(st.compositor, "lume-comp");
        assert_eq!(st.outputs[0].name, "eDP-1");
        assert_eq!(st.outputs[0].active_workspace, 2);

        // 2. Blocking snapshot (via spawn_blocking so we don't block the tokio reactor)
        let sock_clone = sock.clone();
        let st_sync = tokio::task::spawn_blocking(move || snapshot_blocking_at(&sock_clone))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(st_sync, st);

        // 3. Action success
        backend.send_action(WmAction::FocusWorkspace { id: 3 }).await.unwrap();

        // 4. Action error propagation
        let err = backend
            .send_action(WmAction::CloseWindow { id: "missing".into() })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("window not found"), "got: {err}");

        srv.await.unwrap();
        let seen = actions_seen.lock().await;
        assert_eq!(
            *seen,
            vec![
                WmAction::FocusWorkspace { id: 3 },
                WmAction::CloseWindow { id: "missing".into() },
            ]
        );
        let _ = std::fs::remove_file(&sock);
    }

    /// A fake `lume-comp` for the tones: `popup_tones` answers `tones_reply`; a subscriber gets
    /// `events`, one line each, then the connection stays open.
    fn fake_comp(name: &str, tones_reply: &'static str, events: Vec<String>) -> (PathBuf, tokio::task::JoinHandle<()>) {
        let sock = temp_sock(name);
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let events = events.clone();
                tokio::spawn(async move {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let Ok(Some(line)) = lines.next_line().await else { return };
                    if line.contains("popup_tones") {
                        let _ = w.write_all(format!("{tones_reply}\n").as_bytes()).await;
                    } else if line.contains("subscribe") {
                        for ev in events {
                            let _ = w.write_all(format!("{ev}\n").as_bytes()).await;
                            let _ = w.flush().await;
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    } else if line.contains("snapshot") {
                        let resp = WmResponse { ok: true, state: Some(WmState::default()), ..WmResponse::default() };
                        let _ = w.write_all(format!("{}\n", serde_json::to_string(&resp).unwrap()).as_bytes()).await;
                    }
                });
            }
        });
        (sock, srv)
    }

    async fn next_news(rx: &mut tokio::sync::mpsc::UnboundedReceiver<ToneNews>) -> ToneNews {
        tokio::time::timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap()
    }

    const TONE_EVENT: &str =
        r#"{"event":"popup_tone","namespace":"lume_desktop_widget","dark":true,"target":1.0,"luma":0.08,"fade_ms":150}"#;

    #[tokio::test]
    async fn popup_tones_come_asked_and_then_as_they_change() {
        let state = serde_json::to_string(&WmEvent::State { state: WmState::default() }).unwrap();
        let (sock, srv) = fake_comp(
            "tones",
            r#"{"ok":true,"popup_default":0.55,"tones":[{"namespace":"lume_bar","dark":true,"target":1.0,"luma":null,"fade_ms":150}]}"#,
            // What else a subscriber is told goes by, unread.
            vec![state, TONE_EVENT.to_string()],
        );
        let mut rx = subscribe_popup_tones_at(sock.clone());
        assert_eq!(next_news(&mut rx).await, ToneNews::Material { has: lume_tokens::glass_agrees(None), popup_default: Some(0.55) });
        let ToneNews::Tone(first) = next_news(&mut rx).await else { panic!("a tone") };
        // Where it is now: no fade.
        assert_eq!((first.namespace.as_str(), first.dark, first.luma, first.fade_ms), ("lume_bar", true, None, 0));
        let ToneNews::Tone(second) = next_news(&mut rx).await else { panic!("a tone") };
        assert_eq!((second.namespace.as_str(), second.dark, second.fade_ms), ("lume_desktop_widget", true, 150));
        drop(rx);
        srv.abort();
        let _ = std::fs::remove_file(&sock);
    }

    /// 2m2 of R-F70: a `lume-comp` that goes and comes back at once (no connect ever fails) is
    /// told again, the same `Material`, so that the client forgets the tones it had.
    #[tokio::test]
    async fn a_lume_comp_that_comes_back_is_told_again() {
        let sock = temp_sock("back");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let subscribed = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&subscribed);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let Ok(Some(line)) = lines.next_line().await else { return };
                    if line.contains("popup_tones") {
                        let n = seen.load(Ordering::SeqCst);
                        let reply = format!(
                            r#"{{"ok":true,"tones":[{{"namespace":"lume_bar","dark":{},"target":0.0,"luma":null,"fade_ms":150}}]}}"#,
                            n > 1
                        );
                        let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
                    } else if line.contains("subscribe") {
                        // The first subscriber's stream ends at once (lume-comp went), and it
                        // is there again for the next one (it came back).
                        if seen.fetch_add(1, Ordering::SeqCst) > 0 {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                    }
                });
            }
        });
        let mut rx = subscribe_popup_tones_at(sock.clone());
        assert_eq!(next_news(&mut rx).await, ToneNews::Material { has: lume_tokens::glass_agrees(None), popup_default: None });
        let ToneNews::Tone(first) = next_news(&mut rx).await else { panic!("a tone") };
        assert_eq!(first.namespace, "lume_bar");
        // Back: told again, the same, before the tones of the new one.
        assert_eq!(next_news(&mut rx).await, ToneNews::Material { has: lume_tokens::glass_agrees(None), popup_default: None });
        let ToneNews::Tone(again) = next_news(&mut rx).await else { panic!("a tone") };
        assert_eq!((again.namespace.as_str(), again.fade_ms), ("lume_bar", 0));
        assert!(subscribed.load(Ordering::SeqCst) >= 2);
        drop(rx);
        srv.abort();
        let _ = std::fs::remove_file(&sock);
    }

    /// A new client on an older `lume-comp`: it refuses `popup_tones`, so the material stays off,
    /// and nothing else is heard.
    #[tokio::test]
    async fn an_older_lume_comp_leaves_the_material_off() {
        let (sock, srv) = fake_comp(
            "old-comp",
            r#"{"ok":false,"error":"invalid request: unknown variant `popup_tones`, expected one of `snapshot`"}"#,
            vec![serde_json::to_string(&WmEvent::State { state: WmState::default() }).unwrap()],
        );
        let mut rx = subscribe_popup_tones_at(sock.clone());
        assert_eq!(next_news(&mut rx).await, ToneNews::Material { has: false, popup_default: None });
        assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv()).await.is_err(), "nothing more");
        drop(rx);
        srv.abort();
        let _ = std::fs::remove_file(&sock);
        // No lume-comp at all: no material either.
        let mut rx = subscribe_popup_tones_at(temp_sock("none"));
        assert_eq!(next_news(&mut rx).await, ToneNews::Material { has: false, popup_default: None });
    }

    /// An older client on the new `lume-comp`: a `popup_tone` in its stream is a line it does not
    /// know, let go without an error, and what comes after still arrives.
    #[tokio::test]
    async fn an_older_client_lets_popup_tones_go_by() {
        // The events an older client knew: `popup_tone` is none of them.
        #[derive(Debug, serde::Deserialize)]
        #[serde(tag = "event", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldWmEvent {
            State { state: WmState },
            TouchGesture { gesture: TouchGesture },
        }
        assert!(serde_json::from_str::<OldWmEvent>(TONE_EVENT).is_err(), "unknown to it: ignored, not fatal");

        let gesture = WmEvent::TouchGesture {
            gesture: TouchGesture { kind: "edge_bottom_up".into(), output: "eDP-1".into(), progress: 1.0 },
        };
        let (sock, srv) = fake_comp(
            "old-client",
            r#"{"ok":true,"tones":[]}"#,
            vec![TONE_EVENT.to_string(), serde_json::to_string(&gesture).unwrap()],
        );
        let (_state_rx, mut gesture_rx) = LumeCompBackend::with_socket(&sock).subscribe_with_gestures();
        let got = tokio::time::timeout(Duration::from_secs(3), gesture_rx.recv()).await.unwrap().unwrap();
        assert_eq!(got.kind, "edge_bottom_up");
        srv.abort();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn only_popup_tone_lines_are_read() {
        assert!(is_popup_tone_line(TONE_EVENT));
        assert!(!is_popup_tone_line(&serde_json::to_string(&WmEvent::State { state: WmState::default() }).unwrap()));
        assert!(!is_popup_tone_line(r#"{"event":"touch_gesture","gesture":"edge_bottom_up"}"#));
    }

    #[tokio::test]
    async fn mock_unix_socket_subscribe_streams_state_and_gestures() {
        let sock = temp_sock("subscribe");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let subscribe_count = Arc::new(AtomicUsize::new(0));
        let sub_srv = Arc::clone(&subscribe_count);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let sub_c = Arc::clone(&sub_srv);
                tokio::spawn(async move {
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    let Ok(Some(line)) = lines.next_line().await else { return };
                    let Ok(req) = serde_json::from_str::<WmRequest>(&line) else { return };
                    match req {
                        WmRequest::Snapshot => {
                            let resp = WmResponse {
                                ok: true,
                                state: Some(sample_state(1, Some("win-1"))),
                                ..WmResponse::default()
                            };
                            let mut out = serde_json::to_string(&resp).unwrap();
                            out.push('\n');
                            let _ = w.write_all(out.as_bytes()).await;
                        }
                        WmRequest::Subscribe => {
                            sub_c.fetch_add(1, Ordering::SeqCst);
                            let ev1 = WmEvent::State { state: sample_state(1, Some("win-1")) };
                            let ev2 = WmEvent::TouchGesture {
                                gesture: TouchGesture {
                                    kind: "edge_bottom_up".into(),
                                    output: "eDP-1".into(),
                                    progress: 0.75,
                                },
                            };
                            let ev3 = WmEvent::State { state: sample_state(4, None) };
                            for ev in [ev1, ev2, ev3] {
                                let mut out = serde_json::to_string(&ev).unwrap();
                                out.push('\n');
                                let _ = w.write_all(out.as_bytes()).await;
                                let _ = w.flush().await;
                                tokio::time::sleep(Duration::from_millis(15)).await;
                            }
                            tokio::time::sleep(Duration::from_secs(5)).await;
                        }
                        WmRequest::Action { .. }
                        | WmRequest::DiveAcquire { .. }
                        | WmRequest::DiveTurn { .. }
                        | WmRequest::DiveTurnCheck { .. }
                        | WmRequest::DiveLastPress { .. }
                        | WmRequest::DiveRelease { .. }
                        | WmRequest::DiveInput { .. }
                        | WmRequest::DiveHand { .. }
                        | WmRequest::LayerGeometry { .. }
                        | WmRequest::PopupTones => {}
                    }
                });
            }
        });

        let backend = LumeCompBackend::with_socket(&sock);
        let (mut state_rx, mut gesture_rx) = backend.subscribe_with_gestures();

        // Wait for state with active_workspace == 4
        let deadline = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if state_rx.borrow().outputs.first().map(|o| o.active_workspace) == Some(4) {
                    break;
                }
                state_rx.changed().await.unwrap();
            }
        })
        .await;
        assert!(deadline.is_ok(), "timed out waiting for streamed WmState update");
        assert_eq!(state_rx.borrow().focused_window, None);

        let gesture = tokio::time::timeout(Duration::from_secs(2), gesture_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(gesture.kind, "edge_bottom_up");
        assert_eq!(gesture.output, "eDP-1");
        assert!((gesture.progress - 0.75).abs() < 1e-6);
        assert!(subscribe_count.load(Ordering::SeqCst) >= 1);

        drop(state_rx);
        drop(gesture_rx);
        srv.abort();
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn shell_command_roundtrips_special_chars_through_sh() {
        let cases = ["plain", "two words", "it's 'quoted'", "$HOME $(echo nope) `id`", "line1\nline2", "café çãé — ação", ""];
        assert!(shell_quote_arg("bad\0nul").is_none());
        let mut argv = vec!["-c", r#"for a in "$@"; do printf '%s\0' "$a"; done"#, "_"];
        argv.extend_from_slice(&cases);
        let cmd = shell_command("/bin/sh", argv).unwrap();
        let out = std::process::Command::new("/bin/sh").args(["-c", &cmd]).output().unwrap();
        let mut got: Vec<&str> = out.stdout.split(|&b| b == 0).map(|b| std::str::from_utf8(b).unwrap()).collect();
        assert!(out.status.success() && got.pop() == Some("") && got == cases, "{out:?}");
    }

    #[test]
    fn a_command_is_handed_over_in_its_folder_with_its_arguments_as_given() {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", "it's $HOME"]).current_dir("/tmp/a b");
        assert_eq!(command_line(&c).as_deref(), Some(r"cd -- '/tmp/a b' && exec '/bin/sh' '-c' 'it'\''s $HOME'"));
        assert!(command_line(&std::process::Command::new("sh")).is_some_and(|l| l.starts_with("exec '/")));
        for name in ["/nowhere/app", "no-such-program", "bin/sh", ""] {
            assert_eq!(command_line(&std::process::Command::new(name)), None, "{name}");
        }
        assert_eq!(command_line(c.env("A", "b")), None);
        let mut odd = std::process::Command::new("/bin/sh");
        odd.arg(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"\xff"));
        assert_eq!(command_line(&odd), None);
    }

    #[test]
    fn a_command_lume_comp_did_not_take_is_the_caller_s() {
        use std::io::{BufRead, Write};
        let command = std::process::Command::new("/bin/true");
        assert!(!start_at(&temp_sock("nobody"), &command));
        let sock = temp_sock("start");
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            [r#"{"ok":true}"#, r#"{"ok":false,"error":"no"}"#].map(|reply| {
                let (mut s, _) = listener.accept().unwrap();
                let mut line = String::new();
                std::io::BufReader::new(s.try_clone().unwrap()).read_line(&mut line).unwrap();
                writeln!(s, "{reply}").unwrap();
                line
            })
        });
        assert!(start_at(&sock, &command));
        assert!(!start_at(&sock, &command));
        assert!(server.join().unwrap().iter().all(|l| l.contains("exec '/bin/true'")));
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn try_exec_at_never_drops_or_duplicates_on_socket_errors() {
        assert_eq!(try_exec_at(&temp_sock("missing"), "exec 'true'"), ExecOutcome::NotExecuted);
        let sock = temp_sock("exec-cases");
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let srv = std::thread::spawn(move || {
            for reply in [Some(r#"{"ok":false,"error":"spawn failed"}"#), Some(r#"{"ok":true}"#), None] {
                let (mut s, _) = listener.accept().unwrap();
                let mut line = String::new();
                let _ = StdBufReader::new(s.try_clone().unwrap()).read_line(&mut line);
                if let Some(body) = reply { let _ = writeln!(s, "{body}"); }
            }
        });
        assert_eq!(try_exec_at(&sock, "exec 'true'"), ExecOutcome::NotExecuted);
        assert_eq!(try_exec_at(&sock, "exec 'true'"), ExecOutcome::Executed);
        assert_eq!(try_exec_at(&sock, "exec 'true'"), ExecOutcome::Uncertain);
        srv.join().unwrap(); let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn mock_unix_socket_dive_lease_acquire_input_release() {
        let sock = temp_sock("dive_lease");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();

        let srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut lines = BufReader::new(r).lines();
            let mut expected_lease = 0u64;
            let mut received_ops = 0usize;

            while let Ok(Some(line)) = lines.next_line().await {
                let req: WmRequest = serde_json::from_str(&line).unwrap();
                let resp = match req {
                    WmRequest::DiveAcquire { mode, holder, .. } => {
                        assert_eq!(mode, DiveMode::Act);
                        assert_eq!(holder, "test-dive");
                        expected_lease = 7;
                        WmResponse { ok: true, lease_id: Some(7), ..WmResponse::default() }
                    }
                    WmRequest::DiveInput { lease_id, ops, target_window_id, target_pinned, .. } => {
                        assert_eq!((target_window_id.as_deref(), target_pinned), (Some("42"), true));
                        assert_eq!(lease_id, expected_lease);
                        received_ops += ops.len();
                        WmResponse { ok: true, ..WmResponse::default() }
                    }
                    WmRequest::DiveRelease { lease_id } => {
                        assert_eq!(lease_id, expected_lease);
                        WmResponse { ok: true, ..WmResponse::default() }
                    }
                    other => panic!("unexpected request: {other:?}"),
                };
                let mut out = serde_json::to_value(&resp).unwrap();
                out["features"] = serde_json::json!(NEEDED);
                let mut out = out.to_string();
                out.push('\n');
                w.write_all(out.as_bytes()).await.unwrap();
            }
            received_ops
        });

        let mut lease = DiveLeaseClient::acquire_at(&sock, DiveMode::Act, "test-dive")
            .await
            .unwrap();
        assert_eq!(lease.lease_id(), 7);
        assert_eq!(lease.mode(), DiveMode::Act);

        lease
            .send_input_to(vec![
                DiveInputOp::PointerMoveAbs { x: 420.0, y: 260.0 },
                DiveInputOp::TypeText { text: "hello".into() },
            ], "42")
            .await
            .unwrap();
        lease.release().await.unwrap();

        let ops_count = srv.await.unwrap();
        assert_eq!(ops_count, 2);
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn whoever_listens_hears_that_lume_comp_went_away() {
        let sock = temp_sock("went_away");
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let mut events = subscribe_dive_events_at(sock.clone());
        let (stream, _) = listener.accept().await.unwrap();
        let mut asked = BufReader::new(stream).lines();
        assert!(asked.next_line().await.unwrap().is_some_and(|line| line.contains("subscribe")));
        drop(asked);
        let told = tokio::time::timeout(Duration::from_secs(5), events.hear()).await;
        assert_eq!(told.expect("it is told"), Some(crate::Heard::Event(DiveStreamEvent::Disconnected)));
        let _ = std::fs::remove_file(&sock);
    }

    #[test]
    fn lume_comp_is_asked_again_soon_and_then_less_often() {
        let waits = std::iter::successors(Some(FIRST_RECONNECT), |wait| Some(longer(*wait)));
        assert_eq!(waits.take(6).map(|wait| wait.as_millis()).collect::<Vec<_>>(), [50, 100, 200, 400, 500, 500]);
    }

    /// A `lume-comp` that answers everything with `answer`; gives back what it was asked.
    fn comp_answering(name: &str, answer: &'static str) -> (PathBuf, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let sock = temp_sock(name);
        let _ = std::fs::remove_file(&sock);
        let listener = UnixListener::bind(&sock).unwrap();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = std::sync::Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    log.lock().unwrap().push(line);
                    let _ = w.write_all(format!("{answer}\n").as_bytes()).await;
                }
                log.lock().unwrap().push("closed".into());
            }
        });
        (sock, asked)
    }

    /// The bar and the other programs ask as they did before there were turns, whichever way they send.
    #[tokio::test]
    async fn only_the_dive_says_the_turn_of_an_action() {
        let (sock, asked) = comp_answering("no-turn", r#"{"ok":true}"#);
        let close = || WmAction::CloseWindow { id: "w1".into() };
        send_action_at(&sock, close()).await.unwrap();
        let (path, action) = (sock.clone(), close());
        tokio::task::spawn_blocking(move || send_action_blocking_at(&path, action)).await.unwrap().unwrap();
        Connection::open_at(&sock).await.unwrap().send_action(close()).await.unwrap();
        let comp = LumeCompBackend::with_socket(&sock);
        comp.send_action(close()).await.unwrap();
        comp.send_action_of_turn(close(), Some(7)).await.unwrap();
        let asked: Vec<String> = asked.lock().unwrap().iter().filter(|line| *line != "closed").cloned().collect();
        let plain = r#"{"op":"action","action":{"type":"close_window","id":"w1"}}"#;
        let of_turn = r#"{"op":"action","action":{"type":"close_window","id":"w1"},"turn":7}"#;
        assert_eq!(asked, [plain, plain, plain, plain, of_turn]);
        assert_eq!(exec_payload("true").unwrap().trim(), r#"{"op":"action","action":{"type":"exec","cmd":"true"}}"#);
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn what_lume_comp_can_do_is_asked_with_a_lease_that_only_looks() {
        let all = r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#;
        let (sock, asked) = comp_answering("can-act", all);
        assert!(DiveLeaseClient::can_act_at(&sock).await.unwrap());
        for _ in 0..200 {
            if asked.lock().unwrap().len() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        {
            let asked = asked.lock().unwrap();
            assert!(asked[0].contains("dive_acquire") && asked[0].contains("guide") && !asked[0].contains("turn"), "{asked:?}");
            assert!(asked[1].contains("dive_release") && asked[2..] == ["closed"], "given back at once: {asked:?}");
        }
        let _ = std::fs::remove_file(&sock);
        // it says that it cannot, or it does not say
        for (i, (answer, can)) in [
            (r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn"]}"#, Some(false)),
            (r#"{"ok":true,"lease_id":7}"#, Some(false)),
            (r#"{"ok":false,"error":"invalid request: unknown variant `dive_acquire`"}"#, Some(false)),
            (r#"{"ok":false,"error":"refused: session locked"}"#, None),
            // off, it says what it can do as it turns the Dive down
            (OFF_AND_ABLE, Some(true)),
            (r#"{"ok":false,"error":"refused: dive is off in dive.json","features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since"]}"#, Some(false)),
            (r#"{"ok":false,"error":"refused: dive is off in dive.json","features":[]}"#, Some(false)),
            // to one that is not the installed one, or from one that does not say, it is not known
            (r#"{"ok":false,"error":"refused: dive is off in dive.json"}"#, None),
            (r#"{"ok":false,"error":"refused: dive is off in dive.json","features":null}"#, None),
            (r#"{"ok":false,"error":"refused: dive is off in dive.json","features":"pinned_target"}"#, None),
            (r#"{"ok":false,"error":"refused: not the installed lume-dived"}"#, None),
            // no other refusal is made up for by the names
            (r#"{"ok":false,"error":"refused: session locked","features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#, None),
            ("nonsense", None),
        ]
        .into_iter()
        .enumerate()
        {
            let (sock, _) = comp_answering(&format!("can-act{i}"), answer);
            assert_eq!(DiveLeaseClient::can_act_at(&sock).await.ok(), can, "{answer}");
            let _ = std::fs::remove_file(&sock);
        }
        assert!(DiveLeaseClient::can_act_at(&temp_sock("can-act-nobody")).await.is_err());
    }

    /// As lume-comp says it, word by word.
    const OFF_AND_ABLE: &str = r#"{"ok":false,"error":"refused: dive is off in dive.json","features":["pinned_target","dive_turn","pointer_confirmed","popup_window","pointer_settled","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#;

    /// What it can do is no lease: whoever wants to act was turned down.
    #[tokio::test]
    async fn a_refusal_that_names_all_gives_no_lease() {
        let with_id = OFF_AND_ABLE.replacen("{", r#"{"lease_id":7,"#, 1);
        for (i, answer) in [OFF_AND_ABLE.to_string(), with_id].into_iter().enumerate() {
            for (mode, turn) in [(DiveMode::Act, None), (DiveMode::Act, Some(3)), (DiveMode::Guide, None)] {
                let (sock, _) = comp_answering(&format!("off-no-lease{i}-{mode:?}-{turn:?}"), answer.clone().leak());
                let err = DiveLeaseClient::acquire_for(&sock, mode, "test-dive", turn).await.err().expect("no lease");
                assert_eq!(classify_dive_error(&err), DiveFailure::Refused("dive is off in dive.json".into()));
                let _ = std::fs::remove_file(&sock);
            }
        }
    }

    /// "Turn on" waits for it: 2 s for the way there, 2 s for the answer and 2 s for the way back were 6 s of nothing.
    #[tokio::test]
    async fn what_lume_comp_can_do_is_known_within_the_time_of_one_request() {
        let all = r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#;
        // it says all that it can and never answers to the release, or it says nothing at all
        for (name, first, can, most) in [("mute-release", Some(all), Some(true), IO_TIMEOUT / 2), ("mute", None, None, IO_TIMEOUT * 3 / 2)] {
            let sock = temp_sock(&format!("can-act-{name}"));
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                lines.next_line().await.unwrap();
                if let Some(first) = first {
                    w.write_all(format!("{first}\n").as_bytes()).await.unwrap();
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
            });
            let began = std::time::Instant::now();
            let said = tokio::time::timeout(IO_TIMEOUT * 4, DiveLeaseClient::can_act_at(&sock)).await.expect("it ends");
            assert_eq!(said.ok(), can, "{name}");
            assert!(began.elapsed() < most, "{name}: {:?}", began.elapsed());
            let _ = std::fs::remove_file(&sock);
        }
    }

    #[tokio::test]
    async fn a_lume_comp_that_cannot_do_all_the_dive_needs_gives_no_lease() {
        let lacking = [
            // comp25 and before
            r#"{"ok":true,"lease_id":7}"#,
            r#"{"ok":true,"lease_id":7,"features":[]}"#,
            r#"{"ok":true,"lease_id":7,"features":null}"#,
            r#"{"ok":true,"lease_id":7,"features":"pinned_target dive_turn"}"#,
            r#"{"ok":true,"lease_id":7,"features":["dive_turn"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["pinned_target"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["Pinned_Target","dive_turn2","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#,
            // comp26
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since","dive_turn_check"]}"#,
            // it gives a window that was dragged another id
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","action_turn","dive_turn_since","dive_turn_check"]}"#,
            // it does a window action that comes after Esc twice
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","dive_turn_since","dive_turn_check"]}"#,
            // nor one that does not hear of Esc from when the request was taken, or cannot be asked again before an app opens
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_check"]}"#,
            r#"{"ok":true,"lease_id":7,"features":["pinned_target","dive_turn","pointer_confirmed","window_id_lives","action_turn","dive_turn_since"]}"#,
        ];
        for (i, answer) in lacking.into_iter().enumerate() {
            let (sock, asked) = comp_answering(&format!("lacking{i}"), answer);
            // for a turn or for none
            let turn = (i % 2 == 0).then_some(3);
            let err = DiveLeaseClient::acquire_for(&sock, DiveMode::Act, "test-dive", turn).await.err().expect(answer);
            assert_eq!(classify_dive_error(&err), DiveFailure::NoDiveProtocol, "{answer}");
            for _ in 0..200 {
                if asked.lock().unwrap().len() == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let asked = asked.lock().unwrap();
            assert!(asked[0].contains("dive_acquire") && asked[1..] == ["closed"], "let go at once: {asked:?}");
            let _ = std::fs::remove_file(&sock);
        }
        // one name more does no harm
        let answer = r#"{"ok":true,"lease_id":7,"features":["of_the_future","dive_turn_check","dive_turn_since","action_turn","window_id_lives","pointer_confirmed","dive_turn","pinned_target"]}"#;
        let (sock, _) = comp_answering("all", answer);
        assert_eq!(DiveLeaseClient::acquire_at(&sock, DiveMode::Act, "test-dive").await.unwrap().lease_id(), 7);
        // and a refusal stays one, whatever is missing beside it
        let (sock, _) = comp_answering("off", r#"{"ok":false,"error":"refused: dive is off in dive.json"}"#);
        let err = DiveLeaseClient::acquire_at(&sock, DiveMode::Act, "test-dive").await.err().unwrap();
        assert!(matches!(classify_dive_error(&err), DiveFailure::Refused(_)), "{err}");
    }

    #[tokio::test]
    async fn the_monitors_come_without_the_windows() {
        let answer = r#"{"ok":true,"state":{"outputs":[{"name":"A"},{"name":"B"}],"focused_output":"B",
            "windows":[{"id":"1","title":"segredo"}],"focused_window":"1"}}"#;
        let answer: &'static str = answer.replace('\n', "").leak();
        let (sock, _) = comp_answering("monitors", answer);
        let at = sock.clone();
        let seen = tokio::task::spawn_blocking(move || monitors_blocking_at(&at)).await.unwrap().unwrap();
        assert_eq!((seen.outputs.len(), seen.focused().unwrap().name.as_str()), (2, "B"));
        assert!(!format!("{seen:?}").contains("segredo"));
        let _ = std::fs::remove_file(&sock);
    }

    #[tokio::test]
    async fn the_windows_are_read_only_while_somebody_listens() {
        let (sock, asked) = comp_answering("listens", r#"{"ok":true}"#);
        let events = subscribe_dive_events_at(sock.clone());
        let seen = |what: &'static str| {
            let asked = std::sync::Arc::clone(&asked);
            async move {
                for _ in 0..200 {
                    if asked.lock().unwrap().iter().any(|line| line.contains(what)) {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                false
            }
        };
        assert!(seen("subscribe").await);
        assert!(!asked.lock().unwrap().contains(&"closed".to_string()));
        drop(events);
        assert!(seen("closed").await, "without waiting for the next event");
        let _ = std::fs::remove_file(&sock);
    }
}
