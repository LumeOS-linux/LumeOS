// SPDX-License-Identifier: GPL-3.0-or-later
//! The direct Dive sends nothing of a private window, and ends its request once one is in sight or the screen is locked, on every machine
//! and also on one of tests.

use super::*;
use crate::capture::{AFTER_SHOT, PICTURE};
use crate::direct::tests::{turn_of, writes};
use crate::model_cli::tests::FakeCli;
use crate::onde::{AWAY, SENT_NOTHING};
use crate::porta::{self, Presas, Vai};

const APPEARED: &str = "apareceu uma janela que eu nunca envio";

fn vault() -> WmWindow {
    WmWindow { title: "Cofre do banco".into(), ..window("9", "org.keepassxc.KeePassXC", (0, 0, 300, 300), false) }
}

fn shows(element: crate::scene::Element) -> Scene {
    let mut screen = Scene::empty(1, Some(&window("1", "firefox", (0, 0, 800, 600), true)), "");
    screen.elements = vec![crate::scene::Element { id: 1, ..element }];
    screen
}

/// What the model was told, all of it.
fn asked(cli: &FakeCli) -> String {
    fs::read_to_string(format!("{}.asked", cli.bin)).unwrap_or_default()
}

fn inputs_of(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").count()
}

/// Runs a request that presses a key and is done, after `before` had the state, and gives back what the user read, what the model got and
/// how many inputs went out.
async fn runs(name: &str, before: impl FnOnce(&mut SharedState)) -> (bool, String, String, usize) {
    let (cli, mind) = writes(name, &[&["press a\n"], &["done \"Pronto.\"\n"]], false);
    let (shared, seen, task) = turn_of(name, "aperta a tecla a", mind).await;
    // The turn waits for its first turn on this thread until something is waited for here.
    let mut events = {
        let mut st = shared.lock().await;
        before(&mut st);
        st.events_tx.subscribe()
    };
    let (ok, summary) = finished(&mut events).await;
    tokio::time::timeout(Duration::from_secs(20), task).await.expect("it ends").unwrap();
    AWAY.set(false);
    crate::actions::tests::describe_screen(None);
    (ok, summary, asked(&cli), inputs_of(&seen))
}

/// Without any the request goes its way: what holds back the others is what they show.
#[tokio::test]
async fn a_common_window_goes_to_the_model_and_a_private_one_away_is_not_told_of() {
    let (ok, summary, told, inputs) = runs("private-away", |st| {
        st.wm_state.workspaces = vec![lume_wm::WmWorkspace { id: 1, active: true, ..Default::default() }];
        st.wm_state.windows[0].title = "Loja de livros".into();
        st.wm_state.windows.push(WmWindow { workspace_id: 2, ..vault() });
        st.wm_state.windows.push(WmWindow { workspace_id: 2, title: "Diário da Ana".into(), ..window("8", "org.caderno.App", (0, 0, 300, 300), false) });
        st.config.blocked_app_ids.push("caderno".into());
    })
    .await;
    assert!(ok && inputs == 1, "{summary}");
    assert!(told.contains("Loja de livros"), "{told}");
    assert!(!told.contains("Cofre do banco") && !told.to_lowercase().contains("keepass"), "{told}");
    assert!(!told.contains("Ana") && !told.contains("caderno"), "{told}");
}

