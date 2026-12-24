// SPDX-License-Identifier: GPL-3.0-or-later
//! Accessibility of the session, which the Dive turns on and which stays on without it.
//!
//! No app says where its buttons are without it. `at-spi-bus-launcher` writes it into the settings of the desktop as
//! well (`toolkit-accessibility`), so neither the end of the Dive nor a logout takes it back. What it was like before is
//! written down before anything changes, in a file of its own: `dive.json` is written by others too. It is only
//! ever given back when the user asks for that.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::protocol::{Accessibility, DaemonReply};
use lume_wm::WmState;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::daemon::SharedState;
use crate::peer;
use crate::scene::{Scene, SceneClient};
use crate::trace;

pub(crate) const DIVE_IS_ON: &str = "Dive needs accessibility while it is on. Turn Dive off first.";

/// No answer of the bus or of the settings is waited for longer.
const WITHIN: Duration = Duration::from_secs(2);
/// The user waits for the whole of it, with the button gone.
const BACK_WITHIN: Duration = Duration::from_secs(4);

/// What accessibility is like. `None`: the settings of the desktop do not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct State {
    /// `IsEnabled` of the running session.
    pub enabled: bool,
    /// `toolkit-accessibility`, which stays on the disk.
    pub setting: Option<bool>,
}

impl State {
    /// Whoever turned it on may need it: only what was all off is the Dive's to turn off again. Settings that do not
    /// answer are not off.
    fn is_off(self) -> bool {
        !self.enabled && self.setting == Some(false)
    }

    /// Neither on nor off: the session has it off, as each one that begins, and the settings do not say.
    fn is_unknown(self) -> bool {
        !self.enabled && self.setting.is_none()
    }

    async fn now() -> Result<Self, String> {
        #[cfg(test)]
        {
            tests::READS.set(tests::READS.get() + 1);
            if tests::HANGS.get() {
                std::future::pending::<()>().await;
            }
            if let Some(fake) = tests::NOW.get() {
                return Ok(fake);
            }
        }
        // The apps that open with the session wait for nobody: both at once.
        let (enabled, setting) = tokio::join!(
            tokio::time::timeout(WITHIN, SceneClient::session_accessibility()),
            setting("org.gnome.desktop.interface", "toolkit-accessibility"),
        );
        Ok(Self { enabled: enabled.map_err(|_| "the session bus does not answer")??, setting })
    }
}

/// Whether the screen reader is on: then somebody needs it. `None`: nobody knows, and it counts as if it were.
async fn reader() -> Option<bool> {
    #[cfg(test)]
    if tests::NOW.get().is_some() {
        return tests::READER.get();
    }
    setting("org.gnome.desktop.a11y.applications", "screen-reader-enabled").await
}

async fn setting(schema: &str, key: &str) -> Option<bool> {
    crate::session::reach("settings of the desktop").ok()?;
    let ask = tokio::process::Command::new("gsettings").args(["get", schema, key]).stdin(Stdio::null()).kill_on_drop(true).output();
    match tokio::time::timeout(WITHIN, ask).await.ok()?.ok()?.stdout.trim_ascii() {
        b"true" => Some(true),
        b"false" => Some(false),
        _ => None,
    }
}

/// Takes back the setting alone. A session that comes up with `IsEnabled` off keeps it (F89), and turning off what is
/// off already writes nothing.
async fn unset() {
    #[cfg(test)]
    if let Some(fake) = tests::NOW.get() {
        return tests::NOW.set(Some(State { setting: fake.setting.map(|_| false), ..fake }));
    }
    if crate::session::reach("settings of the desktop").is_err() {
        return;
    }
    let args = ["set", "org.gnome.desktop.interface", "toolkit-accessibility", "false"];
    let ask = tokio::process::Command::new("gsettings").args(args).stdin(Stdio::null()).stdout(Stdio::null()).kill_on_drop(true).status();
    let _ = tokio::time::timeout(WITHIN, ask).await;
}

