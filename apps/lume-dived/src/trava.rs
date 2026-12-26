// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the screen is still the one that the model wrote for. It is told by what is there, and not by which act came before.
//!
//! Right before each act three things have to be as in the picture: the window in front, the page in it with its address, and what the act
//! lands on. What cannot be read any more counts as changed. An act that often changes the screen holds back all that comes after it until the
//! next picture, for a look right after it may be too early, and no time that went by ends that. One thing does: the click was on a field, and
//! that one has the keyboard now, and nothing else. A few keys that only move or erase in a field go the same way, see [`edita`].
//!
//! Not seen: an app that takes a key only after it went on to something else, a talk that is another one under the same address and with the
//! same field, and in an app that tells nothing of itself whatever a picture of it does not show.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_core::config::DiveConfig;
use lume_wm::DiveInputOp;
use serde_json::json;
use tokio::sync::Mutex;

use crate::capture::CapturedFrame;
use crate::alvo::{Lista, Viu};
use crate::cena::Photo;
use crate::daemon::{self, SharedState, refresh_windows};
use crate::porta::{De, Presas, Vai};
use crate::scene::{ObjRef, Olhar, Scene, Still, Toma};
use crate::trace;

/// How long a field has to take the keyboard after a click on it. The time only ends the wait.
const FOCUS_IN: Duration = Duration::from_millis(600);
const NEXT: Duration = Duration::from_millis(15);
/// And how many letters a field holds, before a key and after it.
const LETTERS_IN: Duration = Duration::from_millis(150);
/// How long an app has to say what stands in the line of a button, right before a click on it.
const LINE_IN: Duration = Duration::from_millis(100);
/// What the screen showed counts for no longer than this. After it the same is asked again.
pub(crate) const AT_ONCE: Duration = Duration::from_millis(3);

/// What the model wrote for.
pub(crate) struct Visto {
    turn: u64,
    /// The window in front. `None`: something of the shell, as the launcher.
    janela: Option<String>,
    cena: Option<Arc<Scene>>,
    /// `None`: the app told nothing of itself.
    olhar: Option<Olhar>,
    foto: Option<Arc<CapturedFrame>>,
    preso: Option<Preso>,
    /// What goes out now is for the browser itself and for no page of it, see `muda.rs`: that the page tells no address is nothing to it.
    beside: bool,
    /// Something went out since the picture: from then on its list tells nothing of what the next act meets.
    saiu: bool,
    /// What the window said when the last act was compared.
    lido: Option<Olhar>,
    /// When that was asked for, and when it was known.
    leu: Option<(Instant, Instant)>,
    /// When the last look before a key began and ended, see [`de_perto`].
    perto: Option<(Instant, Instant)>,
    /// The list right before the picture, and the one that the model got with it. See `alvo.rs`.
    listas: (Option<Lista>, Option<Lista>),
}

/// An act went out that may have changed the screen.
#[derive(Clone)]
struct Preso {
    /// The field that it was for. Once that alone has the keyboard, what comes next is for it.
    campo: Option<Campo>,
}

/// A field, and what it was called.
type Campo = (ObjRef, String);

/// Why it does not go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mudou {
    Ato,
    Janela,
    Pagina,
    Caixa,
    Foco,
    Alvo,
    /// The same where nothing of the list is, by the picture.
    Lugar,
    Calado,
    /// The picture of an app that tells nothing of itself.
    Imagem,
    /// Letters are commands with the key that is held.
    Presa,
    NuncaVisto,
}

const OTHER_LOOKS: &str = "the window does not look as in your picture, and its app tells nothing of itself";
const OTHER_TARGET: &str = "what is there now is not what your picture has in that place";
const OTHER_PLACE: &str = "it does not look as in your picture any more in that place";

/// What went on moving. A video, a clock or a game never looks as in the picture that the model wrote for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mexe {
    Janela,
    Lugar,
    /// What the click was meant for.
    Alvo,
}

/// Whether `why` is that something looks other than in the picture, and nothing else is known to have changed.
pub(crate) fn mexe(why: &str) -> Option<Mexe> {
    [(OTHER_LOOKS, Mexe::Janela), (OTHER_PLACE, Mexe::Lugar), (OTHER_TARGET, Mexe::Alvo), (crate::direto::OTHER_NOW, Mexe::Alvo)].into_iter().find_map(|(says, which)| why.contains(says).then_some(which))
}

impl Mudou {
    fn name(self) -> &'static str {
        match self {
            Self::Ato => "after_an_act",
            Self::Janela => "window",
            Self::Pagina => "page",
            Self::Caixa => "box",
            Self::Foco => "keyboard",
            Self::Alvo => "target",
            Self::Lugar => "place",
            Self::Calado => "not_told",
            Self::Imagem => "picture",
            Self::Presa => "held_key",
            Self::NuncaVisto => "no_picture",
        }
    }

    fn says(self) -> String {
        let why = match self {
            Self::Ato => "the act before it may have changed the screen, and nothing proves that it did not",
            Self::Janela => "another window is in front than in your picture",
            Self::Pagina => "another page is there than in your picture",
            Self::Caixa => "a box or a menu came up after your picture",
            Self::Foco => "the keyboard is somewhere else than in your picture",
            Self::Alvo => OTHER_TARGET,
            Self::Lugar => OTHER_PLACE,
            Self::Calado => "the app does not tell any more what it shows",
            Self::Imagem => OTHER_LOOKS,
            Self::Presa => "a key is held down that makes commands of the letters: release it first, and for a shortcut use press",
            Self::NuncaVisto => "there is no picture that it was written for",
        };
        format!("não foi feito: {why}. This did not go out. Look at the new picture, and go on from there")
    }
}

/// Whether what broke off for `why` did so because a box came up.
pub(crate) fn is_of_a_box(why: &str) -> bool {
    why == Mudou::Caixa.says()
}

/// The same because the keyboard went elsewhere.
pub(crate) fn is_of_the_keyboard(why: &str) -> bool {
    why == Mudou::Foco.says()
}

/// What became of a text that broke off, or may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Caiu {
    /// A box or another page is there, and some letters may be in it.
    Nela,
    /// The same page, with something else in it.
    Endereco,
}

/// What the window in front says of itself at one moment.
#[derive(Clone)]
pub(crate) struct Antes {
    janela: Option<String>,
    olhar: Option<Olhar>,
}

impl Antes {
    /// To call right before a picture: what came after this is no part of what the model is told.
    pub(crate) async fn le(shared: &Arc<Mutex<SharedState>>) -> Self {
        let (client, wm) = {
            let st = shared.lock().await;
            (st.scene_client.clone(), st.wm_state.clone())
        };
        let front = daemon::in_front(&wm);
        let olhar = match front {
            Some(w) => client.olha(w, &wm).await,
            None => None,
        };
        Self { janela: front.map(|w| w.id.clone()), olhar }
    }

    /// Whether the app told both times what it shows, and it is something else now: another page, another box or another field with the keyboard.
    pub(crate) fn is_another(&self, now: &Self) -> bool {
        self.olhar.as_ref().zip(now.olhar.as_ref()).is_some_and(|(was, now)| !was.same(now))
    }

    /// The same, but the lists and menus. A suggestion that comes late or goes away is of no key.
    pub(crate) fn is_another_place(&self, now: &Self) -> bool {
        self.olhar.as_ref().zip(now.olhar.as_ref()).is_some_and(|(was, now)| !was.same_but_lists(now))
    }

    /// What came up under a text that went out: a box, or, where the reply `broke` off, another page. A page where one searches changes its
    /// address with each letter, and is the same. `fell`: some of the text may be in the box. One that opens once all of it is in its field,
    /// as a calendar or a notice, is a thing to go on with.
    pub(crate) fn takes_letters(&self, now: &Self, broke: bool, fell: bool) -> Option<Caiu> {
        let (was, now) = self.olhar.as_ref().zip(now.olhar.as_ref())?;
        match () {
            () if fell && was.has_a_new_box(now) || broke && was.is_of_another_path(now) => Some(Caiu::Nela),
            () if broke && was.is_of_another_page(now) && !was.searches() => Some(Caiu::Endereco),
            () => None,
        }
    }

    /// The same, where the text was for this page and the Dive had just opened it: also when the page there cannot be told, or is in another window.
    pub(crate) fn takes_letters_opened(&self, now: &Self, broke: bool, fell: bool) -> Option<Caiu> {
        if broke && (now.olhar.is_none() || self.janela != now.janela) { Some(Caiu::Nela) } else { self.takes_letters(now, broke, fell) }
    }

    pub(crate) fn searches(&self) -> bool {
        self.olhar.as_ref().is_some_and(Olhar::searches)
    }

    /// The same for the window and its page alone: nothing changes these but whoever goes there.
    pub(crate) fn is_elsewhere(&self, now: &Self) -> bool {
        self.janela != now.janela || self.olhar.as_ref().zip(now.olhar.as_ref()).is_some_and(|(was, now)| was.is_of_another_page(now))
    }

    pub(crate) fn janela(&self) -> Option<&str> {
        self.janela.as_deref()
    }

    pub(crate) fn olhar_ref(&self) -> Option<&Olhar> {
        self.olhar.as_ref()
    }

    pub(crate) fn olhar(self) -> Option<Olhar> {
        self.olhar
    }

    /// Whether only a box may be what came since: the window and its page are the same.
    pub(crate) fn is_the_same_page(&self, now: &Self) -> bool {
        self.janela == now.janela && self.olhar.as_ref().zip(now.olhar.as_ref()).is_some_and(|(was, now)| !was.is_of_another_page(now))
    }

    /// Whether `field`, of this window, has the keyboard in `now`.
    pub(crate) fn still_has(&self, field: &Olhar, now: &Self) -> bool {
        self.janela == now.janela && now.olhar.as_ref().is_some_and(|now| field.same_field(now))
    }

    pub(crate) fn has_a_field(&self) -> bool {
        self.olhar.as_ref().is_some_and(|olhar| olhar.campo().is_some())
    }

    pub(crate) fn has_the_field_of(&self, was: &Olhar) -> bool {
        self.olhar.as_ref().is_some_and(|now| was.same_field(now))
    }

    /// How many letters the field with the keyboard holds. `None` where nobody tells.
    pub(crate) async fn letras(&self, shared: &Arc<Mutex<SharedState>>) -> Option<i32> {
        let client = shared.lock().await.scene_client.clone();
        tokio::time::timeout(LETTERS_IN, client.letters_at(self.olhar.as_ref()?)).await.ok()?
    }

