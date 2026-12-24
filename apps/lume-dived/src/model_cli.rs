// SPDX-License-Identifier: GPL-3.0-or-later
//! The only place where Dive starts a model.
//!
//! A model reads whatever is on the screen, so it must be harmless even when it obeys a hostile
//! page. What it can do is a list of what is allowed, enforced by the CLI and not by the prompt:
//! no built-in tool at all (no shell, files or web), no settings, hooks, plugins or MCP servers of
//! the user, an empty folder and a minimal environment. At most it reaches Dive's own MCP tools,
//! which the daemon checks one by one.
//!
//! Gemini is another matter: `agy` neither tells nor limits what tools a session has. It runs only in the box of
//! [`neon`], and only where `neon.rs` lets it.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::keyper::{self, NoKey};
use lume_dive_core::config::{DiveConfig, DiveEngine};
use serde_json::json;
use tokio::process::Command;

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

/// All a model process gets from the environment. Not what names an account, an address or a proxy: that is
/// for Keyper alone to say (`keyper.rs`).
const ENVIRONMENT: [&str; 8] = ["HOME", "USER", "LOGNAME", "PATH", "LANG", "LC_ALL", "TZ", "XDG_RUNTIME_DIR"];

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
    let key = crate::session::keyper_key().map_err(NoKey::error)?;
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
        .env("ANTHROPIC_BASE_URL", keyper::ADDRESS)
        .env("ANTHROPIC_AUTH_TOKEN", key.reveal())
        // A folder with no login in it, so that there is none to go back to.
        .env("CLAUDE_CONFIG_DIR", own_dir("lume-dive-claude")?)
        // It talks to Keyper and to nobody else, and a refusal is told at once: by itself it tries for minutes, and
        // waits half of one when Keyper has no room. What may pass is asked once more by who asked, who
        // knows what was done already (`refusal::may_pass`).
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("CLAUDE_CODE_MAX_RETRIES", "0")
        // The seven tools go to the model as they are, not behind a search it does not have.
        .env("ENABLE_TOOL_SEARCH", "false")
        .current_dir(empty_dir()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(cmd)
}

/// The home of the box of Neon, and where its agent is, as it sees them.
pub const NEON_HOME: &str = "/casa";
pub const NEON_WORK: &str = "/casa/work";

/// How `lume-dived` is told to stand in the box, before `--` and what to start there.
pub const NEON_INSIDE: &str = "--neon-inside";
#[cfg(not(test))]
const INSIDE: &[&str] = &["/dive", NEON_INSIDE, "--"];
#[cfg(test)]
const INSIDE: &[&str] = &["/dive", "--ignored", "--exact", "--nocapture", "neon_door::tests::stands_in_the_box", "--"];

/// The `agy` of the settings, by its whole path: the box has no folder of the user to look for it in.
pub fn neon_bin(config: &DiveConfig) -> String {
    let bin = config.resolved_bin(DiveEngine::Gemini);
    if bin.contains('/') {
        return bin;
    }
    let own = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = own.into_iter().chain(std::env::split_paths(&path)).map(|dir| dir.join(&bin)).find(|at| at.is_file());
    found.map_or(bin, |at| at.to_string_lossy().into_owned())
}

/// The folder with the homes of the boxes, in memory.
pub fn neon_homes() -> Result<PathBuf, String> {
    own_dir("lume-dive-neon")
}

/// `agy acp` in its box: the programs of the system to read, and `home`, which is all it may write. It has no network; the
/// socket in `home` is its only way out (`neon_door.rs`). It has processes of its own, and all of them end with the box.
pub fn neon(bin: &str, home: &Path) -> Result<Command, String> {
    crate::session::program(bin)?;
    let bin = std::fs::canonicalize(bin).map_err(|_| "agy is not installed")?;
    let own = crate::peer::own_exe().ok_or("this program was not found")?;
    let walls = crate::session::neon_box();
    let mut cmd = Command::new(walls);
    cmd.args(["--unshare-all", "--die-with-parent", "--new-session", "--cap-drop", "ALL", "--clearenv"]);
    let env = [
        ("HOME", NEON_HOME),
        ("GEMINI_HOME", NEON_HOME),
        ("PATH", "/usr/bin"),
        ("LANG", "C.UTF-8"),
        (MARK, "none"),
        // It looks for the login in the keyring first, and reads the file when there is no way to that.
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent"),
        ("AGY_CLI_DISABLE_AUTO_UPDATE", "1"),
    ];
    for (name, value) in env {
        cmd.args(["--setenv", name, value]);
    }
    cmd.args(["--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64"])
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/etc"]);
    for file in ["/etc/ssl", "/etc/ca-certificates", "/etc/localtime"] {
        cmd.args(["--ro-bind-try", file, file]);
    }
    cmd.arg("--ro-bind").arg(bin).arg("/agy").arg("--ro-bind").arg(own).arg("/dive");
    cmd.arg("--bind").arg(home).args([NEON_HOME, "--chdir", NEON_WORK, "--"]).args(INSIDE).args(["/agy", "acp", "--disable-telemetry", "--agent", "dive"]);
    // What the box itself has, for `peer.rs` to know it by.
    cmd.env_clear().envs([("PATH", "/usr/bin"), (MARK, "none")]).current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    Ok(cmd)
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
    // The CLI hands its own environment on to it, and the key is not for it.
    env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(""));
    for name in ["XDG_RUNTIME_DIR", "LUME_DIVE_SOCK"] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.into(), json!(value));
        }
    }
    env.into()
}

