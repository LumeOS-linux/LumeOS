// SPDX-License-Identifier: GPL-3.0-or-later
//! The yes of a question is a click of the user on its button, as lume-comp tells it. The window alone does not know who pressed.

use super::stop_button::wire;
use super::*;
use crate::pressed::tests::OF_THE_SERVICE;
use lume_dive_core::clock::now_ms;
use lume_dive_core::protocol::Spot;

const YES: Spot = Spot { x: 100.0, y: 50.0, width: 64.0, height: 32.0 };

fn a_click(ms: u64, at: (f64, f64)) -> Value {
    json!({ "ok": true, "counts": true, "pressed": [ms, at.0, at.1], "released": [ms, at.0, at.1] })
}

/// A model asks to close a window that may lose something, and the user answers over the socket with `go`. `presses` is what lume-comp saw by
/// then, one for each try. What the window was told of each, what came of the act, and how many windows closed.
async fn answers(name: &str, go: bool, presses: &[&dyn Fn(u64) -> Value]) -> (Vec<Result<(), String>>, Result<(), String>, usize) {
    let (sock, seen) = fake_comp(name, "ok");
    let shared = acting(&sock);
    shared.lock().await.wm_state.windows[0].title = "● Contas".into();
    let ours = sock.with_extension("dived");
    let _ = fs::remove_file(&ours);
    let listener = tokio::net::UnixListener::bind(&ours).unwrap();
    let (mut hud, seat) = {
        let st = shared.lock().await;
        (confirm::tests::cards(&st), st.confirm.seat(std::process::id() as i32))
    };
    let epoch = task_gen(&shared).await;
    let close = lume_wm::WmAction::CloseWindow { id: "1".into() };
    let user = async {
        let (question, last) = hud.recv().await.unwrap();
        tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
        let mut told = Vec::new();
        for press in presses {
            PRESSED.lock().unwrap().push((sock.clone(), press(now_ms())));
            let answer = ClientRequest::Answer { id: question.id, go, at: Some(YES) };
            let daemon = async {
                let (stream, _) = listener.accept().await.unwrap();
                let _ = serve(stream, Arc::clone(&shared), Peer::Hud, None).await;
            };
            // It ends with the connection of the window.
            let (said, ()) = tokio::join!(wire::says_yes(&ours, &answer), daemon);
            told.push(said);
            // While a yes does not count, the question stands and nothing goes out.
            if told.last().is_some_and(Result::is_err) {
                assert_eq!(in_task(epoch, Brake::admit(&shared, &Action::Lease)).await.unwrap_err(), ASKING, "{told:?}");
                assert!(!seen.lock().unwrap().iter().any(|r| r["op"] == "action"), "{told:?}");
            }
        }
        // Whoever got no yes until now says no, for the act to end.
        let _ = last.send(false);
        told
    };
    let (done, told) = tokio::join!(window_action(&shared, epoch, &close, false), user);
    drop(seat);
    let _ = fs::remove_file(&ours);
    let closed = seen.lock().unwrap().iter().filter(|r| r["op"] == "action").count();
    (told, done, closed)
}

#[test]
fn only_a_click_of_the_user_on_the_button_is_a_yes() {
    crate::daemon::tests::stack::stays_within("daemon::tests::yes_by_click::only_a_click_of_the_user_on_the_button_is_a_yes", only_a_click_of_the_user_on_the_button_is_a_yes_now);
}

async fn only_a_click_of_the_user_on_the_button_is_a_yes_now() {
    OF_THE_SERVICE.set(Some(true));
    let good: &dyn Fn(u64) -> Value = &|now| a_click(now, (120.0, 60.0));
    assert_eq!(answers("yes-good", true, &[good]).await, (vec![Ok(())], Ok(()), 1), "the witness");
    let not = |why: &str| Err(format!("{NOT_COUNTED}{why}"));
    let said_no = Err(confirm::SAID_NO.to_string());
    let bad: [(&str, &dyn Fn(u64) -> Value, &str); 7] = [
        ("program", &|_| json!({ "ok": true, "counts": false, "why": "program" }), "program"),
        ("bluetooth", &|_| json!({ "ok": true, "counts": false, "why": "bluetooth" }), "bluetooth"),
        ("before", &|now| a_click(now - 10_000, (120.0, 60.0)), "early"),
        ("beside", &|now| a_click(now, (20.0, 60.0)), "outside"),
        ("old-comp", &|_| json!({ "ok": false, "error": "invalid request: unknown variant `dive_last_press`" }), "too_old"),
        ("refuses", &|_| json!({ "ok": false, "error": "refused: x" }), "unknown"),
        ("garbled", &|_| json!("?"), "unknown"),
    ];
    for (name, press, why) in bad {
        assert_eq!(answers(&format!("yes-{name}"), true, &[press]).await, (vec![not(why)], said_no.clone(), 0), "{name}");
    }
    // It stands until a click counts, and that one is for this question alone: lume-comp has none left for the next.
    let program = bad[0].1;
    assert_eq!(answers("yes-again", true, &[program, good]).await, (vec![not("program"), Ok(())], Ok(()), 1));
    assert_eq!(answers("yes-spent", true, &[&|_| json!({ "ok": true, "counts": false, "why": "none" })]).await.0, vec![not("none")]);
    // The same program, opened by somebody else.
    OF_THE_SERVICE.set(Some(false));
    assert_eq!(answers("yes-other", true, &[good]).await, (vec![not("another_window")], said_no.clone(), 0));
    // A no counts from wherever it comes, and lume-comp is not asked.
    assert_eq!(answers("yes-no", false, &[program]).await, (vec![Ok(())], said_no, 0));
    OF_THE_SERVICE.set(None);
    PRESSED.lock().unwrap().retain(|(at, _)| !at.to_string_lossy().contains("yes-"));
}
