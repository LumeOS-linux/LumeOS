//! The theme on disk is LumeOS's whoever wrote there last, in a HOME of its
//! own: on 22/12 the font chosen in Settings was not the apps', because an
//! older program had written its own theme over and the stamp still said that
//! nothing had changed.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let home = std::env::temp_dir().join(format!("lume-cosmic-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config/lumeos")).unwrap();
        Home(home)
    }

    fn settings(&self, text: &str) {
        std::fs::write(self.0.join(".config/lumeos/settings.json"), text).unwrap();
    }

    /// Runs it, and says whether it wrote the themes.
    fn run(&self) -> bool {
        let out = Command::new(env!("CARGO_BIN_EXE_lume-cosmic-theme"))
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().contains("COSMIC theme applied")
    }

    /// The files of `key`, of both sides: the themes' and their builders'.
    fn keys(&self, key: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for folder in std::fs::read_dir(self.0.join(".config/cosmic")).unwrap().flatten() {
            for version in std::fs::read_dir(folder.path()).unwrap().flatten() {
                found.extend(Some(version.path().join(key)).filter(|p| p.is_file()));
            }
        }
        found
    }

    fn fonts(&self, family: &str) {
        let keys = self.keys("font");
        assert_eq!(keys.len(), 4, "{keys:?}");
        for key in keys {
            let text = read(&key);
            assert!(text.contains(&format!("\"{family}\"")), "{}: {text}", key.display());
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_theme_written_over_is_written_again() {
    let home = Home::new("over");
    home.settings(r#"{"ui_font":"Adwaita Sans"}"#);
    assert!(home.run());
    home.fonts("Adwaita Sans");
    assert!(!home.run(), "nothing changed, and it wrote");

    // Another program's, in one file of the four and in all of them.
    for some in [1, 4] {
        for key in home.keys("font").iter().take(some) {
            std::fs::write(key, read(key).replace("Adwaita Sans", "SF Pro Text")).unwrap();
        }
        assert!(home.run(), "{some} written over, and it says that nothing changed");
        home.fonts("Adwaita Sans");
        assert!(!home.run(), "it does not settle");
        let left: Vec<_> = std::fs::read_dir(home.0.join(".cache/lumeos")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["cosmic-theme.stamp"], "something was left behind");
    }

    // A file taken out, and a stamp of before this one, without the disk's.
    std::fs::remove_file(&home.keys("accent")[0]).unwrap();
    assert!(home.run(), "a missing file");
    assert_eq!(home.keys("accent").len(), 4);
    let stamp = home.0.join(".cache/lumeos/cosmic-theme.stamp");
    std::fs::write(&stamp, read(&stamp).lines().next().unwrap()).unwrap();
    assert!(home.run(), "an older stamp");

    // The choice itself.
    home.settings(r#"{"ui_font":"Inter"}"#);
    assert!(home.run());
    home.fonts("Inter");
}

/// The icons and the pointer another program wrote there are no reason to
/// write again.
#[test]
fn other_icons_stay() {
    let home = Home::new("icons");
    home.settings("{}");
    assert!(home.run());
    let keys = home.keys("icon_theme");
    assert!(!keys.is_empty());
    for key in &keys {
        std::fs::write(key, "\"Papirus\"").unwrap();
    }
    assert!(!home.run());
    assert!(keys.iter().all(|k| read(k) == "\"Papirus\""));
}
