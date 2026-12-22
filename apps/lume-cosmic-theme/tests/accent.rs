//! What `lume-accent-sync` asks of the program itself, in a HOME of its own.

use std::process::Command;

fn ask(settings: Option<&str>) -> (bool, String) {
    let home = std::env::temp_dir().join(format!("lume-cosmic-accent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".config/lumeos")).unwrap();
    if let Some(text) = settings {
        std::fs::write(home.join(".config/lumeos/settings.json"), text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_lume-cosmic-theme"))
        .arg("--accent")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .unwrap();
    assert!(!home.join(".config/cosmic").exists(), "it wrote a theme");
    let _ = std::fs::remove_dir_all(&home);
    (out.status.success(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn accent_says_one_colour_and_nothing_else() {
    let tokens = [true, false].map(|dark| lume_tokens::accent(None, dark).hex() + "\n");
    for none in [None, Some("{}"), Some("{\"accent\":\"\"}"), Some("{\"accent\":\"#FF006ECE\"}")] {
        let (ok, said) = ask(none);
        assert!(ok && tokens.contains(&said), "{none:?}: {said:?}");
    }
    assert_eq!(ask(Some("{\"accent\":\"#006ece\"}")), (true, "#006ECE\n".into()));
    assert_eq!(ask(Some("{\"accent\":\"#0f8\"}")), (true, "#00FF88\n".into()));
    for broken in ["{ half", "", "[]", "null", "\"#006ECE\""] {
        assert_eq!(ask(Some(broken)), (false, String::new()), "{broken:?}: no colour made up for a file it cannot read");
    }
}
