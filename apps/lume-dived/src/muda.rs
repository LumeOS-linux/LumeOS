// SPDX-License-Identifier: GPL-3.0-or-later
//! A browser that does not tell what is on its page. Nobody knows there where a letter, a key or a click ends, so nothing goes into that page, and
//! nobody is asked about it: a yes would say nothing. What the browser tells of itself works as ever, and so do its tabs, back and forward, and
//! the wheel.
//!
//! A page that just began says nothing of itself for a moment. It gets that long, and only then it is taken for one that does not.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_core::keys;
use lume_wm::{DiveInputOp, WmState, WmWindow};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::pergunta::{Act, acts_of, as_shortcuts, turns_with_a_key};
use crate::porta::Vai;
use crate::scene::SceneClient;
use crate::{actions, trace};

/// How long a page may take until it tells of itself.
const TELLS_IN: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 5000 });
const LOOKS_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 100 });
/// How long the browser may take to say what is under a click.
const READS_IN: Duration = Duration::from_millis(300);

/// For the model.
pub(crate) const MUTE: &str = "não foi feito: the browser does not tell the Dive what is on this page, so no text, key, click or drag goes into it, and no other way into it works. \
     Its address bar, its tabs, back, forward and the wheel do. If the task needs this page, tell the user so with say, and stop";
/// What the user reads when the model insists.
pub(crate) const SAYS_MUTE: &str = "Parei: o navegador não mostra ao Dive o que está nesta página. Nada foi escrito nem clicado nela. Feche e abra o navegador, e peça de novo.";

