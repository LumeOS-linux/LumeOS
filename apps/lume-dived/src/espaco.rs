// SPDX-License-Identifier: GPL-3.0-or-later
//! Where a text with a space may go. A space presses the button that has the keyboard, and a box may come up under a text at any time. In a browser
//! the Dive takes the keyboard off that button before the key comes up, see `brake::off_the_button`. In any other app it cannot, and some press
//! on the way down already: so nothing with a space goes there, but for the few apps of the list, and that is known before the first letter.
//!
//! What is no window has one name here: the launcher, the menus of the bar, the switcher, where one letter closes a window. So letters go only to
//! the launcher, only when the Dive opened it for this request, and only while lume-comp says that it is there. Who has the keyboard it does not
//! say: a switcher that the user brings up over the launcher may get a part of the text before it is seen.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_core::config::Asks as When;
use lume_dive_core::keys;
use lume_wm::{DiveInputOp, WmState, WmWindow};
use tokio::sync::Mutex;

use crate::{actions, como_texto, cursor};
use crate::daemon::{SharedState, app_of_lumeos};
use crate::direct::SCREEN;
use crate::pergunta::{Act, acts_of, as_shortcuts, runs_commands};
use crate::porta::Vai;
use crate::scene::{SceneClient, Terminal};

/// The apps of LumeOS where no button takes a space. One that is measured comes in with its name, and one that fails goes out.
const APPS: &[&str] = &["lume-edit"];
/// The same for the launcher.
const LAUNCHER: bool = true;
/// And for a terminal. Where the user keeps the Dive out of them, as it is out of the box, that is told in its own words.
const TERMINALS: bool = false;
/// And for a window of a browser without a bar for the address, as one of an installed page: there is one place less for the keyboard to go.
const WITHOUT_A_BAR: bool = true;

/// The layer of the launcher, see `lume-launcher-ui`.
const NAMESPACE: &str = "lume_launcher_rs";
/// How long the launcher may take to come up.
const COMES_IN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 1000 });
/// How long lume-comp may take to say that it is there.
const TOLD_IN: Duration = Duration::from_millis(100);
/// How long a browser may take to tell of its page or its bar: one that is slow is none without them.
const BAR_IN: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });

const NO_SPACE: &str = "não foi feito: in this app a space may press a button that comes up under the text, so a text with a space does not go there, in whole or in parts, and no key space into a field. Nothing was typed. \
     If the same service has a page, open that in the browser with open. If not, tell the user so with say, and stop. The app:";
/// The same for a window of a browser that tells of no page: its own box, or one that was open before it could tell.
const NO_PAGE: &str = "não foi feito: this window of the browser tells the Dive of no page and of no address bar, so a text with a space does not go there, in whole or in parts, and no key space into a field. Nothing was typed. \
     In a box to open, save or print the user has to write the name. A browser that was open for long has to be closed and opened again. Tell the user so with say, and stop";
/// What the user reads when the model insists on that.
const SAYS_NO_PAGE: &str = "Não escrevi: esta janela do navegador não me mostra uma página. Se é a caixa de abrir, salvar ou imprimir, escreva você o nome. Se é uma página, feche o navegador por completo, abra-o e peça de novo.";
/// The same for a field that does not say where its caret is, see `cursor.rs`.
const NO_CARET: &str = "não foi feito: the field with the keyboard does not let the Dive read what stands before its caret, so a text with a space does not go there, in whole or in parts. Nothing was typed. \
     If it was no field that has the keyboard, click in one first. Otherwise tell the user so with say, and stop";
