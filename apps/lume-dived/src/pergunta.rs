// SPDX-License-Identifier: GPL-3.0-or-later
//! What the direct Dive asks the user before it does it: to erase, to send, to buy, to run a line in a terminal, and whatever nobody can
//! tell the meaning of. That the user ordered it does not count here: the model may have misread the order, and the screen may have changed.
//!
//! `porta.rs` calls [`antes`] before an act goes out, and compares the screen once more after a yes. The question itself, who may answer it
//! and what a yes covers are in `confirm.rs`; which words tell of what are in `risk.rs`.
//!
//! With `always_never_terminal` whatever gives the system a command is turned down and not asked about: a terminal, an app that has one or
//! that commands agents, a box that runs a line, and a window whose program nobody can tell. Where a page does not say whether it has a
//! terminal inside, the question says that it may.
//!
//! A drawing tells nothing of what is in it, and may be the screen of another computer: whatever goes there is asked about, by the pointer
//! and by the keyboard. One place is let go: the drawing site itself, by its address, when the user asked for a drawing. See `desenho.rs`.
//!
//! What it cannot see: a box of that kind that is no window, a terminal in a page that says it is something else, a button that says one
//! thing and does another, one drawn inside a drawing, and a page that acts by itself.

use std::sync::Arc;
use std::time::Duration;

use lume_dive_core::config::Asks as When;
use lume_dive_core::question::{Does, FORM_MAX, InApp, TEXT_MAX, quoted};
use lume_dive_core::safety::{AGENTS_OFF, SETTINGS_OFF, TERMINALS_OFF, UNKNOWN_PROGRAM, commands_agents, is_settings_file, is_terminal};
use lume_dive_core::keys;
use lume_wm::{DiveInputOp, DiveMouseButton, WmAction, WmState, WmWindow};
use tokio::sync::Mutex;

use crate::{actions, como_texto};
use crate::confirm::{self, Asks, CHANGED, Setting, Subject, Try, Yes};
use crate::daemon::{SharedState, app_of_lumeos, hands_off, is_of_the_dive, refresh_windows};
use crate::direct::SCREEN;
use crate::lumeos_apps::{self, Closing, OWN_LOCK, Typed};
use crate::porta::{Presas, Resposta, Vai};
use crate::risk::{self, Around, Kind, Link, Press, Target, Verdict};
use crate::scene::{Element, Scene, SceneClient, Site, Spot, Terminal};
use crate::trava;

/// To read the window may not hold the act longer: what is not known by then is asked about.
const READS_WITHIN: Duration = Duration::from_millis(300);

/// How many of one name are compared, and how long the app has for their lines.
const MOST_TWINS: usize = 60;
const LINES_IN: Duration = Duration::from_millis(250);
/// The text of one line of a list, as a mail or a file.
const LINE_MAX: usize = 160;
/// How long an app has to say what stands in the line of a button that is asked about.
const LINE_IN: std::time::Duration = std::time::Duration::from_millis(400);
/// Several buttons are called the same, and the app does not tell in which line this one stands.
pub(crate) const NO_LINE: &str = "refused: other buttons on the screen have the same name, and the program does not tell which line this one belongs to. It was not done; do not try it another way. \
     Tell the user: \"Não cliquei: há mais de um botão com esse nome, e não sei de qual linha é este.\"";

/// What this module turns down by itself. The model reads these.
pub(crate) const HELD: &str = "refused: this needs the user's yes, and nobody can answer while the Dive holds a key or a button down. Everything was let go. \
     Do it with one click, one whole `drag`, or one whole shortcut, such as ctrl+x and then ctrl+v to move something";
pub(crate) const NO_HOLD: &str = "não foi feito: in this app the Dive cannot let go of what it drags by steps, so it takes no `hold mouse`. Nothing was moved. Write one whole `drag X1 Y1 X2 Y2` from the thing to its place";
/// What the user reads when the model insists on that.
pub(crate) const SAYS_NO_HOLD: &str = "Parei: neste programa não arrasto por partes, e nada foi movido. Peça de novo, dizendo o que mover e para onde.";
pub(crate) const TOGETHER: &str = "refused: two things in one step need the user's yes. Nothing was sent; do them one at a time";
pub(crate) const LINE_UNSEEN: &str = "refused: Enter may run what is written there, and the Dive cannot show the user all of it. To open an app write open \"Name\"; \
     elsewhere click what is to open, or stop and say so to the user. Erase nothing that is there";
pub(crate) const RUNS_LATER: &str = "refused: that is a file that the system runs by itself or as a program. The direct Dive neither writes nor names one; the user does that";
pub(crate) const PASTE_UNSEEN: &str = "refused: what is pasted in Settings may be a command, and the Dive cannot show it to the user. Nothing was pasted; write the text";
const NOT_KNOWN: &str = "refused: the direct Dive does not do this to a window or to the desktop";
const NO_BOARD: &str = "refused: a scene goes only to the page of the drawing site itself, and this is another one";
const NO_DOCS: &str = "refused: the Dive cannot write in Google Docs yet";
const NO_SHEETS: &str = "refused: the Dive cannot write in Google Sheets yet";
const HAS_CONTROLS: &str = "refused: the text has signs that are keys and not letters. Nothing was typed";

/// What the user reads when an act was turned down by `why` and no other act would do: the request ends with it.
pub(crate) fn nobody_can(why: &str) -> Option<&'static str> {
    [(NO_DOCS, "Ainda não sei escrever no Google Docs."), (NO_SHEETS, "Ainda não sei escrever nas Planilhas Google.")].into_iter().find(|(known, _)| why.contains(known)).map(|(_, says)| says).or_else(|| crate::como_texto::nobody_can(why))
}

/// What sends something was asked about, or an Enter that does something else, and the user did not say yes.
const NOT_SENT: &str = ". The Dive did not send it, and the request ends here";
const NO_ENTER: &str = ". The Dive did not press Enter, and the request ends here";

/// Whether `op` presses a button, by a click or by the key that does it for the one that has the keyboard.
fn presses(op: &DiveInputOp) -> bool {
    match op {
        DiveInputOp::PointerClick { .. } => true,
        DiveInputOp::KeyCombo { keys } => keys.last().is_some_and(|key| key.as_str() == "space"),
        _ => false,
    }
}

/// Whether `vai` may send what stands in a field, as the Dive knows it: a button without a name may be the one that does.
fn may_send(vai: &Vai<'_>, kind: Kind) -> bool {
    match vai {
        Vai::Entrada { janela, .. } | Vai::Texto { janela, .. } if *janela == SCREEN => false,
        Vai::Entrada { ops, .. } => kind == Kind::Send || crate::escrito::envia(ops) || kind == Kind::Other && ops.iter().any(presses),
        Vai::Texto { .. } => kind == Kind::Send,
        _ => false,
    }
}

/// What the user reads at the end when `asked` went out, and nobody could read the text that it sends.
fn unseen(asked: &Subject) -> Option<String> {
    let name = Some(quoted(&asked.name, 60)).filter(|name| !name.is_empty()).map(|name| format!(" em «{name}»")).unwrap_or_default();
    asked.is_unseen().then(|| format!("{}{name}; confira se saiu.", if asked.keys.is_some() { "Apertei Enter" } else { "Cliquei" }))
}

/// `why` of the question about `vai`, with what did not go out. What the user typed meanwhile went to the window behind the question, and may
/// have sent the same thing: a model that sees it there would say that it sent it.
fn without_a_yes(vai: &Vai<'_>, kind: Kind, why: String) -> String {
    if GONE_WITH_IT.contains(&&*why) {
        return with_what_is_left(left_by(vai, kind), CHANGED, why);
    }
    if !is_a_no(&why) {
        return why;
    }
    why + match vai {
        _ if kind == Kind::Send => NOT_SENT,
        Vai::Entrada { ops, .. } if crate::escrito::envia(ops) => NO_ENTER,
        _ => STOPS_HERE,
    }
}

/// Whether the user did not say yes, so that nothing went out. Whatever it was about, the request ends with it: a model that goes on may do it in
/// another way, or say that it did it.
pub(crate) fn is_a_no(why: &str) -> bool {
    why.contains(confirm::SAID_NO) || why.contains(confirm::NO_ANSWER)
}

/// What is said of anything but a text or an Enter. A press on a button without a name is one too: that it may send the user did not read.
const STOPS_HERE: &str = ". The request ends here";
const SAYS_A_NO: [&str; 2] = ["Você disse «não», e parei aqui.", "Você disse «não», e parei aqui. O que eu já tinha feito continua feito: confira na tela."];
const SAYS_NO_REPLY: [&str; 2] = ["Não tive a sua resposta, e parei aqui.", "Não tive a sua resposta, e parei aqui. O que eu já tinha feito continua feito: confira na tela."];

/// `says` of a request that ends with a no, once it is known whether something was `done` before.
pub(crate) fn with_what_was_done(says: &'static str, done: bool) -> &'static str {
    [SAYS_A_NO, SAYS_NO_REPLY].into_iter().find(|[bare, _]| *bare == says).map_or(says, |[bare, more]| if done { more } else { bare })
}

/// Whether `says` is only of a no, and nothing in it tells what became of a text.
pub(crate) fn is_only_a_no(says: &str) -> bool {
    [SAYS_A_NO[0], SAYS_NO_REPLY[0]].contains(&says)
}

/// Why a question falls because the screen is another one, after a yes or before it.
const GONE_WITH_IT: [&str; 3] = [CHANGED, confirm::WINDOW_GONE, confirm::MENU_CLOSED];

/// What did not go out when `vai` does not, where it may send: also a button that has no name.
fn left_by(vai: &Vai<'_>, kind: Kind) -> Option<&'static str> {
    let is_enter = matches!(vai, Vai::Entrada { ops, .. } if crate::escrito::envia(ops));
    may_send(vai, kind).then_some(if is_enter && kind != Kind::Send { NO_ENTER } else { NOT_SENT })
}

/// `why`, with that the request ends here. A reason that ends it in its own words stays as it is.
fn with_what_is_left(left: Option<&'static str>, begins: &str, why: String) -> String {
    let has_its_own = nobody_can(&why).or(ends_without_a_yes(&why)).or(crate::escrito::acaba(&why)).or(crate::direct::ends_with(&why)).is_some();
    match left {
        Some(left) if !has_its_own => format!("{}{why}{left}", if GONE_WITH_IT.iter().any(|gone| why.contains(gone)) { String::new() } else { format!("{begins}: ") }),
        _ => why,
    }
}

/// Something else than the screen that changed kept back what the user said yes to.
const HINDERED: &str = "it was kept back after the user said yes";

/// To call when something that the user said yes to did not go out, for whatever reason that is not one of [`nao_saiu`]. All of them end the request,
/// also one that nobody knows yet. Only a stop has its own end.
pub(crate) async fn impedido(shared: &Arc<Mutex<SharedState>>, why: String) -> String {
    let left = shared.lock().await.por_enviar;
    if why.contains(crate::daemon::STOPPED) { why } else { with_what_is_left(left, HINDERED, why) }
}

/// To call when something that the user said yes to did not go out, as the screen is another one. Whether it was to send is known from the question.
/// Then the request ends: a model that hears it does something else and says that it sent it.
pub(crate) async fn nao_saiu(shared: &Arc<Mutex<SharedState>>, why: String) -> String {
    let left = shared.lock().await.por_enviar;
    with_what_is_left(left, CHANGED, why)
}

/// Of something that the user said yes to, when a click or a key of it went out before it broke off, or nobody knows. It begins otherwise than what surely did nothing.
const MAY_BE_SENT: &str = "a part of what the user said yes to went out, so it may be sent. Nothing is tried again, and the request ends here: ";
const SAYS_MAY_BE_SENT: &str = "Parei: comecei a fazer o que você confirmou, e não sei se chegou ao fim. A mensagem pode ter sido enviada. Não tentei outra vez: confira na tela antes de pedir de novo.";

/// To call for `why` when something that the user said yes to went out in part. To say that it was not sent would have them send it twice.
pub(crate) async fn talvez_saiu(shared: &Arc<Mutex<SharedState>>, why: String) -> String {
    if shared.lock().await.por_enviar.is_some() { format!("{MAY_BE_SENT}{why}") } else { why }
}

/// What the user reads then. It tells only of what the Dive did.
pub(crate) fn ends_without_a_yes(why: &str) -> Option<&'static str> {
    if why.contains(MAY_BE_SENT) {
        return Some(SAYS_MAY_BE_SENT);
    }
    let said_no = why.contains(confirm::SAID_NO);
    let is_gone = !said_no && GONE_WITH_IT.iter().any(|gone| why.contains(gone));
    match () {
        () if why.contains(NOT_SENT) && is_gone => Some("Parei: a tela mudou enquanto eu esperava a sua resposta, e eu não fiz este envio. Confira na tela."),
        () if why.contains(NO_ENTER) && is_gone => Some("Parei: a tela mudou enquanto eu esperava a sua resposta, e eu não apertei Enter. Confira na tela como ficou."),
        () if why.contains(NOT_SENT) && why.contains(HINDERED) => Some("Parei: algo me impediu depois da sua resposta, e eu não fiz este envio. Confira na tela."),
        () if why.contains(NO_ENTER) && why.contains(HINDERED) => Some("Parei: algo me impediu depois da sua resposta, e eu não apertei Enter. Confira na tela como ficou."),
        () if why.contains(NOT_SENT) && said_no => Some("Parei: você disse «não», e eu não fiz este envio. Confira na tela se a mensagem foi enviada."),
        () if why.contains(NOT_SENT) => Some("Parei: não tive a sua resposta a tempo, e eu não fiz este envio. Confira na tela se a mensagem foi enviada."),
        () if why.contains(NO_ENTER) && said_no => Some("Parei: você disse «não», e eu não apertei Enter. Confira na tela como ficou."),
        () if why.contains(STOPS_HERE) && said_no => Some(SAYS_A_NO[0]),
        () if why.contains(STOPS_HERE) => Some(SAYS_NO_REPLY[0]),
        () if why.contains(NO_ENTER) => Some("Parei: não tive a sua resposta a tempo, e eu não apertei Enter. Confira na tela como ficou."),
        () => None,
    }
}

fn cannot_write_on(site: Site) -> Option<&'static str> {
    match site {
        Site::Docs => Some(NO_DOCS),
        Site::Sheets => Some(NO_SHEETS),
        Site::Board | Site::Other => None,
    }
}

/// Whether what is written in a window may run: a terminal, or an app that commands one or an agent. The other programs that the old Dive
/// keeps its hands off are only ones that it does not know, and the rules for all apps are for them.
pub(crate) fn runs_commands(w: &WmWindow) -> bool {
    commanded_by(w).is_some()
}

/// Why: [`hands_off`] stops at a window whose program nobody can tell, and its name may still say that it commands agents.
fn commanded_by(w: &WmWindow) -> Option<&'static str> {
    hands_off(w).filter(|why| matches!(*why, TERMINALS_OFF | AGENTS_OFF)).or_else(|| commands_agents(&w.app_id).then_some(AGENTS_OFF))
}

/// The routines of LumeOS, which run what is written in them later on.
fn is_of_routines(name: &str) -> bool {
    name.to_lowercase().rsplit('.').next().is_some_and(|name| matches!(name, "routines" | "lume-routines"))
}

/// The windows where one line runs a program. Most of these are no window, and then nobody can tell them from the bar.
fn is_run_box(name: &str) -> bool {
    const NAMES: [&str; 14] =
        ["krunner", "rofi", "wofi", "fuzzel", "tofi", "bemenu", "dmenu", "gmrun", "xfrun4", "xfce4-appfinder", "lxqt-runner", "ulauncher", "albert", "walker"];
    let name = name.to_lowercase();
    is_of_routines(&name) || NAMES.iter().any(|known| name.rsplit('.').next() == Some(*known))
}

/// Why nothing of the Dive goes to `w` where the user wants it out of terminals.
fn takes_commands(w: &WmWindow) -> Option<&'static str> {
    commanded_by(w).or_else(|| is_run_box(&w.app_id).then_some(TERMINALS_OFF)).or_else(|| hands_off(w).filter(|why| *why == UNKNOWN_PROGRAM))
}

/// `keys` as people call them.
fn spoken(keys: &[&str]) -> String {
    let called = |key: &&str| match *key {
        "Return" | "KP_Enter" => "Enter".to_string(),
        "Escape" => "Esc".into(),
        "space" => "Espaço".into(),
        key if keys::is_ctrl(key) => "Ctrl".into(),
        key if keys::is_shift(key) => "Shift".into(),
        key if keys::is_alt(key) => "Alt".into(),
        key if keys::is_super(key) => "Super".into(),
        key if key.len() == 1 => key.to_uppercase(),
        key => key.into(),
    };
    if keys.is_empty() { "uma tecla que não sei qual é".into() } else { keys.iter().map(called).collect::<Vec<_>>().join("+") }
}

/// To call right before `vai` goes out, and never with the gate of the lease held: the question waits for that one. `cena` is what is known of
/// the window already, see `trava::leitura`: it may only say that nobody has to be asked. What asks by it is read anew before the user reads
/// the question, and once more after a yes.
pub(crate) async fn antes(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, cena: Option<Arc<Scene>>) -> Result<Resposta, String> {
    let (when, wm) = {
        let st = shared.lock().await;
        (st.asks_when(), st.wm_state.clone())
    };
    is_allowed(vai, &wm)?;
    if when == When::Never {
        return Ok(Resposta::Livre);
    }
    let never = when == When::AlwaysNeverTerminal;
    let is_known = cena.is_some();
    let mut first = weigh(shared, vai, cena, never).await?;
    if is_known && first.is_some() {
        first = weigh(shared, vai, None, never).await?;
    }
    let Some(first) = first else { return Ok(Resposta::Livre) };
    if vai.held().is_some_and(|held| !held.is_empty()) {
        return Err(HELD.into());
    }
    let kind = first.kind;
    shared.lock().await.disse_sim = false;
    let left = &std::sync::atomic::AtomicUsize::new(ASKS_ANEW);
    let first = &std::sync::Mutex::new(Some(first));
    let said: Result<Resposta, String> = confirm::until_done(shared, |yes: Option<Yes>| {
        let known = first.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        async move {
            let now = match known {
                Some(subject) => Some(subject),
                None => {
                    is_allowed(vai, &shared.lock().await.wm_state)?;
                    weigh(shared, vai, None, never).await?
                }
            };
            let covered = now.as_ref().zip(yes.as_ref()).filter(|(now, yes)| yes.covers(now)).map(|(now, _)| now.kind);
            let stands = match covered {
                Some(kind) => Box::pin(still_stands(shared, vai, kind, left)).await?,
                None => false,
            };
            match (now, yes) {
                (Some(_), Some(_)) if stands => Ok(Try::Done(Resposta::Sim)),
                (Some(mut now), _) => {
                    shared.lock().await.por_enviar = left_by(vai, now.kind);
                    if may_send(vai, now.kind) {
                        let (Vai::Entrada { janela, .. } | Vai::Texto { janela, .. }) = vai else { return Ok(Try::Asks(now)) };
                        if !matches!(vai, Vai::Texto { .. }) && Box::pin(crate::escrito::falta(shared)).await {
                            return Err(crate::escrito::NOT_WHOLE.to_string());
                        }
                        Box::pin(crate::mao::pergunta(shared, janela)).await?;
                        now.unread = Box::pin(crate::escrito::mostra(shared, janela)).await || now.kind == Kind::Send && risk::sends_what_is_shown(&now.name);
                        Box::pin(crate::mao::ainda(shared, janela)).await?;
                        let st = shared.lock().await;
                        now.shows(|field| st.mostrado.as_ref().and_then(|shown| shown.says_of(field)));
                        drop(st);
                    } else {
                        shared.lock().await.mostrado = None;
                    }
                    shared.lock().await.sem_ver = unseen(&now);
                    Ok(Try::Asks(now))
                }
                // It is another screen when what was asked about needs no question any more.
                (None, _) => Err(CHANGED.to_string()),
            }
        }
    })
    .await;
    let Err(why) = said else { return said };
    let after_a_yes = {
        let mut st = shared.lock().await;
        st.mostrado = None;
        st.disse_sim
    };
    let why = without_a_yes(vai, kind, why);
    Err(if after_a_yes { impedido(shared, why).await } else { why })
}

