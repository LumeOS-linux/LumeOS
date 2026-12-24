// SPDX-License-Identifier: GPL-3.0-or-later
//! What the direct Dive does to the computer without looking at the screen: an app opens, a window closes, the brightness
//! changes. No picture and no pointer; one round trip of the model for a whole list of them.
//!
//! The direct way calls [`faz`] once for each act. What it says is read back from the system after the act, in the words of the
//! user, and where it cannot be read it says that. Every program has a time limit and goes with everything it started when the
//! user presses Esc. Arguments are a list, never the text of a shell, and the environment of the daemon does not go along.

use std::cell::Cell;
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

use crate::brake::{Action, Brake};
use crate::daemon::{self, STOPPED, SharedState, halted, in_front, in_task, refresh_windows};
use crate::direct::Allowed;
use crate::router::normalize_pt;
use crate::trace;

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
    ("sys energia desempenho", "modo de energia: desempenho, equilibrado ou economia"),
    ("sys som 50", "volume em %, +10, -10, mudo ou ligado"),
    (r#"sys saida "Caixa""#, "por onde o som sai"),
    ("sys fone celular", "passa o fone Bluetooth para pc, celular ou tablet"),
    ("sys celular bateria", "diz como o celular está; sys celular wifi desligar, também dados e aviao; sys celular copiar \"texto\" põe na área de transferência dele"),
    ("sys wifi desligar", "liga ou desliga o Wi-Fi, ou entra numa rede já salva: sys wifi \"Casa\""),
    (r#"sys bluetooth "JBL" ligar"#, "conecta ou desconecta um aparelho pareado; sem o nome, liga ou desliga o Bluetooth: sys bluetooth ligar"),
    ("sys naoperturbe ligar", "liga ou desliga o não perturbe"),
    ("sys tema escuro", "tema escuro ou claro"),
    (r#"sys instalar "GIMP""#, "instala um app; a senha, se precisar, o usuário digita na janela do sistema, e nunca você"),
    (r#"sys desinstalar "GIMP""#, "tira um app instalado"),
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
        Some(format!("{{{}}} {}", fields.join(","), does.split("sys ").next().unwrap_or(does).trim_end_matches([':', ';', ' '])))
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
    /// As a line gives it: the name, and the fields in their order.
    pub(crate) fn of<S: AsRef<str>>(nome: &str, campos: &[S]) -> Result<Self, String> {
        let nome = normalize_pt(nome).replace(' ', "");
        let field = |i: usize| campos.get(i).map(|text| text.as_ref().trim().to_string()).unwrap_or_default();
        let (first, second) = (field(0), field(1));
        let (most, ato) = match nome.as_str() {
            "abrir" | "mover" => (2, Self { alvo: first, valor: second, ..Self::default() }),
            "energia" | "som" | "naoperturbe" | "tema" => (1, Self { valor: first, ..Self::default() }),
            "saida" | "fone" | "wifi" | "instalar" | "desinstalar" => (1, Self { alvo: first, ..Self::default() }),
            "celular" | "bluetooth" => (2, Self { alvo: first, valor: second, ..Self::default() }),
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
/// And once another window came first.
const OWN_WITHIN: Duration = Duration::from_millis(500);
const TOGGLED_WITHIN: Duration = Duration::from_millis(1000);
/// Of what a program writes, more than this is not kept.
const MAX_OUTPUT: usize = 64 * 1024;

/// What is known of an act that did not go well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// Nothing is other than it was: it may be asked for again.
    Same,
    /// It was asked for, and nobody read what came of it.
    Unread,
    /// It was asked for, and it was read: neither as before nor as asked.
    Other,
    /// What was asked for may still go on, whatever was read since.
    GoesOn,
}

tokio::task_local! {
    static END: Cell<End>;
}

/// Notes how the act stands, and gives what it was before. What goes on stays so.
fn ends(as_: End) -> End {
    END.try_with(|end| if end.get() == End::GoesOn { End::GoesOn } else { end.replace(as_) }).unwrap_or(End::Same)
}

/// For an error that was read back: nothing changed.
fn same(why: String) -> String {
    ends(End::Same);
    why
}

/// For an error that was read back: something else came of it.
fn other(why: String) -> String {
    ends(End::Other);
    why
}

/// Does one act for the task of `epoch`. What it says is for the user and for the model: what changed, or why nothing did.
pub(crate) async fn faz(shared: &Arc<Mutex<SharedState>>, epoch: u64, ato: &Ato) -> Result<String, String> {
    let began = Instant::now();
    // Whoever hears "não foi feito" asks for it again: that is only said of what surely did nothing.
    let done = END.scope(Cell::new(End::Same), async {
        in_task(epoch, act(shared, epoch, ato)).await.map_err(|why| match END.with(Cell::get) {
            End::Same if why.starts_with("não foi feito") => why,
            End::Same => format!("não foi feito: {why}"),
            End::Other => format!("não ficou como pedido: {why}"),
            End::Unread | End::GoesOn => format!("foi pedido, e não sei como ficou: {why}"),
        })
    });
    let done = done.await;
    let (ok, disse) = (done.is_ok(), done.as_ref().unwrap_or_else(|why| why));
    // A text of the user may be a password: only how long it is.
    let valor = if copies(ato) { format!("({} letras)", ato.valor.chars().count()) } else { ato.valor.clone() };
    trace::emit("sistema.ato", json!({ "nome": ato.nome, "alvo": ato.alvo, "valor": valor, "monitor": ato.monitor, "ok": ok, "disse": disse, "ms": began.elapsed().as_millis() as u64 }));
    done
}

/// Whether it hands a text of the user to another device.
fn copies(ato: &Ato) -> bool {
    normalize_pt(&ato.nome) == "celular" && COPY.contains(&normalize_pt(&ato.alvo).as_str())
}

const COPY: &[&str] = &["copiar", "area de transferencia"];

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
    let flips = || begins(&["lig", "deslig", "ativ", "desativ"]);
    match () {
        () if has(&["volume", "som"]) => begins(&["aument", "diminu", "abaix", "sub", "baix", "deix", "coloc", "poe", "ponha", "mud", "reduz", "tir", "deslig", "lig"]) && !has(&["video", "musica", "aba"]),
        () if has(&["desempenho", "economia", "equilibrado"]) => has(&["modo", "energia"]) && !flips() | has(&["modo"]),
        () if has(&["wifi", "bluetooth", "perturbe"]) => flips() && !has(&["celular", "tablet"]) && rest.split(' ').count() <= 4,
        () if has(&["tema", "modo"]) && has(&["escuro", "claro"]) => !has(&["site", "app", "pagina"]) && rest.split(' ').count() <= 5,
        () if has(&["fone", "fones", "headset"]) => begins(&["mov", "mand", "pass", "lev", "troc", "conect", "bot", "coloc"]) && has(&["celular", "pc", "computador", "tablet", "notebook"]),
        () if begins(&["instal"]) => (1..=3).contains(&spoken(rest).split(' ').count()) && !rest.is_empty(),
        () if begins(&["desinstal"]) => is_an_app(rest),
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
        return Err("os atos de sistema só rodam numa máquina virtual liberada para o Dive direto".into());
    }
    let by = Hands { shared, epoch };
    match normalize_pt(&ato.nome).replace(' ', "").as_str() {
        "abrir" => by.open(ato).await,
        "fechar" => by.close(&ato.alvo).await,
        "matar" => by.force(&ato.alvo).await,
        "focar" => by.window(&ato.alvo, "em frente", |id| WmAction::FocusWindow { id }, |w| w.focused).await,
        "minimizar" => by.window(&ato.alvo, "minimizada", |id| WmAction::MinimizeWindow { id }, |w| w.minimized).await,
        "restaurar" => by.window(&ato.alvo, "de volta na tela", |id| WmAction::RestoreWindow { id }, |w| !w.minimized).await,
        "telacheia" => by.window(&ato.alvo, "em tela cheia", |id| WmAction::ToggleFullscreen { id }, |w| w.fullscreen).await,
        "mover" => by.move_to(ato).await,
        "monitor" => by.to_monitor(ato).await,
        "energia" => by.power(&ato.valor).await,
        "som" => by.sound(&ato.valor).await,
        "saida" => by.sink(&ato.alvo).await,
        "fone" => by.headset(&ato.alvo).await,
        "celular" => by.phone(ato).await,
        "wifi" => by.wifi(&ato.alvo).await,
        "bluetooth" => by.bluetooth(ato).await,
        "naoperturbe" => by.quiet(&ato.valor).await,
        "tema" => by.theme(&ato.valor).await,
        "instalar" => by.install(&ato.alvo).await,
        "desinstalar" => by.uninstall(&ato.alvo).await,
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
        if let Some(pid) = self.0.filter(|pid| !out_of_reach(*pid)) {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

/// Whether a signal of the Dive does nothing to this process: it runs as root by now, as pacman does once the password was
/// typed. Before that the window that asks for it goes with the program.
fn out_of_reach(pid: Pid) -> bool {
    #[cfg(test)]
    if tests::AS_ROOT.lock().unwrap().contains(&pid.as_raw_nonzero().get()) {
        return true;
    }
    matches!(test_kill_process(pid), Err(rustix::io::Errno::PERM))
}

/// Of a program that changes something: what Esc leaves of it.
#[derive(Debug, Clone, Copy)]
enum After<'a> {
    Nothing,
    /// The program itself, once it runs as root: "a instalação de gimp".
    Whole(&'a str),
    /// What it asked a service or another device for, and those do by themselves: "a instalação de Foto pode terminar sozinha".
    MayEnd(&'a str),
}

/// What was started for a request and is not to be stopped halfway, if there is such a thing now.
#[derive(Debug, Clone, Default)]
pub(crate) struct GoesOn(Option<(Option<Pid>, String)>);

impl GoesOn {
    /// Has `st` tell of this from now on, unless another request took over since `turn`: what is left of the one before is not its own.
    fn is_left(self, st: &mut SharedState, turn: u64) {
        if st.turns == turn {
            st.goes_on = self;
        }
    }

    /// What the user reads when the request is stopped meanwhile: nothing of the Dive goes on, and this does.
    pub(crate) fn told(&self) -> Option<String> {
        match self.0.as_ref()? {
            (Some(pid), what) => out_of_reach(*pid).then(|| format!("Parei o pedido, mas {what} continua: não dá para parar no meio.")),
            (None, what) => Some(format!("Parei o pedido, mas {what}.")),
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
    async fn run(self, bin: &str, args: &[&str], limit: Duration) -> Result<Ran, String> {
        self.run_as(bin, args, limit, None).await
    }

    /// The same, for one that changes something, with what is left `after` it was stopped.
    async fn run_as(self, bin: &str, args: &[&str], limit: Duration, after: Option<After<'_>>) -> Result<Ran, String> {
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
            // Its end is for `Family`, which has all of them.
            .process_group(0);
        let turn = self.shared.lock().await.turns;
        let admitted = Brake::admit(self.shared, &Action::Program).await?;
        let mut child = admitted.clear().await?.start(&mut cmd)?;
        let before = if after.is_some() { ends(End::Unread) } else { End::Same };
        let mut family = Family(child.id().and_then(|pid| Pid::from_raw(pid as i32)));
        // Read to the end by themselves, whatever becomes of the request: a program that goes on would die of a pipe that nobody reads.
        let (said, complained) = (Arc::default(), Arc::default());
        let out = child.stdout.take().map(|out| tokio::spawn(read_into(out, Arc::clone(&said))));
        let err = child.stderr.take().map(|err| tokio::spawn(read_into(err, Arc::clone(&complained))));
        daemon::delivered();
        {
            let mut st = self.shared.lock().await;
            st.went_out();
            // Not before: a program that never started left nothing.
            let left = after.and_then(|after| match after {
                After::Nothing => None,
                After::Whole(what) => Some((Some(family.0?), what.to_string())),
                After::MayEnd(what) => Some((None, what.to_string())),
            });
            GoesOn(left).is_left(&mut st, turn);
        }
        let ended = {
            let ends = async {
                let status = child.wait().await;
                // Something that it left running may hold them open for good.
                let reads = async {
                    for read in [out, err].into_iter().flatten() {
                        let _ = read.await;
                    }
                };
                let _ = tokio::time::timeout(Duration::from_millis(200), reads).await;
                status
            };
            tokio::select! {
                biased;
                () = halted(self.shared, self.epoch) => return Err(STOPPED.into()),
                ended = tokio::time::timeout(limit, ends) => ended,
            }
        };
        let Ok(status) = ended else {
            if let (Some(After::Whole(what)), Some(pid)) = (after, family.0)
                && out_of_reach(pid)
            {
                ends(End::GoesOn);
                return Err(format!("{what} ainda não terminou, e continua: não dá para parar no meio"));
            }
            // First of all, whoever has the state. And what the user stops from here on is something else.
            drop(family);
            if let Some(After::MayEnd(_)) = after {
                ends(End::GoesOn);
            }
            GoesOn::default().is_left(&mut *self.shared.lock().await, turn);
            return Err(format!("«{}» não terminou em {} s, e foi encerrado", short(bin), limit.as_secs_f32().ceil()));
        };
        family.0 = None;
        GoesOn::default().is_left(&mut *self.shared.lock().await, turn);
        let status = status.map_err(|err| err.to_string())?;
        if after.is_some() && !status.success() {
            // It says so itself: it did not do it.
            ends(before);
        }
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
        let admitted = Brake::admit(self.shared, &Action::Direct(&action)).await?;
        admitted.brake.check()?;
        self.shared.lock().await.went_out();
        daemon::delivered();
        ends(End::Unread);
        daemon::send_admitted(self.shared, self.epoch, &admitted, &action).await
    }

    /// The windows that `said` is about, at least one, and what to call them.
    async fn meant(self, said: &str) -> Result<(WmState, Vec<WmWindow>), String> {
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
        let mut open: Vec<String> = wm.windows.iter().filter(|w| !is_the_dive(w)).map(title_of).collect();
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
        if there { Ok(format!("«{title}» agora está {state}")) } else { Err(other(format!("pedi, mas «{title}» não ficou {state}"))) }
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
            return Err(other(format!("pedi para fechar, mas ainda está aberta, talvez perguntando se salva: {}", left.join("; "))));
        }
        let titles: Vec<String> = found.iter().map(title_of).collect();
        Ok(format!("fechou: {}", titles.join("; ")))
    }

    /// Ends the program behind a window. Only when the user said so in these words, and only the one that they named: what the
    /// model asks for says which act it is, and never on what.
    async fn force(self, said: &str) -> Result<String, String> {
        // "Essa janela" is the one that was in front when they asked: something may have come up since.
        let (asked, front) = {
            let st = self.shared.lock().await;
            (st.asked.clone(), st.asked_in.clone().or_else(|| in_front(&st.wm_state).map(|w| w.id.clone())))
        };
        if !asks_to_kill(&asked) {
            return Err("só encerro um programa à força quando você pede com essas palavras".into());
        }
        if spares_one(&asked) {
            return Err("o pedido poupa algum programa, e não sei separar com certeza: diga só o nome do que é para encerrar".into());
        }
        let (wm, found) = self.meant(said).await?;
        let named = to_kill(&asked, &wm, front.as_deref(), &all_apps().await);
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
        let pids: Vec<Pid> = pids.into_iter().filter_map(|pid| Pid::from_raw(pid as i32)).collect();
        for signal in [Signal::TERM, Signal::KILL] {
            let clear = Brake::admit(self.shared, &Action::Program).await?.clear().await?;
            clear.touch(async { pids.iter().for_each(|&pid| { let _ = kill_process(pid, signal); }) }).await?;
            ends(End::Unread);
            let end = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < end {
                if pids.iter().all(|&pid| matches!(test_kill_process(pid), Err(rustix::io::Errno::SRCH))) {
                    let titles: Vec<String> = found.iter().map(title_of).collect();
                    return Ok(format!("encerrou à força: {}", titles.join("; ")));
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        }
        Err(other("mandei encerrar à força, e o programa ainda está rodando".into()))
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
        let admitted = Brake::admit(self.shared, &Action::Direct(&action)).await?;
        ends(End::Unread);
        match admitted.window_to_output(&window.id, &output).await {
            Ok(there) => {
                daemon::delivered();
                self.shared.lock().await.went_out();
                if there == output { Ok(format!("«{title}» agora está em {there}")) } else { Err(other(format!("pedi {output}, mas «{title}» está em {there}"))) }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Err(same(NO_MONITOR_YET.into())),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Runs what changes something, and `Err` with what it complained of when it did not go well.
    async fn does(self, bin: &str, args: &[&str], limit: Duration) -> Result<String, String> {
        self.does_as(bin, args, limit, Some(After::Nothing)).await
    }

    /// What a program tells, and it changes nothing.
    async fn reads(self, bin: &str, args: &[&str], limit: Duration) -> Result<String, String> {
        self.does_as(bin, args, limit, None).await
    }

    async fn does_as(self, bin: &str, args: &[&str], limit: Duration, after: Option<After<'_>>) -> Result<String, String> {
        let ran = self.run_as(bin, args, limit, after).await?;
        if ran.ok { Ok(ran.said) } else { Err(complaint(&ran).unwrap_or_else(|| format!("«{}» falhou sem dizer por quê", short(bin)))) }
    }

    async fn power(self, said: &str) -> Result<String, String> {
        const MODES: [(&str, &str); 3] = [("performance", "desempenho"), ("balanced", "equilibrado"), ("power-saver", "economia")];
        let plain = normalize_pt(said);
        let has = |all: &[&str]| all.iter().any(|begins| plain.split(' ').any(|word| word.starts_with(begins)));
        let mode = match () {
            () if has(&["desempenh", "performance", "maxim", "turbo"]) => MODES[0],
            () if has(&["equilibr", "balance", "normal", "medio"]) => MODES[1],
            () if has(&["econom", "poup", "saver", "bateria"]) => MODES[2],
            () => return Err(format!("não conheço o modo de energia «{said}»: há desempenho, equilibrado e economia")),
        };
        let set = self.does("powerprofilesctl", &["set", mode.0], QUICK).await;
        let now = self.reads("powerprofilesctl", &["get"], QUICK).await?;
        let shown = MODES.iter().find(|(id, _)| *id == now.trim()).map_or(now.trim(), |(_, name)| *name);
        if now.trim() == mode.0 { Ok(format!("modo de energia agora: {shown}")) } else { Err(same(format!("o modo de energia continua em {shown}{}", because(set.err())))) }
    }

    async fn sound(self, said: &str) -> Result<String, String> {
        const HERE: &str = "@DEFAULT_SINK@";
        let mute = match normalize_pt(said).as_str() {
            "mudo" | "mutar" | "silencio" | "sem som" | "0" => Some(true),
            _ => on_or_off(said).map(|on| !on),
        };
        let read = async || -> Result<(Option<u32>, bool), String> {
            let volume = self.reads("pactl", &["get-sink-volume", HERE], QUICK).await?;
            let muted = self.reads("pactl", &["get-sink-mute", HERE], QUICK).await?;
            Ok((volume.split_whitespace().find_map(|word| word.strip_suffix('%')?.parse().ok()), muted.contains("yes")))
        };
        if let Some(mute) = mute {
            self.does("pactl", &["set-sink-mute", HERE, if mute { "1" } else { "0" }], QUICK).await?;
            return match read().await? {
                (volume, now) if now == mute => Ok(if now { "o som está mudo".into() } else { volume.map_or_else(|| "o som está ligado; não consegui ler o volume".into(), |volume| format!("o som está ligado, em {volume}%")) }),
                _ => Err(same("pedi, e o som não mudou".into())),
            };
        }
        let wanted = Level::of(said).ok_or_else(|| format!("não entendi o volume «{said}»"))?;
        let before = read().await?.0.ok_or("não consegui ler o volume")?;
        let aim = wanted.from(before);
        self.does("pactl", &["set-sink-volume", HERE, &format!("{aim}%")], QUICK).await?;
        self.does("pactl", &["set-sink-mute", HERE, "0"], QUICK).await?;
        match read().await? {
            (Some(now), false) if now.abs_diff(aim) <= 1 => Ok(format!("volume agora {now}% (era {before}%)")),
            (Some(now), muted) => {
                let why = format!("pedi {aim}%, e o volume está em {now}%{}", if muted { ", mudo" } else { "" });
                Err(if now == before { same(why) } else { other(why) })
            }
            (None, _) => Err(format!("pedi {aim}%, e não consegui ler o volume")),
        }
    }

    async fn sink(self, said: &str) -> Result<String, String> {
        let list = self.reads("pactl", &["-f", "json", "list", "sinks"], QUICK).await?;
        let list: Value = serde_json::from_str(&list).map_err(|_| "não consegui ler as saídas de som")?;
        let all: Vec<(&str, &str)> = list.as_array().into_iter().flatten().filter_map(|sink| Some((sink["name"].as_str()?, sink["description"].as_str().or(sink["name"].as_str())?))).collect();
        let wanted = spoken(said);
        let found = all.iter().find(|(name, shown)| normalize_pt(shown) == wanted || *name == said).or_else(|| all.iter().find(|(_, shown)| has_words(&normalize_pt(shown), &wanted)));
        let Some(&(name, shown)) = found else {
            return Err(format!("não achei a saída «{said}». Há: {}", all.iter().map(|(_, shown)| *shown).collect::<Vec<_>>().join("; ")));
        };
        self.does("pactl", &["set-default-sink", name], QUICK).await?;
        let now = self.reads("pactl", &["get-default-sink"], QUICK).await?;
        if now.trim() == name { Ok(format!("o som agora sai por {shown}")) } else { Err(same(format!("pedi {shown}, e o som continua em {}", all.iter().find(|(name, _)| *name == now.trim()).map_or(now.trim(), |(_, shown)| *shown)))) }
    }

    /// Asks the other devices of the user, through lumed, which goes on with it by itself.
    async fn ctl(self, args: &[&str], limit: Duration, after: Option<After<'_>>) -> Result<Value, String> {
        let before = END.try_with(Cell::get).unwrap_or(End::Same);
        let ran = self.run_as("lume-ctl", args, limit, after).await?;
        // An answer that never came says nothing of what the other device did.
        let unread = |why: String| {
            ends(if after.is_some() { End::Unread } else { before });
            why
        };
        let answer: Value = serde_json::from_str(&ran.said).unwrap_or_default();
        // It says of a headset that did not go that it asked for it.
        match [&answer["error"], &answer["data"]["error"]].into_iter().find_map(Value::as_str) {
            Some(why) => {
                let short: String = why.chars().take(160).collect();
                let is_late = ["timeout", "timed out", "no answer", "no reply"].iter().any(|late| why.to_lowercase().contains(late));
                ends(before);
                Err(if is_late { unread(short) } else { short })
            }
            None if ran.ok && answer["ok"] == true && answer["data"]["ok"] != false => Ok(answer["data"].clone()),
            None => Err(unread(complaint(&ran).unwrap_or_else(|| "o lumed não respondeu".into()))),
        }
    }

    async fn headset(self, said: &str) -> Result<String, String> {
        let (to, name) = match normalize_pt(said).as_str() {
            "pc" | "computador" | "notebook" | "desktop" => ("pc", "o PC"),
            "celular" | "telefone" | "phone" | "fone" => ("phone", "o celular"),
            "tablet" => ("tablet", "o tablet"),
            _ => return Err(format!("não conheço o aparelho «{said}»: há pc, celular e tablet")),
        };
        let now = self.ctl(&["fone", to], Duration::from_secs(60), Some(After::MayEnd(&format!("o fone ainda pode passar para {name}")))).await?;
        let with = now["with"].as_str().unwrap_or_default();
        let battery = now["battery"].as_i64().filter(|left| *left >= 0).map(|left| format!(", com {left}% de bateria")).unwrap_or_default();
        match with {
            "" => Ok(format!("mandei o fone para {name}, mas o sistema não disse com quem ele ficou")),
            "none" => Err(other(format!("mandei o fone para {name}, mas ele não está com nenhum aparelho"))),
            with if with == to || to == "pc" && !matches!(with, "phone" | "tablet") => Ok(format!("o fone agora está com {name}{battery}")),
            with => Err(other(format!("o fone está com {}", match with { "pc" => "o PC", "phone" => "o celular", "tablet" => "o tablet", with => with }))),
        }
    }

    async fn phone(self, ato: &Ato) -> Result<String, String> {
        let limit = Duration::from_secs(12);
        let status = async || self.ctl(&["phone-status", "phone"], limit, None).await.map(|data| data["status"].clone());
        let (what, value) = (normalize_pt(&ato.alvo), ato.valor.as_str());
        if COPY.contains(&what.as_str()) {
            self.ctl(&["clip", "--to", "phone", "--", value], limit, Some(After::MayEnd("o texto ainda pode chegar ao celular"))).await?;
            return Ok("mandei o texto para a área de transferência do celular; ele não confirma que recebeu".into());
        }
        let radio = match what.as_str() {
            "wifi" | "wi fi" => Some(("wifi", "/wifi/on", "o Wi-Fi do celular")),
            "dados" | "dados moveis" | "4g" | "5g" => Some(("data", "/mobile_data", "os dados do celular")),
            "aviao" | "modo aviao" => Some(("airplane", "/airplane", "o modo avião do celular")),
            _ => None,
        };
        let shows = |on: bool| if on { "ligado" } else { "desligado" };
        if let Some((radio, at, name)) = radio.filter(|_| !value.is_empty()) {
            let on = on_or_off(value).ok_or_else(|| format!("não entendi «{value}»: ligar ou desligar"))?;
            self.ctl(&["phone-status", "phone", "--set", radio, "--state", if on { "on" } else { "off" }], limit, Some(After::MayEnd(&format!("{name} ainda pode ficar {}", shows(on))))).await?;
            // Without that radio the phone may be out of reach from now on.
            return match status().await.ok().and_then(|now| now.pointer(at)?.as_bool()) {
                Some(now) if now == on => Ok(format!("{name}: {}", shows(now))),
                Some(now) => Err(same(format!("{name} continua {}", shows(now)))),
                None => Ok(format!("pedi {name} {}, mas não consegui ler como ficou", shows(on))),
            };
        }
        let now = status().await?;
        let mut said = Vec::new();
        if let Some(level) = now.pointer("/battery/level").and_then(Value::as_i64) {
            said.push(format!("bateria {level}%{}", if now["battery"]["charging"] == true { ", carregando" } else { "" }));
        }
        if let Some(on) = now.pointer("/wifi/on").and_then(Value::as_bool) {
            let net = now["wifi"]["ssid"].as_str().filter(|net| on && !net.is_empty()).map(|net| format!(" em {net}")).unwrap_or_default();
            said.push(format!("Wi-Fi {}{net}", shows(on)));
        }
        said.extend(now["mobile_data"].as_bool().map(|on| format!("dados {}", if on { "ligados" } else { "desligados" })));
        if said.is_empty() { Err("o celular não disse como está".into()) } else { Ok(format!("celular: {}", said.join("; "))) }
    }

    async fn wifi(self, said: &str) -> Result<String, String> {
        if let Some(on) = on_or_off(said) {
            self.does("nmcli", &["radio", "wifi", if on { "on" } else { "off" }], QUICK).await?;
            let now = self.reads("nmcli", &["-t", "-f", "WIFI", "radio"], QUICK).await?.trim() == "enabled";
            return if now == on { Ok(format!("Wi-Fi {}", if now { "ligado" } else { "desligado" })) } else { Err(same("pedi, e o Wi-Fi não mudou".into())) };
        }
        let saved = self.reads("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"], QUICK).await?;
        let saved: Vec<String> = saved.lines().filter_map(|line| line.strip_suffix(":802-11-wireless")).map(|name| name.replace("\\:", ":").replace("\\\\", "\\")).collect();
        let wanted = normalize_pt(said);
        let net = saved.iter().find(|net| normalize_pt(net) == wanted).or_else(|| saved.iter().find(|net| has_words(&normalize_pt(net), &wanted)));
        let Some(net) = net else { return Err(format!("a rede «{said}» não está salva; entre nela uma vez pelos Ajustes. Salvas: {}", saved.join("; "))) };
        self.does_as("nmcli", &["-w", "20", "connection", "up", "id", net], Duration::from_secs(25), Some(After::MayEnd(&format!("a conexão à rede {net} pode terminar sozinha")))).await?;
        let on = self.reads("nmcli", &["-t", "-f", "NAME", "connection", "show", "--active"], QUICK).await?;
        if on.lines().any(|line| line.replace("\\:", ":") == *net) { Ok(format!("Wi-Fi conectado em {net}")) } else { Err(other(format!("não entrou em {net}"))) }
    }

    async fn bluetooth(self, ato: &Ato) -> Result<String, String> {
        if let Some(on) = on_or_off(&ato.alvo) {
            self.does("bluetoothctl", &["power", if on { "on" } else { "off" }], Duration::from_secs(6)).await?;
            let now = self.reads("bluetoothctl", &["show"], QUICK).await?.contains("Powered: yes");
            return if now == on { Ok(format!("Bluetooth {}", if now { "ligado" } else { "desligado" })) } else { Err(same("pedi, e o Bluetooth não mudou".into())) };
        }
        let on = if ato.valor.is_empty() { true } else { on_or_off(&ato.valor).ok_or_else(|| format!("não entendi «{}»: ligar ou desligar", ato.valor))? };
        let paired = self.reads("bluetoothctl", &["devices"], QUICK).await?;
        let paired: Vec<(&str, &str)> = paired.lines().filter_map(|line| line.strip_prefix("Device ")?.split_once(' ')).collect();
        let wanted = spoken(&ato.alvo);
        let Some((mac, name)) = paired.iter().find(|(_, name)| has_words(&normalize_pt(name), &wanted)) else {
            return Err(format!("não achei o aparelho «{}». Pareados: {}", ato.alvo, paired.iter().map(|(_, name)| *name).collect::<Vec<_>>().join("; ")));
        };
        let connects = format!("a conexão com {name} pode terminar sozinha");
        let did = self.does_as("bluetoothctl", &[if on { "connect" } else { "disconnect" }, mac], Duration::from_secs(20), on.then_some(After::MayEnd(&connects))).await;
        let now = self.reads("bluetoothctl", &["info", mac], QUICK).await?.contains("Connected: yes");
        if now == on { Ok(format!("{name} {}", if now { "conectado" } else { "desconectado" })) } else { Err(same(format!("{name} continua {}{}", if now { "conectado" } else { "desconectado" }, because(did.err())))) }
    }

    async fn quiet(self, said: &str) -> Result<String, String> {
        let on = on_or_off(said).ok_or_else(|| format!("não entendi «{said}»: ligar ou desligar"))?;
        self.does("lume-bar", &["msg", "dnd", if on { "true" } else { "false" }], QUICK).await?;
        Ok(format!("mandei {} o não perturbe; a barra não diz como ficou", if on { "ligar" } else { "desligar" }))
    }

    async fn theme(self, said: &str) -> Result<String, String> {
        let plain = normalize_pt(said);
        let (mode, name) = match () {
            () if plain.contains("escur") || plain.contains("dark") => ("dark", "escuro"),
            () if plain.contains("clar") || plain.contains("light") => ("light", "claro"),
            () => return Err(format!("não conheço o tema «{said}»: há escuro e claro")),
        };
        // The service of the Dive does not look there by itself.
        let own = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/bin/toggle-theme")).filter(|own| own.is_file() && place().programs.is_none());
        let tool = own.map_or_else(|| "toggle-theme".into(), |own| own.to_string_lossy().into_owned());
        let did = self.does_as(&tool, &[mode, "-q", "--no-notify"], Duration::from_secs(10), Some(After::MayEnd("a troca do tema pode ter ficado pela metade, ou terminar sozinha"))).await;
        let now = self.reads(&tool, &["status"], QUICK).await?;
        if now.trim() == mode { Ok(format!("tema {name}")) } else { Err(same(format!("o tema não mudou{}", because(did.err())))) }
    }

    async fn install(self, said: &str) -> Result<String, String> {
        let name = said.trim();
        if name.is_empty() || name.starts_with('-') || name.chars().any(char::is_control) {
            return Err("faltou dizer o que instalar".into());
        }
        // A page may tell the model to.
        if !begins_a_word(&self.shared.lock().await.asked, &["instal", "baix", "download"]) {
            return Err("só instalo um app quando você pede para instalar".into());
        }
        if !has_words(&normalize_pt(&self.shared.lock().await.asked), &spoken(name)) {
            return Err(format!("o seu pedido não fala em «{name}», e não instalei nada"));
        }
        // "GIMP" is "gimp" there, and "Visual Studio" may be "visual-studio".
        let plain = normalize_pt(name);
        for package in [name.to_lowercase(), plain.replace(' ', "-"), plain.replace(' ', "")] {
            if !is_a_package(&package) {
                continue;
            }
            if self.run("pacman", &["-Q", &package], QUICK).await.is_ok_and(|ran| ran.ok) {
                return Ok(format!("{package} já estava instalado"));
            }
            if self.run("pacman", &["-Si", &package], Duration::from_secs(5)).await.is_ok_and(|ran| ran.ok) {
                let did = self.does_as("pkexec", &["pacman", "-S", "--needed", "--noconfirm", &package], LONG, Some(After::Whole(&format!("a instalação de {package}")))).await;
                let there = self.run("pacman", &["-Q", &package], QUICK).await?;
                return if there.ok { Ok(format!("instalou {}", there.said.trim())) } else { Err(not_there(&package, did.err())) };
            }
        }
        let found = self.reads("flatpak", &["search", "--columns=application,name", name], Duration::from_secs(30)).await.unwrap_or_default();
        let found: Vec<(&str, &str)> = found.lines().filter_map(|line| line.split_once('\t')).map(|(id, name)| (id.trim(), name.trim())).filter(|(id, _)| id.contains('.') && is_a_package(id)).collect();
        let exact: Vec<&(&str, &str)> = found.iter().filter(|(id, shown)| normalize_pt(shown) == plain || id.eq_ignore_ascii_case(name)).collect();
        let (id, shown) = match (&exact[..], &found[..]) {
            ([one], _) => **one,
            ([], [one]) if has_words(&normalize_pt(one.1), &plain) => *one,
            (_, []) => return Err(format!("não achei «{said}» para instalar, nem no pacman nem no flatpak")),
            (exact, all) => {
                let some: Vec<String> = if exact.is_empty() { all.iter().collect() } else { exact.to_vec() }.iter().take(5).map(|(id, shown)| format!("{shown} ({id})")).collect();
                return Err(format!("há mais de um «{said}», e não escolhi: {}", some.join("; ")));
            }
        };
        let did = self.does_as("flatpak", &["install", "-y", "--noninteractive", id], LONG, Some(After::MayEnd(&format!("a instalação de {shown} pode terminar sozinha")))).await;
        if self.run("flatpak", &["info", id], QUICK).await?.ok { Ok(format!("instalou {shown} ({id})")) } else { Err(not_there(shown, did.err())) }
    }

    async fn uninstall(self, said: &str) -> Result<String, String> {
        let mut found = best(said, all_apps().await)?;
        let app = found.remove(0);
        // Taken away is more than opened: only the one that is meant for sure.
        if app.fits(&spoken(said)) < IN_THE_NAME || !found.is_empty() {
            let some: Vec<String> = std::iter::once(app).chain(found).map(|app| app.name).collect();
            return Err(format!("não tenho certeza de qual é «{said}», e não tirei nada. Pode ser: {}", some.join("; ")));
        }
        if !names_to_remove(&self.shared.lock().await.asked, &app) {
            return Err(format!("o seu pedido não diz para desinstalar {}, e não tirei nada", app.name));
        }
        let file = app.file.to_string_lossy().into_owned();
        if file.contains("/flatpak/") {
            let id = app.file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let did = self.does_as("flatpak", &["uninstall", "-y", "--noninteractive", &id], LONG, Some(After::MayEnd(&format!("a remoção de {} pode terminar sozinha", app.name)))).await;
            return if self.run("flatpak", &["info", &id], QUICK).await?.ok { Err(same(format!("{} continua instalado{}", app.name, because(did.err())))) } else { Ok(format!("desinstalou {}", app.name)) };
        }
        let owner = self.run("pacman", &["-Qoq", &file], QUICK).await?;
        let package = owner.said.trim().to_string();
        if !owner.ok || !is_a_package(&package) {
            return Err(format!("{} não veio do pacman nem do flatpak, e não sei como tirar", app.name));
        }
        if package.starts_with("lumeos") {
            return Err(format!("{} faz parte do LumeOS: tirar o pacote {package} levaria o resto junto", app.name));
        }
        // One package may have many apps: whoever takes Writer away takes all of LibreOffice.
        let files = self.run("pacman", &["-Qlq", &package], QUICK).await?.said;
        let with_it: Vec<String> = all_apps().await.into_iter().filter(|other| other.file != app.file && files.lines().any(|file| Path::new(file) == other.file)).map(|other| other.name).collect();
        let with_it = if with_it.is_empty() { String::new() } else { format!("; saíram junto: {}", with_it.join("; ")) };
        let did = self.does_as("pkexec", &["pacman", "-R", "--noconfirm", &package], LONG, Some(After::Whole(&format!("a remoção de {package}")))).await;
        if self.run("pacman", &["-Q", &package], QUICK).await?.ok { Err(same(format!("{} continua instalado{}", app.name, because(did.err())))) } else { Ok(format!("desinstalou {} (pacote {package}){with_it}", app.name)) }
    }

    async fn open(self, ato: &Ato) -> Result<String, String> {
        let (said, mut with) = (ato.alvo.as_str(), ato.valor.as_str());
        let (bin, args, name, also, of) = if let Some(address) = [said, with].into_iter().find(|text| is_address(text)).filter(|_| said.is_empty() || is_address(said)) {
            with = address;
            let address = file_or_site(address)?;
            ("xdg-open".to_string(), vec![address.clone()], address, Vec::new(), None)
        } else {
            let with = if with.is_empty() { None } else { Some(file_or_site(with)?) };
            let config = self.shared.lock().await.config.clone();
            // What the user wrote for it comes before any name of the system.
            if config.resolve_alias(said).is_some() {
                let chosen = crate::open::plan(Some(said), None, &[], &config, &daemon::command_exists)?;
                (chosen.bin, chosen.args, said.to_string(), Vec::new(), None)
            } else {
                let mut found = best(said, all_apps().await)?;
                let app = found.remove(0);
                let mut line = command_of(&app, with.as_deref())?;
                if app.terminal {
                    line.splice(0..0, ["lume-term".to_string(), "-e".to_string()]);
                }
                (line.remove(0), line, app.name.clone(), found.into_iter().map(|app| app.name).collect(), Some(app).filter(|app| !app.terminal))
            }
        };
        let before: HashSet<String> = self.windows().await?.windows.into_iter().map(|w| w.id).collect();
        let site = Some(with).filter(|with| with.starts_with("http"));
        daemon::launch(self.shared, self.epoch, (&bin, site), &args, (None, None), || Ok(())).await?;
        ends(End::Unread);
        let also = if also.is_empty() { String::new() } else { format!(". Parecidos: {}", also.join("; ")) };
        let is_new = |w: &WmWindow| !before.contains(&w.id) && !is_the_dive(w);
        // Of an address nobody knows whose window it opens in.
        let is_its = |w: &WmWindow| is_new(w) && of.as_ref().is_none_or(|app| app.may_be_of(w));
        if self.until(WINDOW_WITHIN, |wm| wm.windows.iter().any(is_new)).await? {
            // The one that came may be of something else, and its own a moment behind.
            let own = self.until(OWN_WITHIN, |wm| wm.windows.iter().any(is_its)).await?;
            let now = called(self.windows().await?, &all_apps().await);
            let new = now.windows.iter().find(|w| is_its(w)).or_else(|| now.windows.iter().find(|w| is_new(w))).map(title_of).unwrap_or_default();
            return Ok(if own { format!("abriu {name}; janela nova: «{new}»{also}") } else { format!("mandei abrir {name}; a janela que apareceu pode ser de outro programa: «{new}»{also}") });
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
        // Another screen than the one that the user is at: they have to read so.
        let mut instead = "";
        if external {
            match self.monitor(&ato.monitor, &here).await {
                Ok((bus, name)) => return self.set_monitor(&bus, &name, wanted).await,
                Err(why) if why == STOPPED => return Err(why),
                Err(_) if panel.is_none() && !is_here("ddcutil") => return Err(NO_BRIGHTNESS.into()),
                Err(why) if !said.is_empty() || panel.is_none() => return Err(why),
                Err(_) => instead = "não consegui mudar o monitor em que você está, e mudei a tela do notebook: ",
            }
        }
        let panel = panel.ok_or(NO_BRIGHTNESS)?;
        let before = level_of(&panel).ok_or("não consegui ler o brilho da tela")?;
        let aim = wanted.from(before);
        let ran = self.run_as("brightnessctl", &["set", &format!("{aim}%"), "-q"], Duration::from_secs(2), Some(After::Nothing)).await?;
        let told = told(before, aim, level_of(&panel), &ran, "");
        told.map(|told| format!("{instead}{told}")).map_err(|why| if instead.is_empty() { why } else { format!("não consegui mudar o monitor em que você está; na tela do notebook, {why}") })
    }

    /// The bus and the name of the monitor that is meant.
    async fn monitor(self, said: &str, here: &str) -> Result<(String, String), String> {
        let ran = self.run("ddcutil", &["detect", "--brief"], Duration::from_secs(6)).await?;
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
        let read = async || self.run("ddcutil", &["getvcp", "10", "--bus", bus, "--brief"], Duration::from_secs(3)).await.map(|ran| vcp_in(&ran.said));
        let before = read().await?.ok_or_else(|| format!("não consegui ler o brilho de {name}"))?;
        let aim = wanted.from(before);
        let ran = self.run_as("ddcutil", &["setvcp", "10", &aim.to_string(), "--bus", bus], Duration::from_secs(3), Some(After::Nothing)).await?;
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

/// For what only reads or flips something.
const QUICK: Duration = Duration::from_secs(4);
/// For a download, and for the password that the user types in the window of the system.
const LONG: Duration = Duration::from_secs(15 * 60);

/// The last thing that a program wrote of what went wrong.
fn complaint(ran: &Ran) -> Option<String> {
    let line = [&ran.complained, &ran.said].into_iter().find_map(|text| text.lines().rev().map(str::trim).find(|line| !line.is_empty()))?;
    Some(line.chars().take(160).collect())
}

/// Of an app that was to be installed and is not there: it may still come, when what brings it was not over.
fn not_there(name: &str, why: Option<String>) -> String {
    let is_over = ends(End::Same) != End::GoesOn;
    format!("{name} {}{}", if is_over { "não foi instalado" } else { "ainda não aparece instalado" }, because(why))
}

fn because(why: Option<String>) -> String {
    why.map(|why| format!(" ({why})")).unwrap_or_default()
}

fn on_or_off(said: &str) -> Option<bool> {
    match normalize_pt(said).as_str() {
        "ligar" | "liga" | "ligue" | "ligado" | "ligados" | "ativar" | "ativado" | "conectar" | "conecta" | "on" | "sim" | "true" => Some(true),
        "desligar" | "desliga" | "desligue" | "desligado" | "desligados" | "desativar" | "desativado" | "desconectar" | "desconecta" | "off" | "nao" | "false" => Some(false),
        _ => None,
    }
}

/// Whether `name` can be one of pacman, and nothing that it would read as an option or a file.
fn is_a_package(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '@'))
}

const NO_BRIGHTNESS: &str = "não há brilho para ajustar nesta máquina";

/// Whether that program can start here.
fn is_here(bin: &str) -> bool {
    place().programs.map_or_else(|| daemon::command_exists(bin), |dir| dir.join(bin).is_file())
}

/// What the user reads of a brightness, `now` as it was read after the act.
fn told(before: u32, aim: u32, now: Option<u32>, ran: &Ran, at: &str) -> Result<String, String> {
    let why = ran.complained.lines().next().map(|line| format!(" ({})", line.chars().take(120).collect::<String>())).unwrap_or_default();
    match now {
        Some(now) if now.abs_diff(aim) <= 2 => Ok(format!("brilho agora {now}%{at} (era {before}%)")),
        Some(now) => {
            let why = format!("pedi {aim}%, e o brilho{at} está em {now}%{why}");
            Err(if now == before { same(why) } else { other(why) })
        }
        None if ran.ok => Ok(format!("pedi brilho {aim}%{at}, mas não consegui ler como ficou")),
        None => Err(same(format!("o brilho{at} não mudou{why}"))),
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

/// Whether something of `text` is lost once it is in plain words: "●", or an emoji.
fn has_a_sign(text: &str) -> bool {
    text.chars().any(|c| !c.is_alphanumeric() && !c.is_whitespace() && !".,;:!?'\"()-«»“”".contains(c))
}

/// Whether `said` is the window in front: with nothing said at all, and by the words for it. "●" is neither: nothing is left of it
/// here, and it may be the title of another one.
fn names_the_front(said: &str) -> bool {
    said.trim().is_empty() || !has_a_sign(said) && matches!(normalize_pt(said).as_str(), "janela" | "a janela" | "esta" | "essa" | "esta janela" | "essa janela" | "janela atual" | "atual" | "a da frente" | "janela da frente" | "este" | "esse" | "isso" | "isto" | "este app" | "esse app" | "este programa" | "esse programa" | "app" | "programa" | "o app" | "o programa")
}

/// Whether the user asked in so many words that a program is ended by force.
fn asks_to_kill(asked: &str) -> bool {
    let asked = normalize_pt(asked);
    let words: Vec<&str> = asked.split_whitespace().collect();
    let begins = |with: &[&str]| words.iter().enumerate().any(|(i, word)| with.iter().any(|w| word.starts_with(w)) && !(i > 0 && words[i - 1] == "nao"));
    let says = |all: &[&str]| words.iter().enumerate().any(|(i, word)| all.contains(word) && !(i > 0 && words[i - 1] == "nao"));
    says(&["mata", "mate", "matar", "kill"]) || begins(&["forc"]) && begins(&["fech", "encerr", "finaliz"])
}

fn begins_a_word(asked: &str, with: &[&str]) -> bool {
    normalize_pt(asked).split(' ').any(|word| with.iter().any(|begins| word.starts_with(begins)))
}

/// Whether the user asked, in their own words, that this app is taken away.
fn names_to_remove(asked: &str, app: &App) -> bool {
    let plain = normalize_pt(asked);
    let words: Vec<&str> = plain.split(' ').collect();
    let is_named = |some: &[&str]| some.join(" ").len() > 2 && app.fits(&some.join(" ")) >= IN_THE_NAME;
    // "Tira o GIMP", but not "apaga a linha no GIMP": these say it only right before the name.
    let right_before = || {
        words.iter().enumerate().filter(|(_, word)| ["remov", "tir", "apag", "exclu", "delet"].iter().any(|begins| word.starts_with(begins))).any(|(i, _)| {
            let skip = words[i + 1..].iter().take_while(|word| matches!(**word, "o" | "a" | "app" | "aplicativo" | "programa" | "do" | "da")).count();
            let rest = &words[i + 1 + skip..];
            // The name begins there: "linha no GIMP" has one in it, and is none.
            (1..=rest.len().min(4)).any(|n| is_named(&rest[..n]) && !is_named(&rest[1..n]))
        })
    };
    let anywhere = || begins_a_word(asked, &["desinstal", "uninstall"]) && (1..=4).flat_map(|n| words.windows(n)).any(is_named);
    !spares_one(asked) && (anywhere() || right_before())
}

/// "Mata tudo menos o Firefox": what is to stay could be read as what is to go.
fn spares_one(asked: &str) -> bool {
    normalize_pt(asked).split(' ').any(|word| matches!(word, "menos" | "exceto" | "sem" | "nao" | "fora" | "salvo" | "tirando" | "except" | "not" | "but"))
}

/// The windows whose program the user wants ended, by their own words alone.
fn to_kill(asked: &str, wm: &WmState, front: Option<&str>, apps: &[App]) -> HashSet<String> {
    const BESIDE: &[&str] = &["mata", "mate", "matar", "kill", "de", "vez", "ja", "agora", "logo", "por", "favor", "pra", "para", "mim", "processo", "a", "o"];
    let is_verb = |word: &str| ["forc", "fech", "encerr", "finaliz"].iter().any(|begins| word.starts_with(begins));
    let ids = |found: Vec<WmWindow>| found.into_iter().map(|w| w.id);
    // A word among others, "o Chrome que travou", names a program and never a title.
    let by_words = |part: &str| part.split(' ').filter(|word| word.len() > 2).flat_map(|word| windows_of_app(wm, word, apps)).collect::<Vec<_>>();
    // "Mata o ●", "mata a janela ●": the name is lost by now, and what is left of it is not "mata" alone.
    let sign = has_a_sign(asked);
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
            if sign && !all && names_the_front(&what) {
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
    // So is "o terminal", beside a page with just that title.
    let is_an_app = !windows_of_app(wm, &plain, apps).is_empty() && apps.iter().any(|app| app.fits(&plain) > IN_THE_NAME);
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
    file: PathBuf,
}

impl App {
    fn is_of(&self, w: &WmWindow) -> bool {
        let id = w.app_id.to_lowercase();
        !id.is_empty() && (self.id == id || self.class == id)
    }

    /// The same, for a window that calls itself otherwise than the file says: a word of its name or of its program will do.
    fn may_be_of(&self, w: &WmWindow) -> bool {
        const OF_ALL: &[&str] = &["org", "com", "net", "app", "apps", "desktop", "lumeos", "lume", "gnome", "kde", "github", "linux", "client", "browser", "the"];
        let plain = |text: &str| normalize_pt(text).split(' ').filter(|word| word.len() > 2 && !OF_ALL.contains(word)).map(str::to_string).collect::<Vec<_>>();
        let program = words_of(&self.exec).ok().and_then(|line| line.first().map(|bin| short(bin).to_string())).unwrap_or_default();
        let own: Vec<String> = [&self.id, &self.class, &self.name, &program].into_iter().flat_map(|text| plain(text)).collect();
        self.is_of(w) || plain(&w.app_id).iter().any(|word| own.iter().any(|own| own.starts_with(word.as_str()) || word.starts_with(own.as_str())))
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
                        found.extend(app_in(id, &text, is_there).map(|app| App { file: path, ..app }));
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
        file: PathBuf::new(),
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
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;

    use super::*;

    /// The processes that count as those of root: no test has one.
    pub(super) static AS_ROOT: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

    use crate::daemon::tests::{acting, asked_to_act, fake_comp, fake_comp_showing, window};

    fn app(id: &str, name: &str, exec: &str) -> App {
        app_in(id.into(), &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n"), &|_| true).unwrap()
    }

    /// A folder with programs that only write what they are told, and what else this test has of a system.
    fn system(name: &str, programs: &[(&str, &str)]) -> PathBuf {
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
        assert!(copies(&of("celular", &["Copiar", "x"]).unwrap()) && !copies(&of("celular", &["wifi", "ligar"]).unwrap()));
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
            "coloque o pc no modo desempenho",
            "mova o meu fone para o celular",
            "aumenta o volume",
            "desliga o wifi",
            "ativa o modo escuro",
            "instala o GIMP",
            "desinstala o Telegram",
        ] {
            assert!(serves(yes), "{yes}");
        }
        for no in ["abre o Telegram e manda oi pra Ana", "abre o email da Ana", "fecha a aba do YouTube", "clica em Fechar", "abre o primeiro link", "desenha uma casa", "move o quadrado para a direita", "mostra o que tem no Telegram", "manda a foto para a Ana", "aumenta o volume do video", "desinstala o plugin", "instala", "liga para a Ana", ""] {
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

    #[tokio::test]
    async fn the_brightness_is_told_as_it_is_read_back() {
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

    #[tokio::test]
    async fn a_monitor_outside_is_asked_by_its_bus() {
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
    #[tokio::test]
    async fn a_program_ends_with_all_that_it_started() {
        let dir = system("ends", &[("slow", "sleep 60 & echo $! > child; echo $$ > own; wait")]);
        let gone = async |what: &str| {
            let began = Instant::now();
            for file in ["own", "child"] {
                let pid = std::fs::read_to_string(dir.join(file)).unwrap().trim().parse::<i32>().unwrap();
                // As the kernel tells it. "Z" has ended and waits for whoever takes note of that, and "X" is what it is for a moment
                // after: neither runs. `None`: there is no such process any more.
                let state = || std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| stat.rsplit(')').next()?.trim().chars().next());
                let mut states = Vec::new();
                let ended = loop {
                    let now = state();
                    if states.last() != Some(&now) {
                        states.push(now);
                    }
                    if matches!(now, None | Some('Z' | 'X' | 'x')) {
                        break true;
                    }
                    if began.elapsed() > Duration::from_secs(2) {
                        break false;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                };
                assert!(ended, "{what}: {file} is still there: {states:?}");
                std::fs::remove_file(dir.join(file)).unwrap();
            }
        };
        let (sock, _) = fake_comp("sistema-ends", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let by = Hands { shared: &shared, epoch };
        let late = in_task(epoch, by.run("slow", &[], Duration::from_millis(700))).await.unwrap_err();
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
        let (ended, stopped) = tokio::join!(async { (in_task(epoch, by.run("slow", &[], Duration::from_secs(30))).await, Instant::now()) }, stops);
        assert_eq!(ended.0.unwrap_err(), STOPPED);
        assert!(ended.1.saturating_duration_since(stopped) < Duration::from_millis(500));
        gone("stopped").await;
        // And nothing of that task begins any more.
        assert_eq!(in_task(epoch, by.run("slow", &[], Duration::from_secs(1))).await.unwrap_err(), STOPPED);
        assert!(!dir.join("own").exists());
    }

    #[tokio::test]
    async fn a_program_gets_no_more_of_the_environment_than_it_needs() {
        system("env", &[("tells", "env | cut -d= -f1; echo \"$1\"")]);
        let (sock, _) = fake_comp("sistema-env", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let said = in_task(epoch, Hands { shared: &shared, epoch }.run("tells", &["$HOME; echo a b"], Duration::from_secs(5))).await.unwrap().said;
        let mut lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines.pop(), Some("$HOME; echo a b"), "an argument is one, whatever is in it");
        let own = ["PWD", "OLDPWD", "SHLVL", "_"];
        assert!(lines.contains(&"PATH") && lines.iter().all(|name| ENVIRONMENT.contains(name) || own.contains(name)), "{lines:?}");
    }

    #[tokio::test]
    async fn a_window_does_what_is_asked_and_is_read_again() {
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

    #[tokio::test]
    async fn closing_asks_nothing_and_tells_what_stays() {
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

    #[tokio::test]
    async fn a_program_is_killed_only_when_the_user_says_so() {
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
        for asked in ["mata tudo menos a loja", "mata as notas mas não a loja"] {
            shared.lock().await.asked = asked.into();
            assert!(now(&shared, &["matar", "1"]).await.unwrap_err().contains("poupa algum programa"), "{asked}");
        }
        {
            // Another window was in front when they asked, and this one came up since.
            let mut st = shared.lock().await;
            st.asked = "mata essa janela".into();
            st.asked_in = Some("9".into());
        }
        assert!(now(&shared, &["matar", ""]).await.unwrap_err().contains("não encerrei nada"));
        shared.lock().await.asked_in = None;
        shared.lock().await.asked = "força o fechamento da loja".into();
        assert!(!waits.is_finished());
        shared.lock().await.wm_state = showing(vec![of("1", "Loja", pid)]).unwrap();
        assert_eq!(now(&shared, force).await, Ok("encerrou à força: Loja".into()));
        assert!(!waits.join().unwrap().success());
        drop(held);
    }

    #[tokio::test]
    async fn what_cannot_be_done_yet_is_said() {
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
    #[tokio::test]
    async fn a_name_that_was_told_can_be_used() {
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
        // By what it is for, beside a page of that very title.
        let term = app_in("lume-term".into(), "[Desktop Entry]\nType=Application\nName=LumeOS Terminal\nGenericName=Terminal\nExec=lume-term\nStartupWMClass=org.lumeos.Term\n", &|_| true).unwrap();
        let wm = showing(vec![titled("1", "firefox", "Terminal", true), titled("2", "org.lumeos.Term", "~", false)]).unwrap();
        assert_eq!(windows_of(&wm, Some("1"), "o terminal", &[term.clone()]).iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["2"]);
        assert_eq!(windows_of(&wm, Some("1"), "terminal", &[term]).iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["2"]);
        // And to open it again by that name.
        assert_eq!(best("org.lumeos.Calc", all_apps().await).unwrap()[0].name, "Calculator");
    }

    /// Runs `of` on a fake system with these programs; what each was asked is in `asked`.
    async fn on(name: &str, programs: &[(&str, &str)], of: &[&str]) -> (Result<String, String>, String) {
        let logged: Vec<(&str, String)> = programs.iter().map(|(bin, does)| (*bin, format!("echo {bin} \"$@\" >> asked\n{does}"))).collect();
        let dir = system(name, &logged.iter().map(|(bin, does)| (*bin, does.as_str())).collect::<Vec<_>>());
        let (sock, _) = fake_comp(&format!("sistema-{name}"), "ok");
        let shared = acting(&sock);
        if let ["instalar", what] = of {
            shared.lock().await.asked = format!("instala o {what}");
        }
        let done = now(&shared, of).await;
        (done, std::fs::read_to_string(dir.join("asked")).unwrap_or_default())
    }

    fn ok(said: &str) -> Result<String, String> {
        Ok(said.into())
    }

    fn no(said: &str) -> Result<String, String> {
        Err(format!("não foi feito: {said}"))
    }

    #[tokio::test]
    async fn the_power_and_the_sound_are_read_again() {
        let power = "case $1 in set) echo $2 > mode;; get) cat mode 2>/dev/null || echo balanced;; esac";
        assert_eq!(on("power", &[("powerprofilesctl", power)], &["energia", "modo desempenho"]).await.0, ok("modo de energia agora: desempenho"));
        let stuck = "case $1 in set) echo 'Error: held by TLP' >&2; exit 1;; get) echo balanced;; esac";
        assert_eq!(on("power-no", &[("powerprofilesctl", stuck)], &["energia", "economia"]).await.0, no("o modo de energia continua em equilibrado (Error: held by TLP)"));
        assert!(on("power-what", &[], &["energia", "azul"]).await.0.unwrap_err().contains("há desempenho, equilibrado e economia"));
        let sound = "case $1 in set-sink-volume) echo $3 > v;; set-sink-mute) echo $3 > m;; get-sink-volume) echo \"Volume: front-left: 32768 /  $(cat v 2>/dev/null || echo 50%) / -18 dB\";; get-sink-mute) [ \"$(cat m 2>/dev/null)\" = 1 ] && echo Mute: yes || echo Mute: no;; esac";
        assert_eq!(on("sound", &[("pactl", sound)], &["som", "+10"]).await.0, ok("volume agora 60% (era 50%)"));
        assert_eq!(on("mute", &[("pactl", sound)], &["som", "mudo"]).await.0, ok("o som está mudo"));
        let sinks = "case $1 in -f) echo '[{\"name\":\"hdmi\",\"description\":\"TV HDMI\"},{\"name\":\"box\",\"description\":\"Caixa JBL\"}]';; set-default-sink) echo $2 > d;; get-default-sink) cat d;; esac";
        assert_eq!(on("sink", &[("pactl", sinks)], &["saida", "a caixa"]).await.0, ok("o som agora sai por Caixa JBL"));
        assert_eq!(on("sink-no", &[("pactl", sinks)], &["saida", "fone"]).await.0, no("não achei a saída «fone». Há: TV HDMI; Caixa JBL"));
    }

    #[tokio::test]
    async fn the_other_devices_answer_for_themselves() {
        let went = r#"echo '{"ok":true,"data":{"t":"headset_state","ok":true,"with":"phone","battery":80}}'"#;
        assert_eq!(on("fone", &[("lume-ctl", went)], &["fone", "celular"]).await, (ok("o fone agora está com o celular, com 80% de bateria"), "lume-ctl fone phone\n".into()));
        let stayed = r#"echo '{"ok":true,"data":{"ok":false,"with":"","error":"LUME_HEADSET_MAC not configured on lumed"}}'"#;
        assert_eq!(on("fone-no", &[("lume-ctl", stayed)], &["fone", "pc"]).await.0, no("LUME_HEADSET_MAC not configured on lumed"));
        let phone = r#"case "$*" in *--set*) echo '{"ok":true,"data":{"ok":true}}';; clip*) echo '{"ok":true,"data":{"sent":true}}';; *) echo '{"ok":true,"data":{"status":{"airplane":false,"mobile_data":true,"battery":{"level":61,"charging":true},"wifi":{"on":false,"ssid":""}}}}';; esac"#;
        assert_eq!(on("phone", &[("lume-ctl", phone)], &["celular", "bateria"]).await.0, ok("celular: bateria 61%, carregando; Wi-Fi desligado; dados ligados"));
        assert_eq!(on("phone-wifi", &[("lume-ctl", phone)], &["celular", "wifi", "desligar"]).await.0, ok("o Wi-Fi do celular: desligado"));
        assert_eq!(on("phone-stays", &[("lume-ctl", phone)], &["celular", "wifi", "ligar"]).await.0, no("o Wi-Fi do celular continua desligado"));
        assert_eq!(on("phone-clip", &[("lume-ctl", phone)], &["celular", "copiar", "--secret x"]).await.1, "lume-ctl clip --to phone -- --secret x\n");
    }

    #[tokio::test]
    async fn the_radios_and_the_look() {
        let nm = "case \"$*\" in 'radio wifi '*) echo $3 > r;; *radio) [ \"$(cat r)\" = on ] && echo enabled || echo disabled;; *NAME,TYPE*) echo 'Casa 5G:802-11-wireless'; echo 'eth:802-3-ethernet';; *up*) echo up > c;; *--active) [ -e c ] && echo 'Casa 5G';; esac";
        assert_eq!(on("wifi", &[("nmcli", nm)], &["wifi", "desligar"]).await.0, ok("Wi-Fi desligado"));
        assert_eq!(on("wifi-net", &[("nmcli", nm)], &["wifi", "casa"]).await.0, ok("Wi-Fi conectado em Casa 5G"));
        assert!(on("wifi-new", &[("nmcli", nm)], &["wifi", "Vizinho"]).await.0.unwrap_err().contains("não está salva"));
        let bt = "case $1 in devices) echo 'Device AA:BB JBL Flip 5';; connect) echo yes > c;; info) echo \"Connected: $(cat c 2>/dev/null || echo no)\";; power) echo $2 > p;; show) [ \"$(cat p)\" = on ] && echo 'Powered: yes';; esac";
        assert_eq!(on("bt", &[("bluetoothctl", bt)], &["bluetooth", "JBL"]).await.0, ok("JBL Flip 5 conectado"));
        assert_eq!(on("bt-on", &[("bluetoothctl", bt)], &["bluetooth", "ligar"]).await.0, ok("Bluetooth ligado"));
        let theme = "case $1 in status) cat t;; *) echo $1 > t;; esac";
        assert_eq!(on("theme", &[("toggle-theme", theme)], &["tema", "escuro"]).await.0, ok("tema escuro"));
        assert_eq!(on("dnd", &[("lume-bar", "")], &["naoperturbe", "ligar"]).await, (ok("mandei ligar o não perturbe; a barra não diz como ficou"), "lume-bar msg dnd true\n".into()));
    }

    #[tokio::test]
    async fn an_app_comes_and_goes_and_is_looked_for_again() {
        let pacman = "case $1 in -Q) [ \"$(cat has 2>/dev/null)\" = $2 ] && echo $2 1.0;; -Si) [ $2 = gimp ];; -Qoq) [ -e mine ] && cat mine;; -Qlq) echo $PWD/apps/gimp.desktop; echo $PWD/apps/draw.desktop;; esac";
        let root = "case $2 in -S) echo $5 > has;; -R) rm has;; esac";
        let flat = "case $1 in search) printf 'org.a.Foto\\tFoto\\norg.b.Foto\\tFoto Pro\\norg.c.Nota\\tFoto Nota\\n';; install) echo $4 > flat;; info) [ \"$(cat flat 2>/dev/null)\" = $2 ];; esac";
        let (done, asked) = on("install", &[("pacman", pacman), ("pkexec", root)], &["instalar", "GIMP"]).await;
        assert_eq!(done, ok("instalou gimp 1.0"));
        assert!(asked.contains("pkexec pacman -S --needed --noconfirm gimp\n"), "{asked}");
        assert_eq!(on("install-flat", &[("pacman", pacman), ("flatpak", flat)], &["instalar", "foto"]).await.0, ok("instalou Foto (org.a.Foto)"));
        let (many, asked) = on("install-many", &[("pacman", pacman), ("flatpak", flat)], &["instalar", "fotos"]).await;
        assert!(many.unwrap_err().contains("não escolhi: Foto (org.a.Foto); Foto Pro") && !asked.contains("flatpak install"), "{asked}");
        // The user closed the window that asks for the password.
        let closed = "echo 'Error executing command as another user: Request dismissed' >&2; exit 126";
        assert_eq!(on("install-no", &[("pacman", pacman), ("pkexec", closed)], &["instalar", "gimp"]).await.0, no("gimp não foi instalado (Error executing command as another user: Request dismissed)"));
        assert!(on("install-option", &[("pacman", pacman)], &["instalar", "--root=/x"]).await.0.is_err());

        for (name, package, says) in [("remove", "gimp", ok("desinstalou GIMP (pacote gimp); saíram junto: Desenho")), ("remove-ours", "lumeos-desktop", no("GIMP faz parte do LumeOS: tirar o pacote lumeos-desktop levaria o resto junto"))] {
            let dir = system(name, &[("pacman", pacman), ("pkexec", root)]);
            std::fs::write(dir.join("mine"), package).unwrap();
            std::fs::write(dir.join("has"), package).unwrap();
            // A path that this fake finds: what is there is asked for by the whole of it.
            std::fs::write(dir.join("apps/gimp.desktop"), "[Desktop Entry]\nType=Application\nName=GIMP\nExec=/bin/sh\n").unwrap();
            std::fs::write(dir.join("apps/draw.desktop"), "[Desktop Entry]\nType=Application\nName=Desenho\nExec=/bin/sh\n").unwrap();
            let (sock, _) = fake_comp(&format!("sistema-{name}"), "ok");
            let shared = acting(&sock);
            for asked in ["resume esta página", "desinstala o Firefox", "desinstala tudo menos o GIMP", "abre o GIMP", "apaga a linha no GIMP", "tira a foto e abre o GIMP", "remove o fundo no GIMP", "remova a camada do GIMP", "remove a extensão do Firefox"] {
                shared.lock().await.asked = asked.into();
                assert_eq!(now(&shared, &["desinstalar", "gimp"]).await, no("o seu pedido não diz para desinstalar GIMP, e não tirei nada"), "{asked}");
                assert!(now(&shared, &["instalar", "gimp"]).await.is_err(), "{asked}");
            }
            assert!(!std::fs::read_to_string(dir.join("asked")).unwrap_or_default().contains("pkexec"));
            for asked in ["tira o GIMP", "remove o GIMP", "remova o app do GIMP, por favor"] {
                assert!(all_apps().await.iter().any(|app| names_to_remove(asked, app)), "{asked}");
            }
            let firefox = app("firefox", "Firefox", "firefox");
            assert!(!names_to_remove("remove a extensão do Firefox", &firefox) && names_to_remove("remove o Firefox", &firefox));
            shared.lock().await.asked = "baixa o arquivo deste site".into();
            assert_eq!(now(&shared, &["instalar", "gimp"]).await, no("o seu pedido não fala em «gimp», e não instalei nada"));
            shared.lock().await.asked = "desinstala o Gimp, por favor".into();
            assert_eq!(now(&shared, &["desinstalar", "gimp"]).await, says);
        }
    }

    /// Esc does not reach what runs as root. It goes on to its end, whatever it writes, and the user reads that.
    #[tokio::test]
    async fn what_cannot_be_stopped_halfway_is_not_told_as_stopped() {
        // More than a pipe holds, once the request is over.
        let dir = system("goes-on", &[("pkexec", "echo $$ > own; while [ ! -e go ]; do sleep 0.02; done; i=0; while [ $i -lt 9000 ]; do echo 0123456789012345 || exit 1; i=$((i+1)); done; echo > whole")]);
        let (sock, _) = fake_comp("sistema-goes-on", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let by = Hands { shared: &shared, epoch };
        let stops = async {
            let pid = loop {
                tokio::time::sleep(Duration::from_millis(5)).await;
                if let Some(pid) = std::fs::read_to_string(dir.join("own")).ok().and_then(|pid| pid.trim().parse::<i32>().ok()) {
                    break pid;
                }
            };
            // The window that asks for the password is still there: that one goes, and nothing goes on.
            assert_eq!(shared.lock().await.goes_on.told(), None);
            AS_ROOT.lock().unwrap().push(pid);
            let mut st = shared.lock().await;
            st.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, Some("Parei.".into()));
            st.status.last_message.clone()
        };
        let (ended, told) = tokio::join!(in_task(epoch, by.run_as("pkexec", &[], Duration::from_secs(60), Some(After::Whole("a instalação de gimp")))), stops);
        assert_eq!(ended.unwrap_err(), STOPPED);
        assert_eq!(told.as_deref(), Some("Parei o pedido, mas a instalação de gimp continua: não dá para parar no meio."));
        std::fs::write(dir.join("go"), "").unwrap();
        for _ in 0..500 {
            if dir.join("whole").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(dir.join("whole").exists(), "it died halfway");
    }

    /// What a service does by itself is told only while the program that asked for it runs: not before, and not once it ended.
    #[tokio::test]
    async fn what_may_end_by_itself_is_told_only_of_what_was_started() {
        const NET: &str = "case \"$*\" in *NAME,TYPE*) echo 'Casa 5G:802-11-wireless';; *up*) echo > began; sleep 60;; 'radio wifi off') echo > began; sleep 60;; esac";
        const BLUE: &str = "case $1 in devices) echo 'Device AA:BB JBL Flip 5';; connect|disconnect) echo > began; sleep 60;; esac";
        const FLAT: &str = "case $1 in search) printf 'org.a.Foto\\tFoto\\n';; install|uninstall) echo > began; sleep 60;; esac";
        const WAITS: &str = "echo > began; sleep 60";
        for (n, (programs, of, told)) in [
            (&[("nmcli", NET)][..], &["wifi", "casa"][..], Some("a conexão à rede Casa 5G pode terminar sozinha")),
            (&[("nmcli", NET)], &["wifi", "desligar"], None),
            (&[("bluetoothctl", BLUE)], &["bluetooth", "JBL", "ligar"], Some("a conexão com JBL Flip 5 pode terminar sozinha")),
            (&[("bluetoothctl", BLUE)], &["bluetooth", "JBL", "desligar"], None),
            (&[("pacman", "exit 1"), ("flatpak", FLAT)], &["instalar", "Foto"], Some("a instalação de Foto pode terminar sozinha")),
            (&[("flatpak", FLAT)], &["desinstalar", "Foto"], Some("a remoção de Foto pode terminar sozinha")),
            (&[("lume-ctl", WAITS)], &["fone", "celular"], Some("o fone ainda pode passar para o celular")),
            (&[("lume-ctl", WAITS)], &["celular", "copiar", "x"], Some("o texto ainda pode chegar ao celular")),
            (&[("lume-ctl", WAITS)], &["celular", "wifi", "desligar"], Some("o Wi-Fi do celular ainda pode ficar desligado")),
            (&[("lume-ctl", WAITS)], &["celular", "bateria"], None),
            (&[("toggle-theme", WAITS)], &["tema", "escuro"], Some("a troca do tema pode ter ficado pela metade, ou terminar sozinha")),
            (&[("powerprofilesctl", WAITS)], &["energia", "economia"], None),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = system(&format!("may-end-{n}"), programs);
            let flat = dir.join("flatpak/exports/share/applications");
            std::fs::create_dir_all(&flat).unwrap();
            if of[0] == "desinstalar" {
                std::fs::write(flat.join("org.a.Foto.desktop"), "[Desktop Entry]\nType=Application\nName=Foto\nExec=/bin/sh\n").unwrap();
            }
            PLACE.with_borrow_mut(|place| place.apps.push(flat));
            let (sock, _) = fake_comp(&format!("sistema-may-end-{n}"), "ok");
            let shared = acting(&sock);
            shared.lock().await.asked = format!("{} o Foto", of[0]);
            assert_eq!(shared.lock().await.goes_on.told(), None, "{of:?}");
            let stops = async {
                while !dir.join("began").exists() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
                let mut st = shared.lock().await;
                st.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, Some("Parei.".into()));
                st.status.last_message.clone()
            };
            let (ended, said) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(now(&shared, of), stops) }).await.unwrap_or_else(|_| panic!("{of:?} never began"));
            assert!(ended.unwrap_err().contains(STOPPED), "{of:?}");
            assert_eq!(said, Some(told.map_or_else(|| "Parei.".into(), |told| format!("Parei o pedido, mas {told}."))), "{of:?}");
        }
        // Over, by itself or because it took too long: the next stop is of something else.
        system("may-end-over", &[("slow", "sleep 60"), ("quick", "exit 0")]);
        let (sock, _) = fake_comp("sistema-may-end-over", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        for bin in ["quick", "slow"] {
            let _ = in_task(epoch, Hands { shared: &shared, epoch }.run_as(bin, &[], Duration::from_millis(300), Some(After::MayEnd("isso pode terminar sozinho")))).await;
            assert_eq!(shared.lock().await.goes_on.told(), None, "{bin}");
        }
        // And a stop before it starts: nothing was begun.
        shared.lock().await.halt.fetch_add(1, Ordering::AcqRel);
        assert_eq!(in_task(epoch, Hands { shared: &shared, epoch }.run_as("slow", &[], Duration::from_secs(5), Some(After::MayEnd("isso pode terminar sozinho")))).await.unwrap_err(), STOPPED);
        assert_eq!(shared.lock().await.goes_on.told(), None);
    }

    /// Another request took over while flatpak ran: Esc in that one tells nothing of the one before.
    #[tokio::test]
    async fn what_is_left_of_a_request_is_not_told_of_the_next() {
        let dir = system("left-over", &[("pacman", "exit 1"), ("flatpak", "case $1 in search) printf 'org.a.Foto\\tFoto\\n';; install) echo > began; sleep 60;; esac")]);
        let (sock, _) = fake_comp("sistema-left-over", "ok");
        let shared = acting(&sock);
        shared.lock().await.asked = "instala o Foto".into();
        let next = async {
            while !dir.join("began").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            let before = shared.lock().await.turns;
            assert!(shared.lock().await.goes_on.told().is_some_and(|told| told.contains("a instalação de Foto")));
            daemon::start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await;
            assert_eq!(shared.lock().await.turns, before + 1);
        };
        let (ended, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(now(&shared, &["instalar", "Foto"]), next) }).await.expect("it began and ended");
        assert!(ended.unwrap_err().contains(STOPPED));
        let mut st = shared.lock().await;
        assert_eq!(st.goes_on.told(), None);
        st.cancel_turn_and_drop_lease(lume_dive_core::protocol::DivePhase::Idle, Some("Parei.".into()));
        assert_eq!(st.status.last_message.as_deref(), Some("Parei."));
        // And whatever the one before is late with, to tell or to take back, is not of this one.
        let of = |what: &str| GoesOn(Some((None, what.to_string())));
        let turn = st.turns;
        of("a de antes").is_left(&mut st, turn - 1);
        assert_eq!(st.goes_on.told(), None);
        of("a de agora").is_left(&mut st, turn);
        GoesOn::default().is_left(&mut st, turn - 1);
        assert_eq!(st.goes_on.told().as_deref(), Some("Parei o pedido, mas a de agora."));
        GoesOn::default().is_left(&mut st, turn);
        assert_eq!(st.goes_on.told(), None);
    }

    /// "Não foi feito" has whoever hears it ask again: only what surely did nothing is told so.
    #[tokio::test]
    async fn what_went_out_is_not_told_as_not_done() {
        // The volume is read until `gone` is there.
        let sound = |set: &str| format!("case $1 in set-sink-volume) {set};; get-sink-volume) [ -e gone ] && echo no server >&2 && exit 1; echo \"Volume: front-left: 1 /  $(cat v 2>/dev/null || echo 50%) / 0 dB\";; get-sink-mute) echo Mute: no;; esac");
        let volume = async |name: &str, set: &str, ask: &str| on(name, &[("pactl", sound(set).as_str())], &["som", ask]).await.0.unwrap_err();
        assert_eq!(volume("sound-lost", "echo > gone", "+10").await, "foi pedido, e não sei como ficou: no server");
        assert_eq!(volume("sound-fails", "echo busy >&2; exit 1", "+10").await, "não foi feito: busy");
        assert_eq!(volume("sound-stays", ":", "+10").await, "não foi feito: pedi 60%, e o volume está em 50%");
        // Asked for once more, "+40" would go by 40 from there.
        assert_eq!(volume("sound-half", "echo 70% > v", "+40").await, "não ficou como pedido: pedi 90%, e o volume está em 70%");
        // The second of two things failed, and the first is done.
        let two = "case $1 in set-sink-mute) echo busy >&2; exit 1;; get-sink-volume) echo \"Volume: 1 / 50% / 0 dB\";; get-sink-mute) echo Mute: no;; esac";
        assert_eq!(on("sound-two", &[("pactl", two)], &["som", "60"]).await.0.unwrap_err(), "foi pedido, e não sei como ficou: busy");
        assert_eq!(on("wifi-lost", &[("nmcli", "case $2 in wifi) ;; *) echo gone >&2; exit 1;; esac")], &["wifi", "desligar"]).await.0.unwrap_err(), "foi pedido, e não sei como ficou: gone");
        // The other device may have done it, when its answer never came.
        assert_eq!(on("phone-mute", &[("lume-ctl", "exit 1")], &["celular", "copiar", "x"]).await.0.unwrap_err(), "foi pedido, e não sei como ficou: o lumed não respondeu");
        let late = r#"echo '{"ok":false,"error":"request timed out"}'"#;
        assert_eq!(on("phone-late", &[("lume-ctl", late)], &["celular", "copiar", "x"]).await.0.unwrap_err(), "foi pedido, e não sei como ficou: request timed out");
        // To only ask how it is changes nothing.
        assert_eq!(on("phone-asks", &[("lume-ctl", late)], &["celular", "bateria"]).await.0.unwrap_err(), "não foi feito: request timed out");
        // A window that did not follow, and one that nobody has.
        let (sock, _) = fake_comp_showing("sistema-stays-back", "ok", vec![showing(vec![titled("1", "firefox", "Loja", true), titled("2", "x", "Notas", false)])]);
        let shared = acting(&sock);
        assert_eq!(now(&shared, &["focar", "Notas"]).await.unwrap_err(), "não ficou como pedido: pedi, mas «Notas» não ficou em frente");
        assert!(now(&shared, &["focar", "Fotos"]).await.unwrap_err().starts_with("não foi feito: "));
    }

    /// What goes on by itself is not over because the app is not there yet.
    #[tokio::test]
    async fn what_still_goes_on_is_not_told_as_not_installed() {
        system("goes-late", &[("slow", "sleep 60"), ("fails", "echo no >&2; exit 1")]);
        let (sock, _) = fake_comp("sistema-goes-late", "ok");
        let shared = acting(&sock);
        let epoch = shared.lock().await.halt.load(Ordering::Acquire);
        let by = Hands { shared: &shared, epoch };
        for (bin, after, says, end) in [
            ("slow", After::MayEnd("a instalação de Foto pode terminar sozinha"), "Foto ainda não aparece instalado", End::GoesOn),
            ("slow", After::Nothing, "Foto não foi instalado", End::Same),
            ("fails", After::MayEnd("a instalação de Foto pode terminar sozinha"), "Foto não foi instalado", End::Same),
        ] {
            let told = END.scope(Cell::new(End::Same), async {
                let did = in_task(epoch, by.does_as(bin, &[], Duration::from_millis(300), Some(after))).await;
                (not_there("Foto", did.err()), END.with(Cell::get))
            });
            let (told, ended) = told.await;
            assert!(told.starts_with(says), "{bin}, {after:?}: {told}");
            assert_eq!(ended, end, "{bin}, {after:?}");
        }
    }

    /// What is told is what was read, and of the thing that it was read of.
    #[tokio::test]
    async fn the_end_tells_no_more_than_was_read() {
        let holds = |who: &str| format!(r#"echo '{{"ok":true,"data":{{"ok":true,"with":"{who}","battery":-1}}}}'"#);
        assert_eq!(on("fone-none", &[("lume-ctl", holds("none").as_str())], &["fone", "pc"]).await.0.unwrap_err(), "não ficou como pedido: mandei o fone para o PC, mas ele não está com nenhum aparelho");
        assert_eq!(on("fone-pc", &[("lume-ctl", holds("pc").as_str())], &["fone", "pc"]).await.0, ok("o fone agora está com o PC"));
        assert_eq!(on("fone-other", &[("lume-ctl", holds("phone").as_str())], &["fone", "pc"]).await.0.unwrap_err(), "não ficou como pedido: o fone está com o celular");
        let mute = "case $1 in get-sink-volume) echo what;; get-sink-mute) echo Mute: no;; esac";
        assert_eq!(on("unmute", &[("pactl", mute)], &["som", "ligado"]).await.0, ok("o som está ligado; não consegui ler o volume"));
        // At a monitor outside that takes no orders: it is the screen of the notebook that changed.
        for (name, does, says) in [
            ("light-instead", "echo 80 > light/panel/brightness", Ok("não consegui mudar o monitor em que você está, e mudei a tela do notebook: brilho agora 40% (era 80%)".into())),
            ("light-neither", "echo no permission >&2; exit 1", Err("não foi feito: não consegui mudar o monitor em que você está; na tela do notebook, pedi 40%, e o brilho está em 80% (no permission)".into())),
        ] {
            let dir = system(name, &[("brightnessctl", does), ("ddcutil", "exit 1")]);
            panel(&dir, 160);
            let at = WmState { outputs: vec![lume_wm::WmOutput { name: "DP-1".into(), focused: true, ..Default::default() }], focused_output: "DP-1".into(), ..WmState::default() };
            let (sock, _) = fake_comp_showing(&format!("sistema-{name}"), "ok", vec![Some(at)]);
            assert_eq!(now(&acting(&sock), &["brilho", "40"]).await, says, "{name}");
        }
    }

    /// A window that comes by chance is not the one of the app that was opened.
    #[tokio::test]
    async fn an_app_is_not_told_as_open_by_the_window_of_another() {
        let first = || titled("1", "firefox", "Loja", true);
        let news = || titled("2", "org.lumeos.Updates", "Atualizações", false);
        for (name, then, says) in [
            ("opens-other", vec![showing(vec![first(), news()])], "mandei abrir Telegram; a janela que apareceu pode ser de outro programa: «Atualizações»"),
            // Its own comes a moment after.
            ("opens-late", vec![showing(vec![first(), news()]), showing(vec![first(), news(), titled("3", "org.telegram.desktop", "Ana", true)])], "abriu Telegram; janela nova: «Ana»"),
            ("opens", vec![showing(vec![first(), titled("3", "TelegramDesktop", "Ana", true)])], "abriu Telegram; janela nova: «Ana»"),
        ] {
            let dir = system(name, &[("telegram-desktop", "exit 0")]);
            std::fs::write(dir.join("apps/telegram.desktop"), format!("[Desktop Entry]\nType=Application\nName=Telegram\nExec={}/bin/telegram-desktop\n", dir.display())).unwrap();
            // Until it was started, the windows of before.
            let (sock, _) = fake_comp_showing(&format!("sistema-{name}"), "ok", [vec![showing(vec![first()]); 2], then].concat());
            assert_eq!(now(&acting(&sock), &["abrir", "Telegram"]).await, ok(says), "{name}");
        }
        let telegram = app("org.telegram.desktop", "Telegram", "/usr/bin/Telegram -- %u");
        for (id, may) in [("org.telegram.desktop", true), ("TelegramDesktop", true), ("telegram", true), ("org.lumeos.Updates", false), ("org.kde.desktop", false), ("", false)] {
            assert_eq!(telegram.may_be_of(&titled("1", id, "x", true)), may, "{id}");
        }
    }

    /// A name of signs alone is that name or none: never the window in front, and never all of them.
    #[tokio::test]
    async fn a_name_of_signs_is_no_window_in_front() {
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
        assert!(ids("janela ●").is_empty() && named("mata a janela ●").is_empty());
        assert!(named("mata o ●").is_empty() && named("mata o 🙂").is_empty());
        assert_eq!((named("mata!").len(), named("mata essa janela").len(), named("mata tudo").len()), (1, 1, 2));
    }
}
