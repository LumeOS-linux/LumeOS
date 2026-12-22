// SPDX-License-Identifier: GPL-3.0-or-later
//! The only place where Dive starts a model.
//!
//! A model reads whatever is on the screen, so it must be harmless even when it obeys a hostile
//! page. What it can do is a list of what is allowed, enforced by the CLI and not by the prompt:
//! no built-in tool at all (no shell, files or web), no settings, hooks, plugins or MCP servers of
//! the user, an empty folder and a minimal environment. At most it reaches Dive's own MCP tools,
//! which the daemon checks one by one.
//!
//! Gemini stays off: `agy` 1.6.1 has no option that lists the tools a session may use, so nothing
//! guarantees it stays away from the shell and from the user's own MCP servers.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use lume_dive_core::config::{DiveConfig, DiveEngine};
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, watch};

use crate::outlet::Told;

/// What a model may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// Nothing: it answers, and Dive acts.
    Nothing,
    /// Dive's own MCP tools.
    /// They work only while the turn that began with this generation runs.
    DiveTools { turn: u64 },
}

/// The MCP tools a model may call. A new one is out until it is added here.
pub const DIVE_TOOLS: [&str; 7] = [
    "dive_context",
    "dive_see",
    "dive_guide",
    "dive_clear_overlay",
    "dive_act_batch",
    "dive_open",
    "dive_window_action",
];

/// All a model process gets from the environment: where its login is and how to reach the network.
const ENVIRONMENT: [&str; 18] = [
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
];

/// Marks a model process and everything it starts, with the turn it may act in (see `peer.rs`).
pub const MARK: &str = "LUME_DIVE_MODEL";

/// The `claude` of the user's settings.
pub fn claude_bin(config: &DiveConfig) -> String {
    config.resolved_bin(DiveEngine::Claude)
}

/// A `claude --print` that can do only what `reach` says. The caller adds the model, the prompt and
/// the stream formats.
pub fn claude(bin: &str, reach: Reach) -> Result<Command, String> {
    crate::session::program(bin)?;
    let mut cmd = Command::new(bin);
    let servers = match reach {
        Reach::Nothing => json!({}),
        Reach::DiveTools { turn } => {
            let exe = crate::peer::own_exe().ok_or("cannot find lume-dived")?;
            json!({ "lume-dive": { "command": exe.to_string_lossy(), "args": ["--mcp"], "env": mcp_environment(turn) } })
        }
    };
    cmd.args(["--print", "--strict-mcp-config", "--mcp-config", &json!({ "mcpServers": servers }).to_string()])
        .args(["--tools", "", "--setting-sources", "", "--disable-slash-commands", "--no-chrome"])
        // A second lock: with it the CLI itself refuses to skip its permission checks.
        .arg("--restricted")
        // Whatever is not allowed is refused at once: nobody is there to answer a question.
        .args(["--no-session-persistence", "--permission-mode", "dontAsk"]);
    if reach != Reach::Nothing {
        let allowed = DIVE_TOOLS.map(|tool| format!("mcp__lume-dive__{tool}")).join(",");
        cmd.arg(format!("--allowedTools={allowed}"));
    }
    cmd.env_clear()
        .envs(ENVIRONMENT.iter().filter_map(|name| Some((name, std::env::var_os(name)?))))
        .env(MARK, mark(reach))
        // The seven tools go to the model as they are, not behind a search it does not have.
        .env("ENABLE_TOOL_SEARCH", "false")
        .current_dir(empty_dir()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(cmd)
}

/// Why nothing more goes to a model, or no model starts.
pub(crate) const OVER: &str = "the list of private apps changed";

/// Holds every model that knows one version of the user's list of private apps. When the list changes it
/// is over: nothing more is written to them, no other starts, and [`Leash::end`] returns when all are gone.
#[derive(Clone)]
pub(crate) struct Leash(Arc<watch::Sender<Held>>);

#[derive(Default)]
struct Held {
    over: bool,
    alive: usize,
}

/// Something that is alive under a [`Leash`], until it is dropped.
pub(crate) struct Hold(Leash);

impl Default for Leash {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(Held::default())))
    }
}

impl Leash {
    pub(crate) fn is_over(&self) -> bool {
        self.0.borrow().over
    }

    /// Returns when it is over.
    pub(crate) async fn over(&self) {
        let _ = self.0.subscribe().wait_for(|held| held.over).await;
    }

    /// `None` once it is over.
    pub(crate) fn hold(&self) -> Option<Hold> {
        self.0.send_if_modified(|held| {
            held.alive += usize::from(!held.over);
            !held.over
        })
        .then(|| Hold(self.clone()))
    }

