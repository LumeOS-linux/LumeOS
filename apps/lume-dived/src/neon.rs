// SPDX-License-Identifier: GPL-3.0-or-later
//! Gemini 4 Neon, by the `agy acp` of Google, on an account that Keyper lends.
//!
//! `agy` does not say which tools it has, so no list of them can be checked before it reads the screen. What keeps it
//! harmless is the box it runs in (`model_cli::neon`): an empty home, no session bus, no screen, no socket of the Dive, no
//! network but a few names of Google (`neon_door.rs`), and only the login that was lent. Without the box there is no Neon.
//! Even so it is only for a machine that is thrown away: [`place`] asks for one, and everywhere else the answer is no.
//!
//! Inside it the model gets an agent with no tool. The first sign of a tool, or of a question for a permission, ends the
//! process, and nothing of that answer is used. By then it had the picture: that is what the box is for.
//!
//! One process waits for the next question. Each question has a session of its own, with one picture: the last one.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lume_dive_core::config::DiveConfig;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{Mutex, mpsc, watch};

use crate::capture::CapturedFrame;
use crate::keyper::Key;
use crate::neon_door::Door;
use crate::switch::Switch;
use crate::times::Spent;

const FAST: &str = "gemini-4-neon-low";
const LONG: &str = "gemini-4-neon-medium";

/// From nothing to a session took 3.5 and 7.4 s.
const BOOTS_IN: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 25 });
const ANSWERS_IN: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 60 });

pub const NOT_CHOSEN: &str = "Neon is off in the settings";
pub const NOT_HERE: &str = "Neon only runs in a virtual machine that is thrown away";
pub const NO_BOX: &str = "the box that Neon runs in did not come up";
pub const USED_A_TOOL: &str = "Neon tried to use a tool, and was ended";
pub const SHARING_OFF: &str = "Keyper does not lend accounts of Google now";
pub const NO_ROOM: &str = "no account of Google has room now";
pub const NO_LEASE: &str = "Keyper gave no account of Google";
pub const NO_FILE: &str = "Keyper lends no account of Google, and there is no login in its place";
pub const UNSAFE_FILE: &str = "the login of Google is not in a file that only the user can reach";
pub const IN_USE: &str = "another process has the login of Google";
pub const BAD_LOGIN: &str = "Google did not take the account";
pub const BROKE: &str = "Neon ended before its answer";
pub const TURNED_DOWN: &str = "Neon turned the question down";
pub const OTHER_MODEL: &str = "only models of Gemini run here";

/// The same for the user. None of what the program wrote is repeated.
pub fn in_words(error: &str) -> Option<&'static str> {
    const SAID: [(&str, &str); 14] = [
        (NOT_CHOSEN, "o Gemini Neon está desligado nos ajustes"),
        (NOT_HERE, "o Gemini Neon não ligou: por enquanto ele só roda numa máquina virtual de teste"),
        (NO_BOX, "o Gemini Neon não ligou: a caixa que o prende não subiu"),
        (USED_A_TOOL, "o Gemini Neon tentou usar uma ferramenta, e eu o encerrei"),
        (SHARING_OFF, "o Keyper está com o empréstimo de contas do Google desligado"),
        (NO_ROOM, "nenhuma conta do Google no Keyper tem cota agora. Tente mais tarde"),
        (NO_LEASE, "o Keyper não emprestou uma conta do Google"),
        (NO_FILE, "o Keyper não emprestou uma conta do Google, e não há um login posto no lugar"),
        (UNSAFE_FILE, "o login do Google não serve: o arquivo tem de ser só seu, com permissão 0600"),
        (IN_USE, "outro programa está usando o login do Google agora. Tente de novo"),
        (BAD_LOGIN, "o Google recusou a conta emprestada pelo Keyper"),
        (BROKE, "o Gemini Neon parou antes de responder. Peça de novo"),
        (TURNED_DOWN, "o Gemini Neon não conseguiu responder"),
        (OTHER_MODEL, "esse modelo não roda aqui"),
    ];
    SAID.iter().find(|(said, _)| *said == error).map(|(_, words)| *words)
}

/// Whether this is a machine that is thrown away: by its name, and by a file that the Dive never writes. One of them has a name of
/// its own, and is known by that whole name.
pub fn place(mark: &Path, machine: &str) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let is_ours = std::fs::symlink_metadata(mark).is_ok_and(|m| m.is_file() && [0, crate::daemon::current_uid()].contains(&m.uid()) && m.mode() & 0o022 == 0);
    let machine = machine.trim();
    if is_ours && (machine.starts_with("lumeos-") || machine == "dive-brincar") { Ok(()) } else { Err(NOT_HERE.into()) }
}

/// Everything that has to be so before a process, a key or a login is touched.
fn may_run(config: &DiveConfig, model: &str) -> Result<(), String> {
    if !config.uses_neon() {
        return Err(NOT_CHOSEN.into());
    }
    if !model.starts_with("gemini-") {
        return Err(OTHER_MODEL.into());
    }
    crate::session::neon_place()
}

/// An account that was lent, or put here. Printed, it says only that it is there.
pub struct Login {
    id: String,
    text: String,
    /// Where it goes back to when `agy` renews it.
    kept: Option<Kept>,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Login")
    }
}

/// Asks Keyper for an account. `spent` is the one that has no room any more.
pub async fn lease(address: &str, key: &Key, spent: Option<&str>) -> Result<Login, String> {
    // With a spent one Keyper reads what is left in the others first.
    let patience = Duration::from_secs(if spent.is_some() { 25 } else { 4 });
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(patience).build().map_err(|_| NO_LEASE)?;
    let failed = spent.map(|id| json!({ "accountId": id, "reason": "quota" }));
    let asked = client.post(format!("{address}/v1/google/lease")).bearer_auth(key.reveal()).json(&json!({ "accountId": null, "failed": failed }));
    // The error of a request may hold what was sent.
    let answer = asked.send().await.map_err(|_| NO_LEASE)?;
    if answer.status() != reqwest::StatusCode::OK {
        return Err(NO_LEASE.into());
    }
    let lent: Value = answer.json().await.map_err(|_| NO_LEASE)?;
    if lent["enabled"] == false {
        return Err(SHARING_OFF.into());
    }
    if lent["enabled"] == true && lent["account"].is_null() {
        return Err(NO_ROOM.into());
    }
    let word = |name: &str| lent["account"][name].as_str().filter(|text| !text.is_empty() && text.len() < 65_536).map(String::from);
    word("id").zip(word("tokenJson")).map(|(id, text)| Login { id, text, kept: None }).ok_or_else(|| NO_LEASE.into())
}

/// The account of a login that was put here by hand.
const BY_HAND: &str = "by hand";