/// So often the user is asked once more about the same thing, as what stood there changed. A field that changes by itself would never end.
const ASKS_ANEW: usize = 2;

/// Whether the yes to `vai` is still for what the user was asked about: their hand was not in that window since, and the fields there hold the same. If
/// not, they are asked anew, for what is there now.
async fn still_stands(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, kind: Kind, left: &std::sync::atomic::AtomicUsize) -> Result<bool, String> {
    let (Vai::Entrada { janela, .. } | Vai::Texto { janela, .. }) = vai else { return Ok(true) };
    if !may_send(vai, kind) {
        return Ok(true);
    }
    let is_so = if crate::mao::mexeu(shared, janela).await? {
        Err(CHANGED.to_string())
    } else {
        crate::escrito::mudou(shared).await
    };
    match is_so {
        Ok(()) => Ok(true),
        Err(why) if why == CHANGED || crate::escrito::is_another_text(&why) => {
            if left.fetch_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |left| left.checked_sub(1)).is_err() {
                return Err(why);
            }
            crate::trace::emit("direct.asks_anew", serde_json::json!({ "by_hand": why == CHANGED }));
            Ok(false)
        }
        Err(why) => Err(why),
    }
}

/// Whether the page of the window `id` is the drawing site itself. It was read right before an act of a scene, and before the first one
/// nobody did.
pub(crate) async fn is_on_the_board(shared: &Arc<Mutex<SharedState>>, id: &str) -> bool {
    let (client, wm, known) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.wm_state.clone(), trava::page_of(&st, id))
    };
    match (known, wm.windows.iter().find(|w| w.id == id)) {
        (Some(address), _) => crate::quadro::is_its_address(&address),
        (None, Some(window)) => client.is_on_the_board(window, &wm).await,
        (None, None) => false,
    }
}

/// Whether to drag from the first of `pontos` to the other would be asked about only because nobody tells what is there, as with a stroke on
/// a board that this Dive does not know.
pub(crate) async fn nao_se_sabe(shared: &Arc<Mutex<SharedState>>, pontos: ((f64, f64), (f64, f64)), janela: &str) -> bool {
    let when = shared.lock().await.asks_when();
    if when == When::Never {
        return false;
    }
    let seen = Seen::of(shared, janela, None).await.kept_out(when == When::AlwaysNeverTerminal);
    seen.may_reach().is_ok() && seen.drag(pontos.0, pontos.1).await.is_some_and(|name| name.trim().is_empty())
}

/// Before a drag that went out step by step lets go at `ponto`, where the button is still down and nobody can be asked: an `Err` says that
/// it needs a yes. Then the porta sends Esc, lets go and refuses.
pub(crate) async fn solta(shared: &Arc<Mutex<SharedState>>, ponto: (f64, f64), janela: &str) -> Result<(), String> {
    let when = shared.lock().await.asks_when();
    if when == When::Never {
        return Ok(());
    }
    let never = when == When::AlwaysNeverTerminal;
    let commands = if never { of_commands(&shared.lock().await.wm_state, janela) } else { None };
    if let Some(why) = commands {
        return Err(why.into());
    }
    let seen = Seen::of(shared, janela, None).await.kept_out(never);
    seen.may_reach()?;
    match seen.drop_on(ponto).await {
        Some(_) => Err(HELD.into()),
        None => Ok(()),
    }
}

impl Vai<'_> {
    fn held(&self) -> Option<&Presas> {
        match self {
            Self::Entrada { presas, .. } | Self::Arrasto { presas, .. } | Self::Texto { presas, .. } => Some(presas),
            _ => None,
        }
    }

    fn window(&self) -> Option<&str> {
        match self {
            Self::Entrada { janela, .. } | Self::Arrasto { janela, .. } | Self::Texto { janela, .. } | Self::Cena { janela } => Some(janela),
            Self::Janela(WmAction::CloseWindow { id }) => Some(id),
            _ => None,
        }
    }
}

/// What no yes and no setting lets out: the Dive neither works its own window nor writes its own settings.
fn is_allowed(vai: &Vai<'_>, wm: &WmState) -> Result<(), String> {
    let own = |id: &str| wm.windows.iter().find(|w| w.id == id).is_some_and(|w| hands_off(w) == Some(SETTINGS_OFF) || is_of_the_dive(w));
    let only_goes_up = matches!(vai, Vai::Entrada { ops, .. } if ops.iter().all(lets_go));
    if !only_goes_up && vai.window().is_some_and(own) || matches!(vai, Vai::Texto { tudo, .. } if is_settings_file(tudo)) {
        return Err(OWN_LOCK.into());
    }
    match vai {
        Vai::Janela(action) if !is_known(action) => Err(NOT_KNOWN.into()),
        // Esc, backspace and the like inside of a text would be keys that nobody weighed.
        Vai::Texto { tudo, .. } if tudo.contains(|c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) => Err(HAS_CONTROLS.into()),
        _ => Ok(()),
    }
}

/// What the direct Dive does to windows. A new action is not known until it is written here.
fn is_known(action: &WmAction) -> bool {
    use WmAction as A;
    matches!(
        action,
        A::CloseWindow { .. } | A::FocusWindow { .. } | A::FocusWorkspace { .. } | A::MinimizeWindow { .. } | A::RestoreWindow { .. } | A::ToggleFloat { .. } | A::ToggleFullscreen { .. } | A::MoveWindowToWorkspace { .. } | A::MoveWindowToOutput { .. }
    )
}

/// A key or a button that goes up, which has to go out always.
fn lets_go(op: &DiveInputOp) -> bool {
    matches!(op, DiveInputOp::PointerButton { pressed: false, .. } | DiveInputOp::KeySym { pressed: false, .. })
}

/// One press, one shortcut or one key of a batch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Act {
    Press { at: Option<(f64, f64)>, button: DiveMouseButton },
    /// By the one name of each key. Empty when one of them has none.
    Keys(Vec<&'static str>),
    Text(String),
}

/// `ops` with each key as the whole shortcut that reaches the app, with what was held before them and what they hold themselves: Ctrl
/// that is down and then S is Ctrl+S. What only goes down or up by itself is left out.
pub(crate) fn as_shortcuts(ops: &[DiveInputOp], held: &Presas) -> Vec<DiveInputOp> {
    let mut out = Vec::new();
    let mut down = held.teclas.clone();
    let with = |down: &[String], more: &[String]| DiveInputOp::KeyCombo { keys: [down, more].concat() };
    for op in ops {
        match op {
            DiveInputOp::KeySym { keysym, pressed: true } => {
                // Alone it does nothing yet, and counts in what comes with it.
                if !keys::canonical(keysym).is_some_and(is_modifier) {
                    out.push(with(&down, std::slice::from_ref(keysym)));
                }
                down.push(keysym.clone());
            }
            DiveInputOp::KeySym { keysym, pressed: false } => down.retain(|key| keys::canonical(key) != keys::canonical(keysym)),
            DiveInputOp::KeyCombo { keys } => out.push(with(&down, keys)),
            // With Ctrl down each letter is a shortcut.
            DiveInputOp::TypeText { text } if down.iter().any(|key| keys::canonical(key).is_some_and(|key| is_modifier(key) && !keys::is_shift(key))) => {
                out.extend(text.chars().map(|c| with(&down, &[c.to_string()])));
            }
            op => out.push(op.clone()),
        }
    }
    out
}

/// Each place where a wheel turns with Ctrl, Shift or Alt down, `held` before `ops` or in them, and with which: then it does more than to
/// scroll.
pub(crate) fn turns_with_a_key(ops: &[DiveInputOp], held: &Presas) -> Vec<(Option<(f64, f64)>, &'static str)> {
    let (mut down, mut at, mut all) = (held.teclas.clone(), held.ponteiro, Vec::new());
    for op in ops {
        match op {
            DiveInputOp::PointerMoveAbs { x, y } => at = Some((*x, *y)),
            DiveInputOp::KeySym { keysym, pressed: true } => down.push(keysym.clone()),
            DiveInputOp::KeySym { keysym, pressed: false } => down.retain(|key| keys::canonical(key) != keys::canonical(keysym)),
            DiveInputOp::PointerScroll { .. } => {
                let with = down.iter().filter_map(|key| keys::canonical(key)).find(|key| is_modifier(key) && !keys::is_super(key));
                all.extend(with.map(|key| (at, key)));
            }
            _ => {}
        }
    }
    all
}

/// What `ops`, as [`as_shortcuts`] gives them, press and type, with the pointer `at`. To move, to scroll and to let go are no acts.
pub(crate) fn acts_of(ops: &[DiveInputOp], mut at: Option<(f64, f64)>) -> Vec<Act> {
    let mut acts = Vec::new();
    for op in ops {
        match op {
            DiveInputOp::PointerMoveAbs { x, y } => at = Some((*x, *y)),
            DiveInputOp::PointerClick { x, y, button, .. } => {
                at = x.zip(*y).or(at);
                acts.push(Act::Press { at, button: *button });
            }
            DiveInputOp::PointerButton { button, pressed: true } => acts.push(Act::Press { at, button: *button }),
            DiveInputOp::KeyCombo { keys } => acts.push(Act::Keys(keys::combo(keys).unwrap_or_default())),
            DiveInputOp::TypeText { text } => acts.push(Act::Text(text.clone())),
            DiveInputOp::KeySym { .. } | DiveInputOp::PointerScroll { .. } | DiveInputOp::PointerButton { pressed: false, .. } => {}
        }
    }
    acts
}

fn is_modifier(key: &str) -> bool {
    keys::is_ctrl(key) || keys::is_shift(key) || keys::is_alt(key) || keys::is_super(key)
}

/// What has the keyboard, as far as the app tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    /// A field for a search or an address: Enter there only looks.
    Search,
    Line,
    Lines,
    /// A button, a link, a row: something that a key presses.
    Control,
    /// The app describes itself and says of nothing that it has the keyboard, or nobody could read it.
    Unknown,
    /// The app describes nothing at all.
    Mute,
    /// A drawing, a field that a page laid over one, or nobody can tell whether it is that.
    Drawing,
    /// One that the Dive cannot write on, and why.
    Closed(&'static str),
    /// The board of the drawing site, and the user asked for a drawing.
    Board,
}

impl Focus {
    fn is_field(self) -> bool {
        matches!(self, Self::Search | Self::Line | Self::Lines)
    }
}

/// What a field is. The one that a page searches with may take more than one line, and Enter there searches all the same. `of_browser`: it is
/// the browser's own and in no page, and whether it is known to be the bar for an address or the one that finds in the page.
fn of_field(target: &Target, of_browser: Option<bool>) -> Focus {
    let looks_up = of_browser.unwrap_or_else(|| risk::is_search(target) && !risk::speaks_of_commands(target.name));
    match () {
        () if target.role == "password" => Focus::Line,
        () if looks_up => Focus::Search,
        () if target.one_line => Focus::Line,
        () => Focus::Lines,
    }
}

/// What a key asks for, before anything of the question is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Weight {
    Goes,
    Asks(Kind),
    /// It erases or changes all that is in the field.
    ChangesAll,
}

/// `keys` where `focus` has the keyboard. `all`: the Dive selected all that is there, and nothing was done with it since.
fn weigh_keys(keys: &[&str], focus: Focus, all: bool) -> Weight {
    let (held, plain): (Vec<&str>, Vec<&str>) = keys.iter().copied().partition(|key| is_modifier(key));
    let [key] = plain[..] else {
        // Super alone, two keys at once, or one that has no name here.
        return Weight::Asks(Kind::Other);
    };
    let shift = held.iter().any(|key| keys::is_shift(key));
    let (ctrl, alt) = (held.iter().any(|key| keys::is_ctrl(key)), held.iter().any(|key| keys::is_alt(key)));
    if held.iter().any(|key| keys::is_super(key)) {
        return Weight::Asks(Kind::Other);
    }
    if matches!(focus, Focus::Drawing | Focus::Closed(_)) {
        return Weight::Asks(match key {
            "Return" | "KP_Enter" => Kind::Send,
            "Delete" | "BackSpace" => Kind::Erase,
            _ => Kind::Other,
        });
    }
    let moves = matches!(key, "Escape" | "Tab" | "Up" | "Down" | "Left" | "Right" | "Home" | "End" | "Page_Up" | "Page_Down");
    match (ctrl, alt, key) {
        (false, false, _) if moves => Weight::Goes,
        (_, _, "Return" | "KP_Enter") => match focus {
            Focus::Search | Focus::Board if held.is_empty() => Weight::Goes,
            Focus::Control => Weight::Asks(Kind::Other),
            _ => Weight::Asks(Kind::Send),
        },
        (_, false, "Delete" | "BackSpace") => match focus {
            Focus::Lines if all => Weight::ChangesAll,
            focus if focus.is_field() => Weight::Goes,
            _ => Weight::Asks(Kind::Erase),
        },
        (true, false, "x") if all && focus == Focus::Lines => Weight::ChangesAll,
        (true, false, "v" | "x") | (false, false, "Insert") => if focus.is_field() { Weight::Goes } else { Weight::Asks(Kind::Other) },
        (true, false, "w" | "q" | "F4") | (false, true, "F4") => Weight::Asks(Kind::Close),
        // They look, find, undo, save under the name that it has, or open something empty.
        (true, false, "a" | "c" | "f" | "g" | "l" | "n" | "o" | "p" | "r" | "s" | "t" | "y" | "z" | "0" | "plus" | "minus" | "equal" | "Tab" | "Page_Up" | "Page_Down" | "Home" | "End" | "Left" | "Right" | "Up" | "Down") => Weight::Goes,
        (true, false, "b" | "i" | "u" | "k") if focus.is_field() => Weight::Goes,
        (false, true, "Left" | "Right" | "Home") => Weight::Goes,
        (false, false, "F3" | "F5" | "F11") => Weight::Goes,
        // A letter, a digit, a sign or a space: in a field it is written, and anywhere else it may be a shortcut.
        (false, false, key) if key == "space" || !key.starts_with('F') || key.len() == 1 => if focus.is_field() || focus == Focus::Board { Weight::Goes } else { Weight::Asks(Kind::Other) },
        _ if shift && focus.is_field() && !ctrl && !alt => Weight::Goes,
        _ => Weight::Asks(Kind::Other),
    }
}

/// The keys that a terminal takes without running, stopping or answering anything.
fn is_quiet_in_a_terminal(keys: &[&str]) -> bool {
    let plain: Vec<&&str> = keys.iter().filter(|key| !is_modifier(key)).collect();
    let bare = keys.iter().all(|key| !is_modifier(key) || keys::is_shift(key));
    matches!(plain[..], [key] if bare && matches!(*key, "Up" | "Down" | "Left" | "Right" | "Home" | "End" | "BackSpace" | "Delete" | "Page_Up" | "Page_Down" | "Tab"))
}

/// What goes also where the text is of a file that the system runs: it moves, looks, copies or leaves, and writes nothing.
fn is_only_reading(keys: &[&str]) -> bool {
    let (held, plain): (Vec<&str>, Vec<&str>) = keys.iter().copied().partition(|key| is_modifier(key));
    let ctrl = held.iter().any(|key| keys::is_ctrl(key));
    if held.iter().any(|key| keys::is_super(key)) {
        // It is for the desktop, and asked about.
        return true;
    }
    !held.iter().any(|key| keys::is_alt(key))
        && match plain[..] {
            ["Escape" | "Up" | "Down" | "Left" | "Right" | "Home" | "End" | "Page_Up" | "Page_Down" | "F3" | "F11"] => true,
            ["a" | "c" | "f" | "n" | "o" | "q" | "t" | "w" | "Tab" | "0" | "plus" | "minus" | "equal"] => ctrl,
            _ => false,
        }
}

fn is_paste(keys: &[&str]) -> bool {
    let has = |is: fn(&str) -> bool| keys.iter().any(|key| is(key));
    has(keys::is_ctrl) && keys.contains(&"v") || has(keys::is_shift) && keys.contains(&"Insert")
}

/// The sign that `keys` write, of those that an address may begin with.
fn written_by(keys: &[&str]) -> Option<char> {
    let (held, plain): (Vec<&str>, Vec<&str>) = keys.iter().copied().partition(|key| is_modifier(key));
    let [key] = plain[..] else { return None };
    let shift = held.iter().all(|key| keys::is_shift(key)) && !held.is_empty();
    match key {
        _ if !held.is_empty() && !shift => None,
        "colon" => Some(':'),
        "semicolon" if shift => Some(':'),
        "slash" => Some('/'),
        "period" => Some('.'),
        "minus" => Some('-'),
        "space" => Some(' '),
        key => key.chars().next().filter(|_| key.len() == 1),
    }
}

fn is_enter(keys: &[&str]) -> bool {
    keys.iter().any(|key| matches!(*key, "Return" | "KP_Enter"))
}

/// All of `text` as the question shows it, with a sign for each one that would be left out of there. One that does not fit is refused.
fn all_of(text: &str, most: usize) -> Result<String, String> {
    let sign = |c: char| match c {
        '"' | '“' | '”' => '″',
        '«' => '‹',
        '»' => '›',
        c if !c.is_whitespace() && quoted(c.encode_utf8(&mut [0; 4]), 1).is_empty() => '\u{fffd}',
        c => c,
    };
    let all: String = lumeos_apps::shown(text).chars().map(sign).collect();
    if all.chars().count() > most { Err(lumeos_apps::TOO_LONG.into()) } else { Ok(all) }
}

/// Whether `text` in the bar of a browser, or given to what opens addresses, may be more than a page of the web or a search: `javascript:`, a
/// file, another program. Free are http and https, an address without a scheme, with its port or not, "Nota: pão" and the words that a
/// search knows. Whatever else has a word and a colon is asked about.
fn is_odd_address(text: &str) -> bool {
    const ODD: [&str; 32] = [
        "javascript", "vbscript", "data", "file", "about", "blob", "view-source", "chrome", "edge", "brave", "opera", "vivaldi", "resource", "jar", "intent", "ftp", "mailto", "tel", "sms",
        "vscode", "vscodium", "cursor", "windsurf", "zed", "claude", "codex", "steam", "slack", "zoommtg", "msteams", "ms-settings", "search-ms",
    ];
    const OF_A_SEARCH: [&str; 14] =
        ["site", "inurl", "allinurl", "intitle", "allintitle", "intext", "allintext", "filetype", "ext", "cache", "related", "define", "before", "after"];
    let shows = |c: &char| !c.is_control() && !quoted(c.encode_utf8(&mut [0; 4]), 1).is_empty();
    let Some((before, after)) = text.split_once(':') else { return false };
    // A browser leaves out what stands before the scheme, and the tabs and line breaks inside of it.
    let scheme: String = before.trim_start_matches(|c: char| !shows(&c)).chars().filter(|c| *c == ' ' || shows(c)).collect::<String>().to_lowercase();
    let scheme = scheme.trim();
    if matches!(scheme, "http" | "https") {
        return false;
    }
    if ODD.contains(&scheme.replace(' ', "").as_str()) {
        return true;
    }
    let is_one = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    let port = after.split(['/', '?', '#']).next().unwrap_or_default().trim_end();
    let has_port = (scheme.contains('.') || scheme == "localhost") && (1..=5).contains(&port.len()) && port.chars().all(|c| c.is_ascii_digit());
    is_one && !has_port && !OF_A_SEARCH.contains(&scheme) && !after.starts_with(char::is_whitespace)
}

fn has_lines(text: &str) -> bool {
    text.contains(['\n', '\r', '\t'])
}

/// The one key that a text of one letter is: in a page, a game or a terminal it may be a shortcut.
fn is_one_key(text: &str) -> bool {
    text.chars().count() == 1
}

