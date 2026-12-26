// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the Dive may do more than look. A machine that nobody let it act on is looked at and talked about, and nothing else, whatever
//! the window, the settings, a program or a model ask for. No setting opens it: what does is a click of the user, see `lume_dive_core::let_act`.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lume_dive_core::config::DiveConfig;
#[cfg(not(test))]
use lume_dive_core::let_act;
use lume_dive_core::let_act::Lets;
use lume_dive_core::safety::{default_blocked_app_ids, is_window_blocked};
use lume_wm::lume_comp::{DiveLeaseClient, LumeCompBackend, Serves};
use lume_wm::{DiveMode, WmState, WmWindow};
use serde_json::Value;
use zbus::zvariant::OwnedObjectPath;

/// Why an act does not go out.
pub(crate) const ONLY_LOOKS: &str = "refused: on this computer Lume Dive only looks and talks, and nothing asked of it here changes that. \
     Tell the user what to do instead of doing it";
/// The same for the user, who asked for something to be done.
pub(crate) const ONLY_LOOKED: &str = "Neste computador o Dive só olha e conversa, então não fez nada na tela. Peça que ele explique como fazer.";
/// The same, when it could not be told whether they let it act.
pub(crate) const UNSURE: &str = "Não consegui conferir se este computador está liberado para o Dive agir, então não fiz nada na tela. Abra as configurações dele, na janela, e libere de novo.";
/// The same, when a private window was in sight.
pub(crate) const SENT_NOTHING: &str = "Há à vista uma janela que eu nunca envio (gerenciador de senhas, pedido de senha, ou a tela do celular ou do tablet), então não enviei nada: nem imagem, nem textos, nem títulos de janelas. Minimize-a e pergunte de novo.";
/// The same where the user let the Dive act, which sends such a window then: here it only looks, by the mode that they chose.
const SENT_NOTHING_WHERE_IT_ACTS: &str = "Há à vista uma janela que eu não envio quando só olho (gerenciador de senhas, pedido de senha, ou a tela do celular ou do tablet), então não enviei nada: nem imagem, nem textos, nem títulos de janelas. Minimize-a e pergunte de novo.";
/// The same in the middle of an answer.
const KEPT_BACK: &str = "Parei: apareceu uma janela que eu nunca envio (gerenciador de senhas, pedido de senha, ou a tela do celular ou do tablet), e daí em diante não enviei mais nada. Minimize-a e pergunte de novo.";
const KEPT_BACK_WHERE_IT_ACTS: &str = "Parei: apareceu uma janela que eu não envio quando só olho (gerenciador de senhas, pedido de senha, ou a tela do celular ou do tablet), e daí em diante não enviei mais nada. Minimize-a e pergunte de novo.";
/// The same for who asks to change it.
pub(crate) const NOT_HERE: &str = "Neste computador o Dive só olha e conversa: ele não pode clicar nem escrever.";
/// Why the Dive does not come on.
pub(crate) const TELL_FIRST: &str = "O Dive continua desligado: antes de ligar, leia na janela dele o que ele envia para a IA e clique em «Entendi, ligar».";
/// The same, for a private window.
pub(crate) const PRIVATE_IN_SIGHT: &str = "nothing of the screen was taken: a private window is in sight";
pub(crate) const MAY_BE_LOCKED: &str = "nothing of the screen was taken, for it may be locked";
pub(crate) const NOBODY_TOLD: &str = "nothing of the screen was taken: lume-comp did not say which windows there are";
/// Why no picture is taken.
const NOT_TOLD: &str = "no picture: the user has not been told yet that it goes to the AI";

/// Each of the places that hold the Dive back is enough by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lock {
    /// `brake.rs`, which every act goes by.
    Brake,
    /// What the Dive may do now.
    Mode,
    /// The mode that is kept, written down and shown.
    Kept,
}