#[tokio::test]
async fn with_one_in_sight_or_a_locked_screen_nothing_goes_out() {
    type Before = fn(&mut SharedState);
    let cases: &[(&str, Before, &str)] = &[
        ("private-behind", |st| st.wm_state.windows.push(vault()), SENT_NOTHING),
        ("private-in-front", |st| st.wm_state.windows[0].app_id = "org.keepassxc.KeePassXC".into(), SENT_NOTHING),
        ("private-by-title", |st| st.wm_state.windows[0].title = "Bitwarden - Firefox".into(), SENT_NOTHING),
        // The ones that only this user keeps private. Behind another one nothing else holds it back.
        ("private-of-the-user-behind", |st| {
            st.wm_state.windows.push(window("8", "org.caderno.App", (0, 0, 300, 300), false));
            st.config.blocked_app_ids.push("caderno".into());
        }, SENT_NOTHING),
        ("private-of-the-user", |st| st.config.blocked_app_ids.push("firefox".into()), SENT_NOTHING),
        ("private-locked", |_| AWAY.set(true), "a tela está desbloqueada"),
        ("private-not-told", |st| st.wm_state = WmState::default(), "não disse quais janelas"),
    ];
    for (name, before, says) in cases {
        let (ok, summary, told, inputs) = runs(name, before).await;
        assert_eq!((told.as_str(), inputs), ("", 0), "{name}");
        assert!(!ok && summary.contains(says), "{name}: {summary}");
    }
}

/// The title of a browser may say nothing of the vault that is open in its side bar.
#[tokio::test]
async fn with_a_vault_in_a_tab_nothing_goes_out() {
    let tab = |name: &str| {
        let mut tab = crate::scene::tests::element(name, 10.0, 10.0, false);
        (tab.role, tab.states) = ("tab", 1 << 23);
        tab
    };
    crate::actions::tests::describe_screen(Some(shows(tab("Cofre do Bitwarden"))));
    let (ok, summary, told, inputs) = runs("private-tab", |_| {}).await;
    assert!(!ok && summary.contains("uma aba ou um painel"), "{summary}");
    assert_eq!((told.as_str(), inputs), ("", 0));
    crate::actions::tests::describe_screen(Some(shows(tab("Notícias"))));
    assert!(!runs("private-tab-common", |_| {}).await.2.is_empty(), "another tab does not hold it back");
}

/// Only a browser is waited for, and only one that says nothing in time holds the picture back.
#[tokio::test]
async fn a_browser_that_does_not_list_its_tabs_in_time_keeps_the_picture_from_the_model() {
    use crate::direct::tests::LISTS_AFTER;
    let tab = |name: &str| {
        let mut tab = crate::scene::tests::element(name, 10.0, 10.0, false);
        (tab.role, tab.states) = ("tab", 1 << 23);
        shows(tab)
    };
    for (name, app, after, lists, refused) in [
        ("private-quick", "firefox", 200, "Notícias", None),
        ("private-late", "firefox", 1000, "Notícias", None),
        ("private-late-vault", "firefox", 1000, "Cofre do Bitwarden", Some("uma aba ou um painel")),
        ("private-silent", "firefox", 60_000, "Notícias", Some("o navegador não respondeu")),
        ("private-silent-editor", "lume-edit", 60_000, "Notícias", None),
    ] {
        crate::actions::tests::describe_screen(Some(tab(lists)));
        LISTS_AFTER.set(Duration::from_millis(after));
        let (ok, summary, told, inputs) = runs(name, |st| st.wm_state.windows[0].app_id = app.into()).await;
        LISTS_AFTER.set(Duration::ZERO);
        match refused {
            Some(says) => assert!(!ok && summary.contains(says) && told.is_empty() && inputs == 0, "{name}: {summary}"),
            None => assert!(ok && !told.is_empty(), "{name}: {summary}"),
        }
    }
}

/// `scene.rs` gives up before the direct Dive does, with a list that is empty and says nothing of the tabs.
#[tokio::test]
async fn a_list_that_was_given_up_on_is_no_answer_of_a_browser() {
    for (name, app, goes) in [("private-gave-up", "firefox", false), ("private-gave-up-editor", "lume-edit", true)] {
        crate::actions::tests::describe_screen(Some(Scene::of_a_late_app(1, &window("1", app, (0, 0, 800, 600), true))));
        let (ok, summary, told, inputs) = runs(name, |st| st.wm_state.windows[0].app_id = app.into()).await;
        assert_eq!((ok, told.is_empty(), inputs > 0), (goes, !goes, goes), "{name}: {summary}");
        assert!(goes || summary.contains("o navegador não respondeu"), "{summary}");
    }
}