/// To call before anything else is asked about `vai`. It waits for a page that is still coming, and nothing goes out meanwhile.
pub(crate) async fn confere(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<(), String> {
    let beside = is_beside(shared, vai).await?;
    let st = &mut *shared.lock().await;
    if let Some(visto) = &mut st.visto {
        visto.is_beside(beside);
    }
    Ok(())
}

/// Whether `vai` is for the browser itself, where its page tells nothing.
async fn is_beside(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<bool, String> {
    let (Vai::Entrada { janela, .. } | Vai::Arrasto { janela, .. } | Vai::Texto { janela, .. }) = vai else { return Ok(false) };
    if !is_for_a_page(vai) {
        // Which page a tab is closed on nobody could tell.
        return Ok(!closes(vai));
    }
    let (client, wm, window, was_mute) = {
        let st = shared.lock().await;
        let Some(window) = st.wm_state.windows.iter().find(|w| w.id == *janela && actions::is_browser(&w.app_id)).cloned() else { return Ok(false) };
        // What the model wrote this for told of its page. If it is another one now that is found out where the two are compared.
        if st.visto.as_ref().filter(|visto| visto.turn() == st.turns).and_then(|visto| visto.cena()).is_some_and(|cena| cena.window_id == window.id && cena.has_page) {
            return Ok(false);
        }
        let was_mute = st.mudas.contains(&key(&window));
        (st.scene_client.clone(), st.wm_state.clone(), window, was_mute)
    };
    let began = Instant::now();
    let tells = loop {
        if client.tells_of_its_page(&window, &wm).await {
            break true;
        }
        if is_of_the_browser(shared, &client, vai, &window, &wm).await {
            return Ok(true);
        }
        // Once for each page: the next order does not wait again.
        if was_mute || began.elapsed() >= TELLS_IN {
            break false;
        }
        tokio::time::sleep(LOOKS_AGAIN).await;
    };
    if began.elapsed() >= LOOKS_AGAIN || !tells {
        trace::emit("page.mute", json!({ "tells": tells, "ms": began.elapsed().as_millis() as u64 }));
    }
    let mudas = &mut shared.lock().await.mudas;
    if tells {
        mudas.remove(&key(&window));
        return Ok(false);
    }
    mudas.insert(key(&window));
    Err(MUTE.into())
}

/// Another page in the same window has another title.
fn key(window: &WmWindow) -> (String, String) {
    (window.id.clone(), window.title.clone())
}

/// Whether `vai` does something in the page, unless what it goes to is of the browser itself.
fn is_for_a_page(vai: &Vai<'_>) -> bool {
    match vai {
        Vai::Texto { .. } | Vai::Arrasto { .. } => true,
        Vai::Entrada { ops, presas, .. } => !turns_with_a_key(ops, presas).is_empty() || acts_of(&as_shortcuts(ops, presas), presas.ponteiro).iter().any(|act| !matches!(act, Act::Keys(names) if is_a_way(names))),
        _ => false,
    }
}

/// Whether a shortcut in `vai` closes a tab.
fn closes(vai: &Vai<'_>) -> bool {
    let Vai::Entrada { ops, presas, .. } = vai else { return false };
    acts_of(&as_shortcuts(ops, presas), presas.ponteiro).iter().any(|act| matches!(act, Act::Keys(names) if names.iter().any(|name| ["w", "F4"].contains(name))))
}

/// Whether the browser takes this shortcut for itself: the bar for the address, its tabs, back and forward.
fn is_a_way(names: &[&str]) -> bool {
    let held = |is: fn(&str) -> bool| names.iter().any(|name| is(name));
    let plain: Vec<&str> = names.iter().copied().filter(|name| ![keys::is_ctrl, keys::is_shift, keys::is_alt, keys::is_super].iter().any(|is| is(name))).collect();
    match (held(keys::is_ctrl), held(keys::is_alt), held(keys::is_shift), &plain[..]) {
        _ if held(keys::is_super) => false,
        (true, false, false, [key]) => matches!(*key, "l" | "t" | "w" | "n" | "Tab" | "Page_Up" | "Page_Down" | "F4") || key.len() == 1 && key.chars().all(|digit| digit.is_ascii_digit() && digit != '0'),
        (true, false, true, [key]) => matches!(*key, "t" | "Tab"),
        (false, true, false, [key]) => matches!(*key, "Left" | "Right"),
        _ => false,
    }
}

/// Whether all that `vai` does goes to what the browser tells of itself: the keyboard is in a field of its own, or the pointer on a thing of its own.
async fn is_of_the_browser(shared: &Arc<Mutex<SharedState>>, client: &SceneClient, vai: &Vai<'_>, window: &WmWindow, wm: &WmState) -> bool {
    let (mut points, mut types) = (Vec::new(), false);
    match vai {
        Vai::Arrasto { pontos, .. } => points.extend(pontos.first().into_iter().chain(pontos.last()).copied()),
        Vai::Texto { .. } => types = true,
        Vai::Entrada { ops, presas, .. } => {
            if !turns_with_a_key(ops, presas).is_empty() {
                return false;
            }
            for act in acts_of(&as_shortcuts(ops, presas), presas.ponteiro) {
                match act {
                    Act::Press { at: Some(at), .. } => points.push(at),
                    Act::Press { at: None, .. } => return false,
                    Act::Keys(names) if is_a_way(&names) => {}
                    Act::Keys(_) | Act::Text(_) => types = true,
                }
            }
        }
        _ => return false,
    }
    if types && !client.olha(window, wm).await.is_some_and(|olhar| olhar.writes_beside_the_page()) {
        return false;
    }
    if points.is_empty() {
        return types;
    }
    let mut of_it = wm.clone();
    of_it.focused_window = Some(window.id.clone());
    of_it.windows.iter_mut().for_each(|w| w.focused = w.id == window.id);
    let Ok(cena) = tokio::time::timeout(READS_IN, actions::scene_of(shared, &of_it)).await else { return false };
    for (x, y) in points {
        let Some(there) = cena.elements_at(x, y).into_iter().next() else { return false };
        if cena.window_id != window.id || client.in_page(there).await {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::porta::Presas;

    #[test]
    fn only_what_goes_into_the_page_is_for_it() {
        let combo = |keys: &[&str]| vec![DiveInputOp::KeyCombo { keys: keys.iter().map(ToString::to_string).collect() }];
        let wheel = || DiveInputOp::PointerScroll { dx: 0.0, dy: 120.0 };
        let held = |keys: &[&str]| Presas { teclas: keys.iter().map(ToString::to_string).collect(), ..Presas::default() };
        for (ops, presas, is) in [
            (combo(&["ctrl", "l"]), held(&[]), false),
            (combo(&["ctrl", "t"]), held(&[]), false),
            (combo(&["ctrl", "shift", "Tab"]), held(&[]), false),
            (combo(&["ctrl", "2"]), held(&[]), false),
            (combo(&["alt", "Left"]), held(&[]), false),
            (combo(&["l"]), held(&["Control_L"]), false),
            (vec![wheel()], held(&[]), false),
            (vec![DiveInputOp::PointerMoveAbs { x: 1.0, y: 1.0 }], held(&[]), false),
            (vec![DiveInputOp::KeySym { keysym: "space".into(), pressed: false }], held(&[]), false),
            (combo(&["F5"]), held(&[]), true),
            (combo(&["ctrl", "r"]), held(&[]), true),
            (combo(&["ctrl", "a"]), held(&[]), true),
            (combo(&["ctrl", "v"]), held(&[]), true),
            (combo(&["Escape"]), held(&[]), true),
            (combo(&["Tab"]), held(&[]), true),
            (combo(&["Page_Down"]), held(&[]), true),
            (combo(&["Return"]), held(&[]), true),
            (vec![DiveInputOp::KeySym { keysym: "space".into(), pressed: true }], held(&[]), true),
            (vec![wheel()], held(&["Control_L"]), true),
            (vec![DiveInputOp::TypeText { text: "oi".into() }], held(&[]), true),
        ] {
            assert_eq!(is_for_a_page(&Vai::Entrada { ops: &ops, presas: &presas, janela: "1" }), is, "{ops:?} {:?}", presas.teclas);
        }
    }
}
