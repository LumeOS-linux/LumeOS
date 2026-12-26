// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Dive turns on in the session, and how the user gets it back (`a11y.rs`).

use std::os::unix::fs::PermissionsExt;

use lume_dive_core::protocol::Accessibility;

use super::*;
use crate::a11y::tests::{HANGS, NOW, READER, READS, STUCK};
use crate::a11y::{self, State};
use crate::scene::tests::{A11Y_ASKED, DESCRIBES, DESCRIBES_ASKED};

const ALL_OFF: State = State { enabled: false, setting: Some(false) };
const ALL_ON: State = State { enabled: true, setting: Some(true) };

fn session(now: State) {
    (NOW.set(Some(now)), READER.set(Some(false)), STUCK.set(false), A11Y_ASKED.set(0));
    (READS.set(0), HANGS.set(false));
}

/// A Dive that is off, with its settings in a folder of its own, and where the note would be.
fn off(name: &str) -> (Arc<Mutex<SharedState>>, PathBuf) {
    let (shared, file) = started_with(name, r#"{"enabled": false, "default_mode": "act"}"#);
    let note = a11y::note_beside(&file);
    (shared, note)
}

async fn turn(shared: &Arc<Mutex<SharedState>>, on: bool) {
    shared.lock().await.config.claude_bin.get_or_insert_with(|| FakeCli::mute("a11y-turns").bin);
    assert!(dispatch_request(ClientRequest::SetControl { on }, shared).await.ok);
    // what it does next, nobody waits for
    tokio::time::sleep(Duration::from_millis(150)).await;
}

async fn told(shared: &Arc<Mutex<SharedState>>) -> Option<Accessibility> {
    shared.lock().await.status.accessibility
}

fn noted(note: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(note).unwrap()).unwrap()
}

#[test]
fn the_dive_turns_it_on_and_off_it_offers_to_take_it_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::the_dive_turns_it_on_and_off_it_offers_to_take_it_back", the_dive_turns_it_on_and_off_it_offers_to_take_it_back_now);
}

async fn the_dive_turns_it_on_and_off_it_offers_to_take_it_back_now() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-round");
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
    assert_eq!(noted(&note), json!({ "enabled": false, "setting": false }));
    assert_eq!(fs::metadata(&note).unwrap().permissions().mode() & 0o777, 0o600);
    // with the Dive on nobody takes it back
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.error.as_deref(), NOW.get()), (Some(a11y::DIVE_IS_ON), Some(ALL_ON)));
    turn(&shared, false).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), Some(Accessibility::StillOn)), "an offer, and nothing by itself");
    assert!(dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await.ok);
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_OFF), None, false));
}

#[test]
fn what_was_on_before_is_left_alone_and_nothing_is_offered() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::what_was_on_before_is_left_alone_and_nothing_is_offered", what_was_on_before_is_left_alone_and_nothing_is_offered_now);
}

async fn what_was_on_before_is_left_alone_and_nothing_is_offered_now() {
    for (name, was) in [("on", ALL_ON), ("setting", State { enabled: false, ..ALL_ON }), ("session", State { enabled: true, ..ALL_OFF })] {
        session(was);
        let (shared, note) = off(&format!("a11y-was-{name}"));
        turn(&shared, true).await;
        assert!(NOW.get().unwrap().enabled, "{name}");
        assert_eq!(noted(&note), serde_json::to_value(was).unwrap(), "{name}: it was not the Dive");
        turn(&shared, false).await;
        assert_eq!(told(&shared).await, None, "{name}");
        // even when asked for it, there is nothing to take back
        let before = NOW.get();
        dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
        assert_eq!(NOW.get(), before, "{name}");
    }
}

#[test]
fn after_a_crash_it_still_knows_what_it_was_like() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::after_a_crash_it_still_knows_what_it_was_like", after_a_crash_it_still_knows_what_it_was_like_now);
}