const SAYS_NO_CARET: &str = "Não escrevi: não consigo ler este campo, e um espaço podia apertar um botão sem eu ver. Escreva você neste campo.";
pub(crate) const NO_LAUNCHER: &str = "não foi feito: no letter goes to the bar, the switcher or a launcher that the Dive did not open for this task. Nothing was typed there. To open an app write open \"Name\", or press super+space first";
/// The shortcut closes one that is open, and a letter that was for it would go into the window behind it.
const NOT_THERE: &str = "não foi feito: the launcher that was to take this did not come up, or it is closed, and nothing was chosen in it. Nothing was typed. Look at the new picture. To open an app write open \"Name\". To write in the window that is there, click in its field first";
/// What the user reads when the model insists on that.
const SAYS_NOT_THERE: &str = "Parei: o lançador não está aberto, e não escrevi na janela de trás. Peça de novo, ou peça-me para abrir o programa pelo nome.";
/// What the user reads when the model insists.
const SAYS_NO_LAUNCHER: &str = "Parei: não escrevo na barra, na troca de janelas nem no lançador que não fui eu a abrir. Peça-me para abrir o programa pelo nome.";

/// What the user reads when the model insists on what was turned down for `why`.
pub(crate) fn says(why: &str) -> Option<String> {
    if why.contains(NO_LAUNCHER) {
        return Some(SAYS_NO_LAUNCHER.into());
    }
    if why.contains(NOT_THERE) {
        return Some(SAYS_NOT_THERE.into());
    }
    if why.contains(NO_PAGE) {
        return Some(SAYS_NO_PAGE.into());
    }
    if let Some(says) = como_texto::says(why) {
        return Some(says.into());
    }
    if why.contains(NO_CARET) {
        return Some(SAYS_NO_CARET.into());
    }
    let (_, app) = why.split_once(NO_SPACE)?;
    Some(format!("Não escrevi nada em {}: ali um espaço pode apertar um botão que abra a meio. Escrevo frases no navegador, no Editor e no lançador; se houver o mesmo serviço numa página, peça para abri-la no navegador.", app.trim()))
}

/// To call before anything is asked about `vai`: no yes makes it right.
pub(crate) async fn confere(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<(), String> {
    let (id, writes, has_space, is_a_key) = match vai {
        Vai::Texto { tudo, janela, .. } => (*janela, true, tudo.contains(' '), false),
        Vai::Entrada { ops, presas, janela } => {
            let acts = acts_of(&as_shortcuts(ops, presas), presas.ponteiro);
            let text = |act: &Act| if let Act::Text(text) = act { Some(text.contains(' ')) } else { None };
            // With nothing but Shift a key is a letter.
            let key = |act: &Act| if let Act::Keys(names) = act { letter(names) } else { None };
            let is_a_key = acts.iter().any(|act| key(act) == Some("space"));
            (*janela, acts.iter().any(|act| text(act).is_some() || key(act).is_some()), acts.iter().any(|act| text(act) == Some(true)) || is_a_key, is_a_key)
        }
        _ => return Ok(()),
    };
    if writes && id != SCREEN && closed_by_itself(shared).await {
        return Err(NOT_THERE.into());
    }
    if let Vai::Texto { tudo, .. } = vai
        && como_texto::is_on()
    {
        let (client, wm) = {
            let st = shared.lock().await;
            (st.scene_client.clone(), st.wm_state.clone())
        };
        if como_texto::takes_keys(&wm, id) {
            como_texto::may_break(&wm, id, None, tudo)?;
        } else {
            // It presses nothing there, so any program will do that takes a text. It is read again once it went out.
            let Some(window) = wm.windows.iter().find(|w| w.id == id) else { return Ok(()) };
            if !cursor::tells(&client, window, &wm).await {
                return Err(NO_CARET.into());
            }
            let olhar = if tudo.contains('\n') { client.olha(window, &wm).await } else { None };
            como_texto::may_break(&wm, id, olhar.as_ref(), tudo)?;
            // A page may have a terminal in it. One that does not say so counts as one.
            if como_texto::go_along(&wm, id, tudo) {
                let field = olhar.as_ref().and_then(|olhar| olhar.em_cena(window)).and_then(|cena| cena.elements.into_iter().next());
                let is_none = match &field {
                    Some(field) => client.terminal(field).await == Terminal::No,
                    None => false,
                };
                if !is_none {
                    return Err(como_texto::BREAKS_STAY_OUT.into());
                }
            }
            return Ok(());
        }
    }
    if !writes || !has_space && id != SCREEN {
        return Ok(());
    }
    if id == SCREEN {
        return if is_the_launcher(shared).await { Ok(()) } else { Err(NO_LAUNCHER.into()) };
    }
    let (client, wm, when) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.wm_state.clone(), st.asks_when())
    };
    let Some(window) = wm.windows.iter().find(|w| w.id == id) else { return Ok(()) };
    if takes(window) || runs_commands(window) && when == When::AlwaysNeverTerminal {
        return Ok(());
    }
    if actions::is_browser(&window.app_id) && browses(&client, window, &wm).await {
        // A key by itself is asked about as such.
        return if is_a_key || cursor::tells(&client, window, &wm).await { Ok(()) } else { Err(NO_CARET.into()) };
    }
    if is_a_key && client.olha(window, &wm).await.is_some_and(|olhar| olhar.campo().is_none()) {
        // It is told of no field, so this is a key like any other, and asked about as ever.
        return Ok(());
    }
    Err(if actions::is_browser(&window.app_id) { NO_PAGE.into() } else { format!("{NO_SPACE} «{}»", called(window)) })
}