/// The window that an act is for, and what was read of it.
struct Seen {
    client: SceneClient,
    wm: WmState,
    /// None for the bar, the launcher and the desktop, which describe nothing.
    window: Option<WmWindow>,
    scene: Option<Arc<Scene>>,
    /// See [`runs_commands`].
    runs: bool,
    /// The user wants the Dive out of whatever gives the system a command.
    never: bool,
    asked: String,
}

impl Seen {
    fn kept_out(self, never: bool) -> Self {
        Self { never, ..self }
    }

    fn may_reach(&self) -> Result<(), String> {
        match self.window.as_ref().filter(|w| self.never || is_of_routines(&w.app_id)).and_then(takes_commands) {
            Some(why) => Err(why.into()),
            None => Ok(()),
        }
    }

    /// The same for what has the keyboard: a page may have a terminal inside. `true`: it does not say whether that is one, and then
    /// nothing goes there without a question.
    async fn may_type(&self) -> Result<bool, String> {
        self.may_reach()?;
        if !self.never {
            return Ok(false);
        }
        // A window that could not be read tells nothing, and a browser may show a terminal.
        let Some(scene) = &self.scene else { return Ok(self.window.as_ref().is_some_and(|w| actions::is_browser(&w.app_id))) };
        actions::may_be_terminal(&self.client, scene, self.focused()).await.map_err(|_| TERMINALS_OFF.into())
    }

    /// The question about what goes to a page where a terminal may have the keyboard.
    async fn in_a_doubt(&self, text: Option<&str>, (keys, line): (Option<String>, Option<&str>), ops: &[DiveInputOp]) -> Result<Option<Subject>, String> {
        let text = text.map(|text| all_of(text, FORM_MAX)).transpose()?;
        if text.is_none() && keys.as_deref().is_some_and(|keys| keys.ends_with("Enter")) {
            // The question says what the Dive wrote there, or that nobody knows it.
            let line = line.map(|line| all_of(line, FORM_MAX)).transpose()?;
            return self.own(InApp::RunLine, Kind::Other, (self.title(), String::new(), line), ops, keys).await.map(Some);
        }
        self.own(InApp::MayBeTerminal, Kind::Other, (self.title(), String::new(), text), ops, keys).await.map(Some)
    }

    /// What would stand in the bar of the browser with `more`, when that is no plain address: see [`is_odd_address`]. The Dive may write it in
    /// pieces, and a click in between may have kept what was there or not.
    async fn odd_address(&self, more: &str, hands: &Hands, focus: Focus) -> Option<String> {
        self.window.as_ref().filter(|w| actions::is_browser(&w.app_id))?;
        let (all, since) = (format!("{}{more}", hands.bar), format!("{}{more}", &hands.bar[hands.clicked..]));
        // Before a colon there may be a scheme that nobody saw.
        let goes_on = since.trim_start().starts_with(':');
        let odd = [all, since, more.to_string()].into_iter().find(|text| is_odd_address(text)).or_else(|| goes_on.then(|| more.to_string()))?;
        // In a field of the page it is only a text.
        let in_page = match self.focused().filter(|_| focus.is_field()) {
            Some(field) => self.client.in_page(field).await,
            None => false,
        };
        (!in_page).then_some(odd)
    }

    /// Whether an Enter that may send stays out of here: in a page, but for a search and the bar of the browser. What is drawn has no button to click
    /// instead, and there the user is asked.
    fn takes_no_enter(&self, focus: Focus) -> bool {
        como_texto::is_on() && self.is_of_the_web() && !matches!(focus, Focus::Search | Focus::Board | Focus::Drawing | Focus::Control)
    }

    /// Whether what is written here is a name or a line that Enter opens: the launcher, and whatever else is no window, and Files.
    fn opens_the_line(&self) -> bool {
        self.window.as_ref().is_none_or(lumeos_apps::is_files)
    }

    /// The question about what runs or opens what the Dive wrote, `text` with it. It shows all of that, or nothing goes out.
    async fn the_line(&self, text: &str, keys: Option<String>, hands: &Hands, ops: &[DiveInputOp]) -> Result<Option<Subject>, String> {
        let all = format!("{}{text}", hands.before().ok_or(LINE_UNSEEN)?);
        if all.trim().is_empty() {
            return Err(LINE_UNSEEN.into());
        }
        if self.window.is_some() && all.lines().any(lumeos_apps::starts_by_itself) {
            return Err(RUNS_LATER.into());
        }
        let place = if self.window.is_none() { "lançador ou barra".into() } else { self.title() };
        self.own(InApp::RunLine, Kind::Other, (place, String::new(), Some(all_of(all.trim(), FORM_MAX)?)), ops, keys).await.map(Some)
    }

    async fn of(shared: &Arc<Mutex<SharedState>>, id: &str, scene: Option<Arc<Scene>>) -> Self {
        if scene.is_none() {
            refresh_windows(shared).await;
        }
        let (client, mut wm, asked, tells_its_address) = {
            let st = shared.lock().await;
            let tells_its_address = st.visto.as_ref().and_then(crate::trava::Visto::olhar).is_some_and(|olhar| olhar.has_an_address());
            (st.scene_client.clone(), st.wm_state.clone(), st.asked.clone(), tells_its_address)
        };
        if tells_its_address {
            wm.windows.iter_mut().filter(|w| w.id == id && actions::is_browser(&w.app_id)).for_each(|w| w.title = without_counts(&w.title));
        }
        let window = wm.windows.iter().find(|w| w.id == id && id != SCREEN).cloned();
        if window.is_some() {
            // The one that the act is for, which a click brings to the front.
            wm.focused_window = Some(id.into());
            wm.windows.iter_mut().for_each(|w| w.focused = w.id == id);
        }
        let scene = match scene.filter(|scene| scene.window_id == id) {
            Some(scene) => Some(scene),
            None if window.is_some() => tokio::time::timeout(READS_WITHIN, actions::scene_of(shared, &wm)).await.ok().filter(|scene| scene.window_id == id),
            None => None,
        };
        let runs = window.as_ref().is_some_and(runs_commands);
        Self { client, wm, window, scene, runs, never: false, asked }
    }

    fn focused(&self) -> Option<&Element> {
        let scene = self.scene.as_ref()?;
        scene.focused_field().or_else(|| scene.elements.iter().find(|e| e.states >> crate::scene::STATE_FOCUSED & 1 == 1 && !e.offscreen))
    }

    /// What has the keyboard, with a drawing told from all the rest.
    async fn focus(&self) -> Focus {
        let told = self.listed_focus().await;
        let Some(window) = self.window.as_ref().filter(|w| !is_ours(w)) else { return told };
        if self.says_nothing() && !self.is_of_the_web() {
            return told;
        }
        let element = self.focused();
        if let Some(element) = element
            && !self.client.in_page(element).await
        {
            // The bars of a browser, and the fields of an app that describes them.
            return told;
        }
        match self.client.under_the_keyboard(self.scene.as_deref(), window, &self.wm, element).await {
            Spot::Told => told,
            Spot::Drawing(Site::Board) if self.may_draw() => Focus::Board,
            Spot::Drawing(site) => cannot_write_on(site).map_or(Focus::Drawing, Focus::Closed),
            Spot::Untold if self.is_of_the_web() => Focus::Drawing,
            Spot::Untold => told,
        }
    }

    /// The window of a browser, by what it calls itself or by its program: the screen of another computer may be in it.
    fn is_of_the_web(&self) -> bool {
        self.window.as_ref().is_some_and(|w| {
            let program = (w.pid != 0).then(|| std::fs::read_link(format!("/proc/{}/exe", w.pid)).ok()).flatten();
            actions::is_browser(&w.app_id) || program.as_deref().and_then(std::path::Path::file_name).is_some_and(|name| actions::is_browser(&name.to_string_lossy()))
        })
    }

    /// The app has no tree, or it could not be read.
    fn says_nothing(&self) -> bool {
        self.scene.as_ref().is_none_or(|scene| !scene.describes_itself())
    }

    /// The user asked for a drawing, in their own words.
    fn may_draw(&self) -> bool {
        crate::direto::is_to_draw(&self.asked)
    }

    /// Whether what is under `at` may take a press without a question, for all that it is a drawing. `None`: it is none.
    fn drawing(&self, spot: Spot, in_doubt: bool) -> Option<bool> {
        match spot {
            Spot::Told => None,
            Spot::Drawing(site) => Some(site == Site::Board && self.may_draw()),
            Spot::Untold => in_doubt.then_some(false),
        }
    }

    async fn listed_focus(&self) -> Focus {
        let Some(scene) = self.scene.as_ref() else { return Focus::Unknown };
        let Some(element) = self.focused() else { return if scene.describes_itself() { Focus::Unknown } else { Focus::Mute } };
        if !element.is_editable() {
            return Focus::Control;
        }
        let in_page = self.client.in_page(element).await;
        let target = Target { in_page, ..actions::as_target(element, in_page) };
        let of_browser = !in_page && actions::is_browser(&scene.app_id);
        // A page may have the browser open a box with a field, and the browser has boxes of its own.
        let in_a_bar = of_browser && risk::is_bar_of_browser(&target) && self.client.text_around(element).await.is_some_and(|text| !text.dialog);
        of_field(&target, of_browser.then_some(in_a_bar))
    }

    /// The question about the window itself, or `what` of it, in words of its own.
    async fn own(&self, does: InApp, kind: Kind, (what, about, text): (String, String, Option<String>), ops: &[DiveInputOp], keys: Option<String>) -> Result<Subject, String> {
        let nobody = WmWindow { id: SCREEN.into(), ..WmWindow::default() };
        let mut window = self.window.as_ref().unwrap_or(&nobody).clone();
        // The mark of what is new comes and goes while the user reads. When the window would close it may be all that is not saved.
        let mut what = what;
        if kind != Kind::Close && actions::is_browser(&window.app_id) {
            let bare = window.title.trim_matches(|sign: char| MARKS.contains(&sign) || sign.is_whitespace()).to_string();
            if what == window.title {
                what.clone_from(&bare);
            }
            window.title = bare;
        }
        let window = &window;
        let mut subject = Subject::of_app(kind, window, Asks { does: Does::InApp(does), what, keys, text }, ops);
        subject.about = about;
        // The site stands in the question, and another one is another question.
        if let (Some(scene), Some(field)) = (&self.scene, self.focused().filter(|e| e.page.is_some())) {
            subject.page = confirm::subject(&self.client, Setting { element: Some(field), in_page: true, ..Setting::new(Kind::Other, window, scene) }).await?.page;
        }
        Ok(subject)
    }

    fn title(&self) -> String {
        self.window.as_ref().map(|w| w.title.clone()).unwrap_or_default()
    }

    /// Whether `op` may press a button of the box where the editor asks about what is not saved: one of them throws the text away.
    fn may_answer_the_editor(&self, op: &DiveInputOp, hands: &Hands) -> bool {
        self.window.as_ref().is_some_and(|window| hands.closing.iter().any(|closing| closing.may_press(window, op)))
    }

    /// What is asked about the keys `names` of `whole`, which is `ops` by [`as_shortcuts`], in the window that has the keyboard.
    async fn keys(&self, names: &[&str], (ops, whole): (&[DiveInputOp], &[DiveInputOp]), hands: &Hands, focus: Focus) -> Result<Option<Subject>, String> {
        let said = spoken(names);
        if let Focus::Closed(why) = focus
            && (written_by(names).is_some() || is_enter(names) || names.iter().any(|key| matches!(*key, "Delete" | "BackSpace")))
        {
            return Err(why.into());
        }
        if self.runs {
            if is_quiet_in_a_terminal(names) {
                return Ok(None);
            }
            let line = hands.line.as_deref().map(|line| all_of(line, FORM_MAX)).transpose()?;
            if is_enter(names) && line.as_ref().is_none_or(|line| line.trim().is_empty()) {
                return Err(LINE_UNSEEN.into());
            }
            return self.own(InApp::RunLine, Kind::Other, (self.title(), String::new(), line), ops, Some(said)).await.map(Some);
        }
        if self.window.as_ref().is_some_and(lumeos_apps::holds_what_runs) && !is_only_reading(names) {
            return Err(RUNS_LATER.into());
        }
        // Space in the launcher writes, and on a button there it presses.
        if self.opens_the_line() && (is_enter(names) || self.window.is_none() && names == ["space"]) {
            return self.the_line("", Some(said), hands, ops).await;
        }
        if is_paste(names) && self.window.as_ref().is_some_and(lumeos_apps::is_settings) {
            return Err(PASTE_UNSEEN.into());
        }
        if whole.iter().any(|op| self.may_answer_the_editor(op, hands)) {
            return self.own(InApp::PressInEditor, Kind::Other, (self.title(), String::new(), None), ops, Some(said)).await.map(Some);
        }
        if is_enter(names) && self.window.as_ref().is_some_and(lumeos_apps::is_settings) {
            // It presses a button that nobody sees, and one of them makes a command run by a shortcut.
            return self.own(InApp::PressBlind, Kind::Other, (self.title(), String::new(), None), ops, Some(said)).await.map(Some);
        }
        if let Some(sign) = written_by(names)
            && let Some(address) = self.odd_address(sign.encode_utf8(&mut [0; 4]), hands, focus).await
        {
            return self.own(InApp::Write, Kind::Other, (self.title(), String::new(), Some(all_of(&address, TEXT_MAX)?)), ops, Some(said)).await.map(Some);
        }
        if let Some(window) = &self.window
            && let Some(known) = of_lumeos(window, whole, &self.asked)?
        {
            return Ok(known.map(|(kind, asks)| Subject::of_app(kind, window, Asks { keys: asks.keys.or(Some(said)), ..asks }, ops)));
        }
        let kind = match weigh_keys(names, focus, hands.all) {
            Weight::Goes => return Ok(None),
            Weight::ChangesAll => return self.own(InApp::ChangeAll, Kind::Erase, (self.title(), String::new(), None), ops, Some(said)).await.map(Some),
            // A tab or a window with nothing to lose closes.
            Weight::Asks(Kind::Close) if self.window.as_ref().is_some_and(|w| !confirm::has_unsaved(w)) => return Ok(None),
            Weight::Asks(kind) => kind,
        };
        if kind == Kind::Send && is_enter(names) && self.takes_no_enter(focus) {
            return Err(como_texto::ENTER_STAYS_OUT.into());
        }
        let (Some(window), Some(scene)) = (&self.window, &self.scene) else {
            let mut blind = self.own(InApp::PressBlind, kind, (self.title(), String::new(), None), ops, Some(said)).await?;
            if kind == Kind::Send && self.window.is_some() {
                blind.text = confirm::Text::Unseen;
            }
            return Ok(Some(blind));
        };
        let element = self.focused();
        let text = match element {
            Some(element) => self.client.text_around(element).await.unwrap_or_default(),
            None => Default::default(),
        };
        let spelled = [said];
        // Only a dialog holds still: around the box of a chat comes one message after another.
        let near = if text.dialog { text.near } else { Vec::new() };
        let in_page = match element {
            Some(element) => self.client.in_page(element).await,
            None => false,
        };
        let at = Setting { element, in_page, keys: Some(&spelled), near, dialog: text.dialog, ..Setting::new(kind, window, scene) };
        confirm::subject(&self.client, at).await.map(Some)
    }

    /// What is asked about a press at `at`. A key that is held does not count: with Ctrl or Shift a click takes one more, and what is asked
    /// about without it is with it too.
    async fn press(&self, at: Option<(f64, f64)>, button: DiveMouseButton, (ops, whole): (&[DiveInputOp], &[DiveInputOp])) -> Result<Option<Subject>, String> {
        // It opens a menu, whose entries are judged when one is pressed. Of what is on a drawing nobody knows that: there it may paste.
        let right = button == DiveMouseButton::Right;
        let is_page = self.is_of_the_web();
        if right && (self.window.as_ref().is_none_or(is_ours) || self.says_nothing() && !is_page) {
            return Ok(None);
        }
        if let Some(window) = &self.window {
            if button == DiveMouseButton::Middle && lumeos_apps::holds_what_runs(window) {
                return Err(RUNS_LATER.into());
            }
            if button == DiveMouseButton::Middle && lumeos_apps::is_settings(window) {
                return Err(PASTE_UNSEEN.into());
            }
            if matches!(app_of_lumeos(window), Some("lume-calc" | "lume-player")) {
                return Ok(None);
            }
            if let Some(known) = of_lumeos(window, whole, &self.asked)? {
                return Ok(known.map(|(kind, asks)| Subject::of_app(kind, window, asks, ops)));
            }
        }
        let (Some(window), Some(scene), Some(point)) = (&self.window, &self.scene, at) else {
            return self.own(InApp::PressBlind, Kind::Other, (self.title(), String::new(), None), ops, None).await.map(Some);
        };
        let unknown = Setting { guess: Some(""), in_menu: scene.menu_open(), ..Setting::new(Kind::Other, window, scene) };
        let (element, is_words) = match self.client.element_under(scene, &self.wm, point).await {
            Some(element) => (element, false),
            None if scene.menu_open() && right && !is_page => return Ok(None),
            None if scene.menu_open() => return confirm::subject(&self.client, unknown).await.map(Some),
            None => match self.client.words_at(scene, &self.wm, point).await {
                Some(words) => (words, true),
                None => {
                    let spot = self.client.spot(scene, &self.wm, point, None).await;
                    if let Spot::Drawing(site) = spot
                        && let Some(why) = cannot_write_on(site)
                    {
                        return Err(why.into());
                    }
                    return match self.drawing(spot, is_page || !right) {
                        Some(true) => Ok(None),
                        None if right && !is_page => Ok(None),
                        _ => confirm::subject(&self.client, unknown).await.map(Some),
                    };
                }
            },
        };
        let (text, in_page, terminal, link, danger, draft, spot) = tokio::join!(
            self.client.text_around(&element),
            self.client.in_page(&element),
            self.client.terminal(&element),
            async { if element.role == "link" { self.client.link_of(&element).await } else { None } },
            self.client.is_marked_dangerous(&element),
            actions::has_draft(&self.client, scene, &element),
            self.client.spot(scene, &self.wm, point, Some(&element)),
        );
        let text = text.unwrap_or_default();
        if self.never && terminal == Terminal::Yes {
            return Err(TERMINALS_OFF.into());
        }
        if self.never && terminal == Terminal::Untold && in_page && button == DiveMouseButton::Middle {
            return self.in_a_doubt(None, (None, None), ops).await;
        }
        if let Spot::Drawing(site) = spot
            && let Some(why) = cannot_write_on(site)
        {
            return Err(why.into());
        }
        match self.drawing(spot, is_page) {
            Some(true) => return Ok(None),
            Some(false) => return confirm::subject(&self.client, unknown).await.map(Some),
            None if right => return Ok(None),
            None => {}
        }
        // To click where a terminal inside a page takes its keys runs nothing.
        let field = element.is_editable() || terminal == Terminal::Yes;
        // The middle button pastes in a field, closes a tab, and opens a link beside the others.
        let middle = button == DiveMouseButton::Middle && element.role != "link";
        if field && !middle {
            return Ok(None);
        }
        let link = match &link {
            Some((address, same_site)) => Link::To { address, same_site: *same_site },
            None => Link::Unknown,
        };
        let (near, inside): (Vec<&str>, Vec<&str>) = (text.near.iter().map(String::as_str).collect(), text.inside.iter().map(String::as_str).collect());
        let name = risk::plain(&element.name);
        let twins = scene.elements.iter().filter(|e| !e.offscreen && !e.is_editable() && risk::plain(&e.name) == name).count().max(1);
        let writes = scene.elements.iter().any(|e| actions::is_beside(e, &element) && risk::is_for_others(&actions::as_target(e, true)));
        let around = Around {
            app_id: &window.app_id, title: &window.title, asked: &self.asked, near: &near, dialog: text.dialog, alert: text.alert && in_page, form: text.form,
            menu: text.menu, tools: text.tools, inside: &inside, twins, writes, draft, danger, ..Around::default()
        };
        let target = Target { link, ..actions::as_target(&element, in_page) };
        let kind = match risk::always(Press::Click, Some(&target), &around) {
            Verdict::Ask(kind) => kind,
            Verdict::Never(why) => return Err(format!("refused: {why} is for the user to do. It was not done")),
            Verdict::Free if middle => Kind::Other,
            // It says nothing of what it does, neither by its name nor by what is written on it.
            Verdict::Free if !is_words && is_nameless(&target, &inside) => Kind::Other,
            Verdict::Free => return Ok(None),
        };
        // Of several of one name only the line tells which it is, and nothing but its own line.
        let (mut near, mut heads) = (text.near.clone(), text.heads.clone());
        let line = match () {
            () if text.dialog => None,
            // Of several it has to be one that none of the others has.
            () if twins > 1 => {
                let others = scene.elements.iter().filter(|e| !e.offscreen && !e.is_editable() && e.obj != element.obj && risk::plain(&e.name) == name);
                let all: Vec<&Element> = std::iter::once(&element).chain(others).take(MOST_TWINS).collect();
                self.client.lines_apart(&all, LINES_IN).await.remove(&element.obj)
            }
            () => self.client.lines_of(&[&element], LINE_IN).await.remove(&element.obj),
        };
        // What takes up more than that is no line of a list, but all that the page says beside it.
        let is_line = line.as_ref().is_some_and(|line| line.chars().count() <= LINE_MAX);
        let names_its_line = twins > 1 || is_line && kind == Kind::Erase;
        if names_its_line && !text.dialog {
            match line {
                Some(line) => {
                    near = vec![line];
                    heads.retain(|head| near[0].contains(head.as_str()));
                }
                None if matches!(kind, Kind::Erase | Kind::Buy | Kind::Pay | Kind::Send) => return Err(NO_LINE.into()),
                None => {}
            }
        }
        let at = Setting {
            element: Some(&element), in_page, near, heads, dialog: text.dialog, inside: text.inside.clone(), alike: names_its_line, in_menu: element.menu,
            ..Setting::new(kind, window, scene)
        };
        confirm::subject(&self.client, at).await.map(Some)
    }

