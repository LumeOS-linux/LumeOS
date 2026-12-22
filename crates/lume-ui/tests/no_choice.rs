//! settings.json without a word on the look: every value is the token's, a
//! popup is what lume-comp says it takes it for, and nobody writes any of it
//! there. The first test is alone with the environment of its process.

mod source;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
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
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut asked = String::new();
            let _ = BufReader::new(&stream).read_line(&mut asked);
            let _ = writeln!(stream, "{}", said.lock().unwrap());
        }
    });
    // SAFETY: the other test reads no variable.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        std::env::set_var("LUME_COMP_SOCK", dir.join("comp.sock"));
    }
    let file = dir.join("lumeos/settings.json");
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

    // The popups: with the key as chosen, without it as lume-comp says; one
    // that does not say has no glass under them then, and they are opaque.
    let new = r#"{"ok":true,"window_glass":true,"popup_default":0.55,"tones":[]}"#;
    let other = r#"{"ok":true,"window_glass":true,"popup_default":0.86,"tones":[]}"#;
    let before = r#"{"ok":true,"window_glass":true,"tones":[]}"#;
    let without = r#"{"ok":false,"error":"invalid request"}"#;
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
        *answer.lock().unwrap() = comp.to_string();
        std::fs::write(&file, settings).unwrap();
        // As a client that follows it is told when it connects.
        tone::confirm(has);
        assert_eq!(theme::read().popup_opacity, want, "{comp} {settings}");
        assert_eq!(theme::current().popup_opacity, want);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), settings, "left as it was");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Only Settings, where they are chosen, has the keys of the look in a file
/// that can write them: the bar, the launcher and the launchpad used to.
#[test]
fn only_settings_writes_the_look() {
    let root = workspace();
    let mut who = std::collections::BTreeSet::new();
    for f in rust_files(&root) {
        let text = std::fs::read_to_string(&f).unwrap();
        let code = Source::new(&text).code;
        let named = text.contains("\"popup_transparency\"") || code.contains("TRANSPARENCY_KEY");
        let writes = ["write_with(", ".set("].iter().any(|w| code.contains(w));
        if named && writes {
            who.insert(f.strip_prefix(&root).unwrap().to_string_lossy().to_string());
        }
    }
    assert_eq!(who.into_iter().collect::<Vec<_>>(), ["apps/lume-settings/src/pages/appearance.rs"]);
}