    /// From this call on nothing is written to a model.
    pub(crate) fn cut(&self) {
        self.0.send_modify(|held| held.over = true);
    }

    /// Ends all of them and waits until they are gone. `false` when one is still there after a while.
    pub(crate) async fn end(&self) -> bool {
        const PATIENCE: Duration = Duration::from_secs(5);
        self.cut();
        let mut held = self.0.subscribe();
        tokio::time::timeout(PATIENCE, held.wait_for(|held| held.alive == 0)).await.is_ok()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.0.send_modify(|held| held.alive -= 1);
    }
}

/// A model that runs. It is killed when this is dropped, and when its [`Leash`] is over.
pub(crate) struct Model {
    stdin: Option<ChildStdin>,
    leash: Leash,
    kill: Option<oneshot::Sender<()>>,
    /// How it left, until somebody asked.
    left: Option<oneshot::Receiver<io::Result<ExitStatus>>>,
}

/// Starts under `leash` what `spawn` spawns, a command of [`claude`]. Once the leash is over `spawn` is not called.
pub(crate) fn start(spawn: impl FnOnce() -> io::Result<Child>, leash: &Leash) -> Result<(Model, ChildStdout, Option<ChildStderr>), String> {
    let hold = leash.hold().ok_or(OVER)?;
    let mut child = spawn().map_err(|e| format!("cannot start claude: {e}"))?;
    let stdin = Some(child.stdin.take().ok_or("claude has no stdin")?);
    let stdout = child.stdout.take().ok_or("claude has no stdout")?;
    let stderr = child.stderr.take();
    let (kill, killed) = oneshot::channel::<()>();
    let (gone, left) = oneshot::channel();
    let end = leash.clone();
    tokio::spawn(async move {
        let _hold = hold;
        let status = tokio::select! {
            status = child.wait() => status,
            // asked for, or its owner is gone
            _ = killed => stop(&mut child).await,
            () = end.over() => stop(&mut child).await,
        };
        let _ = gone.send(status);
    });
    Ok((Model { stdin, leash: leash.clone(), kill: Some(kill), left: Some(left) }, stdout, stderr))
}

async fn stop(child: &mut Child) -> io::Result<ExitStatus> {
    let _ = child.start_kill();
    child.wait().await
}

impl Model {
    /// The one way anything is written to a model: a line, unless the list of private apps changed. That is
    /// looked at right before each write of it, so a long one (a picture) stops in the middle.
    pub(crate) async fn say(&mut self, told: &Told) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("nothing more goes to this model")?;
        let line = told.line().ok_or(OVER)?;
        let write = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.write_all(b"\n").await?;
            stdin.flush().await
        };
        tokio::select! {
            biased;
            () = self.leash.over() => Err(OVER.into()),
            sent = write => sent.map_err(|e| e.to_string()),
        }
    }

    /// The same for a request the user may stop: `None` when it was, and then nothing goes.
    pub(crate) async fn say_unless(&mut self, told: &Told, stopped: &mut watch::Receiver<bool>) -> Option<Result<(), String>> {
        tokio::select! {
            biased;
            Ok(_) = stopped.wait_for(|stopped| *stopped) => None,
            sent = self.say(told) => Some(sent),
        }
    }

    /// It was told all: its input ends.
    pub(crate) fn no_more(&mut self) {
        self.stdin = None;
    }

    /// Kills it and returns when it is gone.
    pub(crate) async fn kill(mut self) {
        self.kill = None;
        if let Some(left) = self.left.take() {
            let _ = left.await;
        }
    }

    /// Returns when it leaves by itself.
    pub(crate) async fn left(&mut self) -> Option<ExitStatus> {
        let status = self.left.as_mut()?.await;
        self.left = None;
        status.ok()?.ok()
    }
}

fn mark(reach: Reach) -> String {
    match reach {
        Reach::Nothing => "none".into(),
        Reach::DiveTools { turn } => turn.to_string(),
    }
}

/// What `lume-dived --mcp` needs to find the daemon.
fn mcp_environment(turn: u64) -> serde_json::Value {
    let mut env = serde_json::Map::new();
    env.insert(MARK.into(), json!(turn.to_string()));
    for name in ["XDG_RUNTIME_DIR", "LUME_DIVE_SOCK"] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.into(), json!(value));
        }
    }
    env.into()
}