    /// Whether it is still so, once the picture and the list are there.
    pub(crate) async fn vale(&self, shared: &Arc<Mutex<SharedState>>) -> bool {
        refresh_windows(shared).await;
        let now = Self::le(shared).await;
        self.janela == now.janela
            && match (&self.olhar, &now.olhar) {
                (Some(was), Some(now)) => was.same(now),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Visto {
    pub(crate) fn is_beside(&mut self, beside: bool) {
        self.beside = beside;
    }

    pub(crate) fn turn(&self) -> u64 {
        self.turn
    }

    pub(crate) fn olhar(&self) -> Option<Olhar> {
        self.olhar.clone()
    }

    pub(crate) fn cena(&self) -> Option<Arc<Scene>> {
        self.cena.clone()
    }

    pub(crate) fn foto(&self) -> Option<Arc<CapturedFrame>> {
        self.foto.clone()
    }

    /// The picture and what the window said right before it, as long as nothing went out since.
    pub(crate) fn sem_nada_a_sair(&self) -> Option<(Antes, Arc<CapturedFrame>)> {
        let antes = Antes { janela: self.janela.clone(), olhar: self.olhar.clone() };
        self.foto.clone().filter(|_| !self.saiu).map(|foto| (antes, foto))
    }

    /// The picture that the model gets, what the window said right before it, and the list that was read with it.
    pub(crate) async fn de(shared: &Arc<Mutex<SharedState>>, antes: Antes, cena: Option<Arc<Scene>>, foto: Option<CapturedFrame>) {
        let mut st = shared.lock().await;
        st.visto = Some(Self { turn: st.turns, janela: antes.janela, cena, olhar: antes.olhar, foto: foto.map(Arc::new), preso: None, beside: false, saiu: false, lido: None, leu: None, perto: None, listas: (None, None) });
    }

    /// And the lists around it.
    pub(crate) async fn com_listas(shared: &Arc<Mutex<SharedState>>, before: Option<Lista>, now: Option<Lista>) {
        if let Some(visto) = &mut shared.lock().await.visto {
            visto.listas = (before, now);
        }
    }
}

/// The page or the app that this reply opened is in front, and nobody saw it: from here on it is the screen that a text is for. Whether one of
/// its fields has the keyboard. Nothing but a text goes out then, see `Round::holds_back`, and nothing
/// into a private window: only the next picture is turned down for one.
pub(crate) async fn abriu(shared: &Arc<Mutex<SharedState>>) -> bool {
    let antes = Antes::le(shared).await;
    let has_field = antes.olhar.as_ref().is_some_and(Olhar::tem_campo);
    let is_private = {
        let st = shared.lock().await;
        let front = st.wm_state.windows.iter().find(|w| antes.janela.as_ref() == Some(&w.id));
        // By the list of the user, as for the picture, and by the one that it came with.
        crate::direto::private_of(&crate::direto::of_the_user(&st.config), front.into_iter()).is_some()
            || front.is_some_and(|w| crate::onde::is_private_window(w, &DiveConfig { shows_all: false, ..st.config.clone() }))
    };
    Visto::de(shared, antes, None, None).await;
    has_field && !is_private
}

/// What [`abriu`] saw, as long as that is the page of `address` in the window `id`: right before that it was found to be the one that the Dive
/// opened, and another may have come up since.
pub(crate) async fn aberta(shared: &Arc<Mutex<SharedState>>, id: &str, address: &str) -> Option<Antes> {
    let st = shared.lock().await;
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(id))?;
    let olhar = visto.olhar.clone().filter(|olhar| olhar.address() == Some(address))?;
    Some(Antes { janela: visto.janela.clone(), olhar: Some(olhar) })
}

/// The same for the window `id` of an app that the Dive opened.
pub(crate) async fn aberto(shared: &Arc<Mutex<SharedState>>, id: &str) -> Option<Antes> {
    let st = shared.lock().await;
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(id))?;
    Some(Antes { janela: visto.janela.clone(), olhar: Some(visto.olhar.clone()?) })
}

/// A drawing is for the board of the picture. What the same reply clicked or pressed before it may have put another one there.
pub(crate) async fn espera_a_foto(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    if esta_preso(&*shared.lock().await) { Err(Mudou::Ato.says()) } else { Ok(()) }
}

/// Whether something went out since the picture that may have changed the screen.
pub(crate) fn esta_preso(st: &SharedState) -> bool {
    st.visto.as_ref().filter(|visto| visto.turn == st.turns).map_or(!cfg!(test), |visto| visto.preso.is_some())
}

/// To call right before `vai` goes: from then on the screen may be another one.
pub(crate) fn sai(st: &mut SharedState, vai: &Vai<'_>, de: De<'_>) {
    let turn = st.turns;
    if let Some(visto) = st.visto.as_mut().filter(|visto| visto.turn == turn) {
        visto.saiu |= !matches!(vai, Vai::Entrada { ops, presas, .. } if is_harmless(ops, presas));
    }
    if matches!(de, De::Cena | De::TextoDaCena(_)) {
        // It looks at what it drew.
        return;
    }
    crate::espaco::sai(st, vai);
    if matches!(de, De::Ia) && !matches!(vai, Vai::Entrada { ops, presas, .. } if is_harmless(ops, presas)) {
        crate::escrito::sai(st, vai);
    }
    let Some(visto) = st.visto.as_mut().filter(|visto| visto.turn == turn) else { return };
    let campo = match vai {
        Vai::Entrada { ops, presas, .. } => match muda(ops, presas) {
            None => return,
            // A line break in a text, where the field takes more than one.
            Some(_) if matches!(de, De::Texto(_)) && is_a_space(ops) => return,
            Some(_) if matches!(de, De::Texto(_)) && is_a_break(ops) && visto.olhar.as_ref().is_some_and(Olhar::tem_linhas) => return,
            Some(Some(at)) => visto.campo_em(at),
            Some(None) if edita(ops, presas) => visto.olhar.as_ref().and_then(Olhar::campo),
            Some(None) => None,
        },
        Vai::Arrasto { .. } | Vai::Janela(_) | Vai::Programa { .. } | Vai::Mata { .. } => None,
        // The brightness is no matter of a window, and a text goes out by its parts.
        Vai::Texto { .. } | Vai::Brilho | Vai::Cena { .. } => return,
    };
    visto.preso = Some(Preso { campo });
}

/// A key that is only held along with others.
pub(crate) fn with_others(key: &str) -> bool {
    ["shift", "control", "ctrl", "alt", "super", "meta", "iso_level"].iter().any(|name| key.to_lowercase().starts_with(name))
}

fn is_super(key: &str) -> bool {
    ["super", "meta"].iter().any(|name| key.to_lowercase().starts_with(name))
}

pub(crate) fn is_alt(key: &str) -> bool {
    key.to_lowercase().starts_with("alt")
}

/// Whether `ops` may change the screen, and where the one plain click is that they are. The wheel puts other things where these were, and a
/// browser tells of the old places for a while. To move changes nothing, a key that only goes with others does nothing by itself, and letters go where the keyboard is. With such a key held all of it does more. To let
/// go of Super opens the launcher, and of Alt the menu of the window when nothing went out with it: a stroke in between makes it a copy.
fn muda(ops: &[DiveInputOp], presas: &Presas) -> Option<Option<(f64, f64)>> {
    if !presas.teclas.is_empty() && ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. } | DiveInputOp::PointerScroll { .. })) {
        return Some(None);
    }
    if let [DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: lume_wm::DiveMouseButton::Left, count: 1 }] = ops {
        return Some(Some((*x, *y)));
    }
    let changes = |op: &DiveInputOp| match op {
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerScroll { .. } | DiveInputOp::KeyCombo { .. } => true,
        DiveInputOp::PointerButton { pressed, .. } => *pressed,
        DiveInputOp::KeySym { keysym, pressed: true } => !with_others(keysym),
        _ => false,
    };
    let mut held = presas.clone();
    let opens = |op: &DiveInputOp| {
        let is_up = match op {
            DiveInputOp::KeySym { keysym, pressed: false } => is_super(keysym) || is_alt(keysym) && held.alt_so,
            _ => false,
        };
        held.follows(std::slice::from_ref(op));
        is_up
    };
    (ops.iter().any(changes) || ops.iter().any(opens)).then_some(None)
}

/// Whether `ops` are only keys that select, move or erase inside of the field that has the keyboard. No others are: up and down choose the
/// message before in many a talk, and to paste puts in what nobody looked at.
fn edita(ops: &[DiveInputOp], presas: &Presas) -> bool {
    let is_one = |keys: &[String]| {
        let keys: Vec<String> = keys.iter().map(|key| key.to_lowercase()).collect();
        let Some((key, with)) = keys.split_last() else { return false };
        let ctrl = with.iter().any(|key| ["ctrl", "control", "control_l"].contains(&key.as_str()));
        let shift = with.iter().any(|key| ["shift", "shift_l"].contains(&key.as_str()));
        if with.len() != usize::from(ctrl) + usize::from(shift) {
            return false;
        }
        match key.as_str() {
            "a" | "c" | "x" | "z" | "y" => ctrl && !shift,
            "home" | "end" | "left" | "right" => true,
            "backspace" | "delete" => !shift,
            _ => false,
        }
    };
    presas.teclas.is_empty() && !ops.is_empty() && ops.iter().all(|op| matches!(op, DiveInputOp::KeyCombo { keys } if is_one(keys)))
}

fn is_a_break(ops: &[DiveInputOp]) -> bool {
    matches!(ops, [DiveInputOp::KeyCombo { keys }] if matches!(&keys[..], [key] if key == "Return"))
}

/// A space of a text, which goes down and up by itself.
fn is_a_space(ops: &[DiveInputOp]) -> bool {
    matches!(ops, [DiveInputOp::KeySym { keysym, pressed: true }] if keysym == "space")
}

/// Whether `ops` only take the keyboard away from what got a space, and let go of it.
fn is_a_way_out(ops: &[DiveInputOp]) -> bool {
    match ops {
        [DiveInputOp::KeyCombo { keys }] => *keys == ["Tab"],
        [DiveInputOp::KeyCombo { keys }, DiveInputOp::KeySym { keysym, pressed: false }] => *keys == ["Tab"] && keysym == "space",
        _ => false,
    }
}

/// What had the keyboard in the window `id`, a browser, as [`deixa`] found right before this that it is no more what it was. `None` where that
/// was not told in time.
pub(crate) async fn o_que_ficou_com_ele(shared: &Arc<Mutex<SharedState>>, id: &str) -> Option<Olhar> {
    let st = shared.lock().await;
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(id))?;
    st.wm_state.windows.iter().find(|w| w.id == id).filter(|w| crate::actions::is_browser(&w.app_id))?;
    visto.lido.clone().filter(Olhar::has_a_keyboard)
}

/// Whether nothing of `ops` is pressed or typed. The wheel is a key of its own with another one held.
fn is_harmless(ops: &[DiveInputOp], presas: &Presas) -> bool {
    ops.iter().all(|op| match op {
        DiveInputOp::PointerScroll { .. } => presas.teclas.is_empty(),
        DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerButton { pressed: false, .. } => true,
        DiveInputOp::KeySym { keysym, pressed } => !pressed || with_others(keysym),
        _ => false,
    })
}

/// Where the pointer does something.
fn aperta(ops: &[DiveInputOp]) -> Option<(f64, f64)> {
    let mut at = None;
    for op in ops {
        match op {
            DiveInputOp::PointerMoveAbs { x, y } => at = Some((*x, *y)),
            DiveInputOp::PointerClick { x, y, .. } => return x.zip(*y).or(at),
            DiveInputOp::PointerButton { pressed: true, .. } | DiveInputOp::PointerScroll { .. } => return at,
            _ => {}
        }
    }
    None
}

impl Visto {
    /// The field of the list at `at`. It may have the keyboard already, as in a talk that opens ready to write: a plain click there only puts
    /// the caret, and a line that clicks and writes would be held back at each picture anew.
    fn campo_em(&self, at: (f64, f64)) -> Option<Campo> {
        let field = self.cena.as_ref()?.elements_at(at.0, at.1).into_iter().next().filter(|e| e.is_editable())?;
        self.olhar.as_ref().map(|_| (field.obj.clone(), field.name.clone()))
    }
}

/// What is known already of the window that `vai` is for, so that nobody has to read it once more for the question. For a key or a text it is
/// what has the keyboard, as [`deixa`] found it right before this. For the pointer it is the list of the picture, and only until something
/// went out: a click gives the keyboard to another field, and may put another button in the same place.
pub(crate) async fn leitura(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Option<Arc<Scene>> {
    let (janela, points) = match vai {
        Vai::Entrada { ops, janela, .. } => (*janela, ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. }))),
        Vai::Arrasto { janela, .. } => (*janela, true),
        Vai::Texto { janela, .. } => (*janela, false),
        _ => return None,
    };
    let st = shared.lock().await;
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(janela))?;
    if points {
        return visto.cena.clone().filter(|_| !visto.saiu);
    }
    let window = st.wm_state.windows.iter().find(|w| w.id == janela)?;
    visto.lido.as_ref()?.em_cena(window).map(Arc::new)
}

/// The address of the page in the window `id`, as it was found right before the act that is about to go out.
pub(crate) fn page_of(st: &SharedState, id: &str) -> Option<String> {
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(id))?;
    visto.lido.as_ref()?.address().map(String::from)
}

/// The address of the page in `id` when the model saw it, for what goes out without a look at the page, as a key that only goes with others.
pub(crate) fn page_in_the_picture(st: &SharedState, id: &str) -> Option<String> {
    let visto = st.visto.as_ref().filter(|visto| visto.turn == st.turns && visto.janela.as_deref() == Some(id))?;
    visto.olhar.as_ref()?.address().map(String::from)
}

/// The same, with the controls in hand since then: to get them may have taken a while. Then it goes.
pub(crate) async fn ainda(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>, since: Instant) -> Result<(), String> {
    if since.elapsed() > AT_ONCE {
        deixa(shared, vai, de).await?;
    }
    if matches!(vai, Vai::Entrada { ops, .. } if acts_as_it_goes_down(ops)) && !matches!(de, De::Cena | De::TextoDaCena(_) | De::Larga(_)) {
        de_perto(shared, vai, de).await?;
    }
    sai(&mut *shared.lock().await, vai, de);
    Ok(())
}

/// Whether `ops` are an Enter or a Tab, in a text or by itself, with Ctrl or Shift or without. A button takes these when they go down, so nothing can
/// be done about one any more, as `direct.rs` does about a space.
fn acts_as_it_goes_down(ops: &[DiveInputOp]) -> bool {
    use lume_dive_core::keys;
    matches!(ops, [DiveInputOp::KeyCombo { keys }] if keys.split_last().is_some_and(|(last, held)| {
        ["Return", "KP_Enter", "Tab"].contains(&last.as_str()) && held.iter().all(|key| keys::is_ctrl(key) || keys::is_shift(key) || ["ctrl", "shift"].contains(&key.to_lowercase().as_str()))
    }))
}

const APART: Duration = Duration::from_millis(20);

/// The last thing before such a key goes out. To read a window takes a while, and a box that comes up meanwhile is not in it: this asks only whether
/// one did and whether the keyboard is where it was. If not, all is read anew. One that does not say so in time gets no key.
///
/// A browser tells of a box some time after it opened: of 122 that it did not tell of at first, half were 2 ms old and three were 15. So this look
/// begins no sooner than [`APART`] after the one before it was over, and the key goes as soon as it is. When that one began does not serve: it may
/// begin late, and what is between the two is less.
async fn de_perto(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>) -> Result<(), String> {
    const TRIES: usize = 3;
    for _ in 0..TRIES {
        let (client, read) = {
            let st = shared.lock().await;
            (st.scene_client.clone(), st.visto.as_ref().filter(|visto| visto.turn == st.turns).and_then(|visto| visto.lido.clone().zip(visto.leu)))
        };
        // The app tells nothing of itself.
        let Some((lido, (_, read_at))) = read else { return Ok(()) };
        tokio::time::sleep_until((read_at + APART).into()).await;
        let began = Instant::now();
        let is_so = client.is_as_it_was(&lido).await;
        let ended = Instant::now();
        trace::emit("direct.last_look", json!({ "same": is_so, "us": (ended - began).as_micros() as u64 }));
        match is_so {
            Some(true) => {
                if let Some(visto) = &mut shared.lock().await.visto {
                    visto.perto = Some((began, ended));
                }
                return Ok(());
            }
            Some(false) => deixa(shared, vai, de).await?,
            None => return Err(Mudou::Calado.says()),
        }
    }
    Err(Mudou::Calado.says())
}

