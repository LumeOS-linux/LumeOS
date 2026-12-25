// SPDX-License-Identifier: GPL-3.0-or-later
//! The laptop lid (services/LidSwitch.qml): closing it with an external
//! display lit turns off ONLY the internal panel (`eDP-*`) and the session
//! goes on, as Windows does; opening it turns the panel back on. A real
//! close also locks (settings.json `lock_on_lid_close`, `lock_cmd`).
//!
//! Independent of Always Active, which holds suspend only.
//!
//! Inputs, all events, nothing polled:
//! - the lid: UPower's `LidIsClosed`, its PropertiesChanged on the system
//!   bus (this machine's logind ignores the lid, a drop-in; UPower reports
//!   it anyway);
//! - the outputs: Hyprland's socket2 (`monitoradded`, `monitorremoved`),
//!   then `j/monitors all` on its request socket once per burst; on
//!   `lume-comp`, its live state, when the outputs in it changed;
//! - settings.json `turn_off_internal_on_lid` (inotify on its folder);
//! - the Settings app's "the user set the panel by hand" (`OVERRIDE_FLAG`).
//!
//! The panel goes off at runtime only (`monitors::apply`, not persisted in
//! monitors.lua): "off because of the lid" must not outlive a Hyprland
//! reload. What the policy remembers (it turned the panel off, the outputs
//! that were mirroring it, the user's override) lives in `$XDG_RUNTIME_DIR`
//! so it survives a restart of the bar: in the QML, a shell restarted with
//! the lid shut forgot it owned the dark panel, and opening the lid never
//! brought the screen back.
//!
//! Unknown is never "open": nothing acts before the lid, settings.json and
//! the output list have each been read once.

use std::path::PathBuf;
use std::time::Duration;

use lume_settings_core::store::{self, Store};
use crate::file_watch;
use lume_wm::{WmOutput, WmState};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncBufReadExt;
use tokio::sync::{mpsc, watch};
use futures_util::StreamExt;

use crate::hypr::publish;
use crate::monitors::{self, Monitor, Spec};

/// What the bar (and the Control Center) may show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The lid, once read: `None` until UPower answers.
    pub closed: Option<bool>,
    /// The internal panel is dark because of the lid.
    pub internal_off: bool,
}

/// What the policy remembers across a restart of the bar.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    /// The panel is off because WE turned it off (not the user).
    pub off_by_us: bool,
    /// The user set the panel by hand (Settings > Displays): stand by until
    /// the next real lid transition.
    pub user_override: bool,
    /// Outputs that were mirroring the panel when it went dark: they mirror
    /// it again when the lid opens.
    pub remirror: Vec<String>,
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("lumeos")
}

fn memory_path() -> PathBuf {
    runtime_dir().join("lidswitch.json")
}

/// Created (any content) by whoever changed the internal panel by hand, the
/// Settings app's Displays page: the policy stands by until the lid moves
/// again. Read and removed here.
pub fn override_flag() -> PathBuf {
    runtime_dir().join("lid-override")
}

/// Raises the override flag ([`override_flag`]).
pub fn request_override() {
    let path = override_flag();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, b"1") {
        log::warn!("lidswitch: override flag: {e}");
    }
}