async fn after_a_crash_it_still_knows_what_it_was_like_now() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-crash");
    turn(&shared, true).await;
    let file = note.with_file_name("dive.json");
    // dead with the Dive on, up again, and what is on now is its own
    let shared = restarted(&file);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("a11y-crash").bin);
    wake_soon(&shared).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(noted(&note)["enabled"], false, "the first note counts");
    turn(&shared, false).await;
    turn(&shared, true).await;
    assert_eq!((NOW.get(), noted(&note)["enabled"].clone()), (Some(ALL_ON), json!(false)), "a click does not take its own for what was there");
    // a computer that started again: the session comes up off, and the setting is still there
    NOW.set(Some(State { enabled: false, setting: Some(true) }));
    turn(&shared, false).await;
    assert_eq!(told(&shared).await, Some(Accessibility::SettingOn), "this session does not have it");
    // who writes dive.json anew takes nothing of it away
    fs::write(&file, r#"{"enabled": false}"#).unwrap();
    let shared = restarted(&file);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::SettingOn), "and at the next login it is offered again");
    assert!(dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await.ok);
    assert_eq!((NOW.get(), note.exists()), (Some(ALL_OFF), false));
}

#[test]
fn without_a_note_the_dive_works_and_the_user_is_told_what_is_lost() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::without_a_note_the_dive_works_and_the_user_is_told_what_is_lost", without_a_note_the_dive_works_and_the_user_is_told_what_is_lost_now);
}

async fn without_a_note_the_dive_works_and_the_user_is_told_what_is_lost_now() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-no-note");
    // the place of the file that it writes first is taken by a folder
    let tmp = note.with_extension("json.tmp");
    fs::create_dir_all(tmp.join("x")).unwrap();
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_ON), Some(Accessibility::NoWayBack), false));
    // off, it offers nothing: it does not know whose it is
    fs::remove_dir_all(&tmp).unwrap();
    turn(&shared, false).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
    turn(&shared, true).await;
    assert_eq!((told(&shared).await, noted(&note)["enabled"].clone()), (None, json!(true)), "and does not know its own any more");
    // turned off by hand, it begins anew
    turn(&shared, false).await;
    session(ALL_OFF);
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_ON), None, true));
    assert_eq!(noted(&note)["enabled"], false);
}

#[test]
fn a_screen_reader_keeps_it_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_screen_reader_keeps_it_on", a_screen_reader_keeps_it_on_now);
}

async fn a_screen_reader_keeps_it_on_now() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-reader");
    turn(&shared, true).await;
    READER.set(Some(true));
    turn(&shared, false).await;
    assert_eq!(told(&shared).await, None, "not offered");
    // it came on after the offer
    READER.set(Some(false));
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn));
    READER.set(Some(true));
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, NOW.get(), told(&shared).await), (false, Some(ALL_ON), Some(Accessibility::ReaderOn)), "the user reads why");
    // the settings do not say: it counts as if somebody needed it
    READER.set(None);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, NOW.get(), told(&shared).await), (false, Some(ALL_ON), Some(Accessibility::ReaderUnknown)));
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::ReaderUnknown), "and nothing is offered either");
    assert!(note.exists(), "and it may be offered another day");
}

#[test]
fn it_is_not_said_to_be_off_while_it_is_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::it_is_not_said_to_be_off_while_it_is_on", it_is_not_said_to_be_off_while_it_is_on_now);
}

async fn it_is_not_said_to_be_off_while_it_is_on_now() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-stuck");
    turn(&shared, true).await;
    turn(&shared, false).await;
    STUCK.set(true);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, note.exists()), (false, true));
    assert_eq!(told(&shared).await, Some(Accessibility::NotOff), "the user reads it, and may try again");
    // somebody else turned it off: nothing is left to offer
    session(ALL_OFF);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!((told(&shared).await, note.exists()), (None, false), "and what comes on from here on is not the Dive's");
    // the user turns it on for something else
    session(ALL_ON);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, None, "it is theirs");
}