/// The key that `names` write, alone or with Shift.
fn letter(names: &[&'static str]) -> Option<&'static str> {
    let mut plain = names.iter().copied().filter(|name| !keys::is_shift(name));
    let one = plain.next().filter(|_| plain.next().is_none())?;
    (one == "space" || one.len() == 1 || one.starts_with(|c: char| c.is_ascii_lowercase()) && one.chars().all(|c| c.is_ascii_lowercase())).then_some(one)
}

/// Whether a text with a space goes to `w` without a word.
pub(crate) fn takes(w: &WmWindow) -> bool {
    lumeos(w).is_some_and(|name| APPS.contains(&name)) || TERMINALS && runs_commands(w)
}

pub(crate) fn lumeos(w: &WmWindow) -> Option<&'static str> {
    #[cfg(test)]
    if let Some(name) = APPS.iter().chain(&["lume-edit", "lume-files", "lume-settings"]).copied().find(|name| w.app_id.strip_prefix("test:") == Some(*name)) {
        return Some(name);
    }
    app_of_lumeos(w)
}

/// As the user knows it. Never the title, which may be of what is open.
fn called(w: &WmWindow) -> String {
    let id = w.app_id.trim();
    let last = id.rsplit('.').next().filter(|last| !last.is_empty()).unwrap_or(id);
    if last.is_empty() { "este programa".into() } else { last.to_string() }
}

fn without_a_bar_takes() -> bool {
    #[cfg(test)]
    if let Some(takes) = tests::WITHOUT.get() {
        return takes;
    }
    WITHOUT_A_BAR
}

/// Whether this window of a browser tells right now of a page, or of a bar for the address. The box in which it asks for a file or prints has
/// neither: that one is of GTK, where a space presses a button as it goes down. That it did not tell yet is no proof.
async fn browses(client: &SceneClient, window: &WmWindow, wm: &WmState) -> bool {
    let began = Instant::now();
    while !(without_a_bar_takes() && client.tells_of_its_page(window, wm).await || client.has_a_bar(window, wm).await == Some(true)) {
        if began.elapsed() >= BAR_IN {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// The Dive pressed what opens the launcher. It may have closed one that was open, and that is asked about in [`is_the_launcher`].
pub(crate) fn opened(st: &mut SharedState, keys: &[String]) {
    if keys::combo(keys).is_some_and(|names| matches!(&names[..], [key, "space"] if keys::is_super(key))) {
        st.lancador = Some(st.turns);
        (st.lancador_vem, st.lancador_foi) = (true, false);
    }
}

/// To call right before `vai` goes out.
pub(crate) fn sai(st: &mut SharedState, vai: &Vai<'_>) {
    if let Vai::Entrada { ops, janela, .. } = vai {
        st.lancador_foi |= ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. })) || *janela == SCREEN && crate::escrito::envia(ops);
    }
}

/// Whether the launcher that the Dive opened for this request closed, and nothing was chosen in it: what lies behind may be a document of the user.
async fn closed_by_itself(shared: &Arc<Mutex<SharedState>>) -> bool {
    let may_be = {
        let st = shared.lock().await;
        st.lancador == Some(st.turns) && !st.lancador_foi
    };
    may_be && !is_the_launcher(shared).await
}

/// Whether what is written now is for the launcher, which the Dive opened for this request, and lume-comp says that it is there.
pub(crate) async fn is_the_launcher(shared: &Arc<Mutex<SharedState>>) -> bool {
    #[cfg(test)]
    let there = tests::LAYER.with_borrow(|layer| layer.as_ref().map(|layer| layer()));
    #[cfg(not(test))]
    let there: Option<bool> = None;
    // Most tests write to what is no window, and tell nothing of a launcher.
    #[cfg(test)]
    if there.is_none() {
        return true;
    }
    let is_ours = {
        let st = shared.lock().await;
        st.lancador == Some(st.turns)
    };
    LAUNCHER && is_ours && match there {
        Some(there) => there,
        None => tokio::time::timeout(TOLD_IN, lume_wm::lume_comp::layer_geometry(NAMESPACE)).await.is_ok_and(|told| told.is_ok()),
    }
}

/// The same before the first letter, where the window in front is not to be asked about instead. The first text after the shortcut is for the
/// launcher, and never for that window: it waits until it is there.
pub(crate) async fn goes_to_the_launcher(shared: &Arc<Mutex<SharedState>>) -> Result<bool, String> {
    let is_next = {
        let mut st = shared.lock().await;
        if st.lancador != Some(st.turns) {
            return Ok(false);
        }
        std::mem::take(&mut st.lancador_vem)
    };
    let began = Instant::now();
    loop {
        if is_the_launcher(shared).await {
            return Ok(true);
        }
        if !is_next {
            return Ok(false);
        }
        if began.elapsed() >= COMES_IN {
            return Err(NOT_THERE.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::confirm::tests::cards;
    use crate::daemon::tests::{inputs, window};
    use crate::direct::tests::{sent, turn_of, typed, writes};
    use crate::scene::tests::{BAR, OLHAR, PAGE_IN, campo, mostra};

    thread_local! {
        /// What stands for [`WITHOUT_A_BAR`].
        pub(crate) static WITHOUT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
        /// Whether the launcher is there.
        pub(crate) static LAYER: std::cell::RefCell<Option<Box<dyn Fn() -> bool>>> = const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn only_a_key_that_writes_is_a_letter() {
        for (names, is) in [(vec!["space"], Some("space")), (vec!["q"], Some("q")), (vec!["Shift_L", "q"], Some("q")), (vec!["comma"], Some("comma")), (vec!["Control_L", "q"], None), (vec!["Return"], None), (vec!["Tab"], None), (vec!["Super_L", "space"], None), (vec!["Left"], None), (vec!["F5"], None)] {
            assert_eq!(letter(&names), is, "{names:?}");
        }
    }

    /// Nothing of a text with a space goes to an app that nobody measured, and nobody is asked. What has none is asked about where the app does not
    /// say where the keyboard is, and all that writes nothing is as it was.
    #[tokio::test]
    async fn a_text_with_a_space_goes_only_where_no_button_takes_it() {
        const DONE: &str = "done \"Feito.\"\n";
        // What the model writes twice; whether the app says that a field has the keyboard; what is typed, how many questions come, and whether it ends
        // with why.
        for (name, app, reply, field, types, asks, ends) in [
            ("office", "libreoffice-writer", "type \"bom dia\"\n", false, "", 0, true),
            ("tells-its-field", "org.gnome.Notes", "type \"bom dia\"\n", true, "", 0, true),
            ("electron", "teams-for-linux", "type \"bom dia\"\n", true, "", 0, true),
            ("files", "test:lume-files", "type \"bom dia\"\n", false, "", 0, true),
            ("settings", "test:lume-settings", "type \"bom dia\"\n", false, "", 0, true),
            ("key", "org.gnome.Notes", "press space\n", true, "", 0, true),
            ("held", "org.gnome.Notes", "press shift+space\n", true, "", 0, true),
            ("editor", "test:lume-edit", "type \"bom dia\"\n", false, "bom dia", 0, false),
            ("browser", "firefox", "type \"bom dia\"\n", true, "bom dia", 0, false),
            // It was open before it could tell, or it is a box of its own.
            ("untold-browser", "google-chrome", "type \"bom dia\"\n", false, "", 0, true),
            ("word", "org.gnome.Notes", "type \"oi\"\n", true, "oi", 0, false),
            ("word-untold", "libreoffice-writer", "type \"oi\"\n", false, "", 1, false),
            ("click", "libreoffice-writer", "scroll 100 50 0 200\n", false, "", 0, false),
        ] {
            let name = format!("espaco-{name}");
            let is_untold = name.ends_with("untold-browser");
            if is_untold {
                PAGE_IN.set(Some("none"));
                BAR.set(Some(Box::new(|_| None)));
            }
            let second = [if ends { reply } else { DONE }];
            let (cli, mind) = writes(&name, &[&[reply], &second, &[DONE], &[DONE], &[DONE]], false);
            let (shared, seen, task) = turn_of(&name, "escreve bom dia", mind).await;
            let mut asked_for = {
                let mut st = shared.lock().await;
                st.config.asks = lume_dive_core::config::Asks::Always;
                st.wm_state = WmState { focused_window: Some("1".into()), windows: vec![window("1", app, (0, 0, 800, 600), true)], ..WmState::default() };
                cards(&st)
            };
            let mut there = crate::scene::Scene::empty(1, None, "");
            (there.window_id, there.app_id) = ("1".into(), app.into());
            let its = crate::scene::Element { states: campo().states | 1 << crate::scene::STATE_FOCUSED, page: (app == "firefox").then_some(1.0), ..campo() };
            if field {
                there.elements = vec![its.clone()];
            }
            actions::tests::describe_screen(Some(there));
            OLHAR.set(Some(Box::new(move |id| Some(mostra(id, None, field.then_some(&its), &[])))));
            let mut questions = 0;
            let mut ended = std::pin::pin!(crate::direto::tests::ends(&shared, task));
            let (_, _, said) = loop {
                tokio::select! {
                    ended = &mut ended => break ended,
                    Some((_, answer)) = asked_for.recv() => {
                        questions += 1;
                        tokio::time::sleep(crate::confirm::TOO_SOON + Duration::from_millis(20)).await;
                        answer.send(false).unwrap();
                    }
                }
            };
            (OLHAR.take(), BAR.take(), PAGE_IN.take());
            actions::tests::describe_screen(None);
            let heard = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            let text: String = sent(&seen).iter().filter_map(typed).collect();
            assert_eq!((text.as_str(), questions), (types, asks), "{name}: {heard}");
            assert_eq!((heard.contains("in this app a space may press a button"), heard.contains("tells the Dive of no page")), (ends && !is_untold, is_untold), "{name}: {heard}");
            assert!(!ends || inputs(&seen) == 0, "{name}");
            assert_eq!((said.starts_with("Não escrevi nada em «"), said == SAYS_NO_PAGE), (ends && !is_untold, is_untold), "{name}: {said}");
        }
    }

    /// A window of a browser that has no bar for the address: with the one line above it is as any other app. One that is slow to tell of its bar
    /// has one.
    #[tokio::test]
    async fn a_browser_without_a_bar_takes_a_space_as_long_as_that_is_said() {
        let (sock, _seen) = crate::daemon::tests::fake_comp("espaco-barra", "ok");
        let shared = crate::daemon::tests::acting(&sock);
        shared.lock().await.wm_state = WmState { focused_window: Some("1".into()), windows: vec![window("1", "chrome-teams.com__-Default", (0, 0, 800, 600), true)], ..WmState::default() };
        let free = crate::porta::Presas::default();
        let vai = Vai::Texto { tudo: "bom dia", presas: &free, janela: "1" };
        for (takes, bar_after, goes) in [(true, None, true), (false, None, false), (false, Some(0), true), (false, Some(120), true)] {
            WITHOUT.set(Some(takes));
            let began = Instant::now();
            BAR.set(Some(Box::new(move |_| Some(bar_after.is_some_and(|after| began.elapsed() >= Duration::from_millis(after))))));
            assert_eq!(confere(&shared, &vai).await.is_ok(), goes, "{takes} {bar_after:?}");
        }
        WITHOUT.set(None);
        BAR.set(None);
    }

    /// The window that has the keyboard counts, and not the program: the box in which a browser asks for a file takes no space, also with a page
    /// behind it. The one of LumeOS is a window of Files, whoever opens it.
    #[tokio::test]
    async fn a_box_of_a_browser_takes_no_space_and_its_pages_do() {
        let free = crate::porta::Presas::default();
        // Which window shows a page, and which one has a bar. "2" is a browser with both, behind the one that has the keyboard.
        for (name, app, page_in, bar_in, goes) in [
            ("page", "firefox", "1", "1", true),
            // One that says nothing: its bar takes letters, and what goes into the page is for `muda` to turn down.
            ("silent-page", "firefox", "none", "1", true),
            ("installed", "chrome-outlook.office.com__-Default", "1", "none", true),
            ("silent-installed", "chrome-web.whatsapp.com__-Default", "none", "none", false),
            ("box", "google-chrome", "2", "2", false),
            ("box-of-firefox", "firefox", "2", "2", false),
            ("box-of-lumeos", "org.lumeos.Files.Chooser", "2", "2", false),
        ] {
            let (sock, _seen) = crate::daemon::tests::fake_comp(&format!("espaco-caixa-{name}"), "ok");
            let shared = crate::daemon::tests::acting(&sock);
            let windows = vec![window("1", app, (100, 100, 400, 300), true), window("2", "google-chrome", (0, 0, 800, 600), false)];
            shared.lock().await.wm_state = WmState { focused_window: Some("1".into()), windows, ..WmState::default() };
            PAGE_IN.set(Some(page_in));
            BAR.set(Some(Box::new(move |id| Some(id == bar_in))));
            let text = |tudo| Vai::Texto { tudo, presas: &free, janela: "1" };
            let went = confere(&shared, &text("minha ata.pdf")).await;
            assert_eq!(went.is_ok(), goes, "{name}: {went:?}");
            let why = if actions::is_browser(app) { NO_PAGE } else { NO_SPACE };
            assert!(goes || went.is_err_and(|went| went.contains(why)), "{name}");
            assert_eq!(confere(&shared, &text("ata.pdf")).await, Ok(()), "{name}: without a space it is as ever");
        }
        PAGE_IN.set(None);
        BAR.set(None);
    }

    /// Out of the box no text goes to a terminal, and the user reads so. With that turned off a space does not go there either.
    #[tokio::test]
    async fn a_terminal_is_turned_down_in_its_own_words() {
        use lume_dive_core::config::Asks;
        let free = crate::porta::Presas::default();
        for (name, asks, tells) in [("kept-out", Asks::AlwaysNeverTerminal, false), ("let-in", Asks::Always, true)] {
            let (sock, seen) = crate::daemon::tests::fake_comp(&format!("espaco-terminal-{name}"), "ok");
            let shared = crate::daemon::tests::acting(&sock);
            {
                let mut st = shared.lock().await;
                st.config.asks = asks;
                st.wm_state = WmState { focused_window: Some("1".into()), windows: vec![window("1", "foot", (0, 0, 800, 600), true)], ..WmState::default() };
            }
            let why = crate::porta::passes(&shared, &Vai::Texto { tudo: "ls -la", presas: &free, janela: "1" }).await.unwrap_err();
            assert_eq!((why.contains(NO_SPACE), inputs(&seen)), (tells, 0), "{name}: {why}");
            assert!(tells || why == lume_dive_core::safety::TERMINALS_OFF, "{name}: {why}");
        }
    }

    /// Letters go to the launcher alone, when the Dive opened it for this request and as long as it is there.
    #[tokio::test]
    async fn letters_go_to_the_launcher_that_the_dive_opened_and_to_nothing_else_of_the_shell() {
        const DONE: &str = "done \"Feito.\"\n";
        const OPENS: &str = "press super+space\n";
        let mut wrong = Vec::new();
        // The replies, until how many inputs the launcher is there, what is typed, and what the user reads.
        for (name, replies, lasts, types, reads) in [
            ("ours", vec![OPENS, "type \"bom q\"\n"], usize::MAX, "bom q", None),
            ("of-the-user", vec!["type \"bom q\"\n", "type \"qm\"\n"], usize::MAX, "", Some(SAYS_NO_LAUNCHER)),
            ("a-letter", vec!["press q\n", "press m\n"], usize::MAX, "", Some(SAYS_NO_LAUNCHER)),
            // The window behind it takes any text, and gets none of this before the model clicks there.
            ("closed-by-it", vec![OPENS, "type \"qm\"\n", "type \"qm\"\n"], 0, "", Some(SAYS_NOT_THERE)),
            ("closed-letter", vec![OPENS, "type \"qm\"\n", "press q\n"], 0, "", Some(SAYS_NOT_THERE)),
            ("closed-click", vec![OPENS, "type \"qm\"\n", "click 100 50\n", "type \"qm\"\n"], 0, "qm", None),
            ("closes", vec![OPENS, "type \"bomq\"\n"], 2, "bo", None),
            // A window is in front, and the launcher takes a moment, or never comes.
            ("late", vec![OPENS, "type \"bom q\"\n"], usize::MAX, "bom q", None),
            ("never", vec![OPENS, "type \"bom q\"\n"], usize::MAX, "", None),
        ] {
            // Of a lume-comp that has more than windows.
            let name = format!("has-screen-lancador-{name}");
            let opens = replies[0] == OPENS;
            let next: Vec<[&str; 1]> = replies.into_iter().map(|one| [one]).collect();
            let replies: Vec<&[&str]> = next.iter().map(|one| &one[..]).chain([&[DONE][..], &[DONE], &[DONE]]).collect();
            let (cli, mind) = writes(&name, &replies, false);
            let (shared, seen, task) = turn_of(&name, "escreve", mind).await;
            let (is_late, never) = (name.ends_with("late"), name.ends_with("never"));
            // The shortcut goes to the window in front, as every key does. Where the user opened the launcher none is told of.
            shared.lock().await.wm_state = if opens { WmState { focused_window: Some("1".into()), windows: vec![window("1", "test:lume-edit", (0, 0, 800, 600), true)], ..WmState::default() } } else { WmState::default() };
            let (counts, first) = (Arc::clone(&seen), std::cell::Cell::new(None::<Instant>));
            LAYER.set(Some(Box::new(move || {
                let asked = first.get().unwrap_or_else(Instant::now);
                first.set(Some(asked));
                !never && (!is_late || asked.elapsed() >= Duration::from_millis(100)) && inputs(&counts) < lasts
            })));
            let (_, _, said) = crate::direto::tests::ends(&shared, task).await;
            LAYER.set(None);
            let heard = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            let text: String = sent(&seen).iter().filter_map(typed).collect();
            let to_a_window = seen.lock().unwrap().iter().any(|r| r["op"] == "dive_input" && r["target_window_id"] != SCREEN && r["ops"].to_string().contains("type_text"));
            if text != types || to_a_window != name.ends_with("click") || reads.is_some_and(|reads| said != reads) {
                wrong.push(format!("{name}: {text:?}, {to_a_window}: {said}: {heard}"));
            }
        }
        assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    }
}