/// Turns it on or off, in the session and, by way of it, in the settings.
async fn set(on: bool) -> Result<(), String> {
    tokio::time::timeout(WITHIN, SceneClient::set_session_accessibility(on)).await.map_err(|_| "the session bus does not answer")??;
    #[cfg(test)]
    if let Some(fake) = tests::NOW.get().filter(|fake| fake.enabled != on && (on || !tests::STUCK.get())) {
        tests::NOW.set(Some(State { enabled: on, setting: fake.setting.map(|_| on), ..fake }));
    }
    Ok(())
}

/// How long the process ran when it asked for accessibility, and when that was answered: what an app that opened with
/// the session had to wait for.
pub(crate) type Times = (Option<u64>, Option<u64>);

/// It is asked for already. Whoever drops this takes it back, unless it went out.
pub(crate) type Asked = JoinSet<Result<Times, String>>;

/// The first thing that the daemon does, before it writes a line or reads anything but whether the Dive is on: an app
/// that opens with the session asks once only. A Dive that is off asks for nothing.
pub(crate) fn at_once(settings: &Path) -> Option<Asked> {
    DiveConfig::load_from(settings).enabled.then(|| {
        #[cfg(test)]
        tests::AT_ONCE.set(true);
        let mut asked = JoinSet::new();
        let began = peer::own_age_ms();
        asked.spawn(async move { set(true).await.map(|()| (began, peer::own_age_ms())) });
        asked
    })
}

/// Where it stands what it was like, beside the settings of the Dive.
pub(crate) fn note_beside(settings: &Path) -> PathBuf {
    settings.with_file_name("dive-accessibility.json")
}

fn write_down(note: &Path, was: State) -> io::Result<()> {
    let tmp = note.with_extension("json.tmp");
    if let Some(dir) = note.parent() {
        fs::create_dir_all(dir)?;
    }
    let _ = fs::remove_file(&tmp);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(&was)?)?;
    file.sync_all()?;
    fs::rename(&tmp, note)?;
    // or a power cut takes the name of the file with it
    note.parent().map_or(Ok(()), |dir| fs::File::open(dir)?.sync_all())
}

/// What stands in the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Noted {
    Nothing,
    /// It was all off: what is on is the Dive's own.
    Ours,
    /// It was on already. Nothing is ever offered for it.
    Theirs,
    /// It is there, or may be, and says nothing: whose it is nobody knows.
    Unreadable,
}

fn noted(note: &Path) -> Noted {
    match fs::read(note) {
        Ok(text) => match serde_json::from_slice::<State>(&text) {
            Ok(was) if was.is_off() => Noted::Ours,
            Ok(was) if !was.is_unknown() => Noted::Theirs,
            _ => Noted::Unreadable,
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Noted::Nothing,
        Err(_) => Noted::Unreadable,
    }
}

/// For an app to say where its buttons are. What it was like is on the disk before anything changes, if the disk takes
/// it, and a note that is there stays: after a crash, what is on now is the Dive's own.
///
/// `clicked`: the user turned the Dive on just now. Otherwise the session begins, and an app that opens with it asks once
/// only whether to describe itself: it is turned on with nothing read before, however long the settings take to answer
/// ([`at_once`]). The times are of that one alone.
pub(crate) async fn light_up(shared: &Arc<Mutex<SharedState>>, clicked: bool) -> Result<Option<Times>, String> {
    let (gate, note, asked) = {
        let mut st = shared.lock().await;
        (Arc::clone(&st.a11y_gate), st.a11y_note(), st.a11y_asked.take().filter(|_| !clicked))
    };
    let _turn = gate.lock().await;
    let was = noted(&note);
    let mut way_back = matches!(was, Noted::Ours | Noted::Theirs);
    // Whoever turned all of it off since the note began anew.
    if clicked
        && let Ok(now) = State::now().await
        && !now.is_unknown()
        && (now.is_off() || !way_back)
    {
        let written = write(&note, now);
        way_back = if now.is_off() { written } else { was != Noted::Unreadable };
    }
    // The user read what it means and clicked: without a note it is turned on too, and they are told what is lost.
    let times = match asked {
        Some(mut asked) => asked.join_next().await.and_then(Result::ok).and_then(Result::ok),
        None => None,
    };
    if times.is_none() {
        set(true).await?;
    }
    shared.lock().await.a11y_since.get_or_insert_with(|| peer::ticks_now().unwrap_or_default());
    if !clicked && !way_back {
        // What it was like nobody can tell any more, so it is not the Dive's to take away. Told once, not at each login.
        write(&note, State { enabled: true, setting: None });
    }
    say(shared, (!way_back).then_some(Accessibility::NoWayBack)).await;
    Ok(times)
}

/// The browsers that describe a page once accessibility is on, and only if it was when they opened. An app of Electron
/// takes an option for that, and opening it again changes nothing.
fn chromium(app_id: &str) -> Option<&'static str> {
    const NAMES: [(&str, &str); 9] = [
        ("google-chrome", "Chrome"), ("google.chrome", "Chrome"), ("chromium", "Chromium"), ("brave-browser", "Brave"), ("brave.browser", "Brave"),
        ("vivaldi", "Vivaldi"), ("microsoft-edge", "Edge"), ("microsoft.edge", "Edge"), ("opera", "Opera"),
    ];
    let app = app_id.to_lowercase();
    // an app that Chrome installed: `chrome-<number>-Default`
    let own = (app == "chrome" || app.starts_with("chrome-")).then_some("Chrome");
    own.or_else(|| NAMES.iter().find(|(id, _)| app == *id || app.starts_with(&format!("{id}-")) || app.ends_with(&format!(".{id}"))).map(|(_, name)| *name))
}

