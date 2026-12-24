//! Giving a phone or tablet a key of its own over the cable, as `lumed` tells
//! it: where the exchange stands, and what the person is told. Two devices
//! agree on the key and show the same six digits; it is the person who compares
//! them.
//!
//! Not everything `lumed` says is known here, and an older one says nothing of
//! keys: what is not understood is never taken for a yes.

use std::time::Duration;

use serde_json::{Value, json};

/// How a device stands with this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Paired before there were keys: its commands go as they always did.
    Old,
    Keyed,
    /// It takes no command until its key comes.
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub standing: Standing,
    /// The device may have it already, and this computer has not finished.
    pub is_pending: bool,
}

/// `device`'s, in what `lumed` answers to `status`. `None` for one that seals
/// nothing yet: with a key there the device would take no command at all.
pub fn key(status: &Value, device: &str) -> Option<Key> {
    status.get("exec_seal").and_then(Value::as_u64).filter(|seal| *seal > 0)?;
    let key = status.get("keys")?.as_object()?.get(device);
    let standing = match key.and_then(|key| key.get("state")).and_then(Value::as_str) {
        Some("old") => Standing::Old,
        Some("keyed") => Standing::Keyed,
        _ => Standing::Closed,
    };
    Some(Key { standing, is_pending: key.is_some_and(|key| is(key, "pending")) })
}

/// What the row of a device says of its key, and the button that goes with it.
pub fn row(key: Key, kind: &str) -> (String, Option<&'static str>) {
    let (words, button) = match key {
        Key { is_pending: true, .. } => ("Connect the cable again to finish.", Some("Finish with Cable…")),
        Key { standing: Standing::Old, .. } => {
            ("Connect the cable once to finish securing this phone.", Some("Secure with Cable…"))
        }
        Key { standing: Standing::Closed, .. } => {
            ("Commands to this phone are off. Connect the cable to turn them on.", Some("Secure with Cable…"))
        }
        Key { standing: Standing::Keyed, .. } => ("Commands to this phone use a key only the two of you have.", None),
    };
    (if kind == "tablet" { words.replace("phone", "tablet") } else { words.into() }, button)
}

/// Why it did not go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    NoCable,
    /// More than one on a cable says to be this one.
    ManyDevices,
    /// The app there knows of no keys.
    OldApp,
    Locked,
    /// Another exchange goes on.
    Busy,
    Wait(Duration),
    Expired,
    Cancelled,
    /// It broke off while the key was kept: to try again finishes it.
    Unfinished,
    /// `lumed` is not there, or does not know what it was asked.
    NoLumed,
    /// Anything else: `why` is for the log. `unchanged` when it is sure that the device is as it was.
    Failed { why: String, unchanged: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// Nothing goes on.
    Idle,
    Starting,
    /// Are these the ones on the device?
    Compare { code: String, left: Duration },
    /// Said here to be the same; not there yet.
    WaitingDevice { code: String, left: Duration },
    Finishing,
    Done,
    /// Said on either screen; `closed` when the device said that it takes no more commands.
    Different { closed: bool },
    /// It has a key this computer did not make.
    UnknownKey,
    Stopped(Trouble),
}

impl Stage {
    /// Whether to ask again how it stands.
    pub fn goes_on(&self) -> bool {
        matches!(self, Stage::Starting | Stage::Compare { .. } | Stage::WaitingDevice { .. } | Stage::Finishing)
    }

    /// Whether leaving takes it back: once the key is being kept it is not left half done.
    pub fn is_cancelled_by_leaving(&self) -> bool {
        matches!(self, Stage::Starting | Stage::Compare { .. } | Stage::WaitingDevice { .. })
    }
}

/// What to ask `lumed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Start,
    Status,
    /// With the code that was on the screen: a late press says nothing of a newer one.
    Answer { code: String, same: bool },
    Cancel,
}

impl Ask {
    pub fn request(&self, device: &str) -> Value {
        match self {
            Ask::Start => json!({"cmd": "pair_start", "device": device}),
            Ask::Status => json!({"cmd": "pair_status", "device": device}),
            Ask::Answer { code, same } => json!({"cmd": "pair_answer", "device": device, "code": code, "same": same}),
            Ask::Cancel => json!({"cmd": "pair_cancel", "device": device}),
        }
    }
}

