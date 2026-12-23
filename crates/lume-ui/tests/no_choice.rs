//! settings.json without a word on the look: every value is the token's, a
//! popup is what lume-comp says it takes it for, and nobody writes any of it
//! there. The first test is alone with the environment of its process.

mod source;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use lume_ui::{theme, tone, tokens};
use source::{Source, rust_files, workspace};

#[test]
fn an_empty_settings_file_means_the_tokens() {
    let dir = std::env::temp_dir().join(format!("lume-no-choice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lumeos")).unwrap();
    std::fs::create_dir_all(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1")).unwrap();
    // A lume-comp that answers `answer` to whatever is asked.
    let answer = Arc::new(Mutex::new(String::new()));
    let listener = UnixListener::bind(dir.join("comp.sock")).unwrap();
    let said = answer.clone();
    let questions = Arc::new(AtomicUsize::new(0));
    let counted = questions.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut asked = String::new();
            let _ = BufReader::new(&stream).read_line(&mut asked);
            counted.fetch_add(1, Ordering::SeqCst);
            let _ = writeln!(stream, "{}", said.lock().unwrap());
        }
    });
    // SAFETY: the other test reads no variable.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        std::env::set_var("LUME_COMP_SOCK", dir.join("comp.sock"));
    }
    let file = dir.join("lumeos/settings.json");
    // A program nobody told yet asks, once, and has the material and what a
    // popup is by default from the same answer.
    *answer.lock().unwrap() = format!(
        r#"{{"ok":true,"window_glass":true,"popup_default":0.55,"popup_glass":"{}","blurring":true,"tones":[]}}"#,
        lume_tokens::values::popup_glass::STAMP
    );
    std::fs::write(&file, r#"{"blur_enabled":true}"#).unwrap();
    assert_eq!(theme::read().popup_opacity, Some(0.55), "asked");
    assert_eq!(theme::read().popup_opacity, Some(0.55));
    assert_eq!(questions.load(Ordering::SeqCst), 1);

    for dark in [true, false] {
        std::fs::write(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"), dark.to_string()).unwrap();
        for text in [None, Some("{}"), Some("{\"accent\":\"\"}"), Some("{ half")] {
            let _ = std::fs::remove_file(&file);
            if let Some(text) = text {
                std::fs::write(&file, text).unwrap();
            }
            let i = theme::read();
            assert_eq!((i.dark, i.accent, i.shell_opacity), (dark, theme::accent(None, dark), tokens::shell::OPACITY), "{text:?}");
            assert_eq!(theme::current().accent, i.accent);
        }
        std::fs::write(&file, "{\"accent\":\"#006ECE\"}").unwrap();
        assert_eq!(theme::read().accent, cosmic::iced::Color::from_rgb8(0x00, 0x6E, 0xCE), "a choice wins");
    }

    // The popups, for a client that follows lume-comp and is told when it
    // connects: with the key as chosen, without it as lume-comp says; one that
    // does not say has no glass under them then, and they are opaque. What it
    // was told is enough: lume-comp, busy as it starts, is not asked again.
    *answer.lock().unwrap() = String::new();
    let (new, other, before, without) = (Some(0.55), Some(0.86), None, None);
    let (none, chosen) = (r#"{"blur_enabled":true}"#, r#"{"blur_enabled":true,"popup_transparency":0.7}"#);
    for (comp, has, settings, want) in [
        (new, true, none, Some(0.55)),
        (new, true, chosen, Some(0.7)),
        (new, true, r#"{"blur_enabled":true,"popup_transparency":null}"#, None),
        (new, true, "{}", None),
        (other, true, none, Some(0.86)),
        (before, true, none, None),
        (before, true, chosen, Some(0.7)),
        (new, true, none, Some(0.55)),
        (without, false, none, None),
        (without, false, chosen, None),
    ] {
        std::fs::write(&file, settings).unwrap();
        tone::confirm(has, comp);
        assert_eq!(theme::read().popup_opacity, want, "{comp:?} {has} {settings}");
        assert_eq!(theme::current().popup_opacity, want);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), settings, "left as it was");
    }
    assert_eq!(questions.load(Ordering::SeqCst), 1, "asked again");
    let _ = std::fs::remove_dir_all(&dir);
}

const LOOK: [&str; 5] = ["accent", "shell_opacity", "popup_transparency", "dock_transparency", "island_transparency"];

/// Only Settings, where they are chosen, writes the keys of the look: the
/// bar, the launcher and the launchpad used to. Of the other files, those that
/// have a key and write anything are named here, with what they write.
#[test]
fn only_settings_writes_the_look() {
    let root = workspace();
    let (mut able, mut who) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
    for f in rust_files(&root) {
        let Source { code, strings, .. } = Source::new(&std::fs::read_to_string(&f).unwrap());
        // Where each key is: its name, or the constant of it.
        let mut keys: Vec<usize> = strings.iter().filter(|(_, s)| LOOK.contains(&s.as_str())).map(|(at, _)| at - 1).collect();
        keys.extend(code.match_indices("TRANSPARENCY_KEY").map(|(at, _)| {
            code[..at].rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).map_or(0, |n| n + 1)
        }));
        let name = f.strip_prefix(&root).unwrap().to_string_lossy().to_string();
        let writer = |before: &str| ["set(", "insert(", "entry("].iter().any(|w| before.trim_end().ends_with(w));
        if keys.iter().any(|&at| writer(&code[..at])) {
            who.insert(name.clone());
        }
        if !keys.is_empty() && ["write_with(", ".set("].iter().any(|w| code.contains(w)) {
            able.insert(name);
        }
    }
    assert_eq!(who.into_iter().collect::<Vec<_>>(), ["apps/lume-settings/src/pages/appearance.rs"]);
    assert_eq!(
        able.into_iter().collect::<Vec<_>>(),
        [
            // COSMIC's own settings.
            "apps/lume-cosmic-theme/src/main.rs",
            "apps/lume-settings/src/pages/appearance.rs",
            // Its own, of the terminal.
            "apps/lume-term/src/main.rs",
            // The Dock's apps and place.
            "crates/lume-shell-core/src/dock.rs",
        ]
    );
}