/// The daemon as a session starts it: `run_daemon` turns it on and looks for an offer at the same moment.
async fn session_starts(name: &str, on: bool, note: Option<&str>) -> (Arc<Mutex<SharedState>>, PathBuf) {
    let text = if on { json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act" }) } else { json!({ "enabled": false }) };
    let file = started_with(name, "{}").1;
    fs::write(&file, text.to_string()).unwrap();
    let place = a11y::note_beside(&file);
    let _ = note.map(|note| fs::write(&place, note).unwrap());
    (READS.set(0), A11Y_ASKED.set(0));
    let shared = start_from(&file, || {}, |st| {
        st.settings_file = file.clone();
        st.comp = LumeCompBackend::with_socket(&fake_comp(name, "ok").0);
        st.config.claude_bin = Some(FakeCli::mute(name).bin);
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    (shared, place)
}

/// R-INSTALA, M1: Chrome asks once only, as it opens, and the settings of the desktop may take long to answer.
#[test]
fn at_a_login_it_is_turned_on_with_nothing_read_before() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::at_a_login_it_is_turned_on_with_nothing_read_before", at_a_login_it_is_turned_on_with_nothing_read_before_now);
}

async fn at_a_login_it_is_turned_on_with_nothing_read_before_now() {
    const OURS: &str = r#"{"enabled": false, "setting": false}"#;
    const THEIRS: &str = r#"{"enabled": false, "setting": true}"#;
    for (name, note) in [("ours", OURS), ("theirs", THEIRS)] {
        session(State { enabled: false, setting: Some(true) });
        // whoever reads it never ends, with the turn of the others in its hands
        HANGS.set(true);
        let (shared, _) = session_starts(&format!("a11y-login-{name}"), true, Some(note)).await;
        assert_eq!((NOW.get(), A11Y_ASKED.get(), READS.get()), (Some(ALL_ON), 1, 0), "{name}");
        assert_eq!(told(&shared).await, None, "{name}");
    }
    // with no note, or one that says nothing, it does not wait either: it says once that it cannot tell
    for (name, note) in [("none", None), ("garbage", Some("{"))] {
        session(State { enabled: false, setting: Some(true) });
        HANGS.set(true);
        let (shared, note) = session_starts(&format!("a11y-login-{name}"), true, note).await;
        assert_eq!((NOW.get(), A11Y_ASKED.get(), READS.get(), told(&shared).await), (Some(ALL_ON), 1, 0, Some(Accessibility::NoWayBack)), "{name}");
        // the next login says nothing, and off, it offers nothing
        let kept = fs::read_to_string(&note).unwrap();
        for on in [true, false] {
            session(ALL_ON);
            let (shared, _) = session_starts(&format!("a11y-login-{name}-{on}"), on, Some(&kept)).await;
            assert_eq!(told(&shared).await, None, "{name} {on}");
        }
    }
    // off, it only looks
    session(State { enabled: false, setting: Some(true) });
    let (shared, _) = session_starts("a11y-login-off", false, Some(OURS)).await;
    assert_eq!((A11Y_ASKED.get(), told(&shared).await), (0, Some(Accessibility::SettingOn)));
    // the user turned it off by hand and the Dive on again: it is written down anew
    session(ALL_OFF);
    let (shared, note) = off("a11y-by-hand");
    fs::write(&note, THEIRS).unwrap();
    turn(&shared, true).await;
    assert_eq!(noted(&note), json!({ "enabled": false, "setting": false }));
}

/// A note that says nothing, or a state that nobody could read: whose it is nobody knows, and the user is told.
#[test]
fn what_cannot_be_read_offers_nothing_and_is_not_kept_quiet() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::what_cannot_be_read_offers_nothing_and_is_not_kept_quiet", what_cannot_be_read_offers_nothing_and_is_not_kept_quiet_now);
}

async fn what_cannot_be_read_offers_nothing_and_is_not_kept_quiet_now() {
    for text in ["", "{", r#"{"enabled": "no"}"#, r#"{"enabled": false, "setting": null}"#] {
        session(ALL_ON);
        let (shared, note) = off("a11y-garbage");
        fs::write(&note, text).unwrap();
        turn(&shared, true).await;
        assert_eq!(told(&shared).await, Some(Accessibility::NoWayBack), "{text:?}");
        assert_eq!(noted(&note)["enabled"], true, "{text:?}: it is told once, and no later login reads anything first");
        turn(&shared, false).await;
        assert_eq!(told(&shared).await, None, "{text:?}");
        dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
        assert_eq!(NOW.get(), Some(ALL_ON), "{text:?}");
    }
    // it is off: what stands there does not matter
    session(ALL_OFF);
    let (shared, note) = off("a11y-garbage-off");
    fs::write(&note, "{").unwrap();
    turn(&shared, true).await;
    assert_eq!((told(&shared).await, noted(&note)["enabled"].clone()), (None, json!(false)));
}

/// The user sees that it goes off, and it has an end.
#[test]
fn giving_it_back_shows_that_it_works_and_does_not_take_for_ever() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::giving_it_back_shows_that_it_works_and_does_not_take_for_ever", giving_it_back_shows_that_it_works_and_does_not_take_for_ever_now);
}

