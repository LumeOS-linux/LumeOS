// SPDX-License-Identifier: GPL-3.0-or-later
//! Esc twice at each moment of a request, from when it is read up to where it stands in line for the controls. Whoever
//! wants the state gets it in turn, so a test that asks for it all along comes between every two uses the daemon makes
//! of it: also after a request was counted in `holders` and before its task began.

use super::*;

/// Who asks: a program outside, or the model of the turn under way.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Asks {
    Outside,
    Model,
}

struct Told {
    said: DaemonReply,
    /// How many inputs and window actions lume-comp was sent.
    went: usize,
    /// It stood in line for the controls when Esc came.
    in_line: bool,
    /// It was counted among those that take the controls when Esc came.
    counted: bool,
}

/// Esc twice comes at the turn `at` of the state, or when the request stands in line for the controls if that is
/// before. With `None` nobody presses it.
async fn esc_at(name: &str, asks: Asks, ask: &ClientRequest, at: Option<usize>) -> Told {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
    let shared = acting(&sock);
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let held = gate.lock().await;
    let ours = Arc::strong_count(&gate);

    let mut st = Arc::clone(&shared).lock_owned().await;
    st.outside_may_act = true;
    let (peer, turn) = match asks {
        Asks::Outside => (Peer::Other, None),
        Asks::Model => {
            st.turn_open = true;
            st.active_cancel = Some(watch::channel(false).0);
            st.turn_gen = st.halt.load(Ordering::Acquire);
            (Peer::Model, Some(st.turn_gen))
        }
    };
    let (client, server) = UnixStream::pair().unwrap();
    tokio::spawn(serve(server, Arc::clone(&shared), peer, turn));
    let (read, mut write) = client.into_split();
    let mut lines = BufReader::new(read).lines();
    send_line(&mut write, ask).await;

    let mut turns = 0;
    let (in_line, counted) = loop {
        // Whoever wants the state next is in line for it by the end of this.
        tokio::time::sleep(Duration::from_millis(2)).await;
        let in_line = Arc::strong_count(&gate) > ours;
        if in_line || at == Some(turns) {
            break (in_line, st.holders > 0);
        }
        turns += 1;
        assert!(turns < 4000, "it never stood in line");
        drop(st);
        st = Arc::clone(&shared).lock_owned().await;
    };
    if at.is_some() {
        on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, None);
        if counted {
            // The user lets programs act again before it is its turn, and it is of before all the same.
            st.shut_outside(false);
        }
    }
    drop(st);
    drop(held);
    let said = serde_json::from_str(&answer(&mut lines).await).unwrap();
    Told { said, went: carried_out(&seen).len(), in_line, counted }
}

#[tokio::test]
async fn wherever_esc_finds_a_request_nothing_of_it_goes_out() {
    let cases = [
        ("outside-key", Asks::Outside, a_key()),
        ("outside-window", Asks::Outside, focus_on("1")),
        ("model-key", Asks::Model, a_key()),
        ("model-window", Asks::Model, focus_on("1")),
    ];
    for (name, asks, ask) in cases {
        let free = esc_at(&format!("esc-never-{name}"), asks, &ask, None).await;
        assert!(free.said.ok && free.went == 1, "{name}: without Esc it is carried out: {:?}, {}", free.said, free.went);
        let mut on_the_way = 0;
        for at in 0.. {
            let told = esc_at(&format!("esc-{name}-{at}"), asks, &ask, Some(at)).await;
            assert_eq!(told.went, 0, "{name}, {at}: {:?}", told.said);
            assert!(!told.said.ok && told.said.error.is_some(), "{name}, {at}: {:?}", told.said);
            if told.in_line {
                break;
            }
            on_the_way += usize::from(told.counted);
        }
        assert!(on_the_way > 0, "{name}: Esc never came between the count and the line");
    }
}