impl Memory {
    fn load() -> Memory {
        std::fs::read_to_string(memory_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
    }

    fn save(&self) {
        let path = memory_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        let ok = serde_json::to_vec(self)
            .ok()
            .is_some_and(|raw| std::fs::write(&tmp, raw).is_ok() && std::fs::rename(&tmp, &path).is_ok());
        if !ok {
            let _ = std::fs::remove_file(&tmp);
            log::warn!("lidswitch: could not save {}", path.display());
        }
    }
}

/// Hyprland's stand-in output when every real one is off: never "external".
fn is_fallback(m: &Monitor) -> bool {
    m.name == "FALLBACK"
}

/// The policy (LidSwitch.qml `enforce`): what to apply now, and what the
/// policy will remember once it is applied. `None`: nothing to do. Callers
/// pass only KNOWN inputs: the lid read, settings.json read, a non-empty
/// output list.
pub fn decide(closed: bool, turn_off: bool, monitors: &[Monitor], memory: &Memory) -> Option<(Vec<Spec>, Memory)> {
    if memory.user_override {
        return None;
    }
    let Some(internal) = monitors.iter().find(|m| m.is_internal()) else {
        // A desktop, or `lume-comp` took the panel away with the lid: when it
        // is back, it is still ours to turn on.
        return None;
    };
    let has_external = monitors.iter().any(|m| !m.disabled && !m.is_internal() && !is_fallback(m));

    if closed && turn_off && has_external {
        // Off only if lit and not already ours: a panel the user turned off
        // is theirs, and stays so.
        if internal.disabled || memory.off_by_us {
            return None;
        }
        let mut specs = vec![Spec { disabled: true, ..internal.to_spec() }];
        // An output mirroring the panel would mirror a dark source: it leaves
        // the mirror (to its home, `Monitor::x/y`) in the same transaction.
        let mirrors: Vec<&Monitor> =
            monitors.iter().filter(|m| !m.disabled && m.mirror.as_deref() == Some(internal.name.as_str())).collect();
        specs.extend(mirrors.iter().map(|m| Spec { mirror: None, ..m.to_spec() }));
        let next = Memory { off_by_us: true, remirror: mirrors.iter().map(|m| m.name.clone()).collect(), ..memory.clone() };
        return Some((specs, next));
    }

    // Open (or the toggle off, or no external): back on if we turned it off.
    if !memory.off_by_us {
        return None;
    }
    if !internal.disabled {
        // Lit already (by hand, or a Hyprland reload): ours no longer.
        return Some((Vec::new(), Memory { off_by_us: false, remirror: Vec::new(), ..memory.clone() }));
    }
    let mut specs = vec![Spec { disabled: false, ..internal.to_spec() }];
    for name in &memory.remirror {
        if let Some(m) = monitors.iter().find(|m| &m.name == name && !m.disabled && m.mirror.is_none()) {
            specs.push(Spec { mirror: Some(internal.name.clone()), ..m.to_spec() });
        }
    }
    Some((specs, Memory { off_by_us: false, remirror: Vec::new(), ..memory.clone() }))
}

/// One thing that happened.
#[derive(Debug)]
enum Input {
    Lid(bool),
    Outputs,
    Settings,
    Override,
}

/// Starts the policy. On the caller's tokio runtime.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    if crate::observer::on() {
        return rx;
    }
    let (in_tx, in_rx) = mpsc::unbounded_channel();
    tokio::spawn(watch_lid(in_tx.clone()));
    tokio::spawn(watch_outputs(in_tx.clone()));
    tokio::spawn(file_watch::watch_to_channel("lidswitch", store::default_path(), in_tx.clone(), || Input::Settings));
    tokio::spawn(file_watch::watch_to_channel("lidswitch", override_flag(), in_tx, || Input::Override));
    tokio::spawn(run(tx, in_rx));
    rx
}