async fn giving_it_back_shows_that_it_works_and_does_not_take_for_ever_now() {
    session(ALL_OFF);
    let (shared, _) = off("a11y-slow");
    turn(&shared, true).await;
    turn(&shared, false).await;
    HANGS.set(true);
    let began = Instant::now();
    let asks = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared);
    let looks = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        told(&shared).await
    };
    let (reply, meanwhile) = tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(asks, looks) }).await.expect("it has an end");
    assert_eq!((reply.ok, meanwhile, told(&shared).await), (false, Some(Accessibility::GoingOff), Some(Accessibility::NotOff)));
    assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    HANGS.set(false);
    // turned on meanwhile, it stays on
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
}

/// R-INSTALA, A-M1: the settings of the desktop fail or take too long. That is no "off".
#[test]
fn settings_that_do_not_answer_are_not_off() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::settings_that_do_not_answer_are_not_off", settings_that_do_not_answer_are_not_off_now);
}

async fn settings_that_do_not_answer_are_not_off_now() {
    const SILENT: State = State { enabled: false, setting: None };
    const OURS: &str = r#"{"enabled": false, "setting": false}"#;
    const THEIRS: &str = r#"{"enabled": false, "setting": true}"#;
    // the first click: whose it is nobody knows, so nothing is written down and the user is told
    session(SILENT);
    let (shared, note) = off("a11y-silent-first");
    turn(&shared, true).await;
    assert_eq!((A11Y_ASKED.get(), note.exists(), told(&shared).await), (1, false, Some(Accessibility::NoWayBack)));
    // a click over a note, whatever it says, leaves it as it is
    for (name, text) in [("ours", OURS), ("theirs", THEIRS)] {
        session(SILENT);
        let (shared, note) = off(&format!("a11y-silent-{name}"));
        fs::write(&note, text).unwrap();
        turn(&shared, true).await;
        assert_eq!((fs::read_to_string(&note).unwrap().as_str(), told(&shared).await), (text, None), "{name}");
    }
    // off, it neither removes the note nor offers anything
    session(SILENT);
    let (shared, note) = session_starts("a11y-silent-off", false, Some(OURS)).await;
    assert_eq!((note.exists(), told(&shared).await), (true, None));
    // and it is not said to be back
    shared.lock().await.status.accessibility = Some(Accessibility::StillOn);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, note.exists(), told(&shared).await), (false, true, Some(Accessibility::NotOff)));
    // a note of a Dive that took it for off
    session(ALL_ON);
    let (shared, _) = session_starts("a11y-silent-note", false, Some(r#"{"enabled": false, "setting": null}"#)).await;
    assert_eq!(told(&shared).await, None);
}

/// Gestor 8: a Chrome that opens with the session stays blind when it comes half a second before the Dive.
#[test]
fn accessibility_is_asked_for_before_the_daemon_does_anything_else() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::accessibility_is_asked_for_before_the_daemon_does_anything_else", accessibility_is_asked_for_before_the_daemon_does_anything_else_now);
}

async fn accessibility_is_asked_for_before_the_daemon_does_anything_else_now() {
    for on in [true, false] {
        session(ALL_OFF);
        let name = format!("a11y-first-{on}");
        let file = started_with(&name, "{}").1;
        fs::write(&file, json!({ "enabled": on, "enabled_for": SAFETY_VERSION, "default_mode": "act" }).to_string()).unwrap();
        let (looks, mut first) = (file.clone(), None);
        let shared = start_from(&file, || first = Some(a11y::tests::AT_ONCE.take()), |st| {
            st.settings_file = looks;
            st.comp = LumeCompBackend::with_socket(&fake_comp(&name, "ok").0);
            st.config.claude_bin = Some(FakeCli::mute(&name).bin);
        })
        .await;
        assert_eq!(first, Some(on), "asked for before the rest began, and only by a Dive that is on");
        tokio::time::sleep(Duration::from_millis(200)).await;
        let st = shared.lock().await;
        assert_eq!((A11Y_ASKED.get(), st.a11y_since.is_some(), st.a11y_asked.is_none()), (usize::from(on), on, true), "once, {on}");
    }
}