/// The keyboard went to another window after the picture, so the list is of that one, and nobody knows what the tabs of the picture are.
#[tokio::test]
async fn a_list_of_another_window_says_nothing_of_the_picture() {
    let of = |id: &str| Scene::empty(1, Some(&window(id, "lume-edit", (0, 0, 800, 600), true)), "");
    crate::actions::tests::describe_screen(Some(of("2")));
    let (ok, summary, told, inputs) = runs("private-other", |_| {}).await;
    assert!(!ok && summary.contains("a janela da frente mudou"), "{summary}");
    assert_eq!((told.as_str(), inputs), ("", 0));
    // Once only: with a new picture and its own list it goes on.
    let read = std::cell::Cell::new(0);
    crate::actions::tests::describe_app(move || {
        read.set(read.get() + 1);
        of(if read.get() == 1 { "2" } else { "1" })
    });
    let (ok, summary, told, _) = runs("private-other-once", |_| {}).await;
    assert!(ok && !told.is_empty(), "{summary}");
}

/// The tab was a common one when the request began, and the vault by the time of the picture. Its window says nothing of it.
#[tokio::test]
async fn a_tab_that_becomes_a_vault_before_the_picture_keeps_it_from_the_model() {
    let tab = |name: &str| {
        let mut tab = crate::scene::tests::element(name, 10.0, 10.0, false);
        (tab.role, tab.states) = ("tab", 1 << 23);
        shows(tab)
    };
    let (common, vault) = (tab("Notícias"), tab("Cofre do Bitwarden"));
    let (cli, mind) = writes("private-tab-during", &[&["press a\n"]], false);
    let (shared, seen, task) = turn_of("private-tab-during", "aperta a tecla a", mind).await;
    let mut events = shared.lock().await.events_tx.subscribe();
    crate::actions::tests::describe_screen(Some(common));
    AFTER_SHOT.set(Some(Box::new(move || crate::actions::tests::describe_screen(Some(vault)))));
    let (ok, summary) = finished(&mut events).await;
    let _ = tokio::time::timeout(Duration::from_secs(20), task).await.expect("it ends");
    crate::actions::tests::describe_screen(None);
    assert!(!ok && summary.contains("uma aba ou um painel"), "{summary}");
    assert_eq!((asked(&cli).as_str(), inputs_of(&seen)), ("", 0));
}

/// It came up while the picture was taken, or the screen was locked: the picture may have it.
#[tokio::test]
async fn one_that_comes_up_during_the_picture_keeps_it_from_the_model() {
    for (name, locks) in [("private-during", false), ("private-locked-during", true)] {
        let (cli, mind) = writes(name, &[&["press a\n"]], false);
        let (shared, seen, task) = turn_of(name, "aperta a tecla a", mind).await;
        let mut events = shared.lock().await.events_tx.subscribe();
        let held = Arc::clone(&shared);
        AFTER_SHOT.set(Some(Box::new(move || {
            if locks {
                AWAY.set(true);
            } else {
                held.try_lock().expect("nobody has it").wm_state.windows.push(vault());
            }
        })));
        let (ok, summary) = finished(&mut events).await;
        let _ = tokio::time::timeout(Duration::from_secs(20), task).await.expect("it ends");
        AWAY.set(false);
        assert!(!ok && summary.contains(if locks { "a tela foi bloqueada" } else { APPEARED }), "{name}: {summary}");
        assert_eq!((asked(&cli).as_str(), inputs_of(&seen)), ("", 0), "{name}");
    }
}