#[cfg(test)]
thread_local! {
    /// The locks that a test finds shut. Without any it is of a machine where the Dive may act.
    pub(crate) static SHUT: std::cell::RefCell<Vec<Lock>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The user let it act here: it may, and the machine is none of tests.
    pub(crate) static LET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the lume-comp of that machine can do what acts need.
    pub(crate) static ABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Another terminal is in sight, or the session is locked.
    pub(crate) static AWAY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether `lock` lets it act. Only a test opens one and not the others, to see that one is enough.
pub(crate) fn lets(lock: Lock) -> bool {
    #[cfg(test)]
    return !SHUT.with_borrow(|shut| shut.contains(&lock)) && (lock == Lock::Kept || !LET.get() || ABLE.get());
    #[cfg(not(test))]
    {
        // What is kept is what the user would like: a lume-comp that cannot do it yet takes nothing back.
        if lock == Lock::Kept { is_for_tests() || is_let() } else { may_act() }
    }
}

/// Whether the Dive may act on this machine: a virtual machine marked for it, or one where the user let it and whose lume-comp can do what
/// that needs. It says nothing of what may be sent, kept or heard, nor of who may ask for it: that is [`is_for_tests`].
pub(crate) fn may_act() -> bool {
    #[cfg(test)]
    return SHUT.with_borrow(Vec::is_empty) && (!LET.get() || ABLE.get());
    #[cfg(not(test))]
    {
        is_for_tests() || is_let() && ABLE.load(Ordering::Acquire)
    }
}

/// Whether the lume-comp that runs can do what acts need, as it said last. Until it does it cannot.
#[cfg(not(test))]
static ABLE: AtomicBool = AtomicBool::new(false);

fn is_able(able: bool) {
    #[cfg(test)]
    ABLE.set(able);
    #[cfg(not(test))]
    ABLE.store(able, Ordering::Release);
}

/// After one no of the file it stays so until the user clicks again or the daemon starts again.
#[cfg(not(test))]
static LET_WAS_SHUT: AtomicBool = AtomicBool::new(false);

/// Whether the user lets it act here, by what the file says now.
pub(crate) fn is_let() -> bool {
    #[cfg(test)]
    return LET.get();
    #[cfg(not(test))]
    {
        !LET_WAS_SHUT.load(Ordering::Acquire) && stays(&LET_WAS_SHUT, let_now() == Lets::Yes)
    }
}

/// Whether the user may let it act here: not in a machine of tests, where it may already, and only once lume-comp said that it can do it.
pub(crate) fn may_be_let() -> bool {
    #[cfg(test)]
    let able = ABLE.get();
    #[cfg(not(test))]
    let able = ABLE.load(Ordering::Acquire);
    able && !is_for_tests()
}

fn let_now() -> Lets {
    #[cfg(test)]
    return if LET.get() { Lets::Yes } else { Lets::No };
    #[cfg(not(test))]
    let_act::read(&crate::session::settings_file(), machine_id().as_deref())
}

fn machine_id() -> Option<String> {
    #[cfg(test)]
    return Some("0123456789abcdef0123456789abcdef".into());
    #[cfg(not(test))]
    std::fs::read_to_string("/etc/machine-id").ok()
}

/// The user let it act with a click, or took that back with one, and the file at `path` says so from here on. To take it back counts at once,
/// also when the file cannot be written: then that is an error, for the next start would not know.
pub(crate) fn lets_act(path: &Path, lets: bool) -> io::Result<()> {
    #[cfg(not(test))]
    LET_WAS_SHUT.store(true, Ordering::Release);
    #[cfg(test)]
    {
        // Without the word of the user it is the computer of somebody who gave none, and not a machine of tests.
        LET.set(false);
        SHUT.set(vec![Lock::Brake, Lock::Mode, Lock::Kept]);
    }
    crate::session::save_let(lets, machine_id().as_deref(), path)?;
    #[cfg(not(test))]
    LET_WAS_SHUT.store(!lets, Ordering::Release);
    #[cfg(test)]
    if lets {
        SHUT.set(Vec::new());
        LET.set(true);
    }
    Ok(())
}

/// What the user reads when they asked for something to be done, and it only looks: that nobody let it, or that this cannot be told.
pub(crate) fn only_looked() -> &'static str {
    if let_now() == Lets::Unsure { UNSURE } else { ONLY_LOOKED }
}

/// Whether the Dive of before the direct one may act: nowhere, whatever the machine. What it does goes by no lock of what is on the screen
/// and by no question. Only its own tests still run it.
pub(crate) fn the_old_may_act() -> bool {
    #[cfg(test)]
    return !LET.get();
    #[cfg(not(test))]
    false
}