/// A bus that did not take the first word is asked again.
#[test]
fn a_first_word_that_failed_is_said_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_first_word_that_failed_is_said_again", a_first_word_that_failed_is_said_again_now);
}

async fn a_first_word_that_failed_is_said_again_now() {
    session(ALL_OFF);
    let (shared, _) = off("a11y-first-fails");
    let mut asked = a11y::Asked::new();
    asked.spawn(async { Err("no bus".into()) });
    shared.lock().await.a11y_asked = Some(asked);
    assert_eq!(a11y::light_up(&shared, false).await, Ok(None));
    assert_eq!((A11Y_ASKED.get(), NOW.get()), (1, Some(ALL_ON)));
}

/// A window of `app` in front, whose process began before or after accessibility was on, and what the screen says of it.
async fn browser(name: &str, app: &str, old: bool, says: impl Fn(&WmWindow) -> Scene) -> Arc<Mutex<SharedState>> {
    let now = alone("1", app, PLACE);
    let (sock, _) = fake_comp_showing(name, "ok", vec![Some(now.clone())]);
    let shared = acting(&sock);
    let began = crate::peer::began(now.windows[0].pid).unwrap();
    {
        let mut st = shared.lock().await;
        st.a11y_since = Some(if old { began + 1 } else { began });
        st.wm_state = now.clone();
    }
    DESCRIBES_ASKED.set(0);
    crate::actions::tests::describe_screen(Some(says(&now.windows[0])));
    shared
}

/// A request that looks, takes a while and ends, and what the user reads then.
async fn looks_and_ends(shared: &Arc<Mutex<SharedState>>) -> String {
    crate::actions::refresh_scene(shared, "test").await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let mut st = shared.lock().await;
    (st.turns, st.turn_open) = (st.turns + 1, true);
    st.turn_gen = st.halt.load(Ordering::Acquire);
    let turn = st.turns;
    end_turn(&mut st, turn, true, "Pronto.");
    st.status.last_message.clone().unwrap()
}

#[test]
fn a_browser_that_opened_before_the_dive_is_told_once_and_only_when_opening_it_again_helps() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_browser_that_opened_before_the_dive_is_told_once_and_only_when_opening_it_again_helps", a_browser_that_opened_before_the_dive_is_told_once_and_only_when_opening_it_again_helps_now);
}

async fn a_browser_that_opened_before_the_dive_is_told_once_and_only_when_opening_it_again_helps_now() {
    let no_tree = |w: &WmWindow| {
        let mut scene = Scene::empty(1, Some(w), "'x' exposes no accessibility tree");
        scene.no_tree = true;
        scene
    };
    const SAID: &str = "Pronto.\nO Chrome abriu antes de mim, e não consigo ler a página. Encerre-o por completo (menu do Chrome > Sair) e abra de novo.";
    DESCRIBES.set(Some(Some(false)));
    // it has no tree, or no app at all has one
    for (name, says) in [("own", &no_tree as &dyn Fn(&WmWindow) -> Scene), ("none", &Scene::of_no_app)] {
        let shared = browser(&format!("blind-{name}"), "google-chrome", true, says).await;
        assert_eq!(looks_and_ends(&shared).await, SAID, "{name}");
        assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name}: once");
        assert_eq!(DESCRIBES_ASKED.get(), 1, "{name}");
    }
    // an app of Electron, and one that is no browser: another reason, and nothing is asked
    for (name, app, old) in [("code", "code", true), ("vesktop", "vesktop", true), ("calc", "lume-calc", true)] {
        let shared = browser(&format!("blind-{name}"), app, old, no_tree).await;
        assert_eq!((looks_and_ends(&shared).await.as_str(), DESCRIBES_ASKED.get()), ("Pronto.", 0), "{name}");
    }
    // with a tree, or when the reading only took too long, it costs no question
    for note in ["", "accessibility query timed out"] {
        let shared = browser("blind-not", "google-chrome", true, |w| Scene::empty(1, Some(w), note)).await;
        assert_eq!((looks_and_ends(&shared).await.as_str(), DESCRIBES_ASKED.get()), ("Pronto.", 0), "{note}");
    }
    // the page was only arriving, or the bus did not say
    for says in [Some(true), None] {
        DESCRIBES.set(Some(says));
        let shared = browser("blind-arrives", "google-chrome", true, no_tree).await;
        assert_eq!((looks_and_ends(&shared).await.as_str(), DESCRIBES_ASKED.get()), ("Pronto.", 1), "{says:?}");
    }
    // a request that ended before that was known does not say it, and the next one does
    DESCRIBES.set(Some(Some(false)));
    let shared = browser("blind-quick", "google-chrome", true, no_tree).await;
    crate::actions::refresh_scene(&shared, "test").await;
    assert_eq!(a11y::tell_blind(&mut shared.lock().await.a11y_blind, Some("1")), None);
    assert_eq!(looks_and_ends(&shared).await, SAID);
    (DESCRIBES.set(None), crate::actions::tests::describe_screen(None));
}

