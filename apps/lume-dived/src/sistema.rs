// SPDX-License-Identifier: GPL-3.0-or-later
//! What the direct Dive does to the computer without looking at the screen: an app opens, a window closes, the brightness
//! changes. No picture and no pointer; one round trip of the model for a whole list of them.
//!
//! The direct way calls [`faz`] once for each act. What it says is read back from the system after the act, in the words of the
//! user, and where it cannot be read it says that. Every program has a time limit and goes with everything it started when the
//! user presses Esc. Arguments are a list, never the text of a shell, and the environment of the daemon does not go along.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_wm::{WmAction, WmState, WmWindow};
use rustix::process::{Pid, Signal, kill_process, kill_process_group, test_kill_process};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Mutex;

use crate::brake::{Action, Brake, By};
use crate::daemon::{self, STOPPED, SharedState, halted, in_front, in_task, refresh_windows};
use crate::direct::Allowed;
use crate::porta::{self, Passe, Vai};
use crate::router::normalize_pt;
use crate::{trace, trava};

/// The acts, for the text of the model: a line that asks for it, and what it does.
pub(crate) const ATOS: &[(&str, &str)] = &[
    (r#"sys abrir "Telegram""#, "abre um app instalado, um endereço ou um arquivo; com mais um campo, abre o endereço ou arquivo nesse app: sys abrir \"Firefox\" https://exemplo.com"),
    (r#"sys fechar "Firefox""#, "fecha as janelas do app, ou uma pelo título ou id; sem campo, a da frente; com todas, todas"),
    (r#"sys matar "Firefox""#, "encerra à força; só quando o usuário pedir com essas palavras: força o fechamento, mata o app"),
    (r#"sys focar "Firefox""#, "traz a janela para a frente"),
    (r#"sys minimizar "Firefox""#, "minimiza"),
    (r#"sys restaurar "Firefox""#, "traz de volta a minimizada"),
    (r#"sys telacheia "Firefox""#, "põe em tela cheia"),
    (r#"sys mover "Firefox" 2"#, "leva a janela para esse espaço de trabalho"),
    (r#"sys monitor "Firefox" HDMI-A-1"#, "leva a janela para esse monitor"),
    ("sys brilho 40", "brilho em %, ou +10 e -10 a partir do que está; com mais um campo, só nesse monitor: sys brilho 40 DP-1"),
];

/// The same as JSON, for a model that answers with that.
pub(crate) fn em_json() -> String {
    let line = |(line, does): &(&str, &str)| {
        let mut words = words_of(line).unwrap_or_default().into_iter().skip(1);
        let ato = Ato::of(&words.next()?, &words.collect::<Vec<_>>()).ok()?;
        let mut fields = vec![format!(r#""type":"sistema","nome":{}"#, json!(ato.nome))];
        fields.extend([("alvo", &ato.alvo), ("valor", &ato.valor), ("monitor", &ato.monitor)].into_iter().filter(|(_, value)| !value.is_empty()).map(|(key, value)| format!(r#""{key}":{}"#, json!(value))));
        // What comes after the colon is how a line says it.
        Some(format!("{{{}}} {}", fields.join(","), does.split(": sys ").next().unwrap_or(does)))
    };
    ATOS.iter().filter_map(line).collect::<Vec<_>>().join("\n")
}

/// One act, with its fields by what they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ato {
    pub(crate) nome: String,
    #[serde(default, deserialize_with = "text")]
    pub(crate) alvo: String,
    #[serde(default, deserialize_with = "text")]
    pub(crate) valor: String,
    #[serde(default, deserialize_with = "text")]
    pub(crate) monitor: String,
}

/// A model writes 40 as readily as "40".
fn text<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(from)? {
        Value::String(text) => text.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

impl Ato {
    /// Whether it opens something. That may be a page, also when only the file of an app says so.
    pub(crate) fn opens(&self) -> bool {
        self.nome == "abrir"
    }

    /// As a line gives it: the name, and the fields in their order.
    pub(crate) fn of<S: AsRef<str>>(nome: &str, campos: &[S]) -> Result<Self, String> {
        let nome = normalize_pt(nome).replace(' ', "");
        let field = |i: usize| campos.get(i).map(|text| text.as_ref().trim().to_string()).unwrap_or_default();
        let (first, second) = (field(0), field(1));
        let (most, ato) = match nome.as_str() {
            "abrir" | "mover" => (2, Self { alvo: first, valor: second, ..Self::default() }),
            "monitor" => (2, Self { alvo: first, monitor: second, ..Self::default() }),
            "brilho" => (2, Self { valor: first, monitor: second, ..Self::default() }),
            "fechar" | "matar" | "focar" | "minimizar" | "restaurar" | "telacheia" => (1, Self { alvo: first, ..Self::default() }),
            _ => return Err(format!("não conheço o ato «{nome}»")),
        };
        if campos.len() > most {
            return Err(format!("«{nome}» leva no máximo {most} campos; um nome com espaço vai entre aspas"));
        }
        Ok(Self { nome, ..ato })
    }
}

/// Until lume-comp says that it can.
const NO_MONITOR_YET: &str = "não foi feito: esta versão ainda não move entre monitores";
/// How long a window has to come or to go before it is told how it stands.
const WINDOW_WITHIN: Duration = Duration::from_millis(2500);
const TOGGLED_WITHIN: Duration = Duration::from_millis(1000);
/// Of what a program writes, more than this is not kept.
const MAX_OUTPUT: usize = 64 * 1024;

/// Does one act for the task of `epoch`. What it says is for the user and for the model: what changed, or why nothing did.
pub(crate) async fn faz(shared: &Arc<Mutex<SharedState>>, epoch: u64, ato: &Ato) -> Result<String, String> {
    let began = Instant::now();
    let done = in_task(epoch, act(shared, epoch, ato)).await.map_err(|why| if why.starts_with("não foi feito") { why } else { format!("não foi feito: {why}") });
    let (ok, disse) = (done.is_ok(), done.as_ref().unwrap_or_else(|why| why));
    trace::emit("sistema.ato", json!({ "nome": ato.nome, "alvo": ato.alvo, "valor": ato.valor, "monitor": ato.monitor, "ok": ok, "disse": disse, "ms": began.elapsed().as_millis() as u64 }));
    done
}

/// What the acts of one answer said, for the user.
pub(crate) fn in_one_line(said: &[String]) -> String {
    let begins = |text: &String| text.chars().next().map(|first| first.to_uppercase().chain(text.chars().skip(1)).collect::<String>()).unwrap_or_default();
    said.iter().map(begins).collect::<Vec<_>>().join(". ")
}

/// Whether acts of the system are all that `request` asks for, as far as that is plain. A no costs a picture, and a wrong yes
/// a question to the model: anything in doubt is a no.
pub(crate) async fn serves(shared: &Arc<Mutex<SharedState>>, request: &str) -> bool {
    let apps = all_apps().await;
    let wm = shared.lock().await.wm_state.clone();
    let mut parts = parts_of(request).into_iter().peekable();
    parts.peek().is_some() && parts.all(|part| is_of_the_system(&part, &wm, &apps))
}

/// What a request asks for, one after the other, in plain words.
fn parts_of(request: &str) -> Vec<String> {
    const BEFORE: &[&str] = &["por", "favor", "dive", "lume", "pode", "poderia", "voce", "agora", "depois", "entao", "ai", "me", "quero", "que", "tambem", "ja"];
    let commas = request.split([',', ';', '!', '?', '\n']).flat_map(|part| part.split(". ")).map(|part| normalize_pt(&part.replace('%', " ")));
    let whole: Vec<String> = commas.flat_map(|part| part.split(" e ").map(str::to_string).collect::<Vec<_>>()).collect();
    let bare = |part: &String| {
        let part = part.trim().trim_end_matches(" por favor").trim_end_matches(" pra mim").trim_end_matches(" para mim");
        part.split(' ').skip_while(|word| BEFORE.contains(word)).collect::<Vec<_>>().join(" ")
    };
    whole.iter().map(bare).filter(|part| !part.is_empty()).collect()
}

fn is_of_the_system(part: &str, wm: &WmState, apps: &[App]) -> bool {
    let (verb, rest) = part.split_once(' ').unwrap_or((part, ""));
    let begins = |with: &[&str]| with.iter().any(|w| verb.starts_with(w));
    let has = |all: &[&str]| rest.split(' ').any(|word| all.contains(&word));
    let is_an_app = |said: &str| apps.iter().any(|app| app.fits(&spoken(said)) >= IN_THE_NAME && spoken(said).split(' ').count() <= 3);
    let is_a_window = |said: &str| said.contains("janela") && spoken(said).split(' ').count() <= 2 || matches!(spoken(said).as_str(), "tudo" | "todos" | "todas") || is_an_app(said) || said.split(' ').count() <= 3 && !windows_of(wm, in_front(wm).map(|w| w.id.as_str()), said, apps).is_empty();
    let to = |said: &str| ["para", "pra", "pro", "em"].iter().filter_map(|to| said.split_once(&format!(" {to} ")).map(|(what, _)| what.to_string())).next().unwrap_or_else(|| said.to_string());
    if has(&["brilho"]) {
        return begins(&["aument", "diminu", "abaix", "sub", "baix", "deix", "coloc", "colo", "poe", "ponha", "bot", "mud", "reduz", "ajust"]);
    }
    match () {
        () if begins(&["abr", "inici"]) => is_an_app(rest),
        () if begins(&["fech", "encerr", "minimiz", "restaur", "mat"]) => is_a_window(rest),
        () if begins(&["forc"]) => has(&["fechamento", "fechar", "encerrar"]),
        () if begins(&["foc", "trag", "traz", "mostr"]) => is_a_window(&to(rest)) && (verb.starts_with("foc") || has(&["frente", "foco"])),
        () if begins(&["mov", "lev", "mand", "pass", "joga", "jogue"]) => has(&["monitor", "espaco", "workspace"]) && is_a_window(&to(rest)),
        _ => false,
    }
}

async fn act(shared: &Arc<Mutex<SharedState>>, epoch: u64, ato: &Ato) -> Result<String, String> {
    if !(cfg!(test) || Allowed::here().is_some()) {
        return Err("os atos de sistema só rodam onde o Dive pode agir".into());
    }
    let by = Hands { shared, epoch };
    match normalize_pt(&ato.nome).replace(' ', "").as_str() {
        "abrir" => by.open(ato).await,
        "fechar" => by.close(&ato.alvo).await,
        "matar" => by.force(&ato.alvo).await,
        "focar" => by.may_bring(&ato.alvo).await?.window(&ato.alvo, "em frente", |id| WmAction::FocusWindow { id }, |w| w.focused).await,
        "minimizar" => by.window(&ato.alvo, "minimizada", |id| WmAction::MinimizeWindow { id }, |w| w.minimized).await,
        "restaurar" => by.may_bring(&ato.alvo).await?.restore(&ato.alvo).await,
        "telacheia" => by.window(&ato.alvo, "em tela cheia", |id| WmAction::ToggleFullscreen { id }, |w| w.fullscreen).await,
        "mover" => by.move_to(ato).await,
        "monitor" => by.to_monitor(ato).await,
        "brilho" => by.brightness(ato).await,
        _ => Err(format!("não conheço o ato «{}»", ato.nome)),
    }
}

/// Where the programs and the files of the system are.
#[derive(Debug, Clone, Default)]
struct Place {
    /// Of a test: nothing else starts there.
    programs: Option<PathBuf>,
    /// The folders with `.desktop` files, the ones of the user first.
    apps: Vec<PathBuf>,
    backlight: PathBuf,
}

#[cfg(test)]
thread_local! {
    static PLACE: std::cell::RefCell<Place> = const { std::cell::RefCell::new(Place { programs: None, apps: Vec::new(), backlight: PathBuf::new() }) };
}

fn place() -> Place {
    #[cfg(test)]
    return PLACE.with_borrow(Place::clone);
    #[cfg(not(test))]
    {
        let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let home = PathBuf::from(var("HOME").unwrap_or_default());
        let own = var("XDG_DATA_HOME").map_or_else(|| home.join(".local/share"), PathBuf::from);
        let of_all = var("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        let mut all = vec![own.clone()];
        all.extend(of_all.split(':').filter(|dir| !dir.is_empty()).map(PathBuf::from));
        all.extend([own.join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()]);
        let mut apps: Vec<PathBuf> = Vec::new();
        for dir in all.into_iter().map(|dir| dir.join("applications")) {
            if !apps.contains(&dir) {
                apps.push(dir);
            }
        }
        Place { programs: None, apps, backlight: "/sys/class/backlight".into() }
    }
}

/// What a program left behind.
#[derive(Debug)]
struct Ran {
    ok: bool,
    said: String,
    complained: String,
}

/// Everything that a program started, which goes with it unless it ended by itself.
struct Family(Option<Pid>);

impl Drop for Family {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

/// What a program gets of the environment of the daemon: neither a key nor a login is among it.
const ENVIRONMENT: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "LC_MESSAGES", "LC_CTYPE", "TZ", "XDG_RUNTIME_DIR", "XDG_SESSION_ID", "XDG_SESSION_TYPE", "XDG_CURRENT_DESKTOP", "XDG_DATA_HOME", "XDG_DATA_DIRS", "XDG_CONFIG_HOME",
    "XDG_CONFIG_DIRS", "XDG_CACHE_HOME", "XDG_STATE_HOME", "WAYLAND_DISPLAY", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "LUME_SOCKET",
];

async fn read_into(mut from: impl AsyncRead + Unpin, into: Arc<std::sync::Mutex<Vec<u8>>>) {
    let mut some = [0u8; 4096];
    while let Ok(n @ 1..) = from.read(&mut some).await {
        let mut into = into.lock().unwrap();
        let room = MAX_OUTPUT.saturating_sub(into.len());
        // The rest is read all the same: who writes into a full pipe never ends.
        into.extend_from_slice(&some[..n.min(room)]);
    }
}

/// What acts, for one task.
#[derive(Clone, Copy)]
struct Hands<'a> {
    shared: &'a Arc<Mutex<SharedState>>,
    epoch: u64,
}

impl Hands<'_> {
    /// Runs a program to its end, for no longer than `limit`.
    async fn run(self, bin: &str, args: &[&str], limit: Duration, passe: Option<&Passe>) -> Result<Ran, String> {
        let action = match passe {
            Some(passe) => Action::Program(passe),
            None if only_tells(bin, args) => Action::Reads,
            None => return Err(format!("não foi feito: «{bin}» muda alguma coisa, e nada o deixou passar")),
        };
        let known = place().programs.map_or_else(|| bin.to_string(), |dir| dir.join(bin).to_string_lossy().into_owned());
        if !(if known.contains('/') { Path::new(&known).is_file() } else { daemon::command_exists(&known) }) {
            return Err(format!("o programa «{bin}» não está instalado"));
        }
        crate::session::program(&known)?;
        let bin = &known;
        let mut cmd = tokio::process::Command::new(bin);
        cmd.args(args)
            .env_clear()
            .envs(ENVIRONMENT.iter().filter_map(|name| Some((name, std::env::var_os(name)?))))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let admitted = Brake::admit(self.shared, &action).await?;
        let mut child = admitted.clear().await?.start(&mut cmd)?;
        let mut family = Family(child.id().and_then(|pid| Pid::from_raw(pid as i32)));
        daemon::delivered();
        self.shared.lock().await.went_out();
        let (said, complained) = (Arc::default(), Arc::default());
        let out = child.stdout.take().map(|out| read_into(out, Arc::clone(&said)));
        let err = child.stderr.take().map(|err| read_into(err, Arc::clone(&complained)));
        let status = {
            let reads = async {
                tokio::join!(async { if let Some(out) = out { out.await } }, async { if let Some(err) = err { err.await } });
            };
            tokio::pin!(reads);
            let ends = async {
                let mut read = false;
                let status = loop {
                    tokio::select! {
                        status = child.wait() => break status,
                        () = &mut reads, if !read => read = true,
                    }
                };
                if !read {
                    // Something that it left running may hold them open for good.
                    let _ = tokio::time::timeout(Duration::from_millis(200), &mut reads).await;
                }
                status
            };
            tokio::select! {
                biased;
                () = halted(self.shared, self.epoch) => return Err(STOPPED.into()),
                ended = tokio::time::timeout(limit, ends) => ended.map_err(|_| format!("«{}» não terminou em {} s, e foi encerrado", short(bin), limit.as_secs_f32().ceil()))?,
            }
        };
        family.0 = None;
        let status = status.map_err(|err| err.to_string())?;
        let text = |bytes: Arc<std::sync::Mutex<Vec<u8>>>| String::from_utf8_lossy(&bytes.lock().unwrap()).into_owned();
        Ok(Ran { ok: status.success(), said: text(said), complained: text(complained) })
    }

    async fn windows(self) -> Result<WmState, String> {
        if refresh_windows(self.shared).await { Ok(self.shared.lock().await.wm_state.clone()) } else { Err("o compositor não disse quais janelas há".into()) }
    }

    /// Waits until the windows are as `done` wants them. `false`: they never were.
    async fn until(self, limit: Duration, done: impl Fn(&WmState) -> bool) -> Result<bool, String> {
        let end = Instant::now() + limit;
        loop {
            let now = self.windows().await?;
            if done(&now) {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            tokio::select! {
                biased;
                () = halted(self.shared, self.epoch) => return Err(STOPPED.into()),
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }

    /// Asks lume-comp for it.
    async fn send(self, action: WmAction) -> Result<(), String> {
        let passe = porta::passes(self.shared, &Vai::Janela(&action)).await?;
        let admitted = Brake::admit(self.shared, &Action::Direct(&action, &passe)).await?;
        admitted.brake.check()?;
        self.shared.lock().await.went_out();
        daemon::delivered();
        daemon::send_admitted(self.shared, self.epoch, &admitted, &action).await
    }

    /// The names of the private windows of the user.
    async fn private(self) -> Vec<String> {
        crate::direto::of_the_user(&self.shared.lock().await.config)
    }

    /// Unless `said` is a private window of the user: with that one in front nothing more could be seen.
    async fn may_bring(self, said: &str) -> Result<Self, String> {
        let private = self.private().await;
        if private.is_empty() {
            return Ok(self);
        }
        let (_, found) = self.meant(said).await?;
        crate::direto::private_of(&private, found.iter()).map_or(Ok(self), |which| Err(format!("{which}, e com ela à vista eu não vejo a tela. Abra-a você.")))
    }

    /// The windows that `said` is about, at least one, and what to call them.
    async fn meant(self, said: &str) -> Result<(WmState, Vec<WmWindow>), String> {
        if names_the_front(said) && trava::esta_preso(&*self.shared.lock().await) {
            return Err("não foi feito: the act before it may have brought another window to the front. Name the window, or look at the new picture first".into());
        }
        let apps = all_apps().await;
        let wm = called(self.windows().await?, &apps);
        let front = in_front(&wm).map(|w| w.id.clone());
        let found = windows_of(&wm, front.as_deref(), said, &apps);
        if !found.is_empty() {
            return Ok((wm, found));
        }
        if names_the_front(said) {
            return Err("nenhuma janela está em frente".into());
        }
        let private = self.private().await;
        let mut open: Vec<String> = wm.windows.iter().filter(|w| !is_the_dive(w) && crate::direto::private_of(&private, std::iter::once(*w)).is_none()).map(title_of).collect();
        open.dedup();
        Err(if open.is_empty() { "não há janela aberta".into() } else { format!("não achei a janela «{said}». Abertas: {}", open.join("; ")) })
    }

    /// Does one thing to one window, and reads it back with `is`.
    async fn window(self, said: &str, state: &str, action: impl Fn(String) -> WmAction, is: impl Fn(&WmWindow) -> bool) -> Result<String, String> {
        let (_, found) = self.meant(said).await?;
        // Of the same app the one in front, and else one that is not there yet.
        let window = found.iter().find(|w| w.focused).or_else(|| found.iter().find(|w| !is(w))).unwrap_or(&found[0]);
        let title = title_of(window);
        if is(window) {
            return Ok(format!("«{title}» já estava {state}"));
        }
        self.send(action(window.id.clone())).await?;
        let there = self.until(TOGGLED_WITHIN, |wm| wm.windows.iter().any(|w| w.id == window.id && is(w))).await?;
        if there { Ok(format!("«{title}» agora está {state}")) } else { Err(format!("pedi, mas «{title}» não ficou {state}")) }
    }

    /// The minimized one of them, and else whichever it is: lume-comp brings that to the front as well. What comes next is for this window,
    /// so to be on the screen, behind another one, is not enough.
    async fn restore(self, said: &str) -> Result<String, String> {
        let (_, found) = self.meant(said).await?;
        let which = found.iter().find(|w| w.minimized).map_or(said, |w| &w.id);
        self.window(which, "de volta na tela, em frente", |id| WmAction::RestoreWindow { id }, |w| !w.minimized && w.focused).await
    }

    async fn close(self, said: &str) -> Result<String, String> {
        let (_, found) = self.meant(said).await?;
        for window in &found {
            self.send(WmAction::CloseWindow { id: window.id.clone() }).await?;
        }
        let is_there = |wm: &WmState, closed: &WmWindow| wm.windows.iter().any(|w| w.id == closed.id);
        let gone = |wm: &WmState| !wm.windows.iter().any(|w| found.iter().any(|closed| closed.id == w.id));
        let all = self.until(WINDOW_WITHIN, gone).await?;
        let now = self.windows().await?;
        let left: Vec<String> = found.iter().filter(|closed| !all && is_there(&now, closed)).map(title_of).collect();
        if !left.is_empty() {
            return Err(format!("pedi para fechar, mas ainda está aberta, talvez perguntando se salva: {}", left.join("; ")));
        }
        let titles: Vec<String> = found.iter().map(title_of).collect();
        Ok(format!("fechou: {}", titles.join("; ")))
    }

    /// Ends the program behind a window. Only when the user said so in these words, and only the one that they named: what the
    /// model asks for says which act it is, and never on what.
    async fn force(self, said: &str) -> Result<String, String> {
        let asked = self.shared.lock().await.asked.clone();
        if !asks_to_kill(&asked) {
            return Err("só encerro um programa à força quando você pede com essas palavras".into());
        }
        let (wm, found) = self.meant(said).await?;
        let named = to_kill(&asked, &wm, in_front(&wm).map(|w| w.id.as_str()), &all_apps().await);
        if let Some(other) = found.iter().find(|w| !named.contains(&w.id)) {
            return Err(format!("o seu pedido não diz para encerrar «{}», e não encerrei nada", title_of(other)));
        }
        let pids: HashSet<u32> = found.iter().map(|w| w.pid).collect();
        if pids.iter().any(|&pid| pid < 2 || pid == std::process::id()) {
            return Err("o compositor não disse qual programa está por trás da janela".into());
        }
        let others: Vec<String> = wm.windows.iter().filter(|w| pids.contains(&w.pid) && !found.iter().any(|f| f.id == w.id)).map(title_of).collect();
        if !others.is_empty() {
            return Err(format!("o mesmo programa tem outras janelas, que fechariam junto: {}", others.join("; ")));
        }
        let passe = porta::passes(self.shared, &Vai::Mata { janelas: &found }).await?;
        let pids: Vec<Pid> = pids.into_iter().filter_map(|pid| Pid::from_raw(pid as i32)).collect();
        for signal in [Signal::TERM, Signal::KILL] {
            let clear = Brake::admit(self.shared, &Action::Program(&passe)).await?.clear().await?;
            clear.touch(async { pids.iter().for_each(|&pid| { let _ = kill_process(pid, signal); }) }).await?;
            let end = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < end {
                if pids.iter().all(|&pid| matches!(test_kill_process(pid), Err(rustix::io::Errno::SRCH))) {
                    let titles: Vec<String> = found.iter().map(title_of).collect();
                    return Ok(format!("encerrou à força: {}", titles.join("; ")));
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
        Err("mandei encerrar à força, e o programa ainda está rodando".into())
    }

    async fn move_to(self, ato: &Ato) -> Result<String, String> {
        let digits: String = ato.valor.chars().filter(char::is_ascii_digit).collect();
        let workspace: i32 = digits.parse().ok().filter(|n| *n > 0).ok_or("faltou dizer para qual espaço de trabalho")?;
        self.window(&ato.alvo, &format!("no espaço {workspace}"), |id| WmAction::MoveWindowToWorkspace { id, workspace }, |w| w.workspace_id == workspace).await
    }

    async fn to_monitor(self, ato: &Ato) -> Result<String, String> {
        let (wm, found) = self.meant(&ato.alvo).await?;
        let window = found.iter().find(|w| w.focused).unwrap_or(&found[0]);
        let output = output_of(&wm, window, &ato.monitor)?;
        let title = title_of(window);
        if window.output == output {
            return Ok(format!("«{title}» já estava em {output}"));
        }
        let action = WmAction::MoveWindowToOutput { id: window.id.clone(), output: output.clone() };
        let passe = porta::passes(self.shared, &Vai::Janela(&action)).await?;
        let admitted = Brake::admit(self.shared, &Action::Direct(&action, &passe)).await?;
        match admitted.window_to_output(&window.id, &output).await {
            Ok(there) => {
                daemon::delivered();
                self.shared.lock().await.went_out();
                if there == output { Ok(format!("«{title}» agora está em {there}")) } else { Err(format!("pedi {output}, mas «{title}» está em {there}")) }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Err(NO_MONITOR_YET.into()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn open(self, ato: &Ato) -> Result<String, String> {
        let (said, mut with) = (ato.alvo.as_str(), ato.valor.as_str());
        let (bin, args, name, also) = if let Some(address) = [said, with].into_iter().find(|text| is_address(text)).filter(|_| said.is_empty() || is_address(said)) {
            with = address;
            let address = file_or_site(address)?;
            ("xdg-open".to_string(), vec![address.clone()], address, Vec::new())
        } else {
            let with = if with.is_empty() { None } else { Some(file_or_site(with)?) };
            let config = self.shared.lock().await.config.clone();
            // What the user wrote for it comes before any name of the system.
            if config.resolve_alias(said).is_some() {
                let chosen = crate::open::plan(Some(said), None, &[], &config, &daemon::command_exists)?;
                (chosen.bin, chosen.args, said.to_string(), Vec::new())
            } else {
                let mut found = best(said, all_apps().await)?;
                let app = found.remove(0);
                let mut line = line_of(&app, with.as_deref())?;
                (line.remove(0), line, app.name, found.into_iter().map(|app| app.name).collect())
            }
        };
        let before: HashSet<String> = self.windows().await?.windows.into_iter().map(|w| w.id).collect();
        // An app may be no more than a page: `firefox https://…`, or `--app=https://…`.
        let site = args.iter().find_map(|word| page_in(word)).or(Some(with).filter(|with| with.starts_with("http")));
        daemon::launch_by(self.shared, self.epoch, By::Direct, (&bin, site), &args, (None, None), || Ok(())).await?;
        let also = if also.is_empty() { String::new() } else { format!(". Parecidos: {}", also.join("; ")) };
        let is_new = |wm: &WmState| wm.windows.iter().any(|w| !before.contains(&w.id) && !is_the_dive(w));
        if self.until(WINDOW_WITHIN, is_new).await? {
            let new = called(self.windows().await?, &all_apps().await).windows.iter().find(|w| !before.contains(&w.id) && !is_the_dive(w)).map(title_of).unwrap_or_default();
            return Ok(format!("abriu {name}; janela nova: «{new}»{also}"));
        }
        // It may go on in a window that it had already.
        Ok(format!("mandei abrir {name}; nenhuma janela nova apareceu ainda{also}"))
    }

    async fn brightness(self, ato: &Ato) -> Result<String, String> {
        let wanted = Level::of(&ato.valor).ok_or_else(|| format!("não entendi o brilho «{}»", ato.valor))?;
        let wm = self.windows().await?;
        // With nothing said it is the screen that the user is at.
        let said = normalize_pt(&ato.monitor);
        let here = wm.focused_output_ref().map(|out| out.name.clone()).unwrap_or_default();
        let is_own = |name: &str| ["edp", "lvds", "dsi", "interno", "notebook", "laptop", "embutid"].iter().any(|own| normalize_pt(name).contains(own));
        let panel = panel_in(&place().backlight);
        let external = if said.is_empty() { !here.is_empty() && !is_own(&here) } else { !is_own(&said) };
        if external {
            match self.monitor(&ato.monitor, &here).await {
                Ok((bus, name)) => return self.set_monitor(&bus, &name, wanted).await,
                Err(why) if why == STOPPED => return Err(why),
                Err(_) if panel.is_none() && !is_here("ddcutil") => return Err(NO_BRIGHTNESS.into()),
                Err(why) if !said.is_empty() || panel.is_none() => return Err(why),
                Err(_) => {}
            }
        }
        let panel = panel.ok_or(NO_BRIGHTNESS)?;
        let before = level_of(&panel).ok_or("não consegui ler o brilho da tela")?;
        let aim = wanted.from(before);
        let passe = porta::passes(self.shared, &Vai::Brilho).await?;
        let ran = self.run("brightnessctl", &["set", &format!("{aim}%"), "-q"], Duration::from_secs(2), Some(&passe)).await?;
        told(before, aim, level_of(&panel), &ran, "")
    }

    /// The bus and the name of the monitor that is meant.
    async fn monitor(self, said: &str, here: &str) -> Result<(String, String), String> {
        let ran = self.run("ddcutil", &["detect", "--brief"], Duration::from_secs(6), None).await?;
        let all = monitors_in(&ran.said);
        let wanted = normalize_pt(if said.is_empty() { here } else { said });
        let named = all.iter().find(|m| normalize_pt(&m.connector) == wanted || normalize_pt(&m.name).contains(&wanted));
        match (named, &all[..]) {
            (Some(m), _) => Ok((m.bus.clone(), m.name.clone())),
            // The only one there is, when nobody said which.
            (None, [only]) if said.is_empty() => Ok((only.bus.clone(), only.name.clone())),
            (None, []) => Err(NO_BRIGHTNESS.into()),
            (None, all) => Err(format!("não achei esse monitor. Há: {}", all.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join("; "))),
        }
    }

    async fn set_monitor(self, bus: &str, name: &str, wanted: Level) -> Result<String, String> {
        let read = async || self.run("ddcutil", &["getvcp", "10", "--bus", bus, "--brief"], Duration::from_secs(3), None).await.map(|ran| vcp_in(&ran.said));
        let before = read().await?.ok_or_else(|| format!("não consegui ler o brilho de {name}"))?;
        let aim = wanted.from(before);
        let passe = porta::passes(self.shared, &Vai::Brilho).await?;
        let ran = self.run("ddcutil", &["setvcp", "10", &aim.to_string(), "--bus", bus], Duration::from_secs(3), Some(&passe)).await?;
        told(before, aim, read().await?, &ran, &format!(" em {name}"))
    }
}

/// The monitor that is meant for `window`, by its name or by what is written on it.
fn output_of(wm: &WmState, window: &WmWindow, said: &str) -> Result<String, String> {
    let plain = normalize_pt(said);
    let words: Vec<&str> = plain.split(' ').filter(|word| !matches!(*word, "o" | "a" | "monitor" | "tela" | "do" | "da" | "de")).collect();
    let wanted = words.join(" ");
    let others: Vec<_> = wm.outputs.iter().filter(|out| out.name != window.output).collect();
    let all = || wm.outputs.iter().map(|out| format!("{} ({} {})", out.name, out.make, out.model).replace("( )", "").replace(" )", ")").trim().to_string()).collect::<Vec<_>>().join("; ");
    let is_own = |name: &str| ["edp", "lvds", "dsi"].iter().any(|own| name.to_lowercase().starts_with(own));
    let found = match wanted.as_str() {
        "" | "outro" | "outra" | "outro lado" => match others[..] {
            [one] => Some(one),
            _ => None,
        },
        "interno" | "notebook" | "laptop" | "principal" => wm.outputs.iter().find(|out| is_own(&out.name)),
        "externo" => match wm.outputs.iter().filter(|out| !is_own(&out.name)).collect::<Vec<_>>()[..] {
            [one] => Some(one),
            _ => None,
        },
        _ => wm.outputs.iter().find(|out| normalize_pt(&out.name) == wanted).or_else(|| wm.outputs.iter().find(|out| has_words(&normalize_pt(&format!("{} {} {}", out.name, out.make, out.model)), &wanted))),
    };
    found.map(|out| out.name.clone()).ok_or_else(|| format!("não sei qual é o monitor «{said}». Há: {}", all()))
}

const NO_BRIGHTNESS: &str = "não há brilho para ajustar nesta máquina";

/// Whether it is one of the two questions about the brightness of a monitor. Whatever else runs changes something, and takes a pass.
fn only_tells(bin: &str, args: &[&str]) -> bool {
    bin == "ddcutil" && matches!(args.first(), Some(&("detect" | "getvcp")))
}

/// Whether that program can start here.
fn is_here(bin: &str) -> bool {
    place().programs.map_or_else(|| daemon::command_exists(bin), |dir| dir.join(bin).is_file())
}

/// What the user reads of a brightness, `now` as it was read after the act.
fn told(before: u32, aim: u32, now: Option<u32>, ran: &Ran, at: &str) -> Result<String, String> {
    let why = ran.complained.lines().next().map(|line| format!(" ({})", line.chars().take(120).collect::<String>())).unwrap_or_default();
    match now {
        Some(now) if now.abs_diff(aim) <= 2 => Ok(format!("brilho agora {now}%{at} (era {before}%)")),
        Some(now) => Err(format!("pedi {aim}%, e o brilho{at} está em {now}%{why}")),
        None if ran.ok => Ok(format!("pedi brilho {aim}%{at}, mas não consegui ler como ficou")),
        None => Err(format!("o brilho{at} não mudou{why}")),
    }
}

/// A brightness, as it is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    To(i32),
    By(i32),
}

impl Level {
    fn of(said: &str) -> Option<Self> {
        let said = said.trim().to_lowercase().replace('−', "-");
        let number = said.trim_start_matches(['+', '-']).trim_end_matches('%').trim().replace(',', ".").parse::<f64>().ok().map(|n| n.round() as i32);
        Some(match (number, normalize_pt(&said).as_str()) {
            (Some(n), _) if said.starts_with('+') => Self::By(n),
            (Some(n), _) if said.starts_with('-') => Self::By(-n),
            (Some(n), _) => Self::To(n),
            (None, "maximo" | "max") => Self::To(100),
            (None, "minimo" | "min") => Self::To(1),
            (None, "metade") => Self::To(50),
            (None, "mais" | "aumentar") => Self::By(10),
            (None, "menos" | "diminuir") => Self::By(-10),
            _ => return None,
        })
    }

    /// In percent. Never 0, which turns some screens off.
    fn from(self, now: u32) -> u32 {
        let to = match self {
            Self::To(to) => to,
            Self::By(by) => (now as i32).saturating_add(by),
        };
        to.clamp(1, 100) as u32
    }
}

fn panel_in(root: &Path) -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(root).ok()?.flatten().map(|entry| entry.path()).collect();
    all.sort();
    all.into_iter().find(|dir| level_of(dir).is_some())
}

fn level_of(panel: &Path) -> Option<u32> {
    let read = |file: &str| std::fs::read_to_string(panel.join(file)).ok()?.trim().parse::<f64>().ok();
    let (now, max) = (read("brightness")?, read("max_brightness")?);
    (max > 0.0).then(|| (now * 100.0 / max).round() as u32)
}

#[derive(Debug, PartialEq, Eq)]
struct Monitor {
    bus: String,
    connector: String,
    name: String,
}

/// What `ddcutil detect --brief` lists, without the ones that take no orders.
fn monitors_in(text: &str) -> Vec<Monitor> {
    let read = |block: &str| {
        let field = |name: &str| block.lines().find_map(|line| line.trim().strip_prefix(name).map(|value| value.trim().to_string()));
        let bus = field("I2C bus:")?.rsplit('-').next()?.to_string();
        let connector = field("DRM connector:").map(|c| c.split_once('-').map_or(c.clone(), |(_, name)| name.to_string())).unwrap_or_default();
        let name = field("Monitor:").and_then(|m| m.split(':').nth(1).map(str::to_string)).filter(|name| !name.is_empty()).unwrap_or_else(|| connector.clone());
        (bus.parse::<u32>().is_ok() && !block.trim_start().starts_with("Invalid")).then_some(Monitor { bus, connector, name })
    };
    text.split("\n\n").filter_map(read).collect()
}

/// "VCP 10 C 50 100": now, and the most.
fn vcp_in(text: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let ["VCP", "10", "C", now, max, ..] = line.split_whitespace().collect::<Vec<_>>()[..] else { return None };
        let (now, max) = (now.parse::<f64>().ok()?, max.parse::<f64>().ok()?);
        (max > 0.0).then(|| (now * 100.0 / max).round() as u32)
    })
}

fn short(bin: &str) -> &str {
    bin.rsplit('/').next().unwrap_or(bin)
}

fn title_of(w: &WmWindow) -> String {
    let title = if w.title.trim().is_empty() { &w.app_id } else { &w.title };
    title.trim().chars().take(80).collect()
}

/// The windows with a name that people know, "Calculator" and not "org.lumeos.Calc", where they have no title.
fn called(mut wm: WmState, apps: &[App]) -> WmState {
    for w in wm.windows.iter_mut().filter(|w| w.title.trim().is_empty()) {
        if let Some(app) = apps.iter().find(|app| app.is_of(w)) {
            w.title.clone_from(&app.name);
        }
    }
    wm
}

/// The windows of the Dive itself: it does not close the place where the user talks to it.
fn is_the_dive(w: &WmWindow) -> bool {
    let id = w.app_id.to_lowercase();
    id.contains("lume-dive") || id.contains("lumeos.dive")
}

/// Whether `said` is the window in front: with nothing said at all, and by the words for it. "●" is neither: nothing is left of it
/// here, and it may be the title of another one.
fn names_the_front(said: &str) -> bool {
    said.trim().is_empty() || matches!(normalize_pt(said).as_str(), "janela" | "a janela" | "esta" | "essa" | "esta janela" | "essa janela" | "janela atual" | "atual" | "a da frente" | "janela da frente" | "este" | "esse" | "isso" | "isto" | "este app" | "esse app" | "este programa" | "esse programa" | "app" | "programa" | "o app" | "o programa")
}

/// Whether the user asked in so many words that a program is ended by force.
fn asks_to_kill(asked: &str) -> bool {
    let asked = normalize_pt(asked);
    let words: Vec<&str> = asked.split_whitespace().collect();
    let begins = |with: &[&str]| words.iter().enumerate().any(|(i, word)| with.iter().any(|w| word.starts_with(w)) && !(i > 0 && words[i - 1] == "nao"));
    let says = |all: &[&str]| words.iter().enumerate().any(|(i, word)| all.contains(word) && !(i > 0 && words[i - 1] == "nao"));
    says(&["mata", "mate", "matar", "kill"]) || begins(&["forc"]) && begins(&["fech", "encerr", "finaliz"])
}

/// The windows whose program the user wants ended, by their own words alone.
fn to_kill(asked: &str, wm: &WmState, front: Option<&str>, apps: &[App]) -> HashSet<String> {
    const BESIDE: &[&str] = &["mata", "mate", "matar", "kill", "de", "vez", "ja", "agora", "logo", "por", "favor", "pra", "para", "mim", "processo", "a", "o"];
    let is_verb = |word: &str| ["forc", "fech", "encerr", "finaliz"].iter().any(|begins| word.starts_with(begins));
    let ids = |found: Vec<WmWindow>| found.into_iter().map(|w| w.id);
    // A word among others, "o Chrome que travou", names a program and never a title.
    let by_words = |part: &str| part.split(' ').filter(|word| word.len() > 2).flat_map(|word| windows_of_app(wm, word, apps)).collect::<Vec<_>>();
    // "Mata o ●" says something that is lost once it is in plain words: that is not "mata" alone.
    let has_a_sign = asked.chars().any(|c| !c.is_alphanumeric() && !c.is_whitespace() && !".,;:!?'\"()-«»“”".contains(c));
    let mut named = HashSet::new();
    let (mut before, mut goes_on) = (String::new(), false);
    for part in parts_of(asked) {
        let kills = asks_to_kill(&part);
        // "Mata o Firefox e o Chrome", but not "e abre o Chrome".
        goes_on = kills || goes_on && (["o ", "a ", "os ", "as "].iter().any(|begins| part.starts_with(begins)) || !part.contains(' '));
        if goes_on {
            let what: Vec<&str> = part.split(' ').filter(|word| !BESIDE.contains(word) && !is_verb(word)).collect();
            let all = what.iter().any(|word| matches!(*word, "tudo" | "todos" | "todas"));
            let what: Vec<&str> = what.into_iter().filter(|word| !all || !matches!(*word, "tudo" | "todos" | "todas" | "os" | "as" | "apps" | "aplicativos" | "programas" | "janelas" | "abertos" | "abertas")).collect();
            let what = what.join(" ");
            if what.is_empty() && !all && has_a_sign {
                continue;
            }
            if matches!(what.as_str(), "ele" | "ela" | "eles" | "elas") && !before.is_empty() {
                named.extend(ids(by_words(&before)));
            } else if all && what.is_empty() {
                named.extend(ids(windows_of(wm, front, "todas", apps)));
            } else {
                let found = windows_of(wm, front, &what, apps);
                named.extend(ids(if found.is_empty() { by_words(&what) } else { found }));
            }
        }
        before = part;
    }
    named
}

/// The windows that `said` is about: by its id, as the front one, all of an app, or by the title.
fn windows_of(wm: &WmState, front: Option<&str>, said: &str, apps: &[App]) -> Vec<WmWindow> {
    let all = || wm.windows.iter().filter(|w| !is_the_dive(w));
    let these = |is: &dyn Fn(&WmWindow) -> bool| all().filter(|w| is(w)).cloned().collect::<Vec<_>>();
    if names_the_front(said) {
        return these(&|w| Some(w.id.as_str()) == front);
    }
    let by_id = these(&|w| w.id == said);
    if !by_id.is_empty() {
        return by_id;
    }
    // What the list of the windows shows, and the answers of the Dive too: whoever gets a name from there may use it.
    let same = said.trim().to_lowercase();
    let by_program = these(&|w| w.app_id.to_lowercase() == same);
    if !by_program.is_empty() {
        return by_program;
    }
    let plain = spoken(said);
    // "Loja - Mozilla Firefox" is that one, and "Telegram" is all of them, whatever the title of one is.
    let is_an_app = apps.iter().any(|app| app.fits(&plain) >= SAME_PROGRAM);
    let by_title = these(&|w| !is_an_app && title_of(w).to_lowercase() == same);
    if !by_title.is_empty() {
        return by_title;
    }
    if matches!(plain.as_str(), "todas" | "todos" | "tudo" | "todas janelas") {
        return these(&|_| true);
    }
    if plain.is_empty() {
        return Vec::new();
    }
    let by_app = windows_of_app(wm, &plain, apps);
    if by_app.is_empty() { these(&|w| has_words(&normalize_pt(&w.title), &plain)) } else { by_app }
}

/// The windows of the app that `plain` names, as [`spoken`] gives it.
fn windows_of_app(wm: &WmState, plain: &str, apps: &[App]) -> Vec<WmWindow> {
    if plain.is_empty() {
        return Vec::new();
    }
    let all = || wm.windows.iter().filter(|w| !is_the_dive(w));
    let of_app = |w: &WmWindow| {
        let known = apps.iter().filter(|app| app.is_of(w)).map(|app| app.fits(plain)).max();
        known.unwrap_or(0).max(if normalize_pt(&w.app_id).split(' ').any(|word| word == plain) { SAME_PROGRAM } else { 0 })
    };
    let most = all().map(of_app).max().unwrap_or(0);
    if most >= IN_THE_NAME { all().filter(|w| of_app(w) == most).cloned().collect() } else { Vec::new() }
}

/// Whether every word of `said` begins one of `text`.
fn has_words(text: &str, said: &str) -> bool {
    !said.is_empty() && said.split(' ').all(|word| text.split(' ').any(|there| there.starts_with(word)))
}

/// What is left of a name when it is said: "o app do Telegram".
fn spoken(said: &str) -> String {
    const BESIDE: &[&str] = &["o", "a", "os", "as", "do", "da", "de", "app", "aplicativo", "programa", "janela", "um", "uma", "the"];
    let plain = normalize_pt(said);
    let words: Vec<&str> = plain.split(' ').filter(|word| !BESIDE.contains(word)).collect();
    if words.is_empty() { plain } else { words.join(" ") }
}

/// The apps of LumeOS have an English name in their files.
const OURS: &[(&str, &[&str])] = &[
    ("lume-calc", &["calculadora"]),
    ("lume-files", &["arquivos", "gerenciador de arquivos", "pastas"]),
    ("lume-settings", &["ajustes", "configuracoes"]),
    ("lume-edit", &["editor", "editor de texto", "bloco de notas"]),
    ("lume-term", &["terminal"]),
    ("lume-viewer", &["visualizador", "visualizador de imagens"]),
    ("lume-player", &["reprodutor", "player de video"]),
    ("lume-monitor", &["monitor do sistema", "gerenciador de tarefas"]),
];

const SAME_PROGRAM: u32 = 95;
const IN_THE_NAME: u32 = 75;

/// An app that is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct App {
    /// Its file without the ending, in small letters.
    id: String,
    /// `StartupWMClass`, in small letters.
    class: String,
    name: String,
    names: Vec<String>,
    kinds: Vec<String>,
    keywords: Vec<String>,
    exec: String,
    terminal: bool,
}

impl App {
    fn is_of(&self, w: &WmWindow) -> bool {
        let id = w.app_id.to_lowercase();
        !id.is_empty() && (self.id == id || self.class == id)
    }

    /// How well `said`, as [`spoken`] gives it, names this app. 0: not at all.
    fn fits(&self, said: &str) -> u32 {
        let joined = said.replace(' ', "");
        let program = words_of(&self.exec).ok().and_then(|line| line.first().map(|bin| normalize_pt(short(bin)).replace(' ', ""))).unwrap_or_default();
        let last = normalize_pt(self.id.rsplit('.').next().unwrap_or_default()).replace(' ', "");
        let is_like = |name: &String| joined.chars().count() > 3 && distance(name, said) <= (said.chars().count() / 5).max(1);
        match () {
            () if joined.is_empty() => 0,
            () if self.names.iter().any(|name| name == said) => 100,
            () if program == joined || last == joined || [&self.id, &self.class].iter().any(|id| !id.is_empty() && spoken(id) == said) => SAME_PROGRAM,
            () if self.kinds.iter().any(|kind| kind == said) => 85,
            () if self.names.iter().any(|name| has_words(name, said)) => 80,
            () if self.names.iter().any(|name| name.len() > 3 && has_words(said, name)) => IN_THE_NAME,
            () if self.kinds.iter().any(|kind| has_words(kind, said)) => 60,
            () if self.keywords.iter().any(|word| word == said) => 50,
            () if self.names.iter().any(is_like) => 40,
            () => 0,
        }
    }
}

/// How many letters are to be changed to make one of the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.iter().enumerate() {
            let here = (corner + usize::from(x != *y)).min(row[j] + 1).min(row[j + 1] + 1);
            corner = std::mem::replace(&mut row[j + 1], here);
        }
    }
    row[b.len()]
}

/// The app that is meant, and after it others that fit as well. `Err` says which come near.
fn best(said: &str, apps: Vec<App>) -> Result<Vec<App>, String> {
    let plain = spoken(said);
    if plain.is_empty() {
        return Err("faltou dizer qual app".into());
    }
    let mut all: Vec<(u32, App)> = apps.into_iter().map(|app| (app.fits(&plain), app)).collect();
    all.sort_by_key(|(fits, app)| (std::cmp::Reverse(*fits), app.name.chars().count(), app.name.clone()));
    let most = all.first().map_or(0, |(fits, _)| *fits);
    if most > 0 {
        return Ok(all.into_iter().take_while(|(fits, _)| *fits == most).take(4).map(|(_, app)| app).collect());
    }
    let near = |app: &App| app.names.iter().flat_map(|name| name.split(' ').chain([name.as_str()])).map(|name| distance(name, &plain) * 100 / name.chars().count().max(plain.chars().count()).max(1)).min().unwrap_or(100);
    all.sort_by_key(|(_, app)| near(app));
    let near: Vec<String> = all.into_iter().take(3).map(|(_, app)| app.name).collect();
    Err(format!("não achei o app «{said}». Os mais próximos: {}", if near.is_empty() { "nenhum".into() } else { near.join("; ") }))
}

async fn all_apps() -> Vec<App> {
    let place = place();
    let is_there = move |bin: &str| if bin.contains('/') { Path::new(bin).is_file() } else { daemon::command_exists(bin) };
    tokio::task::spawn_blocking(move || apps_in(&place.apps, &is_there)).await.unwrap_or_default()
}

/// The apps of `folders`. A file of an earlier one hides the one of the same name of a later one, whatever it says.
fn apps_in(folders: &[PathBuf], is_there: &dyn Fn(&str) -> bool) -> Vec<App> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for root in folders {
        let mut folders = vec![(root.clone(), 0)];
        while let Some((folder, depth)) = folders.pop() {
            for path in std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path()) {
                if path.is_dir() && depth < 3 {
                    folders.push((path, depth + 1));
                } else if path.extension().is_some_and(|end| end == "desktop") {
                    // A folder is part of the name: "kde/konsole.desktop" is "kde-konsole".
                    let id = path.strip_prefix(root).unwrap_or(&path).with_extension("").to_string_lossy().replace('/', "-").to_lowercase();
                    if seen.insert(id.clone())
                        && let Ok(text) = std::fs::read_to_string(&path)
                    {
                        found.extend(app_in(id, &text, is_there));
                    }
                }
            }
        }
    }
    found
}

/// The app of a `.desktop` file, unless it is none, or one that is not to be shown.
fn app_in(id: String, text: &str, is_there: &dyn Fn(&str) -> bool) -> Option<App> {
    let entry: Vec<(&str, &str)> = text
        .lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_once('=').map(|(key, value)| (key.trim(), value.trim())))
        .collect();
    let of = |key: &str| entry.iter().find(|(k, _)| *k == key).map(|(_, value)| *value).filter(|value| !value.is_empty());
    let is = |key: &str| of(key).is_some_and(|value| value.eq_ignore_ascii_case("true"));
    if of("Type") != Some("Application") || is("Hidden") || is("NoDisplay") || of("TryExec").is_some_and(|bin| !is_there(bin)) {
        return None;
    }
    let said = |key: &str| [format!("{key}[pt_BR]"), format!("{key}[pt]"), key.to_string()].iter().filter_map(|key| of(key)).collect::<Vec<_>>();
    let plain = |all: Vec<&str>| all.into_iter().map(normalize_pt).filter(|name| !name.is_empty()).collect::<Vec<_>>();
    let names = said("Name");
    let exec = of("Exec")?;
    let ours = OURS.iter().filter(|(bin, _)| exec.split_whitespace().next().is_some_and(|first| short(first) == *bin)).flat_map(|(_, names)| names.iter().map(|name| spoken(name)));
    Some(App {
        class: of("StartupWMClass").unwrap_or_default().to_lowercase(),
        name: (*names.first()?).to_string(),
        names: plain(names).into_iter().chain(ours).collect(),
        kinds: plain(said("GenericName")),
        keywords: plain(said("Keywords").into_iter().flat_map(|all| all.split(';')).collect()),
        exec: exec.to_string(),
        terminal: is("Terminal"),
        id,
    })
}

/// The words of an `Exec` line, quoted as the rules of `.desktop` files say.
fn words_of(exec: &str) -> Result<Vec<String>, String> {
    let (mut all, mut word, mut quoted) = (Vec::new(), None::<String>, false);
    // The value is a string first, where a backslash is written twice.
    let exec = exec.replace("\\\\", "\\");
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().extend(chars.next()),
            c if c.is_whitespace() && !quoted => all.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    all.extend(word);
    if quoted || all.is_empty() { Err("o atalho desse app está escrito errado".into()) } else { Ok(all) }
}

/// All of what runs for `app`, which is in a terminal when it asks for one.
fn line_of(app: &App, with: Option<&str>) -> Result<Vec<String>, String> {
    let mut line = command_of(app, with)?;
    if app.terminal {
        line.splice(0..0, ["lume-term".to_string(), "-e".to_string()]);
    }
    Ok(line)
}

/// What starts `app`, with that file or address.
fn command_of(app: &App, with: Option<&str>) -> Result<Vec<String>, String> {
    let mut used = false;
    let mut line = Vec::new();
    for word in words_of(&app.exec)? {
        match word.as_str() {
            "%f" | "%F" | "%u" | "%U" => {
                used |= with.is_some();
                line.extend(with.map(str::to_string));
            }
            "%i" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
            "%c" => line.push(app.name.clone()),
            // "@@u %U @@", which flatpak puts around them, stays as it is.
            _ => {
                let one = ["%f", "%F", "%u", "%U"].iter().find(|code| word.contains(**code));
                used |= one.is_some() && with.is_some();
                line.push(one.map_or(word.clone(), |code| word.replace(*code, with.unwrap_or_default())).replace("%%", "%"));
            }
        }
    }
    if with.is_some() && !used {
        return Err(format!("{} não abre endereço nem arquivo por comando", app.name));
    }
    Ok(line)
}

/// The address of the web in a word of a command.
fn page_in(word: &str) -> Option<&str> {
    let lower = word.to_ascii_lowercase();
    ["https://", "http://"].iter().filter_map(|begins| lower.find(begins)).min().map(|at| &word[at..])
}

fn is_address(text: &str) -> bool {
    ["http://", "https://", "/", "~/"].iter().any(|begins| text.starts_with(begins))
}

/// An address as it is, and a file with its whole path, when it is there.
fn file_or_site(text: &str) -> Result<String, String> {
    if text.starts_with("http://") || text.starts_with("https://") {
        let strange = text.chars().any(|c| c.is_whitespace() || c.is_control());
        return if strange { Err("esse endereço não está certo".into()) } else { Ok(text.into()) };
    }
    let path = match text.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
        None => PathBuf::from(text),
    };
    if path.is_absolute() && path.exists() { Ok(path.to_string_lossy().into_owned()) } else { Err(format!("não achei o arquivo «{text}»")) }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::daemon::tests::{acting, asked_to_act, fake_comp, fake_comp_showing, window};

    fn app(id: &str, name: &str, exec: &str) -> App {
        app_in(id.into(), &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n"), &|_| true).unwrap()
    }

    /// A folder with programs that only write what they are told, and what else this test has of a system.
    pub(crate) fn system(name: &str, programs: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-dived-sistema-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["bin", "apps", "light"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        for (bin, does) in programs {
            let path = dir.join("bin").join(bin);
            std::fs::write(&path, format!("#!/bin/sh\ncd '{}' || exit 1\n{does}\n", dir.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        PLACE.with_borrow_mut(|place| *place = Place { programs: Some(dir.join("bin")), apps: vec![dir.join("apps")], backlight: dir.join("light") });
        dir
    }

    fn panel(dir: &Path, now: u32) {
        let panel = dir.join("light/panel");
        std::fs::create_dir_all(&panel).unwrap();
        std::fs::write(panel.join("brightness"), now.to_string()).unwrap();
        std::fs::write(panel.join("max_brightness"), "200").unwrap();
    }

    fn showing(windows: Vec<WmWindow>) -> Option<WmState> {
        let focused_window = windows.iter().find(|w| w.focused).map(|w| w.id.clone());
        Some(WmState { windows, focused_window, ..WmState::default() })
    }

    fn titled(id: &str, app: &str, title: &str, focused: bool) -> WmWindow {
        WmWindow { title: title.into(), ..window(id, app, (0, 0, 800, 600), focused) }
    }

    async fn now(shared: &Arc<Mutex<SharedState>>, of: &[&str]) -> Result<String, String> {
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        faz(shared, epoch, &Ato::of(of[0], &of[1..])?).await
    }

    #[test]
    fn the_fields_go_where_the_act_wants_them() {
        let of = |nome: &str, campos: &[&str]| Ato::of(nome, campos);
        assert_eq!(of("brilho", &["40", "DP-1"]).unwrap(), Ato { nome: "brilho".into(), valor: "40".into(), monitor: "DP-1".into(), ..Ato::default() });
        assert_eq!(of("Tela cheia", &[]).unwrap(), Ato { nome: "telacheia".into(), ..Ato::default() });
        assert_eq!(of("monitor", &["Firefox", "HDMI-A-1"]).unwrap(), Ato { nome: "monitor".into(), alvo: "Firefox".into(), monitor: "HDMI-A-1".into(), ..Ato::default() });
        assert!(of("fechar", &["Visual", "Studio"]).unwrap_err().contains("entre aspas") && of("dançar", &[]).is_err());
        // Every line that the model is shown is one that is taken.
        for (line, _) in ATOS {
            let mut words = words_of(line).unwrap();
            assert_eq!(words.remove(0), "sys");
            let nome = words.remove(0);
            assert!(of(&nome, &words.iter().map(String::as_str).collect::<Vec<_>>()).is_ok(), "{line}");
        }
        let json = em_json();
        assert_eq!(json.lines().count(), ATOS.len());
        assert!(json.contains(r#"{"type":"sistema","nome":"mover","alvo":"Firefox","valor":"2"} leva"#) && !json.contains("sys "), "{json}");
        let read: Ato = serde_json::from_value(json!({ "type": "sistema", "nome": "brilho", "valor": 40, "monitor": null })).unwrap();
        assert_eq!(read, of("brilho", &["40"]).unwrap());
    }

    #[test]
    fn an_app_is_found_by_what_people_call_it() {
        let entry = "[Desktop Entry]\nType=Application\nName=Telegram\nName[pt_BR]=Telegram Desktop\nGenericName[pt_BR]=Mensageiro\nKeywords=tg;chat;\nExec=Telegram -- %u\nStartupWMClass=org.telegram.desktop\n[Desktop Action quit]\nName=Quit\nExec=x\n";
        let all = || {
            vec![
                app_in("org.telegram.desktop".into(), entry, &|_| true).unwrap(),
                app("org.gimp.gimp", "GNU Image Manipulation Program", "gimp %U"),
                app("lume-calc", "Calculator", "lume-calc"),
                app("code", "Visual Studio Code", "/usr/share/code/code %F"),
                app("com.spotify.client", "Spotify", "/usr/bin/flatpak run --command=spotify com.spotify.Client @@u %U @@"),
            ]
        };
        for (said, id) in [("Telegram", "org.telegram.desktop"), ("o app do Telegram", "org.telegram.desktop"), ("mensageiro", "org.telegram.desktop"), ("telegran", "org.telegram.desktop"), ("gimp", "org.gimp.gimp"), ("a calculadora", "lume-calc"), ("visual studio", "code"), ("spotify", "com.spotify.client")] {
            assert_eq!(best(said, all()).unwrap()[0].id, id, "{said}");
        }
        let why = best("Photoshop", all()).unwrap_err();
        assert!(why.starts_with("não achei o app «Photoshop». Os mais próximos: ") && why.matches(';').count() == 2, "{why}");
        // Two that fit as well: one opens, and the other is told.
        let two = best("editor", vec![app("b", "Editor de Fotos", "b"), app("a", "Editor", "a"), app("c", "Editor de Vídeo", "c")]).unwrap();
        assert_eq!(two.iter().map(|app| app.name.as_str()).collect::<Vec<_>>(), ["Editor"]);
        let two = best("fotos", vec![app("b", "Editor de Fotos", "b"), app("c", "Ver Fotos", "c")]).unwrap();
        assert_eq!(two.iter().map(|app| app.name.as_str()).collect::<Vec<_>>(), ["Ver Fotos", "Editor de Fotos"]);
    }

    #[test]
    fn what_is_not_to_be_shown_is_no_app() {
        let read = |more: &str| app_in("x".into(), &format!("[Desktop Entry]\nType=Application\nName=X\nExec=x\n{more}\n"), &|bin| bin == "there");
        assert!(read("").is_some() && read("TryExec=there").is_some());
        for more in ["NoDisplay=true", "Hidden=true", "TryExec=gone"] {
            assert_eq!(read(more), None, "{more}");
        }
        assert!(app_in("x".into(), "[Desktop Entry]\nType=Link\nName=X\nExec=x\n", &|_| true).is_none());
    }

    #[test]
    fn the_file_of_the_user_hides_the_one_of_the_system() {
        let dir = system("hides", &[]);
        let (own, all) = (dir.join("own"), dir.join("all"));
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(all.join("kde")).unwrap();
        let write = |path: PathBuf, name: &str, more: &str| std::fs::write(path, format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x\n{more}")).unwrap();
        write(own.join("a.desktop"), "A of the user", "");
        write(own.join("b.desktop"), "B", "NoDisplay=true\n");
        write(all.join("a.desktop"), "A", "");
        write(all.join("b.desktop"), "B", "");
        write(all.join("kde/c.desktop"), "C", "");
        let mut found: Vec<(String, String)> = apps_in(&[own, all], &|_| true).into_iter().map(|app| (app.id, app.name)).collect();
        found.sort();
        assert_eq!(found, [("a".to_string(), "A of the user".to_string()), ("kde-c".into(), "C".into())]);
    }

    #[test]
    fn the_line_of_an_app_is_no_shell() {
        let line = |exec: &str, with: Option<&str>| command_of(&app("x", "X", exec), with);
        assert_eq!(line("x --new %U", None).unwrap(), ["x", "--new"]);
        assert_eq!(line("x --new %U", Some("https://a.b/?q=1 2;rm")).unwrap(), ["x", "--new", "https://a.b/?q=1 2;rm"]);
        assert_eq!(line(r#""/opt/My App/x" "a \"b\"" --p=100%%"#, None).unwrap(), ["/opt/My App/x", r#"a "b""#, "--p=100%"]);
        assert_eq!(line("flatpak run @@u %U @@", Some("https://a.b/")).unwrap(), ["flatpak", "run", "@@u", "https://a.b/", "@@"]);
        assert!(line("x", Some("https://a.b/")).is_err() && line(r#"x "a"#, None).is_err());
    }

    #[test]
    fn an_app_that_runs_in_a_terminal_opens_one() {
        for (more, is_one) in [("Terminal=true\n", true), ("", false)] {
            let app = app_in("x".into(), &format!("[Desktop Entry]\nType=Application\nName=X\nExec=htop\n{more}"), &|_| true).unwrap();
            let line = line_of(&app, None).unwrap();
            assert_eq!(daemon::Opening::of(&line[0], None).is_a_terminal(), is_one, "{line:?}");
        }
        assert!(daemon::Opening::of("/usr/bin/foot", None).is_a_terminal());
    }

    #[test]
    fn the_page_of_a_command_is_found_in_any_word_of_it() {
        for (word, page) in [("https://a.b/c", Some("https://a.b/c")), ("--app=https://a.b/?u=http://c.d", Some("https://a.b/?u=http://c.d")), ("HTTP://a.b", Some("HTTP://a.b")), ("--new-window", None), ("/home/a/https", None)] {
            assert_eq!(page_in(word), page, "{word}");
        }
    }

    #[test]
    fn the_windows_that_are_meant() {
        let wm = showing(vec![
            titled("1", "google-chrome", "Notas - Google Chrome", true),
            titled("2", "org.telegram.desktop", "Ana", false),
            titled("3", "google-chrome", "Loja", false),
            titled("4", "org.lumeos.Dive", "Lume Dive", false),
        ])
        .unwrap();
        let apps = [app("google-chrome", "Google Chrome", "google-chrome-stable %U"), app("org.telegram.desktop", "Telegram", "Telegram")];
        for (said, ids) in [("", &["1"][..]), ("a janela", &["1"]), ("3", &["3"]), ("chrome", &["1", "3"]), ("o Telegram", &["2"]), ("loja", &["3"]), ("todas as janelas", &["1", "2", "3"]), ("gimp", &[]), ("lume dive", &[])] {
            assert_eq!(windows_of(&wm, Some("1"), said, &apps).iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ids, "{said}");
        }
    }

    #[test]
    fn a_picture_is_left_out_only_where_the_system_does_it_all() {
        let wm = showing(vec![titled("1", "google-chrome", "Notas - Google Chrome", true), titled("2", "org.telegram.desktop", "Ana", false)]).unwrap();
        let apps = [app("google-chrome", "Google Chrome", "google-chrome-stable %U"), app("org.telegram.desktop", "Telegram", "Telegram"), app("lume-calc", "Calculator", "lume-calc")];
        let serves = |request: &str| {
            let parts = parts_of(request);
            !parts.is_empty() && parts.iter().all(|part| is_of_the_system(part, &wm, &apps))
        };
        for yes in [
            "abre o Telegram",
            "Abra a calculadora, por favor.",
            "diminua o brilho",
            "coloca o brilho em 40% e fecha o Chrome",
            "mova a janela para o monitor HDMI",
            "move o Telegram para o espaço 2",
            "fecha essa janela",
            "feche tudo",
            "força o fechamento do Chrome",
            "traz o Telegram para a frente",
            "minimiza o Chrome, abre a calculadora e aumenta o brilho",
        ] {
            assert!(serves(yes), "{yes}");
        }
        for no in ["abre o Telegram e manda oi pra Ana", "abre o email da Ana", "fecha a aba do YouTube", "clica em Fechar", "abre o primeiro link", "desenha uma casa", "move o quadrado para a direita", "mostra o que tem no Telegram", "manda a foto para a Ana", ""] {
            assert!(!serves(no), "{no}");
        }
        assert_eq!(in_one_line(&["brilho agora 40%".into(), "«Ana» fechou".into()]), "Brilho agora 40%. «Ana» fechou");
    }

    #[test]
    fn only_these_words_end_a_program() {
        for asked in ["mata o app do Telegram", "força o fechamento do Chrome", "encerra o Chrome à força", "pode matar o Chrome", "force o fechamento"] {
            assert!(asks_to_kill(asked), "{asked}");
        }
        for asked in ["fecha o Chrome", "feche tudo", "encerra o Chrome", "não mata o Chrome", "aumenta a força do brilho", "abre o matador"] {
            assert!(!asks_to_kill(asked), "{asked}");
        }
    }

    /// The model says which window; whether the user meant it is read from what the user said.
    #[test]
    fn only_what_the_user_named_may_be_killed() {
        let wm = showing(vec![titled("1", "google-chrome", "Notas", true), titled("2", "firefox", "Loja", false), titled("3", "org.telegram.desktop", "Que bom, Ana", false)]).unwrap();
        let apps = [app("google-chrome", "Google Chrome", "google-chrome-stable"), app("firefox", "Firefox", "firefox"), app("org.telegram.desktop", "Telegram", "Telegram")];
        for (asked, ids) in [
            ("mata o firefox", &["2"][..]),
            ("mata o app do Telegram, por favor", &["3"]),
            ("força o fechamento da loja", &["2"]),
            ("encerra o Chrome à força", &["1"]),
            ("mata o Chrome que travou", &["1"]),
            ("mata o Firefox e o Telegram", &["2", "3"]),
            ("mata o Firefox e abre o Telegram", &["2"]),
            ("abre o Telegram e mata o Firefox", &["2"]),
            ("o Firefox travou, mata ele", &["2"]),
            ("mata essa janela", &["1"]),
            ("mata isso", &["1"]),
            ("mata", &["1"]),
            ("força o fechamento", &["1"]),
            ("mata tudo", &["1", "2", "3"]),
            ("mata todos os apps", &["1", "2", "3"]),
            ("mata o gimp", &[]),
            ("não mata o Firefox", &[]),
            ("fecha tudo", &[]),
        ] {
            let mut named: Vec<String> = to_kill(asked, &wm, Some("1"), &apps).into_iter().collect();
            named.sort();
            assert_eq!(named, ids, "{asked}");
        }
    }

    #[test]
    fn a_brightness_is_read_as_it_is_said() {
        for (said, from, to) in [("40%", 80, 40), ("40", 80, 40), ("+10%", 80, 90), ("-10", 80, 70), ("−10%", 80, 70), ("+50", 80, 100), ("0", 80, 1), ("máximo", 3, 100), ("menos", 5, 1), ("33,4%", 1, 33)] {
            assert_eq!(Level::of(said).unwrap().from(from), to, "{said}");
        }
        assert!(Level::of("").is_none() && Level::of("azul").is_none());
        let detected = "Display 1\n   I2C bus:  /dev/i2c-5\n   DRM connector:  card1-DP-1\n   Monitor:  DEL:DELL U2720Q:ABC\n\nInvalid display\n   I2C bus:  /dev/i2c-7\n";
        assert_eq!(monitors_in(detected), [Monitor { bus: "5".into(), connector: "DP-1".into(), name: "DELL U2720Q".into() }]);
        assert_eq!((vcp_in("VCP 10 C 30 120\n"), vcp_in("VCP 10 ERR\n")), (Some(25), None));
    }

    #[test]
    fn the_brightness_is_told_as_it_is_read_back() {
        crate::daemon::tests::stack::stays_within("sistema::the_brightness_is_told_as_it_is_read_back", the_brightness_is_told_as_it_is_read_back_now);
    }

    async fn the_brightness_is_told_as_it_is_read_back_now() {
        // It obeys, and then it does not.
        let dir = system("light", &[("brightnessctl", "echo $1 $2 $3 >> asked; case $2 in 40%) echo 80 > light/panel/brightness;; *) echo no permission >&2; exit 1;; esac")]);
        panel(&dir, 160);
        let (sock, _) = fake_comp("sistema-light", "ok");
        let shared = acting(&sock);
        let ok = now(&shared, &["brilho", "40%"]).await;
        assert_eq!(ok, Ok("brilho agora 40% (era 80%)".into()));
        let no = now(&shared, &["brilho", "+20"]).await;
        assert_eq!(no, Err("não foi feito: pedi 60%, e o brilho está em 40% (no permission)".into()));
        assert_eq!(std::fs::read_to_string(dir.join("asked")).unwrap(), "set 40% -q\nset 60% -q\n");
    }

    #[test]
    fn a_monitor_outside_is_asked_by_its_bus() {
        crate::daemon::tests::stack::stays_within("sistema::a_monitor_outside_is_asked_by_its_bus", a_monitor_outside_is_asked_by_its_bus_now);
    }

    async fn a_monitor_outside_is_asked_by_its_bus_now() {
        let ddcutil = "case $1 in detect) printf 'Display 1\\n   I2C bus:  /dev/i2c-5\\n   DRM connector:  card1-DP-1\\n   Monitor:  DEL:DELL:A\\n';; getvcp) echo VCP 10 C $(cat now) 100;; setvcp) echo $3 > now;; esac";
        let dir = system("ddc", &[("ddcutil", ddcutil)]);
        std::fs::write(dir.join("now"), "70").unwrap();
        let (sock, _) = fake_comp("sistema-ddc", "ok");
        let shared = acting(&sock);
        assert_eq!(now(&shared, &["brilho", "-20%", "Dell"]).await, Ok("brilho agora 50% em DELL (era 70%)".into()));
        let other = now(&shared, &["brilho", "20", "Samsung"]).await;
        assert_eq!(other.unwrap_err(), "não foi feito: não achei esse monitor. Há: DELL");
    }

    /// The program and everything that it started go, when it takes too long and when the user stops it.
    #[test]
    fn a_program_ends_with_all_that_it_started() {
        crate::daemon::tests::stack::stays_within("sistema::a_program_ends_with_all_that_it_started", a_program_ends_with_all_that_it_started_now);
    }

    async fn a_program_ends_with_all_that_it_started_now() {
        let dir = system("ends", &[("slow", "sleep 60 & echo $! > child; echo $$ > own; wait")]);
        let gone = async |what: &str| {
            for file in ["own", "child"] {
                let pid = std::fs::read_to_string(dir.join(file)).unwrap().trim().parse::<i32>().unwrap();
                // A zombie of somebody else counts as gone.
                let is_there = || std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.rsplit(')').next().unwrap_or_default().trim().starts_with('Z'));
                for _ in 0..100 {
                    if !is_there() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                assert!(!is_there(), "{what}: {file} is still there");
                std::fs::remove_file(dir.join(file)).unwrap();
            }
        };
        let (sock, _) = fake_comp("sistema-ends", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let passe = porta::passes(&shared, &Vai::Brilho).await.unwrap();
        let by = Hands { shared: &shared, epoch };
        let late = in_task(epoch, by.run("slow", &[], Duration::from_millis(700), Some(&passe))).await.unwrap_err();
        assert!(late.contains("«slow» não terminou"), "{late}");
        gone("late").await;
        let stops = async {
            while !dir.join("child").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
            Instant::now()
        };
        let (ended, stopped) = tokio::join!(async { (in_task(epoch, by.run("slow", &[], Duration::from_secs(30), Some(&passe))).await, Instant::now()) }, stops);
        assert_eq!(ended.0.unwrap_err(), STOPPED);
        assert!(ended.1.saturating_duration_since(stopped) < Duration::from_millis(500));
        gone("stopped").await;
        // And nothing of that task begins any more.
        assert_eq!(in_task(epoch, by.run("slow", &[], Duration::from_secs(1), Some(&passe))).await.unwrap_err(), STOPPED);
        assert!(!dir.join("own").exists());
    }

    /// What changes something needs the pass of its act, and only the two questions about a monitor go without.
    #[test]
    fn a_program_that_changes_something_does_not_run_without_a_pass() {
        crate::daemon::tests::stack::stays_within("sistema::a_program_that_changes_something_does_not_run_without_a_pass", a_program_that_changes_something_does_not_run_without_a_pass_now);
    }

    async fn a_program_that_changes_something_does_not_run_without_a_pass_now() {
        let dir = system("no-pass", &[("brightnessctl", "touch ran"), ("ddcutil", "touch ran")]);
        let (sock, _) = fake_comp("sistema-no-pass", "ok");
        let shared = acting(&sock);
        let by = Hands { shared: &shared, epoch: shared.lock().await.halt.load(Ordering::Acquire) };
        for (bin, args) in [("brightnessctl", &["set", "5%"][..]), ("ddcutil", &["setvcp", "10", "5"]), ("ddcutil", &[]), ("brightnessctl", &["getvcp"])] {
            assert!(by.run(bin, args, Duration::from_secs(5), None).await.is_err_and(|why| why.contains("nada o deixou passar")), "{bin} {args:?}");
            assert!(!dir.join("ran").exists(), "{bin} {args:?}");
        }
        assert!(by.run("ddcutil", &["detect"], Duration::from_secs(5), None).await.is_ok() && dir.join("ran").exists());
    }

    #[test]
    fn a_program_gets_no_more_of_the_environment_than_it_needs() {
        crate::daemon::tests::stack::stays_within("sistema::a_program_gets_no_more_of_the_environment_than_it_needs", a_program_gets_no_more_of_the_environment_than_it_needs_now);
    }

    async fn a_program_gets_no_more_of_the_environment_than_it_needs_now() {
        system("env", &[("tells", "env | cut -d= -f1; echo \"$1\"")]);
        let (sock, _) = fake_comp("sistema-env", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let passe = porta::passes(&shared, &Vai::Brilho).await.unwrap();
        let said = in_task(epoch, Hands { shared: &shared, epoch }.run("tells", &["$HOME; echo a b"], Duration::from_secs(5), Some(&passe))).await.unwrap().said;
        let mut lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines.pop(), Some("$HOME; echo a b"), "an argument is one, whatever is in it");
        let own = ["PWD", "OLDPWD", "SHLVL", "_"];
        assert!(lines.contains(&"PATH") && lines.iter().all(|name| ENVIRONMENT.contains(name) || own.contains(name)), "{lines:?}");
    }

    #[test]
    fn a_window_does_what_is_asked_and_is_read_again() {
        crate::daemon::tests::stack::stays_within("sistema::a_window_does_what_is_asked_and_is_read_again", a_window_does_what_is_asked_and_is_read_again_now);
    }

    async fn a_window_does_what_is_asked_and_is_read_again_now() {
        system("focus", &[]);
        let state = |front: &str| showing(vec![titled("1", "firefox", "Loja", front == "1"), titled("2", "org.telegram.desktop", "Ana", front == "2")]);
        let mut states = vec![state("1"); 4];
        states.push(state("2"));
        let (sock, seen) = fake_comp_showing("sistema-focus", "ok", states);
        let done = now(&acting(&sock), &["focar", "telegram"]).await;
        assert_eq!(done, Ok("«Ana» agora está em frente".into()));
        let acts: Vec<Value> = asked_to_act(&seen).into_iter().filter(|op| op["op"] == "action").map(|op| op["action"].clone()).collect();
        assert_eq!(acts, [json!({ "type": "focus_window", "id": "2" })]);
        // One that is not there.
        let none = now(&acting(&sock), &["focar", "gimp"]).await;
        assert_eq!(none.unwrap_err(), "não foi feito: não achei a janela «gimp». Abertas: Loja; Ana");
    }

    #[test]
    fn closing_asks_nothing_and_tells_what_stays() {
        crate::daemon::tests::stack::stays_within("sistema::closing_asks_nothing_and_tells_what_stays", closing_asks_nothing_and_tells_what_stays_now);
    }

    async fn closing_asks_nothing_and_tells_what_stays_now() {
        system("close", &[]);
        let one = || titled("1", "firefox", "Loja", true);
        let two = || titled("2", "org.lumeos.Edit", "● texto", false);
        let mut states = vec![showing(vec![one(), two()]); 8];
        states.push(showing(vec![two()]));
        let (sock, seen) = fake_comp_showing("sistema-close", "ok", states);
        let shared = acting(&sock);
        let done = now(&shared, &["fechar", "todas"]).await.unwrap_err();
        assert!(done.contains("ainda está aberta") && done.ends_with("● texto"), "{done}");
        let closed: Vec<Value> = seen.lock().unwrap().iter().filter(|op| op["op"] == "action").map(|op| op["action"]["id"].clone()).collect();
        assert_eq!(closed, ["1", "2"]);
        assert!(!shared.lock().await.confirm.is_open());
    }

    #[test]
    fn a_program_is_killed_only_when_the_user_says_so() {
        crate::daemon::tests::stack::stays_within("sistema::a_program_is_killed_only_when_the_user_says_so", a_program_is_killed_only_when_the_user_says_so_now);
    }

    async fn a_program_is_killed_only_when_the_user_says_so_now() {
        system("kill", &[]);
        let mut child = std::process::Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let (pid, held) = (child.id(), child.stdin.take());
        let waits = std::thread::spawn(move || child.wait().unwrap());
        let of = |id: &str, title: &str, pid: u32| WmWindow { pid, ..titled(id, "firefox", title, id == "1") };
        let (sock, _) = fake_comp("sistema-kill", "ok");
        let shared = acting(&sock);
        let force = &["matar", "1"];
        {
            let mut st = shared.lock().await;
            st.wm_state = showing(vec![of("1", "Loja", pid), of("2", "Notas", pid)]).unwrap();
            st.asked = "fecha a loja".into();
        }
        assert!(now(&shared, force).await.unwrap_err().contains("quando você pede"));
        shared.lock().await.asked = "força o fechamento da loja".into();
        assert!(now(&shared, force).await.unwrap_err().contains("outras janelas, que fechariam junto: Notas"));
        // The user named one, and the model says all of them, the front one or nothing at all.
        for (asked, target) in [("mata o gimp", "todas"), ("mata o gimp", ""), ("mata o gimp", "1"), ("mata as notas", "todas")] {
            shared.lock().await.asked = asked.into();
            let said = now(&shared, &["matar", target]).await.unwrap_err();
            assert!(said.contains("não encerrei nada"), "{asked}, {target}: {said}");
        }
        shared.lock().await.asked = "força o fechamento da loja".into();
        assert!(!waits.is_finished());
        shared.lock().await.wm_state = showing(vec![of("1", "Loja", pid)]).unwrap();
        assert_eq!(now(&shared, force).await, Ok("encerrou à força: Loja".into()));
        assert!(!waits.join().unwrap().success());
        drop(held);
    }

    #[test]
    fn what_cannot_be_done_yet_is_said() {
        crate::daemon::tests::stack::stays_within("sistema::what_cannot_be_done_yet_is_said", what_cannot_be_done_yet_is_said_now);
    }

    async fn what_cannot_be_done_yet_is_said_now() {
        system("not-yet", &[]);
        let (sock, seen) = fake_comp("sistema-not-yet", "ok");
        let shared = acting(&sock);
        for (of, why) in [
            (&["monitor", "firefox", "DP-2"][..], "não sei qual é o monitor «DP-2»"),
            (&["mover", "firefox"], "para qual espaço"),
            (&["abrir", "photoshop"], "não achei o app"),
            (&["abrir", "/not/there.pdf"], "não achei o arquivo"),
            (&["brilho", "30%", "DP-1"], "não há brilho para ajustar nesta máquina"),
            (&["brilho", "30%"], "não há brilho para ajustar nesta máquina"),
        ] {
            let done = now(&shared, of).await.unwrap_err();
            assert!(done.starts_with("não foi feito: ") && done.contains(why), "{done}");
        }
        // A Dive that is off does nothing here either.
        shared.lock().await.config.enabled = false;
        assert!(now(&shared, &["fechar", "firefox"]).await.is_err());
        assert!(!seen.lock().unwrap().iter().any(|op| op["op"] == "action"));
    }

    #[test]
    fn a_monitor_is_found_by_what_people_call_it() {
        let out = |name: &str, make: &str| lume_wm::WmOutput { name: name.into(), make: make.into(), ..Default::default() };
        let wm = |outs: &[(&str, &str)]| WmState { outputs: outs.iter().map(|(name, make)| out(name, make)).collect(), ..WmState::default() };
        let window = WmWindow { output: "eDP-1".into(), ..WmWindow::default() };
        let two = wm(&[("eDP-1", "BOE"), ("HDMI-A-1", "Samsung")]);
        for (said, name) in [("HDMI-A-1", "HDMI-A-1"), ("hdmi", "HDMI-A-1"), ("o monitor da Samsung", "HDMI-A-1"), ("o outro monitor", "HDMI-A-1"), ("externo", "HDMI-A-1"), ("notebook", "eDP-1")] {
            assert_eq!(output_of(&two, &window, said).as_deref(), Ok(name), "{said}");
        }
        assert!(output_of(&two, &window, "LG").unwrap_err().contains("Há: eDP-1 (BOE); HDMI-A-1 (Samsung)"));
        assert!(output_of(&wm(&[("eDP-1", ""), ("DP-1", ""), ("DP-2", "")]), &window, "outro").is_err(), "which of the two?");
    }

    const CALCULATOR: &str = "[Desktop Entry]\nType=Application\nName=Calculator\nExec=lume-calc\nStartupWMClass=org.lumeos.Calc\n";

    /// Whatever name the Dive shows for a window, or the model finds in its list, is one that every act takes.
    #[test]
    fn a_name_that_was_told_can_be_used() {
        crate::daemon::tests::stack::stays_within("sistema::a_name_that_was_told_can_be_used", a_name_that_was_told_can_be_used_now);
    }

    async fn a_name_that_was_told_can_be_used_now() {
        let dir = system("told", &[]);
        std::fs::write(dir.join("apps/lume-calc.desktop"), CALCULATOR).unwrap();
        let calc = |focused: bool, workspace_id: i32| WmWindow { workspace_id, ..titled("2", "org.lumeos.Calc", "", focused) };
        let other = |focused: bool| titled("1", "firefox", "Loja", focused);
        let before = || showing(vec![other(true), calc(false, 1)]);
        for (n, target) in ["org.lumeos.Calc", "ORG.LUMEOS.CALC", "Calculator", "a calculadora"].into_iter().enumerate() {
            for (act, after, says) in [
                (&["focar", target][..], showing(vec![other(false), calc(true, 1)]), "«Calculator» agora está em frente"),
                (&["mover", target, "2"], showing(vec![other(true), calc(false, 2)]), "«Calculator» agora está no espaço 2"),
                (&["fechar", target], showing(vec![other(true)]), "fechou: Calculator"),
            ] {
                let mut states = vec![before(); 4];
                states.push(after);
                let (sock, seen) = fake_comp_showing(&format!("sistema-told-{n}-{}", act[0]), "ok", states);
                assert_eq!(now(&acting(&sock), act).await, Ok(says.into()), "{act:?}");
                let ids: Vec<Value> = seen.lock().unwrap().iter().filter(|op| op["op"] == "action").map(|op| op["action"]["id"].clone()).collect();
                assert_eq!(ids, ["2"], "{act:?}");
            }
        }
        // Each name in the list of what is open.
        let wm = called(
            showing(vec![calc(false, 1), other(true), titled("3", "org.app.X", "", false), titled("4", "org.app.X", "", false), titled("5", "firefox", "Notas — Mozilla Firefox", false), titled("6", "x", "●", false)]).unwrap(),
            &all_apps().await,
        );
        let apps = [app("firefox", "Firefox", "firefox"), app_in("lume-calc".into(), CALCULATOR, &|_| true).unwrap()];
        for w in &wm.windows {
            for name in [title_of(w), w.app_id.clone(), w.id.clone()] {
                assert!(windows_of(&wm, Some("1"), &name, &apps).iter().any(|found| found.id == w.id), "{name}");
            }
        }
        let ids = |said: &str| windows_of(&wm, Some("1"), said, &apps).into_iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!((ids("Notas — Mozilla Firefox"), ids("firefox"), ids("org.app.X")), (vec!["5".to_string()], vec!["1".into(), "5".into()], vec!["3".into(), "4".into()]));
        // And to open it again by that name.
        assert_eq!(best("org.lumeos.Calc", all_apps().await).unwrap()[0].name, "Calculator");
    }

    /// A private window of the user is not brought to the front, and no title of one is told.
    #[test]
    fn a_private_window_of_the_user_stays_where_it_is() {
        crate::daemon::tests::stack::stays_within("sistema::a_private_window_of_the_user_stays_where_it_is", a_private_window_of_the_user_stays_where_it_is_now);
    }

    async fn a_private_window_of_the_user_stays_where_it_is_now() {
        system("private", &[]);
        for (n, act) in ["focar", "restaurar"].into_iter().enumerate() {
            let open = || showing(vec![titled("1", "firefox", "Loja", true), titled("2", "org.exemplo.Diario", "segredo", false)]);
            let (sock, seen) = fake_comp_showing(&format!("sistema-private-{n}"), "ok", vec![open()]);
            let shared = acting(&sock);
            shared.lock().await.config.blocked_app_ids.push("diario".into());
            assert_eq!(now(&shared, &[act, "Diario"]).await, Err("não foi feito: \u{201c}Diario\u{201d} está na sua lista de janelas privadas, e com ela à vista eu não vejo a tela. Abra-a você.".into()), "{act}");
            assert!(now(&shared, &[act, "Agenda"]).await.is_err_and(|why| why.contains("Loja") && !why.contains("segredo") && !why.contains("Diario")), "{act}");
            assert!(!seen.lock().unwrap().iter().any(|op| op["op"] == "action"), "{act}");
        }
    }

    /// A name of signs alone is that name or none: never the window in front, and never all of them.
    #[test]
    fn a_name_of_signs_is_no_window_in_front() {
        crate::daemon::tests::stack::stays_within("sistema::a_name_of_signs_is_no_window_in_front", a_name_of_signs_is_no_window_in_front_now);
    }

    async fn a_name_of_signs_is_no_window_in_front_now() {
        system("signs", &[]);
        let two = |sign_in_front: bool| showing(vec![titled("1", "firefox", "Loja", !sign_in_front), titled("2", "x", "●", sign_in_front)]);
        for (n, act) in ["focar", "minimizar", "mover", "fechar"].into_iter().enumerate() {
            for sign_in_front in [false, true] {
                let after = match act {
                    "focar" => showing(vec![titled("1", "firefox", "Loja", false), titled("2", "x", "●", true)]),
                    "fechar" => showing(vec![titled("1", "firefox", "Loja", true)]),
                    _ => showing(vec![titled("1", "firefox", "Loja", true), WmWindow { minimized: true, workspace_id: 2, ..titled("2", "x", "●", false) }]),
                };
                let mut states = vec![two(sign_in_front); 4];
                states.push(after);
                let (sock, seen) = fake_comp_showing(&format!("sistema-signs-{n}-{sign_in_front}"), "ok", states);
                let campos: &[&str] = if act == "mover" { &["mover", "●", "2"] } else { &[act, "●"] };
                assert!(now(&acting(&sock), campos).await.is_ok(), "{act} {sign_in_front}");
                let acted: Vec<Value> = seen.lock().unwrap().iter().filter(|op| op["op"] == "action").map(|op| op["action"]["id"].clone()).collect();
                // One that is in front already is not asked to come there.
                assert_eq!(acted, if act == "focar" && sign_in_front { vec![] } else { vec!["2"] }, "{act} {sign_in_front}");
            }
            // One that nobody has.
            let (sock, seen) = fake_comp_showing(&format!("sistema-no-sign-{n}"), "ok", vec![two(false)]);
            let campos: &[&str] = if act == "mover" { &["mover", "★", "2"] } else { &[act, "★"] };
            let why = now(&acting(&sock), campos).await.unwrap_err();
            assert!(why.contains("não achei a janela «★»"), "{act}: {why}");
            assert!(!seen.lock().unwrap().iter().any(|op| op["op"] == "action"), "{act}");
        }
        let wm = two(false).unwrap();
        let ids = |said: &str| windows_of(&wm, Some("1"), said, &[]).into_iter().map(|w| w.id).collect::<Vec<_>>();
        for front in ["", "  ", "a janela", "Essa janela", "isso"] {
            assert_eq!(ids(front), ["1"], "{front:?}");
        }
        assert_eq!((ids("●"), ids("…"), ids("🙂")), (vec!["2".to_string()], vec![], vec![]));
        // And the same for what is killed, by the words of the user.
        let named = |asked: &str| to_kill(asked, &wm, Some("1"), &[]);
        assert!(named("mata o ●").is_empty() && named("mata o 🙂").is_empty());
        assert_eq!((named("mata!").len(), named("mata essa janela").len(), named("mata tudo").len()), (1, 1, 2));
    }
}
