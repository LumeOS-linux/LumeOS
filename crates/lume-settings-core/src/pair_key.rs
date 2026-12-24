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

/// `device`'s, in what `lumed` answers to `status`. `None` for one that knows
/// of no keys: then there is nothing to offer.
pub fn standing(status: &Value, device: &str) -> Option<Standing> {
    let keys = status.get("keys")?.as_object()?;
    Some(match keys.get(device).and_then(|key| key.get("state")).and_then(Value::as_str) {
        Some("old") => Standing::Old,
        Some("keyed") => Standing::Keyed,
        _ => Standing::Closed,
    })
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
    /// Anything else, for the log.
    Failed(String),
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
    /// Both sides are closed.
    Different,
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
        Some("already_has_key") => Stage::UnknownKey,
        Some(_) => Stage::Stopped(Trouble::Failed(error(answer))),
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
        ("different", _) => Stage::Different,
        ("unknown_key", _) => Stage::UnknownKey,
        ("cancelled", _) => Stage::Stopped(Trouble::Cancelled),
        ("expired", _) => Stage::Stopped(Trouble::Expired),
        ("unfinished", _) => Stage::Stopped(Trouble::Unfinished),
        ("failed", _) => Stage::Stopped(Trouble::Failed(error(data))),
        (other, _) => Stage::Stopped(Trouble::Failed(format!("phase {other:?}"))),
    }
}

fn error(said: &Value) -> String {
    said.get("error").and_then(Value::as_str).unwrap_or("no reason given").to_string()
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

/// What the person is told: a title, and what to do.
pub fn words(stage: &Stage, device: &str) -> (&'static str, String) {
    let left = |left: &Duration| format!("{}:{:02} left", left.as_secs() / 60, left.as_secs() % 60);
    match stage {
        Stage::Idle => ("Secure Your Device", format!("Connect the {device} by cable and unlock it.")),
        Stage::Starting => ("Connecting…", "Keep the cable connected.".into()),
        Stage::Compare { left: l, .. } => {
            ("Are the Codes the Same?", format!("Compare it with the one on the {device}. {}.", left(l)))
        }
        Stage::WaitingDevice { left: l, .. } => {
            ("Now Confirm on the Other Screen", format!("Confirm the same code on the {device}. {}.", left(l)))
        }
        Stage::Finishing => ("Finishing…", "Keep the cable connected.".into()),
        Stage::Done => ("Device Secured", "You can unplug the cable.".into()),
        Stage::Different => (
            "The Codes Are Different",
            format!("Nothing was accepted. The {device} takes no commands until you try again with the cable."),
        ),
        Stage::UnknownKey => (
            "This Device Already Has a Key",
            "This computer did not make it. It may belong to another computer, or someone may have broken in \
             through the relay. Replace it on the device only if you know why it is there. If you do not, change \
             the pairing token first."
                .into(),
        ),
        Stage::Stopped(why) => match why {
            Trouble::NoCable => ("No Cable Found", format!("Connect the {device} by USB with debugging on.")),
            Trouble::ManyDevices => ("More Than One Device", format!("Leave only the {device} connected.")),
            Trouble::OldApp => ("Lume Connect Is Out of Date", format!("Update it on the {device} first.")),
            Trouble::Locked => ("The Device Is Locked", format!("Unlock the {device}, then try again.")),
            Trouble::Busy => ("Already in Progress", "Finish or cancel the other one first.".into()),
            Trouble::Wait(time) if time.as_secs() > 90 => {
                ("Too Many Tries", format!("Try again in {} minutes.", time.as_secs().div_ceil(60)))
            }
            Trouble::Wait(time) => ("Wait a Moment", format!("Try again in {} seconds.", time.as_secs().max(1))),
            Trouble::Expired => ("Time Ran Out", "Nothing changed. You can try again.".into()),
            Trouble::Cancelled => ("Cancelled", "Nothing changed. You can try again.".into()),
            Trouble::Unfinished => ("Not Finished", "The cable came out too soon. Connect it and try again.".into()),
            Trouble::NoLumed => ("Lume Connect Did Not Answer", "Restart it, then try again.".into()),
            Trouble::Failed(_) => ("It Did Not Work", "Try again with the cable connected.".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(data: Value) -> Stage {
        stage(&json!({"ok": true, "data": data}))
    }

    #[test]
    fn a_device_stands_as_lumed_says_and_closed_when_it_says_what_is_not_known() {
        let status = json!({"keys": {
            "s22": {"state": "keyed", "pending": false}, "tab": {"state": "old"}, "moto": {"state": "new thing"},
        }});
        assert_eq!(standing(&status, "s22"), Some(Standing::Keyed));
        assert_eq!(standing(&status, "tab"), Some(Standing::Old));
        assert_eq!(standing(&status, "moto"), Some(Standing::Closed));
        assert_eq!(standing(&status, "nobody"), Some(Standing::Closed));
        assert_eq!(standing(&json!({"online": []}), "s22"), None);
    }

    #[test]
    fn only_a_whole_code_is_compared() {
        let code = |code: Value| at(json!({"phase": "compare", "code": code, "seconds_left": 102}));
        let left = Duration::from_secs(102);
        assert_eq!(code(json!("012345")), Stage::Compare { code: "012345".into(), left });
        for bad in [json!(null), json!(12345), json!("12345"), json!("1234567"), json!("12a456"), json!("")] {
            let stage = code(bad.clone());
            assert!(matches!(stage, Stage::Stopped(Trouble::Failed(_))), "{bad}: {stage:?}");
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
            ("different", Stage::Different),
            ("unknown_key", Stage::UnknownKey),
            ("cancelled", Stage::Stopped(Trouble::Cancelled)),
            ("expired", Stage::Stopped(Trouble::Expired)),
            ("unfinished", Stage::Stopped(Trouble::Unfinished)),
        ] {
            assert_eq!(at(json!({"phase": phase})), stage);
        }
        for odd in [json!({}), json!({"phase": "DONE"}), json!({"phase": 1})] {
            assert!(matches!(at(odd), Stage::Stopped(Trouble::Failed(_))));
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
        assert_eq!(no("already_has_key"), Some(Stage::UnknownKey));
        assert_eq!(no("something new"), Some(Stage::Stopped(Trouble::Failed("x".into()))));
        let wait = json!({"ok": false, "code": "wait", "data": {"seconds": 540}});
        let Some(wait) = started(&wait) else { panic!() };
        assert_eq!(words(&wait, "Galaxy S22").1, "Try again in 9 minutes.");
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
    fn a_reason_for_the_log_is_not_on_the_screen() {
        let stage = at(json!({"phase": "failed", "error": "adb: R9 offline"}));
        let (title, text) = words(&stage, "Galaxy S22");
        assert!(!title.contains("R9") && !text.contains("R9"));
    }
}
