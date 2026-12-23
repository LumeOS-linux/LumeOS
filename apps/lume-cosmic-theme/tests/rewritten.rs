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
            .env("XDG_DATA_HOME", self.0.join(".local/share"))
            .env("XDG_DATA_DIRS", self.0.join("usr/share"))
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

/// The icons the look names may not be installed: then the ones in use stay,
/// and once they are there it is written again.
#[test]
fn icons_that_are_not_installed_are_not_named() {
    let home = Home::new("no-icons");
    home.settings(r#"{"ui_font":"Adwaita Sans"}"#);
    let icons = |home: &Home| -> Vec<String> { home.keys("icon_theme").iter().filter(|k| !k.to_string_lossy().contains("Builder")).map(|k| read(k)).collect() };
    assert!(home.run());
    let first = icons(&home);
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|t| !t.contains("lume-")), "nothing in use, and it names what is not there: {first:?}");

    // Another's, in use.
    for key in home.keys("icon_theme") {
        std::fs::write(key, "\"Papirus\"").unwrap();
    }
    home.settings(r#"{"ui_font":"Inter"}"#);
    assert!(home.run());
    home.fonts("Inter");
    assert_eq!(icons(&home), ["\"Papirus\"", "\"Papirus\""]);
    assert!(!home.run(), "it does not settle");

    // Installed: in the account, and for everybody.
    for (root, variant) in [(".local/share/icons", "dark"), ("usr/share/icons", "light")] {
        let theme = home.0.join(root).join(format!("lume-tahoe-{variant}"));
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("index.theme"), "[Icon Theme]\n").unwrap();
    }
    assert!(home.run(), "the icons are there, and it does not see them");
    let mut now = icons(&home);
    now.sort();
    assert_eq!(now, ["\"lume-tahoe-dark\"", "\"lume-tahoe-light\""]);
    assert!(!home.run(), "it does not settle");
}

/// Every file that is written is read again by every COSMIC app that is open,
/// and is time until the change is seen: only those that change are.
#[test]
fn only_what_changes_is_written() {
    use std::os::unix::fs::MetadataExt;
    let home = Home::new("few");
    home.settings(r##"{"ui_font":"Adwaita Sans","accent":"#006ECE"}"##);
    assert!(home.run());
    // A file put in place of another is another inode.
    let picture = || {
        let mut found = std::collections::BTreeMap::new();
        for folder in std::fs::read_dir(home.0.join(".config/cosmic")).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("CosmicTheme.") && !f.file_name().to_string_lossy().contains("Mode")) {
            for key in std::fs::read_dir(folder.path().join("v2")).unwrap().flatten() {
                assert!(!key.file_name().to_string_lossy().starts_with('.'), "left behind: {}", key.path().display());
                found.insert(key.path(), (key.metadata().unwrap().ino(), std::fs::read(key.path()).unwrap()));
            }
        }
        found
    };
    let before = picture();
    assert!(before.len() > 100, "{} files", before.len());

    home.settings(r##"{"ui_font":"Inter","accent":"#006ECE"}"##);
    assert!(home.run());
    let after = picture();
    let touched: Vec<_> = after.iter().filter(|(k, (ino, _))| before[*k].0 != *ino).map(|(k, _)| k).collect();
    assert_eq!(touched.len(), 4, "{touched:?}");
    assert!(touched.iter().all(|k| k.ends_with("font")));

    // The accent: more of them, and none that says the same as before.
    home.settings(r##"{"ui_font":"Inter","accent":"#8A2BE2"}"##);
    assert!(home.run());
    let last = picture();
    let touched: Vec<_> = last.iter().filter(|(k, (ino, _))| after[*k].0 != *ino).collect();
    assert!(!touched.is_empty() && touched.iter().all(|(k, (_, text))| after[*k].1 != *text));
    assert!(!home.run(), "it does not settle");
}
