// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a yes of the user is a click of theirs. The window only knows that something pressed its button: a program, a tablet and a
//! mouse look the same there. `lume-comp` knows which it was, and is asked right as the yes comes.
//!
//! Only what lets the Dive do something goes by here. A no, a stop and turning it off count from wherever they come.

use std::io;
use std::path::Path;

use lume_dive_core::protocol::Spot;
use lume_wm::lume_comp::{LastPress, last_press_at};

/// The service that shows the window of the user, see `systemd/lume-dive.service`.
const SERVICE: &str = "/lume-dive.service";

/// Whether the last click on the window of `pid` is one of the user at this computer, on `at`, and not before `since`, which is
/// CLOCK_MONOTONIC in ms. To ask spends the click: it is good for one answer. `Err`: a word for why not, see `question::pt::not_counted`.
pub(crate) async fn by_the_user(comp: &Path, pid: Option<i32>, at: Option<Spot>, since: u64) -> Result<(), String> {
    let pid = pid.and_then(|pid| u32::try_from(pid).ok()).ok_or("another_window")?;
    // The same program opened by somebody else shows the question too.
    if !is_of_the_service(pid) {
        return Err("another_window".into());
    }
    match last_press_at(comp, pid).await {
        Ok(press) => counts(&press, at, since),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => Err("too_old".into()),
        Err(_) => Err("unknown".into()),
    }
}

fn counts(press: &LastPress, at: Option<Spot>, since: u64) -> Result<(), String> {
    if !press.counts {
        return Err(press.why.clone().unwrap_or_else(|| "unknown".into()));
    }
    let (Some(down), Some(up), Some(at)) = (press.pressed, press.released, at) else { return Err("unknown".into()) };
    if down.0 < since || up.0 < down.0 {
        return Err("early".into());
    }
    if [down, up].iter().all(|(_, x, y)| at.has((*x, *y))) { Ok(()) } else { Err("outside".into()) }
}

/// What systemd started for the window, by the group that the kernel has the process in. A process of the user may not choose that.
fn is_of_the_service(pid: u32) -> bool {
    #[cfg(test)]
    if let Some(is) = tests::OF_THE_SERVICE.get() {
        return is;
    }
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|groups| is_in_the_service(&groups))
}

fn is_in_the_service(groups: &str) -> bool {
    groups.lines().find_map(|line| line.strip_prefix("0::")).is_some_and(|group| group.ends_with(SERVICE))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    thread_local! {
        /// Whether the process that answers is of the service, instead of asking the kernel.
        pub(crate) static OF_THE_SERVICE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    const YES: Spot = Spot { x: 100.0, y: 50.0, width: 64.0, height: 32.0 };

    #[test]
    fn only_a_click_of_the_user_on_the_button_and_after_the_question_counts() {
        let good = json!({ "ok": true, "counts": true, "pressed": [1000, 110.0, 60.0], "released": [1080, 111.0, 60.0] });
        let of = |changes: serde_json::Value| {
            let mut press = good.clone();
            changes.as_object().unwrap().iter().for_each(|(key, value)| press[key] = value.clone());
            serde_json::from_value::<LastPress>(press).unwrap()
        };
        assert_eq!(counts(&of(json!({})), Some(YES), 1000), Ok(()));
        for (changes, since, why) in [
            (json!({ "counts": false, "why": "bluetooth" }), 0, "bluetooth"),
            (json!({ "counts": false, "why": "of_the_future" }), 0, "of_the_future"),
            (json!({ "counts": false }), 0, "unknown"),
            (json!({ "pressed": null }), 0, "unknown"),
            (json!({ "released": null }), 0, "unknown"),
            (json!({}), 1001, "early"),
            (json!({ "pressed": [1000, 99.0, 60.0] }), 0, "outside"),
            (json!({ "released": [1080, 110.0, 82.0] }), 0, "outside"),
        ] {
            assert_eq!(counts(&of(changes.clone()), Some(YES), since), Err(why.to_string()), "{changes} {since}");
        }
        assert_eq!(counts(&of(json!({})), None, 0), Err("unknown".into()), "a window that does not say where its button is");
    }

    #[test]
    fn only_the_window_that_systemd_opened_answers() {
        let own = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/lume-dive.service\n";
        assert!(is_in_the_service(own));
        for other in ["", "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-foot-1.scope\n", "0::/x/lume-dive.service/below\n", "0::/x/not-lume-dive.service\n", "1:name=systemd:/lume-dive.service\n"] {
            assert!(!is_in_the_service(other), "{other}");
        }
    }
}