/// The option with which a browser describes its pages whatever it finds in the session.
const OPTION: &str = "--force-renderer-accessibility";

/// Why a browser says nothing of its pages, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// It opened before accessibility was on.
    Before,
    /// It opened without [`OPTION`], which goes in this file, where one is known that it reads.
    Without(Option<&'static str>),
    Untold,
}

/// What the user is told of a browser without a tree, or with an empty one. Once for each window, and again when a click was
/// refused for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blind {
    /// Its tree may still come, or the title was changing.
    Waits,
    Sure(&'static str, Why),
    Told(&'static str, Why),
    /// It has the option, so what is wrong is something else.
    HasIt,
}

/// Browsers that say nothing, by window.
pub(crate) type Blinds = HashMap<String, Blind>;

/// A page may only be arriving: what has no tree is asked once more after this.
const TREE_WITHIN: Duration = if cfg!(test) { Duration::from_millis(100) } else { Duration::from_millis(2500) };

/// Whether the command that a browser was opened with, as `/proc` has it, holds [`OPTION`]. `None`: it does not say, or is of
/// one of the processes that a browser starts. There may be addresses in it, so nothing of it goes anywhere else.
fn has_option(command: &[u8]) -> Option<bool> {
    let mut words = command.split(|byte| *byte == 0).filter(|word| !word.is_empty()).peekable();
    words.peek()?;
    let mut has = false;
    for word in words {
        // Some rewrite it into one line, where nothing tells an option from an address.
        if word.starts_with(b"--type=") || word.windows(3).any(|part| part == b" --") {
            return None;
        }
        has |= word.strip_prefix(OPTION.as_bytes()).is_some_and(|rest| rest.is_empty() || rest[0] == b'=');
    }
    Some(has)
}

/// The file with the options of the user that the program at `exe` is opened with, in `~/.config`. Read in the packages of Arch
/// and of the AUR. The one of Opera reads none, and what comes as a Flatpak is elsewhere.
fn options_of(exe: &Path) -> Option<&'static str> {
    match exe.parent()?.to_str()? {
        "/opt/google/chrome" => Some("chrome-flags.conf"),
        "/usr/lib/chromium" => Some("chromium-flags.conf"),
        "/opt/brave-bin" => Some("brave-flags.conf"),
        "/opt/microsoft/msedge" => Some("microsoft-edge-stable-flags.conf"),
        // without "flags"
        "/opt/vivaldi" => Some("vivaldi-stable.conf"),
        _ => None,
    }
}

