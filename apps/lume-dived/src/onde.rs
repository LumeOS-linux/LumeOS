// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the Dive may do more than look. A machine that nobody let it act on is looked at and talked about, and nothing else, whatever
//! the window, the settings, a program or a model ask for. No setting opens it: `dive.json` says what the user would like, and not what
//! this machine allows.

use std::io;
use std::path::Path;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::is_window_blocked;
use lume_wm::lume_comp::{DiveLeaseClient, Serves};
use lume_wm::{DiveMode, WmState};

/// Why an act does not go out.
pub(crate) const ONLY_LOOKS: &str = "refused: on this computer Lume Dive only looks and talks, and nothing asked of it here changes that. \
     Tell the user what to do instead of doing it";
/// The same for the user, who asked for something to be done.
pub(crate) const ONLY_LOOKED: &str = "Neste computador o Dive só olha e conversa, então não fez nada na tela. Peça que ele explique como fazer.";
/// The same for who asks to change it.
pub(crate) const NOT_HERE: &str = "Neste computador o Dive só olha e conversa: ele não pode clicar nem escrever.";
/// Why the Dive does not come on.
pub(crate) const TELL_FIRST: &str = "O Dive continua desligado: antes de ligar, leia na janela dele o que ele envia para a IA e clique em «Entendi, ligar».";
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
/// gone, and what cannot be read is a no. A mark that comes while the daemon runs counts from the next start on: what lume-comp must be
/// able to do was not asked for with this one.
pub(crate) fn acts_here() -> bool {
    #[cfg(test)]
    return SHUT.with_borrow(Vec::is_empty);
    #[cfg(not(test))]
    {
        static BEGAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let now = crate::direct::Allowed::here().is_some();
        *BEGAN.get_or_init(|| now) && now
    }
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

/// Asked right before a picture is taken, and again before it goes to a model. In a machine of tests what lies behind the window in
/// front does not count, and a private window in front is for `capture.rs` everywhere.
pub(crate) fn may_show(wm: &WmState, config: &DiveConfig) -> Result<(), String> {
    if has_to_tell(config) {
        return Err(NOT_TOLD.into());
    }
    if acts_here() {
        return Ok(());
    }
    // Whether another window covers it is not asked: a window may be translucent.
    let on_top: Vec<i32> = wm.workspaces.iter().filter(|desktop| desktop.active).map(|desktop| desktop.id).collect();
    let is_shown = |w: &&lume_wm::WmWindow| !w.minimized && (on_top.is_empty() || on_top.contains(&w.workspace_id));
    match wm.windows.iter().filter(is_shown).find(|w| is_window_blocked(&w.app_id, &w.title, config)) {
        Some(w) => Err(format!("capture blocked: the private window '{}' is on the screen. The user has to minimize it first", w.app_id)),
        None => Ok(()),
    }
}

/// Whether the screen is open, asked before and after a picture: lume-comp answers nobody who asks for the controls while it is locked.
/// Without an answer there is no picture.
pub(crate) async fn is_open(socket: &Path) -> Result<(), String> {
    if acts_here() {
        return Ok(());
    }
    DiveLeaseClient::serves_at(socket).await.map(|_| ()).map_err(|err| format!("no picture, for the screen may be locked: {err}"))
}

/// Asked right before the microphone opens.
pub(crate) fn may_hear() -> Result<(), String> {
    if acts_here() { Ok(()) } else { Err("refused: on this computer Lume Dive has no voice, and does not listen".into()) }
}