/// Writes down how old what was known is by the time that such a key went out, at `sent`: a box that came up in between got it.
pub(crate) async fn saiu_a_tecla(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp], sent: Instant) {
    if !acts_as_it_goes_down(ops) {
        return;
    }
    let Some((leu, perto)) = shared.lock().await.visto.as_mut().map(|visto| (visto.leu, visto.perto.take())) else { return };
    let before = |at: Instant| sent.saturating_duration_since(at).as_micros() as u64;
    trace::emit(
        "direct.key_out",
        json!({
            "read_began_us": leu.map(|(began, _)| before(began)), "read_ended_us": leu.map(|(_, ended)| before(ended)), "look_began_us": perto.map(|(began, _)| before(began)), "look_ended_us": perto.map(|(_, ended)| before(ended)),
            "out_ago_us": sent.elapsed().as_micros() as u64,
        }),
    );
}

/// Whether `vai` may go out by what is on the screen right now. It is asked again before each part of a text and each stroke of a scene.
pub(crate) async fn deixa(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>) -> Result<(), String> {
    let began = Instant::now();
    let went = compara(shared, vai, de).await;
    let took = began.elapsed();
    // What it costs. The parts of a text and the strokes of a scene are many, and only the slow ones are told.
    if went.is_ok() && (matches!(de, De::Ia) || took > Duration::from_millis(5)) {
        trace::emit("direct.checked", json!({ "us": took.as_micros() as u64, "part": !matches!(de, De::Ia) }));
    }
    if let Err(mudou) = went {
        trace::emit("direct.changed", json!({ "what": mudou.name(), "ms": began.elapsed().as_millis() as u64 }));
        return Err(mudou.says());
    }
    Ok(())
}

/// A text is asked about as a whole first, and each key in it by itself.
fn toma(vai: &Vai<'_>) -> Toma {
    match vai {
        Vai::Texto { .. } => Toma::Letras,
        Vai::Entrada { ops, .. } if !ops.is_empty() && ops.iter().all(|op| matches!(op, DiveInputOp::TypeText { .. })) => Toma::Letras,
        Vai::Entrada { ops, presas, .. } if is_a_break(ops) && presas.teclas.is_empty() => Toma::Enter,
        Vai::Entrada { ops, .. } if aperta(ops).is_none() => Toma::Nada,
        _ => Toma::Clique,
    }
}

async fn compara(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>) -> Result<(), Mudou> {
    let is_scene = matches!(de, De::Cena | De::TextoDaCena(_));
    let takes = match vai {
        Vai::Entrada { ops, .. } if matches!(de, De::Texto(_)) && is_a_space(ops) => Toma::Letras,
        _ => toma(vai),
    };
    let at = match vai {
        Vai::Entrada { ops, presas, .. } if is_harmless(ops, presas) => return Ok(()),
        // It is for what nobody saw, and that is why.
        Vai::Entrada { ops, .. } if matches!(de, De::Larga(_)) && is_a_way_out(ops) => return Ok(()),
        Vai::Entrada { ops, presas, .. } if presas.com_atalho() && matches!(de, De::Texto(_)) && is_a_space(ops) => return Err(Mudou::Presa),
        Vai::Entrada { ops, presas, .. } if presas.com_atalho() && ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { .. })) => return Err(Mudou::Presa),
        Vai::Texto { presas, .. } if presas.com_atalho() => return Err(Mudou::Presa),
        Vai::Entrada { ops, .. } => aperta(ops),
        Vai::Arrasto { pontos, .. } => pontos.first().copied(),
        Vai::Texto { .. } | Vai::Cena { .. } => None,
        // By their name, and not by what is on the screen. The one that is only called the one in front is asked about where that is found out.
        Vai::Janela(_) | Vai::Programa { .. } | Vai::Mata { .. } | Vai::Brilho => return Ok(()),
    };
    let (janela, cena, olhar, foto, preso, beside) = {
        let st = shared.lock().await;
        let Some(visto) = st.visto.as_ref().filter(|visto| visto.turn == st.turns) else {
            // What the Dive itself puts in order before the first picture. And the acts that a test tries by themselves.
            return if is_scene || cfg!(test) { Ok(()) } else { Err(Mudou::NuncaVisto) };
        };
        (visto.janela.clone(), visto.cena.clone(), visto.olhar.clone(), visto.foto.clone(), visto.preso.clone(), visto.beside)
    };
    if is_scene && preso.is_some() {
        return Err(Mudou::Ato);
    }
    let keeps = |st: &mut SharedState, now: &Option<Olhar>| {
        if let Some(visto) = &mut st.visto {
            visto.lido.clone_from(now);
        }
    };
    keeps(&mut *shared.lock().await, &None);
    // Once the field is proved the rest is asked as ever: a click that comes next is on something else.
    let is_proved = preso.is_some();
    let began = Instant::now();
    let (now, wm, client) = match preso {
        Some(preso) => prova(shared, &janela, olhar.as_ref(), &preso.campo.ok_or(Mudou::Ato)?, takes).await?,
        None => agora(shared, &janela, olhar.as_ref()).await?,
    };
    {
        let mut st = shared.lock().await;
        keeps(&mut *st, &now);
        if let Some(visto) = &mut st.visto {
            // Where it was asked for more than once nobody knows here when the last time began.
            visto.leu = now.as_ref().map(|_| (if is_proved { Instant::now() } else { began }, Instant::now()));
        }
    }
    if let (Some(was), Some(now), false) = (&olhar, &now, is_proved) {
        was.compara(now, is_scene, takes, beside)?;
        if at.is_none() && !is_scene && !was.same_keyboard(now) {
            return Err(Mudou::Foco);
        }
    }
    let Some(at) = at else {
        // An app that tells nothing of itself has only its looks. In the middle of a text they change by the text.
        let is_part = matches!((vai, de), (Vai::Entrada { .. }, De::Texto(_)));
        if olhar.is_some() || is_scene || is_part || janela.is_none() {
            return Ok(());
        }
        let Some(w) = daemon::in_front(&wm) else { return Err(Mudou::Janela) };
        let rect = lume_dive_lines::scene::Rect { x: w.x.into(), y: w.y.into(), w: w.width.into(), h: w.height.into() };
        return parece(shared, foto, Mudou::Imagem, |was, now| was.is_alike(now, rect)).await;
    };
    lands(shared, at, &cena, &foto, &wm, &client).await?;
    // What is dragged is let go of over something too.
    if let Vai::Arrasto { pontos, .. } = vai
        && !is_scene
        && let Some(to) = pontos.last().copied().filter(|to| *to != at)
    {
        lands(shared, to, &cena, &foto, &wm, &client).await?;
    }
    Ok(())
}

/// Whether what is at `at` is what the model saw there.
async fn lands(shared: &Arc<Mutex<SharedState>>, at: (f64, f64), cena: &Option<Arc<Scene>>, foto: &Option<Arc<CapturedFrame>>, wm: &lume_wm::WmState, client: &crate::scene::SceneClient) -> Result<(), Mudou> {
    if let Some(cena) = cena
        && let Some(element) = cena.elements_at(at.0, at.1).into_iter().next()
    {
        // Where it is now is still under the point that was meant.
        if !matches!(client.still(cena, element, wm, false).await, Still::There { rect, .. } if rect.contains(at.0, at.1)) {
            return Err(Mudou::Alvo);
        }
        let listas = { shared.lock().await.visto.as_ref().map(|visto| visto.listas.clone()).unwrap_or_default() };
        let mut viu = listas.1.as_ref().map_or(Viu::NaoDiz, |now| now.viu(listas.0.as_ref(), element, at));
        if let (Viu::Mesmo, Some(list)) = (viu, listas.1.as_ref().filter(|list| list.asks_for_the_line(element))) {
            viu = list.same_line(element, client.lines_of(&[element], LINE_IN).await.get(&element.obj).map(String::as_str));
        }
        return match viu {
            Viu::Mesmo => Ok(()),
            Viu::Outro => Err(Mudou::Alvo),
            Viu::NaoDiz => {
                let Some(w) = daemon::in_front(wm) else { return Err(Mudou::Janela) };
                // All of its line, as wide as the window.
                let (high, middle) = (element.rect.h.max(24.0), element.rect.center().1);
                let line = lume_dive_lines::scene::Rect { x: w.x.into(), y: middle - high / 2.0, w: w.width.into(), h: high };
                parece(shared, foto.clone(), Mudou::Alvo, |was, now| was.is_still(now, line, at)).await
            }
        };
    }
    // Nothing of the list is there, so the picture has to tell.
    parece(shared, foto.clone(), Mudou::Lugar, |was, now| was.is_alike_around(now, at)).await
}

/// Whether the screen looks as in the picture, by `is`.
async fn parece(shared: &Arc<Mutex<SharedState>>, foto: Option<Arc<CapturedFrame>>, not: Mudou, is: impl Fn(&Photo, &Photo) -> bool) -> Result<(), Mudou> {
    let foto = foto.ok_or(not)?;
    let now = crate::direto::photo_now(shared).await.ok_or(Mudou::Calado)?;
    if foto.base64 == now.base64 {
        return Ok(());
    }
    let (was, now) = tokio::join!(Photo::of((*foto).clone()), Photo::of(now));
    if was.zip(now).is_some_and(|(was, now)| is(&was, &now)) { Ok(()) } else { Err(not) }
}

/// The same after the user said yes: the window that the act is for has to come back to the front first. The time only ends the wait.
pub(crate) async fn volta(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>, de: De<'_>) -> Result<(), String> {
    const BACK_IN: Duration = Duration::from_millis(1500);
    let by = Instant::now() + BACK_IN;
    loop {
        match compara(shared, vai, de).await {
            Err(Mudou::Janela | Mudou::Foco) if Instant::now() < by => tokio::time::sleep(NEXT).await,
            Ok(()) => return stands_as_asked(shared, vai).await.map_err(after_a_yes),
            Err(_) => return deixa(shared, vai, de).await.map_err(after_a_yes),
        }
    }
}

/// Where nothing is said about a button that is the only one of its name, the yes is for what is drawn about it. The words around it were
/// compared with the question already.
async fn stands_as_asked(shared: &Arc<Mutex<SharedState>>, vai: &Vai<'_>) -> Result<(), String> {
    let Some(at) = (match vai {
        Vai::Entrada { ops, .. } => aperta(ops),
        _ => None,
    }) else {
        // A page that told nothing when the user was asked, and has an address now, may be another one.
        let (window, wm, client) = {
            let st = shared.lock().await;
            let was_silent = matches!(vai, Vai::Entrada { .. } | Vai::Texto { .. }) && st.visto.as_ref().is_some_and(|visto| visto.olhar.is_none());
            let window = daemon::in_front(&st.wm_state).filter(|w| was_silent && crate::actions::is_browser(&w.app_id)).cloned();
            (window, st.wm_state.clone(), st.scene_client.clone())
        };
        let Some(window) = window else { return Ok(()) };
        let page = tokio::time::timeout(LETTERS_IN, client.page_in(&window, &wm)).await.ok().flatten();
        return if page.is_some() { Err(Mudou::Pagina.says()) } else { Ok(()) };
    };
    let (cena, foto, client) = {
        let st = shared.lock().await;
        let Some(visto) = &st.visto else { return Ok(()) };
        (visto.cena.clone(), visto.foto.clone(), st.scene_client.clone())
    };
    let Some(element) = cena.as_ref().and_then(|cena| cena.elements_at(at.0, at.1).into_iter().next().cloned()) else { return Ok(()) };
    let says = |around: crate::scene::Surroundings| !around.near.is_empty() || !around.inside.is_empty();
    if element.is_editable() || client.lines_of(&[&element], LINE_IN).await.contains_key(&element.obj) || client.text_around(&element).await.is_some_and(says) {
        return Ok(());
    }
    parece(shared, foto, Mudou::Lugar, |was, now| was.is_alike_around(now, at)).await.map_err(Mudou::says)
}

/// `why` nothing went out, for all that the user said yes. [`direto`](crate::direto) counts how often that was so.
fn after_a_yes(why: String) -> String {
    if why.contains(crate::confirm::CHANGED) { why } else { format!("{}: {why}", crate::confirm::CHANGED) }
}

/// What is there now, when the window in front is still `janela`.
async fn agora(shared: &Arc<Mutex<SharedState>>, janela: &Option<String>, was: Option<&Olhar>) -> Result<(Option<Olhar>, lume_wm::WmState, crate::scene::SceneClient), Mudou> {
    let there = async || {
        refresh_windows(shared).await;
        let st = shared.lock().await;
        (st.wm_state.clone(), st.scene_client.clone())
    };
    let (wm, client) = there().await;
    if daemon::in_front(&wm).map(|w| &w.id) != janela.as_ref() {
        return Err(Mudou::Janela);
    }
    let Some(was) = was else { return Ok((None, wm, client)) };
    let now = client.olha_de_novo(was).await.ok_or(Mudou::Calado)?;
    // That took a while.
    let (wm, client) = there().await;
    if daemon::in_front(&wm).map(|w| &w.id) != janela.as_ref() {
        return Err(Mudou::Janela);
    }
    Ok((Some(now), wm, client))
}