async fn run(tx: watch::Sender<State>, mut inputs: mpsc::UnboundedReceiver<Input>) {
    let mut settings = Store::open(store::default_path());
    let mut memory = Memory::load();
    let mut lid: Option<bool> = None;
    // An override raised while the bar was down still counts.
    let mut pending = std::collections::VecDeque::from([Input::Override]);
    loop {
        // In arrival order: a close and an open in one burst stay so.
        let input = match pending.pop_front() {
            Some(i) => i,
            None => tokio::select! {
                _ = tx.closed() => return,
                i = inputs.recv() => match i { Some(i) => i, None => return },
            },
        };
        match input {
            Input::Lid(closed) => {
                let first = lid.is_none();
                let changed = lid != Some(closed);
                lid = Some(closed);
                // unknown → known is us finding out, not the lid moving:
                // no lock, and the user's override holds.
                if !first && changed {
                    if memory.user_override {
                        memory.user_override = false;
                        memory.save();
                    }
                    // Lock first: the lock surface maps on the outputs it
                    // was asked for, not mid-reconfigure.
                    if closed && settings.bool("lock_on_lid_close", true) {
                        lock(&settings);
                    }
                }
            }
            Input::Outputs => {}
            Input::Settings => {
                if let Err(e) = settings.reload() {
                    if e.is_not_found() {
                        log::debug!("lidswitch: settings.json: {e}");
                    } else {
                        log::warn!("lidswitch: settings.json: {e}");
                    }
                }
            }
            Input::Override => {
                let flag = override_flag();
                if !flag.exists() {
                    continue;
                }
                let _ = std::fs::remove_file(&flag);
                // The user decides; what we had turned off is theirs now.
                memory = Memory { user_override: true, off_by_us: false, remirror: Vec::new() };
                memory.save();
            }
        }
        // A burst (outputs coming and going, a settings write) is one pass.
        while let Ok(more) = inputs.try_recv() {
            pending.push_back(more);
        }
        if !pending.is_empty() {
            continue;
        }
        enforce(lid, &settings, &mut memory).await;
        publish(&tx, State { closed: lid, internal_off: memory.off_by_us });
    }
}

async fn enforce(lid: Option<bool>, settings: &Store, memory: &mut Memory) {
    // Not read yet = do nothing yet; each of these re-runs us when it lands.
    let Some(closed) = lid else { return };
    if !settings.is_read() || memory.user_override {
        return;
    }
    let outputs = monitors::read().await;
    if outputs.is_empty() {
        return;
    }
    let Some((mut specs, next)) = decide(closed, settings.bool("turn_off_internal_on_lid", true), &outputs, memory) else {
        return;
    };
    if specs.iter().any(|s| !s.disabled && outputs.iter().any(|m| m.is_internal() && m.name == s.name)) {
        monitors::bring_home(&mut specs, &outputs);
    }
    if !specs.is_empty()
        && let Err(e) = monitors::apply(specs, false).await
    {
        log::warn!("lidswitch: {e}");
        return;
    }
    if next != *memory {
        *memory = next;
        memory.save();
    }
}

/// settings.json `lock_cmd` (a list), unless hyprlock is up already.
fn lock(settings: &Store) {
    let cmd: Vec<String> = settings
        .get("lock_cmd")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_else(|| vec!["loginctl".into(), "lock-session".into()]);
    if cmd.is_empty() {
        return;
    }
    let child = tokio::process::Command::new("sh")
        .args(["-c", r#"pidof hyprlock >/dev/null || exec "$@""#, "sh"])
        .args(&cmd)
        .env_remove("TOKIO_WORKER_THREADS")
        .stdin(std::process::Stdio::null())
        .spawn();
    match child {
        // Reaped when it ends; hyprlock itself outlives us if the bar goes.
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        Err(e) => log::warn!("lidswitch: lock: {e}"),
    }
}

/// UPower's LidIsClosed: the value once, then each change. Reconnects with
/// backoff when the system bus or UPower goes away.
async fn watch_lid(tx: mpsc::UnboundedSender<Input>) {
    let mut backoff = Duration::from_secs(2);
    loop {
        let started = std::time::Instant::now();
        if let Err(e) = follow_lid(&tx).await {
            log::warn!("lidswitch: UPower: {e}");
        }
        if tx.is_closed() {
            return;
        }
        // A watch that had been up a while is a bus hiccup, not a broken one.
        backoff = if started.elapsed() > Duration::from_secs(30) { Duration::from_secs(2) } else { (backoff * 2).min(Duration::from_secs(60)) };
        tokio::time::sleep(backoff).await;
    }
}

fn is_upower_absent(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner"
        ),
        other => {
            let msg = other.to_string();
            msg.contains("ServiceUnknown") || msg.contains("NameHasNoOwner")
        }
    }
}

async fn new_upower_proxy(conn: &zbus::Connection) -> zbus::Result<zbus::Proxy<'_>> {
    zbus::Proxy::new(conn, "org.freedesktop.UPower", "/org/freedesktop/UPower", "org.freedesktop.UPower").await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerEvent {
    Closed,
    Lost,
    Acquired,
}