/// Whether this is a virtual machine marked for tests, where nobody has anything to keep private. Read anew each time, for the mark may be
/// gone, and what cannot be read is a no. After one no it stays so until the daemon starts again: what lume-comp must be able to do was
/// not asked for meanwhile, and a request that the Dive began by one rule does not go on by another.
pub(crate) fn is_for_tests() -> bool {
    #[cfg(test)]
    return SHUT.with_borrow(Vec::is_empty) && !LET.get();
    #[cfg(not(test))]
    {
        static WAS_SHUT: AtomicBool = AtomicBool::new(false);
        // Not read again: it is asked for at every act.
        !WAS_SHUT.load(Ordering::Acquire) && stays(&WAS_SHUT, crate::direct::Allowed::is_marked())
    }
}

/// Whether it may act `now`, and never was told that it may not.
fn stays(was_shut: &AtomicBool, now: bool) -> bool {
    if !now {
        was_shut.store(true, Ordering::Release);
    }
    now && !was_shut.load(Ordering::Acquire)
}

/// What `lume-comp` can do for the Dive. All that it needs is for acts: where it only looks, one of any age will do, and on the computer of
/// the user it goes on only looking until there is one that can.
pub(crate) async fn serves(socket: &Path) -> io::Result<Serves> {
    let serves = DiveLeaseClient::serves_at(socket).await?;
    match serves {
        Serves::Listens => is_able(true),
        Serves::TooOld => is_able(false),
        Serves::Off => {}
    }
    Ok(if serves == Serves::TooOld && !is_for_tests() { Serves::Listens } else { serves })
}

/// Why the mode of now lets nothing out: `why`, or that there is no other mode here.
pub(crate) fn why_not(why: &'static str) -> &'static str {
    if may_act() { why } else { ONLY_LOOKS }
}

/// What the Dive does here when the user would like `mode`.
pub(crate) fn mode(lock: Lock, mode: DiveMode) -> DiveMode {
    if lets(lock) { mode } else { DiveMode::Guide }
}

/// Whether the user still has to read what goes to the AI. In a machine marked for tests nobody is there to read it.
pub(crate) fn has_to_tell(config: &DiveConfig) -> bool {
    !config.is_told() && !is_for_tests()
}

/// Whether a window, or a tab, is one that the user keeps private. Except in a machine of tests, the names that the user reads of are always
/// among them, whatever `dive.json` lists, and a title is enough: the vault of a browser is a page of it.
pub(crate) fn is_private(app_id: &str, title: &str, config: &DiveConfig) -> bool {
    const VAULTS: [&str; 10] = ["scrcpy", "bitwarden", "keepass", ".kdbx", "1password", "enpass", "seahorse", "senhas e chaves", "passwords and keys", "gnome-keyring"];
    /// The whole title that the commands of this system give to the screen of a phone or of a tablet. A page about one is not that.
    const MIRRORED: [&str; 2] = ["galaxy s22 ultra", "tab s7 lite"];
    if is_window_blocked(app_id, title, config) {
        return true;
    }
    if is_for_tests() || shows_all(config) {
        return false;
    }
    let made_with = default_blocked_app_ids();
    let added = config.blocked_app_ids.iter().map(|name| name.trim().to_lowercase()).filter(|name| !name.is_empty() && !made_with.contains(name));
    let title_says = VAULTS.into_iter().map(String::from).chain(added).any(|name| title.to_lowercase().contains(&name));
    title_says || MIRRORED.contains(&title.trim().to_lowercase().as_str()) || is_window_blocked(app_id, title, &DiveConfig { blocked_app_ids: made_with, ..DiveConfig::default() })
}

/// Whether this is about a picture for a Dive that acts: it goes as the screen is, for what a click would hit has to be seen, and the user read
/// so before they let it act. A locked screen is no part of that, see [`is_open`].
fn shows_all(config: &DiveConfig) -> bool {
    config.shows_all && may_act()
}

/// The same for a window, where the program behind it counts too: one that chose its own title and `app_id` is still told by the file that
/// runs. lume-comp may not say which process that is, and it may not be read: then only what the window says counts.
pub(crate) fn is_private_window(w: &WmWindow, config: &DiveConfig) -> bool {
    let runs = || std::fs::read_link(format!("/proc/{}/exe", w.pid)).ok()?.file_name().map(|name| name.to_string_lossy().into_owned());
    is_private(&w.app_id, &w.title, config) || !is_for_tests() && !shows_all(config) && w.pid != 0 && runs().is_some_and(|program| is_private(&program, "", config))
}

/// Asked right before anything of the screen is put together for a model, be it the picture, a text or the title of a window: when one
/// may not go, none does. In a machine of tests what lies behind the window in
/// front does not count, and a private window in front is for `capture.rs` everywhere.
pub(crate) fn may_show(wm: &WmState, config: &DiveConfig) -> Result<(), String> {
    if has_to_tell(config) {
        return Err(NOT_TOLD.into());
    }
    if is_for_tests() {
        return Ok(());
    }
    if wm.windows.is_empty() && wm.outputs.is_empty() {
        return Err(NOBODY_TOLD.into());
    }
    match private_in_sight(wm, config) {
        Some(w) => Err(format!("{PRIVATE_IN_SIGHT}: '{}'. The user has to minimize it first", w.app_id)),
        None => Ok(()),
    }
}

/// A private window that is not minimized, on a desktop that is shown. Whether another window covers it is not asked: a window may be
/// translucent.
pub(crate) fn private_in_sight<'a>(wm: &'a WmState, config: &DiveConfig) -> Option<&'a WmWindow> {
    let on_top: Vec<i32> = wm.workspaces.iter().filter(|desktop| desktop.active).map(|desktop| desktop.id).collect();
    let is_shown = |w: &&WmWindow| !w.minimized && (on_top.is_empty() || on_top.contains(&w.workspace_id));
    wm.windows.iter().filter(is_shown).find(|w| is_private_window(w, config))
}