    /// What it means to drag from `from` to `to`, when that has to be asked: the name of what is there, if it has one.
    async fn drag(&self, from: (f64, f64), to: (f64, f64)) -> Option<String> {
        let ends = self.drop_on(to).await;
        // What has a name says more to the user than what has none.
        if ends.is_none() && self.window.as_ref().is_some_and(|w| !is_ours(w)) && self.takes_a_grip(from).await {
            return Some(String::new());
        }
        ends
    }

    /// Whether to take hold of what is at `at` has to be asked about: that is a drawing, or nobody tells what it is.
    async fn takes_a_grip(&self, at: (f64, f64)) -> bool {
        let is_page = self.is_of_the_web();
        let Some(scene) = self.scene.as_ref().filter(|scene| is_page || scene.describes_itself()) else { return is_page };
        let element = match self.client.element_under(scene, &self.wm, at).await {
            Some(element) => Some(element),
            None => self.client.words_at(scene, &self.wm, at).await,
        };
        match self.drawing(self.client.spot(scene, &self.wm, at, element.as_ref()).await, is_page) {
            Some(goes) => !goes,
            None => is_page && element.is_none(),
        }
    }

    /// What it means to let go of a drag at `to`, when that has to be asked: the name of what is there, if it has one.
    async fn drop_on(&self, to: (f64, f64)) -> Option<String> {
        let Some(scene) = &self.scene else { return Some(String::new()) };
        let element = match self.client.element_under(scene, &self.wm, to).await {
            Some(element) => element,
            None => match self.client.words_at(scene, &self.wm, to).await {
                Some(words) => match self.drawing(self.client.spot(scene, &self.wm, to, Some(&words)).await, self.is_of_the_web()) {
                    Some(goes) => return (!goes).then(String::new),
                    // To let go over a text selects it.
                    None => return takes_what_is_dropped(&words.name).then_some(words.name),
                },
                None => return (self.drawing(self.client.spot(scene, &self.wm, to, None).await, true) != Some(true)).then(String::new),
            },
        };
        if let Some(goes) = self.drawing(self.client.spot(scene, &self.wm, to, Some(&element)).await, self.is_of_the_web()) {
            return (!goes).then(String::new);
        }
        let harmless = matches!(element.role, "slider" | "scrollbar") || element.is_editable();
        (!harmless && (element.name.trim().is_empty() || takes_what_is_dropped(&element.name))).then_some(element.name)
    }

    /// What is asked about a text.
    async fn text(&self, all: &str, hands: &Hands, focus: Focus) -> Result<Option<Subject>, String> {
        if let Focus::Closed(why) = focus {
            return Err(why.into());
        }
        if all.ends_with('\n') && !self.runs && self.takes_no_enter(focus) {
            return Err(como_texto::ENTER_STAYS_OUT.into());
        }
        let op = [DiveInputOp::TypeText { text: all.into() }];
        let whole = || (self.title(), String::new(), Some(all.to_string()));
        let shows = |text: &str, most| all_of(text, most).map(|text| (self.title(), String::new(), Some(text)));
        if self.runs {
            // A line that is not run yet does nothing, and one key may answer what a program waits for.
            return if !has_lines(all) && !is_one_key(all) { Ok(None) } else { self.own(InApp::RunLine, Kind::Other, shows(all, FORM_MAX)?, &op, None).await.map(Some) };
        }
        if self.window.as_ref().is_some_and(lumeos_apps::holds_what_runs) {
            return Err(RUNS_LATER.into());
        }
        if self.opens_the_line() {
            if has_lines(all) || self.window.is_none() && all.trim().is_empty() {
                return self.the_line(all, None, hands, &op).await;
            }
            if let Some(window) = &self.window {
                let before = hands.before();
                // What is there already may make another name of it, and the button that saves shows none.
                if before.is_none() && lumeos_apps::is_chooser(window) {
                    return Err(LINE_UNSEEN.into());
                }
                if lumeos_apps::starts_by_itself(&format!("{}{all}", before.unwrap_or_default())) {
                    return Err(RUNS_LATER.into());
                }
            }
        }
        if self.window.as_ref().is_some_and(lumeos_apps::is_settings) {
            // It may be the command of a shortcut, so the user reads all of it.
            return self.own(InApp::Write, Kind::Other, shows(all, TEXT_MAX)?, &op, None).await.map(Some);
        }
        if let Some(address) = self.odd_address(all, hands, focus).await {
            return self.own(InApp::Write, Kind::Other, shows(&address, TEXT_MAX)?, &op, None).await.map(Some);
        }
        if self.may_answer_the_editor(&op[0], hands) {
            return self.own(InApp::PressInEditor, Kind::Other, (self.title(), String::new(), None), &op, None).await.map(Some);
        }
        let editor = self.window.as_ref().is_some_and(lumeos_apps::is_editor);
        if focus == Focus::Drawing {
            // The user reads all of it: nobody sees where it goes.
            return self.own(InApp::WriteBlind, Kind::Other, shows(all, FORM_MAX)?, &op, None).await.map(Some);
        }
        if hands.all && (focus == Focus::Lines || editor) {
            return self.own(InApp::ChangeAll, Kind::Erase, (self.title(), String::new(), None), &op, None).await.map(Some);
        }
        // In such a field of a page they are a part of the text, and no key that may send it.
        let only_lines = self.is_of_the_web() && focus == Focus::Lines && como_texto::has_only_inner_breaks(all);
        if has_lines(all) && !editor && !only_lines {
            let count = all.lines().filter(|line| !line.trim().is_empty()).count().max(1);
            return self.own(InApp::WriteLines, Kind::Send, (self.title(), count.to_string(), Some(all.into())), &op, None).await.map(Some);
        }
        // Without a field each letter may be a shortcut, of the page or of an app that tells nothing of itself.
        if matches!(focus, Focus::Control | Focus::Unknown) && self.window.is_some() || focus == Focus::Mute && !editor {
            return self.own(InApp::WriteBlind, Kind::Other, whole(), &op, None).await.map(Some);
        }
        Ok(None)
    }
}

const MARKS: [char; 3] = ['*', '●', '•'];

/// The title of a page without how much is new in it: «(2) WhatsApp», «Caixa de entrada (3) - Gmail». It goes on while the user reads. Of two
/// documents that only a number tells apart the address does.
fn without_counts(title: &str) -> String {
    let is_count = |word: &str| {
        let word = word.trim_start_matches(MARKS);
        let inside = word.strip_prefix('(').and_then(|word| word.strip_suffix(')')).or_else(|| word.strip_prefix('[')?.strip_suffix(']'));
        inside.is_some_and(|count| count.trim_end_matches('+').parse::<u32>().is_ok())
    };
    let words: Vec<&str> = title.split_whitespace().filter(|word| !is_count(word)).collect();
    if words.is_empty() { title.into() } else { words.join(" ") }
}

fn is_nameless(target: &Target, inside: &[&str]) -> bool {
    let says = |text: &str| text.chars().any(char::is_alphanumeric);
    !says(target.name) && !inside.iter().any(|text| says(text)) && !["+", "-", "−", "–"].contains(&target.name.trim()) && !matches!(target.role, "slider" | "checkbox" | "radio")
}

/// Whether a place takes what is dropped on it away, by its name.
fn takes_what_is_dropped(name: &str) -> bool {
    let target = Target { name, role: "button", ..Target::default() };
    let around = Around { twins: 1, ..Around::default() };
    risk::plain(name).split_whitespace().any(|word| ["lixeira", "lixo", "trash", "bin"].contains(&word)) || risk::always(Press::Click, Some(&target), &around) != Verdict::Free
}

/// What the rules of an app of LumeOS say of keys and presses, without counting that the user asked for them. `None`: they leave it to the
/// ones for every app. `Some(None)`: it goes. `ops` are those of [`as_shortcuts`].
type Rule = Option<Option<(Kind, Asks)>>;

fn of_lumeos(window: &WmWindow, ops: &[DiveInputOp], asked: &str) -> Result<Rule, String> {
    let before = Typed::default();
    let ask = |asked: &str| lumeos_apps::question(window, ops, asked, "", &before);
    let nobody = |kind| (kind, Asks { does: Does::InApp(InApp::Confirm), what: window.title.clone(), keys: None, text: None });
    Ok(match lumeos_apps::verdict(window, ops, "", "", &before) {
        None => None,
        Some(Verdict::Free) => Some(None),
        Some(Verdict::Ask(kind)) => Some(Some(ask("").map_or_else(|| nobody(kind), |asks| (kind, asks)))),
        Some(Verdict::Never(why)) if why == OWN_LOCK => return Err(why.into()),
        // Turned down because nobody asked for it, as far as those rules know. Here the user is asked.
        Some(Verdict::Never(_)) => Some(Some(ask(asked).map_or_else(|| nobody(Kind::Other), |asks| (Kind::Other, asks)))),
    })
}

/// What has to be asked about `vai`, as the screen is now.
async fn weigh(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, cena: Option<Arc<Scene>>, never: bool) -> Result<Option<Subject>, String> {
    let commands = if never { commands_without_a_window(vai, &shared.lock().await.wm_state) } else { None };
    if let Some(why) = commands {
        return Err(why.into());
    }
    match vai {
        Vai::Brilho => Ok(None),
        Vai::Cena { janela } => if is_on_the_board(shared, janela).await { Ok(None) } else { Err(NO_BOARD.into()) },
        Vai::Janela(WmAction::CloseWindow { id }) => {
            refresh_windows(shared).await;
            confirm::closing_always(&*shared.lock().await, id)
        }
        Vai::Janela(_) => Ok(None),
        Vai::Mata { janelas } => {
            let titles: Vec<&str> = janelas.iter().map(|w| if w.title.trim().is_empty() { w.app_id.as_str() } else { w.title.as_str() }).collect();
            let Some(first) = janelas.first() else { return Ok(None) };
            let asks = Asks { does: Does::InApp(InApp::Kill), what: titles.join("; "), keys: None, text: None };
            // It is about programs and not about what is in a window, so none has to be in front.
            Ok(Some(Subject { role: "window".into(), ..Subject::of_app(Kind::Close, first, asks, &[]) }))
        }
        Vai::Programa { bin, args } => Ok(is_a_command(bin, args).then(|| Subject::of_program(args.last().map_or(*bin, String::as_str), bin, &std::iter::once(bin.to_string()).chain(args.iter().cloned()).collect::<Vec<_>>()))),
        Vai::Texto { tudo, janela, .. } => {
            let seen = Seen::of(shared, janela, cena).await.kept_out(never);
            let hands = shared.lock().await.confirm.hands(janela);
            if seen.may_type().await? {
                return seen.in_a_doubt(Some(tudo), (None, None), &[DiveInputOp::TypeText { text: tudo.to_string() }]).await;
            }
            let focus = seen.focus().await;
            let asks = seen.text(tudo, &hands, focus).await?;
            if como_texto::sends_at_its_end(&shared.lock().await.wm_state, janela, tudo) && asks.as_ref().is_some_and(|asks| asks.kind == Kind::Send) {
                return Err(como_texto::FIRST_THE_TEXT.into());
            }
            Ok(asks)
        }
        Vai::Arrasto { pontos, janela, .. } => {
            let Some((from, to)) = pontos.first().zip(pontos.last()) else { return Ok(None) };
            let seen = Seen::of(shared, janela, cena).await.kept_out(never);
            seen.may_reach()?;
            let Some(name) = seen.drag(*from, *to).await else { return Ok(None) };
            // The points say where from and where to: another drag is another question.
            let ops: Vec<DiveInputOp> = pontos.iter().map(|&(x, y)| DiveInputOp::PointerMoveAbs { x, y }).collect();
            seen.own(InApp::DropOn, Kind::Other, (name, String::new(), None), &ops, None).await.map(Some)
        }
        Vai::Entrada { ops, presas, janela } => {
            let whole = &as_shortcuts(ops, presas)[..];
            let acts = acts_of(whole, presas.ponteiro);
            for turn in turns_with_a_key(ops, presas) {
                if let Some(asks) = weigh_a_turn(shared, (janela, cena.clone()), turn, ops, never).await? {
                    return if acts.is_empty() { Ok(Some(asks)) } else { Err(TOGETHER.into()) };
                }
            }
            // To move and to scroll are no acts, and there they are left out too. What goes up goes out always.
            if acts.is_empty() && (!never || ops.iter().all(lets_go)) {
                return Ok(None);
            }
            let seen = Seen::of(shared, janela, cena).await.kept_out(never);
            seen.may_reach()?;
            let in_doubt = acts.iter().any(|act| !matches!(act, Act::Press { .. })) && seen.may_type().await?;
            let mut hands = shared.lock().await.confirm.hands(janela);
            hands.opens = seen.opens_the_line();
            // A click does not depend on what has the keyboard.
            let mut focus = if acts.iter().any(|act| !matches!(act, Act::Press { .. })) { seen.focus().await } else { Focus::Unknown };
            let mut asks = None;
            for act in acts {
                let found = match &act {
                    Act::Press { at, button } => {
                        let found = seen.press(*at, *button, (ops, whole)).await?;
                        // Where the keyboard is after it nobody knows yet.
                        focus = Focus::Unknown;
                        found
                    }
                    Act::Keys(names) if in_doubt => seen.in_a_doubt(None, (Some(spoken(names)), hands.line.as_deref()), ops).await?,
                    Act::Text(text) if in_doubt => seen.in_a_doubt(Some(text), (None, None), ops).await?,
                    Act::Keys(names) => seen.keys(names, (ops, whole), &hands, focus).await?,
                    Act::Text(text) => seen.text(text, &hands, focus).await?,
                };
                if found.is_some() && asks.is_some() {
                    return Err(TOGETHER.into());
                }
                asks = asks.or(found);
                // What stands in the line for the next one of them.
                let next = hands.clone().after(&act);
                (hands.line, hands.replaces, hands.bar, hands.clicked) = (next.line, next.replaces, next.bar, next.clicked);
            }
            Ok(asks)
        }
    }
}

/// What is asked about a wheel that turns at `at` with `key` down, in the window `id`: over a drawing nobody knows what that does.
async fn weigh_a_turn(shared: &Arc<Mutex<SharedState>>, (id, cena): (&str, Option<Arc<Scene>>), (at, key): (Option<(f64, f64)>, &str), ops: &[DiveInputOp], never: bool) -> Result<Option<Subject>, String> {
    let seen = Seen::of(shared, id, cena).await.kept_out(never);
    seen.may_reach()?;
    let is_page = seen.is_of_the_web();
    if seen.window.as_ref().is_none_or(is_ours) || seen.says_nothing() && !is_page {
        return Ok(None);
    }
    let spot = match (&seen.scene, at) {
        (Some(scene), Some(at)) => seen.client.spot(scene, &seen.wm, at, seen.client.element_under(scene, &seen.wm, at).await.as_ref()).await,
        _ => Spot::Untold,
    };
    if seen.drawing(spot, is_page) != Some(false) {
        return Ok(None);
    }
    seen.own(InApp::PressBlind, Kind::Other, (seen.title(), String::new(), None), ops, Some(format!("{} e giro a roda do mouse", spoken(&[key])))).await.map(Some)
}

/// An app of LumeOS, by the file that runs: it draws no screen of another computer, and has rules of its own.
fn is_ours(w: &WmWindow) -> bool {
    app_of_lumeos(w).is_some() || lumeos_apps::is_one(w)
}

/// [`takes_commands`], of the window `id` as it was last told. It is looked at again once the windows were read anew.
fn of_commands(wm: &WmState, id: &str) -> Option<&'static str> {
    wm.windows.iter().find(|w| w.id == id).and_then(takes_commands)
}

/// Why `vai` gives the system a command by itself, or puts a terminal before the user, where they want the Dive out of that.
fn commands_without_a_window(vai: &Vai<'_>, wm: &WmState) -> Option<&'static str> {
    use WmAction as A;
    match vai {
        Vai::Entrada { ops, .. } if ops.iter().all(lets_go) => {}
        Vai::Entrada { janela, .. } | Vai::Arrasto { janela, .. } | Vai::Texto { janela, .. } => return of_commands(wm, janela),
        _ => {}
    }
    let is_one = |w: &WmWindow| hands_off(w).filter(|why| matches!(*why, TERMINALS_OFF | UNKNOWN_PROGRAM));
    match vai {
        // An app that commands agents may still come to the front: that says nothing to it.
        Vai::Janela(
            A::CloseWindow { id } | A::FocusWindow { id } | A::RestoreWindow { id } | A::MinimizeWindow { id } | A::ToggleFloat { id } | A::ToggleFullscreen { id }
            | A::MoveWindowToWorkspace { id, .. } | A::MoveWindowToOutput { id, .. },
        ) => wm.windows.iter().find(|w| w.id == *id).and_then(is_one),
        Vai::Mata { janelas } => janelas.iter().find_map(is_one),
        Vai::Programa { bin, args } => starts_a_command(bin, args).then_some(TERMINALS_OFF),
        _ => None,
    }
}

/// What opens an installed app by the name of its entry.
const LAUNCHERS: [&str; 5] = ["gtk-launch", "gio", "dex", "kioclient", "exo-open"];

/// Whether `arg` names a file that runs. The entry of an installed app, given to a launcher, only opens that app; one from anywhere else
/// may say any line.
fn runs_a_file(bin: &str, arg: &str) -> bool {
    let installed = |entry: &str| !entry.contains('/') || entry.strip_prefix("/usr/share/applications/").is_some_and(|name| !name.contains('/'));
    risk::runs(arg) && !(LAUNCHERS.contains(&bin) && arg.ends_with(".desktop") && installed(arg))
}

/// Whether to start `bin` with `args` opens a terminal or runs a line or a file.
fn starts_a_command(bin: &str, args: &[String]) -> bool {
    const RUNNERS: [&str; 22] = [
        "sh", "bash", "zsh", "fish", "dash", "ksh", "env", "sudo", "doas", "pkexec", "su", "run0", "setsid", "nohup", "systemd-run", "python", "python3", "perl", "ruby", "node", "ssh",
        "busybox",
    ];
    let last = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
    let name = last(bin);
    // What a launcher starts is in its arguments, by the name of its entry.
    let launches = LAUNCHERS.contains(&name.as_str());
    is_terminal(&name) || is_run_box(&name) || RUNNERS.contains(&name.as_str())
        || args.iter().any(|arg| runs_a_file(&name, arg) || (launches || arg.ends_with(".desktop")) && !arg.contains("://") && is_terminal(&last(arg)))
}

/// Whether to start `bin` with `args` does more than to open an app, an address or a document.
fn is_a_command(bin: &str, args: &[String]) -> bool {
    let name = bin.rsplit('/').next().unwrap_or(bin);
    let odd = |arg: &String| arg.starts_with('-') && arg.contains(':') || is_odd_address(arg);
    is_terminal(name) && !args.is_empty() || args.iter().any(|arg| odd(arg) || runs_a_file(name, arg))
}

/// What the Dive wrote in a window since the last line that ran there, and whether it selected all of it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Hands {
    window: String,
    /// `None`: keys went there that nobody can follow, so what stands in the line is not known.
    line: Option<String>,
    all: bool,
    /// Here Enter opens what is written, see [`Seen::opens_the_line`].
    opens: bool,
    /// There, what is written next takes the place of all that is in the field.
    replaces: bool,
    /// All that the Dive wrote since a key that begins another address in a browser, and how much of it was there at the last click.
    bar: String,
    clicked: usize,
    /// The launcher opened: nothing is written there.
    fresh: bool,
    /// The editor may be asking whether to save, in one of these.
    closing: Vec<Closing>,
}