/// The question asks once more, but by then the window may be gone again. The picture that has it is not to be kept.
#[tokio::test]
async fn a_picture_that_one_came_up_in_is_not_given_out() {
    let (sock, _) = fake_comp("private-in-picture", "ok");
    let shared = acting(&sock);
    PICTURE.set(Some(blank()));
    assert!(crate::direct::picture(&shared, 1000).await.is_ok());
    let held = Arc::clone(&shared);
    AFTER_SHOT.set(Some(Box::new(move || held.try_lock().expect("nobody has it").wm_state.windows.push(vault()))));
    let taken = crate::direct::picture(&shared, 1000).await;
    assert!(taken.is_err_and(|why| why.contains(APPEARED)));
}

/// Asked right before it is written, each time: the picture is taken by then, and the process may have been waited for.
#[tokio::test]
async fn the_question_itself_is_held_back() {
    let (cli, mind) = writes("private-question", &[&["press a\n"]], false);
    let (shared, _, task) = turn_of("private-question", "aperta a tecla a", mind).await;
    task.abort();
    shared.lock().await.wm_state.windows.push(vault());
    let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
    let went = crate::direto::tests::asks_once(&shared, &config, "o que há na tela?").await;
    assert!(went.as_ref().is_err_and(|why| why.contains(APPEARED)), "{went:?}");
    assert_eq!(asked(&cli), "");
}

/// While the model thinks nobody looks at the screen but the one that waits beside it.
#[tokio::test]
async fn one_that_comes_up_while_the_model_thinks_ends_the_request() {
    let (cli, mind) = writes("private-thinks", &[&["press shift\n"]], true);
    let (shared, seen, task) = turn_of("private-thinks", "aperta a tecla a", mind).await;
    let mut events = shared.lock().await.events_tx.subscribe();
    // Until its one act is through, for the door asks too and would end the request.
    for _ in 0..1000 {
        if inputs_of(&seen) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!asked(&cli).is_empty() && inputs_of(&seen) > 0, "it was asked, and acted");
    tokio::time::sleep(Duration::from_millis(100)).await;
    shared.lock().await.wm_state.windows.push(vault());
    let since = Instant::now();
    let (ok, summary) = finished(&mut events).await;
    assert!(!ok && summary.contains(APPEARED) && since.elapsed() < Duration::from_secs(3), "{summary}, after {:?}", since.elapsed());
    tokio::time::timeout(Duration::from_secs(20), task).await.expect("it ends").unwrap();
    assert!(shared.lock().await.lease.is_none(), "with the lease all that it held goes");
    let went = inputs_of(&seen);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(inputs_of(&seen), went, "nothing more goes out");
}

/// The door asks too, for what comes between two looks. To let go passes always.
#[tokio::test]
async fn no_act_goes_out_beside_one_but_what_lets_go() {
    let (sock, _) = fake_comp("private-door", "ok");
    let shared = acting(&sock);
    assert!(porta::passes(&shared, &Vai::Brilho).await.is_ok());
    shared.lock().await.wm_state.windows.push(vault());
    let refused = porta::passes(&shared, &Vai::Brilho).await.err().expect("not beside a vault");
    assert!(refused.contains(APPEARED) && !refused.contains("Cofre") && !refused.to_lowercase().contains("keepass"), "{refused}");
    let (presas, up) = (Presas::default(), [DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed: false }]);
    assert!(porta::passes(&shared, &Vai::Entrada { ops: &up, presas: &presas, janela: "1" }).await.is_ok(), "what is held is let go");
}

/// Every picture of the direct Dive is from the one place that asks.
#[test]
fn there_is_one_place_that_takes_a_picture() {
    let of_the_direct = ["direct.rs", "direto.rs", "cena.rs", "lapis.rs", "quadro.rs", "trava.rs", "sistema.rs"];
    let found: Vec<(String, usize)> = crate::sources::code_in("src").iter().filter(|(name, _)| of_the_direct.contains(&name.as_str())).map(|(name, code)| (name.clone(), code.matches("capture_screen(").count())).filter(|(_, count)| *count > 0).collect();
    assert_eq!(found, [("direct.rs".to_string(), 1)]);
}