/// Asks `lumed`; it blocks. To start may take a while: a key of before is proved first.
pub fn ask(ask: &Ask, device: &str) -> Result<Value, String> {
    let patience = Duration::from_secs(if *ask == Ask::Start { 20 } else { 3 });
    crate::devices::lumed_rpc(&ask.request(device), patience)
}

/// Takes it back, and waits for no answer: for a window that goes away.
pub fn cancel_and_go(device: &str) {
    crate::devices::lumed_tell(&Ask::Cancel.request(device));
}

/// Where it stands after `pair_start` was answered: `None` is to be asked for ([`Ask::Status`]).
pub fn started(answer: &Value) -> Option<Stage> {
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let seconds = answer.get("data").and_then(|data| data.get("seconds")).and_then(Value::as_u64);
    Some(match answer.get("code").and_then(Value::as_str) {
        Some("no_cable") => Stage::Stopped(Trouble::NoCable),
        Some("many_devices") => Stage::Stopped(Trouble::ManyDevices),
        Some("old_app") => Stage::Stopped(Trouble::OldApp),
        Some("locked") => Stage::Stopped(Trouble::Locked),
        Some("busy") => Stage::Stopped(Trouble::Busy),
        Some("wait") => Stage::Stopped(Trouble::Wait(Duration::from_secs(seconds.unwrap_or(5)))),
        // This computer's, and proved: one that is not is a phase of its own.
        Some("already_has_key") => Stage::Done,
        Some(_) => Stage::Stopped(failed(answer)),
        // One from before there were keys does not read it.
        None => Stage::Stopped(Trouble::NoLumed),
    })
}

/// Where it stands, in what `pair_status` answered.
pub fn stage(answer: &Value) -> Stage {
    if answer.get("ok").and_then(Value::as_bool) != Some(true) {
        return Stage::Stopped(Trouble::NoLumed);
    }
    let Some(data) = answer.get("data") else { return Stage::Stopped(Trouble::NoLumed) };
    let left = Duration::from_secs(data.get("seconds_left").and_then(Value::as_u64).unwrap_or(0));
    let phase = data.get("phase").and_then(Value::as_str).unwrap_or_default();
    let code = data.get("code").and_then(Value::as_str).filter(|code| is_code(code)).map(str::to_string);
    match (phase, code) {
        ("idle", _) => Stage::Idle,
        ("starting", _) => Stage::Starting,
        ("compare", Some(code)) => Stage::Compare { code, left },
        ("waiting_phone", Some(code)) => Stage::WaitingDevice { code, left },
        ("finishing", _) => Stage::Finishing,
        ("done", _) => Stage::Done,
        ("different", _) => Stage::Different { closed: is(data, "phone_closed") },
        ("unknown_key", _) => Stage::UnknownKey,
        ("cancelled", _) => Stage::Stopped(Trouble::Cancelled),
        ("expired", _) => Stage::Stopped(Trouble::Expired),
        ("unfinished", _) => Stage::Stopped(Trouble::Unfinished),
        ("failed", _) => Stage::Stopped(failed(data)),
        (other, _) => Stage::Stopped(Trouble::Failed { why: format!("phase {other:?}"), unchanged: false }),
    }
}

fn failed(said: &Value) -> Trouble {
    let why = said.get("error").and_then(Value::as_str).unwrap_or("no reason given").to_string();
    Trouble::Failed { why, unchanged: is(said, "unchanged") }
}

/// Only when it is said.
fn is(said: &Value, what: &str) -> bool {
    said.get(what).and_then(Value::as_bool) == Some(true)
}

fn is_code(code: &str) -> bool {
    code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())
}

/// The code as it is read aloud: two groups of three.
pub fn grouped(code: &str) -> String {
    match code.split_at_checked(3) {
        Some((a, b)) if !b.is_empty() => format!("{a} {b}"),
        _ => code.to_string(),
    }
}