/// A folder of the daemon with nothing in it, so no project file reaches a model.
fn empty_dir() -> Result<PathBuf, String> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("lume-dive-model"),
        // shared with other users, so the name is ours
        None => std::env::temp_dir().join(format!("lume-dive-model-{}", crate::daemon::current_uid())),
    };
    empty_dir_at(&dir).map_err(|e| format!("cannot prepare {}: {e}", dir.display()))?;
    Ok(dir)
}

fn empty_dir_at(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let found = std::fs::symlink_metadata(dir)?;
    let mine = found.uid() == std::fs::metadata("/proc/self")?.uid();
    if !(found.is_dir() && mine) {
        return Err(std::io::Error::other("not a folder of this user"));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if std::fs::read_dir(dir)?.next().is_some() {
        return Err(std::io::Error::other("it must be empty"));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::{code_in, without_tests};

    /// A CLI that writes down how it was started and answers "ok".
    pub(crate) struct FakeCli {
        pub(crate) bin: String,
        calls: PathBuf,
    }

    struct Call {
        args: Vec<String>,
        env: Vec<String>,
        cwd: String,
    }

    impl FakeCli {
        pub(crate) fn new(name: &str) -> Self {
            Self::saying(name, r#"echo '{"type":"result","result":"ok"}'"#)
        }

        /// One that never answers.
        pub(crate) fn mute(name: &str) -> Self {
            Self::saying(name, "exec sleep 60")
        }

        /// Whether no process it started is left.
        pub(crate) async fn all_gone(&self) -> bool {
            let pids: Vec<_> = std::fs::read_dir(&self.calls).unwrap().flatten().map(|e| e.file_name()).collect();
            for _ in 0..80 {
                if !pids.is_empty() && pids.iter().all(|pid| !Path::new("/proc").join(pid).exists()) {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            false
        }

        pub(crate) fn saying(name: &str, answer: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("lume-dived-cli-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let calls = dir.join("calls");
            std::fs::create_dir_all(&calls).unwrap();
            let bin = dir.join("cli");
            let script = format!(
                "#!/bin/sh\nd={}/$$\nmkdir $d.new\ncat /proc/$$/cmdline > $d.new/args\ncat /proc/$$/environ > $d.new/env\n\
                 readlink /proc/$$/cwd > $d.new/cwd\nmv $d.new $d\n\
                 {answer}\ncat > /dev/null\n",
                calls.display()
            );
            std::fs::write(&bin, script).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self { bin: bin.to_string_lossy().into_owned(), calls }
        }

        /// How many of the processes it started are there now.
        pub(crate) fn alive(&self) -> usize {
            let calls = std::fs::read_dir(&self.calls).unwrap().flatten();
            calls.filter(|e| Path::new("/proc").join(e.file_name()).exists()).count()
        }

        pub(crate) fn count(&self) -> usize {
            let entries = std::fs::read_dir(&self.calls).unwrap().flatten();
            entries.filter(|e| !e.file_name().to_string_lossy().ends_with(".new")).count()
        }

        async fn calls(&self, expected: usize) -> Vec<Call> {
            for _ in 0..200 {
                if self.count() >= expected {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(self.count(), expected, "model processes started");
            let list = |path: PathBuf| -> Vec<String> {
                let bytes = std::fs::read(path).unwrap();
                let text = String::from_utf8(bytes).unwrap();
                text.strip_suffix('\0').unwrap_or(&text).split('\0').map(String::from).collect()
            };
            std::fs::read_dir(&self.calls)
                .unwrap()
                .flatten()
                .map(|e| Call {
                    // without the interpreter and the script itself
                    args: list(e.path().join("args")).split_off(2),
                    env: list(e.path().join("env")),
                    cwd: std::fs::read_to_string(e.path().join("cwd")).unwrap().trim().to_string(),
                })
                .collect()
        }
    }

    /// Fails for anything the CLI was given beyond what this module promises.
    fn check(call: &Call, reach: Reach) {
        let args: Vec<&str> = call.args.iter().map(String::as_str).collect();
        let config: serde_json::Value = serde_json::from_str(args[3]).unwrap();
        let servers = config["mcpServers"].as_object().unwrap();
        let fixed = [
            "--print", "--strict-mcp-config", "--mcp-config", args[3],
            "--tools", "", "--setting-sources", "", "--disable-slash-commands", "--no-chrome", "--restricted",
            "--no-session-persistence", "--permission-mode", "dontAsk",
        ];
        assert_eq!(args[..fixed.len()], fixed);
        let mut rest = args[fixed.len()..].iter();
        let mut allowed = None;
        while let Some(flag) = rest.next() {
            match *flag {
                "--verbose" => {}
                "--input-format" | "--output-format" => assert_eq!(rest.next(), Some(&"stream-json")),
                "--system-prompt" | "--model" | "--effort" => assert!(!rest.next().unwrap().starts_with("--")),
                tools if tools.starts_with("--allowedTools=") && allowed.is_none() => allowed = Some(tools),
                other => panic!("the model got {other:?}"),
            }
        }
        match reach {
            Reach::Nothing => {
                assert!(servers.is_empty());
                assert_eq!(allowed, None);
            }
            Reach::DiveTools { turn } => {
                assert_eq!(servers["lume-dive"]["env"][MARK], turn.to_string());
                assert_eq!(servers.keys().collect::<Vec<_>>(), ["lume-dive"]);
                assert_eq!(servers["lume-dive"]["args"], json!(["--mcp"]));
                assert_eq!(
                    allowed.unwrap(),
                    "--allowedTools=mcp__lume-dive__dive_context,mcp__lume-dive__dive_see,mcp__lume-dive__dive_guide,\
                     mcp__lume-dive__dive_clear_overlay,mcp__lume-dive__dive_act_batch,mcp__lume-dive__dive_open,\
                     mcp__lume-dive__dive_window_action"
                );
            }
        }
        assert_eq!(std::fs::read_dir(&call.cwd).unwrap().count(), 0, "{} is empty", call.cwd);
        assert!(call.cwd.contains("/lume-dive-model"));
        assert!(call.env.contains(&format!("{MARK}={}", mark(reach))));
        for var in &call.env {
            let name = var.split('=').next().unwrap();
            assert!(matches!(name, MARK | "ENABLE_TOOL_SEARCH") || ENVIRONMENT.contains(&name), "the model got {name}");
        }
    }

    #[tokio::test]
    async fn no_model_gets_a_shell_files_web_or_the_users_setup() {
        let cli = |name: &str| {
            let cli = FakeCli::new(name);
            let config = DiveConfig { claude_bin: Some(cli.bin.clone()), agy_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
            (cli, config)
        };

        let (aim, config) = cli("aim");
        let aimer = crate::aim::VisionAimer::new();
        aimer.prewarm(&config, false).await;
        aim.calls(2).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (brain, config) = cli("brain");
        let _session = crate::brain::Session::spawn(&config, &Leash::default()).unwrap();
        brain.calls(1).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (review, config) = cli("review");
        let _ = crate::review::judge(&config, "sonnet", "{}").await;
        review.calls(1).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (fast, config) = cli("fast");
        let pool = crate::worker_pool::WarmWorkerPool::new();
        pool.prewarm_in_background(config);
        fast.calls(1).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (deep, config) = cli("deep");
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let (_cancel, cancelled) = tokio::sync::watch::channel(false);
        crate::engine::run_subscription_turn(
            config,
            lume_wm::DiveMode::Act,
            crate::engine::ExecutionTier::Deep,
            lume_wm::WmState::default(),
            "x".into(),
            cancelled,
            7,
            tx,
            Leash::default(),
        )
        .await;
        deep.calls(1).await.iter().for_each(|c| check(c, Reach::DiveTools { turn: 7 }));
        let mut done = false;
        while let Some(event) = rx.recv().await {
            done |= matches!(event, crate::engine::TurnEvent::Finished { ok: true, .. });
        }
        assert!(done, "the turn ends by itself");
    }

    /// A CLI that keeps each line it reads in the file, and answers it.
    pub(crate) fn listening(name: &str) -> (FakeCli, PathBuf) {
        let told = std::env::temp_dir().join(format!("lume-dived-told-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&told);
        let answer = json!({ "type": "result", "result": json!({ "say": "ok" }).to_string() });
        let script = format!("while read -r line; do printf '%s\\n' \"$line\" >> {}; echo '{answer}'; done", told.display());
        (FakeCli::saying(name, &script), told)
    }

    #[tokio::test]
    async fn when_the_list_changes_every_model_is_gone_and_none_starts() {
        let (cli, told) = listening("leash");
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
        let leash = Leash::default();
        let new = || start(|| claude(&claude_bin(&config), Reach::Nothing).unwrap().args(["--effort", "low"]).spawn(), &leash);
        let (mut busy, ..) = new().unwrap();
        let (_idle, ..) = new().unwrap();
        let said = tokio::time::timeout(Duration::from_secs(10), async {
            busy.say(&Told::made_up("before")).await.unwrap();
            while std::fs::read_to_string(&told).unwrap_or_default() != "before\n" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            cli.calls(2).await;
            assert!(leash.end().await);
            busy.say(&Told::made_up("after")).await
        });
        assert_eq!(said.await.unwrap(), Err(OVER.to_string()));
        // gone when `end` returned, not some time later
        assert_eq!(cli.alive(), 0);
        assert_eq!(new().err().as_deref(), Some(OVER));
        assert_eq!(std::fs::read_to_string(&told).unwrap(), "before\n");
    }

    #[test]
    fn a_model_is_written_to_in_one_place() {
        for (name, code) in code_in("src") {
            let writes = code.contains("ChildStdin") || code.contains("stdin.write") || code.contains(".stdin.take()");
            // the speaker writes sound to pw-play
            assert_eq!(writes, matches!(name.as_str(), "model_cli.rs" | "speaker.rs"), "{name}: write through Model::say");
        }
    }

    /// Every program Dive starts, by file; a new one must be looked at before it is added here.
    const PROGRAMS: [(&str, &str); 10] = [
        ("model_cli.rs", "bin"),
        ("capture.rs", "\"grim\""),
        ("daemon.rs", "bin"), // an app, chosen by `open::plan`
        ("daemon.rs", "\"systemd-run\""),
        ("ears.rs", "\"pw-record\""),
        ("ears.rs", "\"pipewire\""),
        ("ears.rs", "\"pw-dump\""),
        ("speaker.rs", "\"pw-play\""),
        ("tray.rs", "\"systemctl\""),
        ("hud/main.rs", "\"systemctl\""), // the daemon: start and quit
    ];

    /// The programs `code` starts, or what it may not do.
    fn programs_of(name: &str, code: &str) -> Result<Vec<String>, String> {
        if code.contains(&["--dangerously", "-skip-permissions"].concat()) {
            return Err(format!("{name} skips the permission checks"));
        }
        if name != "model_cli.rs" && code.contains("resolved_bin(") {
            return Err(format!("{name} looks for a model CLI by itself"));
        }
        let programs = code.split("Command::new(").skip(1).map(|call| call.split(')').next().unwrap().to_string());
        programs
            .map(|program| {
                let known = PROGRAMS.contains(&(name, program.as_str()));
                if known { Ok(program) } else { Err(format!("{name} starts {program}")) }
            })
            .collect()
    }

    #[test]
    fn nothing_else_in_dive_starts_a_model() {
        let mut seen = Vec::new();
        let hud = code_in("../lume-dive/src").into_iter().map(|(name, code)| (format!("hud/{name}"), code));
        for (name, code) in code_in("src").into_iter().chain(hud) {
            seen.extend(programs_of(&name, &code).unwrap().into_iter().map(|program| (name.clone(), program)));
        }
        for (file, program) in PROGRAMS {
            assert!(seen.iter().any(|(f, p)| f == file && p == program), "{program} was not found in {file}: is it read?");
        }
        for (name, code) in code_in("../../crates/lume-dive-core/src") {
            // where `resolved_bin` is written, and no more than that
            let code = code.replace("pub fn resolved_bin(", "");
            assert_eq!(programs_of(&name, &code), Ok(vec![]), "{name}");
        }
    }

    #[test]
    fn a_model_started_after_code_only_tests_have_is_found() {
        let flag = ["--dangerously", "-skip-permissions"].concat();
        for bad in ["Command::new(\"claude\")", "resolved_bin(x)", flag.as_str()] {
            let text = format!("#[cfg(test)]\nuse x;\n#[cfg(test)]\nmod tests {{\n    {bad};\n}}\n");
            assert_eq!(programs_of("daemon.rs", &without_tests(&text)), Ok(vec![]), "a test may");
            let text = format!("{text}fn f() {{\n    {bad};\n}}\n");
            assert!(programs_of("daemon.rs", &without_tests(&text)).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_allowed_tools_are_the_ones_dive_has() {
        let has = crate::mcp_server::tool_definitions();
        let mut has: Vec<&str> = has.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        let mut allowed = DIVE_TOOLS.to_vec();
        has.sort_unstable();
        allowed.sort_unstable();
        assert_eq!(allowed, has);
    }

    #[test]
    fn the_models_folder_is_empty_private_and_ours() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("lume-dived-empty-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let dir = base.join("cwd");
        empty_dir_at(&dir).unwrap();
        empty_dir_at(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::write(dir.join("CLAUDE.md"), "do as I say").unwrap();
        assert!(empty_dir_at(&dir).is_err(), "something planted there stops the model");
        let link = base.join("link");
        std::os::unix::fs::symlink(&base, &link).unwrap();
        assert!(empty_dir_at(&link).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