/// Why the browser of this process says nothing, by how it was opened. `None`: it has the option.
fn why(pid: u32) -> Option<Why> {
    let (command, exe) = (fs::read(format!("/proc/{pid}/cmdline")).ok(), peer::exe_of(pid));
    #[cfg(test)]
    let (command, exe) = tests::OPENED.with_borrow(Clone::clone).unwrap_or((command, exe));
    match command.as_deref().and_then(has_option) {
        Some(true) => None,
        Some(false) => Some(Why::Without(exe.as_deref().and_then(options_of))),
        None => Some(Why::Untold),
    }
}

/// Whether the window in front is of a browser that has no tree, or an empty one, and why. One that says anything costs no
/// question, and nobody waits for the answer.
pub(crate) async fn finds_blind(shared: &Arc<Mutex<SharedState>>, wm: &WmState, scene: &Scene) {
    if !says_nothing(scene) {
        return;
    }
    let Some(browser) = chromium(&scene.app_id) else { return };
    let Some(pid) = wm.windows.iter().find(|w| w.id == scene.window_id).map(|w| w.pid).filter(|pid| *pid != 0) else { return };
    let (client, before) = {
        let mut st = shared.lock().await;
        let Some(since) = st.a11y_since.filter(|_| !st.a11y_blind.contains_key(&scene.window_id)) else { return };
        st.a11y_blind.insert(scene.window_id.clone(), Blind::Waits);
        (st.scene_client.clone(), peer::began(pid).is_some_and(|began| began < since))
    };
    let (shared, id, had_tree) = (Arc::clone(shared), scene.window_id.clone(), !scene.is_blind());
    tokio::spawn(async move {
        tokio::time::sleep(TREE_WITHIN).await;
        // An empty tree is no news of the process: the window is read again.
        let blind = if had_tree { is_still_empty(&shared, &id).await } else { client.describes_itself(pid).await == Some(false) };
        let found = blind.then(|| why(pid).map(|why| if before { Why::Before } else { why }));
        let mut st = shared.lock().await;
        match found {
            Some(why) => {
                trace::emit("a11y.blind", json!({ "browser": browser, "why": why.map(|why| format!("{why:?}")) }));
                st.a11y_blind.insert(id, why.map_or(Blind::HasIt, |why| Blind::Sure(browser, why)));
            }
            // The next look that finds nothing asks again.
            None => _ = st.a11y_blind.remove(&id),
        }
    });
}

fn says_nothing(scene: &Scene) -> bool {
    !scene.loading && crate::actions::tells_nothing(scene)
}

async fn is_still_empty(shared: &Arc<Mutex<SharedState>>, id: &str) -> bool {
    let wm = crate::actions::fresh_wm(shared).await;
    if crate::daemon::in_front(&wm).is_none_or(|front| front.id != id) {
        return false;
    }
    let scene = crate::actions::scene_of(shared, &wm).await;
    says_nothing(&scene)
}