/// How a browser was opened, with `with` after its name.
fn opened(exe: &str, with: &str) {
    let command = format!("{exe}\0{with}\0https://secret.example/?token=1\0");
    a11y::tests::OPENED.set(Some((Some(command.into_bytes()), Some(exe.into()))));
}

const CHROME: &str = "/opt/google/chrome/chrome";

/// The two ways in which a browser says nothing: without a tree, and with an empty one.
fn without_a_tree(w: &WmWindow) -> Scene {
    let mut scene = Scene::empty(1, Some(w), "'x' exposes no accessibility tree");
    scene.no_tree = true;
    scene
}

fn with_an_empty_one(w: &WmWindow) -> Scene {
    Scene::empty(1, Some(w), "tree has no interactive elements")
}

/// It opened after the Dive, and only its own command tells what is missing.
#[test]
fn a_browser_without_the_option_is_told_the_line_and_the_file() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_browser_without_the_option_is_told_the_line_and_the_file", a_browser_without_the_option_is_told_the_line_and_the_file_now);
}

async fn a_browser_without_the_option_is_told_the_line_and_the_file_now() {
    const SAID: &str = "Pronto.\nNão consigo ler as páginas do Chrome, porque ele abriu sem a opção que me mostra os botões. Acrescente a linha --force-renderer-accessibility=basic ao arquivo ~/.config/chrome-flags.conf. Depois encerre o Chrome por completo (menu do Chrome > Sair) e abra de novo.";
    DESCRIBES.set(Some(Some(false)));
    for (name, says) in [("none", without_a_tree as fn(&WmWindow) -> Scene), ("empty", with_an_empty_one)] {
        opened(CHROME, "--ozone-platform=wayland");
        let shared = browser(&format!("option-{name}"), "google-chrome", false, says).await;
        assert_eq!(looks_and_ends(&shared).await, SAID, "{name}");
        assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name}: once");
        // the other way of saying nothing is no news either
        for then in [with_an_empty_one, without_a_tree] {
            let window = shared.lock().await.wm_state.windows[0].clone();
            crate::actions::tests::describe_screen(Some(then(&window)));
            assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name}: from one to the other");
        }
        // but a click was refused for it
        a11y::refused(&shared, "1").await;
        assert_eq!(looks_and_ends(&shared).await, SAID, "{name}: refused");
        // with the option it is something else, and nothing is said of a cause
        for option in ["--force-renderer-accessibility", "--force-renderer-accessibility=basic", "--force-renderer-accessibility=complete"] {
            for old in [false, true] {
                opened(CHROME, option);
                let shared = browser(&format!("has-{name}"), "google-chrome", old, says).await;
                assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name} {option}");
                a11y::refused(&shared, "1").await;
                assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name} {option}: refused");
            }
        }
        // nobody can read how it was opened
        a11y::tests::OPENED.set(Some((None, Some(CHROME.into()))));
        let shared = browser(&format!("untold-{name}"), "google-chrome", false, says).await;
        assert_eq!(looks_and_ends(&shared).await, "Pronto.\nNão consigo ler a página do Chrome.", "{name}");
        // no file is made up
        opened("/usr/lib/opera/opera", "--x");
        let shared = browser(&format!("opera-{name}"), "opera", false, says).await;
        let said = looks_and_ends(&shared).await;
        assert!(said.ends_with("e não sei em que arquivo isso fica neste Opera.") && !said.contains(".conf") && !said.contains("secret"), "{said}");
    }
    (DESCRIBES.set(None), a11y::tests::OPENED.set(None), crate::actions::tests::describe_screen(None));
}