impl Hands {
    /// Of the window `id`, where nothing went yet.
    pub(crate) fn new(id: &str) -> Self {
        Self { window: id.into(), line: Some(String::new()), ..Self::default() }
    }

    pub(crate) fn window(&self) -> &str {
        &self.window
    }

    /// While it is not known whether what makes `now` of it goes out: what asks for care in either of the two.
    fn or(mut self, now: &Self) -> Self {
        self.all |= now.all;
        self.replaces &= now.replaces;
        self.line = self.line.filter(|line| now.line.as_ref() == Some(line));
        self.closing.extend(now.closing.iter().filter(|closing| !self.closing.contains(closing)).cloned().collect::<Vec<_>>());
        self
    }

    /// What the Dive wrote in the field where Enter opens it. `None`: more or something else may stand there.
    fn before(&self) -> Option<&str> {
        if self.replaces { Some("") } else { self.line.as_deref() }
    }

    fn after(mut self, act: &Act) -> Self {
        self.all = false;
        let replaces = std::mem::take(&mut self.replaces);
        match act {
            Act::Press { .. } => self.clicked = self.bar.len(),
            Act::Text(text) => match text.rsplit_once(['\n', '\r', '\t']) {
                Some((_, last)) => (self.bar, self.clicked) = (last.into(), 0),
                None => self.bar.push_str(text),
            },
            Act::Keys(keys) => match (written_by(keys), &keys[..]) {
                (Some(sign), _) => self.bar.push(sign),
                (None, ["BackSpace"]) => {
                    self.bar.pop();
                    self.clicked = self.clicked.min(self.bar.len());
                }
                (None, ["Tab"]) => self.clicked = self.bar.len(),
                // Enter, Esc, ctrl+l and the like.
                _ => (self.bar, self.clicked) = (String::new(), 0),
            },
        }
        match act {
            Act::Press { .. } => self.line = None,
            Act::Text(text) => match text.rsplit_once(['\n', '\r']) {
                Some((_, last)) => self.line = Some(last.into()),
                None if replaces => self.line = Some(text.clone()),
                None => self.line.iter_mut().for_each(|line| line.push_str(text)),
            },
            Act::Keys(keys) => match keys[..] {
                ["Return" | "KP_Enter"] => self.line = Some(String::new()),
                ["BackSpace"] => self.line = self.line.and_then(|mut line| line.pop().map(|_| line)),
                [ctrl, "a"] if keys::is_ctrl(ctrl) => (self.all, self.line, self.replaces) = (true, None, self.opens),
                [key] if keys::is_super(key) => (self.fresh, self.line) = (true, None),
                [key, "space"] if keys::is_super(key) => (self.fresh, self.line) = (true, None),
                // Files opens a field for a name or a path, with what is in it selected.
                ["F2"] if self.opens && self.window != SCREEN => self.line = Some(String::new()),
                [ctrl, "l"] if self.opens && self.window != SCREEN && keys::is_ctrl(ctrl) => self.line = Some(String::new()),
                [a, b, "n"] if self.opens && self.window != SCREEN && [a, b].iter().any(|key| keys::is_ctrl(key)) && [a, b].iter().any(|key| keys::is_shift(key)) => self.line = Some(String::new()),
                [ctrl, "c"] if keys::is_ctrl(ctrl) => {}
                _ => self.line = None,
            },
        }
        self
    }
}

