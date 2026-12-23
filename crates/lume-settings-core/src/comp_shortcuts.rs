//! The shortcuts of `lume-comp` a person changes in Settings: asked for,
//! changed and recorded over its socket. The compositor alone writes them
//! (`~/.config/lumeos/shortcuts.json`) and says what it refuses; nothing of
//! it is guessed here.
//!
//! An older `lume-comp` does not know the request `features`: the page then
//! only shows the shortcuts ([`read`] is `None`).

use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::keybinds::{Bind, BindGroup, Live, OR};

/// How long the compositor has to answer. A recording waits for a person: it
/// ends by itself after 10 s.
const ANSWER: Duration = Duration::from_secs(3);
const RECORDING: Duration = Duration::from_secs(12);

/// An action of `lume-comp`, with its combinations as it writes them
/// (`Super+Shift+K`). [`Row::current`] is empty when it is off.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub factory: Vec<String>,
    pub current: Vec<String>,
    pub fixed: bool,
}

/// All the actions, and where a file of changes that could not be read went.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct List {
    #[serde(default)]
    pub restored: Option<String>,
    pub shortcuts: Vec<Row>,
}

/// The keys an action is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Keys {
    To(String),
    Off,
    Factory,
}

/// A key pressed while it was recording, and the action that has it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Recorded {
    pub keys: String,
    #[serde(default)]
    pub taken_by: Option<String>,
}

/// Why it was refused, by the compositor's own code (`taken`, `reserved`,
/// `timeout`…); [`Refused::with`] is the action that has the combination.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Refused {
    pub error: String,
    #[serde(default)]
    pub with: Option<String>,
}

impl Refused {
    /// The compositor did not answer, or not in words known here.
    fn unheard(why: impl fmt::Display) -> Refused {
        log::warn!("lume-comp shortcuts: {why}");
        Refused { error: "no_answer".into(), with: None }
    }
}