/// The windows that a model may hear of: a private one that is away is not told of either. In a machine of tests all of them are.
pub(crate) fn told_of(mut wm: WmState, config: &DiveConfig) -> WmState {
    if !is_for_tests() {
        wm.windows.retain(|w| !is_private_window(w, config));
    }
    wm
}

/// Asked with everything ready, right before it is written to a model: the user may have locked the screen or brought up a vault while the
/// AI was waited for. Whoever was given no `lume-comp` to ask sends nothing.
pub(crate) async fn may_send(comp: Option<&LumeCompBackend>, config: &DiveConfig) -> Result<(), String> {
    match comp {
        _ if is_for_tests() => Ok(()),
        Some(comp) => may_tell(comp, config).await,
        None => Err(ONLY_LOOKS.into()),
    }
}

/// Asked by the models that only serve what acts or speaks: their questions have parts of the screen in them, and nobody holds those back.
/// To let the Dive act on a computer lets none of these work.
pub(crate) fn may_help() -> Result<(), String> {
    if is_for_tests() { Ok(()) } else { Err(ONLY_LOOKS.into()) }
}

/// Asked by the one of the direct Dive, which serves only what acts, with a picture that `capture.rs` let out.
pub(crate) fn may_ask_to_act() -> Result<(), String> {
    if may_act() { Ok(()) } else { Err(ONLY_LOOKS.into()) }
}

/// What the user reads when a request ends in the middle for `why`. `None`: it is another reason.
pub(crate) fn held_back(why: &str) -> Option<&'static str> {
    [(PRIVATE_IN_SIGHT, if is_let() { KEPT_BACK_WHERE_IT_ACTS } else { KEPT_BACK }), (MAY_BE_LOCKED, "Parei: a tela foi bloqueada ou deixou de estar à vista, e daí em diante não enviei mais nada."), (NOBODY_TOLD, "Parei: o sistema deixou de dizer quais janelas estão abertas, e daí em diante não enviei mais nada.")]
        .into_iter()
        .find_map(|(what, says)| why.starts_with(what).then_some(says))
}

/// [`SENT_NOTHING`] as it is on this machine.
pub(crate) fn sent_nothing() -> &'static str {
    if is_let() { SENT_NOTHING_WHERE_IT_ACTS } else { SENT_NOTHING }
}

/// Whether anything of the screen may go to a model right now: lume-comp says which windows there are, none in sight is private, and the
/// screen is open.
pub(crate) async fn may_tell(comp: &LumeCompBackend, config: &DiveConfig) -> Result<(), String> {
    if is_for_tests() {
        return Ok(());
    }
    is_open(comp.socket_path()).await?;
    may_show(&comp.snapshot().await.map_err(|_| NOBODY_TOLD)?, config)
}

