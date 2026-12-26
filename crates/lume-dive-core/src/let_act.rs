// SPDX-License-Identifier: GPL-3.0-or-later
//! The user lets the Dive act on this computer: `let_act` in `dive.json`, and who reads and writes it.
//!
//! It is no part of [`DiveConfig`](crate::config::DiveConfig), so no settings that anybody sends can carry it, and whatever saves those
//! leaves it as the file has it. Only [`write`] changes it. It keeps from a mistake and from an update, and not from a program of the user
//! that means harm: that one can write the file, as it can turn the Dive on.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::config::{Stored, stored, write_whole};

/// Its name in the file.
pub const FIELD: &str = "let_act";

/// Which text about what the Dive does when it acts the window shows. A text that tells of more gets a higher one, and the user is asked
/// again: until then the Dive only looks.
pub const TOLD_OF_ACTS: u32 = 1;

/// When the Dive asks before it acts. There is only one way for now; a word that this version does not know is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Terms {
    /// It asks before it erases, sends or buys, and never touches what gives the system a command.
    AlwaysNeverTerminal,
}

/// What the user agreed to, and on which computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Let {
    machine: String,
    told: u32,
    asks: Terms,
}

/// Whether the user lets the Dive act here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lets {
    Yes,
    No,
    /// The file, the field or the name of the machine could not be read. It is no yes.
    Unsure,
}

/// What the file at `path` says for the machine with this `/etc/machine-id`.
pub fn read(path: &Path, machine_id: Option<&str>) -> Lets {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound && fs::symlink_metadata(path).is_err() => return Lets::No,
        Err(_) => return Lets::Unsure,
    };
    let Ok(file) = serde_json::from_str::<Map<String, Value>>(&text) else { return Lets::Unsure };
    let Some(said) = file.get(FIELD).filter(|said| !said.is_null()) else { return Lets::No };
    let Ok(said) = Let::deserialize(said) else { return Lets::Unsure };
    let Some(here) = machine_id.and_then(tag_of) else { return Lets::Unsure };
    let Terms::AlwaysNeverTerminal = said.asks;
    // The setting that is in use now: nobody agreed to another one. Without it that is the one it is made with.
    if file.get("asks").is_some_and(|asks| Terms::deserialize(asks).is_err()) {
        return Lets::No;
    }
    if said.machine == here && said.told == TOLD_OF_ACTS { Lets::Yes } else { Lets::No }
}

/// Writes down that the user lets it, or takes that back. The rest of the file stays as it is. Nothing is written over a file that cannot
/// be read, and nobody is let on a machine without a name.
pub fn write(path: &Path, machine_id: Option<&str>, lets: bool) -> io::Result<()> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_string());
    let mut file = match stored(path) {
        Stored::Read(file, _) => file,
        Stored::Absent if !lets => return Ok(()),
        Stored::Absent => return Err(bad("there is no settings file")),
        Stored::Unreadable => return Err(bad("the settings file is there and cannot be read")),
    };
    if lets {
        let machine = machine_id.and_then(tag_of).ok_or_else(|| bad("this machine has no name"))?;
        file.insert(FIELD.into(), json!(Let { machine, told: TOLD_OF_ACTS, asks: Terms::AlwaysNeverTerminal }));
    } else if file.remove(FIELD).is_none() {
        return Ok(());
    }
    write_whole(path, &serde_json::to_vec_pretty(&file)?)
}