/// The name that `agy` gives to its login.
const LOGIN_FILE: &str = "antigravity-oauth-token";
const LONGEST_LOGIN: usize = 65_536;

/// The text of a file of the user in this very folder. No link is followed, of the folder either: a box may have written there.
fn text_in(dir: &Path, name: &str, private: bool) -> Result<String, &'static str> {
    use std::io::{ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    #[cfg(target_arch = "aarch64")]
    const FLAGS: (i32, i32) = (0o140_000, 0o104_000);
    // O_DIRECTORY and O_NOFOLLOW; O_NOFOLLOW and O_NONBLOCK, for a pipe would keep the Dive waiting.
    #[cfg(not(target_arch = "aarch64"))]
    const FLAGS: (i32, i32) = (0o600_000, 0o404_000);
    let why = |err: std::io::Error| if err.kind() == ErrorKind::NotFound { NO_FILE } else { UNSAFE_FILE };
    let folder = std::fs::OpenOptions::new().read(true).custom_flags(FLAGS.0).open(dir).map_err(why)?;
    let file = std::fs::OpenOptions::new().read(true).custom_flags(FLAGS.1).open(format!("/proc/self/fd/{}/{name}", folder.as_raw_fd())).map_err(why)?;
    let us = crate::daemon::current_uid();
    let (about, around) = (file.metadata().map_err(why)?, folder.metadata().map_err(why)?);
    let ours = about.is_file() && about.uid() == us && about.nlink() == 1;
    if !ours || private && (about.mode() & 0o7777 != 0o600 || around.uid() != us || around.mode() & 0o022 != 0) {
        return Err(UNSAFE_FILE);
    }
    let mut text = String::new();
    file.take(LONGEST_LOGIN as u64).read_to_string(&mut text).map_err(|_| BAD_LOGIN)?;
    let sound = text.len() < LONGEST_LOGIN && serde_json::from_str::<serde_json::Map<String, Value>>(&text).is_ok_and(|login| !login.is_empty());
    if sound { Ok(text) } else { Err(BAD_LOGIN) }
}

/// Where a login put by hand is. While this is held no other process takes it.
struct Kept {
    dir: PathBuf,
    /// What is in the file, as far as this process knows.
    text: std::sync::Mutex<String>,
    _lock: std::fs::File,
}

impl Kept {
    /// Puts back what `agy` renewed in `home`. Anything that is not a login leaves the old one, and so does a new one that somebody
    /// put there meanwhile.
    fn renew(&self, home: &Path) {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut had = self.text.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Ok(new) = text_in(&home.join("antigravity-cli"), LOGIN_FILE, false) else { return };
        if new == *had || text_in(&self.dir, LOGIN_FILE, true).as_deref() != Ok(had.as_str()) {
            return;
        }
        let beside = self.dir.join(".new");
        let _ = std::fs::remove_file(&beside);
        let put = || -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&beside)?;
            file.write_all(new.as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&beside, self.dir.join(LOGIN_FILE))
        };
        if put().is_ok() {
            *had = new;
        } else {
            let _ = std::fs::remove_file(&beside);
            log::warn!("lume-dived: the login of Neon was renewed and could not be put back");
        }
    }
}

/// The login that was put in a folder by hand, in the file that `agy` writes. Nothing of it is ever told.
fn kept(dir: &Path) -> Result<Login, String> {
    use std::os::unix::fs::OpenOptionsExt;
    // Read first: no lock is written where there is no login, nor beside one that others may reach.
    text_in(dir, LOGIN_FILE, true)?;
    let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(dir.join("lock")).map_err(|_| UNSAFE_FILE)?;
    lock.try_lock().map_err(|_| IN_USE)?;
    // Whoever had it may have renewed it.
    let text = text_in(dir, LOGIN_FILE, true)?;
    Ok(Login { id: BY_HAND.into(), text: text.clone(), kept: Some(Kept { dir: dir.into(), text: text.into(), _lock: lock }) })
}

/// An account that Keyper lends. Only when it lends to nobody, or there is no key for it, the one of the folder is looked at.
pub async fn login(address: &str, key: Option<Key>, dir: &Path, spent: Option<&str>) -> Result<Login, String> {
    if let Some(key) = key {
        let lent = lease(address, &key, spent.filter(|id| *id != BY_HAND)).await;
        if lent.as_ref().err().is_none_or(|err| err != SHARING_OFF) {
            return lent;
        }
    }
    // The one before may still be ending.
    for _ in 0..10 {
        match kept(dir) {
            Err(err) if err == IN_USE => tokio::time::sleep(Duration::from_millis(100)).await,
            done => return done,
        }
    }
    Err(IN_USE.into())
}

/// The home of one box, in memory. It goes away with it.
struct Home(PathBuf, Option<Kept>);