/// Whether the screen is open, asked before and after a picture: lume-comp says whether it is locked.
/// Without an answer there is no picture.
pub(crate) async fn is_open(socket: &Path) -> Result<(), String> {
    if is_for_tests() {
        return Ok(());
    }
    // The session last: lume-comp may take its time.
    DiveLeaseClient::is_open_at(socket).await.map_err(|err| format!("{MAY_BE_LOCKED}: {err}"))?;
    let seen = tokio::time::timeout(SEEN_IN, is_seen(socket)).await.unwrap_or_else(|_| Err("logind does not answer".into()));
    seen.map_err(|err| format!("{MAY_BE_LOCKED}: {err}"))
}

/// No answer about the session is waited for longer.
const SEEN_IN: Duration = Duration::from_secs(1);

/// What logind says of the session that the process of `lume-comp` is in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Session {
    /// Where logind has it.
    path: String,
    /// The same of the session that it takes for the one with the screen of the user.
    shown: String,
    active: bool,
    state: String,
    kind: String,
    locked: bool,
}

impl Session {
    /// Whether the screen shows it and nobody locked it. All of it has to be said, and the same by both: beside it a user may have an old
    /// one that closes, and one without a screen that is active too.
    fn is_in_sight(&self) -> Result<(), String> {
        let why = match self {
            _ if self.path != self.shown => "lume-comp is in another session than the one of the screen",
            _ if !self.active || self.state != "active" => "another terminal is in sight",
            _ if self.kind != "wayland" => "the session of lume-comp has no screen",
            _ if self.locked => "the session is locked",
            _ => return Ok(()),
        };
        Err(why.into())
    }
}

/// Whether the session of `lume-comp` is the one that the screen shows, and nobody locked it: on another terminal (Ctrl+Alt+F3) lume-comp
/// goes on and says nothing of that. logind knows, by the process that answers on the socket. In no session is a no.
async fn is_seen(socket: &Path) -> Result<(), String> {
    #[cfg(test)]
    if true {
        let _ = socket;
        return if AWAY.get() { Err("not the session in sight".into()) } else { Ok(()) };
    }
    const LOGIND: &str = "org.freedesktop.login1";
    crate::session::reach("logind")?;
    static BUS: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();
    let fails = |err: zbus::Error| err.to_string();
    let bus = BUS.get_or_try_init(zbus::Connection::system).await.map_err(fails)?;
    let manager = zbus::Proxy::new(bus, LOGIND, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await.map_err(fails)?;
    let peer = tokio::net::UnixStream::connect(socket).await.and_then(|comp| comp.peer_cred()).map_err(|err| err.to_string())?;
    let pid = peer.pid().and_then(|pid| u32::try_from(pid).ok()).ok_or("nobody knows the process of lume-comp")?;
    let path: OwnedObjectPath = manager.call("GetSessionByPID", &(pid,)).await.map_err(fails)?;
    let user: OwnedObjectPath = manager.call("GetUser", &(peer.uid(),)).await.map_err(fails)?;
    // Asked anew each time, and not as it was told last.
    let of = async |path: &OwnedObjectPath, what: &'static str| {
        let proxy = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(bus).destination(LOGIND)?.path(path.clone())?.interface(what)?;
        proxy.cache_properties(zbus::proxy::CacheProperties::No).build().await
    };
    let user = of(&user, "org.freedesktop.login1.User").await.map_err(fails)?;
    let session = of(&path, "org.freedesktop.login1.Session").await.map_err(fails)?;
    let (_, shown): (String, OwnedObjectPath) = user.get_property("Display").await.map_err(fails)?;
    let told = Session {
        path: path.to_string(),
        shown: shown.to_string(),
        active: session.get_property("Active").await.map_err(fails)?,
        state: session.get_property("State").await.map_err(fails)?,
        kind: session.get_property("Type").await.map_err(fails)?,
        locked: session.get_property("LockedHint").await.map_err(fails)?,
    };
    told.is_in_sight()
}

/// Whether the pictures that went out stay on this computer for a while.
pub(crate) fn keeps_pictures(config: &DiveConfig) -> bool {
    config.keep_pictures && is_for_tests()
}

