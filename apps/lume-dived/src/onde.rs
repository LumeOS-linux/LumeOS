// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the Dive may do more than look. A machine that nobody let it act on is looked at and talked about, and nothing else, whatever
//! the window, the settings, a program or a model ask for. No setting opens it: `dive.json` says what the user would like, and not what
//! this machine allows.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::is_window_blocked;
use lume_wm::lume_comp::{DiveLeaseClient, LumeCompBackend, Serves};
use lume_wm::{DiveMode, WmState};

/// Why an act does not go out.
pub(crate) const ONLY_LOOKS: &str = "refused: on this computer Lume Dive only looks and talks, and nothing asked of it here changes that. \
     Tell the user what to do instead of doing it";
/// The same for the user, who asked for something to be done.
pub(crate) const ONLY_LOOKED: &str = "Neste computador o Dive só olha e conversa, então não fez nada na tela. Peça que ele explique como fazer.";
/// The same, when a private window was in sight.
pub(crate) const SENT_NOTHING: &str = "Há um gerenciador de senhas à vista, então não enviei nada: nem imagem, nem textos, nem títulos de janelas. Minimize-o e pergunte de novo.";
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
}

/// Whether `lock` lets it act. Only a test opens one and not the others, to see that one is enough.
pub(crate) fn lets(lock: Lock) -> bool {
    #[cfg(test)]
    return !SHUT.with_borrow(|shut| shut.contains(&lock));
    #[cfg(not(test))]
    {
        let _ = lock;
        acts_here()
    }
}

/// Whether the Dive may act on this machine: only a virtual machine marked for it, for now. Read anew each time, for the mark may be
/// gone, and what cannot be read is a no. After one no it stays so until the daemon starts again: what lume-comp must be able to do was
/// not asked for meanwhile, and a request that the Dive began by one rule does not go on by another.
pub(crate) fn acts_here() -> bool {
    #[cfg(test)]
    return SHUT.with_borrow(Vec::is_empty);
    #[cfg(not(test))]
    {
        static WAS_SHUT: AtomicBool = AtomicBool::new(false);
        stays(&WAS_SHUT, crate::direct::Allowed::here().is_some())
    }
}

/// Whether it may act `now`, and never was told that it may not.
fn stays(was_shut: &AtomicBool, now: bool) -> bool {
    if !now {
        was_shut.store(true, Ordering::Release);
    }
    now && !was_shut.load(Ordering::Acquire)
}

/// What `lume-comp` can do for the Dive. All that it needs is for acts: where it only looks, one of any age will do.
pub(crate) async fn serves(socket: &Path) -> io::Result<Serves> {
    match DiveLeaseClient::serves_at(socket).await? {
        Serves::TooOld if !acts_here() => Ok(Serves::Listens),
        serves => Ok(serves),
    }
}

/// Why the mode of now lets nothing out: `why`, or that there is no other mode here.
pub(crate) fn why_not(why: &'static str) -> &'static str {
    if acts_here() { why } else { ONLY_LOOKS }
}

/// What the Dive does here when the user would like `mode`.
pub(crate) fn mode(lock: Lock, mode: DiveMode) -> DiveMode {
    if lets(lock) { mode } else { DiveMode::Guide }
}

/// Whether the user still has to read what goes to the AI. In a machine marked for tests nobody is there to read it.
pub(crate) fn has_to_tell(config: &DiveConfig) -> bool {
    !config.is_told() && !acts_here()
}

/// Asked right before anything of the screen is put together for a model, be it the picture, a text or the title of a window: when one
/// may not go, none does. In a machine of tests what lies behind the window in
/// front does not count, and a private window in front is for `capture.rs` everywhere.
pub(crate) fn may_show(wm: &WmState, config: &DiveConfig) -> Result<(), String> {
    if has_to_tell(config) {
        return Err(NOT_TOLD.into());
    }
    if acts_here() {
        return Ok(());
    }
    if wm.windows.is_empty() && wm.outputs.is_empty() {
        return Err(NOBODY_TOLD.into());
    }
    // Whether another window covers it is not asked: a window may be translucent.
    let on_top: Vec<i32> = wm.workspaces.iter().filter(|desktop| desktop.active).map(|desktop| desktop.id).collect();
    let is_shown = |w: &&lume_wm::WmWindow| !w.minimized && (on_top.is_empty() || on_top.contains(&w.workspace_id));
    match wm.windows.iter().filter(is_shown).find(|w| is_window_blocked(&w.app_id, &w.title, config)) {
        Some(w) => Err(format!("{PRIVATE_IN_SIGHT}: '{}'. The user has to minimize it first", w.app_id)),
        None => Ok(()),
    }
}

/// The windows that a model may hear of: a private one that is away is not told of either. Where the Dive may act all of them are, for
/// it may have to leave one alone.
pub(crate) fn told_of(mut wm: WmState, config: &DiveConfig) -> WmState {
    if !acts_here() {
        wm.windows.retain(|w| !is_window_blocked(&w.app_id, &w.title, config));
    }
    wm
}

/// Whether anything of the screen may go to a model right now: lume-comp says which windows there are, none in sight is private, and the
/// screen is open.
pub(crate) async fn may_tell(comp: &LumeCompBackend, config: &DiveConfig) -> Result<(), String> {
    if acts_here() {
        return Ok(());
    }
    is_open(comp.socket_path()).await?;
    may_show(&comp.snapshot().await.map_err(|_| NOBODY_TOLD)?, config)
}

/// Whether the screen is open, asked before and after a picture: lume-comp answers nobody who asks for the controls while it is locked.
/// Without an answer there is no picture.
pub(crate) async fn is_open(socket: &Path) -> Result<(), String> {
    if acts_here() {
        return Ok(());
    }
    DiveLeaseClient::looks_at(socket).await.map_err(|err| format!("{MAY_BE_LOCKED}: {err}"))
}

/// Whether the pictures that went out stay on this computer for a while.
pub(crate) fn keeps_pictures(config: &DiveConfig) -> bool {
    config.keep_pictures && acts_here()
}

/// Why the Dive does not come on with the AI that the settings ask for: the user reads the name of the one that gets what they send, and
/// no other may answer in its place.
pub(crate) fn other_ai(config: &DiveConfig) -> Option<&'static str> {
    (!acts_here() && config.engine.answering().1.is_some()).then_some("O Dive continua desligado: neste computador ele só usa o Claude, e as configurações pedem outra IA. Escolha Claude nelas.")
}

/// Asked right before the microphone opens.
pub(crate) fn may_hear() -> Result<(), String> {
    if acts_here() { Ok(()) } else { Err("refused: on this computer Lume Dive has no voice, and does not listen".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mark goes and comes back, or could not be read once: what began by one rule does not go on by another.
    #[test]
    fn once_shut_it_stays_shut_until_the_next_start() {
        for (reads, last) in [(&[true, true][..], true), (&[true, false, true], false), (&[false, true], false)] {
            let was_shut = AtomicBool::new(false);
            assert_eq!(reads.iter().map(|now| stays(&was_shut, *now)).last(), Some(last), "{reads:?}");
        }
    }
}