/// A folder of the daemon with nothing in it, so no project file reaches a model.
fn empty_dir() -> Result<PathBuf, String> {
    let dir = own_dir("lume-dive-model")?;
    has_nothing(&dir).map_err(|e| format!("cannot use {}: {e}", dir.display()))?;
    Ok(dir)
}

fn has_nothing(dir: &Path) -> std::io::Result<()> {
    if std::fs::read_dir(dir)?.next().is_some() { Err(std::io::Error::other("it must be empty")) } else { Ok(()) }
}

/// A folder that only the user can open, in memory.
fn own_dir(name: &str) -> Result<PathBuf, String> {
    let dir = match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join(name),
        // shared with other users, so the name is ours
        None => std::env::temp_dir().join(format!("{name}-{}", crate::daemon::current_uid())),
    };
    own_dir_at(&dir).map_err(|e| format!("cannot prepare {}: {e}", dir.display()))?;
    Ok(dir)
}

fn own_dir_at(dir: &Path) -> std::io::Result<()> {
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
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sources::{code_in, without_tests};
    use std::time::Duration;

    /// Writes a script that may be run. Another process does it: a test that starts one at that moment hands the files
    /// that this process has open on to it, and until it runs a program of its own the script is "Text file busy".
    pub(crate) fn script_at(path: &Path, text: &str) {
        use std::io::Write;
        let mut cat = std::process::Command::new("sh").args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"]).arg(path).stdin(std::process::Stdio::piped()).spawn().unwrap();
        cat.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        assert!(cat.wait().unwrap().success(), "{}", path.display());
    }

    /// The same for a copy of a program.
    pub(crate) fn program_at(path: &Path, from: impl AsRef<Path>) {
        assert!(std::process::Command::new("cp").arg("--").arg(from.as_ref()).arg(path).status().unwrap().success(), "{}", path.display());
    }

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
            // Tests that take the same name run at once, and each had the folder of the other emptied.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let nth = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("lume-dived-cli-{}-{name}-{nth}", std::process::id()));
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
            script_at(&bin, &script);
            Self { bin: bin.to_string_lossy().into_owned(), calls }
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

    /// What it is told besides, always in the words of the Dive.
    const OURS: [&str; 6] = [
        "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CONFIG_DIR", "CLAUDE_CODE_MAX_RETRIES",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "ENABLE_TOOL_SEARCH",
    ];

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
                "--verbose" | "--include-partial-messages" => {}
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
                assert_eq!(servers["lume-dive"]["env"]["ANTHROPIC_AUTH_TOKEN"], "", "it does not need the key");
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
        // Keyper is the only account, whatever the session says
        let var = |name: &str| call.env.iter().find_map(|var| var.strip_prefix(name)?.strip_prefix('='));
        assert_eq!(var("ANTHROPIC_BASE_URL"), Some("http://127.0.0.1:14746"));
        assert_eq!(var("ANTHROPIC_AUTH_TOKEN"), Some("invented-keyper-key"));
        assert!(!call.args.iter().any(|arg| arg.contains("invented-keyper-key")), "never in an argument");
        assert!(var("CLAUDE_CONFIG_DIR").unwrap().contains("/lume-dive-claude"));
        assert_eq!(var("CLAUDE_CODE_MAX_RETRIES"), Some("0"));
        for var in &call.env {
            let name = var.split('=').next().unwrap();
            assert!(name == MARK || OURS.contains(&name) || ENVIRONMENT.contains(&name), "the model got {name}");
            // Nothing of `every_model_uses_keyper_whatever_the_session_says`, also if that list grows.
            assert!(!var.contains("invented") || name == "ANTHROPIC_AUTH_TOKEN", "the model got {name} of the session");
            assert!(!var.contains("10.0.0.1"), "the model got {name} of the session");
        }
    }

    #[tokio::test]
    async fn without_the_key_no_model_starts_and_the_next_one_uses_the_new_key() {
        let cli = FakeCli::new("key");
        let config = DiveConfig { claude_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
        let aimer = crate::aim::VisionAimer::new(crate::switch::Switch::new(true));
        let put = |key| crate::session::KEYPER.with(|at| *at.borrow_mut() = key);
        for why in NoKey::ALL {
            put(Err(why));
            assert_eq!(claude(&cli.bin, Reach::Nothing).unwrap_err(), why.error());
            aimer.prewarm(&config, false).await;
        }
        assert_eq!(cli.count(), 0, "there is no other account to try");
        for (key, all) in [("invented-first-key", 2), ("invented-second-key", 4)] {
            put(Ok(crate::keyper::Key::invented(key)));
            aimer.prewarm(&config, false).await;
            let calls = cli.calls(all).await;
            assert_eq!(calls.iter().filter(|c| c.env.contains(&format!("ANTHROPIC_AUTH_TOKEN={key}"))).count(), 2, "{key}");
        }
    }

    /// The aim, the voice, the review, the Fast and the Deep one: the test below, in a session with accounts,
    /// addresses and a proxy of its own.
    #[test]
    fn every_model_uses_keyper_whatever_the_session_says() {
        let test = "model_cli::tests::no_model_gets_a_shell_files_web_or_the_users_setup";
        let mut again = std::process::Command::new(std::env::current_exe().unwrap());
        let ran = again.args(["--exact", test]).envs([
            ("CLAUDE_CONFIG_DIR", "/invented"), ("CLAUDE_CODE_OAUTH_TOKEN", "invented"), ("ANTHROPIC_API_KEY", "invented"),
            ("ANTHROPIC_AUTH_TOKEN", "invented"), ("ANTHROPIC_BASE_URL", "http://10.0.0.1:1"), ("ANTHROPIC_MODEL", "invented"),
            ("HTTP_PROXY", "http://10.0.0.1:1"), ("http_proxy", "http://10.0.0.1:1"), ("HTTPS_PROXY", "http://10.0.0.1:1"),
            ("ALL_PROXY", "http://10.0.0.1:1"), ("NODE_OPTIONS", "--invented"),
        ]).output().unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
    }

    #[tokio::test]
    async fn no_model_gets_a_shell_files_web_or_the_users_setup() {
        let cli = |name: &str| {
            let cli = FakeCli::new(name);
            let config = DiveConfig { claude_bin: Some(cli.bin.clone()), agy_bin: Some(cli.bin.clone()), ..DiveConfig::default() };
            (cli, config)
        };

        let (aim, config) = cli("aim");
        let aimer = crate::aim::VisionAimer::new(crate::switch::Switch::new(true));
        aimer.prewarm(&config, false).await;
        aim.calls(2).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (brain, config) = cli("brain");
        let _session = crate::brain::Session::spawn(&config).unwrap();
        brain.calls(1).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (review, config) = cli("review");
        let _ = crate::review::judge(&config, "sonnet", "{}").await;
        review.calls(1).await.iter().for_each(|c| check(c, Reach::Nothing));

        let (fast, config) = cli("fast");
        let pool = crate::worker_pool::WarmWorkerPool::new(crate::switch::Switch::new(true));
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
            crate::engine::Screen::default(),
            &crate::engine::WarmDeep::new(crate::switch::Switch::new(true)),
            cancelled,
            7,
            tx,
        )
        .await;
        deep.calls(1).await.iter().for_each(|c| check(c, Reach::DiveTools { turn: 7 }));
        let mut done = false;
        while let Some(event) = rx.recv().await {
            done |= matches!(event, crate::engine::TurnEvent::Finished { ok: true, .. });
        }
        assert!(done, "the turn ends by itself");
    }

    /// Every program Dive starts, by file; a new one must be looked at before it is added here.
    const PROGRAMS: [(&str, &str); 14] = [
        ("model_cli.rs", "bin"),
        ("model_cli.rs", "walls"), // the box of Neon
        ("neon_door.rs", "agy"), // in that box, and nowhere else
        ("a11y.rs", "\"gsettings\""), // reads two settings, and takes one back
        ("capture.rs", "\"grim\""),
        ("daemon.rs", "bin"), // an app, chosen by `open::plan`
        ("daemon.rs", "\"systemd-run\""),
        ("ears.rs", "\"pw-record\""),
        ("ears.rs", "\"pipewire\""),
        ("ears.rs", "\"pw-dump\""),
        ("speaker.rs", "\"pw-play\""),
        ("tray.rs", "\"systemctl\""),
        ("hud/main.rs", "\"systemctl\""), // the daemon: start and quit
        ("hud/main.rs", "\"notify-send\""), // that other programs may not act now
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
        own_dir_at(&dir).unwrap();
        own_dir_at(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::write(dir.join("CLAUDE.md"), "do as I say").unwrap();
        assert!(has_nothing(&dir).is_err(), "something planted there stops the model");
        let link = base.join("link");
        std::os::unix::fs::symlink(&base, &link).unwrap();
        assert!(own_dir_at(&link).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