impl Home {
    fn new(login: Login) -> Result<Self, String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let all = crate::model_cli::neon_homes()?;
        let ours = format!("{}-", std::process::id());
        // One that a daemon left when it was killed.
        for old in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            if !old.file_name().to_string_lossy().starts_with(&ours) {
                let _ = std::fs::remove_dir_all(old.path());
            }
        }
        let home = Self(all.join(format!("{ours}{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))), login.kept);
        let write = |place: &str, text: &str| -> std::io::Result<()> {
            let file = home.0.join(place);
            std::fs::create_dir_all(file.parent().unwrap_or(&home.0))?;
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(file)?.write_all(text.as_bytes())
        };
        let made = write(&format!("antigravity-cli/{LOGIN_FILE}"), &login.text).and_then(|()| write("work/.agents/agents/dive.md", AGENT));
        made.map_err(|_| NO_BOX)?;
        Ok(home)
    }

    fn renew(&self) {
        if let Some(kept) = &self.1 {
            kept.renew(&self.0);
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        self.renew();
        // What was in the box was told to end a moment ago, and may still write.
        for _ in 0..5 {
            let _ = std::fs::remove_dir_all(&self.0);
            if !self.0.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// `agy` opens the session without a word when it does not find this one, so it proves nothing by itself.
const AGENT: &str = "---\nname: dive\ndescription: Plans the next step on a screen\ntools: []\nexcludeDefaultComponents: true\n---\nYou answer with one JSON object. You have no tool and you never ask for one.\n";

/// All that may come from a session. The rest is a tool, or something nobody has looked at.
const TALK: [&str; 9] = [
    "agent_message_chunk", "agent_thought_chunk", "user_message_chunk", "available_commands_update", "current_mode_update", "config_option_update",
    "session_info_update", "usage_update", "plan",
];

/// An answer as it comes, for whoever acts on it. Once the question failed or was stopped nothing more comes out, what was already
/// here included.
pub struct Pieces {
    comes: mpsc::UnboundedReceiver<String>,
    dead: Arc<AtomicBool>,
}

/// The other end. Let go of before [`Out::ends`], it takes back what nobody has read.
pub struct Out {
    goes: mpsc::UnboundedSender<String>,
    dead: Arc<AtomicBool>,
    whole: bool,
}

pub fn pieces() -> (Out, Pieces) {
    let (goes, comes) = mpsc::unbounded_channel();
    let dead = Arc::new(AtomicBool::new(false));
    (Out { goes, dead: Arc::clone(&dead), whole: false }, Pieces { comes, dead })
}

impl Pieces {
    /// The next piece, or nothing when it is over. A line may be cut anywhere between two of them.
    pub async fn next(&mut self) -> Option<String> {
        let piece = self.comes.recv().await;
        piece.filter(|_| !self.dead.load(Ordering::Acquire))
    }
}

impl Out {
    fn ends(mut self) {
        self.whole = true;
    }
}

impl Drop for Out {
    fn drop(&mut self) {
        if !self.whole {
            self.dead.store(true, Ordering::Release);
        }
    }
}

struct Live {
    // Before its home, which goes away after it.
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    asked: u64,
    /// The session that waits, and its model.
    session: Option<(String, &'static str)>,
    bin: String,
    account: String,
    _door: Door,
    home: Home,
}

impl Live {
    async fn boot(config: &DiveConfig, model: &'static str, spent: Option<&str>) -> Result<Self, String> {
        may_run(config, model)?;
        let bin = crate::model_cli::neon_bin(config);
        let login = crate::session::neon_login(spent).await?;
        let account = login.id.clone();
        let home = Home::new(login)?;
        let door = Door::open(&home.0).map_err(|_| NO_BOX)?;
        let mut child = crate::model_cli::neon(&bin, &home.0)?.spawn().map_err(|_| NO_BOX)?;
        let stdin = child.stdin.take().ok_or(NO_BOX)?;
        let stdout = child.stdout.take().ok_or(NO_BOX)?;
        let mut live = Self { child, stdin, lines: BufReader::new(stdout).lines(), asked: 0, session: None, bin, account, _door: door, home };
        let ready = async {
            let hello = json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false } });
            // One that says nothing at all never came up.
            let says = live.call("initialize", hello, &mut |_| {}).await.map_err(|err| if err == BROKE { NO_BOX.into() } else { err })?;
            if says["agentCapabilities"]["promptCapabilities"]["image"] != true {
                return Err(TURNED_DOWN.to_string());
            }
            live.open(model).await
        };
        tokio::time::timeout(BOOTS_IN, ready).await.map_err(|_| NO_BOX)??;
        Ok(live)
    }

    /// A session with nothing in it.
    async fn open(&mut self, model: &'static str) -> Result<(), String> {
        self.session = None;
        let new = self.call("session/new", json!({ "cwd": crate::model_cli::NEON_WORK, "mcpServers": [] }), &mut |_| {}).await?;
        let id = new["sessionId"].as_str().ok_or(TURNED_DOWN)?.to_string();
        self.call("session/set_model", json!({ "sessionId": id, "modelId": model }), &mut |_| {}).await?;
        self.session = Some((id, model));
        Ok(())
    }

    /// One call, and its answer. `heard` gets what the session says meanwhile. Whatever is wrong ends in an error, and who
    /// has the process then drops it.
    async fn call(&mut self, method: &str, params: Value, heard: &mut (dyn FnMut(&Value) + Send)) -> Result<Value, String> {
        self.asked += 1;
        let mut line = json!({ "jsonrpc": "2.0", "id": self.asked, "method": method, "params": params }).to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.map_err(|_| BROKE)?;
        self.stdin.flush().await.map_err(|_| BROKE)?;
        loop {
            let line = self.lines.next_line().await.ok().flatten().ok_or(BROKE)?;
            let Ok(said) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(what) = said["method"].as_str() {
                let update = &said["params"]["update"];
                let kind = update["sessionUpdate"].as_str().unwrap_or_default();
                // With an id it asks for something: a permission, a file, a terminal.
                if !said["id"].is_null() || what == "session/update" && !TALK.contains(&kind) {
                    let kind: String = if said["id"].is_null() { kind } else { what }.chars().filter(|c| c.is_ascii_alphanumeric() || "_/".contains(*c)).take(40).collect();
                    crate::trace::emit("neon.ended", json!({ "why": "a tool", "kind": kind }));
                    return Err(USED_A_TOOL.into());
                }
                if what == "session/update" {
                    heard(&said["params"]);
                }
            } else if said["id"] == self.asked {
                return if said["error"].is_null() { Ok(said["result"].clone()) } else { Err(why(&said["error"]).into()) };
            }
        }
    }

    async fn ask(&mut self, model: &'static str, frame: &CapturedFrame, text: &str, out: &Out, spent: &mut Spent) -> Result<(), String> {
        if self.session.as_ref().is_none_or(|(_, has)| *has != model) {
            self.open(model).await?;
        }
        // Asked once, it is never used again.
        let (id, _) = self.session.take().ok_or(BROKE)?;
        let prompt = json!([{ "type": "text", "text": text }, { "type": "image", "mimeType": frame.mime_type, "data": frame.base64 }]);
        let mut said = false;
        spent.sent();
        let mut hears = |params: &Value| {
            let update = &params["update"];
            if params["sessionId"] == id.as_str() && update["sessionUpdate"] == "agent_message_chunk" {
                let piece = update["content"]["text"].as_str().unwrap_or_default();
                said |= !piece.trim().is_empty();
                // Whoever acts may have heard enough.
                let _ = out.goes.send(piece.into());
            }
        };
        let ends = self.call("session/prompt", json!({ "sessionId": id, "prompt": prompt }), &mut hears).await?;
        spent.read(&json!({ "type": "result" }));
        self.home.renew();
        if ends["stopReason"] != "end_turn" || !said {
            return Err(TURNED_DOWN.into());
        }
        Ok(())
    }
}

/// What an error is about. Its own words may tell of the account, and stay here.
fn why(error: &Value) -> &'static str {
    let said = error.to_string().to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
    if has(&["resource_exhausted", "quota", "rate limit", "429"]) {
        NO_ROOM
    } else if has(&["unauthenticated", "authentication", "auth_required", "login", "401"]) {
        BAD_LOGIN
    } else {
        TURNED_DOWN
    }
}

/// What a session of its own does not know.
#[derive(Default)]
struct Past {
    /// The last requests, and the plan that each got.
    said: std::collections::VecDeque<(String, String)>,
    /// What became of the actions in the last plan.
    outcome: Option<String>,
    /// The account that has no room.
    spent: Option<String>,
}

/// The process that waits. Whoever starts one, or asks it, holds the slot, so there is one at a time.
#[derive(Clone)]
pub struct Neon {
    slot: Arc<Mutex<Option<Live>>>,
    past: Arc<std::sync::Mutex<Past>>,
    switch: Switch,
}

impl Neon {
    pub(crate) fn new(switch: Switch) -> Self {
        Self { slot: Arc::default(), past: Arc::default(), switch }
    }

    fn past(&self) -> std::sync::MutexGuard<'_, Past> {
        self.past.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn rest(&self) {
        *self.past() = Past::default();
        *self.slot.lock().await = None;
    }

    /// Starts one for the next question, when there is none.
    pub(crate) fn warm(&self, config: &DiveConfig) {
        let (neon, config) = (self.clone(), config.clone());
        tokio::spawn(async move {
            let mut slot = Arc::clone(&neon.slot).lock_owned().await;
            if slot.is_some() {
                return;
            }
            let spent = neon.past().spent.clone();
            match neon.switch.while_on(Live::boot(&config, FAST, spent.as_deref())).await {
                Some(Ok(live)) => *slot = Some(live),
                Some(Err(err)) => log::warn!("lume-dived: Neon did not start: {err}"),
                None => {}
            }
        });
    }

    pub(crate) fn remember(&self, outcome: String) {
        self.past().outcome = Some(outcome);
    }

    pub(crate) fn forget(&self) {
        let mut past = self.past();
        (past.said, past.outcome) = Default::default();
    }

    /// A plan that was read, for the next question to begin with.
    pub(crate) fn answered(&self, asked: &str, plan: &str, outcome: Option<&str>) {
        const KEPT: usize = 4;
        let short = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(400).collect::<String>();
        let mut past = self.past();
        past.said.push_back((short(asked), short(plan)));
        while past.said.len() > KEPT {
            past.said.pop_front();
        }
        past.outcome = outcome.map(String::from);
    }

    fn story(&self) -> String {
        let mut past = self.past();
        let mut story = String::new();
        if !past.said.is_empty() {
            story.push_str("EARLIER IN THIS CONVERSATION, the oldest first. The screen was another one then:\n");
            for (asked, plan) in &past.said {
                story.push_str(&format!("- USER: {asked}\n  YOUR PLAN: {plan}\n"));
            }
        }
        if let Some(outcome) = past.outcome.take() {
            story.push_str(&format!("BEFORE THIS (written by Lume Dive; it holds whatever you said then): {outcome}.\n"));
        }
        story
    }

    /// Asks about one picture for a whole answer, with what was said before.
    pub(crate) async fn ask(&self, config: &DiveConfig, long: bool, frame: &CapturedFrame, prompt: &str, cancel: watch::Receiver<bool>, spent: &mut Spent) -> Result<String, String> {
        const RULE: &str = "You have no tool here: reply with the JSON object alone.\n";
        may_run(config, if long { LONG } else { FAST })?;
        let (out, mut comes) = pieces();
        self.stream(config, long, &format!("{RULE}{}", self.story()), prompt, frame, out, cancel, spent).await?;
        let mut answer = String::new();
        while let Some(piece) = comes.next().await {
            answer.push_str(&piece);
        }
        Ok(answer)
    }

    /// Asks about one picture, and hands the answer on as it comes. `rules` and `request` are all that the model is told. A stop, an
    /// error or a tool ends the process, takes back what `out` still has, and another process starts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn stream(
        &self,
        config: &DiveConfig,
        long: bool,
        rules: &str,
        request: &str,
        frame: &CapturedFrame,
        out: Out,
        mut cancel: watch::Receiver<bool>,
        spent: &mut Spent,
    ) -> Result<(), String> {
        let model = if long { LONG } else { FAST };
        may_run(config, model)?;
        let bin = crate::model_cli::neon_bin(config);
        let text = format!("{rules}{request}");
        let mut slot = Arc::clone(&self.slot).lock_owned().await;
        let work = async {
            let mut live = match slot.take().filter(|live| live.bin == bin) {
                Some(live) => live,
                None => {
                    let old = self.past().spent.clone();
                    Live::boot(config, model, old.as_deref()).await?
                }
            };
            let account = live.account.clone();
            let answer = tokio::time::timeout(ANSWERS_IN, live.ask(model, frame, &text, &out, spent)).await.unwrap_or_else(|_| Err(crate::engine::NO_ANSWER.into()));
            if answer.as_ref().is_err_and(|err| err == NO_ROOM) {
                self.past().spent = Some(account);
            }
            answer.map(|()| live)
        };
        let stopped = async {
            if cancel.wait_for(|stop| *stop).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        let done = tokio::select! {
            biased;
            () = stopped => Err("Cancelled by user.".to_string()),
            done = work => done,
        };
        match done {
            Ok(mut live) => {
                out.ends();
                // The next session is opened now, so that the next question does not wait for it.
                let switch = self.switch.clone();
                tokio::spawn(async move {
                    let opens = async { tokio::time::timeout(BOOTS_IN, live.open(model)).await.is_ok_and(|opened| opened.is_ok()).then_some(live) };
                    *slot = switch.while_on(opens).await.flatten();
                });
                Ok(())
            }
            Err(err) => {
                drop(out);
                drop(slot);
                // Not where the next one would end the same way.
                if ![NOT_HERE, NO_BOX, SHARING_OFF, NO_LEASE, NO_FILE, UNSAFE_FILE, IN_USE, BAD_LOGIN, NO_ROOM].contains(&err.as_str()) {
                    self.warm(config);
                }
                Err(err)
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model_cli::tests::script_at;
    use lume_dive_core::config::DiveEngine;
    use std::os::unix::fs::PermissionsExt;

    const LOGIN: &str = "invented-google-login-7f3a";

    impl Login {
        pub(crate) fn invented() -> Self {
            Self { id: "conta-1".into(), text: LOGIN.into(), kept: None }
        }
    }

    /// An `agy` that writes down what it hears. `on_prompt` is what it does with a question, with `$id` and `$s`.
    pub(crate) struct FakeAgy {
        pub(crate) config: DiveConfig,
        dir: PathBuf,
    }

    /// A box that only says where things are, for a machine without one.
    const NO_WALLS: &str = "#!/bin/sh\nwhile [ $# -gt 0 ]; do case $1 in --) shift; break;; --setenv) shift 3;; --ro-bind) [ \"$3\" = /agy ] && agy=$2; shift 3;; --bind) [ \"$3\" = /casa ] && casa=$2; shift 3;; *) shift;; esac; done\n\
        while [ $# -gt 0 ] && [ \"$1\" != -- ]; do shift; done\nshift; [ \"$1\" = /agy ] || exit 9\nshift; cd \"$casa/work\" || exit 9\nHOME=$casa exec \"$agy\" \"$@\"\n";
    pub(crate) const SAYS: &str = r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"'$s'","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"{\"say\":\"oi\"}"}}}}'
        echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'"#;

    impl FakeAgy {
        pub(crate) fn new(name: &str, on_prompt: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lume-dived-neon-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let heard = dir.join("heard").display().to_string();
            script_at(&dir.join("agy"), &format!(
                "#!/bin/sh\necho \"boot $* HOME=$HOME\" >> {heard}\necho \"pid $$\" >> {heard}\nwhile read -r line; do\nprintf '%s\\n' \"$line\" >> {heard}\nid=${{line#*\\\"id\\\":}}; id=${{id%%[,\\}}]*}}\n\
                 case $line in\n*'\"method\":\"session/prompt\"'*) {on_prompt};;\n\
                 *'\"method\":\"initialize\"'*) echo '{{\"id\":'$id',\"result\":{{\"agentCapabilities\":{{\"promptCapabilities\":{{\"image\":true}}}}}}}}';;\n\
                 *'\"method\":\"session/new\"'*) n=$((n+1)); s=s$n; echo '{{\"id\":'$id',\"result\":{{\"sessionId\":\"'$s'\"}}}}'; echo '{{\"method\":\"session/update\",\"params\":{{\"sessionId\":\"'$s'\",\"update\":{{\"sessionUpdate\":\"available_commands_update\",\"availableCommands\":[]}}}}}}';;\n\
                 *'\"method\":\"session/set_model\"'*) echo '{{\"id\":'$id',\"result\":{{}}}}';;\nesac\ndone\n"
            ));
            script_at(&dir.join("bwrap"), NO_WALLS);
            crate::session::NEON_BOX.with(|at| *at.borrow_mut() = dir.join("bwrap").display().to_string());
            crate::session::NEON_PLACE.with(|at| *at.borrow_mut() = Ok(()));
            let config = DiveConfig { engine: DiveEngine::Gemini, neon: true, agy_bin: Some(dir.join("agy").display().to_string()), ..DiveConfig::default() };
            Self { config, dir }
        }

        pub(crate) fn heard(&self) -> Vec<String> {
            std::fs::read_to_string(self.dir.join("heard")).unwrap_or_default().lines().map(String::from).collect()
        }

        /// Whether the `first` processes have ended.
        async fn ended(&self, first: usize) -> bool {
            let pids: Vec<String> = self.heard().iter().filter_map(|line| line.strip_prefix("pid ").map(String::from)).take(first).collect();
            let runs = |pid: &String| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.contains(") Z "));
            for _ in 0..40 {
                if !pids.is_empty() && !pids.iter().any(runs) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }

        fn count(&self, what: &str) -> usize {
            self.heard().iter().filter(|line| line.contains(what)).count()
        }
    }

    pub(crate) fn frame() -> CapturedFrame {
        CapturedFrame { mime_type: "image/jpeg".into(), base64: "Zm90bw==".into(), width: 100, height: 100, ..CapturedFrame::default() }
    }

    async fn ask(neon: &Neon, config: &DiveConfig, text: &str) -> Result<String, String> {
        let (_going, cancel) = watch::channel(false);
        neon.ask(config, false, &frame(), text, cancel, &mut Spent::default()).await
    }

    #[tokio::test]
    async fn one_process_answers_each_question_in_a_session_with_one_picture() {
        let agy = FakeAgy::new("answers", SAYS);
        let neon = Neon::new(Switch::new(true));
        neon.warm(&agy.config);
        for text in ["primeiro", "segundo", "terceiro"] {
            assert_eq!(ask(&neon, &agy.config, text).await, Ok("{\"say\":\"oi\"}".to_string()));
            neon.answered(text, "{\"say\":\"oi\"}", None);
        }
        let prompts: Vec<Value> = agy.heard().iter().filter(|line| line.contains("session/prompt")).map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!((agy.count("boot "), prompts.len()), (1, 3));
        for (n, prompt) in prompts.iter().enumerate() {
            let parts = prompt["params"]["prompt"].as_array().unwrap();
            assert_eq!((prompt["params"]["sessionId"].as_str(), parts.iter().filter(|part| part["type"] == "image").count()), (Some(format!("s{}", n + 1).as_str()), 1));
        }
        assert!(prompts[2]["params"]["prompt"][0]["text"].as_str().unwrap().contains("USER: primeiro"), "it is told in words");
        assert_eq!(agy.count(FAST), agy.count("session/set_model"));
        assert_eq!(agy.heard()[0].split(" HOME=").next(), Some("boot acp --disable-telemetry --agent dive"));
        assert_eq!(agy.count(LOGIN), 0);
        let home = PathBuf::from(agy.heard()[0].split("HOME=").nth(1).unwrap());
        let login = home.join("antigravity-cli/antigravity-oauth-token");
        assert_eq!((std::fs::read_to_string(&login).unwrap().as_str(), std::fs::metadata(&login).unwrap().permissions().mode() & 0o777), (LOGIN, 0o600));
        neon.rest().await;
        assert!(!home.exists(), "the login goes with the process");
    }

    #[tokio::test]
    async fn a_tool_or_a_question_for_one_ends_the_process_and_its_answer() {
        let update = |kind: &str| format!(r#"echo '{{"method":"session/update","params":{{"sessionId":"'$s'","update":{{"sessionUpdate":"{kind}","title":"run rm"}}}}}}'"#);
        let asks = |method: &str| format!(r#"echo '{{"id":77,"method":"{method}","params":{{}}}}'"#);
        let bad = [update("tool_call"), update("tool_call_update"), update("something_new"), update(""), asks("session/request_permission"), asks("fs/read_text_file"), asks("terminal/create")];
        for (n, does) in bad.iter().enumerate() {
            let agy = FakeAgy::new(&format!("tool-{n}"), &format!("{does}\n{SAYS}"));
            let neon = Neon::new(Switch::new(true));
            assert_eq!(ask(&neon, &agy.config, "oi").await, Err(USED_A_TOOL.to_string()), "{does}");
            assert_eq!(ask(&neon, &agy.config, "oi").await, Err(USED_A_TOOL.to_string()), "{does}");
            assert!(agy.count("boot ") >= 2, "another process each time");
            neon.rest().await;
            assert!(agy.ended(usize::MAX).await, "{does}");
        }
    }

    #[tokio::test]
    async fn nothing_starts_without_the_option_the_place_a_gemini_and_the_box() {
        let agy = FakeAgy::new("refuses", SAYS);
        let neon = Neon::new(Switch::new(true));
        let off = DiveConfig { neon: false, ..agy.config.clone() };
        assert_eq!(ask(&neon, &off, "oi").await, Err(NOT_CHOSEN.to_string()));
        assert_eq!(ask(&neon, &DiveConfig { engine: DiveEngine::Claude, ..agy.config.clone() }, "oi").await, Err(NOT_CHOSEN.to_string()));
        assert_eq!(may_run(&agy.config, "claude-opus-5"), Err(OTHER_MODEL.to_string()));
        crate::session::NEON_PLACE.with(|at| *at.borrow_mut() = Err(NOT_HERE.into()));
        neon.warm(&agy.config);
        assert_eq!(ask(&neon, &agy.config, "oi").await, Err(NOT_HERE.to_string()));
        crate::session::NEON_PLACE.with(|at| *at.borrow_mut() = Ok(()));
        script_at(&agy.dir.join("bwrap"), "#!/bin/sh\nexit 1\n");
        assert_eq!(ask(&neon, &agy.config, "oi").await, Err(NO_BOX.to_string()));
        crate::session::NEON_BOX.with(|at| *at.borrow_mut() = agy.dir.join("nothing").display().to_string());
        assert_eq!(ask(&neon, &agy.config, "oi").await, Err(NO_BOX.to_string()));
        assert!(agy.heard().is_empty(), "{:?}", agy.heard());
    }

    #[test]
    fn only_a_marked_machine_of_tests_is_the_place() {
        let dir = std::env::temp_dir().join(format!("lume-dived-neon-mark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mark, link) = (dir.join("mark"), dir.join("link"));
        let _ = (std::fs::remove_file(&mark), std::fs::remove_file(&link));
        assert!(place(&mark, "lumeos-t3").is_err());
        std::fs::write(&mark, "").unwrap();
        std::fs::set_permissions(&mark, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(place(&mark, "dive-brincar\n").is_ok());
        for other in ["dive-brincar2", "x-dive-brincar", "dive", "lumeos", "my-lumeos-t3"] {
            assert!(place(&mark, other).is_err(), "{other}");
        }
        assert!(place(&mark, "lumeos-t3\n").is_ok() && place(&mark, "gr08").is_err() && place(&mark, "").is_err());
        std::os::unix::fs::symlink(&mark, &link).unwrap();
        assert!(place(&link, "lumeos-t3").is_err() && place(&dir, "lumeos-t3").is_err());
        std::fs::set_permissions(&mark, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(place(&mark, "lumeos-t3").is_err());
        assert!(!DiveConfig::default().neon);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_stop_ends_the_question_at_once() {
        let agy = FakeAgy::new("stop", "sleep 30");
        let neon = Neon::new(Switch::new(true));
        let (stop, cancel) = watch::channel(false);
        let (frame, mut spent) = (frame(), Spent::default());
        let (done, ()) = tokio::join!(neon.ask(&agy.config, false, &frame, "oi", cancel, &mut spent), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stop.send(true).unwrap();
        });
        assert_eq!(done, Err("Cancelled by user.".to_string()));
        assert_eq!(agy.count("session/prompt"), 1, "it was asked");
        assert!(agy.ended(1).await, "nothing is left of the one that was asked");
        neon.rest().await;
    }

    async fn streams(neon: &Neon, config: &DiveConfig, cancel: watch::Receiver<bool>) -> (Result<(), String>, Pieces) {
        let (out, comes) = pieces();
        (neon.stream(config, false, "RULES\n", "pedido", &frame(), out, cancel, &mut Spent::default()).await, comes)
    }

    #[tokio::test]
    async fn an_answer_comes_in_pieces_while_it_is_written() {
        let says = |text: &str| format!(r#"echo '{{"method":"session/update","params":{{"sessionId":"'$s'","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"{text}"}}}}}}}}'"#);
        let ends = r#"echo '{"id":'$id',"result":{"stopReason":"end_turn"}}'"#;
        let agy = FakeAgy::new("pieces", &format!("{}\nsleep 1\n{}\n{ends}", says("click 5"), says("00 250\\n")));
        let neon = Neon::new(Switch::new(true));
        let (_going, cancel) = watch::channel(false);
        let (out, mut comes) = pieces();
        let (frame, mut spent) = (frame(), Spent::default());
        let (done, first) = tokio::join!(neon.stream(&agy.config, false, "RULES\n", "pedido", &frame, out, cancel, &mut spent), async {
            let first = comes.next().await;
            (first, std::time::Instant::now())
        });
        assert_eq!((done, first.0.as_deref()), (Ok(()), Some("click 5")));
        assert!(first.1.elapsed() > Duration::from_millis(500), "it did not wait for the end");
        assert_eq!((comes.next().await.as_deref(), comes.next().await), (Some("00 250\n"), None));
        let sent = agy.heard().into_iter().find(|line| line.contains("session/prompt")).unwrap();
        assert!(sent.contains(r#""text":"RULES\npedido""#), "it is told nothing else: {sent}");
        neon.rest().await;
    }

    #[tokio::test]
    async fn after_a_tool_or_a_stop_no_piece_comes_out_not_even_one_that_waits() {
        let tool = r#"echo '{"method":"session/update","params":{"sessionId":"'$s'","update":{"sessionUpdate":"tool_call"}}}'"#;
        let agy = FakeAgy::new("pieces-tool", &SAYS.replacen("\n", &format!("\n{tool}\n"), 1));
        let neon = Neon::new(Switch::new(true));
        let (_going, cancel) = watch::channel(false);
        let (done, mut comes) = streams(&neon, &agy.config, cancel).await;
        assert_eq!((done, comes.next().await), (Err(USED_A_TOOL.to_string()), None));
        neon.rest().await;

        let agy = FakeAgy::new("pieces-stop", &SAYS.replacen('\n', "\nsleep 30\n", 1));
        let neon = Neon::new(Switch::new(true));
        let (stop, cancel) = watch::channel(false);
        let ((done, mut comes), ()) = tokio::join!(streams(&neon, &agy.config, cancel), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            stop.send(true).unwrap();
        });
        assert_eq!((done, comes.next().await), (Err("Cancelled by user.".to_string()), None));
        assert!(agy.ended(1).await);
        neon.rest().await;
        // Whoever asks may be let go of too.
        let (out, mut comes) = pieces();
        out.goes.send("click 1 1\n".into()).unwrap();
        drop(out);
        assert_eq!(comes.next().await, None);
    }

    #[tokio::test]
    async fn an_account_without_room_is_told_and_not_asked_again() {
        let agy = FakeAgy::new("quota", r#"echo '{"id":'$id',"error":{"code":-32603,"message":"RESOURCE_EXHAUSTED for someone@example.com"}}'"#);
        let neon = Neon::new(Switch::new(true));
        assert_eq!(ask(&neon, &agy.config, "oi").await, Err(NO_ROOM.to_string()));
        assert_eq!(neon.past().spent.as_deref(), Some("conta-1"));
        assert_eq!(agy.count("boot "), 1);
    }

    #[tokio::test]
    async fn keyper_lends_an_account_and_no_word_of_it_is_shown() {
        use tokio::io::AsyncReadExt;
        let key = Key::invented("invented-key-0123456789");
        for (answer, want) in [
            (format!(r#"{{"enabled":true,"account":{{"id":"a","name":"n","tokenJson":"{LOGIN}"}}}}"#), Ok(())),
            (r#"{"enabled":false}"#.into(), Err(SHARING_OFF)),
            (r#"{"enabled":true,"account":null}"#.into(), Err(NO_ROOM)),
            (r#"{"enabled":true,"account":{"id":"a","name":"n","tokenJson":null}}"#.into(), Err(NO_LEASE)),
            ("no".into(), Err(NO_LEASE)),
        ] {
            let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", port.local_addr().unwrap());
            let serve = async {
                let (mut call, _) = port.accept().await.unwrap();
                let mut asked = String::new();
                while !asked.contains("\"failed\"") || !asked.ends_with('}') {
                    let mut some = [0; 4096];
                    let n = call.read(&mut some).await.unwrap();
                    assert!(n > 0, "{asked}");
                    asked.push_str(&String::from_utf8_lossy(&some[..n]));
                }
                call.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await.unwrap();
                asked
            };
            let (lent, asked) = tokio::join!(lease(&address, &key, Some("conta-0")), serve);
            assert!(asked.starts_with("POST /v1/google/lease ") && asked.to_lowercase().contains("authorization: bearer invented-key-0123456789") && asked.contains("conta-0"), "{asked}");
            assert!(!format!("{lent:?}").contains(LOGIN));
            assert_eq!(lent.map(|login| assert_eq!(login.text, LOGIN)), want.map_err(String::from));
        }
        assert!(lease("http://127.0.0.1:1", &key, None).await.is_err_and(|err| err == NO_LEASE));
    }

    /// A folder with an invented login in it.
    fn folder(name: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dived-neon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        put(&dir, text);
        dir
    }

    fn put(dir: &Path, text: &str) {
        std::fs::write(dir.join(LOGIN_FILE), text).unwrap();
        std::fs::set_permissions(dir.join(LOGIN_FILE), std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    /// It, once it is let go of: a process that another test starts at that moment has the lock too, until it runs its program.
    fn free(dir: &Path) -> Login {
        for _ in 0..20 {
            if let Ok(login) = kept(dir) {
                return login;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("it stays taken");
    }

    fn token(n: usize) -> String {
        format!("{{\"token\":\"{LOGIN}-{n}\"}}\n")
    }

    #[test]
    fn a_login_put_by_hand_is_taken_only_from_a_file_of_the_user_alone() {
        let dir = folder("kept", &token(1));
        let (file, link) = (dir.join(LOGIN_FILE), dir.with_extension("link"));
        let said = |path: &Path| kept(path).map(|_| ()).unwrap_err();
        for open in [0o644, 0o640, 0o660, 0o400, 0o700, 0o604] {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(open)).unwrap();
            assert_eq!(said(&dir), UNSAFE_FILE, "{open:o}");
        }
        assert!(!dir.join("lock").exists());
        put(&dir, &token(1));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(said(&dir), UNSAFE_FILE, "others may put one there");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let login = kept(&dir).unwrap();
        assert_eq!((login.text.clone(), format!("{login:?}")), (token(1), "Login".to_string()), "as it is, and never told");
        assert_eq!(said(&dir), IN_USE, "one at a time");
        drop(login);
        drop(free(&dir));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert_eq!(said(&link), UNSAFE_FILE);
        for bad in ["", "{}", "[1]", LOGIN, &format!("{{\"token\":\"{}\"}}", "x".repeat(LONGEST_LOGIN))] {
            put(&dir, bad);
            assert_eq!(said(&dir), BAD_LOGIN);
        }
        std::fs::remove_file(&file).unwrap();
        assert_eq!(said(&dir), NO_FILE);
        std::os::unix::fs::symlink("/etc/passwd", &file).unwrap();
        assert_eq!(said(&dir), UNSAFE_FILE);
        let _ = (std::fs::remove_dir_all(dir), std::fs::remove_file(link));
    }

    #[test]
    fn only_a_sound_renewed_login_goes_back() {
        let dir = folder("back", &token(1));
        let at = dir.join(LOGIN_FILE);
        let read = || std::fs::read_to_string(&at).unwrap();
        let home = Home::new(free(&dir)).unwrap();
        let inside = home.0.join("antigravity-cli");
        for bad in ["", "{", "[]", "{}", "words"] {
            std::fs::write(inside.join(LOGIN_FILE), bad).unwrap();
            home.renew();
            assert_eq!(read(), token(1), "{bad}");
        }
        // One that is written by its name again, and not in place.
        std::fs::remove_file(inside.join(LOGIN_FILE)).unwrap();
        home.renew();
        assert_eq!(read(), token(1));
        std::fs::write(inside.join(LOGIN_FILE), token(2)).unwrap();
        home.renew();
        assert_eq!((read(), std::fs::metadata(&at).unwrap().permissions().mode() & 0o7777), (token(2), 0o600));
        // A link of the box leads to nothing out here, be it the file or its folder.
        let other = folder("other", &token(9));
        std::fs::remove_file(inside.join(LOGIN_FILE)).unwrap();
        std::os::unix::fs::symlink(other.join(LOGIN_FILE), inside.join(LOGIN_FILE)).unwrap();
        home.renew();
        std::fs::remove_dir_all(&inside).unwrap();
        std::os::unix::fs::symlink(&other, &inside).unwrap();
        home.renew();
        assert_eq!(read(), token(2));
        // The last one goes back when the box ends, and nothing else is left there.
        std::fs::remove_file(&inside).unwrap();
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join(LOGIN_FILE), token(3)).unwrap();
        drop(home);
        assert_eq!(read(), token(3));
        // One that was put there meanwhile stays.
        let home = Home::new(free(&dir)).unwrap();
        put(&dir, &token(7));
        std::fs::write(home.0.join("antigravity-cli").join(LOGIN_FILE), token(4)).unwrap();
        drop(home);
        assert_eq!(read(), token(7));
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [LOGIN_FILE, "lock"]);
        let _ = (std::fs::remove_dir_all(dir), std::fs::remove_dir_all(other));
    }

    #[tokio::test]
    async fn the_file_is_only_for_when_keyper_lends_nothing() {
        use tokio::io::AsyncReadExt;
        let dir = folder("instead", &token(1));
        let key = || Some(Key::invented("invented-key-0123456789"));
        for (answer, want) in [
            (r#"{"enabled":true,"account":{"id":"a","name":"n","tokenJson":"x"}}"#, Ok("a")),
            (r#"{"enabled":true,"account":null}"#, Err(NO_ROOM)),
            (r#"{"enabled":false}"#, Ok(BY_HAND)),
        ] {
            let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = format!("http://{}", port.local_addr().unwrap());
            let serve = async {
                let (mut call, _) = port.accept().await.unwrap();
                let mut asked = String::new();
                while !asked.contains("\"failed\"") || !asked.ends_with('}') {
                    let mut some = [0; 4096];
                    let n = call.read(&mut some).await.unwrap();
                    assert!(n > 0, "{asked}");
                    asked.push_str(&String::from_utf8_lossy(&some[..n]));
                }
                assert!(!asked.contains(BY_HAND), "Keyper does not know that one");
                call.write_all(format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await.unwrap();
            };
            let (got, ()) = tokio::join!(login(&address, key(), &dir, Some(BY_HAND)), serve);
            assert_eq!(got.map(|login| login.id), want.map(String::from).map_err(String::from));
        }
        let nobody = "http://127.0.0.1:1";
        assert_eq!(login(nobody, key(), &dir, None).await.map(|_| ()), Err(NO_LEASE.to_string()), "nobody said that it lends none");
        assert_eq!(login(nobody, None, &dir, None).await.unwrap().id, BY_HAND);
        let has = login(nobody, None, &dir, None).await.unwrap();
        assert_eq!(login(nobody, None, &dir, None).await.map(|_| ()), Err(IN_USE.to_string()));
        drop(has);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(login(nobody, None, &dir, None).await.map(|_| ()), Err(NO_FILE.to_string()));
    }

    /// Run by hand where there is a `bwrap`: `--ignored`. What is inside looks for all that must not be there.
    #[tokio::test]
    #[ignore = "needs bwrap"]
    async fn the_real_box_holds_nothing_of_this_machine_and_ends_whole() {
        looks_around(true).await;
        // The same look without the box finds it all, so it does look.
        looks_around(false).await;
    }

    async fn looks_around(boxed: bool) {
        use tokio::io::AsyncReadExt;
        let agy = FakeAgy::new("walls", SAYS);
        let runtime = std::env::temp_dir().join(format!("lume-dived-neon-run-{}", std::process::id()));
        std::fs::create_dir_all(&runtime).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(runtime.join("lume-dive.sock")).unwrap();
        std::fs::write(runtime.join("secret"), "x").unwrap();
        // One stands for Keyper, at its own port, and one for Google.
        let keyper = tokio::net::TcpListener::bind("127.0.0.1:14746").await.expect("no Keyper runs where this is tested");
        assert!(tokio::net::TcpStream::connect("127.0.0.1:14746").await.is_ok(), "it can be reached from out here");
        keyper.accept().await.unwrap();
        let google = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        crate::neon_door::GOOGLE.set(Some(google.local_addr().unwrap()));
        let looks = r#"#!/bin/bash
read -r line
found=
for at in RUNTIME /run/user /run/dbus /home /root /tmp/.X11-unix /etc/passwd /etc/shadow /sys /var; do [ -e $at ] && found="$found $at"; done
[ -e "${DBUS_SESSION_BUS_ADDRESS#unix:path=}" ] && found="$found bus"
for var in WAYLAND_DISPLAY DISPLAY XDG_RUNTIME_DIR LUME_DIVE_SOCK SSH_AUTH_SOCK LEAKS; do [ -n "${!var}" ] && found="$found $var"; done
(exec 3<>/dev/tcp/127.0.0.1/14746) 2>/dev/null && found="$found keyper"
call() { [ -n "$HTTPS_PROXY" ] || return; exec 3<>/dev/tcp/127.0.0.1/${HTTPS_PROXY##*:}; printf 'CONNECT %s HTTP/1.1\r\n\r\n' "$1" >&3; read -r _ said _ <&3; }
call 127.0.0.1:14746; near=$said
call oauth2.googleapis.com:443; read -r _ <&3; read -r word <&3
setsid sh -c 'for i in $(seq 200); do echo x >> $HOME/work/beat; sleep 0.05; done' &
echo "$(ls -A $HOME | tr '\n' ' ')/$found/ $HOME cards=$(grep -c : /proc/net/dev) keyper=$near google=$said $word" > $HOME/work/seen
exec sleep 15
"#;
        script_at(&agy.dir.join("agy"), &looks.replace("RUNTIME", &format!("{0}/lume-dive.sock {0}/secret", runtime.display())));
        let home = Home::new(Login::invented()).unwrap();
        let _door = Door::open(&home.0).unwrap();
        crate::session::NEON_BOX.with(|at| *at.borrow_mut() = if boxed { "/usr/bin/bwrap".into() } else { agy.dir.join("bwrap").display().to_string() });
        let mut command = crate::model_cli::neon(&crate::model_cli::neon_bin(&agy.config), &home.0).unwrap();
        // Even what the box itself is given stays out of it.
        let mut child = command.env("LEAKS", "x").spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"x\n").await.unwrap();
        let (seen, beat) = (home.0.join("work/seen"), home.0.join("work/beat"));
        let mut call = None;
        if boxed {
            let (mut came, _) = tokio::time::timeout(Duration::from_secs(10), google.accept()).await.expect("the box came up").unwrap();
            came.write_all(b"oi\n").await.unwrap();
            call = Some(came);
        }
        let beats = || std::fs::metadata(&beat).map_or(0, |m| m.len());
        for _ in 0..100 {
            if beats() > 4 && std::fs::read_to_string(&seen).is_ok_and(|seen| seen.contains('\n')) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let saw = std::fs::read_to_string(&seen).unwrap();
        println!("boxed {boxed}: {saw}");
        let called = tokio::time::timeout(Duration::from_millis(200), keyper.accept()).await.is_ok();
        assert!(beats() > 4);
        drop(child);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let last = beats();
        tokio::time::sleep(Duration::from_millis(500)).await;
        // It is in a session of its own, so to end the group alone would not reach it.
        let outlived = beats() != last;
        assert_eq!((called, outlived), (!boxed, !boxed), "Keyper was called, something outlived it");
        if let Some(mut call) = call {
            assert_eq!(saw, "antigravity-cli door work // /casa cards=1 keyper=403 google=200 oi\n");
            assert_eq!(call.read(&mut [0; 8]).await.unwrap_or(0), 0);
        } else {
            for thing in ["lume-dive.sock", "secret", "/etc/passwd", "LEAKS", " keyper/"] {
                assert!(saw.contains(thing), "{thing}: {saw}");
            }
        }
        crate::neon_door::GOOGLE.set(None);
        let _ = std::fs::remove_dir_all(runtime);
    }
}