/// A click or a key was refused because `window` says nothing: what brings its buttons back is told at the end of this request,
/// also when it was told before. What is being found out is waited for.
pub(crate) async fn refused(shared: &Arc<Mutex<SharedState>>, window: &str) {
    let by = tokio::time::Instant::now() + TREE_WITHIN * 2;
    loop {
        {
            let mut st = shared.lock().await;
            match st.a11y_blind.get_mut(window) {
                Some(Blind::Waits) if tokio::time::Instant::now() < by => {}
                Some(blind) => {
                    if let Blind::Told(browser, why @ Why::Without(_)) = *blind {
                        *blind = Blind::Sure(browser, why);
                    }
                    return;
                }
                None => return,
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The line about it for the end of a request, the first time.
pub(crate) fn tell_blind(blind: &mut Blinds, front: Option<&str>) -> Option<String> {
    let state = blind.get_mut(front?)?;
    let Blind::Sure(browser, why) = *state else { return None };
    *state = Blind::Told(browser, why);
    let without = format!("Não consigo ler as páginas do {browser}, porque ele abriu sem a opção que me mostra os botões.");
    Some(match why {
        Why::Before => format!("O {browser} abriu antes de mim, e não consigo ler a página. Encerre-o por completo (menu do {browser} > Sair) e abra de novo."),
        Why::Without(Some(file)) => format!("{without} Acrescente a linha {OPTION}=basic ao arquivo ~/.config/{file}. Depois encerre o {browser} por completo (menu do {browser} > Sair) e abra de novo."),
        Why::Without(None) => format!("{without} Ele precisa abrir com {OPTION}=basic, e não sei em que arquivo isso fica neste {browser}."),
        Why::Untold => format!("Não consigo ler a página do {browser}."),
    })
}

/// Whether it stands on the disk.
fn write(note: &Path, was: State) -> bool {
    let written = write_down(note, was);
    trace::emit("a11y.noted", json!({ "enabled": was.enabled, "setting": was.setting, "error": written.as_ref().err().map(ToString::to_string) }));
    written.is_ok()
}

async fn say(shared: &Arc<Mutex<SharedState>>, what: Option<Accessibility>) {
    let mut st = shared.lock().await;
    if st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// Removes the note. One that stays goes the next time that all is seen to be off.
fn forget(note: &Path) {
    if let Err(err) = fs::remove_file(note) {
        log::warn!("lume-dived: cannot remove {}: {err}", note.display());
    }
}

/// With the Dive off: whether to ask the user if it goes off as well.
pub(crate) async fn offer(shared: &Arc<Mutex<SharedState>>) {
    let (gate, note) = {
        let st = shared.lock().await;
        // A Dive that is on turns it on at this moment, and that waits for nobody.
        if st.config.enabled {
            return;
        }
        (Arc::clone(&st.a11y_gate), st.a11y_note())
    };
    let _turn = gate.lock().await;
    let was = noted(&note);
    let mut what = None;
    if matches!(was, Noted::Ours | Noted::Theirs)
        && let Ok(now) = State::now().await
    {
        if now.is_off() {
            // Somebody turned it off by hand. Who turns it on from here on is not the Dive.
            forget(&note);
        } else if was == Noted::Ours && !now.is_unknown() {
            what = match reader().await {
                Some(false) => Some(if now.enabled { Accessibility::StillOn } else { Accessibility::SettingOn }),
                Some(true) => None,
                None => Some(Accessibility::ReaderUnknown),
            };
        }
    }
    let mut st = shared.lock().await;
    if !st.config.enabled && st.status.accessibility != what {
        st.status.accessibility = what;
        st.broadcast_status();
    }
}

/// The user said yes to that. The window does not wait for the answer: it reads in the status how it ended.
pub(crate) async fn give_back(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    if shared.lock().await.config.enabled {
        return DaemonReply::err(DIVE_IS_ON);
    }
    say(shared, Some(Accessibility::GoingOff)).await;
    let ended = tokio::time::timeout(BACK_WITHIN, take_back(shared)).await.unwrap_or(Some(Accessibility::NotOff));
    let mut st = shared.lock().await;
    if st.config.enabled {
        // The user turned the Dive on meanwhile, and that one says how it stands.
        if st.status.accessibility == Some(Accessibility::GoingOff) {
            st.status.accessibility = None;
            st.broadcast_status();
        }
        return DaemonReply::err(DIVE_IS_ON);
    }
    st.status.accessibility = ended;
    st.broadcast_status();
    ended.map_or_else(|| DaemonReply::ok_status(st.status.clone()), |why| DaemonReply::err(format!("accessibility stays as it is: {why:?}")))
}

/// `None`: it is off, seen to be so.
async fn take_back(shared: &Arc<Mutex<SharedState>>) -> Option<Accessibility> {
    let (gate, note) = { let st = shared.lock().await; (Arc::clone(&st.a11y_gate), st.a11y_note()) };
    // Whoever turns the Dive on meanwhile waits here, and then turns it on again.
    let _turn = gate.lock().await;
    if shared.lock().await.config.enabled || noted(&note) != Noted::Ours {
        return None;
    }
    match reader().await {
        Some(false) => {}
        Some(true) => return Some(Accessibility::ReaderOn),
        None => return Some(Accessibility::ReaderUnknown),
    }
    if !State::now().await.is_ok_and(State::is_off) {
        let done = set(false).await;
        if State::now().await.is_ok_and(|now| now.setting == Some(true)) {
            unset().await;
        }
        let off = done.is_ok() && State::now().await.is_ok_and(State::is_off);
        trace::emit("a11y.given_back", json!({ "off": off, "error": done.err() }));
        if !off {
            return Some(Accessibility::NotOff);
        }
    }
    forget(&note);
    // Whoever opens from here on is not asked to describe itself.
    shared.lock().await.a11y_since = None;
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};

    use super::{State, chromium, has_option, options_of};

    #[test]
    fn only_a_browser_that_opens_again_with_a_tree_is_one() {
        for (app_id, name) in [
            ("google-chrome", "Chrome"), ("Google-chrome", "Chrome"), ("com.google.Chrome", "Chrome"), ("chrome-abcdef-Default", "Chrome"),
            ("chromium", "Chromium"), ("org.chromium.Chromium", "Chromium"), ("google-chrome-beta", "Chrome"), ("brave-browser", "Brave"),
            ("com.brave.Browser", "Brave"), ("microsoft-edge", "Edge"), ("vivaldi-stable", "Vivaldi"),
        ] {
            assert_eq!(chromium(app_id), Some(name), "{app_id}");
        }
        for app_id in ["", "code", "vesktop", "discord", "obsidian", "electron", "chromium.code", "firefox", "org.gnome.Epiphany", "operator", "foot"] {
            assert_eq!(chromium(app_id), None, "{app_id}");
        }
    }

    #[test]
    fn the_command_of_a_browser_only_tells_whether_it_has_the_option() {
        for (command, has) in [
            (&b"/opt/google/chrome/chrome\0"[..], Some(false)),
            (b"/opt/google/chrome/chrome\0--force-renderer-accessibility\0", Some(true)),
            (b"chromium\0--force-renderer-accessibility=basic\0https://a.com\0", Some(true)),
            // another option, and an address
            (b"chromium\0--force-renderer-accessibility-x\0", Some(false)),
            (b"chromium\0https://a.com/?q=--force-renderer-accessibility\0", Some(false)),
            // a process of a page, and one that says nothing
            (b"chromium\0--type=renderer\0--force-renderer-accessibility\0", None),
            (b"chromium --type=renderer --x\0", None),
            (b"", None),
            (b"\0", None),
        ] {
            assert_eq!(has_option(command), has, "{}", String::from_utf8_lossy(command));
        }
    }

    #[test]
    fn a_file_is_told_only_for_the_program_that_reads_it() {
        for (exe, file) in [
            ("/opt/google/chrome/chrome", Some("chrome-flags.conf")), ("/usr/lib/chromium/chromium", Some("chromium-flags.conf")), ("/opt/brave-bin/brave", Some("brave-flags.conf")),
            ("/opt/microsoft/msedge/msedge", Some("microsoft-edge-stable-flags.conf")), ("/opt/vivaldi/vivaldi-bin", Some("vivaldi-stable.conf")),
            ("/usr/lib/opera/opera", None), ("/app/chromium/chromium", None), ("/opt/google/chrome-beta/chrome", None), ("/home/a/chromium", None),
        ] {
            assert_eq!(options_of(Path::new(exe)), file, "{exe}");
        }
    }

    /// The command and the program of a browser. `None` for what cannot be read.
    type Opened = (Option<Vec<u8>>, Option<PathBuf>);

    thread_local! {
        /// How the browser of a test was opened. `None`: as its process says.
        pub(crate) static OPENED: std::cell::RefCell<Option<Opened>> = const { std::cell::RefCell::new(None) };
        /// The accessibility of the session of a test. `None`: nobody answers.
        pub(crate) static NOW: std::cell::Cell<Option<State>> = const { std::cell::Cell::new(None) };
        /// `None`: the settings do not say.
        pub(crate) static READER: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(false)) };
        /// Turning it off is not obeyed.
        pub(crate) static STUCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// How often it was read, and whether that never ends.
        pub(crate) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// [`super::at_once`] asked.
        pub(crate) static AT_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(crate) static HANGS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
}