/// The one way on after an act without a new picture: the click was on `campo`, and that has the keyboard now, in the same page. Then what comes
/// next is for it.
async fn prova(shared: &Arc<Mutex<SharedState>>, janela: &Option<String>, was: Option<&Olhar>, campo: &Campo, takes: Toma) -> Result<(Option<Olhar>, lume_wm::WmState, crate::scene::SceneClient), Mudou> {
    let was = was.ok_or(Mudou::Ato)?;
    let by = Instant::now() + FOCUS_IN;
    loop {
        let (now, wm, client) = agora(shared, janela, Some(was)).await?;
        let now = now.ok_or(Mudou::Calado)?;
        was.compara(&now, false, takes, false)?;
        if now.is_only_in(&campo.0, &campo.1) {
            let mut st = shared.lock().await;
            if let Some(visto) = &mut st.visto {
                (visto.preso, visto.olhar) = (None, Some(now.clone().without_new_menus(was)));
            }
            return Ok((Some(now), wm, client));
        }
        if Instant::now() >= by {
            return Err(Mudou::Ato);
        }
        tokio::time::sleep(NEXT).await;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn what_may_change_the_screen_is_told_by_what_it_does() {
        use lume_wm::DiveMouseButton::{Left, Right};
        let click = |button, count| DiveInputOp::PointerClick { x: Some(1.0), y: Some(2.0), button, count };
        let key = |name: &str, pressed| DiveInputOp::KeySym { keysym: name.into(), pressed };
        let combo = |keys: &[&str]| DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() };
        let text = || DiveInputOp::TypeText { text: "oi".into() };
        for (op, wanted) in [
            (click(Left, 1), Some(Some((1.0, 2.0)))),
            (click(Left, 2), Some(None)),
            (click(Right, 1), Some(None)),
            (combo(&["Return"]), Some(None)),
            (combo(&["ctrl", "a"]), Some(None)),
            (key("Return", true), Some(None)),
            (key("Shift_L", true), None),
            (key("Return", false), None),
            (text(), None),
            (DiveInputOp::PointerMoveAbs { x: 1.0, y: 2.0 }, None),
            (DiveInputOp::PointerScroll { dx: 0.0, dy: 3.0 }, Some(None)),
        ] {
            assert_eq!(muda(std::slice::from_ref(&op), &Presas::default()), wanted, "{op:?}");
        }
        let (none, held) = (Presas::default(), Presas { teclas: vec!["Control_L".into()], ..Presas::default() });
        let harmless = |ops: &[DiveInputOp]| is_harmless(ops, &none);
        assert!(harmless(&[DiveInputOp::PointerMoveAbs { x: 1.0, y: 2.0 }, key("a", false)]) && !harmless(&[text()]) && harmless(&[key("Shift_L", true)]) && !harmless(&[key("Return", true)]));
        // Ctrl with the wheel makes the page larger, and with a click opens another tab.
        let wheel = [DiveInputOp::PointerScroll { dx: 0.0, dy: 3.0 }];
        assert!(harmless(&wheel) && !is_harmless(&wheel, &held) && muda(&wheel, &held) == Some(None) && muda(&[click(Left, 1)], &held) == Some(None));
        assert_eq!(aperta(&[DiveInputOp::PointerMoveAbs { x: 5.0, y: 6.0 }, DiveInputOp::PointerButton { button: Left, pressed: true }]), Some((5.0, 6.0)));
    }

    use crate::porta;
    use crate::scene::Element;
    use crate::scene::tests::{element, mostra};
    use lume_wm::DiveMouseButton::Left;
    use lume_wm::{WmState, WmWindow};

    const SITE: Option<&str> = Some("https://site.com/a");

    fn campo() -> Element {
        Element { role: "entry", states: 1 << crate::scene::STATE_EDITABLE, ..element("Nome", 100.0, 100.0, false) }
    }

    fn botao() -> Element {
        element("Salvar", 100.0, 200.0, false)
    }

    fn janelas(front: &str) -> WmState {
        janelas_de("firefox", front)
    }

    fn janelas_de(app: &str, front: &str) -> WmState {
        let window = |id: &str| daemon::tests::window(id, app, (0, 0, 800, 600), id == front);
        WmState { windows: vec![window("1"), window("2")], focused_window: Some(front.into()), ..WmState::default() }
    }

    pub(crate) type Tela = Arc<std::sync::Mutex<Option<Olhar>>>;

    /// A window with a field and a button, as the model has seen it. What it shows from then on is what is put in the second.
    pub(crate) async fn vista(name: &str, was: Option<Olhar>) -> (Arc<Mutex<SharedState>>, Tela, std::path::PathBuf, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        vista_de("firefox", name, was).await
    }

    /// The same with windows of `app`.
    pub(crate) async fn vista_de(app: &str, name: &str, was: Option<Olhar>) -> (Arc<Mutex<SharedState>>, Tela, std::path::PathBuf, Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        let (sock, seen) = daemon::tests::fake_comp(&format!("trava-{name}"), "ok");
        let shared = daemon::tests::acting(&sock);
        shared.lock().await.wm_state = janelas_de(app, "1");
        daemon::tests::after_inputs(&sock, 0, janelas_de(app, "1"));
        let tela: Tela = Arc::new(std::sync::Mutex::new(was));
        let shows = Arc::clone(&tela);
        crate::scene::tests::OLHAR.set(Some(Box::new(move |_| shows.lock().unwrap().clone())));
        let win: WmWindow = janelas_de(app, "1").windows[0].clone();
        let mut cena = Scene::empty(1, Some(&win), "");
        cena.elements = vec![campo(), botao()];
        let antes = Antes::le(&shared).await;
        let cena = Arc::new(cena);
        Visto::de(&shared, antes, Some(Arc::clone(&cena)), Some(CapturedFrame { base64: "a".into(), ..CapturedFrame::default() })).await;
        let list = Lista::de(&shared, cena).await;
        Visto::com_listas(&shared, Some(list.clone()), Some(list)).await;
        (shared, tela, sock, seen)
    }

    pub(crate) async fn vai(shared: &Arc<Mutex<SharedState>>, ops: &[DiveInputOp]) -> Result<(), String> {
        let presas = shared.lock().await.presas.clone();
        let vai = Vai::Entrada { ops, presas: &presas, janela: "1" };
        porta::passes(shared, &vai).await?;
        ainda(shared, &vai, De::Ia, Instant::now()).await
    }

    fn click(on: &Element) -> [DiveInputOp; 1] {
        let (x, y) = on.rect.center();
        [DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: Left, count: 1 }]
    }

    fn tecla(keys: &[&str]) -> [DiveInputOp; 1] {
        [DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }]
    }

    fn texto() -> [DiveInputOp; 1] {
        [DiveInputOp::TypeText { text: "oi".into() }]
    }

    /// The address that was read right before an act of a scene is the one that counts, and nobody is asked for it again.
    #[tokio::test]
    async fn a_scene_goes_by_the_address_that_was_just_read() {
        for (address, asked_anew, goes) in [("https://excalidraw.com/", false, true), ("https://excalidraw.com.outro.net/", true, false)] {
            let (shared, ..) = vista(&format!("address-{goes}"), Some(mostra("1", Some(address), Some(&campo()), &[]))).await;
            shared.lock().await.config.asks = lume_dive_core::config::Asks::Always;
            crate::scene::tests::ON_THE_BOARD.set(asked_anew);
            let went = porta::passes(&shared, &Vai::Cena { janela: "1" }).await;
            crate::scene::tests::ON_THE_BOARD.set(true);
            assert_eq!(went.is_ok(), goes, "{address}");
        }
    }

    /// Whether the screen changes at once, late or never, nothing goes out after an act that may change it.
    #[tokio::test]
    async fn nothing_follows_an_act_that_may_change_the_screen() {
        let still = || mostra("1", SITE, Some(&campo()), &[]);
        for (name, act) in [("click", click(&botao())), ("enter", tecla(&["Return"])), ("ctrl-l", tecla(&["ctrl", "l"])), ("ctrl-tab", tecla(&["ctrl", "Tab"])), ("save", tecla(&["ctrl", "s"])), ("paste", tecla(&["ctrl", "v"])), ("up", tecla(&["Up"])), ("down-a-page", tecla(&["Page_Down"])), ("space", tecla(&["space"]))] {
            for ms in [0, 50, 700] {
                let (shared, ..) = vista_de("google-chrome", &format!("{name}-{ms}"), Some(still())).await;
                assert!(vai(&shared, &act).await.is_ok(), "{name}");
                tokio::time::sleep(Duration::from_millis(ms)).await;
                for next in [texto(), tecla(&["Return"]), click(&botao()), click(&campo())] {
                    assert!(vai(&shared, &next).await.is_err_and(|why| why.contains("may have changed the screen")), "{name} {ms} {next:?}");
                }
                // To let go goes out always, and to look around does no harm.
                assert!(vai(&shared, &[DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed: false }]).await.is_ok());
                assert!(vai(&shared, &[DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 }]).await.is_ok());
                assert!(esta_preso(&*shared.lock().await));
            }
        }
        let (shared, ..) = vista("window", Some(still())).await;
        for act in [lume_wm::WmAction::FocusWindow { id: "2".into() }, lume_wm::WmAction::CloseWindow { id: "2".into() }] {
            assert!(porta::passes(&shared, &Vai::Janela(&act)).await.is_ok(), "another window by its name");
            assert!(vai(&shared, &texto()).await.is_err());
        }
    }

    /// The lists tell the old places of a page that was just scrolled, before and after, so they would find nothing wrong with the next click.
    /// Another turn of the wheel goes out, and so does the pointer.
    #[tokio::test]
    async fn after_the_wheel_only_the_wheel_goes_out() {
        let still = || mostra("1", SITE, Some(&campo()), &[]);
        let wheel = [DiveInputOp::PointerMoveAbs { x: 100.0, y: 200.0 }, DiveInputOp::PointerScroll { dx: 0.0, dy: 900.0 }];
        let (shared, ..) = vista("wheel", Some(still())).await;
        assert!(vai(&shared, &wheel).await.is_ok() && vai(&shared, &wheel).await.is_ok() && vai(&shared, &[DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 }]).await.is_ok());
        for next in [click(&botao()), click(&campo()), texto(), tecla(&["Return"])] {
            assert!(vai(&shared, &next).await.is_err_and(|why| why.contains("may have changed the screen")), "{next:?}");
        }
        let presas = Presas::default();
        let (from, to) = (botao().rect.center(), (400.0, 400.0));
        let drag = Vai::Arrasto { pontos: &[from, to], presas: &presas, janela: "1" };
        assert!(porta::passes(&shared, &drag).await.is_err_and(|why| why.contains("may have changed the screen")));
        // With the next picture the click is for what is there.
        let (cena, (before, now)) = shared.lock().await.visto.as_ref().map(|seen| (seen.cena.clone(), seen.listas.clone())).unwrap();
        let antes = Antes::le(&shared).await;
        Visto::de(&shared, antes, cena, Some(CapturedFrame { base64: "a".into(), ..CapturedFrame::default() })).await;
        Visto::com_listas(&shared, before, now).await;
        assert_eq!(vai(&shared, &click(&botao())).await, Ok(()));
    }

    /// Super alone opens the launcher, and Alt alone a menu, and both of them do it as they go up.
    #[tokio::test]
    async fn a_key_that_opens_something_as_it_goes_up_holds_back_the_rest() {
        let key = |name: &str, pressed| DiveInputOp::KeySym { keysym: name.into(), pressed };
        let around = || DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 };
        for (name, sends, goes) in [
            ("super", vec![vec![key("Super_L", true)], vec![key("Super_L", false)]], false),
            ("super-together", vec![vec![key("Super_L", true), key("Super_L", false)]], false),
            ("super-and-the-pointer", vec![vec![key("Super_L", true)], vec![around()], vec![key("Super_L", false)]], false),
            ("alt", vec![vec![key("Alt_L", true)], vec![key("Alt_L", false)]], false),
            ("alt-together", vec![vec![key("Alt_L", true), key("Alt_L", false)]], false),
            ("alt-and-the-pointer", vec![vec![key("Alt_L", true)], vec![around()], vec![key("Alt_L", false)]], false),
            ("alt-with-shift", vec![vec![key("Alt_L", true)], vec![key("Shift_L", true)], vec![key("Shift_L", false)], vec![key("Alt_L", false)]], false),
            ("press-super", vec![tecla(&["Super_L"]).to_vec()], false),
            ("press-alt", vec![tecla(&["Alt_L"]).to_vec()], false),
            ("ctrl", vec![vec![key("Control_L", true)], vec![key("Control_L", false)]], true),
            ("shift", vec![vec![key("Shift_L", true)], vec![key("Shift_L", false)]], true),
        ] {
            let (shared, ..) = vista(&format!("goes-up-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            for ops in &sends {
                assert!(vai(&shared, ops).await.is_ok(), "{name}: {ops:?}");
                shared.lock().await.presas.follows(ops);
            }
            assert!(shared.lock().await.presas.teclas.is_empty(), "{name}");
            let went = vai(&shared, &texto()).await;
            assert_eq!(went.is_ok(), goes, "{name}: {went:?}");
            assert!(goes || went.is_err_and(|why| why.contains("may have changed the screen")), "{name}");
        }
        // What went out while it was held was what it was for, and to let go of it opens nothing more.
        let used = |op: DiveInputOp| {
            let mut held = Presas::default();
            held.follows(&[key("Alt_L", true), op]);
            muda(&[key("Alt_L", false)], &held)
        };
        assert_eq!([used(DiveInputOp::PointerButton { button: Left, pressed: true }), used(click(&botao())[0].clone()), used(DiveInputOp::PointerScroll { dx: 0.0, dy: 3.0 })], [None; 3]);
        assert_eq!(used(around()), Some(None));
        // Held anew it is alone again.
        let mut held = Presas::default();
        held.follows(&[key("Alt_L", true), click(&botao())[0].clone(), key("Alt_L", false), key("Alt_L", true)]);
        assert_eq!(muda(&[key("Alt_L", false)], &held), Some(None));
    }

    /// The same from the lines of the model to lume-comp: the text was for the window, and the launcher would have got it.
    #[tokio::test]
    async fn a_line_that_lets_go_of_super_ends_what_the_reply_does() {
        for (name, wanted) in [("super", 2), ("alt", 2), ("shift", 3)] {
            let reply = format!("hold {name}\nrelease {name}\ntype \"oi\"\n");
            let name = format!("trava-solta-{name}");
            let (cli, mind) = crate::direct::tests::writes(&name, &[&[reply.as_str()], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"]], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "escreve oi", mind).await;
            crate::scene::tests::OLHAR.set(Some(Box::new(|id| Some(mostra(id, SITE, Some(&campo()), &[])))));
            let (_, _, summary) = crate::direto::tests::ends(&shared, task).await;
            crate::scene::tests::OLHAR.take();
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert_eq!(daemon::tests::inputs(&seen), wanted, "{name}: {summary}: {asked}");
            assert_eq!(asked.lines().nth(1).unwrap().contains("every command of your last reply ran"), wanted == 3, "{name}: {asked}");
        }
    }

    #[tokio::test]
    async fn a_click_on_a_field_is_proved_by_the_keyboard_in_it() {
        let on = |campo: Option<&Element>, page: Option<&str>, caixas: &[&str]| Some(mostra("1", page, campo, caixas));
        let anew = Element { name: "Senha".into(), ..campo() };
        for (name, was, then, goes) in [
            ("comes", on(None, SITE, &[]), on(Some(&campo()), SITE, &[]), true),
            ("from-another", on(Some(&botao()), SITE, &[]), on(Some(&campo()), SITE, &[]), true),
            ("never", on(None, SITE, &[]), on(None, SITE, &[]), false),
            // a talk that opens ready to write
            ("had-it", on(Some(&campo()), SITE, &[]), on(Some(&campo()), SITE, &[]), true),
            ("had-it-and-lost-it", on(Some(&campo()), SITE, &[]), on(Some(&botao()), SITE, &[]), false),
            ("had-it-other-page", on(Some(&campo()), SITE, &[]), on(Some(&campo()), Some("https://site.com/b"), &[]), false),
            ("had-it-with-a-box", on(Some(&campo()), SITE, &[]), on(Some(&campo()), SITE, &["/box"]), false),
            ("other-page", on(None, SITE, &[]), on(Some(&campo()), Some("https://site.com/b"), &[]), false),
            ("with-a-box", on(None, SITE, &[]), on(Some(&campo()), SITE, &["/box"]), false),
            // the same object is another field by now
            ("other-name", on(None, SITE, &[]), on(Some(&anew), SITE, &[]), false),
            ("silent", on(None, SITE, &[]), None, false),
            ("never-told", None, on(Some(&campo()), SITE, &[]), false),
        ] {
            let (shared, tela, ..) = vista(&format!("field-{name}"), was).await;
            if name != "never-told" {
                assert!(vai(&shared, &click(&campo())).await.is_ok(), "{name}");
            } else {
                sai(&mut *shared.lock().await, &Vai::Entrada { ops: &click(&campo()), presas: &Presas::default(), janela: "1" }, De::Ia);
            }
            // One that had it already shows nothing to wait for.
            let late = if name.starts_with("had-it") { 0 } else { 100 };
            if late == 0 {
                *tela.lock().unwrap() = then;
            } else {
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(late)).await;
                    *tela.lock().unwrap() = then;
                });
            }
            let began = Instant::now();
            let went = vai(&shared, &texto()).await;
            assert_eq!(went.is_ok(), goes, "{name}: {went:?}");
            assert!(began.elapsed() < Duration::from_millis(900), "{name}");
            if goes {
                assert!(vai(&shared, &tecla(&["Return"])).await.is_ok(), "{name}: the Enter for that text");
                assert!(vai(&shared, &texto()).await.is_err(), "{name}: and nothing after it");
            }
        }
    }

    /// To select, to move and to erase in a field holds back nothing that goes on in the same one.
    #[tokio::test]
    async fn the_keys_that_edit_a_field_go_on_only_in_that_field() {
        let on = |campo: Option<&Element>, page: Option<&str>, caixas: &[&str]| Some(mostra("1", page, campo, caixas));
        let anew = Element { name: "Senha".into(), ..campo() };
        let was = || on(Some(&campo()), SITE, &[]);
        let keys = [&["ctrl", "a"][..], &["ctrl", "End"], &["shift", "Home"], &["ctrl", "shift", "Left"], &["BackSpace"], &["ctrl", "z"]];
        for (i, key) in keys.iter().enumerate() {
            let (shared, ..) = vista(&format!("edit-{i}"), was()).await;
            assert!(vai(&shared, &tecla(key)).await.is_ok(), "{key:?}");
            assert!(vai(&shared, &tecla(&["ctrl", "a"])).await.is_ok(), "{key:?}: another one");
            assert!(vai(&shared, &texto()).await.is_ok(), "{key:?}: the text");
            assert!(vai(&shared, &tecla(&["ctrl", "s"])).await.is_ok(), "{key:?}: the one that ends it");
            assert!(vai(&shared, &texto()).await.is_err(), "{key:?}: and nothing after that");
        }
        for (name, was, then) in [
            ("page", was(), on(Some(&campo()), Some("https://site.com/b"), &[])),
            ("box", was(), on(Some(&campo()), SITE, &["/box"])),
            ("lost", was(), on(None, SITE, &[])),
            ("other-name", was(), on(Some(&anew), SITE, &[])),
            ("silent", was(), None),
            // the keyboard is in no field: there Backspace goes back a page
            ("no-field", on(Some(&botao()), SITE, &[]), on(Some(&botao()), SITE, &[])),
            ("untold", None, None),
        ] {
            let (shared, tela, ..) = vista(&format!("edit-{name}"), was).await;
            sai(&mut *shared.lock().await, &Vai::Entrada { ops: &tecla(&["BackSpace"]), presas: &Presas::default(), janela: "1" }, De::Ia);
            *tela.lock().unwrap() = then;
            for next in [texto(), tecla(&["ctrl", "a"]), tecla(&["Return"])] {
                assert!(vai(&shared, &next).await.is_err(), "{name}: {next:?}");
            }
        }
        // With a key that is held all of them are something else.
        assert!(!edita(&tecla(&["Left"]), &Presas { teclas: vec!["Alt_L".into()], ..Presas::default() }) && edita(&tecla(&["Left"]), &Presas::default()));
        for keys in [&["ctrl", "shift", "a"][..], &["alt", "Left"], &["a"], &["Down"], &["ctrl", "v"], &["shift", "Delete"], &["super", "a"]] {
            assert!(!edita(&tecla(keys), &Presas::default()), "{keys:?}");
        }
    }

    /// The way that keeps it fast, from the reply of the model to lume-comp: a click on a field, its text and the Enter in one go. The app gives
    /// the field the keyboard only after the click.
    #[tokio::test]
    async fn one_reply_clicks_on_a_field_and_writes_and_sends() {
        let (x, y) = campo().rect.center();
        for (name, first, takes, goes) in [
            ("place", format!("click {} {}\n", x / 2.0, y / 2.0), true, &["pointer_click", "type_text", "key_combo"][..]),
            ("number", "click #1\n".to_string(), true, &["pointer_click", "type_text", "key_combo"]),
            // the click was on the same place, and the field did not take the keyboard
            ("not-taken", "click #1\n".to_string(), false, &["pointer_click"]),
        ] {
            let name = format!("trava-pedido-{name}");
            let (cli, mind) = crate::direct::tests::writes(&name, &[&[&first, "type \"oi\"\npress enter\n"], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"]], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "manda oi", mind).await;
            let mut cena = Scene::empty(1, None, "");
            cena.window_id = "1".into();
            cena.elements = vec![Element { id: 1, ..campo() }];
            crate::actions::tests::describe_screen(Some(cena));
            let sent = Arc::clone(&seen);
            crate::scene::tests::OLHAR.set(Some(Box::new(move |id| {
                let clicked = sent.lock().unwrap().iter().any(|r| r["op"] == "dive_input" && r["ops"].to_string().contains("pointer_click"));
                Some(mostra(id, SITE, Some(&campo()).filter(|_| clicked && takes), &[]))
            })));
            let (_, _, summary) = crate::direto::tests::ends(&shared, task).await;
            crate::scene::tests::OLHAR.take();
            crate::actions::tests::describe_screen(None);
            let went: Vec<String> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).map(|op| op["type"].as_str().unwrap_or_default().to_string()).collect();
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert_eq!(went, goes, "{name}: {summary}: {asked}");
            assert_eq!(asked.lines().nth(1).unwrap().contains("every command of your last reply ran"), takes, "{name}: {asked}");
        }
    }

    /// All the way with the question: a click on a field, its text and Enter in one reply. In the picture the keyboard is in the search, where
    /// Enter sends nothing, so whoever goes by that list lets the one of the form out.
    #[test]
    fn the_enter_of_a_form_waits_for_a_yes_and_the_one_of_a_search_does_not() {
        crate::daemon::tests::stack::stays_within("a form the direct way, with a question", fills_in_a_form);
    }

    async fn fills_in_a_form() {
        use crate::confirm;
        let one_line = 1 << crate::scene::STATE_EDITABLE | 1 << crate::actions::STATE_SINGLE_LINE;
        let search = move || Element { id: 1, role: "entry", states: one_line, page: Some(1.0), ..element("Pesquisar", 100.0, 100.0, false) };
        let form = move || Element { id: 2, role: "entry", states: one_line, page: Some(1.0), ..element("Nome", 100.0, 300.0, false) };
        for (name, on, answer, enters) in [("no", 2, Some(false), 0), ("nobody", 2, None, 0), ("yes", 2, Some(true), 1), ("search", 1, None, 1)] {
            let name = format!("trava-pergunta-{name}");
            let reply = format!("click #{on}\ntype \"Ana\"\npress enter\n");
            let (cli, mind) = crate::direct::tests::writes(&name, &[&[reply.as_str()], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"]], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "escreve Ana", mind).await;
            let mut cards = {
                let mut st = shared.lock().await;
                st.config.asks = lume_dive_core::config::Asks::Always;
                confirm::tests::cards(&st)
            };
            let sent = Arc::clone(&seen);
            // Until the first click the search has it.
            let has = Arc::new(move || {
                let clicked = sent.lock().unwrap().iter().any(|r| r["op"] == "dive_input" && r["ops"].to_string().contains("pointer_click"));
                if clicked && on == 2 { form() } else { search() }
            });
            let now = Arc::clone(&has);
            crate::actions::tests::describe_app(move || {
                let mut cena = Scene::empty(1, None, "");
                (cena.window_id, cena.app_id) = ("1".into(), "firefox".into());
                let with = |field: Element| if field.obj == now().obj { Element { states: field.states | 1 << crate::scene::STATE_FOCUSED, ..field } } else { field };
                cena.elements = vec![with(search()), with(form())];
                cena
            });
            crate::scene::tests::OLHAR.set(Some(Box::new(move |id| Some(mostra(id, SITE, Some(&has()), &[])))));
            crate::scene::tests::ADDRESS.set(SITE);
            crate::scene::tests::SAYS.set(Some(Box::new(|| Some("Ana".into()))));
            let answers = async {
                let Ok(Some((question, says))) = tokio::time::timeout(Duration::from_secs(8), cards.recv()).await else { return false };
                assert!(question.line().starts_with("Envio «Ana» em «Nome»?"), "{name}: {}", question.line());
                if let Some(go) = answer {
                    tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                    says.send(go).unwrap();
                }
                true
            };
            let is_search = on == 1;
            let ((_, _, summary), was_asked) = if is_search {
                (crate::direto::tests::ends(&shared, task).await, false)
            } else {
                tokio::join!(crate::direto::tests::ends(&shared, task), answers)
            };
            crate::scene::tests::OLHAR.take();
            crate::scene::tests::ADDRESS.set(None);
            crate::actions::tests::describe_screen(None);
            let ops: Vec<serde_json::Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect();
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert_eq!(was_asked, !is_search, "{name}: {summary}: {asked}");
            assert_eq!(ops.iter().filter_map(|op| op["text"].as_str()).collect::<String>(), "Ana", "{name}: {summary}: {asked}");
            assert_eq!(ops.iter().filter(|op| op["type"] == "key_combo").count(), enters, "{name}: {summary}: {asked}");
            // What was turned down before it went is neither counted nor in doubt.
            let batches = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").count() as u64;
            assert_eq!(shared.lock().await.sent(), batches, "{name}");
            assert_eq!(summary.contains("eu não fiz este envio"), enters == 0, "{name}: {summary}");
            assert!(enters == 0 || !summary.to_lowercase().contains("confira na tela"), "{name}: {summary}");
        }
        crate::scene::tests::SAYS.take();
    }

    /// A form in one reply, as the model is told to write it: each field gets the keyboard by the click on it. The key that ends it is of a
    /// task that says to send or to save.
    #[tokio::test]
    async fn one_reply_fills_in_a_form_field_after_field() {
        let other = Element { name: "Cidade".into(), role: "entry", states: campo().states, ..element("Cidade", 100.0, 300.0, false) };
        for (name, reply) in [
            ("click", "click #1\ntype \"Ana\"\nclick #2\ntype \"Recife\"\npress enter\n"),
            ("type", "type #1 \"Ana\"\ntype #2 \"Recife\"\npress enter\n"),
            ("edits", "click #1\npress ctrl+a\ntype \"Ana\"\nclick #2\npress end\ntype \"Recife\"\npress ctrl+s\n"),
        ] {
            let edits = name == "edits";
            let name = format!("trava-ficha-{name}");
            let (cli, mind) = crate::direct::tests::writes(&name, &[&[reply], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"]], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "preenche a ficha", mind).await;
            let mut cena = Scene::empty(1, None, "");
            cena.window_id = "1".into();
            cena.elements = vec![Element { id: 1, ..campo() }, Element { id: 2, ..other.clone() }];
            crate::actions::tests::describe_screen(Some(cena));
            let (sent, second) = (Arc::clone(&seen), other.clone());
            crate::scene::tests::OLHAR.set(Some(Box::new(move |id| {
                let clicks = sent.lock().unwrap().iter().filter(|r| r["op"] == "dive_input" && r["ops"].to_string().contains("pointer_click")).count();
                let has = match clicks {
                    0 => None,
                    1 => Some(campo()),
                    _ => Some(second.clone()),
                };
                Some(mostra(id, SITE, has.as_ref(), &[]))
            })));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            crate::scene::tests::OLHAR.take();
            crate::actions::tests::describe_screen(None);
            let ops: Vec<serde_json::Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).collect();
            assert_eq!(ops.iter().filter_map(|op| op["text"].as_str()).collect::<String>(), "AnaRecife", "{name}");
            // A text goes out in parts.
            let mut went: Vec<&str> = ops.iter().map(|op| op["type"].as_str().unwrap_or_default()).collect();
            went.dedup();
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            let one = if edits { &["pointer_click", "key_combo", "type_text"][..] } else { &["pointer_click", "type_text"] };
            assert_eq!(went, [one, one, &["key_combo"]].concat(), "{name}: {summary}: {asked}");
            assert!(ok && asked.lines().count() == 2, "{name}: {summary}");
        }
    }

    /// A talk that opens with the keyboard in its field. The model writes the same line until it ran, as it was held back and nothing on the
    /// picture tells it to write another one: without an end the request never did what it was for.
    #[tokio::test]
    async fn a_field_that_has_the_keyboard_already_is_written_in_at_once() {
        for (name, reply) in [("type", "type #1 \"oi\"\npress enter\n"), ("click", "click #1\ntype \"oi\"\npress enter\n")] {
            let name = format!("trava-pronto-{name}");
            let says = |text: &str| format!("printf '%s\\n' '{}'", serde_json::json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } }));
            let script = format!(
                "n=0\nwhile read -r l; do\nprintf '%s\\n' \"$l\" >> \"$0.asked\"\nn=$((n+1))\nif [ $n -gt 4 ]; then {0}; else case \"$l\" in *'every command of your last reply ran'*) {0};; *) {1};; esac; fi\nprintf '%s\\n' '{{\"type\":\"result\",\"result\":\"\"}}'\ndone\n",
                says("done \"Feito.\"\n"),
                says(reply)
            );
            let cli = crate::model_cli::tests::FakeCli::saying(&name, &script);
            let config = lume_dive_core::config::DiveConfig { enabled: true, claude_bin: Some(cli.bin.clone()), ..Default::default() };
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "manda oi", crate::direct::Mind::Lines { config }).await;
            let mut cena = Scene::empty(1, None, "");
            cena.window_id = "1".into();
            cena.elements = vec![Element { id: 1, ..campo() }];
            crate::actions::tests::describe_screen(Some(cena));
            crate::scene::tests::OLHAR.set(Some(Box::new(|id| Some(mostra(id, SITE, Some(&campo()), &[])))));
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            crate::scene::tests::OLHAR.take();
            crate::actions::tests::describe_screen(None);
            let went: Vec<String> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap_or_default()).map(|op| op["type"].as_str().unwrap_or_default().to_string()).collect();
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            assert_eq!(went, ["pointer_click", "type_text", "key_combo"], "{name}: {summary}: {asked}");
            assert!(ok && asked.lines().count() == 2, "{name}: {summary}");
        }
    }

    #[tokio::test]
    async fn an_act_goes_out_only_on_the_screen_of_the_picture() {
        let on = |campo: Option<&Element>, page: Option<&str>, caixas: &[&str]| Some(mostra("1", page, campo, caixas));
        let moved = Element { rect: crate::scene::Rect { x: 100.0, y: 60.0, w: 40.0, h: 60.0 }, ..campo() };
        let was = || on(Some(&campo()), SITE, &["/menu"]);
        for (name, now, front, keys, clicks) in [
            ("same", was(), "1", true, true),
            // a field that grew with its text
            ("grown", on(Some(&moved), SITE, &["/menu"]), "1", true, true),
            ("menu-gone", on(Some(&campo()), SITE, &[]), "1", true, true),
            ("window", was(), "2", false, false),
            ("page", on(Some(&campo()), Some("https://site.com/b"), &["/menu"]), "1", false, false),
            ("page-untold", on(Some(&campo()), None, &["/menu"]), "1", false, false),
            ("box", on(Some(&campo()), SITE, &["/menu", "/box"]), "1", false, false),
            // the box of one question that asks another by now
            ("other-question", on(Some(&campo()), SITE, &["/menu Excluir B?"]), "1", false, false),
            ("keyboard", on(Some(&botao()), SITE, &["/menu"]), "1", false, true),
            ("no-keyboard", on(None, SITE, &["/menu"]), "1", false, true),
            ("silent", None, "1", false, false),
        ] {
            let (shared, tela, sock, _seen) = vista(&format!("screen-{name}"), was()).await;
            *tela.lock().unwrap() = now;
            daemon::tests::after_inputs(&sock, 0, janelas(front));
            assert_eq!(vai(&shared, &texto()).await.is_ok(), keys, "{name}: text");
            assert_eq!(vai(&shared, &click(&botao())).await.is_ok(), clicks, "{name}: click");
        }
        // One that the model wrote for the picture of an older request.
        let (shared, ..) = vista("older", was()).await;
        shared.lock().await.turns += 1;
        assert!(!esta_preso(&*shared.lock().await), "only a test may go on without a picture");
    }

    /// A field that was used before suggests what was written there, below it and right after the click. Letters go to the field all the same.
    /// A key would choose from the list, so it waits for a picture. A box that opened gets nothing.
    #[tokio::test]
    async fn a_field_that_suggests_takes_letters_and_a_box_takes_nothing() {
        for (name, opens, writes, enter) in [("nothing", &[][..], true, true), ("suggests", &["/lista"][..], true, false), ("none-is-marked", &["/lista-livre"][..], true, true), ("one-is-marked", &["/lista-marcada"][..], true, false), ("box", &["/caixa"][..], false, false)] {
            for has_it in [false, true] {
                let was = mostra("1", SITE, Some(&campo()).filter(|_| has_it), &[]);
                let (shared, tela, _sock, seen) = vista(&format!("suggests-{name}-{has_it}"), Some(was)).await;
                vai(&shared, &click(&campo())).await.unwrap();
                *tela.lock().unwrap() = Some(mostra("1", SITE, Some(&campo()), opens));
                let went = daemon::as_task(&shared, crate::direct::write(&shared, "oi", None, false)).await;
                assert_eq!(went.is_ok(), writes, "{name}: {went:?}");
                assert_eq!(daemon::tests::inputs(&seen), usize::from(writes), "{name}");
                assert_eq!(vai(&shared, &tecla(&["Return"])).await.is_ok(), enter, "{name}: enter");
            }
        }
    }

    /// A box has the keyboard for a while before the app tells of it. What goes out meanwhile is for the box, and that is one part alone: it
    /// does not show up in the field.
    #[tokio::test]
    async fn no_more_than_one_part_of_a_text_goes_to_a_box_that_nobody_tells_of() {
        for (name, tells, most) in [("tells", true, 2), ("does-not-tell", false, usize::MAX)] {
            let was = mostra("1", SITE, Some(&campo()), &[]);
            let (shared, tela, _sock, seen) = vista(&format!("two-letters-{name}"), Some(was)).await;
            let sent = Arc::clone(&seen);
            // The second part and all after it are for the box.
            crate::scene::tests::LETTERS.set(Some(Box::new(move || tells.then(|| 2 * i32::try_from(daemon::tests::inputs(&sent).min(1)).unwrap()))));
            let sent = Arc::clone(&seen);
            let opens = tokio::spawn(async move {
                while daemon::tests::inputs(&sent) < 2 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
                *tela.lock().unwrap() = Some(mostra("1", SITE, Some(&campo()), &["/caixa"]));
            });
            let went = daemon::as_task(&shared, crate::direct::write(&shared, &"ab".repeat(10), None, false)).await;
            opens.abort();
            crate::scene::tests::LETTERS.take();
            assert!(went.is_err() && daemon::tests::inputs(&seen) <= most, "{name}: {went:?}, {} parts", daemon::tests::inputs(&seen));
            assert!(tells || daemon::tests::inputs(&seen) > 2, "{name}: nothing waits for a field that says nothing");
        }
    }

    /// An Enter and a Tab act as they go down, and a window takes a while to be read: what came up meanwhile is seen by a last look, which begins some
    /// time after the reading, however late the app began with that. Nothing else waits for it.
    #[tokio::test]
    async fn a_box_that_comes_up_while_the_window_is_read_gets_no_enter() {
        use crate::scene::tests::{LAST_LOOK, OLHAR};
        #[derive(Clone, Copy, PartialEq)]
        enum Then {
            Same,
            Opens,
            /// A list closed by itself, and all is as it was.
            Settles,
            Mute,
        }
        // In a field of one line an Enter ends what may go there, and so does a Tab in any.
        let campo = || crate::scene::Element { states: campo().states | 1 << crate::scene::STATE_MULTI_LINE, ..campo() };
        for (key, text) in [("Return", "ab\ncd"), ("Tab", "ab\t"), ("Return", "ab\n"), ("none", "abcd")] {
            for then in [Then::Same, Then::Opens, Then::Settles, Then::Mute] {
                let name = format!("last-look-{key}-{}-{}", text.len(), then as u8);
                let (shared, tela, _sock, seen) = vista_de("google-chrome", &name, Some(mostra("1", SITE, Some(&campo()), &[]))).await;
                let (read_at, looks) = (std::rc::Rc::new(std::cell::Cell::new(None)), std::rc::Rc::new(std::cell::Cell::new(0)));
                let (shows, reads) = (Arc::clone(&tela), std::rc::Rc::clone(&read_at));
                OLHAR.set(Some(Box::new(move |_| {
                    // The app takes a while until it begins to answer.
                    std::thread::sleep(Duration::from_millis(10));
                    reads.set(Some(Instant::now()));
                    shows.lock().unwrap().clone()
                })));
                let (reads, count) = (std::rc::Rc::clone(&read_at), std::rc::Rc::clone(&looks));
                LAST_LOOK.set(Some(Box::new(move || {
                    let since = reads.get().unwrap().elapsed();
                    assert!(since >= APART, "only {since:?} after the window was read");
                    count.set(count.get() + 1);
                    match then {
                        Then::Same => Some(true),
                        Then::Opens => {
                            *tela.lock().unwrap() = Some(mostra("1", SITE, Some(&campo()), &["/caixa"]));
                            Some(false)
                        }
                        Then::Settles => Some(count.get() > 1),
                        Then::Mute => None,
                    }
                })));
                let went = daemon::as_task(&shared, crate::direct::write(&shared, text, None, false)).await;
                (OLHAR.take(), LAST_LOOK.take());
                let keys = crate::direct::tests::sent(&seen).iter().filter(|op| op["keys"][0] == key).count();
                let goes = key == "none" || matches!(then, Then::Same | Then::Settles);
                assert_eq!((went.is_ok(), keys), (goes, usize::from(goes && key != "none")), "{name}: {went:?}");
                assert_eq!(looks.get(), if key == "none" { 0 } else { 1 + usize::from(then == Then::Settles) }, "{name}");
            }
        }
        // One by itself as well, which may be the end of a search.
        for (then, goes) in [(Some(true), true), (None, false)] {
            let (shared, _tela, _sock, seen) = vista(&format!("last-look-alone-{goes}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            LAST_LOOK.set(Some(Box::new(move || then)));
            let went = daemon::as_task(&shared, async { vai(&shared, &tecla(&["Return"])).await }).await;
            LAST_LOOK.take();
            drop(seen);
            assert_eq!(went.is_ok(), goes, "{went:?}");
        }
    }

    #[test]
    fn what_acts_as_it_goes_down_is_an_enter_or_a_tab() {
        for (keys, is) in [
            (&["Return"][..], true), (&["KP_Enter"], true), (&["Tab"], true), (&["Control_L", "Return"], true), (&["ctrl", "Return"], true), (&["Shift_L", "Tab"], true),
            (&["Alt_L", "Tab"], false), (&["Super_L", "Return"], false), (&["space"], false), (&["a"], false), (&["Escape"], false), (&[], false),
        ] {
            assert_eq!(acts_as_it_goes_down(&tecla(keys)), is, "{keys:?}");
        }
        assert!(!acts_as_it_goes_down(&[DiveInputOp::TypeText { text: "a".into() }]) && !acts_as_it_goes_down(&crate::direct::off_the_space()));
    }

    /// A button takes a space when the key comes up. One that is there by then, and that nobody saw, loses the keyboard before that.
    #[tokio::test]
    async fn a_space_comes_up_only_where_the_field_got_it() {
        for (name, tells, opens) in [("in", true, false), ("in-and-not-told", false, false), ("box", true, true), ("box-and-not-told", false, true)] {
            let (shared, tela, _sock, seen) = vista_de("google-chrome", &format!("space-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            let sent = Arc::clone(&seen);
            let letters = move || crate::direct::tests::sent(&sent).iter().filter_map(crate::direct::tests::typed).map(|text| text.len()).sum::<usize>();
            let field = letters.clone();
            // The box came right before the space, and the app tells of it a moment later.
            crate::scene::tests::LETTERS.set(Some(Box::new(move || tells.then(|| i32::try_from(if opens { field().min(2) } else { field() }).unwrap()))));
            let box_opens = tokio::spawn(async move {
                while opens && letters() < 3 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(9)).await;
                if opens {
                    *tela.lock().unwrap() = Some(mostra("1", SITE, None, &["/caixa"]));
                }
            });
            let went = daemon::as_task(&shared, crate::direct::write(&shared, "bo dia", None, false)).await;
            box_opens.await.unwrap();
            crate::scene::tests::LETTERS.take();
            let ways: Vec<String> = crate::direct::tests::sent(&seen).iter().map(|op| op["text"].as_str().or(op["keys"][0].as_str()).map_or_else(|| format!("{} {}", op["keysym"].as_str().unwrap(), op["pressed"]), String::from)).collect();
            let wanted: &[&str] = if opens { &["bo", "space true", "Tab", "space false"] } else { &["bo", "space true", "space false", "di", "a"] };
            assert_eq!((went.is_ok(), ways.iter().map(String::as_str).collect::<Vec<_>>()), (!opens, wanted.to_vec()), "{name}: {went:?}");
        }
    }

    /// A box may keep the keyboard on its one button, whatever Tab does. Then the page takes it, or the address bar, and the space comes up once
    /// that is seen: whoever is asked says yes before it is so. With it the task ends.
    #[tokio::test]
    async fn a_button_that_keeps_the_keyboard_loses_it_before_the_space_comes_up() {
        use crate::scene::Exit::{self, Bar, Page};
        use crate::scene::tests::{HAS, LETTERS, LOOKS_FOR, TAKES, Takes};
        use std::cell::RefCell;
        use std::rc::Rc;
        let ops = |seen: &std::sync::Mutex<Vec<serde_json::Value>>| -> Vec<String> {
            crate::direct::tests::sent(seen).iter().map(|op| op["text"].as_str().or(op["keys"][0].as_str()).map_or_else(|| format!("{} {}", op["keysym"].as_str().unwrap(), op["pressed"]), String::from)).collect()
        };
        const TAB: &str = "Tab";
        const NEVER: u64 = u64::MAX;
        /// It says so all along.
        const BEFORE: u64 = u64::MAX - 1;
        // Whether the Tab does it; what the page and the bar say, and how long after that they have it; whether it is seen, and in how long.
        for (name, on_tab, page, bar, is_seen, from, to) in [
            ("tab", true, (Takes::Yes, 0), (Takes::Yes, 0), true, 0, 100),
            ("page", false, (Takes::Yes, 0), (Takes::Yes, 0), true, 0, 200),
            ("page-10-late", false, (Takes::Yes, 10), (Takes::Yes, 0), true, 10, 200),
            ("page-300-late", false, (Takes::Yes, 300), (Takes::NotThere, 0), true, 300, 500),
            ("bar", false, (Takes::Yes, NEVER), (Takes::Yes, 10), true, 60, 300),
            ("bar-page-is-mute", false, (Takes::Mute, 0), (Takes::Yes, 10), true, 60, 300),
            ("bar-page-says-no", false, (Takes::No, 0), (Takes::Yes, 10), true, 10, 200),
            ("page-had-it", false, (Takes::Yes, BEFORE), (Takes::Yes, 10), true, 10, 200),
            ("page-had-it-no-bar", false, (Takes::Yes, BEFORE), (Takes::NotThere, 0), false, 550, 800),
            ("both-say-no", false, (Takes::No, 0), (Takes::No, 0), false, 550, 800),
            ("nothing-helps", false, (Takes::Yes, NEVER), (Takes::Yes, NEVER), false, 550, 800),
        ] {
            let field = || Some(mostra("1", SITE, Some(&campo()), &[]));
            let (shared, tela, _sock, seen) = vista_de("google-chrome", &format!("keeps-{name}"), field()).await;
            let button = |has: bool| Some(mostra("1", SITE, Some(&botao()).filter(|_| has), &["/caixa"]));
            LETTERS.set(Some(Box::new(|| Some(2))));
            let at: Rc<RefCell<std::collections::HashMap<Exit, Instant>>> = Rc::default();
            let (asked, sent) = (Rc::clone(&at), Arc::clone(&seen));
            let of = move |exit: Exit| if exit == Page { page } else { bar };
            TAKES.set(Some(Box::new(move |exit| {
                assert_eq!(ops(&sent).last().map(String::as_str), Some(TAB), "the space is down still");
                asked.borrow_mut().entry(exit).or_insert_with(Instant::now);
                of(exit).0
            })));
            let asked = Rc::clone(&at);
            let has = move |exit: Exit| asked.borrow().get(&exit).is_some_and(|at| at.elapsed().as_millis() as u64 >= of(exit).1) || of(exit).1 == BEFORE;
            let is_off = has.clone();
            HAS.set(Some(Box::new(has)));
            let sent = Arc::clone(&seen);
            let times = async move {
                let mut down = None;
                loop {
                    let now = ops(&sent);
                    let has = |what: &str| now.iter().any(|op| op == what);
                    if down.is_none() && has("space true") {
                        down = Some(Instant::now());
                        *tela.lock().unwrap() = button(true);
                    }
                    if on_tab && has(TAB) {
                        *tela.lock().unwrap() = button(false);
                    }
                    if has("space false") {
                        return down.unwrap().elapsed();
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            let (went, down) = tokio::join!(daemon::as_task(&shared, crate::direct::write(&shared, "bo dia", None, false)), times);
            let off = is_off(Page) && page.0 == Takes::Yes && page.1 != BEFORE || is_off(Bar) && bar.0 == Takes::Yes;
            (LETTERS.take(), TAKES.take(), HAS.take(), LOOKS_FOR.take());
            assert_eq!(ops(&seen), ["bo", "space true", TAB, "space false"], "{name}: {went:?}");
            assert_eq!(at.borrow().is_empty(), on_tab, "{name}: the Tab did it");
            assert!(on_tab || off == is_seen, "{name}: it is up once the button has it no more");
            let says = crate::direct::ends_with(went.as_ref().unwrap_err()).unwrap();
            assert_eq!(says.contains("não consegui tirar o teclado do aviso"), !is_seen, "{name}: {says}");
            assert!(down.as_millis() >= from && down.as_millis() < to, "{name}: {down:?}");
        }
    }

    /// What a part of a text costs does not depend on how much is there: the whole field is asked at the beginning, and then one part of it.
    #[tokio::test]
    async fn the_end_of_a_long_text_costs_what_its_beginning_does() {
        use crate::scene::tests::{LETTERS, PARTS, WALKS};
        let mut costs = Vec::new();
        for long in [40, 400] {
            let (shared, _tela, _sock, seen) = vista(&format!("long-{long}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            let sent = Arc::clone(&seen);
            LETTERS.set(Some(Box::new(move || Some(2 * i32::try_from(daemon::tests::inputs(&sent)).unwrap()))));
            (WALKS.set(0), PARTS.set(0));
            daemon::as_task(&shared, crate::direct::write(&shared, &"ab".repeat(long / 2), None, false)).await.unwrap();
            LETTERS.take();
            assert!(PARTS.get() <= long / 2 + 3, "{long}: {} of one part", PARTS.get());
            costs.push(WALKS.get());
        }
        assert!(costs[1] <= costs[0] + 1 && costs[0] <= 4, "all of the field was asked {costs:?} times");
    }

    /// A field that never tells of what comes in holds up three parts and no more.
    #[tokio::test]
    async fn a_field_that_tells_of_no_letter_holds_a_text_up_for_a_moment() {
        for (name, grows, most) in [("grows", true, 60), ("never", false, 260)] {
            let (shared, _tela, _sock, seen) = vista(&format!("holds-up-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            let sent = Arc::clone(&seen);
            crate::scene::tests::LETTERS.set(Some(Box::new(move || Some(if grows { 2 * i32::try_from(daemon::tests::inputs(&sent)).unwrap() } else { 7 }))));
            let began = Instant::now();
            daemon::as_task(&shared, crate::direct::write(&shared, &"ab".repeat(20), None, false)).await.unwrap();
            crate::scene::tests::LETTERS.take();
            assert_eq!(daemon::tests::inputs(&seen), 20);
            // At the pace of ever it takes 475 ms.
            assert!(began.elapsed() < Duration::from_millis(475 + most + 60), "{name}: {:?}", began.elapsed());
        }
    }

    /// The page goes on in the middle of a text.
    #[tokio::test]
    async fn a_text_stops_where_the_screen_changes() {
        for (name, then) in [("page", Some(mostra("1", Some("https://site.com/b"), Some(&campo()), &[]))), ("keyboard", Some(mostra("1", SITE, None, &[]))), ("box", Some(mostra("1", SITE, Some(&campo()), &["/box"]))), ("silent", None)] {
            let (shared, tela, _sock, seen) = vista(&format!("text-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            let sent = Arc::clone(&seen);
            tokio::spawn(async move {
                while daemon::tests::inputs(&sent) < 2 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                *tela.lock().unwrap() = then;
            });
            let went = daemon::as_task(&shared, crate::direct::write(&shared, &"ab".repeat(40), None, false)).await;
            assert!(went.as_ref().is_err_and(|why| why.starts_with("only the first ") && why.contains("não foi feito")), "{name}: {went:?}");
            assert!((2..8).contains(&daemon::tests::inputs(&seen)), "{name}: {}", daemon::tests::inputs(&seen));
        }
    }

    /// Where nothing is listed the picture tells, around the point that is meant.
    #[tokio::test]
    async fn a_click_beside_the_list_goes_by_the_picture() {
        for (name, now, goes) in [("same", Some("a"), true), ("unreadable", Some("b"), false), ("none", None, false)] {
            let (shared, ..) = vista(&format!("photo-{name}"), None).await;
            crate::capture::PICTURE.set(now.map(|now| CapturedFrame { base64: now.into(), ..CapturedFrame::default() }));
            let spot = Element { rect: crate::scene::Rect { x: 500.0, y: 400.0, w: 10.0, h: 10.0 }, ..botao() };
            assert_eq!(vai(&shared, &click(&spot)).await.is_ok(), goes, "{name}");
        }
    }

    /// An app that tells nothing of itself: its picture has to be the one that a key is for.
    #[tokio::test]
    async fn a_key_for_an_app_that_tells_nothing_goes_by_the_picture() {
        for (name, now, goes) in [("same", Some("a"), true), ("unreadable", Some("b"), false), ("none", None, false)] {
            for (kind, act) in [("text", texto()), ("enter", tecla(&["Return"]))] {
                let (shared, ..) = vista(&format!("untold-{name}-{kind}"), None).await;
                crate::capture::PICTURE.set(now.map(|now| CapturedFrame { base64: now.into(), ..CapturedFrame::default() }));
                let went = vai(&shared, &act).await;
                assert_eq!(went.is_ok(), goes, "{name} {kind}: {went:?}");
            }
        }
    }

    /// To get the controls in hand may take a while, and the page goes on meanwhile.
    #[tokio::test]
    async fn what_was_asked_long_before_it_goes_is_asked_again() {
        for (name, ago, goes) in [("just-now", 0, true), ("long-ago", 500, false)] {
            let (shared, tela, ..) = vista(&format!("again-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            let (ops, presas) = (texto(), Presas::default());
            let vai = Vai::Entrada { ops: &ops, presas: &presas, janela: "1" };
            assert!(porta::passes(&shared, &vai).await.is_ok(), "{name}");
            *tela.lock().unwrap() = Some(mostra("1", Some("https://site.com/b"), Some(&campo()), &[]));
            let since = Instant::now().checked_sub(Duration::from_millis(ago)).unwrap();
            assert_eq!(ainda(&shared, &vai, De::Ia, since).await.is_ok(), goes, "{name}");
        }
    }

    /// The list of the picture tells what a click meets until something went out, and from then on it is read anew.
    #[tokio::test]
    async fn the_question_about_a_click_goes_by_the_list_of_the_picture_until_something_went_out() {
        let (shared, ..) = vista("list-of-the-picture", Some(mostra("1", SITE, Some(&campo()), &[]))).await;
        let (press, around) = (click(&botao()), [DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 }]);
        let presas = Presas::default();
        let knows = async || leitura(&shared, &Vai::Entrada { ops: &press, presas: &presas, janela: "1" }).await.is_some();
        assert!(knows().await);
        vai(&shared, &around).await.unwrap();
        assert!(knows().await, "to look around changes nothing");
        // The field had the keyboard already, so what comes next may go.
        vai(&shared, &texto()).await.unwrap();
        assert!(!esta_preso(&*shared.lock().await) && !knows().await);
    }

    /// To find out that nobody has to be asked took a while, and meanwhile the page went on.
    #[tokio::test]
    async fn what_was_weighed_for_long_is_compared_once_more() {
        let (shared, _, sock, _) = vista("weighed-for-long", Some(mostra("1", SITE, Some(&campo()), &[]))).await;
        {
            let mut st = shared.lock().await;
            st.config.asks = lume_dive_core::config::Asks::Always;
            // Then the window is read anew, and lume-comp is slow to tell of it.
            st.visto.as_mut().unwrap().saiu = true;
        }
        (0..20).for_each(|_| daemon::tests::slow(&sock, AT_ONCE * 2));
        let reads = std::cell::Cell::new(0);
        crate::scene::tests::OLHAR.set(Some(Box::new(move |_| {
            reads.set(reads.get() + 1);
            Some(mostra("1", if reads.get() == 1 { SITE } else { Some("https://site.com/b") }, Some(&campo()), &[]))
        })));
        let (x, y) = campo().rect.center();
        // It opens the menu of a field, and nobody is asked about that.
        let mut there = Scene::empty(1, None, "");
        (there.window_id, there.elements) = ("1".into(), vec![campo()]);
        crate::actions::tests::describe_screen(Some(there));
        let ops = [DiveInputOp::PointerClick { x: Some(x), y: Some(y), button: lume_wm::DiveMouseButton::Right, count: 1 }];
        let went = porta::passes(&shared, &Vai::Entrada { ops: &ops, presas: &Presas::default(), janela: "1" }).await;
        crate::scene::tests::OLHAR.take();
        crate::actions::tests::describe_screen(None);
        assert!(went.is_err_and(|why| why == Mudou::Pagina.says()));
    }

    /// The page goes on right after the picture was taken: the model gets another picture, and what it writes is for that one.
    #[tokio::test]
    async fn a_page_that_goes_on_under_the_picture_is_pictured_again() {
        let name = "trava-foto-de-novo";
        let (cli, mind) = crate::direct::tests::writes(name, &[&["type \"oi\"\n"], &["done \"Feito.\"\n"], &["done \"Feito.\"\n"]], false);
        let (shared, seen, task) = crate::direct::tests::turn_of(name, "manda oi", mind).await;
        let goes_on = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shot = Arc::clone(&goes_on);
        crate::capture::AFTER_SHOT.set(Some(Box::new(move || shot.store(true, std::sync::atomic::Ordering::Release))));
        let page = Arc::clone(&goes_on);
        crate::scene::tests::OLHAR.set(Some(Box::new(move |id| {
            let site = if page.load(std::sync::atomic::Ordering::Acquire) { Some("https://site.com/b") } else { SITE };
            Some(mostra(id, site, Some(&campo()), &[]))
        })));
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        crate::scene::tests::OLHAR.take();
        crate::capture::AFTER_SHOT.take();
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        assert!(goes_on.load(std::sync::atomic::Ordering::Acquire), "a picture was taken");
        assert_eq!((daemon::tests::inputs(&seen), ok), (1, true), "{summary}: {asked}");
        assert!(asked.lines().nth(1).unwrap().contains("every command of your last reply ran"), "{asked}");
    }

    /// The field is proved, and the button went somewhere else because of what was done in it: under the point is another one now.
    #[tokio::test]
    async fn what_a_click_lands_on_is_asked_after_a_field_was_proved_too() {
        let spot = Element { rect: crate::scene::Rect { x: 500.0, y: 400.0, w: 10.0, h: 10.0 }, ..botao() };
        for (name, first) in [("click", click(&campo())), ("select", tecla(&["ctrl", "a"]))] {
            for (now, goes) in [("a", true), ("b", false)] {
                let (shared, ..) = vista(&format!("proved-{name}-{goes}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
                crate::capture::PICTURE.set(Some(CapturedFrame { base64: "a".into(), ..CapturedFrame::default() }));
                assert!(vai(&shared, &first).await.is_ok(), "{name}");
                crate::capture::PICTURE.set(Some(CapturedFrame { base64: now.into(), ..CapturedFrame::default() }));
                let went = vai(&shared, &click(&spot)).await;
                assert_eq!(went.is_ok(), goes, "{name}: {went:?}");
                assert!(goes || went.is_err_and(|why| why.contains("in that place")), "{name}: for what is there, and not for the act before it");
            }
        }
    }

    /// A letter with Ctrl held is a command, and closes the page.
    #[tokio::test]
    async fn no_text_goes_out_with_a_key_held_that_makes_commands() {
        for (held, goes) in [("Control_L", false), ("Alt_L", false), ("Super_L", false), ("Shift_L", true)] {
            let (shared, _tela, _sock, seen) = vista(&format!("held-{held}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            shared.lock().await.presas.teclas.push(held.into());
            let went = daemon::as_task(&shared, crate::direct::write(&shared, "w", None, false)).await;
            assert_eq!((went.is_ok(), daemon::tests::inputs(&seen)), (goes, usize::from(goes)), "{held}: {went:?}");
        }
    }

    #[tokio::test]
    async fn a_line_break_ends_a_text_but_where_the_field_takes_more_lines() {
        let lines = Element { states: campo().states | 1 << crate::scene::STATE_MULTI_LINE, ..campo() };
        for (name, on, goes) in [("one-line", campo(), false), ("lines", lines, true)] {
            let (shared, _tela, _sock, seen) = vista(&format!("break-{name}"), Some(mostra("1", SITE, Some(&on), &[]))).await;
            let went = daemon::as_task(&shared, crate::direct::write(&shared, "ab\ncd", None, false)).await;
            assert_eq!((went.is_ok(), daemon::tests::inputs(&seen)), (goes, if goes { 3 } else { 2 }), "{name}: {went:?}");
        }
    }

    /// The page goes on between the picture and the list that comes after it.
    #[tokio::test]
    async fn what_the_window_said_before_the_picture_has_to_hold_after_it() {
        let was = || Some(mostra("1", SITE, Some(&campo()), &[]));
        for (name, then, holds) in [("same", was(), true), ("page", Some(mostra("1", Some("https://site.com/b"), Some(&campo()), &[])), false), ("box", Some(mostra("1", SITE, Some(&campo()), &["/box"])), false), ("silent", None, false)] {
            let (shared, tela, ..) = vista(&format!("before-{name}"), was()).await;
            let antes = Antes::le(&shared).await;
            *tela.lock().unwrap() = then;
            assert_eq!(antes.vale(&shared).await, holds, "{name}");
        }
    }

    /// A key where nobody tells what has the keyboard, which the user said yes to: it goes only where the question was about, and what
    /// changed meanwhile counts as one of the two times.
    #[tokio::test]
    async fn after_a_yes_a_key_goes_only_where_it_was_asked_about() {
        use crate::confirm;
        const OTHER: Option<&str> = Some("https://site.com/b");
        let of = |address, has: Option<&Element>| Some(crate::scene::tests::of_a_browser(mostra("1", address, has, &[])));
        for (name, was, then, (writes, is_drawn), goes) in [
            ("same", of(SITE, None), of(SITE, None), true),
            ("page", of(SITE, None), of(OTHER, None), false),
            ("lost-address", of(SITE, None), of(None, None), false),
            // One that never told it, and the same in all the rest.
            ("no-address", of(None, None), of(None, None), true),
            ("no-address-title", of(None, None), of(None, None), true),
            ("no-address-title-again", of(None, None), of(None, None), false),
            ("address-came", of(None, None), of(SITE, None), false),
            ("focus-no-address", of(None, None), of(None, Some(&campo())), false),
            ("focus", of(SITE, None), of(SITE, Some(&campo())), false),
            // For a key the user is asked once more with another title, and no third time. A text ends there.
            ("title", of(SITE, None), of(SITE, None), true),
            ("title-again", of(SITE, None), of(SITE, None), false),
            // How much is new, and the mark of it.
            ("count", of(SITE, None), of(SITE, None), true),
            ("window", of(SITE, None), of(SITE, None), false),
            ("silent", None, None, true),
            ("silent-address-came", None, None, false),
        ]
        .into_iter()
        .flat_map(|case| [(false, false), (true, false), (false, true), (true, true)].map(|how| (case.clone(), how)))
        .map(|((name, was, then, goes), (writes, is_drawn))| (name, was, then, (writes, is_drawn), goes && !(writes && name.contains("title"))))
        {
            let (shared, tela, sock, _) = vista(&format!("yes-{name}-{writes}-{is_drawn}"), was).await;
            // On a drawing one line is asked about as well.
            crate::scene::tests::SPOT.set(if is_drawn { crate::scene::Spot::Drawing(crate::scene::Site::Other) } else { crate::scene::Spot::Told });
            let talk = |title: &str, front: &str| {
                let mut now = janelas(front);
                now.windows[0].title = title.into();
                now
            };
            shared.lock().await.wm_state = talk("Ana - Conversas", "1");
            daemon::tests::after_inputs(&sock, 0, talk("Ana - Conversas", "1"));
            crate::capture::PICTURE.set(Some(CapturedFrame { base64: "a".into(), ..CapturedFrame::default() }));
            let mut empty = Scene::empty(1, Some(&talk("Ana - Conversas", "1").windows[0]), "");
            empty.has_page = true;
            crate::actions::tests::describe_screen(Some(empty));
            shared.lock().await.config.asks = lume_dive_core::config::Asks::Always;
            let mut cards = confirm::tests::cards(&*shared.lock().await);
            let keys = [DiveInputOp::KeyCombo { keys: vec!["Return".into()] }];
            let presas = Presas::default();
            let vai = if writes { Vai::Texto { tudo: if is_drawn { "oi" } else { "oi\ntudo bem?" }, presas: &presas, janela: "1" } } else { Vai::Entrada { ops: &keys, presas: &presas, janela: "1" } };
            let asked = std::cell::Cell::new(0);
            let answers = async {
                while let Some((_, says)) = cards.recv().await {
                    asked.set(asked.get() + 1);
                    *tela.lock().unwrap() = then.clone();
                    let title = match name {
                        "count" => "• (7) Ana - Conversas",
                        name if name.ends_with("title-again") => ["", "Bia - Conversas", "Caio - Conversas"][asked.get()],
                        name if name.ends_with("title") => "Bia - Conversas",
                        _ => "Ana - Conversas",
                    };
                    let now = talk(title, if name == "window" { "2" } else { "1" });
                    daemon::tests::after_inputs(&sock, 0, now);
                    if name == "silent-address-came" {
                        crate::scene::tests::PAGE.set(Some(Box::new(|_| Some(crate::scene::PageNow { address: "https://site.com/b".into(), field: crate::scene::Field::Untold }))));
                    }
                    tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                    says.send(true).unwrap();
                }
                std::future::pending::<()>().await
            };
            let first = tokio::select! {
                first = daemon::as_task(&shared, porta::passes(&shared, &vai)) => first,
                () = answers => unreachable!(),
            };
            let first = first.map(|_| ());
            crate::scene::tests::SPOT.set(crate::scene::Spot::Told);
            crate::scene::tests::PAGE.set(None);
            crate::scene::tests::OLHAR.take();
            crate::capture::PICTURE.set(None);
            crate::actions::tests::describe_screen(None);
            assert_eq!(asked.get(), 1 + usize::from(name.contains("title") && !writes), "{name}, a text: {writes}, on a drawing: {is_drawn}: {first:?}");
            assert_eq!(first.is_ok(), goes, "{name}, a text: {writes}, on a drawing: {is_drawn}: {first:?}");
            assert!(goes || first.as_ref().is_err_and(|why| why.contains(confirm::CHANGED)), "{name}: {first:?}");
            // An Enter may send, and then the request ends with it, also where that is seen only once the window is back.
            let ends = first.as_ref().err().and_then(|why| crate::pergunta::ends_without_a_yes(why));
            assert!(goes || writes || ends.is_some_and(|says| says.starts_with("Parei: a tela mudou")), "{name}, on a drawing: {is_drawn}: {first:?}");
        }
    }
}