/// One request, one line back. The connection goes with the answer or when
/// this is dropped, which is how a recording is cancelled.
async fn ask(path: &Path, request: Value, within: Duration) -> Result<Value, Refused> {
    let talk = async {
        let mut stream = UnixStream::connect(path).await?;
        stream.write_all(format!("{request}\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).await?;
        std::io::Result::Ok(line)
    };
    let line = tokio::time::timeout(within, talk).await.map_err(Refused::unheard)?.map_err(Refused::unheard)?;
    let answer: Value = serde_json::from_str(line.trim()).map_err(Refused::unheard)?;
    if answer["ok"] == true {
        return Ok(answer);
    }
    Err(serde_json::from_value(answer).unwrap_or_else(Refused::unheard))
}

fn read_as<T: serde::de::DeserializeOwned>(answer: Value) -> Result<T, Refused> {
    serde_json::from_value(answer).map_err(Refused::unheard)
}

/// The shortcuts, where the running compositor lets them be changed: it takes
/// a change, and records the key of one.
pub async fn read() -> Option<List> {
    read_at(&lume_wm::lume_comp::socket_path()).await
}

async fn read_at(path: &Path) -> Option<List> {
    let answer = ask(path, json!({ "op": "features" }), ANSWER).await.ok()?;
    let has = |name: &str| answer["features"].as_array().is_some_and(|all| all.iter().any(|f| f == name));
    if !has("settings_shortcuts") || !has("record_key") {
        return None;
    }
    ask(path, json!({ "op": "shortcuts" }), ANSWER).await.and_then(read_as).ok()
}

/// Gives the action `id` its keys; the answer is the whole list as it is then.
pub async fn set(id: &str, keys: Keys) -> Result<List, Refused> {
    set_at(&lume_wm::lume_comp::socket_path(), id, keys).await
}

async fn set_at(path: &Path, id: &str, keys: Keys) -> Result<List, Refused> {
    let keys = match keys {
        Keys::To(keys) => json!(keys),
        Keys::Off => Value::Null,
        Keys::Factory => json!("factory"),
    };
    ask(path, json!({ "op": "set_shortcut", "id": id, "keys": keys }), ANSWER).await.and_then(read_as)
}

/// Every action to its factory keys.
pub async fn reset() -> Result<List, Refused> {
    ask(&lume_wm::lume_comp::socket_path(), json!({ "op": "reset_shortcuts" }), ANSWER).await.and_then(read_as)
}

/// The next combination pressed in this window; it does nothing. Dropped, it
/// is cancelled.
pub async fn record() -> Result<Recorded, Refused> {
    ask(&lume_wm::lume_comp::socket_path(), json!({ "op": "record_key" }), RECORDING).await.and_then(read_as)
}

/// `Super+Shift+Comma` as the page writes it: `Super + Shift + ,`.
pub fn shown(keys: &str) -> String {
    let name = |key: &str| -> String {
        match key {
            "Comma" => ",",
            "Period" => ".",
            "Minus" => "-",
            "Equal" => "=",
            "Slash" => "/",
            "Backslash" => "\\",
            "Semicolon" => ";",
            "Apostrophe" => "'",
            "Grave" => "`",
            "Bracketleft" => "[",
            "Bracketright" => "]",
            "Prior" => "Page Up",
            "Next" => "Page Down",
            other => other,
        }
        .into()
    };
    keys.split('+').map(name).collect::<Vec<_>>().join(" + ")
}

/// The keyboard's own launcher key, which the page does not say.
const LAUNCH_KEY: &str = "XF86LaunchA";

impl Row {
    fn has(&self, part: &str) -> bool {
        self.factory.iter().any(|f| part.eq_ignore_ascii_case(&shown(f)))
    }

    /// Its line, with `others`: keys of another action said on the same one.
    fn bind(&self, action: String, repeating: bool, others: &[String]) -> Bind {
        let all = |keys: &[String]| {
            let own = keys.iter().filter(|k| *k != LAUNCH_KEY).map(|k| shown(k));
            own.chain(others.iter().cloned()).collect::<Vec<_>>().join(OR)
        };
        let changed = self.current != self.factory;
        let stays = |key: &String| self.factory.iter().skip(1).any(|f| f == key);
        Bind {
            keys: all(&self.current),
            action,
            flags: String::new(),
            repeating,
            live: Some(Live {
                id: self.id.clone(),
                factory: all(&self.factory),
                changed,
                off: changed && self.current.iter().all(stays),
            }),
        }
    }
}

/// The page's groups with the keys as they are now in `list`. The words are
/// the page's; an action it has no words for goes by the compositor's name.
pub fn over(mut groups: Vec<BindGroup>, list: &List) -> Vec<BindGroup> {
    let mut found = vec![false; list.shortcuts.len()];
    for bind in groups.iter_mut().flat_map(|g| &mut g.binds) {
        let parts: Vec<&str> = bind.keys.split(OR).collect();
        let mut own = None;
        for (row, found) in list.shortcuts.iter().zip(&mut found) {
            if parts.iter().any(|p| row.has(p)) {
                *found = true;
                own = own.or((!row.fixed).then_some(row));
            }
        }
        if let Some(row) = own {
            let others: Vec<String> = parts.iter().filter(|p| !row.has(p)).map(|p| p.to_string()).collect();
            *bind = row.bind(bind.action.clone(), bind.repeating, &others);
        }
    }
    // Said by nobody: the fixed ones are families the page writes its own way.
    let rest = list.shortcuts.iter().zip(found).filter(|(row, found)| !row.fixed && !found);
    let rest: Vec<Bind> = rest.map(|(row, _)| row.bind(row.name.clone(), false, &[])).collect();
    if !rest.is_empty() {
        groups.push(BindGroup { title: "OTHER".into(), binds: rest });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybinds::{Here, lume_comp_live};

    fn row(id: &str, factory: &[&str], current: &[&str], fixed: bool) -> Row {
        let own = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect();
        Row { id: id.into(), name: format!("The {id}"), factory: own(factory), current: own(current), fixed }
    }

    fn find<'a>(groups: &'a [BindGroup], action: &str) -> &'a Bind {
        groups.iter().flat_map(|g| &g.binds).find(|b| b.action == action).unwrap_or_else(|| panic!("no {action}"))
    }

    #[test]
    fn the_keys_of_now_take_the_place_of_the_factorys() {
        let list = List {
            restored: None,
            shortcuts: vec![
                row("toggle_launcher", &["Super+Space"], &["Super+Shift+Comma"], false),
                row("toggle_launchpad", &["Super+G", "XF86LaunchA"], &["XF86LaunchA"], false),
                row("close_window", &["Super+Q", "Alt+F4"], &["Super+Q", "Alt+F4"], false),
                row("screenshot", &["Super+Shift+S", "Print"], &["Print"], false),
                row("stack_prev_tab", &["Super+Alt+J"], &["Super+Alt+J"], false),
                row("toggle_overview", &["Super+Alt+O"], &["Super+O"], false),
                row("switcher_super", &["Super+Tab", "Super+Shift+Tab"], &["Super+Tab", "Super+Shift+Tab"], true),
                row("of_the_future", &["Super+Alt+9"], &[], false),
            ],
        };
        let here = Here { super_tab_overview: true, ..Here::default() };
        let groups = over(lume_comp_live(here), &list);
        let launcher = find(&groups, "Toggle Launcher");
        assert_eq!(launcher.keys, "Super + Shift + ,");
        assert_eq!(launcher.live, Some(Live { id: "toggle_launcher".into(), factory: "Super + Space".into(), changed: true, off: false }));
        // Off: the keyboard's own key stays, and is not said.
        let launchpad = find(&groups, "Toggle Launchpad");
        assert_eq!((launchpad.keys.as_str(), launchpad.live.as_ref().unwrap().off), ("", true));
        let shot = find(&groups, "Screenshot (region)");
        assert_eq!((shot.keys.as_str(), shot.live.as_ref().unwrap().off), ("Print", true));
        let close = find(&groups, "Close focused window");
        assert_eq!((close.keys.as_str(), close.live.as_ref().unwrap().changed), ("Super + Q or Alt + F4", false));
        assert_eq!(find(&groups, "Previous tab in stack").live.as_ref().unwrap().id, "stack_prev_tab");
        // The switcher's keys on the same line are not the overview's to change.
        let overview = find(&groups, "Toggle Desktop Overview");
        assert_eq!(overview.keys, "Super + O or Super + Tab or Super + Shift + Tab");
        assert_eq!(overview.live.as_ref().unwrap().id, "toggle_overview");
        assert_eq!(find(&groups, "Switch to workspace").live, None);
        // One the page does not know yet is not hidden.
        let new = find(&groups, "The of_the_future");
        assert_eq!((new.keys.as_str(), new.live.as_ref().unwrap().factory.as_str()), ("", "Super + Alt + 9"));
    }

    /// A compositor that answers each connection with the next of `answers`,
    /// and what it was asked.
    fn comp(name: &str, answers: &'static [&'static str]) -> (std::path::PathBuf, std::thread::JoinHandle<Vec<Value>>) {
        use std::io::{BufRead, Write};
        let path = std::env::temp_dir().join(format!("lume-comp-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let asked = std::thread::spawn(move || {
            answers
                .iter()
                .map(|answer| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut line = String::new();
                    std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
                    writeln!(stream, "{answer}").unwrap();
                    serde_json::from_str(&line).unwrap()
                })
                .collect()
        });
        (path, asked)
    }

    fn block_on<T>(f: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    const LIST: &str = r#"{"ok":true,"restored":null,"shortcuts":[{"id":"open_files","name":"Open Files","factory":["Super+E"],"current":["Super+K"],"fixed":false,"custom":true}]}"#;

    #[test]
    fn a_compositor_that_does_not_say_so_is_only_shown() {
        let half = r#"{"ok":true,"features":["settings_shortcuts"]}"#;
        for old in [r#"{"ok":false,"error":"unknown variant `features`"}"#, r#"{"ok":true,"features":[]}"#, half, "not json"] {
            let (path, asked) = comp("old", Box::leak(Box::new([old])));
            assert_eq!(block_on(read_at(&path)), None, "{old}");
            assert_eq!(asked.join().unwrap(), [json!({ "op": "features" })]);
        }
        assert_eq!(block_on(read_at(Path::new("/nonexistent/lume.sock"))), None);

        let (path, _asked) = comp("new", &[r#"{"ok":true,"features":["settings_shortcuts","record_key"]}"#, LIST]);
        let now = block_on(read_at(&path)).unwrap();
        assert_eq!(now.shortcuts, [Row { name: "Open Files".into(), ..row("open_files", &["Super+E"], &["Super+K"], false) }]);
    }

    #[test]
    fn a_change_says_the_action_and_the_keys_and_nothing_more() {
        let refused = r#"{"ok":false,"error":"taken","with":"open_terminal"}"#;
        let (path, asked) = comp("set", Box::leak(Box::new([LIST, LIST, LIST, refused])));
        for keys in [Keys::To("Super+K".into()), Keys::Off, Keys::Factory] {
            assert_eq!(block_on(set_at(&path, "open_files", keys)).unwrap().shortcuts.len(), 1);
        }
        let no = block_on(set_at(&path, "open_files", Keys::To("Super+Return".into()))).unwrap_err();
        assert_eq!(no, Refused { error: "taken".into(), with: Some("open_terminal".into()) });
        let said: Vec<Value> = asked.join().unwrap().into_iter().map(|asked| asked["keys"].clone()).collect();
        assert_eq!(said, [json!("Super+K"), Value::Null, json!("factory"), json!("Super+Return")]);
    }
}