/// Why the Dive does not come on with the AI that the settings ask for: the user reads the name of the one that gets what they send, and
/// no other may answer in its place.
pub(crate) fn other_ai(config: &DiveConfig) -> Option<&'static str> {
    (!is_for_tests() && config.engine.answering().1.is_some()).then_some("O Dive continua desligado: neste computador ele só usa o Claude, e as configurações pedem outra IA. Escolha Claude nelas.")
}

/// What of an event goes to the record on the disk outside of a machine of tests: numbers, yes and no, and why something failed, in the fixed
/// words of the Dive. No text of the user, of the AI or of the screen is any of these. A field that comes later is left out too.
pub(crate) fn recorded(fields: &Value) -> Value {
    fn of(key: &str, value: &Value) -> Option<Value> {
        match value {
            Value::Null | Value::Bool(_) | Value::Number(_) => Some(value.clone()),
            Value::String(text) => said(key, text).map(Value::from),
            Value::Array(all) => Some(all.iter().filter_map(|one| of(key, one)).collect::<Vec<_>>().into()),
            Value::Object(all) => Some(all.iter().filter_map(|(key, one)| Some((key.clone(), of(key, one)?))).collect::<serde_json::Map<_, _>>().into()),
        }
    }
    fn said(key: &str, text: &str) -> Option<String> {
        const CODES: [&str; 9] = ["op", "peer", "end", "outcome", "origin", "worker", "backend", "thinks", "version"];
        let is_code = text.len() <= 24 && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.- ".contains(&b));
        match key {
            "error" | "errors" | "why" => Some(crate::daemon::in_plain_words(text).into()),
            _ if CODES.contains(&key) && is_code => Some(text.into()),
            _ => None,
        }
    }
    of("", fields).unwrap_or_default()
}

/// A line for the journal of the system: outside of a machine of tests it says where in the program it is from, and not what it says, for that
/// may have words of the user, of the AI or of the screen in it.
pub(crate) fn logged(out: &mut impl io::Write, record: &log::Record<'_>) -> io::Result<()> {
    let (level, target) = (record.level(), record.target());
    if is_for_tests() {
        writeln!(out, "[{level} {target}] {}", record.args())
    } else {
        writeln!(out, "[{level} {target}] {}:{}", record.file().unwrap_or_default(), record.line().unwrap_or_default())
    }
}

/// The same for a panic, whose message may quote the text that it was about.
pub(crate) fn hush_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        if is_for_tests() {
            before(panic);
        } else if let Some(at) = panic.location() {
            eprintln!("lume-dived: a part of it broke off at {}:{}", at.file(), at.line());
        }
    }));
}

/// Asked right before the microphone opens.
pub(crate) fn may_hear() -> Result<(), String> {
    if is_for_tests() { Ok(()) } else { Err("refused: on this computer Lume Dive has no voice, and does not listen".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the session of lume-comp counts, and only with all of it in order.
    #[test]
    fn the_session_in_sight_is_the_one_of_lume_comp_open_and_with_a_screen() {
        let own = Session { path: "/s/20".into(), shown: "/s/20".into(), active: true, state: "active".into(), kind: "wayland".into(), locked: false };
        assert_eq!(own.is_in_sight(), Ok(()));
        for (name, other) in [
            ("an old one", Session { state: "closing".into(), ..own.clone() }),
            ("an old one that is not active", Session { state: "closing".into(), active: false, ..own.clone() }),
            ("one without a screen", Session { path: "/s/3".into(), shown: "/s/3".into(), kind: "unspecified".into(), ..own.clone() }),
            ("two that do not agree", Session { shown: "/s/7".into(), ..own.clone() }),
            ("the user has none with a screen", Session { shown: "/".into(), ..own.clone() }),
            ("another terminal", Session { active: false, state: "online".into(), ..own.clone() }),
            ("on a terminal", Session { kind: "tty".into(), ..own.clone() }),
            ("locked", Session { locked: true, ..own.clone() }),
        ] {
            assert!(other.is_in_sight().is_err(), "{name}");
        }
    }

    /// The mark goes and comes back, or could not be read once: what began by one rule does not go on by another.
    #[test]
    fn once_shut_it_stays_shut_until_the_next_start() {
        for (reads, last) in [(&[true, true][..], true), (&[true, false, true], false), (&[false, true], false)] {
            let was_shut = AtomicBool::new(false);
            assert_eq!(reads.iter().map(|now| stays(&was_shut, *now)).last(), Some(last), "{reads:?}");
        }
    }
}