/// What a sheet of `kind` ("phone" or "tablet") says: its title, and what to do.
pub fn words(stage: &Stage, kind: &str) -> (String, String) {
    let one = if kind == "tablet" { "tablet" } else { "phone" };
    let named = if kind == "tablet" { "Tablet" } else { "Phone" };
    let see = || "Connect the cable again to see how the phone was left.".to_string();
    let not = || format!("The {named} Was Not Secured");
    let (title, text): (String, String) = match stage {
        Stage::Idle => (format!("Secure Your {named}"), "Connect it by cable and unlock it.".into()),
        Stage::Starting => (format!("Secure Your {named}"), "Talking to the phone…".into()),
        Stage::Compare { .. } => {
            ("Are the Codes the Same?".into(), "Look at your phone. Both screens must show this code.".into())
        }
        Stage::WaitingDevice { .. } => (format!("Now Confirm on Your {named}"), String::new()),
        Stage::Finishing => ("Finishing…".into(), "Keep the cable connected.".into()),
        Stage::Done => (format!("{named} Secured"), "You can unplug the cable.".into()),
        Stage::Different { closed: true } => (
            "The Codes Are Different".into(),
            "Nothing was accepted. Commands to this phone are off until you try again with the cable.".into(),
        ),
        Stage::Different { closed: false } => (not(), see()),
        Stage::UnknownKey => (
            format!("This {named} Already Has a Key"),
            "This phone already has a key this computer did not make. It may belong to another computer, or someone \
             may have broken in through the relay. Replace it only if you know why it is there. If you do not, change \
             the pairing token first."
                .into(),
        ),
        Stage::Stopped(Trouble::Unfinished) => (
            "Almost Done".into(),
            "The phone may already have the key, but this computer has not finished. Keep the cable connected and try again.".into(),
        ),
        Stage::Stopped(why) => {
            let why = match why {
                Trouble::NoCable => "No phone is connected by cable.".into(),
                Trouble::ManyDevices => "Two phones are connected. Leave only one.".into(),
                Trouble::OldApp => "Update Lume Connect on the phone first.".into(),
                Trouble::Locked => "Unlock the phone and try again.".into(),
                Trouble::Busy => "Finish on the phone first.".into(),
                Trouble::Wait(time) if time.as_secs() > 90 => {
                    format!("Try again in {} minutes.", time.as_secs().div_ceil(60))
                }
                Trouble::Wait(time) => match time.as_secs() {
                    0 => "Try again now.".into(),
                    1 => "Try again in 1 second.".into(),
                    n => format!("Try again in {n} seconds."),
                },
                Trouble::Expired => "Time ran out. Nothing changed.".into(),
                Trouble::Cancelled => "It was cancelled on the phone. Nothing changed.".into(),
                Trouble::NoLumed => "Lume Connect didn't answer.".into(),
                Trouble::Failed { unchanged: true, .. } => "Something went wrong. Nothing changed.".into(),
                Trouble::Failed { unchanged: false, .. } | Trouble::Unfinished => see(),
            };
            (not(), why)
        }
    };
    (title, if one == "phone" { text } else { text.replace("phone", one) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(data: Value) -> Stage {
        stage(&json!({"ok": true, "data": data}))
    }

    #[test]
    fn a_device_stands_as_lumed_says_and_closed_when_it_says_what_is_not_known() {
        let status = json!({"exec_seal": 1, "keys": {
            "s22": {"state": "keyed", "pending": false}, "tab": {"state": "old", "pending": true}, "moto": {"state": "new thing"},
        }});
        let of = |id| key(&status, id).map(|key| (key.standing, key.is_pending));
        assert_eq!(of("s22"), Some((Standing::Keyed, false)));
        assert_eq!(of("tab"), Some((Standing::Old, true)));
        assert_eq!(of("moto"), Some((Standing::Closed, false)));
        assert_eq!(of("nobody"), Some((Standing::Closed, false)));
        assert_eq!(key(&json!({"exec_seal": 1, "online": []}), "s22"), None);
        let old = json!({"keys": {"s22": {"state": "old", "pending": false}}});
        assert_eq!(key(&old, "s22"), None, "it seals nothing");
        // One that takes commands and one that takes none are not told the same.
        let said = |standing, is_pending| row(Key { standing, is_pending }, "tablet");
        assert!(said(Standing::Closed, false).0.contains("tablet are off"));
        assert!(!said(Standing::Old, false).0.contains("off"));
        assert_eq!(said(Standing::Old, true).1, Some("Finish with Cable…"));
        assert_eq!(said(Standing::Keyed, false).1, None);
    }

    #[test]
    fn only_a_whole_code_is_compared() {
        let code = |code: Value| at(json!({"phase": "compare", "code": code, "seconds_left": 102}));
        let left = Duration::from_secs(102);
        assert_eq!(code(json!("012345")), Stage::Compare { code: "012345".into(), left });
        for bad in [json!(null), json!(12345), json!("12345"), json!("1234567"), json!("12a456"), json!("")] {
            let stage = code(bad.clone());
            assert!(matches!(stage, Stage::Stopped(Trouble::Failed { .. })), "{bad}: {stage:?}");
        }
        assert_eq!((grouped("012345"), grouped("")), ("012 345".into(), String::new()));
    }

    #[test]
    fn every_phase_is_known_and_a_new_one_is_no_success() {
        for (phase, stage) in [
            ("idle", Stage::Idle),
            ("starting", Stage::Starting),
            ("finishing", Stage::Finishing),
            ("done", Stage::Done),
            ("different", Stage::Different { closed: false }),
            ("unknown_key", Stage::UnknownKey),
            ("cancelled", Stage::Stopped(Trouble::Cancelled)),
            ("expired", Stage::Stopped(Trouble::Expired)),
            ("unfinished", Stage::Stopped(Trouble::Unfinished)),
        ] {
            assert_eq!(at(json!({"phase": phase})), stage);
        }
        for odd in [json!({}), json!({"phase": "DONE"}), json!({"phase": 1})] {
            assert!(matches!(at(odd), Stage::Stopped(Trouble::Failed { .. })));
        }
        for odd in [json!({}), json!({"ok": false, "data": {"phase": "done"}}), json!({"ok": true}), json!(null)] {
            assert_eq!(stage(&odd), Stage::Stopped(Trouble::NoLumed), "{odd}");
        }
    }

    #[test]
    fn a_refused_start_says_why() {
        let no = |code: &str| started(&json!({"ok": false, "code": code, "error": "x"}));
        assert_eq!(started(&json!({"ok": true})), None);
        assert_eq!(no("no_cable"), Some(Stage::Stopped(Trouble::NoCable)));
        assert_eq!(no("already_has_key"), Some(Stage::Done));
        assert_eq!(no("something new"), Some(Stage::Stopped(Trouble::Failed { why: "x".into(), unchanged: false })));
        let wait = json!({"ok": false, "code": "wait", "data": {"seconds": 540}});
        let Some(wait) = started(&wait) else { panic!() };
        assert_eq!(words(&wait, "phone").1, "Try again in 9 minutes.");
        // One that knows nothing of it.
        assert_eq!(started(&json!({"ok": false, "error": "unknown variant"})), Some(Stage::Stopped(Trouble::NoLumed)));
    }

    #[test]
    fn an_answer_is_about_the_code_that_was_seen() {
        let asked = Ask::Answer { code: "012345".into(), same: true }.request("s22");
        assert_eq!(asked, json!({"cmd": "pair_answer", "device": "s22", "code": "012345", "same": true}));
    }

    #[test]
    fn what_is_being_kept_is_not_taken_back_by_leaving() {
        assert!(Stage::Starting.is_cancelled_by_leaving() && Stage::Starting.goes_on());
        assert!(!Stage::Finishing.is_cancelled_by_leaving() && Stage::Finishing.goes_on());
        assert!(!Stage::Done.goes_on() && !Stage::UnknownKey.goes_on());
    }

    #[test]
    fn it_says_that_nothing_changed_or_that_it_is_closed_only_when_it_is_sure() {
        let text = |data: Value| words(&at(data), "phone").1;
        assert!(text(json!({"phase": "failed", "error": "adb: R9 offline", "unchanged": true})).contains("Nothing changed"));
        for data in [json!({"phase": "failed", "error": "adb: R9 offline"}), json!({"phase": "different"}), json!({"phase": "failed", "unchanged": "true"})] {
            assert_eq!(text(data.clone()), "Connect the cable again to see how the phone was left.", "{data}");
        }
        assert!(text(json!({"phase": "different", "phone_closed": true})).contains("are off"));
        let (title, text) = words(&at(json!({"phase": "different", "phone_closed": true})), "tablet");
        assert!(!title.contains("hone") && !text.contains("phone") && text.contains("this tablet"));
    }
}