/// It has a page, or it is only slow: whoever reads that something is missing would look for it in vain.
#[test]
fn a_browser_that_says_anything_is_not_told_to_be_without_the_option() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_browser_that_says_anything_is_not_told_to_be_without_the_option", a_browser_that_says_anything_is_not_told_to_be_without_the_option_now);
}

async fn a_browser_that_says_anything_is_not_told_to_be_without_the_option_now() {
    DESCRIBES.set(Some(Some(false)));
    opened(CHROME, "--x");
    let drawing = |w: &WmWindow| {
        let mut scene = with_an_empty_one(w);
        scene.has_page = true;
        scene
    };
    let arrives = |w: &WmWindow| {
        let mut scene = with_an_empty_one(w);
        scene.loading = true;
        scene
    };
    let slow = |w: &WmWindow| Scene::empty(1, Some(w), "accessibility query timed out");
    for (name, says) in [("drawing", &drawing as &dyn Fn(&WmWindow) -> Scene), ("arrives", &arrives), ("slow", &slow)] {
        let shared = browser(&format!("says-{name}"), "google-chrome", false, says).await;
        assert_eq!(looks_and_ends(&shared).await, "Pronto.", "{name}");
        assert!(shared.lock().await.a11y_blind.is_empty(), "{name}");
    }
    // the page came while it was waited for
    let shared = browser("comes-late", "google-chrome", false, with_an_empty_one).await;
    crate::actions::refresh_scene(&shared, "test").await;
    let window = shared.lock().await.wm_state.windows[0].clone();
    crate::actions::tests::describe_screen(Some(drawing(&window)));
    a11y::refused(&shared, "1").await;
    assert!(shared.lock().await.a11y_blind.is_empty());
    (DESCRIBES.set(None), a11y::tests::OPENED.set(None), crate::actions::tests::describe_screen(None));
}

/// No click goes by a guess, whichever way it says nothing, nor from one to the other, and the user reads what is missing.
#[test]
fn a_click_by_a_guess_stays_in_where_the_browser_says_nothing() {
    crate::daemon::tests::stack::stays_within("daemon::tests::accessibility::a_click_by_a_guess_stays_in_where_the_browser_says_nothing", a_click_by_a_guess_stays_in_where_the_browser_says_nothing_now);
}

async fn a_click_by_a_guess_stays_in_where_the_browser_says_nothing_now() {
    DESCRIBES.set(Some(Some(false)));
    opened(CHROME, "--x");
    for (name, first, then) in [
        ("none", without_a_tree as fn(&WmWindow) -> Scene, without_a_tree as fn(&WmWindow) -> Scene), ("empty", with_an_empty_one, with_an_empty_one), ("turns", with_an_empty_one, without_a_tree),
    ] {
        let now = alone("1", "google-chrome", PLACE);
        let (sock, seen) = fake_comp_showing(&format!("guess-{name}"), "ok", vec![Some(now.clone())]);
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.a11y_since = crate::peer::began(now.windows[0].pid);
            st.wm_state = now.clone();
        }
        crate::actions::tests::describe_screen(Some(first(&now.windows[0])));
        crate::actions::refresh_scene(&shared, "test").await;
        crate::actions::tests::describe_screen(Some(then(&now.windows[0])));
        let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 5, "y": 5, "name": "Esportes" })], reason: None, coord_space: Some("global".into()) };
        let reply = dispatch_request(click, &shared).await;
        let pressed = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().unwrap().clone()).filter(|op| op["type"] != "pointer_move_abs").count();
        assert_eq!(pressed, 0, "{name}");
        assert!(format!("{reply:?}").contains("cannot see the buttons there"), "{name}: {reply:?}");
        let said = a11y::tell_blind(&mut shared.lock().await.a11y_blind, Some("1")).expect(name);
        assert!(said.contains("~/.config/chrome-flags.conf"), "{name}: {said}");
    }
    (DESCRIBES.set(None), a11y::tests::OPENED.set(None), crate::actions::tests::describe_screen(None));
}