fn classify_owner_update<T>(update: Option<Option<T>>) -> OwnerEvent {
    match update {
        None => OwnerEvent::Closed,
        Some(None) => OwnerEvent::Lost,
        Some(Some(_)) => OwnerEvent::Acquired,
    }
}

async fn follow_lid(tx: &mpsc::UnboundedSender<Input>) -> zbus::Result<()> {
    let conn = zbus::Connection::system().await?;
    let mut proxy = new_upower_proxy(&conn).await?;
    let mut owners = proxy.receive_owner_changed().await?;
    let closed = loop {
        match proxy.get_property::<bool>("LidIsPresent").await {
            Ok(false) => {
                // No lid: nothing will ever come. Stay parked, quietly.
                tx.closed().await;
                return Ok(());
            }
            Ok(true) => match proxy.get_property::<bool>("LidIsClosed").await {
                Ok(v) => break v,
                Err(e) if is_upower_absent(&e) => {}
                Err(e) => return Err(e),
            },
            Err(e) if is_upower_absent(&e) => {}
            Err(e) => return Err(e),
        }
        // UPower is absent or non-activatable: park on NameOwnerChanged
        // instead of burning a 60 s retry loop forever. Recreate the proxy
        // once a new owner arrives because zbus caches the initial GetAll error.
        loop {
            tokio::select! {
                () = tx.closed() => return Ok(()),
                owner = owners.next() => {
                    match classify_owner_update(owner) {
                        OwnerEvent::Closed => return Ok(()),
                        OwnerEvent::Lost => continue,
                        OwnerEvent::Acquired => {
                            proxy = new_upower_proxy(&conn).await?;
                            break;
                        }
                    }
                }
            }
        }
    };
    let mut changes = proxy.receive_property_changed::<bool>("LidIsClosed").await;
    if tx.send(Input::Lid(closed)).is_err() {
        return Ok(());
    }
    loop {
        tokio::select! {
            () = tx.closed() => return Ok(()),
            change = changes.next() => {
                let Some(change) = change else { return Ok(()) };
                if let Ok(closed) = change.get().await && tx.send(Input::Lid(closed)).is_err() {
                    return Ok(());
                }
            }
            owner = owners.next() => {
                // UPower restarted: recreate the proxy/stream so zbus refreshes
                // its property cache and re-reads whatever changed while down.
                match classify_owner_update(owner) {
                    OwnerEvent::Closed => return Ok(()),
                    OwnerEvent::Lost => continue,
                    OwnerEvent::Acquired => {
                        proxy = new_upower_proxy(&conn).await?;
                        changes = proxy.receive_property_changed::<bool>("LidIsClosed").await;
                        if let Ok(closed) = proxy.get_property::<bool>("LidIsClosed").await
                            && tx.send(Input::Lid(closed)).is_err()
                        {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}

/// Outputs coming, going or being set up anew, from `lume-comp`'s live state.
async fn watch_wm_outputs(tx: mpsc::UnboundedSender<Input>, mut wm: watch::Receiver<WmState>) {
    let mut last: Option<Vec<WmOutput>> = None;
    loop {
        let outputs = layout(&wm.borrow_and_update());
        if last.as_ref() != Some(&outputs) {
            last = Some(outputs);
            if tx.send(Input::Outputs).is_err() {
                return;
            }
        }
        if wm.changed().await.is_err() {
            return;
        }
    }
}

/// The outputs, with those that mirror and those that are off, without what moves as they are used:
/// the focus and the desktop each one shows.
fn layout(wm: &WmState) -> Vec<WmOutput> {
    // A panel may come back with the lid as one that is off.
    let away = [&wm.outputs_mirrored, &wm.outputs_off].into_iter().flatten().flatten();
    wm.outputs.iter().chain(away).map(|o| WmOutput { focused: false, active_workspace: 0, ..o.clone() }).collect()
}

/// Outputs coming and going on Hyprland's socket2. Reconnects.
async fn watch_outputs(tx: mpsc::UnboundedSender<Input>) {
    if crate::hypr::is_lume_comp() {
        return watch_wm_outputs(tx, crate::hypr::wm_states()).await;
    }
    loop {
        if tx.send(Input::Outputs).is_err() {
            return;
        }
        let path = format!("{}/.socket2.sock", crate::hypr::socket_dir());
        let Ok(stream) = tokio::net::UnixStream::connect(&path).await else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        let mut lines = tokio::io::BufReader::new(stream).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let event = line.split(">>").next().unwrap_or("");
            if matches!(event, "monitoradded" | "monitoraddedv2" | "monitorremoved" | "monitorremovedv2" | "configreloaded")
                && tx.send(Input::Outputs).is_err()
            {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, disabled: bool, mirror: Option<&str>) -> Monitor {
        Monitor {
            name: name.into(),
            description: name.into(),
            label: name.into(),
            x: if name.starts_with("eDP") { 0 } else { 1920 },
            y: 0,
            scale: 1.0,
            transform: 0,
            width: if disabled { 0 } else { 1920 },
            height: if disabled { 0 } else { 1080 },
            refresh: 60.0,
            mode: "1920x1080@60.00Hz".into(),
            modes: vec!["1920x1080@60.00Hz".into()],
            disabled,
            mirror: mirror.map(str::to_string),
            ..Default::default()
        }
    }

    fn names_off(specs: &[Spec]) -> Vec<(String, bool, Option<String>)> {
        specs.iter().map(|s| (s.name.clone(), s.disabled, s.mirror.clone())).collect()
    }

    #[tokio::test]
    async fn lume_comp_outputs_count_only_when_their_layout_changes() {
        let out = |name: &str, x: i32| WmOutput { name: name.into(), x, width: 1920, height: 1080, ..Default::default() };
        let mut state = WmState { outputs: vec![out("eDP-1", 0)], ..Default::default() };
        let (wm_tx, wm_rx) = watch::channel(state.clone());
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(watch_wm_outputs(tx, wm_rx));
        assert!(matches!(rx.recv().await, Some(Input::Outputs)), "the outputs there are to begin with");
        // Focus and desktops move all day long.
        state.outputs[0].focused = true;
        state.outputs[0].active_workspace = 7;
        wm_tx.send_replace(state.clone());
        assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv()).await.is_err());
        state.outputs.push(out("HDMI-A-1", 1920));
        wm_tx.send_replace(state.clone());
        assert!(matches!(rx.recv().await, Some(Input::Outputs)));
        state.outputs[1].x = 0;
        wm_tx.send_replace(state.clone());
        assert!(matches!(rx.recv().await, Some(Input::Outputs)));
        // The panel, back with the lid and off.
        state.outputs_off = Some(vec![WmOutput { width: 0, height: 0, ..out("eDP-1", 0) }]);
        wm_tx.send_replace(state);
        assert!(matches!(rx.recv().await, Some(Input::Outputs)));
        drop(wm_tx);
        assert!(rx.recv().await.is_none(), "ends with the subscription");
    }

    #[test]
    fn closing_with_an_external_turns_only_the_panel_off() {
        let mons = [mon("eDP-1", false, None), mon("HDMI-A-1", false, None)];
        let (specs, next) = decide(true, true, &mons, &Memory::default()).unwrap();
        assert_eq!(names_off(&specs), vec![("eDP-1".into(), true, None)]);
        assert!(next.off_by_us);
        // Applied: the panel reads off now, and nothing more happens.
        let after = [mon("eDP-1", true, None), mon("HDMI-A-1", false, None)];
        assert_eq!(decide(true, true, &after, &next), None);
    }

    #[test]
    fn opening_brings_back_only_what_we_turned_off() {
        let off = [mon("eDP-1", true, None), mon("HDMI-A-1", false, None)];
        let ours = Memory { off_by_us: true, ..Default::default() };
        let (specs, next) = decide(false, true, &off, &ours).unwrap();
        assert_eq!(names_off(&specs), vec![("eDP-1".into(), false, None)]);
        assert!(!next.off_by_us);
        // Turned off by the user: the lid opening leaves it alone.
        assert_eq!(decide(false, true, &off, &Memory::default()), None);
        // Closing over a panel the user turned off does not claim it.
        assert_eq!(decide(true, true, &off, &Memory::default()), None);
    }

    #[test]
    fn no_external_or_toggle_off_keeps_the_panel_on() {
        let alone = [mon("eDP-1", false, None)];
        assert_eq!(decide(true, true, &alone, &Memory::default()), None);
        let fallback = [mon("eDP-1", false, None), mon("FALLBACK", false, None)];
        assert_eq!(decide(true, true, &fallback, &Memory::default()), None);
        let both = [mon("eDP-1", false, None), mon("HDMI-A-1", false, None)];
        assert_eq!(decide(true, false, &both, &Memory::default()), None);
        // The external unplugged with the lid shut: the panel comes back.
        let unplugged = [mon("eDP-1", true, None), mon("HDMI-A-1", true, None)];
        let ours = Memory { off_by_us: true, ..Default::default() };
        let (specs, _) = decide(true, true, &unplugged, &ours).unwrap();
        assert_eq!(names_off(&specs), vec![("eDP-1".into(), false, None)]);
    }

    #[test]
    fn mirrors_leave_and_come_back() {
        let mons = [mon("eDP-1", false, None), mon("HDMI-A-1", false, Some("eDP-1"))];
        let (specs, next) = decide(true, true, &mons, &Memory::default()).unwrap();
        assert_eq!(names_off(&specs), vec![("eDP-1".into(), true, None), ("HDMI-A-1".into(), false, None)]);
        assert_eq!(next.remirror, vec!["HDMI-A-1".to_string()]);
        let dark = [mon("eDP-1", true, None), mon("HDMI-A-1", false, None)];
        let (specs, next) = decide(false, true, &dark, &next).unwrap();
        assert_eq!(
            names_off(&specs),
            vec![("eDP-1".into(), false, None), ("HDMI-A-1".into(), false, Some("eDP-1".into()))]
        );
        assert!(next.remirror.is_empty());
    }

    #[test]
    fn override_stands_by_and_a_lit_panel_is_no_longer_ours() {
        let mons = [mon("eDP-1", false, None), mon("HDMI-A-1", false, None)];
        let user = Memory { user_override: true, ..Default::default() };
        assert_eq!(decide(true, true, &mons, &user), None);
        // We had it off, then something lit it (a Hyprland reload): drop the claim.
        let ours = Memory { off_by_us: true, remirror: vec!["HDMI-A-1".into()], ..Default::default() };
        let (specs, next) = decide(false, true, &mons, &ours).unwrap();
        assert!(specs.is_empty());
        assert_eq!(next, Memory::default());
    }

    #[test]
    fn a_panel_that_went_with_the_lid_is_still_ours_when_it_is_back() {
        let mons = [mon("eDP-1", false, None), mon("HDMI-A-1", false, Some("eDP-1"))];
        let (_, ours) = decide(true, true, &mons, &Memory::default()).unwrap();
        // Told of by nobody, with the lid shut and as it opens.
        let gone = [mon("HDMI-A-1", false, None)];
        assert_eq!(decide(true, true, &gone, &ours), None);
        assert_eq!(decide(false, true, &gone, &ours), None);
        let back = [mon("HDMI-A-1", false, None), mon("eDP-1", true, None)];
        let (specs, next) = decide(false, true, &back, &ours).unwrap();
        assert_eq!(
            names_off(&specs),
            vec![("eDP-1".into(), false, None), ("HDMI-A-1".into(), false, Some("eDP-1".into()))]
        );
        assert_eq!(next, Memory::default());
        // A desktop has nothing to do.
        assert_eq!(decide(true, true, &gone, &Memory::default()), None);
    }

    /// What the real `lume-comp` tells while it mirrors, and with the lid.
    #[test]
    fn it_reads_each_step_of_mirror_as_the_real_lume_comp_tells_it() {
        use crate::monitors::{Projection, current_projection, monitors_from_wm, projection_specs, specs_to_wm_outputs};
        let steps: Vec<(String, Vec<Monitor>)> = include_str!("../tests/mirror-estados.jsonl")
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
                let state: WmState = serde_json::from_value(v["state"].take()).unwrap();
                assert!(state.outputs_mirrored.is_some());
                (v["passo"].as_str().unwrap().to_string(), monitors_from_wm(&state))
            })
            .collect();
        assert_eq!(steps.len(), 10);
        let at = |name: &str| &steps.iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("no {name}")).1;
        for (name, mode, known) in [
            ("extend", Projection::Extend, 3),
            ("mirror", Projection::Duplicate, 3),
            ("mirror_um_dorme", Projection::Duplicate, 2),
            ("mirror_para_extend", Projection::Extend, 3),
            ("mirror_para_laptop_only", Projection::Internal, 3),
            ("tampa_abre_compositor_primeiro", Projection::Duplicate, 3),
            ("painel_apagado_pela_barra", Projection::External, 3),
            ("tampa_abre_barra_primeiro", Projection::External, 3),
            ("barra_refaz_o_espelho", Projection::Duplicate, 3),
        ] {
            println!("PASSO {name}: {:?}", at(name).iter().map(|m| (m.name.as_str(), m.disabled, m.mirror.as_deref(), m.x)).collect::<Vec<_>>());
            assert_eq!((current_projection(at(name)), at(name).len()), (Some(mode), known), "{name}");
        }
        // The lid shut over Mirror, the bar first: the panel off, and the two on their own.
        let (specs, ours) = decide(true, true, at("mirror"), &Memory::default()).unwrap();
        assert!(specs.iter().all(|s| s.mirror.is_none()) && ours.remirror.len() == 2);
        assert_eq!(decide(true, true, at("painel_apagado_pela_barra"), &ours), None);
        // And opened: what goes out has them on the panel again.
        let (specs, next) = decide(false, true, at("tampa_abre_barra_primeiro"), &ours).unwrap();
        let asked = specs_to_wm_outputs(at("tampa_abre_barra_primeiro"), &specs);
        assert_eq!(asked.iter().map(|o| (o.disabled, o.mirror.as_deref())).collect::<Vec<_>>(), [(false, None), (false, Some("eDP-1")), (false, Some("eDP-1"))]);
        assert_eq!(next, Memory::default());
        assert_eq!(decide(false, true, at("barra_refaz_o_espelho"), &next), None);
        // `lume-comp` first: it does it all by itself, and is not undone.
        assert_eq!(decide(true, true, at("tampa_fecha_compositor_primeiro"), &Memory::default()), None);
        assert_eq!(decide(false, true, at("tampa_abre_compositor_primeiro"), &Memory::default()), None);
        let homes = at("mirror").iter().map(|m| (m.name.clone(), (m.x, m.y))).collect();
        let back = projection_specs(at("mirror"), &homes, Projection::Extend).unwrap();
        assert!(back.iter().all(|s| s.mirror.is_none() && !s.disabled));
        assert_eq!(back.iter().map(|s| s.x).collect::<Vec<_>>(), [0, 1920, 3840]);
    }

    #[test]
    fn missing_upower_errors_are_recognized_for_owner_wait() {
        let service_unknown = zbus::Error::FDO(Box::new(zbus::fdo::Error::ServiceUnknown("not activatable".into())));
        let no_owner = zbus::Error::FDO(Box::new(zbus::fdo::Error::NameHasNoOwner("no owner".into())));
        let io_err = zbus::Error::InputOutput(std::sync::Arc::new(std::io::Error::other("bus reset")));
        assert!(is_upower_absent(&service_unknown));
        assert!(is_upower_absent(&no_owner));
        assert!(!is_upower_absent(&io_err));
        assert_eq!(classify_owner_update::<&str>(None), OwnerEvent::Closed);
        assert_eq!(classify_owner_update::<&str>(Some(None)), OwnerEvent::Lost);
        assert_eq!(classify_owner_update(Some(Some(":1.42"))), OwnerEvent::Acquired);
    }
}
