// SPDX-License-Identifier: GPL-3.0-or-later
//! The user lets the Dive act on their computer, or takes that back, with a click in its window.
//!
//! To let it takes a click that `lume-comp` saw a mouse, a touchpad or a screen of this computer make on that very button (see `pressed.rs`),
//! while nothing runs: no act of the Dive can press it. To take it back takes nothing, and ends what runs.

use std::sync::Arc;

use lume_dive_core::let_act::TOLD_OF_ACTS;
use lume_dive_core::protocol::{DaemonEvent, DaemonReply, Spot};
use lume_dive_core::question::NOT_COUNTED;
use lume_wm::DiveMode;
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::{onde, pressed, trace};

const ANOTHER_TEXT: &str = "Nada mudou: o Dive foi atualizado e o texto agora é outro. Feche a janela dele, abra de novo e leia.";
const OFF: &str = "Nada mudou: ligue o Dive primeiro, e depois libere.";
const BUSY: &str = "Nada mudou: há um pedido em curso. Espere acabar, ou pare, e clique de novo.";
const UNREADABLE: &str = "Nada mudou: não consegui ler as configurações do Dive (dive.json).";
const NOT_ABLE: &str = "Nada mudou: o sistema em uso ainda não sabe fazer o que o Dive precisa para agir. Atualize o LumeOS, saia da sessão e entre de novo.";
const NOT_SAVED: &str = "Nada mudou: não consegui gravar isso nas configurações do Dive (dive.json).";
const BACK_NOT_SAVED: &str = "O Dive já não age, mas não consegui gravar isso (dive.json). Quando ele reiniciar pode voltar a agir: desligue-o, ou veja as permissões do arquivo.";

/// Why the user may not let it now, by all that a click cannot change.
fn may_not(st: &SharedState, told: u32) -> Option<&'static str> {
    match () {
        () if told != TOLD_OF_ACTS => Some(ANOTHER_TEXT),
        () if st.config.unreadable => Some(UNREADABLE),
        () if !st.config.enabled || onde::has_to_tell(&st.config) => Some(OFF),
        () if st.turn_open || st.confirm.is_open() => Some(BUSY),
        () => None,
    }
}

/// The process `pid` shows the button at `at`, which can be pressed since `since_ms`, and says that the user did.
pub(crate) async fn lets(shared: &Arc<Mutex<SharedState>>, pid: Option<i32>, told: u32, at: Option<Spot>, since_ms: u64) -> DaemonReply {
    let refused = |why: &str| {
        trace::emit("let_act.refused", json!({ "why": why }));
        DaemonReply::err(why)
    };
    let comp = {
        let st = shared.lock().await;
        if let Some(why) = may_not(&st, told) {
            return refused(why);
        }
        st.comp.socket_path().to_path_buf()
    };
    // Of the one that runs now, and not of what it said before.
    if onde::serves(&comp).await.is_err() || !onde::may_be_let() {
        return refused(NOT_ABLE);
    }
    if let Err(why) = pressed::by_the_user(&comp, pid, at, since_ms).await {
        return refused(&format!("{NOT_COUNTED}{why}"));
    }
    let mut st = shared.lock().await;
    // A request may have come while lume-comp was asked.
    if let Some(why) = may_not(&st, told) {
        return refused(why);
    }
    if onde::lets_act(&st.settings_file, true).is_err() {
        st.knows_where();
        st.broadcast_status();
        return refused(NOT_SAVED);
    }
    trace::emit("let_act", json!({ "on": true }));
    goes_on_as(&mut st, DiveMode::Act)
}

/// Works with the Dive off, with something running and without `lume-comp` too.
pub(crate) async fn takes_back(shared: &Arc<Mutex<SharedState>>) -> DaemonReply {
    let mut st = shared.lock().await;
    // First what runs: once it may not act nobody knows any more that it did.
    let enabled = st.config.enabled;
    st.allow(DiveMode::Guide, enabled);
    let saved = onde::lets_act(&st.settings_file, false);
    trace::emit("let_act", json!({ "on": false, "saved": saved.is_ok() }));
    let done = goes_on_as(&mut st, DiveMode::Guide);
    if saved.is_ok() { done } else { DaemonReply::err(BACK_NOT_SAVED) }
}

fn goes_on_as(st: &mut SharedState, mode: DiveMode) -> DaemonReply {
    let enabled = st.config.enabled;
    st.allow(mode, enabled);
    st.config.default_mode = mode;
    st.save_settings();
    st.broadcast_status();
    let _ = st.events_tx.send(DaemonEvent::ConfigUpdated { config: st.config.clone() });
    DaemonReply::ok_status(st.status.clone())
}