/// Another name for the machine, that is of no use anywhere else: systemd asks not to hand its own on. `None` without a real one.
fn tag_of(machine_id: &str) -> Option<String> {
    let id = machine_id.trim();
    let is_one = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && id.bytes().any(|b| b != b'0');
    // FNV-1a, twice: it only has to tell one machine from another, and to be the same with every compiler.
    let half = |of: &str| {
        let bytes = of.bytes().chain(id.bytes().map(|b| b.to_ascii_lowercase()));
        bytes.fold(0xcbf2_9ce4_8422_2325_u64, |hash, b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
    };
    is_one.then(|| format!("{:016x}{:016x}", half("lume-dive let_act 1 "), half("lume-dive let_act 2 ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DiveConfig;

    const HERE: Option<&str> = Some("0123456789abcdef0123456789abcdef\n");
    const THERE: Option<&str> = Some("0123456789abcdef0123456789abcdee\n");

    fn file(name: &str, text: Option<&str>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dive-let-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dive.json");
        if let Some(text) = text {
            fs::write(&path, text).unwrap();
        }
        path
    }

    fn on_disk(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn it_is_for_this_machine_this_text_and_these_terms_alone() {
        let path = file("only", Some(r#"{"voice_language": "en", "of_the_future": [1]}"#));
        assert_eq!(read(&path, HERE), Lets::No, "nobody said so");
        write(&path, HERE, true).unwrap();
        let good = on_disk(&path);
        assert_eq!((read(&path, HERE), read(&path, THERE)), (Lets::Yes, Lets::No), "and not for a copy of the file elsewhere");
        assert_eq!((good["voice_language"].as_str(), &good["of_the_future"]), (Some("en"), &json!([1])), "the rest stays");
        assert!(!good.to_string().contains("0123456789abcdef"), "the name of the machine is not written down");
        for (what, key, value, says) in [
            ("an older text", "told", json!(TOLD_OF_ACTS - 1), Lets::No),
            ("a text of later", "told", json!(TOLD_OF_ACTS + 1), Lets::No),
            ("no number", "told", json!("1"), Lets::Unsure),
            ("other terms", "asks", json!("always"), Lets::Unsure),
            ("looser terms", "asks", json!("never"), Lets::Unsure),
            ("no terms", "asks", Value::Null, Lets::Unsure),
            ("no machine", "machine", Value::Null, Lets::Unsure),
            ("something else besides", "more", json!(true), Lets::Unsure),
        ] {
            let mut bad = good.clone();
            bad[FIELD][key] = value;
            fs::write(&path, bad.to_string()).unwrap();
            assert_eq!(read(&path, HERE), says, "{what}");
        }
        for (said, says) in [("null", Lets::No), ("true", Lets::Unsure), ("{}", Lets::Unsure), ("[]", Lets::Unsure), ("\"yes\"", Lets::Unsure)] {
            fs::write(&path, format!(r#"{{"{FIELD}": {said}}}"#)).unwrap();
            assert_eq!(read(&path, HERE), says, "{said}");
        }
    }

    #[test]
    fn what_cannot_be_read_is_no_yes_and_is_left_as_it_is() {
        let path = file("none", None);
        assert_eq!(read(&path, HERE), Lets::No, "no file");
        assert!(write(&path, HERE, true).is_err() && write(&path, HERE, false).is_ok() && !path.exists());
        for text in ["", "{not json", "[true]"] {
            let path = file("broken", Some(text));
            assert_eq!(read(&path, HERE), Lets::Unsure, "{text}");
            assert!(write(&path, HERE, true).is_err() && write(&path, HERE, false).is_err(), "{text}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
        let path = file("link", None);
        std::os::unix::fs::symlink("/nowhere/dive.json", &path).unwrap();
        assert_eq!(read(&path, HERE), Lets::Unsure, "a link that leads nowhere");
        // a machine that does not say which one it is
        let path = file("machine", Some("{}"));
        for id in [None, Some(""), Some("uninitialized\n"), Some("00000000000000000000000000000000"), Some("0123")] {
            assert!(write(&path, id, true).is_err(), "{id:?}");
        }
        write(&path, HERE, true).unwrap();
        for id in [None, Some(""), Some("uninitialized\n")] {
            assert_eq!(read(&path, id), Lets::Unsure, "{id:?}");
        }
    }

    /// They agreed to one way of asking, and `dive.json` may say another: that one is no part of the yes.
    #[test]
    fn another_way_to_ask_is_not_what_the_user_let() {
        let path = file("asks", Some("{}"));
        write(&path, HERE, true).unwrap();
        let good = on_disk(&path);
        for (asks, says) in [(json!("always_never_terminal"), Lets::Yes), (json!("always"), Lets::No), (json!("never"), Lets::No), (json!("of_the_future"), Lets::No), (json!(3), Lets::No), (Value::Null, Lets::No)] {
            let mut file = good.clone();
            file["asks"] = asks.clone();
            fs::write(&path, file.to_string()).unwrap();
            assert_eq!(read(&path, HERE), says, "{asks}");
        }
        // What the settings say by themselves is that way.
        let mut whole = good;
        whole["asks"] = serde_json::to_value(DiveConfig::default().asks).unwrap();
        fs::write(&path, whole.to_string()).unwrap();
        assert_eq!(read(&path, HERE), Lets::Yes);
    }

    /// Settings are saved by an older reading of the file, and by one that knew of no yes.
    #[test]
    fn whoever_saves_settings_neither_gives_it_nor_takes_it_nor_brings_it_back() {
        let path = file("saved", Some("{}"));
        let mut before = DiveConfig::load_from(&path);
        before.switch(true);
        write(&path, HERE, true).unwrap();
        before.save_to(&path).unwrap();
        before.save_switch_to(&path).unwrap();
        assert_eq!(read(&path, HERE), Lets::Yes);
        let while_let = DiveConfig::load_from(&path);
        write(&path, HERE, false).unwrap();
        while_let.save_to(&path).unwrap();
        while_let.save_switch_to(&path).unwrap();
        assert_eq!(read(&path, HERE), Lets::No, "what was taken back stays so");
        assert!(on_disk(&path).get(FIELD).is_none() && DiveConfig::load_from(&path).enabled);
        // an update that turns the Dive off for another safety version leaves it: it is off, and that is enough
        write(&path, HERE, true).unwrap();
        let mut old = on_disk(&path);
        old["enabled_for"] = json!(0);
        fs::write(&path, old.to_string()).unwrap();
        assert!(DiveConfig::retire_switch(&path).unwrap());
        assert_eq!((read(&path, HERE), DiveConfig::load_from(&path).enabled), (Lets::Yes, false));
    }

    /// The tag is written in files: another one would take back what every user said.
    #[test]
    fn the_tag_of_a_machine_never_changes() {
        let tag = tag_of(HERE.unwrap()).unwrap();
        assert_eq!(tag.len(), 32);
        assert_eq!(tag_of("0123456789ABCDEF0123456789ABCDEF"), Some(tag.clone()));
        assert_ne!(Some(tag.clone()), tag_of(THERE.unwrap()));
        assert_eq!(tag, "7b5fd53d597c1638ffbb14b49384bdd3");
    }
}