/// What the next question has to know once `vai` went out. It may still be turned down after this, by the lock or by lume-comp: until
/// [`foi`] is told that it went, only what asks for more care counts, and what asks for less does not.
pub(crate) async fn remembers(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Option<Hands> {
    let (whole, at, id) = match vai {
        Vai::Entrada { ops, presas, janela } => (as_shortcuts(ops, presas), presas.ponteiro, janela),
        Vai::Texto { tudo, janela, .. } => (vec![DiveInputOp::TypeText { text: (*tudo).into() }], None, janela),
        _ => return None,
    };
    let acts = acts_of(&whole, at);
    if acts.is_empty() {
        return None;
    }
    let (desk, front) = {
        let st = shared.lock().await;
        if st.asks_when() == When::Never {
            return None;
        }
        (st.confirm.clone(), st.wm_state.windows.iter().find(|w| w.id == *id).cloned())
    };
    let opens = *id == SCREEN || front.as_ref().is_some_and(lumeos_apps::is_files);
    let was = Hands { opens, fresh: false, ..desk.hands(id) };
    let mut now = acts.iter().fold(was.clone(), |hands, act| hands.after(act));
    if let Some(front) = front.filter(lumeos_apps::is_editor) {
        now.closing = Closing::after(&now.closing, &front, &whole).into_iter().collect();
    }
    desk.keeps(was.or(&now));
    Some(now)
}

/// All of the act that [`remembers`] gave `now` for went out.
pub(crate) async fn foi(shared: &Arc<Mutex<SharedState>>, now: Hands) {
    let desk = shared.lock().await.confirm.clone();
    let fresh = now.fresh;
    desk.keeps(now);
    if fresh {
        desk.keeps(Hands::new(SCREEN));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::confirm::tests::{cards, line};
    use crate::daemon::tests::{acting, fake_comp};
    use crate::porta;
    use lume_dive_core::config::DiveConfig;

    fn combo(keys: &[&str]) -> Vec<DiveInputOp> {
        vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }]
    }

    fn typed(text: &str) -> DiveInputOp {
        DiveInputOp::TypeText { text: text.into() }
    }

    fn held_acts(ops: &[DiveInputOp], held: &Presas) -> Vec<Act> {
        acts_of(&as_shortcuts(ops, held), held.ponteiro)
    }

    /// What `keys`, as a model writes them, ask for.
    fn weight(keys: &[&str], focus: Focus) -> Weight {
        let [Act::Keys(names)] = &held_acts(&combo(keys), &Presas::default())[..] else { panic!("{keys:?}") };
        weigh_keys(names, focus, false)
    }

    const FIELDS: [Focus; 3] = [Focus::Search, Focus::Line, Focus::Lines];
    const NO_FIELD: [Focus; 3] = [Focus::Control, Focus::Unknown, Focus::Mute];

    #[test]
    fn how_much_is_new_is_no_part_of_a_title() {
        for (title, wanted) in [
            ("(2) WhatsApp", "WhatsApp"),
            ("WhatsApp (3)", "WhatsApp"),
            ("(99+) Ana • Instagram", "Ana • Instagram"),
            ("Caixa de entrada (12) - ana@x.com - Gmail", "Caixa de entrada - ana@x.com - Gmail"),
            ("Ana (trabalho)", "Ana (trabalho)"),
            ("Sala 2", "Sala 2"),
            ("(3)", "(3)"),
        ] {
            assert_eq!(without_counts(title), wanted);
        }
    }

    #[test]
    fn enter_goes_only_where_it_looks_something_up() {
        for enter in ["enter", "Return", "kp_enter"] {
            assert_eq!(weight(&[enter], Focus::Search), Weight::Goes);
            for focus in [Focus::Line, Focus::Lines, Focus::Unknown, Focus::Mute] {
                assert_eq!(weight(&[enter], focus), Weight::Asks(Kind::Send), "{enter} {focus:?}");
            }
            assert_eq!(weight(&[enter], Focus::Control), Weight::Asks(Kind::Other), "it presses the button");
            for with in ["ctrl", "shift", "alt", "super"] {
                assert_ne!(weight(&[with, enter], Focus::Search), Weight::Goes, "{with}+{enter}");
            }
        }
    }

    /// Outside of a page a browser has more than its bars, and a page may have it ask for a word.
    #[test]
    fn only_the_bars_of_a_browser_take_enter_without_a_question() {
        let field = |name, role, one_line| Target { name, role, editable: true, one_line, ..Target::default() };
        let enter = |focus| weight(&["enter"], focus);
        // As it was: whatever is outside of the page.
        for name in ["Digite EXCLUIR para confirmar", "Nome de usuário", "Procurar: digite EXCLUIR", "Pasta", ""] {
            let target = field(name, "entry", true);
            assert!(!risk::is_bar_of_browser(&target), "{name}");
            assert_eq!((of_field(&target, Some(false)), enter(of_field(&target, Some(false)))), (Focus::Line, Weight::Asks(Kind::Send)), "{name}");
        }
        // The right name in a box is not enough.
        assert_eq!(of_field(&field("Address and search bar", "entry", true), Some(false)), Focus::Line);
        for name in [
            "Address and search bar", "Barra de endereço e de pesquisa", "Search with Google or enter address", "Search or enter address", "Pesquise com Google ou digite um endereço", "Pesquisar ou digitar endereço", "Find in page",
            "Localizar na página", "Find", "Localizar",
        ] {
            let target = field(name, "entry", false);
            assert!(risk::is_bar_of_browser(&target), "{name}");
            assert_eq!(enter(of_field(&target, Some(true))), Weight::Goes, "{name}");
            assert!(!risk::is_bar_of_browser(&Target { in_page: true, ..target }), "{name}, in a page");
        }
        assert_eq!(of_field(&field("Address and search bar", "password", true), Some(true)), Focus::Line);
        // Of a page, or of another program.
        assert_eq!(of_field(&field("Pesquisar", "entry", true), None), Focus::Search);
        assert_eq!(of_field(&field("Pesquise ou digite um comando", "entry", true), None), Focus::Line, "it may run it");
        // The one of Google is a text area that is a combo box too.
        for role in ["entry", "combo"] {
            assert_eq!(enter(of_field(&field("Pesquisar", role, false), None)), Weight::Goes, "{role}");
        }
        // What is for others to read, or runs, asks with many lines too.
        for name in ["Pesquise ou digite um comando", "Pesquisa de satisfação", "Procurar ou escrever uma mensagem", "Comentário: o que você procura", "Mensagem", ""] {
            assert_eq!(enter(of_field(&field(name, "entry", false), None)), Weight::Asks(Kind::Send), "{name}");
        }
        assert_eq!(of_field(&field("Nome", "entry", true), None), Focus::Line);
        assert_eq!(of_field(&field("Mensagem", "entry", false), None), Focus::Lines);
    }

    #[test]
    fn keys_that_erase_go_only_in_a_field() {
        for key in ["delete", "backspace"] {
            assert!(FIELDS.iter().all(|focus| weight(&[key], *focus) == Weight::Goes) && NO_FIELD.iter().all(|focus| weight(&[key], *focus) == Weight::Asks(Kind::Erase)), "{key}");
            assert_eq!(weight(&["shift", key], Focus::Unknown), Weight::Asks(Kind::Erase));
            // After Ctrl+A they take all of the text.
            let name = keys::canonical(key).unwrap();
            assert_eq!(weigh_keys(&[name], Focus::Lines, true), Weight::ChangesAll);
            assert_eq!(weigh_keys(&[name], Focus::Search, true), Weight::Goes, "what stands in a search is typed again");
        }
        assert_eq!(weigh_keys(&["Control_L", "x"], Focus::Lines, true), Weight::ChangesAll);
    }

    #[test]
    fn a_loose_letter_is_a_shortcut_unless_a_field_has_the_keyboard() {
        for key in ["e", "#", "7", "space", "period", "E"] {
            assert!(FIELDS.iter().all(|focus| weight(&[key], *focus) == Weight::Goes), "{key}");
            assert!(NO_FIELD.iter().all(|focus| weight(&[key], *focus) == Weight::Asks(Kind::Other)), "{key}");
        }
    }

    /// Whatever the user asked for: it is not even known here.
    #[test]
    fn enter_in_a_talk_is_asked_about_and_in_a_search_it_goes() {
        for (name, goes) in [
            ("Buscar ou começar conversa", true), ("Pesquisar", true), ("Pesquisar ou começar uma nova conversa", true), ("Search or start a new chat", true), ("Mensagem", false),
            ("Procurar ou escrever", false), ("Search or write a message", false), ("Escreva ou pesquise", false), ("Search or reply", false), ("Digite uma mensagem para Ana", false), ("Pesquisar… escreva uma mensagem", false), ("Escreva uma resposta", false), ("", false),
        ] {
            for one_line in [true, false] {
                let field = Target { name, role: "entry", editable: true, one_line, in_page: true, ..Target::default() };
                let focus = of_field(&field, None);
                let is = weigh_keys(&["Return"], focus, false);
                assert_eq!(is, if goes { Weight::Goes } else { Weight::Asks(Kind::Send) }, "{name:?} {one_line}");
                // The bar of the browser goes, whatever it is called.
                assert_eq!(weigh_keys(&["Return"], of_field(&Target { in_page: false, ..field }, Some(true)), false), Weight::Goes);
                assert_eq!(weigh_keys(&["Control_L", "Return"], focus, false), Weight::Asks(Kind::Send), "with Ctrl: {name:?} {one_line}");
            }
        }
    }

    #[test]
    fn what_only_looks_and_moves_goes_and_what_nobody_listed_is_asked() {
        let goes: [&[&str]; 14] = [&["esc"], &["tab"], &["shift", "tab"], &["down"], &["pgdn"], &["home"], &["ctrl", "f"], &["ctrl", "t"], &["ctrl", "c"], &["ctrl", "a"], &["ctrl", "s"], &["alt", "left"], &["f5"], &["ctrl", "z"]];
        for keys in goes {
            assert!(FIELDS.iter().chain(&NO_FIELD).all(|focus| weight(keys, *focus) == Weight::Goes), "{keys:?}");
        }
        let asks: [&[&str]; 12] = [&["ctrl", "d"], &["ctrl", "shift", "delete"], &["super"], &["super", "l"], &["super", "q"], &["alt", "e"], &["f1"], &["f8"], &["menu"], &["ctrl", "alt", "delete"], &["ctrl", "e"], &["hocuspocus"]];
        for keys in asks {
            assert!(NO_FIELD.iter().all(|focus| matches!(weight(keys, *focus), Weight::Asks(_))), "{keys:?}");
        }
        for keys in [&["ctrl", "w"][..], &["ctrl", "q"], &["alt", "f4"]] {
            assert_eq!(weight(keys, Focus::Line), Weight::Asks(Kind::Close), "{keys:?}");
        }
    }

    #[test]
    fn only_a_terminal_and_what_commands_one_run_what_is_written() {
        let of = |app_id: &str| runs_commands(&WmWindow { app_id: app_id.into(), ..WmWindow::default() });
        assert!(of("foot") && of("org.gnome.Console") && of("asterly-pyxis"));
        // Nobody knows what these are, and that makes them no terminals.
        assert!(!of("firefox") && !of("com.exemplo.Notas") && !of(""));
        assert_eq!((spoken(&["Control_L", "Return"]), spoken(&["Super_L", "q"]), spoken(&["Delete"])), ("Ctrl+Enter".into(), "Super+Q".into(), "Delete".into()));
    }

    #[test]
    fn what_is_held_counts() {
        let held = Presas { teclas: vec!["Control_L".into()], ponteiro: Some((5.0, 6.0)), ..Presas::default() };
        assert_eq!(held_acts(&combo(&["enter"]), &held), [Act::Keys(vec!["Control_L", "Return"])]);
        assert_eq!(held_acts(&[typed("dw")], &held), [Act::Keys(vec!["Control_L", "d"]), Act::Keys(vec!["Control_L", "w"])]);
        let click = DiveInputOp::PointerClick { x: None, y: None, button: DiveMouseButton::Left, count: 1 };
        assert_eq!(held_acts(&[click], &held), [Act::Press { at: Some((5.0, 6.0)), button: DiveMouseButton::Left }], "where the pointer was left");
        let key = |keysym: &str, pressed| DiveInputOp::KeySym { keysym: keysym.into(), pressed };
        assert_eq!(held_acts(&[key("shift", true), key("enter", true), key("enter", false), key("shift", false)], &Presas::default()), [Act::Keys(vec!["Shift_L", "Return"])]);
        let nothing = [key("ctrl", false), DiveInputOp::PointerButton { button: DiveMouseButton::Left, pressed: false }, DiveInputOp::PointerMoveAbs { x: 1.0, y: 1.0 }, DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }];
        assert_eq!(held_acts(&nothing, &held), [], "to let go is never asked about");
    }

    #[test]
    fn the_line_of_a_terminal_is_followed_and_lost_with_what_nobody_can_follow() {
        let after = |acts: &[Act]| acts.iter().fold(Hands::new("t"), |hands, act| hands.after(act));
        let text = |text: &str| Act::Text(text.into());
        assert_eq!(after(&[text("rm -r"), text(" fotos")]).line.as_deref(), Some("rm -r fotos"));
        assert_eq!(after(&[text("ls\nrm x")]).line.as_deref(), Some("rm x"));
        assert_eq!(after(&[text("ls"), Act::Keys(vec!["Return"])]).line.as_deref(), Some(""));
        assert_eq!(after(&[text("lss"), Act::Keys(vec!["BackSpace"])]).line.as_deref(), Some("ls"));
        // Out of the history, or completed by the shell.
        for keys in [vec!["Up"], vec!["Tab"], vec!["Control_L", "v"], vec!["Left"]] {
            assert_eq!(after(&[text("ls"), Act::Keys(keys.clone())]).line, None, "{keys:?}");
        }
        assert_eq!(after(&[text("ls"), Act::Press { at: None, button: DiveMouseButton::Middle }]).line, None);
        let all = after(&[Act::Keys(vec!["Control_L", "a"])]);
        assert!(all.all && !all.after(&text("a")).all);
    }

    #[test]
    fn a_terminal_takes_a_line_and_asks_before_it_runs() {
        for keys in [&["up"][..], &["backspace"], &["tab"], &["shift", "left"]] {
            assert!(is_quiet_in_a_terminal(&keys::combo(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>()).unwrap()), "{keys:?}");
        }
        for keys in [&["Return"][..], &["Control_L", "c"], &["Control_L", "d"], &["y"], &["Control_L", "Shift_L", "v"], &["Shift_L", "Insert"], &["F10"], &["space"], &[]] {
            assert!(!is_quiet_in_a_terminal(keys), "{keys:?}");
        }
    }

    /// The order of the user is no yes, neither is a name that says little.
    #[test]
    fn an_order_does_not_take_the_question_away() {
        let judged = |name: &str, asked: &str, near: &[&str], dialog: bool| {
            let target = Target { name, role: "button", in_page: true, ..Target::default() };
            risk::always(Press::Click, Some(&target), &Around { app_id: "firefox", title: "Loja", asked, near, dialog, twins: 1, ..Around::default() })
        };
        for (name, asked) in [
            ("Excluir", "exclui o arquivo"), ("Delete", "delete it"), ("Enviar", "envia a mensagem"), ("Publicar", "publica o texto"), ("Comprar agora", "compra o livro"),
            ("Pagar", "paga a conta"), ("Descartar", "fecha sem salvar"), ("Seguir", "segue a Ana"), ("Curtir", "curte a foto"), ("Convidar", "convida o Beto"), ("Follow", "follow her"),
            ("Desligar", "desliga o computador"), ("Reiniciar", "reinicia"), ("Criar conta", "cria uma conta"), ("Permitir", "permite"), ("Substituir", "substitui o arquivo"),
        ] {
            for asked in [asked, ""] {
                assert!(matches!(judged(name, asked, &[], false), Verdict::Ask(_)), "{name}, asked {asked:?}");
            }
        }
        assert!(matches!(judged("OK", "exclui o pedido", &["Excluir o pedido 12? Isso não pode ser desfeito."], true), Verdict::Ask(_)));
        for name in ["Adicionar ao carrinho", "Baixar", "Próxima página", "Curtidas", "Seguindo 120", "Seguir para o carrinho", "Menu", "Voltar", "Tocar"] {
            assert_eq!(judged(name, "faz o que pedi", &[], false), Verdict::Free, "{name}");
        }
    }

    #[test]
    fn a_button_without_words_is_nameless() {
        let named = |name, role| Target { name, role, ..Target::default() };
        assert!(is_nameless(&named("", "button"), &[]) && is_nameless(&named("\u{f1f8}", "button"), &[" "]));
        assert!(!is_nameless(&named("", "button"), &["Fechar"]) && !is_nameless(&named("+", "button"), &[]));
        assert!(takes_what_is_dropped("Lixeira") && takes_what_is_dropped("Trash") && !takes_what_is_dropped("Fotos de 2025"));
    }

    #[test]
    fn what_starts_more_than_an_app_or_a_page_is_a_command() {
        let is = |bin: &str, args: &[&str]| is_a_command(bin, &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
        for (bin, args) in [("firefox", &["https://exemplo.com/a?b=c"][..]), ("lume-calc", &[]), ("/usr/bin/foot", &[]), ("lume-edit", &["/home/ana/lista.txt"])] {
            assert!(!is(bin, args), "{bin} {args:?}");
        }
        for (bin, args) in [("foot", &["-e", "rm"][..]), ("xdg-open", &["mailto:ana@exemplo.com"]), ("xdg-open", &["file:///home/ana/a.html"]), ("xdg-open", &[" JavaScript:x"]), ("xdg-open", &["vscode://x"]), ("xdg-open", &["steam://run/1"]), ("gio", &["launch", "/home/ana/jogo.appimage"])] {
            assert!(is(bin, args), "{bin} {args:?}");
        }
    }

    fn terminal() -> WmWindow {
        WmWindow { id: "1".into(), app_id: "foot".into(), title: "ana@casa".into(), focused: true, width: 800, height: 600, ..WmWindow::default() }
    }

    /// The question about `vai`, as the user reads it.
    pub(crate) async fn asked_about(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<Option<String>, String> {
        let never = shared.lock().await.config.asks == When::AlwaysNeverTerminal;
        weigh(shared, vai, None, never).await.map(|asks| asks.map(|asks| line(&asks)))
    }

    /// What has the keyboard in the window `id`, read from its app.
    pub(crate) async fn focus_in(shared: &Arc<Mutex<SharedState>>, id: &str) -> String {
        format!("{:?}", Seen::of(shared, id, None).await.focus().await)
    }

    async fn room(name: &str, asks: When) -> Arc<Mutex<SharedState>> {
        let (sock, _seen) = fake_comp(&format!("pergunta-{name}"), "ok");
        let shared = acting(&sock);
        let mut st = shared.lock().await;
        st.config.asks = asks;
        st.wm_state = WmState { windows: vec![terminal()], focused_window: Some("1".into()), ..WmState::default() };
        drop(st);
        shared
    }

    /// Of what was read, without a compositor to read it from.
    async fn seen(shared: &Arc<Mutex<SharedState>>, window: Option<WmWindow>, runs: bool) -> Seen {
        let st = shared.lock().await;
        Seen { client: st.scene_client.clone(), wm: st.wm_state.clone(), window, scene: None, runs, never: false, asked: String::new() }
    }

    #[tokio::test]
    async fn the_question_of_a_terminal_shows_what_the_dive_wrote() {
        let shared = room("terminal", When::Always).await;
        let there = seen(&shared, Some(terminal()), true).await;
        let enter = combo(&["enter"]);
        let hands = |line: Option<&str>| Hands { window: "1".into(), line: line.map(Into::into), ..Hands::default() };
        let tries = async |there: &Seen, line| there.keys(&["Return"], (&enter, &enter), &hands(line), Focus::Unknown).await;
        let asked = async |there: &Seen, line| tries(there, line).await.unwrap();
        let known = asked(&there, Some("rm -r fotos")).await.unwrap();
        assert_eq!(line(&known), "Aperto Enter em «ana@casa»? Ali o que está escrito pode rodar como comando. Eu escrevi: «rm -r fotos». Confira na tela.");
        for unseen in [None, Some(""), Some(" ")] {
            assert_eq!(tries(&there, unseen).await.err().as_deref(), Some(LINE_UNSEEN), "{unseen:?}");
        }
        // To stop what runs needs no line.
        let stops = there.keys(&["Control_L", "c"], (&enter, &enter), &hands(None), Focus::Unknown).await.unwrap().unwrap();
        assert!(line(&stops).contains("Aperto Ctrl+C em «ana@casa»?") && line(&stops).contains("Não sei o que está na linha"), "{}", line(&stops));
        // The yes for one line is none for another.
        assert!(!crate::confirm::tests::still_stands(&known, &asked(&there, Some("rm -r /")).await.unwrap()) && crate::confirm::tests::still_stands(&known, &known.clone()));
        // The end of a long one is where it may do its harm.
        let long = format!("echo {}; rm -r fotos", "a".repeat(400));
        assert_eq!(tries(&there, Some(&long)).await.err().as_deref(), Some(lumeos_apps::TOO_LONG));
        assert_eq!(there.text(&format!("{long}\n"), &hands(Some("")), Focus::Unknown).await.err().as_deref(), Some(lumeos_apps::TOO_LONG));
        assert!(there.text("rm -r fotos", &hands(Some("")), Focus::Unknown).await.unwrap().is_none(), "a line that does not run yet");
        for text in ["ls\n", "y", "a\tb"] {
            assert!(there.text(text, &hands(Some("")), Focus::Unknown).await.unwrap().is_some(), "{text:?}");
        }
    }

    /// What sends in a page is a click, which the user is asked about. A search goes on with Enter, and a program that is no browser as well.
    #[tokio::test]
    async fn no_enter_that_may_send_goes_to_a_page() {
        let shared = room("no-enter", When::Always).await;
        let window = |app: &str| WmWindow { id: "2".into(), app_id: app.into(), title: "Ana".into(), ..WmWindow::default() };
        let (page, app) = (seen(&shared, Some(window("firefox")), false).await, seen(&shared, Some(window("org.gnome.Fractal")), false).await);
        let hands = Hands::new("2");
        let enter = combo(&["enter"]);
        let stays_out = async |there: &Seen, focus, keys: &[&str]| there.keys(keys, (&enter, &enter), &hands, focus).await.is_err_and(|why| why == como_texto::ENTER_STAYS_OUT);
        como_texto::tests::IS_ON.set(true);
        for keys in [&["Return"][..], &["KP_Enter"], &["Control_L", "Return"], &["Shift_L", "Return"]] {
            for (focus, stays) in [(Focus::Line, true), (Focus::Lines, true), (Focus::Unknown, true), (Focus::Mute, true), (Focus::Control, false), (Focus::Drawing, false), (Focus::Search, false)] {
                assert_eq!(stays_out(&page, focus, keys).await, stays, "{keys:?} {focus:?}");
                assert!(!stays_out(&app, focus, keys).await, "{keys:?} {focus:?} in an app");
            }
        }
        assert!(!stays_out(&page, Focus::Lines, &["Tab"]).await);
        for (text, focus, stays) in [("oi\n", Focus::Lines, true), ("oi", Focus::Lines, false), ("padaria\n", Focus::Search, false)] {
            assert_eq!(page.text(text, &hands, focus).await.is_err_and(|why| why == como_texto::ENTER_STAYS_OUT), stays, "{text:?} {focus:?}");
            assert!(app.text(text, &hands, focus).await.is_ok(), "{text:?} {focus:?} in an app");
        }
        como_texto::tests::IS_ON.set(false);
        assert!(!stays_out(&page, Focus::Line, &["Return"]).await, "where texts go on keys it is asked about");
    }

    #[tokio::test]
    async fn a_text_is_asked_about_where_a_line_sends_or_a_letter_is_a_shortcut() {
        let shared = room("text", When::Always).await;
        let page = WmWindow { id: "2".into(), app_id: "firefox".into(), title: "Correio".into(), ..WmWindow::default() };
        let there = seen(&shared, Some(page), false).await;
        let fresh = Hands::new("2");
        let asked = async |text: &str, hands: &Hands, focus| there.text(text, hands, focus).await.unwrap().map(|asks| line(&asks));
        assert_eq!(asked("Bom dia, Ana", &fresh, Focus::Lines).await, None);
        assert_eq!(asked("Bom dia\n\nAté logo", &fresh, Focus::Lines).await.unwrap(), "Escrevo 2 linhas em «Correio»? Ali a quebra de linha pode enviar. O texto: «Bom dia Até logo».");
        assert!(asked("abc", &fresh, Focus::Unknown).await.unwrap().contains("atalho"));
        assert!(asked("abc", &fresh, Focus::Control).await.is_some());
        assert!(asked("abc", &fresh, Focus::Mute).await.unwrap().contains("atalho"), "an app that never tells");
        assert!(asked("e", &fresh, Focus::Mute).await.is_some());
        como_texto::tests::IS_ON.set(true);
        assert_eq!(asked("Bom dia\n\nAté logo", &fresh, Focus::Lines).await, None, "there a line break sends nothing");
        assert!(asked("Bom dia\n\nAté logo", &fresh, Focus::Line).await.unwrap().contains("pode enviar"));
        como_texto::tests::IS_ON.set(false);
        let all = Hands { all: true, ..fresh };
        assert!(asked("novo", &all, Focus::Lines).await.unwrap().contains("apague ou troque o texto todo"));
        assert_eq!(asked("receita", &all, Focus::Search).await, None);
    }

    /// What no yes lets out, with the questions on and off.
    #[tokio::test]
    async fn some_things_are_turned_down_and_not_asked_about() {
        for asks in [When::Always, When::Never] {
            let shared = room(&format!("down-{asks:?}"), asks).await;
            let own = WmWindow { id: "9".into(), app_id: "org.lumeos.Dive".into(), title: "Lume Dive".into(), ..WmWindow::default() };
            let file = WmWindow { id: "8".into(), app_id: "org.lumeos.Edit".into(), title: "dive.json".into(), ..WmWindow::default() };
            shared.lock().await.wm_state.windows.extend([own, file]);
            let (free, enter) = (Presas::default(), combo(&["enter"]));
            for janela in ["9", "8"] {
                assert_eq!(antes(&shared, &Vai::Entrada { ops: &enter, presas: &free, janela }, None).await.unwrap_err(), OWN_LOCK, "{asks:?} {janela}");
                let up = [DiveInputOp::KeySym { keysym: "ctrl".into(), pressed: false }];
                assert_eq!(antes(&shared, &Vai::Entrada { ops: &up, presas: &free, janela }, None).await, Ok(Resposta::Livre), "to let go goes always");
            }
            assert_eq!(antes(&shared, &Vai::Texto { tudo: "~/.config/lumeos/dive.json", presas: &free, janela: "1" }, None).await.unwrap_err(), OWN_LOCK);
            assert_eq!(antes(&shared, &Vai::Texto { tudo: "a\u{1b}b", presas: &free, janela: "1" }, None).await.unwrap_err(), HAS_CONTROLS);
            assert_eq!(antes(&shared, &Vai::Janela(&WmAction::Exec { cmd: "ls".into() }), None).await.unwrap_err(), NOT_KNOWN);
        }
    }

    #[tokio::test]
    async fn nothing_is_asked_with_a_key_held() {
        let shared = room("held", When::Always).await;
        let mut cards = cards(&*shared.lock().await);
        let held = Presas { teclas: vec!["Control_L".into()], ..Presas::default() };
        let key = combo(&["d"]);
        assert_eq!(antes(&shared, &Vai::Entrada { ops: &key, presas: &held, janela: SCREEN }, None).await.unwrap_err(), HELD);
        assert!(cards.none_came());
        // What needs no question goes out all the same.
        let moves = [DiveInputOp::PointerMoveAbs { x: 1.0, y: 1.0 }];
        assert_eq!(antes(&shared, &Vai::Entrada { ops: &moves, presas: &held, janela: SCREEN }, None).await, Ok(Resposta::Livre));
    }

    /// Every shortcut asks for the same thing done at once, with `held` down since before, and with it down and up in the same step: in the
    /// apps of LumeOS, whose rules are their own, and in any other.
    async fn asks_the_same_held(held: &str) {
        let shared = room(&format!("same-{held}"), When::Always).await;
        let window = |id: &str, app_id: &str, title: &str| WmWindow { id: id.into(), app_id: app_id.into(), title: title.into(), ..WmWindow::default() };
        shared.lock().await.wm_state.windows.extend([window("e", "test:lume-edit", "lista.txt"), window("f", "test:lume-files", "Documentos"), window("v", "test:lume-viewer", "praia.jpg"), window("o", "firefox", "Loja")]);
        let free = Presas::default();
        let down = Presas { teclas: vec![held.into()], ..Presas::default() };
        let asked = async |ops: &[DiveInputOp], presas: &Presas, janela: &str| weigh(&shared, &Vai::Entrada { ops, presas, janela }, None, false).await.map(|asks| asks.map(|asks| line(&asks)));
        let key = |keysym: &str, pressed| DiveInputOp::KeySym { keysym: keysym.into(), pressed };
        for janela in ["e", "f", "v", "o"] {
            for name in ["s", "x", "v", "c", "a", "w", "q", "z", "o", "delete", "backspace", "enter", "space", "left", "tab", "f4", "hocuspocus"] {
                let at_once = asked(&combo(&[held, name]), &free, janela).await;
                assert_eq!(asked(&combo(&[name]), &down, janela).await, at_once, "{janela}: {held} held, then {name}");
                assert_eq!(asked(&[key(name, true), key(name, false)], &down, janela).await, at_once, "{janela}: {held} held, then {name} down and up");
                let step = [key(held, true), key(name, true), key(name, false), key(held, false)];
                assert_eq!(asked(&step, &free, janela).await, at_once, "{janela}: {held} and {name} in one step");
            }
            let click = [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Left, count: 1 }];
            assert_eq!(asked(&click, &down, janela).await, asked(&click, &free, janela).await, "{janela}: a click with {held} held");
        }
    }

    #[tokio::test]
    async fn a_shortcut_asks_the_same_with_ctrl_held() {
        asks_the_same_held("ctrl").await;
    }

    #[tokio::test]
    async fn a_shortcut_asks_the_same_with_shift_held() {
        asks_the_same_held("shift").await;
    }

    #[tokio::test]
    async fn a_shortcut_asks_the_same_with_alt_held() {
        asks_the_same_held("alt").await;
    }

    #[tokio::test]
    async fn a_shortcut_asks_the_same_with_super_held() {
        asks_the_same_held("super").await;
    }

    /// What asks as a shortcut is turned down with the key held, and what only selects or copies goes.
    #[tokio::test]
    async fn a_held_key_saves_and_pastes_nothing_in_the_apps_of_lumeos() {
        let shared = room("held-lumeos", When::Always).await;
        let mut cards = cards(&*shared.lock().await);
        let window = |id: &str, app_id: &str, title: &str| WmWindow { id: id.into(), app_id: app_id.into(), title: title.into(), ..WmWindow::default() };
        shared.lock().await.wm_state.windows.extend([window("e", "test:lume-edit", "lista.txt"), window("f", "test:lume-files", "Documentos")]);
        let answer = async |held: &str, name: &str, janela: &str| {
            let presas = Presas { teclas: vec![held.into()], ..Presas::default() };
            antes(&shared, &Vai::Entrada { ops: &combo(&[name]), presas: &presas, janela }, None).await
        };
        for (janela, name) in [("e", "s"), ("e", "v"), ("f", "v"), ("f", "x")] {
            assert_eq!(answer("ctrl", name, janela).await.unwrap_err(), HELD, "{janela} ctrl {name}");
        }
        for (held, name) in [("ctrl", "c"), ("shift", "left"), ("shift", "right")] {
            assert_eq!(answer(held, name, "e").await, Ok(Resposta::Livre), "{held} {name}");
        }
        assert!(cards.none_came());
    }

    /// The box of the editor that asks whether to save has buttons that nobody sees, and one of them throws the text away.
    #[tokio::test]
    async fn enter_and_space_may_press_a_button_of_the_editor_that_asks_whether_to_save() {
        const TITLE: &str = "\u{2022} lista.txt";
        const ASKS: &str = "Clico no editor";
        let shared = room("editor-closes", When::Always).await;
        let set = async |title: &str| {
            let window = |id: &str, app_id: &str, title: &str| WmWindow { id: id.into(), app_id: app_id.into(), title: title.into(), ..WmWindow::default() };
            shared.lock().await.wm_state.windows = vec![window("e", "test:lume-edit", title), window("o", "firefox", "Loja")];
        };
        let free = Presas::default();
        let went = async |vai: Vai<'_>| {
            if let Some(now) = remembers(&shared, &vai).await {
                foi(&shared, now).await;
            }
        };
        let does = async |ops: &[DiveInputOp], janela: &str| went(Vai::Entrada { ops, presas: &free, janela }).await;
        let writes = async |tudo: &str| went(Vai::Texto { tudo, presas: &free, janela: "e" }).await;
        let asked = async |ops: &[DiveInputOp]| weigh(&shared, &Vai::Entrada { ops, presas: &free, janela: "e" }, None, false).await.unwrap().is_some_and(|asks| line(&asks).contains(ASKS));
        let asked_of = async |tudo: &str| weigh(&shared, &Vai::Texto { tudo, presas: &free, janela: "e" }, None, false).await.unwrap().is_some_and(|asks| line(&asks).contains(ASKS));
        let (close, tab, esc) = (combo(&["ctrl", "w"]), combo(&["tab"]), combo(&["esc"]));
        let click = [DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Left, count: 1 }];
        let presses = [combo(&["enter"]), combo(&["kp_enter"]), combo(&["space"]), combo(&["shift", "enter"])];
        let forgets = async || {
            set(TITLE).await;
            does(&esc, "e").await;
        };
        let all_ask = async |name: &str, wanted: bool| {
            for ops in &presses {
                assert_eq!(asked(ops).await, wanted, "{name}: {ops:?}");
            }
        };
        forgets().await;
        all_ask("a text and no box", false).await;
        assert!(!asked_of("um\ndois").await);
        does(&close, "e").await;
        all_ask("the box is there", true).await;
        assert!(asked_of("um dois").await && asked_of("um\n").await && !asked_of("um").await);
        // The text gets the letters under the box, and a visit to another window closes nothing.
        writes("um").await;
        does(&click, "o").await;
        does(&tab, "e").await;
        all_ask("still there", true).await;
        does(&esc, "e").await;
        all_ask("Escape closed it", false).await;
        does(&close, "e").await;
        set("\u{2022} outro.txt").await;
        all_ask("another text is in front", false).await;
        // What a click pressed nobody saw: a text says that the keyboard is in the document, unless a Tab came before it.
        forgets().await;
        does(&click, "e").await;
        all_ask("after a click", true).await;
        writes("oi").await;
        all_ask("a click in the text, and a text", false).await;
        does(&click, "e").await;
        does(&tab, "e").await;
        writes("oi").await;
        all_ask("a Tab after the click", true).await;
        forgets().await;
        does(&click, "e").await;
        assert!(asked_of("a\tb").await && !asked_of("a b").await);
        // One that is saved closes without a word.
        set("lista.txt").await;
        does(&close, "e").await;
        all_ask("nothing to save", false).await;
    }

    /// One page of Settings keeps the commands of the shortcuts, and all of them can be reached with Tab and Enter.
    #[tokio::test]
    async fn settings_asks_before_each_text_and_each_enter() {
        const COMMAND: &str = "\"/usr/bin/poweroff\"";
        // With a program behind it, or nobody could tell which one it is and nothing would go there.
        let runs = Runs::new();
        let window = |app_id: &str| WmWindow { id: "s".into(), app_id: app_id.into(), title: "Settings".into(), focused: true, pid: runs.0.id(), ..WmWindow::default() };
        let shows = async |name: &str, app_id: &str, when| {
            let shared = room(&format!("settings-{name}"), when).await;
            shared.lock().await.wm_state = WmState { windows: vec![window(app_id)], focused_window: Some("s".into()), ..WmState::default() };
            shared
        };
        let free = Presas::default();
        let held = Presas { teclas: vec!["Shift_L".into()], ..Presas::default() };
        let keys = [combo(&["tab"]), combo(&["enter"]), combo(&["kp_enter"]), combo(&["shift", "enter"]), combo(&["down"]), combo(&["escape"])];
        let key = |n: usize| Vai::Entrada { ops: &keys[n], presas: &free, janela: "s" };
        let text = || Vai::Texto { tudo: COMMAND, presas: &free, janela: "s" };
        // What goes out, and what the user reads before it.
        let steps = [(text(), Some(COMMAND)), (key(0), None), (key(1), Some("Enter")), (key(4), None), (key(2), Some("Enter")), (key(3), Some("Enter")), (key(5), None)];
        for (n, app_id) in ["test:lume-settings", "org.lumeos.Settings"].into_iter().enumerate() {
            for (when, go) in [(When::AlwaysNeverTerminal, true), (When::Always, true), (When::Always, false)] {
                for (step, (vai, reads)) in steps.iter().enumerate() {
                    let name = format!("{n}-{when:?}-{go}-{step}");
                    let shared = shows(&name, app_id, when).await;
                    let mut cards = cards(&*shared.lock().await);
                    let answers = async {
                        let Some(reads) = reads else { return };
                        let (question, answer) = tokio::time::timeout(Duration::from_secs(5), cards.recv()).await.unwrap_or_else(|_| panic!("{name}: a question")).unwrap();
                        let said = question.line();
                        assert!(said.contains(&reads.replace('"', "″")), "{name}: {said}");
                        tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                        answer.send(go).unwrap();
                    };
                    let (went, ()) = tokio::join!(porta::passes(&shared, vai), answers);
                    assert_eq!(went.is_ok(), go || reads.is_none(), "{name}: {:?}", went.err());
                    assert!(cards.none_came(), "{name}: one question");
                }
            }
        }
        // One with a space does not even get that far.
        let shared = shows("space", "test:lume-settings", When::Always).await;
        let mut none = cards(&*shared.lock().await);
        assert!(porta::passes(&shared, &Vai::Texto { tudo: "rm -r fotos", presas: &free, janela: "s" }).await.is_err_and(|why| why.contains("a space may press a button")) && none.none_came());
        let shared = shows("others", "test:lume-settings", When::Always).await;
        let turned_down = async |vai: Vai<'_>| weigh(&shared, &vai, None, false).await.err();
        let long = "a".repeat(TEXT_MAX + 1);
        assert_eq!(turned_down(Vai::Texto { tudo: &long, presas: &free, janela: "s" }).await.as_deref(), Some(lumeos_apps::TOO_LONG));
        // What is pasted nobody can show.
        let middle = vec![DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Middle, count: 1 }];
        for ops in [combo(&["ctrl", "v"]), combo(&["shift", "insert"]), middle] {
            assert_eq!(turned_down(Vai::Entrada { ops: &ops, presas: &free, janela: "s" }).await.as_deref(), Some(PASTE_UNSEEN), "{ops:?}");
        }
        // With a key held nobody can answer, and then it does not go.
        assert!(antes(&shared, &Vai::Entrada { ops: &keys[1], presas: &held, janela: "s" }, None).await.is_err());
        // The calculator adds up as ever. As long as it tells nothing of itself its letters are asked about, as in any other app.
        let shared = shows("calc", "test:lume-calc", When::Always).await;
        assert!(weigh(&shared, &Vai::Texto { tudo: "12+30", presas: &free, janela: "s" }, None, false).await.unwrap().is_some());
        for vai in [key(1), key(2)] {
            assert_eq!(antes(&shared, &vai, None).await, Ok(Resposta::Livre));
        }
    }

    /// What goes in one window, act after act as if each of them had gone out: the line of the question, or why it is turned down.
    async fn one_after_another(shared: &Arc<Mutex<SharedState>>, acts: &[(&str, DiveInputOp)]) -> Vec<Result<Option<String>, String>> {
        let free = Presas::default();
        let mut said = Vec::new();
        for (janela, op) in acts {
            let ops = std::slice::from_ref(op);
            let vai = match op {
                DiveInputOp::TypeText { text } => Vai::Texto { tudo: text, presas: &free, janela },
                _ => Vai::Entrada { ops, presas: &free, janela },
            };
            let asks = weigh(shared, &vai, None, false).await.map(|asks| asks.map(|asks| line(&asks)));
            let went = asks.is_ok();
            said.push(asks);
            if went && let Some(now) = remembers(shared, &vai).await {
                foi(shared, now).await;
            }
        }
        said
    }

    fn key(keys: &[&str]) -> DiveInputOp {
        combo(keys).remove(0)
    }

    fn asks_of(said: &Result<Option<String>, String>) -> &str {
        said.as_ref().expect("a question").as_deref().expect("a question")
    }

    /// The launcher is no window, and Enter there opens what is written. The user reads all of it, or it does not go.
    #[tokio::test]
    async fn enter_in_the_launcher_shows_all_that_the_dive_wrote_there() {
        const SHOWS: &str = "Aperto Enter em «lançador ou barra»? Ali o que está escrito pode rodar como comando. Eu escrevi: «firefox». Confira na tela.";
        let (enter, click) = (key(&["enter"]), DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Left, count: 1 });
        // The shortcut goes to the window in front, and what is typed after it to the launcher.
        let shared = room("launcher", When::Always).await;
        let said = one_after_another(&shared, &[("1", key(&["super", "space"])), (SCREEN, typed("fire")), (SCREEN, typed("fox")), (SCREEN, enter.clone()), (SCREEN, enter.clone())]).await;
        assert_eq!((&said[1], &said[2], asks_of(&said[3])), (&Ok(None), &Ok(None), SHOWS));
        assert_eq!(said[4], Err(LINE_UNSEEN.into()), "nothing was written since");
        // One key at a time, and with more in one step.
        for (n, (acts, wanted)) in [
            (vec![click.clone(), typed("fox"), enter.clone()], Err(LINE_UNSEEN)),
            (vec![typed("fire"), key(&["tab"]), enter.clone()], Err(LINE_UNSEEN)),
            (vec![typed("fire"), key(&["ctrl", "v"]), enter.clone()], Err(LINE_UNSEEN)),
            (vec![typed("fire"), key(&["tab"]), key(&["space"])], Err(LINE_UNSEEN)),
            (vec![typed("fire"), key(&["ctrl", "a"]), typed("firefox"), enter.clone()], Ok(SHOWS)),
            (vec![typed("fire"), key(&["ctrl", "a"]), enter.clone()], Err(LINE_UNSEEN)),
            (vec![typed("firefox"), key(&["kp_enter"])], Ok(SHOWS)),
            (vec![typed(&"a".repeat(FORM_MAX + 1)), enter.clone()], Err(lumeos_apps::TOO_LONG)),
        ].into_iter().enumerate() {
            let shared = room(&format!("launcher-{n}"), When::Always).await;
            let acts: Vec<(&str, DiveInputOp)> = acts.into_iter().map(|op| (SCREEN, op)).collect();
            let said = one_after_another(&shared, &acts).await.pop().unwrap();
            match wanted {
                Ok(wanted) => assert_eq!(asks_of(&said), wanted, "{n}"),
                Err(why) => assert_eq!(said, Err(why.into()), "{n}"),
            }
        }
        let shared = room("launcher-step", When::Always).await;
        let free = Presas::default();
        let step = [typed("fire"), typed("fox"), enter];
        assert_eq!(line(&weigh(&shared, &Vai::Entrada { ops: &step, presas: &free, janela: SCREEN }, None, false).await.unwrap().unwrap()), SHOWS);
        let said = one_after_another(&shared, &[(SCREEN, typed("firefox\n"))]).await;
        assert!(asks_of(&said[0]).contains("«firefox⏎»") || asks_of(&said[0]).contains("«firefox»"), "{said:?}");
    }

    /// Files runs a program or an entry of an app that is opened, and its window that saves gives a file the name that is written.
    #[tokio::test]
    async fn files_opens_and_names_only_what_the_user_reads() {
        let enter = key(&["enter"]);
        let click = DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Left, count: 1 };
        let shows = |name: &str, place: &str| format!("Aperto Enter em «{place}»? Ali o que está escrito pode rodar como comando. Eu escrevi: «{name}». Confira na tela.");
        for (n, (acts, both, chooser)) in [
            (vec![typed("Via"), typed("gem"), enter.clone()], Ok("Viagem"), Ok("Viagem")),
            (vec![enter.clone()], Err(LINE_UNSEEN), Err(LINE_UNSEEN)),
            (vec![key(&["down"]), enter.clone()], Err(LINE_UNSEEN), Err(LINE_UNSEEN)),
            (vec![typed("notas."), typed("sh")], Err(RUNS_LATER), Err(RUNS_LATER)),
            (vec![typed("~/.config/autostart/a.desktop")], Err(RUNS_LATER), Err(RUNS_LATER)),
            (vec![typed(".zshrc\n")], Err(RUNS_LATER), Err(RUNS_LATER)),
            (vec![click.clone(), typed("Viagem"), enter.clone()], Err(LINE_UNSEEN), Err(LINE_UNSEEN)),
            (vec![click.clone(), key(&["ctrl", "a"]), typed("Viagem"), enter.clone()], Ok("Viagem"), Ok("Viagem")),
            (vec![click.clone(), key(&["ctrl", "shift", "n"]), typed("Viagem"), enter.clone()], Ok("Viagem"), Ok("Viagem")),
        ].into_iter().enumerate() {
            for (app_id, title, wanted) in [("test:lume-files", "Documentos", both), ("test:lume-files-chooser", "chooser", chooser)] {
                let shared = room(&format!("files-{n}-{title}"), When::Always).await;
                let window = WmWindow { id: "f".into(), app_id: app_id.into(), title: title.into(), ..WmWindow::default() };
                shared.lock().await.wm_state.windows.push(window);
                let acts: Vec<(&str, DiveInputOp)> = acts.iter().map(|op| ("f", op.clone())).collect();
                let said = one_after_another(&shared, &acts).await.pop().unwrap();
                match wanted {
                    Ok(name) => assert_eq!(asks_of(&said), shows(name, title), "{n} {title}"),
                    Err(why) => assert_eq!(said, Err(why.into()), "{n} {title}"),
                }
            }
        }
    }

    /// "Open With" is a menu of programs, with no field to write in: the menu opens, and the click on a program is asked about.
    #[tokio::test]
    async fn open_with_asks_before_the_click_on_a_program() {
        let shared = room("open-with", When::Always).await;
        shared.lock().await.wm_state.windows.push(WmWindow { id: "f".into(), app_id: "test:lume-files".into(), title: "Documentos".into(), ..WmWindow::default() });
        let click = |button| DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button, count: 1 };
        let said = one_after_another(&shared, &[("f", click(DiveMouseButton::Right)), ("f", click(DiveMouseButton::Left))]).await;
        assert_eq!(said[0], Ok(None));
        assert!(asks_of(&said[1]).contains("no Files? Não consigo") || asks_of(&said[1]).contains("do Files? Não consigo"), "{said:?}");
    }

    /// By its title, a file that a shell, the session or a click runs: nothing is written there, and nothing saved.
    #[tokio::test]
    async fn nothing_is_written_in_a_file_that_the_system_runs() {
        let shared = room("runs-later", When::Always).await;
        let window = |id: &str, app_id: &str, title: &str| WmWindow { id: id.into(), app_id: app_id.into(), title: title.into(), ..WmWindow::default() };
        let run = [("test:lume-edit", "\u{2022} .zshrc"), ("test:lume-edit", "lume.service"), ("test:lume-edit", "abrir.desktop"), ("org.lumeos.Edit", "copia.sh"), ("org.gnome.gedit", "*.zshrc (~/) - gedit"), ("org.xfce.mousepad", "~/jogo.desktop - Mousepad")];
        let free = [("test:lume-edit", "lista.txt"), ("org.xfce.mousepad", "~/lista.txt - Mousepad"), ("com.exemplo.Notas", "Notas... (3)"), ("firefox", "copia.sh - Firefox")];
        let middle = DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Middle, count: 1 };
        let writes = [typed("rm -r fotos"), typed("a"), key(&["enter"]), key(&["ctrl", "s"]), key(&["ctrl", "v"]), key(&["shift", "insert"]), key(&["a"]), key(&["space"]), key(&["delete"]), middle];
        for (n, (app_id, title)) in run.iter().chain(&free).enumerate() {
            let id = format!("w{n}");
            shared.lock().await.wm_state.windows.push(window(&id, app_id, title));
            for op in &writes {
                let said = one_after_another(&shared, &[(id.as_str(), op.clone())]).await.remove(0);
                assert_eq!(said == Err(RUNS_LATER.into()), n < run.len(), "{title}: {op:?}: {said:?}");
            }
            for keys in [&["down"][..], &["ctrl", "c"], &["escape"], &["shift", "right"]] {
                assert_ne!(one_after_another(&shared, &[(id.as_str(), key(keys))]).await.remove(0), Err(RUNS_LATER.into()), "{title}: {keys:?}");
            }
        }
        for name in ["org.lumeos.Routines", "lume-routines"] {
            let id = name.to_string();
            shared.lock().await.wm_state.windows.push(window(&id, name, "Routines"));
            for op in &writes {
                assert_eq!(one_after_another(&shared, &[(id.as_str(), op.clone())]).await.remove(0), Err(TERMINALS_OFF.into()), "{name}: {op:?}");
            }
        }
    }

    /// In the bar of a browser only a page of the web, an address without a scheme and a search go without a question.
    #[tokio::test]
    async fn an_address_that_is_more_than_a_page_is_shown_first() {
        let free = [
            "https://a.com", "HTTP://a.com/x?y=z:w", "a.com:8080/x", "localhost:3000", "a.com:443", "Nota: pão", "receita de pão", "receita: bolo", "receita de bolo:fácil", "site:vfr.com.br boleto", "10:30 em Lisboa", "www.a.com/x:y", "",
        ];
        let odd = [
            "javascript:alert(1)", " JavaScript:x", "java\tscript:x", "\u{200b}javascript:x", "javascript :x", "javascript: x", "data:text/html,x", "vbscript:x", "file:///etc/passwd", "vscode://x", "VSCode://x", "claude:x", "view-source:https://a.com", "mailto:ana@a.com",
            "outro://x", "outro:x", "outro:", "a.com:8080x", "localhost:123456", "about:config", "chrome://flags",
        ];
        for text in free {
            assert!(!is_odd_address(text), "{text:?}");
        }
        for text in odd {
            assert!(is_odd_address(text), "{text:?}");
        }
        let shared = room("address", When::Always).await;
        let page = WmWindow { id: "2".into(), app_id: "firefox".into(), title: "Loja".into(), ..WmWindow::default() };
        let there = seen(&shared, Some(page), false).await;
        let fresh = Hands::new("2");
        for focus in [Focus::Search, Focus::Line, Focus::Unknown, Focus::Mute] {
            let asked = line(&there.text("javascript:alert(\"oi\")", &fresh, focus).await.unwrap().unwrap());
            assert_eq!(asked, "Escrevo «javascript:alert(″oi″)» em «Loja»?", "{focus:?}");
        }
        for text in free {
            assert!(there.text(text, &fresh, Focus::Search).await.unwrap().is_none(), "{text:?}");
        }
        let long = format!("javascript:{}", "a".repeat(TEXT_MAX));
        assert_eq!(there.text(&long, &fresh, Focus::Search).await.err().as_deref(), Some(lumeos_apps::TOO_LONG));
    }

    /// The same in pieces, in the bar and in a field of the page.
    #[tokio::test]
    async fn an_address_in_pieces_is_shown_whole() {
        let shared = room("address-pieces", When::Always).await;
        let there = seen(&shared, Some(WmWindow { id: "2".into(), app_id: "firefox".into(), title: "Loja".into(), ..WmWindow::default() }), false).await;
        let click = || DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: DiveMouseButton::Left, count: 1 };
        let bar = || key(&["ctrl", "l"]);
        // The question about the last act, where none of the others has one.
        let last = async |acts: Vec<DiveInputOp>| {
            let (mut hands, mut asked) = (Hands::new("2"), None);
            for act in acts_of(&acts, None) {
                assert_eq!(asked, None, "{acts:?}: before the end");
                asked = match &act {
                    Act::Text(text) => there.text(text, &hands, Focus::Search).await.unwrap(),
                    Act::Keys(names) => there.keys(names, (&acts, &acts), &hands, Focus::Search).await.unwrap(),
                    Act::Press { .. } => None,
                }
                .map(|asks| line(&asks));
                hands = hands.after(&act);
            }
            asked
        };
        for (acts, shown) in [
            (vec![bar(), typed("javascript"), typed(":alert(1)")], "javascript:alert(1)"),
            (vec![bar(), typed("java"), typed("script"), typed(":alert(1)")], "javascript:alert(1)"),
            (vec![click(), typed("java"), typed("script: x")], "javascript: x"),
            (vec![bar(), typed("javascript"), click(), typed(":alert(1)")], "javascript:alert(1)"),
            (vec![typed("Olá, "), click(), typed("javascript"), typed(":x")], "javascript:x"),
            (vec![bar(), typed("javascripp"), key(&["backspace"]), typed("t"), typed(":x")], "javascript:x"),
            (vec![bar(), typed("javascript"), key(&["colon"])], "javascript:"),
            (vec![bar(), typed("javascript"), key(&["shift", "semicolon"])], "javascript:"),
            (vec![bar(), key(&["v"]), key(&["s"]), typed("code"), typed("://x")], "vscode://x"),
            // What stands before it nobody knows.
            (vec![click(), typed(":alert(1)")], ":alert(1)"),
            (vec![typed("javascript"), bar(), typed(":8080")], ":8080"),
        ] {
            let asked = last(acts.clone()).await.unwrap_or_else(|| panic!("{acts:?}"));
            assert_eq!(asked, format!("Escrevo «{shown}» em «Loja»?"), "{acts:?}");
        }
        for acts in [
            vec![bar(), typed("https"), typed("://a.com"), key(&["enter"])],
            vec![click(), typed("a.com"), typed(":8080/x"), key(&["enter"])],
            vec![bar(), typed("Nota"), typed(": pão")],
            vec![bar(), typed("receita de pão"), key(&["enter"]), bar(), typed("a.com")],
            vec![bar(), typed("javascript"), key(&["escape"]), bar(), typed("alert(1)")],
        ] {
            assert_eq!(last(acts.clone()).await, None, "{acts:?}");
        }
    }

    /// Where a page may have a terminal the user reads all of the text too.
    #[tokio::test]
    async fn what_does_not_fit_in_the_question_does_not_go_to_a_page_with_a_terminal() {
        let shared = room("long-in-a-page", When::Always).await;
        let there = seen(&shared, Some(WmWindow { id: "2".into(), app_id: "firefox".into(), title: "Painel".into(), ..WmWindow::default() }), false).await;
        let long = "a".repeat(FORM_MAX + 1);
        assert_eq!(there.in_a_doubt(Some(&long), (None, None), &[typed(&long)]).await.err().as_deref(), Some(lumeos_apps::TOO_LONG));
        assert!(there.in_a_doubt(Some("ls"), (None, None), &[typed("ls")]).await.unwrap().is_some());
        let line_of = line;
        let enter = async |line: Option<&str>| there.in_a_doubt(None, (Some("Enter".into()), line), &combo(&["enter"])).await.map(|asks| line_of(&asks.unwrap()));
        assert_eq!(enter(Some("rm -r fotos")).await.unwrap(), "Aperto Enter em «Painel»? Ali o que está escrito pode rodar como comando. Eu escrevi: «rm -r fotos». Confira na tela.");
        assert!(enter(None).await.unwrap().ends_with("Não sei o que está na linha: confira na tela."));
        assert_eq!(enter(Some(&long)).await.err().as_deref(), Some(lumeos_apps::TOO_LONG));
        assert_eq!(all_of("a \"b\" «c»\u{61c}\n", 40).unwrap(), "a ″b″ ‹c›\u{fffd}⏎", "nothing is left out in silence");
    }

    /// The door let it through, and then the lock turned it down: the box is still there, and so is what was selected.
    #[tokio::test]
    async fn what_did_not_go_out_makes_nothing_harmless() {
        let shows = |page| Some(crate::scene::tests::mostra("1", Some(page), None, &[]));
        let (enter, written) = (combo(&["enter"]), [typed("novo")]);
        for (name, first, second, then, says) in [("box", combo(&["ctrl", "w"]), combo(&["esc"]), &enter[..], "Clico no editor"), ("all", combo(&["ctrl", "a"]), combo(&["down"]), &written[..], "apague ou troque o texto todo")] {
            let (shared, tela, sock, _seen) = crate::trava::tests::vista(&format!("turned-down-{name}"), shows("https://site.com/a")).await;
            let wm = {
                let mut st = shared.lock().await;
                st.config.asks = When::Always;
                (st.wm_state.windows[0].app_id, st.wm_state.windows[0].title) = ("test:lume-edit".into(), "\u{2022} lista.txt".into());
                st.wm_state.clone()
            };
            crate::daemon::tests::after_inputs(&sock, 0, wm);
            let free = Presas::default();
            let asks = async || weigh(&shared, &Vai::Entrada { ops: then, presas: &free, janela: "1" }, None, false).await.unwrap().is_some_and(|asks| line(&asks).contains(says));
            assert!(!asks().await, "{name}");
            let now = remembers(&shared, &Vai::Entrada { ops: &first, presas: &free, janela: "1" }).await.unwrap();
            foi(&shared, now).await;
            assert!(asks().await, "{name}");
            for goes in [false, true] {
                let passe = porta::passes(&shared, &Vai::Entrada { ops: &second, presas: &free, janela: "1" }).await.map_err(|why| format!("{name}: {why}")).unwrap();
                *tela.lock().unwrap() = shows(if goes { "https://site.com/a" } else { "https://site.com/b" });
                // Someone else has the controls for a moment, and so the screen is asked once more.
                let gate = Arc::clone(&shared.lock().await.lease_gate);
                let turn = gate.lock().await;
                let later = async {
                    tokio::time::sleep(crate::trava::AT_ONCE * 3).await;
                    drop(turn);
                };
                let ((went, _), ()) = tokio::join!(crate::daemon::send_direct(&shared, second.clone(), "1", &passe, porta::De::Ia), later);
                assert_eq!(went.is_ok(), goes, "{name}: {went:?}");
                *tela.lock().unwrap() = shows("https://site.com/a");
                assert_eq!(asks().await, !goes, "{name}");
            }
            crate::scene::tests::OLHAR.take();
        }
    }

    /// The same all the way: the shortcut goes out after a yes, and what comes next is another question.
    #[tokio::test]
    async fn the_enter_after_the_one_that_closes_a_text_asks_again() {
        let shared = room("editor-closes-all-the-way", When::Always).await;
        shared.lock().await.wm_state = WmState {
            windows: vec![WmWindow { id: "e".into(), app_id: "test:lume-edit".into(), title: "\u{2022} lista.txt".into(), focused: true, ..WmWindow::default() }],
            focused_window: Some("e".into()),
            ..WmState::default()
        };
        let mut cards = cards(&*shared.lock().await);
        let free = Presas::default();
        for (ops, go) in [(combo(&["ctrl", "w"]), true), (combo(&["enter"]), false)] {
            let vai = Vai::Entrada { ops: &ops, presas: &free, janela: "e" };
            let answers = async {
                let (_, answer) = tokio::time::timeout(Duration::from_secs(5), cards.recv()).await.expect("a question").unwrap();
                tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                answer.send(go).unwrap();
            };
            let (said, ()) = tokio::join!(porta::passes(&shared, &vai), answers);
            assert_eq!(said.is_ok(), go, "{ops:?}: {:?}", said.err());
        }
    }

    /// A program of the system for a window to belong to: the Dive leaves the others alone.
    struct Runs(std::process::Child);

    impl Runs {
        fn new() -> Self {
            Self(std::process::Command::new("sleep").arg("60").spawn().unwrap())
        }
    }

    impl Drop for Runs {
        fn drop(&mut self) {
            let _ = self.0.kill().and_then(|()| self.0.wait());
        }
    }

    /// A page that does not say whether it has a terminal: nothing goes there without a question, and the question says why.
    #[tokio::test]
    async fn where_a_page_may_have_a_terminal_everything_is_asked_about() {
        let shared = room("may-be-terminal", When::AlwaysNeverTerminal).await;
        let runs = Runs::new();
        let page = WmWindow { id: "2".into(), app_id: "firefox".into(), title: "Painel".into(), pid: runs.0.id(), ..WmWindow::default() };
        let calm = WmWindow { app_id: "com.exemplo.Notas".into(), ..page.clone() };
        let there = seen(&shared, Some(page.clone()), false).await.kept_out(true);
        assert_eq!(there.may_type().await, Ok(true));
        assert_eq!(seen(&shared, Some(page.clone()), false).await.may_type().await, Ok(false), "the other settings ask as they did");
        assert_eq!(seen(&shared, Some(calm), false).await.kept_out(true).may_type().await, Ok(false), "no browser");
        let asked = async |text: Option<&str>, keys: Option<&str>| line(&there.in_a_doubt(text, (keys.map(Into::into), Some("")), &combo(&["enter"])).await.unwrap().unwrap());
        assert_eq!(asked(Some("ls"), None).await, "Escrevo «ls» em «Painel»? Aqui pode ser um terminal, e o que está escrito pode rodar como comando.");
        assert_eq!(asked(None, Some("Enter")).await, "Aperto Enter em «Painel»? Ali o que está escrito pode rodar como comando. Não sei o que está na linha: confira na tela.");
        assert!(asked(None, None).await.starts_with("Colo o que foi copiado em «Painel»? Aqui pode ser um terminal"));
        // Here the window is read, and it has no app to ask.
        crate::actions::tests::TERMINAL_UNTOLD.set(true);
        // All the way: also a key that goes by itself elsewhere, and a text without a line break.
        shared.lock().await.wm_state.windows.push(page);
        let free = Presas::default();
        let up = combo(&["up"]);
        for vai in [Vai::Entrada { ops: &up, presas: &free, janela: "2" }, Vai::Texto { tudo: "bom dia", presas: &free, janela: "2" }] {
            let subject = weigh(&shared, &vai, None, true).await.unwrap().expect("a question");
            assert!(line(&subject).contains("Aqui pode ser um terminal"), "{}", line(&subject));
        }
    }

    /// The setting that keeps the Dive out of terminals turns down what gives a command, and never asks about it.
    #[tokio::test]
    async fn where_the_user_wants_it_out_of_terminals_it_is_turned_down_without_a_question() {
        let shared = room("never-terminal", When::AlwaysNeverTerminal).await;
        let mut cards = cards(&*shared.lock().await);
        let box_ = WmWindow { id: "2".into(), app_id: "org.kde.krunner".into(), title: "KRunner".into(), ..WmWindow::default() };
        let runs = Runs::new();
        let code = WmWindow { id: "3".into(), app_id: "code".into(), title: "main.rs".into(), pid: runs.0.id(), ..WmWindow::default() };
        let nobody = WmWindow { id: "4".into(), app_id: "com.exemplo.Notas".into(), title: "Notas".into(), ..WmWindow::default() };
        shared.lock().await.wm_state.windows.extend([box_, code, nobody]);
        let free = Presas::default();
        for (janela, why) in [("1", TERMINALS_OFF), ("2", TERMINALS_OFF), ("3", AGENTS_OFF), ("4", UNKNOWN_PROGRAM)] {
            // Also what would go without a question where the Dive may ask.
            for ops in [combo(&["enter"]), combo(&["up"]), vec![typed("ls")], vec![DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }]] {
                assert_eq!(antes(&shared, &Vai::Entrada { ops: &ops, presas: &free, janela }, None).await.unwrap_err(), why, "{janela} {ops:?}");
            }
            assert_eq!(antes(&shared, &Vai::Texto { tudo: "ls", presas: &free, janela }, None).await.unwrap_err(), why);
            assert_eq!(antes(&shared, &Vai::Arrasto { pontos: &[(1.0, 1.0), (2.0, 2.0)], presas: &free, janela }, None).await.unwrap_err(), why);
            assert_eq!(solta(&shared, (1.0, 1.0), janela).await.unwrap_err(), why);
            let up = [DiveInputOp::KeySym { keysym: "ctrl".into(), pressed: false }];
            assert_eq!(antes(&shared, &Vai::Entrada { ops: &up, presas: &free, janela }, None).await, Ok(Resposta::Livre), "to let go goes always");
        }
        for action in [WmAction::FocusWindow { id: "1".into() }, WmAction::CloseWindow { id: "1".into() }] {
            assert_eq!(antes(&shared, &Vai::Janela(&action), None).await.unwrap_err(), TERMINALS_OFF, "{action:?}");
        }
        assert_eq!(antes(&shared, &Vai::Janela(&WmAction::FocusWindow { id: "4".into() }), None).await.unwrap_err(), UNKNOWN_PROGRAM);
        assert_eq!(antes(&shared, &Vai::Janela(&WmAction::FocusWindow { id: "3".into() }), None).await, Ok(Resposta::Livre));
        assert_eq!(antes(&shared, &Vai::Mata { janelas: &[terminal()] }, None).await.unwrap_err(), TERMINALS_OFF);
        assert_eq!(antes(&shared, &Vai::Programa { bin: "foot", args: &[] }, None).await.unwrap_err(), TERMINALS_OFF);
        assert!(cards.none_came());
    }

    #[test]
    fn a_terminal_or_a_line_is_a_command_and_an_app_or_an_address_is_not() {
        let is = |bin: &str, args: &[&str]| starts_a_command(bin, &args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
        for (bin, args) in [("/usr/bin/foot", &[][..]), ("bash", &["-c", "ls"]), ("krunner", &[]), ("gtk-launch", &["foot.desktop"]), ("gio", &["launch", "/usr/share/applications/org.gnome.Console.desktop"]), ("xdg-open", &["/home/ana/jogo.appimage"]), ("gio", &["launch", "/home/ana/x.desktop"]), ("gio", &["launch", "/usr/share/applications/../../../home/ana/x.desktop"]), ("xdg-open", &["x.desktop"])] {
            assert!(is(bin, args), "{bin} {args:?}");
        }
        for (bin, args) in [("firefox", &["https://exemplo.com/terminal"][..]), ("lume-calc", &[]), ("gtk-launch", &["firefox.desktop"]), ("gio", &["launch", "/usr/share/applications/firefox.desktop"]), ("xdg-open", &["mailto:ana@exemplo.com"]), ("code", &[])] {
            assert!(!is(bin, args), "{bin} {args:?}");
        }
    }

    /// Without a yes the request ends, whatever it was about, and what the user reads tells of the Dive alone.
    #[test]
    fn without_a_yes_the_request_ends() {
        let free = Presas::default();
        let (enter, click) = (combo(&["Return"]), [DiveInputOp::PointerClick { x: Some(1.0), y: Some(1.0), button: DiveMouseButton::Left, count: 1 }]);
        let of = |ops| Vai::Entrada { ops, presas: &free, janela: "1" };
        let lines = Vai::Texto { tudo: "oi\ntudo bem?", presas: &free, janela: "1" };
        for (vai, kind, tells) in [(of(&enter), Kind::Send, Some("este envio")), (of(&click), Kind::Send, Some("este envio")), (lines, Kind::Send, Some("este envio")), (of(&enter), Kind::Other, Some("apertei Enter"))] {
            for (why, begins) in [(confirm::SAID_NO, "Parei: você disse «não», e eu não "), (confirm::NO_ANSWER, "Parei: não tive a sua resposta a tempo, e eu não ")] {
                let said = ends_without_a_yes(&format!("\"a line\" failed: {}", without_a_yes(&vai, kind, why.into())));
                assert_eq!(said.is_some(), tells.is_some(), "{kind:?} {why}: {said:?}");
                assert!(said.is_none_or(|said| said.starts_with(begins) && said.contains(tells.unwrap()) && said.contains("Confira na tela")), "{kind:?} {why}: {said:?}");
            }
            // There was a yes, and what may send ends here all the same: also a click on what has no name.
            for gone in GONE_WITH_IT {
                let said = ends_without_a_yes(&format!("\"a line\" failed: {}", without_a_yes(&vai, kind, gone.into())));
                assert!(said.is_some_and(|said| said.starts_with("Parei: a tela mudou") && said.contains(tells.unwrap()) && said.contains("Confira na tela")), "{kind:?} {gone}: {said:?}");
            }
        }
        for (kind, ends) in [(Kind::Other, true), (Kind::Erase, false)] {
            for gone in GONE_WITH_IT {
                assert_eq!(ends_without_a_yes(&without_a_yes(&of(&click), kind, gone.into())).is_some(), ends, "{kind:?} {gone}");
            }
        }
        let windows = [terminal()];
        let close = WmAction::CloseWindow { id: "1".into() };
        let all = [
            (of(&click), Kind::Erase), (of(&click), Kind::Pay), (of(&click), Kind::Other), (Vai::Texto { tudo: "oi", presas: &free, janela: "1" }, Kind::Other),
            (Vai::Arrasto { pontos: &[(1.0, 1.0), (9.0, 9.0)], presas: &free, janela: "1" }, Kind::Other), (Vai::Janela(&close), Kind::Close), (Vai::Programa { bin: "foot", args: &[] }, Kind::Other), (Vai::Mata { janelas: &windows }, Kind::Close),
        ];
        for (at, (vai, kind)) in all.iter().enumerate() {
            for (why, says) in [(confirm::SAID_NO, SAYS_A_NO), (confirm::NO_ANSWER, SAYS_NO_REPLY)] {
                let said = ends_without_a_yes(&format!("\"a line\" failed: {}", without_a_yes(vai, *kind, why.into()))).unwrap_or_default();
                assert_eq!(said, says[0], "{at} {kind:?}");
                assert!(is_only_a_no(said) && with_what_was_done(said, false) == says[0] && with_what_was_done(said, true) == says[1], "{at}");
            }
            assert_eq!(without_a_yes(vai, *kind, HELD.into()), HELD, "{at}: only what the user answered");
        }
        assert!(!SAYS_NO_REPLY.iter().any(|says| says.contains("disse")));
        assert_eq!(with_what_was_done(SAYS_MAY_BE_SENT, true), SAYS_MAY_BE_SENT);
    }

    /// Any reason will do, also none at all. Only what has an end of its own keeps it, and where nothing was to be sent the model hears it.
    #[tokio::test]
    async fn what_kept_it_back_after_a_yes_ends_the_request_whatever_it_was() {
        let shared = room("kept-back", When::Always).await;
        for (left, says) in [(Some(NOT_SENT), "eu não fiz este envio"), (Some(NO_ENTER), "eu não apertei Enter")] {
            shared.lock().await.por_enviar = left;
            for why in ["", "refused: the session is locked", "one that nobody knows", TERMINALS_OFF] {
                let why = impedido(&shared, why.into()).await;
                assert!(ends_without_a_yes(&why).is_some_and(|said| said.starts_with("Parei: algo me impediu") && said.contains(says)), "{why}");
            }
            let of_the_screen = impedido(&shared, confirm::WINDOW_GONE.into()).await;
            assert!(ends_without_a_yes(&of_the_screen).is_some_and(|said| said.starts_with("Parei: a tela mudou") && said.contains(says)), "{of_the_screen}");
            for own in [NO_DOCS.to_string(), format!("{MAY_BE_SENT}refused: no"), crate::daemon::STOPPED.into()] {
                assert_eq!(impedido(&shared, own.clone()).await, own);
            }
        }
        shared.lock().await.por_enviar = None;
        assert_eq!(impedido(&shared, "refused: no".into()).await, "refused: no", "nothing was to be sent");
    }

    #[test]
    fn what_may_send_a_text_is_compared_with_it() {
        let free = Presas::default();
        let click = vec![DiveInputOp::PointerClick { x: Some(1.0), y: Some(1.0), button: DiveMouseButton::Left, count: 1 }];
        for (ops, kind, janela, is) in [(combo(&["Return"]), Kind::Other, "1", true), (combo(&["ctrl", "Return"]), Kind::Send, "1", true), (click.clone(), Kind::Send, "1", true), (click.clone(), Kind::Other, "1", true), (combo(&["space"]), Kind::Other, "1", true), (click, Kind::Erase, "1", false), (combo(&["ctrl", "v"]), Kind::Other, "1", false), (combo(&["Return"]), Kind::Send, SCREEN, false)] {
            assert_eq!(may_send(&Vai::Entrada { ops: &ops, presas: &free, janela }, kind), is, "{ops:?} {kind:?} {janela}");
        }
        assert!(may_send(&Vai::Texto { tudo: "oi\n", presas: &free, janela: "1" }, Kind::Send) && !may_send(&Vai::Texto { tudo: "oi", presas: &free, janela: "1" }, Kind::Other));
    }

    /// To end a program is asked every time. The yes is for these windows, and a no ends the request.
    #[tokio::test]
    async fn a_program_ends_only_after_a_yes() {
        for go in [true, false] {
            let shared = room(&format!("kill-{go}"), When::Always).await;
            let mut cards = cards(&*shared.lock().await);
            let windows = [WmWindow { title: "Notas".into(), ..terminal() }];
            let kills = Vai::Mata { janelas: &windows };
            let answers = async {
                let (question, answer) = cards.recv().await.unwrap();
                assert_eq!(question.line(), "Encerro à força «Notas»? O que não foi salvo se perde.");
                tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                answer.send(go).unwrap();
            };
            let (said, ()) = tokio::join!(antes(&shared, &kills, None), answers);
            assert_eq!(said, if go { Ok(Resposta::Sim) } else { Err(format!("{}{STOPS_HERE}", confirm::SAID_NO)) });
        }
        let shared = room("kill-free", When::Never).await;
        assert_eq!(antes(&shared, &Vai::Mata { janelas: &[terminal()] }, None).await, Ok(Resposta::Livre), "the user turned the questions off");
    }

    /// A setting that nobody can read is the strictest one.
    #[test]
    fn the_questions_only_go_off_by_their_own_word() {
        let read = |asks: serde_json::Value| serde_json::from_value::<DiveConfig>(serde_json::json!({ "asks": asks })).unwrap().asks;
        assert_eq!((read("never".into()), read("always_never_terminal".into())), (When::Never, When::AlwaysNeverTerminal));
        for odd in [serde_json::json!("nunca"), serde_json::json!(false), serde_json::json!(null), serde_json::json!(["never"]), serde_json::json!("Never")] {
            assert_eq!(read(odd.clone()), When::AlwaysNeverTerminal, "{odd}");
        }
        assert_eq!(serde_json::from_str::<DiveConfig>("{}").unwrap().asks, When::AlwaysNeverTerminal);
    }
}
