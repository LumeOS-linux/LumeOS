// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the last key showed anything. lume-comp says `ok` to a key that it sent, and nobody says whether the program took it. The model
//! saw a text come in, and wrote «Enviei.» for an Enter that got lost.
//!
//! The picture is taken right before the key, for the one of the reply before it has not the text yet that this Enter is to send. It is
//! compared once, when the task would end as done, or when Enter is to go out again. It goes to no model, and is written nowhere.
//!
//! Another window, page, box or field with the keyboard is of the key. After an Enter in a field that tells how many letters it holds, fewer
//! letters are, or as many as before the text was written, and nothing else: a clock and a message that comes in change the screen too. A
//! field that does not tell is as one that tells nothing changed in it. Where one searches the text stays, and any change beside it is.
//! Where there is no field, a change is of the key unless a video runs. Else the user is asked to look.
//!
//! Not seen: what rests for longer than the looks take is not known to move, and a text that its program draws later than [`DRAWS_IN`]
//! looks like an effect.
//! Only the last act is asked about.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_lines::scene::Rect;
use lume_wm::WmState;
use serde_json::json;
use tokio::sync::Mutex;

use crate::capture::CapturedFrame;
use crate::cena::Photo;
use crate::daemon::{self, SharedState};
use crate::scene::{ObjRef, Olhar, SceneClient};
use crate::trava::Antes;
use crate::{direto, trace};

/// How long a program has to draw a text, before the picture that has to show it.
const DRAWS_IN: Duration = Duration::from_millis(60);
/// The same once its field tells of the text: a frame or two of the slowest screen.
const DRAWN_IN: Duration = Duration::from_millis(25);
/// How long after a key a slow page may show nothing yet. Only a task that would end there waits for it.
const COMES_IN: Duration = Duration::from_millis(if cfg!(test) { 900 } else { 3000 });
/// Whether a window moves by itself: so long after a picture comes the next one, and so many of them. The pill counts the seconds: where it
/// was moved it is one of the things that move.
const AGAIN: Duration = Duration::from_millis(300);
const LOOKS: usize = 4;
/// What moves over this much of the window, in pixels of the picture and with the room about it, is a video, and no sign and no line of text.
const VIDEO: (u32, u32) = (160, 96);

/// A key that went out, and the screen right before it.
pub(crate) struct Tecla {
    turn: u64,
    /// As the user reads it.
    name: String,
    wm: WmState,
    foto: CapturedFrame,
    /// What the window said of itself at that moment.
    antes: Antes,
    /// How many letters the field with the keyboard held, before an Enter.
    letters: Option<i32>,
    /// And before the Dive wrote in it.
    empty: Option<i32>,
    at: Instant,
}

/// How many letters a field held before the Dive wrote in it. The hint of an empty one may count as letters.
pub(crate) struct Vazio {
    turn: u64,
    olhar: Olhar,
    letters: i32,
}

/// How long that may hold up a text.
const EMPTY_IN: Duration = Duration::from_millis(40);

/// To call right before the first letter of a text goes out.
pub(crate) async fn escreve(shared: &Arc<Mutex<SharedState>>) -> Option<Entram> {
    let (client, olhar, turn) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.visto.as_ref().filter(|visto| visto.turn() == st.turns).and_then(|visto| visto.olhar())?, st.turns)
    };
    let parts = tokio::time::timeout(EMPTY_IN, client.parts_at(&olhar)).await.ok().flatten();
    let letters = parts.as_ref().map(|parts| parts.iter().map(|(_, letters)| *letters).sum());
    let mut st = shared.lock().await;
    // What was written first counts as long as it is the same field.
    if !st.vazio.as_ref().is_some_and(|vazio| vazio.turn == turn && vazio.olhar.same_field(&olhar)) {
        st.vazio = letters.map(|letters| Vazio { turn, olhar: olhar.clone(), letters });
    }
    Some(Entram { client, olhar, parts: parts?, grows: None, late: 0 })
}

/// Whether each part of a text is in its field before the next one goes out. A box that opens takes the keyboard before it tells that it is
/// there, and the parts that go out meanwhile are for it.
pub(crate) struct Entram {
    client: SceneClient,
    olhar: Olhar,
    parts: Vec<(ObjRef, i32)>,
    /// The part that the last letters came to. Of a long text only this one is asked, so that the end of it costs no more than the beginning.
    grows: Option<usize>,
    late: usize,
}

impl Entram {
    /// How long a part may take, from when it went out. After that the window is looked at as ever.
    const IN: Duration = Duration::from_millis(60);
    /// So many parts in a row that did not show up, and this field does not tell of them.
    const LATE: usize = 3;

    /// Whether anything came to the field since `sent`, within the time of a part.
    pub(crate) async fn um(&mut self, sent: Instant) -> bool {
        self.chegou(sent).await && self.is_in()
    }

    pub(crate) fn is_in(&self) -> bool {
        self.late == 0
    }

    /// Whether the last part, which went out at `sent`, is in the field too. `None`: it does not tell any more.
    pub(crate) async fn todas(&mut self, sent: Instant) -> Option<bool> {
        let tells = self.chegou(sent).await;
        (tells || self.late > 0).then_some(self.is_in())
    }

    /// `false`: there is no use in asking again.
    pub(crate) async fn chegou(&mut self, sent: Instant) -> bool {
        let mut asked = 0;
        loop {
            let one = self.grows.and_then(|grows| self.parts.get_mut(grows));
            // Now and then the letters begin another part, as on a new line.
            let came = match one.filter(|_| asked % 3 != 2) {
                Some((obj, letters)) => match tokio::time::timeout(EMPTY_IN, self.client.letters_of(obj)).await.ok().flatten() {
                    Some(now) => Some(std::mem::replace(letters, now) != now),
                    // An editor may make its parts anew.
                    None => Some(false),
                },
                None => match tokio::time::timeout(EMPTY_IN, self.client.parts_at(&self.olhar)).await.ok().flatten() {
                    Some(now) => {
                        let is_other = now != self.parts;
                        if is_other {
                            self.grows = now.iter().position(|part| !self.parts.contains(part));
                        }
                        self.parts = now;
                        Some(is_other)
                    }
                    None => None,
                },
            };
            asked += 1;
            match came {
                None => return false,
                Some(true) => {
                    self.late = 0;
                    return true;
                }
                Some(_) if sent.elapsed() >= Self::IN => {
                    self.late += 1;
                    return self.late < Self::LATE;
                }
                Some(_) => tokio::time::sleep(Duration::from_millis(3)).await,
            }
        }
    }
}

fn last(keys: &[String]) -> String {
    keys.last().map(|key| key.trim().to_lowercase()).unwrap_or_default()
}

pub(crate) fn is_enter(keys: &[String]) -> bool {
    matches!(last(keys).as_str(), "enter" | "return" | "kp_enter")
}

/// Whether `keys` only move or select, or erase: most often another key comes right after them, and at the end of a page they show nothing.
/// Or are one letter: that is a text, or a tool or a move in a game, and no shortcut.
fn only_moves(keys: &[String]) -> bool {
    let has = |names: &[&str]| keys.iter().any(|key| names.contains(&key.trim().to_lowercase().as_str()));
    let (ctrl, other) = (has(&["ctrl", "control", "control_l"]), has(&["alt", "alt_l", "super", "super_l", "meta"]));
    match last(keys).as_str() {
        "home" | "end" | "left" | "right" | "up" | "down" | "backspace" | "delete" => !other,
        "page_up" | "page_down" | "pageup" | "pagedown" | "space" | "tab" => !other && !ctrl,
        "a" if ctrl => !other,
        key if key.chars().count() == 1 => !ctrl && !other,
        _ => false,
    }
}

fn name(keys: &[String]) -> String {
    let one = |key: &String| match key.trim().to_lowercase().as_str() {
        "enter" | "return" | "kp_enter" => "Enter".into(),
        "escape" | "esc" => "Esc".into(),
        "ctrl" | "control" | "control_l" => "Ctrl".into(),
        key => key.chars().take(1).flat_map(char::to_uppercase).chain(key.chars().skip(1)).collect::<String>(),
    };
    keys.iter().map(one).collect::<Vec<_>>().join("+")
}

/// To call right before `keys` are to go out. `wrote`: a text went out just now.
pub(crate) async fn antes(shared: &Arc<Mutex<SharedState>>, keys: &[String], wrote: bool) {
    if only_moves(keys) {
        return;
    }
    let began = Instant::now();
    if wrote {
        // What the field tells that it has is on the screen a moment later. Where it does not tell, that has its time.
        let is_in = shared.lock().await.entrou == Some(true);
        tokio::time::sleep(if is_in { DRAWN_IN } else { DRAWS_IN }).await;
    }
    // Both are of the same moment, and neither waits for the other.
    let fields = async {
        let antes = Antes::le(shared).await;
        // Only an Enter sends what stands in a field.
        let letters = if is_enter(keys) { antes.letras(shared).await } else { None };
        (antes, letters)
    };
    let (shot, (antes, letters)) = tokio::join!(direto::picture(shared), fields);
    trace::emit("direct.before_key", json!({ "ms": began.elapsed().as_millis() as u64, "seen": shot.is_ok() }));
    // Without a picture the next one fails too, and that ends the task.
    if let Ok((foto, wm)) = shot {
        let mut st = shared.lock().await;
        // What is written after an Enter comes to a field that holds something else.
        let vazio = if is_enter(keys) { st.vazio.take() } else { None };
        let empty = vazio.filter(|vazio| vazio.turn == st.turns && antes.has_the_field_of(&vazio.olhar)).map(|vazio| vazio.letters);
        st.next_tecla = Some(Tecla { turn: st.turns, name: name(keys), wm, foto, antes, letters, empty, at: Instant::now() });
    }
}

/// To call when something goes out.
pub(crate) fn sai(st: &mut SharedState) {
    if let Some(key) = st.next_tecla.take() {
        st.tecla = Some(Arc::new(Tecla { at: Instant::now(), ..key }));
    }
}

/// The screen that a click is made by. `None` once something else went out since its picture.
pub(crate) type Before = Option<(WmState, Antes, Arc<CapturedFrame>)>;

/// To call right before a click goes out.
pub(crate) fn before_a_click(st: &SharedState) -> Before {
    let visto = st.visto.as_ref().filter(|visto| visto.turn() == st.turns)?;
    let (antes, foto) = visto.sem_nada_a_sair()?;
    Some((st.wm_state.clone(), antes, foto))
}

/// Nobody knows whether the app took the click that went out. It is asked about as a key is: a task does not end as done with it when the
/// screen shows nothing of it.
pub(crate) async fn clicked(shared: &Arc<Mutex<SharedState>>, before: Before) {
    let (wm, antes, foto) = match before {
        Some((wm, antes, foto)) => (wm, antes, (*foto).clone()),
        // As late as it is, the app may do it later still.
        None => {
            let Ok((foto, wm)) = direto::picture(shared).await else { return };
            (wm, Antes::le(shared).await, foto)
        }
    };
    let mut st = shared.lock().await;
    st.tecla = Some(Arc::new(Tecla { turn: st.turns, name: CLICK.into(), wm, foto, antes, letters: None, empty: None, at: Instant::now() }));
}

/// The name of such a click, which no key has.
const CLICK: &str = "clique";

/// What became of the last act, when it was a key.
pub(crate) enum Sinal {
    /// Nothing on the screen changed since.
    Nada(Arc<Tecla>),
    /// Nothing tells that it did what it was for. Or nobody could look.
    Mexe(Arc<Tecla>),
}

/// `None` where there is something that the key may have done, or the last act was no key. A page may be slow, so nothing is said to have come
/// of it before [`COMES_IN`] is over. `waits`: the task is about to end, and nothing went out since the last picture that the model got.
pub(crate) async fn sinal(shared: &Arc<Mutex<SharedState>>, waits: bool) -> Option<Sinal> {
    let (was, last) = {
        let st = shared.lock().await;
        let last = st.visto.as_ref().filter(|visto| visto.turn() == st.turns).and_then(|visto| visto.foto());
        (st.tecla.clone().filter(|key| key.turn == st.turns)?, last)
    };
    loop {
        let (sign, comes_late) = compara(shared, &was, last.clone().filter(|_| waits)).await?;
        if !waits || !comes_late || was.at.elapsed() >= COMES_IN {
            return Some(sign);
        }
        tokio::time::sleep(AGAIN).await;
    }
}

/// `None`: it did something. And whether what it does may still come.
async fn compara(shared: &Arc<Mutex<SharedState>>, was: &Arc<Tecla>, last: Option<Arc<CapturedFrame>>) -> Option<(Sinal, bool)> {
    let told = |shows: &str| trace::emit("direct.after_key", json!({ "shows": shows }));
    // Where nobody can look, nobody saw what came of it either.
    let unknown = |comes_late| Some((Sinal::Mexe(Arc::clone(was)), comes_late));
    let Ok((foto, wm)) = direto::picture(shared).await else { return unknown(false) };
    let antes = Antes::le(shared).await;
    let searches = was.antes.searches();
    let is_of_a_field = is_enter(&[was.name.clone()]) && was.antes.has_a_field();
    let is_another = if is_of_a_field && !searches { was.antes.is_another_place(&antes) } else { was.antes.is_another(&antes) };
    if was.antes.is_elsewhere(&antes) || is_another {
        told("elsewhere");
        return None;
    }
    // The field that it was for tells best. A message that went left it, and a line break is one letter more. No letter is read.
    let letters = if was.letters.is_some() { antes.letras(shared).await } else { None };
    let left = was.letters.zip(letters).map(|(was, now)| now.cmp(&was));
    match left {
        Some(Ordering::Less) => {
            told("less");
            return None;
        }
        // As many as before the text was written: that is the hint of the empty field again. A hint of one or two letters more than the text
        // cannot be told from a new line.
        Some(Ordering::Greater) if was.empty == letters && !was.letters.zip(letters).is_some_and(|(was, now)| now - was <= 2) => {
            told("empty");
            return None;
        }
        Some(Ordering::Greater) => {
            told("more");
            return unknown(false);
        }
        _ => {}
    }
    // Another title, or a window that came, too.
    let windows = |wm: &WmState| wm.windows.iter().map(|w| (w.id.clone(), w.title.clone(), (w.x, w.y, w.width, w.height), w.minimized)).collect::<Vec<_>>();
    let is_other = windows(&was.wm) != windows(&wm);
    let rect = daemon::in_front(&wm).map_or(
        Rect { x: foto.logical_x.into(), y: foto.logical_y.into(), w: foto.logical_width.into(), h: foto.logical_height.into() },
        |w| Rect { x: w.x.into(), y: w.y.into(), w: w.width.into(), h: w.height.into() },
    );
    // What is no picture tells nothing. The model would not have got it either.
    let (before, now) = (Photo::of(was.foto.clone()).await?, Photo::of(foto).await?);
    if !is_other && before.is_still_but(&now, rect, &[]) {
        told("nothing");
        return Some((Sinal::Nada(Arc::clone(was)), true));
    }
    // One that did not answer may hold any number.
    if (left.is_some() || is_of_a_field) && !searches {
        // The text stands where it stood. A clock, a message that came in or the words of a call changed the rest.
        told("beside");
        return unknown(true);
    }
    // What it did stays, and a window that moves goes on. The model thought between the last picture and this one: where nothing changed in
    // that time one more look is enough, for what blinks.
    let last = last?;
    let looks = if Photo::of((*last).clone()).await?.is_still_but(&now, rect, &[]) { 1 } else { LOOKS };
    let (mut last, mut cells) = (now, HashSet::new());
    let mut looked = 0;
    while looked < looks || !cells.is_empty() && looked < LOOKS {
        tokio::time::sleep(AGAIN).await;
        let Some(now) = direto::photo_now(shared).await else { return unknown(false) };
        let now = Photo::of(now).await?;
        // The caret and the pill alone are nothing that moves.
        if !last.is_still_but(&now, rect, &[]) {
            last.moves(&now, rect, &mut cells);
        }
        (last, looked) = (now, looked + 1);
    }
    let boxes = Photo::boxes_of(cells);
    let is_video = boxes.iter().any(|[x0, y0, x1, y1]| x1 - x0 >= VIDEO.0 && y1 - y0 >= VIDEO.1);
    // Beside a video nobody knows, but where one searches: there the text stays, and what comes is beside it. What changed where nothing
    // moves is of the key.
    if is_video && !searches || !is_other && !boxes.is_empty() && before.is_still_but(&last, rect, &boxes) {
        told("moves");
        return unknown(false);
    }
    told("something");
    None
}

impl Sinal {
    /// Whether nobody can call it a failure: it most often shows nothing, or it is not known.
    pub(crate) fn is_no_failure(&self) -> bool {
        self.is_quiet() || matches!(self, Self::Mexe(_))
    }

    fn is_quiet(&self) -> bool {
        let (Self::Nada(key) | Self::Mexe(key)) = self;
        ["Ctrl+C", "Ctrl+S", "Esc"].contains(&key.name.as_str())
    }

    /// For the user, in the place of what the model says of it.
    pub(crate) fn says(&self) -> String {
        let (Self::Nada(key) | Self::Mexe(key)) = self;
        let name = &key.name;
        match self {
            Self::Nada(_) if name == CLICK => "Cliquei, mas não sei se o programa recebeu o clique, e não vi a tela mudar. Confira na tela antes de pedir de novo.".into(),
            Self::Mexe(_) if name == CLICK => "Cliquei, mas não sei se o programa recebeu o clique. Confira na tela.".into(),
            _ if self.is_quiet() => format!("Apertei {name}, mas isso não aparece na tela, e não consegui conferir."),
            Self::Nada(_) => format!("Apertei {name}, mas não vi a tela mudar. Confira na tela antes de pedir de novo."),
            Self::Mexe(_) => format!("Apertei {name}. Confira na tela se foi."),
        }
    }
}

/// Whether an Enter may go out: not again while nothing shows what became of the one before, for it may have sent the same already. Where
/// it did anything at all, as to go on to the next cell of a sheet or to the next line, it may, and so after any other act.
pub(crate) async fn de_novo(shared: &Arc<Mutex<SharedState>>, keys: &[String]) -> Result<(), String> {
    let was_enter = shared.lock().await.tecla.as_ref().is_some_and(|key| key.name == name(keys));
    if was_enter && matches!(sinal(shared, false).await, Some(Sinal::Nada(_))) {
        return Err("não foi feito: the Enter before this one went out, and the screen did not change since. Nobody can tell whether it was taken, and another one might do the same thing twice. \
             Do not press it again and do not try another way. If the task itself asks for more than one Enter here, ask the user with say \"...?\" whether to press it again, and stop. If not, tell them with say \"...\" that it could not be checked, and stop".into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use base64::Engine;
    use image::{Rgb, RgbImage};

    use super::*;
    use crate::scene::tests::{LETTERS, OLHAR, campo, mostra};
    use crate::{capture, direct};

    fn keys(all: &str) -> Vec<String> {
        all.split('+').map(String::from).collect()
    }

    #[test]
    fn a_key_has_the_name_that_the_user_reads() {
        for (all, reads) in [("enter", "Enter"), ("Return", "Enter"), ("ctrl+t", "Ctrl+T"), ("ctrl+shift+t", "Ctrl+Shift+T"), ("f5", "F5"), ("esc", "Esc")] {
            assert_eq!(name(&keys(all)), reads);
        }
        for (all, wanted) in [("page_down", true), ("ctrl+end", true), ("ctrl+a", true), ("backspace", true), ("enter", false), ("ctrl+c", false), ("ctrl+page_down", false), ("alt+left", false), ("a", true), ("alt+a", false)] {
            assert_eq!(only_moves(&keys(all)), wanted, "{all}");
        }
    }

    /// The screen with a line of text for each of `lines`. From 100 on it is the caret in that line, from 200 on one digit in it,
    /// [`PILL`] is what the pill of Dive says, and from [`MOVIE`] on there is a video.
    pub(crate) fn drawn(lines: &[u32]) -> CapturedFrame {
        let mut paper = RgbImage::from_pixel(800, 600, Rgb([255; 3]));
        for line in lines {
            let (left, wide, high) = match line {
                0..100 => (100, 200, 12),
                100..200 => (310, 2, 18),
                MOVIE.. => (400, 200, 100),
                _ => (400, 8, 12),
            };
            let top = match *line {
                PILL => 50,
                MOVIE.. => 450,
                _ => 100 + 40 * (line % 100),
            };
            for (x, y) in (0..wide).flat_map(|x| (0..high).map(move |y| (x, y))) {
                // Stripes that go on by a step for each picture of the video.
                let is_dark = *line < MOVIE || (x + y + 7 * (line - MOVIE)) % 20 < 10;
                paper.put_pixel(left + x, top + y, Rgb([if is_dark { 0 } else { 200 }; 3]));
            }
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        paper.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        CapturedFrame { width: 800, height: 600, logical_width: 800, logical_height: 600, base64: base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()), ..CapturedFrame::default() }
    }

    const PILL: u32 = 300;
    const MOVIE: u32 = 400;

    /// What the screen shows once lume-comp got that many inputs. It says `ok` to each of them, also to a key that nobody took.
    type Shows = &'static [(u64, &'static [u32])];

    /// Counts each picture that is taken from here on, and does what was to be done after it.
    fn counts_shots(shots: Arc<std::sync::atomic::AtomicUsize>) {
        let then = capture::AFTER_SHOT.take();
        capture::AFTER_SHOT.set(Some(Box::new(move || {
            shots.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            if let Some(then) = then {
                then();
            }
            counts_shots(shots);
        })));
    }

    /// Two letters are one input. In one that `moves` a video runs all the time, with the `pill` that is the pill, and in a `slow` one
    /// what the last key does comes later. How the task ends for `replies`, how many inputs went out, and what the model read.
    async fn ends(name: &str, replies: &[&[&str]], shows: Shows) -> (bool, String, u64, String) {
        let name = format!("tecla-{name}");
        let (cli, mind) = direct::tests::writes(&name, replies, false);
        let (shared, seen, task) = direct::tests::turn_of(&name, "escreve", mind).await;
        if name.contains("denied") {
            // The key needs a yes, and there is no window that could ask for it.
            shared.lock().await.config.asks = lume_dive_core::config::Asks::Always;
        }
        capture::PICTURE.set(Some(drawn(&[])));
        let searches = name.contains("searches");
        let has_field = searches || name.contains("-of-") || name.contains("-from-");
        let (sent, lists) = (Arc::clone(&seen), name.contains("late-list"));
        OLHAR.set(Some(Box::new(move |id| {
            let after = daemon::tests::inputs(&sent) > 1;
            let field = if searches { crate::scene::Element { name: "Pesquisar".into(), ..campo() } } else { campo() };
            Some(mostra(id, None, Some(&field).filter(|_| has_field), if lists && after { &["/lista"] } else { &[] }))
        })));
        if name.contains("title") {
            let sock = std::env::temp_dir().join(format!("lume-dived-test-{}-{name}", std::process::id())).join("lume-comp.sock");
            let mut now = shared.lock().await.wm_state.clone();
            now.windows[0].title = "0:12".into();
            daemon::tests::after_inputs(&sock, 2, now);
        }
        if let Some((_, counts)) = name.split_once("-from-") {
            // What the field holds before the text, with it and after the Enter.
            let (sent, counts) = (Arc::clone(&seen), counts.split('-').map(|count| count.parse::<i32>().ok()).collect::<Vec<_>>());
            LETTERS.set(Some(Box::new(move || (counts[daemon::tests::inputs(&sent).min(2)]))));
        }
        if let Some((_, after)) = name.split_once("-of-") {
            let (sent, after) = (Arc::clone(&seen), after.parse::<i32>().ok());
            LETTERS.set(Some(Box::new(move || after.map(|after| if daemon::tests::inputs(&sent) > 1 { after } else { 2 }))));
        }
        let sent = Arc::clone(&seen);
        let (is_slow, has_signs) = (name.contains("slow"), name.contains("signs"));
        let blinks = name.contains("next-line-blinks") || name.contains("one-look");
        let shots = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        if blinks {
            counts_shots(Arc::clone(&shots));
        }
        let moving = if name.contains("moves") { Some(MOVIE) } else { Some(PILL).filter(|_| name.contains("pill")) };
        let draws = tokio::spawn(async move {
            let (mut last, mut is, mut rounds): (u64, Vec<u32>, u32) = (0, Vec::new(), 0);
            let mut was_seen = true;
            loop {
                let now = daemon::tests::inputs(&sent) as u64;
                let is_new = now != last;
                if is_new {
                    if is_slow && now > 1 {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    last = now;
                    if let Some((_, lines)) = shows.iter().find(|(at, _)| *at == now) {
                        is = lines.to_vec();
                    }
                }
                rounds += 1;
                // By the pictures, and not by the clock: of two that follow each other one shows it, however slow the machine is. The first one is
                // for the model, the second one of right before the Enter, and the fourth one is the first that is compared with that.
                let is_seen = shots.load(std::sync::atomic::Ordering::Acquire) % 2 == 1;
                if blinks && last == 2 && (is_new || is_seen != was_seen) {
                    was_seen = is_seen;
                    // The caret of the new line, and the seconds of the pill.
                    let now: Vec<u32> = is.iter().copied().filter(|line| is_seen || *line < 100).chain([PILL].into_iter().filter(|_| is_seen)).collect();
                    capture::PICTURE.set(Some(drawn(&now)));
                }
                if has_signs && last == 2 && rounds % 150 == 0 {
                    let sign = is.pop().unwrap();
                    is.push(if sign == 201 { 202 } else { 201 });
                    capture::PICTURE.set(Some(drawn(&is)));
                }
                let more = moving.map(|line| if line == PILL { line + rounds / 20 % 2 } else { line + rounds / 20 % 20 }).filter(|line| *line == PILL || *line >= MOVIE);
                if is_new && !(blinks && last == 2) || moving.is_some() && rounds % 20 == 0 {
                    capture::PICTURE.set(Some(drawn(&is.iter().copied().chain(more).collect::<Vec<_>>())));
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        let (_, ok, summary) = direto::tests::ends(&shared, task).await;
        draws.abort();
        OLHAR.take();
        LETTERS.take();
        if blinks {
            capture::AFTER_SHOT.take();
        }
        capture::PICTURE.set(None);
        let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
        (ok, summary, daemon::tests::inputs(&seen) as u64, asked)
    }

    /// lume-comp says `ok` and the key is lost: whatever the model makes of it, the user does not read that it is done.
    #[tokio::test]
    async fn a_key_that_showed_nothing_ends_no_task_as_done() {
        const ENTER: &str = "Apertei Enter, mas não vi a tela mudar. Confira na tela antes de pedir de novo.";
        const LOOK: &str = "Apertei Enter. Confira na tela se foi.";
        const WRITES: &[&str] = &["type \"oi\"\npress enter\n"];
        const SENT: &[&str] = &["done \"Enviei.\"\n"];
        // The text is there after the first input, and what the key does after the second.
        let (lost, taken): (Shows, Shows) = (&[(1, &[1])], &[(1, &[1]), (2, &[0])]);
        let cases: &[(&str, &[&[&str]], Shows, bool, &str, u64)] = &[
            ("sent", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("lost", &[WRITES, SENT], lost, false, ENTER, 2),
            ("lost-same-reply", &[&["type \"oi\"\npress enter\ndone \"Enviei.\"\n"], SENT], lost, false, ENTER, 2),
            ("lost-break", &[&["type \"oi\\n\"\n"], SENT], lost, false, ENTER, 2),
            ("pill-lost", &[WRITES, SENT], lost, false, ENTER, 2),
            ("pill-sent", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("moves-lost", &[WRITES, SENT], lost, true, LOOK, 2),
            ("moves-sent", &[WRITES, SENT], taken, true, LOOK, 2),
            // The clock of a call, beside its video, and then in its title.
            ("moves-clock", &[WRITES, SENT], &[(1, &[1, 201]), (2, &[1, 202])], true, LOOK, 2),
            ("moves-title", &[WRITES, SENT], lost, true, LOOK, 2),
            ("title", &[WRITES, SENT], lost, true, "Enviei.", 2),
            // How many letters the field holds after the Enter is at the end of the name.
            ("sent-of-0", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("moves-of-0", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("moves-of-2", &[WRITES, SENT], &[(1, &[1, 201]), (2, &[1, 202])], true, LOOK, 2),
            ("clock-of-2", &[WRITES, SENT], &[(1, &[1, 201]), (2, &[1, 202])], true, LOOK, 2),
            ("comes-in-of-2", &[WRITES, SENT], &[(1, &[1]), (2, &[1, 3])], true, LOOK, 2),
            // The hint of the empty field counts as letters, and after a new line it does not come back.
            ("hint-from-12-2-12", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("hint-moves-from-12-2-12", &[WRITES, SENT], taken, true, "Enviei.", 2),
            ("hint-line-from-12-2-3", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, LOOK, 2),
            ("hint-short-from-3-2-3", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, LOOK, 2),
            ("hint-paragraph-from-4-2-4", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, LOOK, 2),
            ("one-letter-from-1-1-1", &[WRITES, SENT], taken, true, LOOK, 2),
            // Suggestions that come late are no sign that the message went, and where one searches they are.
            ("late-list-of-2", &[WRITES, SENT], &[(1, &[1]), (2, &[1, 3])], true, LOOK, 2),
            ("late-list-searches-of-2", &[WRITES, SENT], &[(1, &[1]), (2, &[1, 3])], true, "Enviei.", 2),
            ("line-of-3", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, LOOK, 2),
            ("lost-of-2", &[WRITES, SENT], lost, false, ENTER, 2),
            ("searches-of-2", &[WRITES, SENT], &[(1, &[1]), (2, &[1, 3, 4])], true, "Enviei.", 2),
            ("silent-of-none", &[WRITES, SENT], taken, true, LOOK, 2),
            ("hint-silent-from-none-7-12", &[WRITES, SENT], taken, true, LOOK, 2),
            ("hint-long-from-12-11-12", &[WRITES, SENT], taken, true, LOOK, 2),
            ("line-from-0-7-8", &[WRITES, SENT], taken, true, LOOK, 2),
            ("line-from-0-7-9", &[WRITES, SENT], taken, true, LOOK, 2),
            ("next-line-blinks", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, "Enviei.", 2),
            // A talk: the text leaves its field, and beside the message a sign becomes another one, and then another one.
            ("signs", &[WRITES, SENT], &[(1, &[9]), (2, &[1, 201])], true, "Enviei.", 2),
            ("slow", &[WRITES, SENT], taken, true, "Enviei.", 2),
            // A caret that blinks is no effect, and one that went to the next line is.
            ("blinks", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1])], false, ENTER, 2),
            ("next-line", &[WRITES, SENT], &[(1, &[1, 101]), (2, &[1, 102])], true, "Enviei.", 2),
            ("lost-refused", &[WRITES, &["type \"\u{7}\"\n"], SENT, SENT], lost, false, ENTER, 2),
            ("lost-waits", &[WRITES, &["wait 10\n"], SENT], lost, false, ENTER, 2),
            ("lost-says", &[WRITES, &["say \"A mensagem foi.\"\n"]], lost, false, "Apertei Enter, mas não vi a tela mudar. Confira na tela antes de pedir de novo. A IA disse: «A mensagem foi.»", 2),
            ("lost-asks", &[WRITES, &["say \"Envio de novo?\"\n"]], lost, true, "Apertei Enter, mas não vi a tela mudar. Confira na tela antes de pedir de novo. A IA disse: «Envio de novo?»", 2),
            ("lost-chats", &[WRITES, &["say \"Enviei! Quer mais alguma coisa?\"\n"]], lost, true, "Apertei Enter, mas não vi a tela mudar. Confira na tela antes de pedir de novo. A IA disse: «Enviei! Quer mais alguma coisa?»", 2),
            ("lost-tab", &[&["press ctrl+t\n"], &["done \"Abri uma aba nova.\"\n"]], &[], false, "Apertei Ctrl+T, mas não vi a tela mudar. Confira na tela antes de pedir de novo.", 1),
            ("tab", &[&["press ctrl+t\n"], &["done \"Abri uma aba nova.\"\n"]], &[(1, &[3])], true, "Abri uma aba nova.", 1),
            ("copies", &[&["press ctrl+c\n"], &["done \"Copiei.\"\n"]], &[], true, "Apertei Ctrl+C, mas isso não aparece na tela, e não consegui conferir.", 1),
            ("escapes", &[&["press escape\n"], &["done \"Fechei.\"\n"]], &[], true, "Apertei Esc, mas isso não aparece na tela, e não consegui conferir.", 1),
            ("saves", &[&["press ctrl+s\n"], &["done \"Salvei.\"\n"]], &[], true, "Apertei Ctrl+S, mas isso não aparece na tela, e não consegui conferir.", 1),
            ("saves-in-sight", &[&["press ctrl+s\n"], &["done \"Salvei.\"\n"]], &[(1, &[4])], true, "Salvei.", 1),
            ("end-of-page", &[&["press page_down\n"], &["done \"O total é 42.\"\n"]], &[], true, "O total é 42.", 1),
            // Only the last act is asked about.
            ("then-another", &[&["press ctrl+c\n"], &["type \"oi\"\n"], &["done \"Escrevi.\"\n"]], &[(2, &[1])], true, "Escrevi.", 2),
        ];
        let mut wrong = Vec::new();
        for (name, replies, shows, ok, reads, inputs) in cases {
            let is = ends(name, replies, shows).await;
            if (is.0, is.1.as_str(), is.2) != (*ok, *reads, *inputs) {
                wrong.push(format!("{name}: {:?}", (is.0, is.1, is.2)));
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// The caret and the pill change all the time, and are nothing that moves by itself: one more look is enough, and the end does not wait.
    #[tokio::test]
    async fn a_caret_and_the_pill_ask_for_no_more_looks() {
        let mut shots = Vec::new();
        for name in ["one-look", "still-look"] {
            let count = std::rc::Rc::new(std::cell::Cell::new(0));
            fn counts(count: std::rc::Rc<std::cell::Cell<usize>>) {
                capture::AFTER_SHOT.set(Some(Box::new(move || {
                    count.set(count.get() + 1);
                    counts(count);
                })));
            }
            counts(std::rc::Rc::clone(&count));
            let (ok, summary, ..) = ends(name, &[&["type \"oi\"\npress enter\n"], &["done \"Enviei.\"\n"]], &[(1, &[1, 101]), (2, &[1, 3, 102])]).await;
            capture::AFTER_SHOT.take();
            assert_eq!((ok, summary.as_str()), (true, "Enviei."), "{name}");
            shots.push(count.get());
        }
        // With all the looks they are eight.
        assert!(shots[0] <= shots[1] + 1 && shots[1] <= 5, "{shots:?}");
    }

    /// An app that never says how many letters its field holds is not waited for.
    #[tokio::test]
    async fn a_field_that_does_not_answer_holds_nothing_up() {
        let (shared, ..) = crate::trava::tests::vista("letters-silent", Some(mostra("1", None, Some(&campo()), &[]))).await;
        LETTERS.set(Some(Box::new(|| None)));
        let (antes, began) = (Antes::le(&shared).await, Instant::now());
        let letters = antes.letras(&shared).await;
        let took = began.elapsed();
        LETTERS.take();
        OLHAR.take();
        assert!(letters.is_none() && took < Duration::from_millis(400), "{letters:?} {took:?}");
    }

    /// Once a message went, the connection breaks off, or the model falls mute at the next question. Another process goes on, and it sends the
    /// same again: not without a yes, also where the user wants no questions.
    #[tokio::test]
    async fn nothing_is_sent_twice_without_a_yes_by_another_process() {
        use crate::confirm;
        use crate::direct::tests::{Does, does};
        use lume_dive_core::config::Asks;
        const SENDS: Does = Does::Says("type \"oi\"\npress enter\n");
        const BREAKS: &[&[Does]] = &[&[SENDS, Does::Fails("API Error: Connection error.")]];
        const MUTE: &[&[Does]] = &[&[SENDS, Does::Ends], &[Does::Hangs]];
        let mut fell = Vec::new();
        for (name, answers, asks, at_least) in
            [("asks", BREAKS, Asks::Always, 2), ("asks-never", BREAKS, Asks::Never, 1), ("mute-asks", MUTE, Asks::Always, 2), ("mute-never", MUTE, Asks::Never, 1)]
        {
            let is_mute = answers.len() > 1;
            let name = format!("tecla-again-{name}");
            let (cli, mind) = does(&name, answers);
            let (shared, seen, task) = direct::tests::turn_of(&name, "manda oi", mind).await;
            shared.lock().await.config.asks = asks;
            capture::PICTURE.set(Some(drawn(&[])));
            OLHAR.set(Some(Box::new(|id| Some(mostra(id, Some("https://chat.com/c/1"), Some(&campo()), &[])))));
            crate::scene::tests::ADDRESS.set(Some("https://chat.com/c/1"));
            let enters = |seen: &std::sync::Mutex<Vec<serde_json::Value>>| direct::tests::sent(seen).iter().filter(|op| op["keys"][0] == "Return").count();
            let mut cards = confirm::tests::cards(&*shared.lock().await);
            let (count, sent) = (std::cell::Cell::new(0), Arc::clone(&seen));
            let answers = async {
                while let Some((_, says)) = cards.recv().await {
                    count.set(count.get() + 1);
                    tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                    // Yes to the first message, and no to the same once more.
                    let _ = says.send(asks == Asks::Always && count.get() == 1);
                }
                std::future::pending::<()>().await
            };
            // It is seen to go: that is no Enter without an effect.
            let paints = async {
                while enters(&sent) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                capture::PICTURE.set(Some(drawn(&[5, 6])));
                std::future::pending::<()>().await
            };
            let (read, ok, summary) = tokio::select! {
                end = direto::tests::ends(&shared, task) => end,
                () = answers => unreachable!(),
                () = paints => unreachable!(),
            };
            OLHAR.take();
            crate::scene::tests::ADDRESS.set(None);
            capture::PICTURE.set(None);
            let asked = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            let is_another = |line: &str| line.contains("Commands of this task that ran already") && line.contains("the screen as it is now");
            assert!(asked.lines().skip(1).any(is_another) && read.iter().any(|line| line == direto::ASKS_AGAIN) == is_mute, "{name}: it went on in another process: {summary}, {read:?}");
            if ok || enters(&seen) != 1 || count.get() < at_least {
                fell.push(format!("{name}: {} went, {} questions: {summary}", enters(&seen), count.get()));
            }
        }
        assert!(fell.is_empty(), "{fell:#?}");
    }

    /// How long a password is stays with the user.
    #[tokio::test]
    async fn the_letters_of_a_password_are_not_counted() {
        for (is_password, wanted) in [(false, Some(8)), (true, None)] {
            let was = mostra("1", None, Some(&campo()), &[]);
            let was = if is_password { crate::scene::tests::of_a_password(was) } else { was };
            let (shared, ..) = crate::trava::tests::vista(&format!("password-{is_password}"), Some(was)).await;
            LETTERS.set(Some(Box::new(|| Some(8))));
            let letters = Antes::le(&shared).await.letras(&shared).await;
            LETTERS.take();
            OLHAR.take();
            assert_eq!(letters, wanted);
        }
    }

    /// Before a key there may be a question. Where the answer is no the key never went out, and nobody reads that it was pressed.
    #[tokio::test]
    async fn a_key_that_was_denied_is_not_told_as_pressed() {
        let (ok, summary, sent, asked) = ends("denied", &[&["press enter\n"], &["done \"Enviei.\"\n"], &["done \"Enviei.\"\n"]], &[]).await;
        assert_eq!(sent, 0, "{summary}");
        assert!(!ok && !summary.contains("Apertei"), "{summary}");
        assert!(asked.contains("refused: "), "it was the question that kept it");
    }

    /// The one before may have been taken all the same, by a program that shows nothing of it.
    #[tokio::test]
    async fn an_enter_that_showed_nothing_is_not_pressed_again() {
        const WRITES: &[&str] = &["type \"oi\"\npress enter\n"];
        let (lost, taken): (Shows, Shows) = (&[(1, &[1])], &[(1, &[1]), (2, &[0]), (3, &[2])]);
        for (name, again, shows, inputs) in [
            ("again", "press enter\n", lost, 2),
            ("again-break", "type \"\\n\"\n", lost, 2),
            ("again-blinks", "press enter\n", &[(1, &[1, 101]), (2, &[1])], 2),
            ("again-taken", "press enter\n", taken, 3),
            // An empty line in an editor, the frame of a cell, and the number of a step.
            ("again-line", "press enter\n", &[(1, &[1, 101]), (2, &[1, 102]), (3, &[1, 103])], 3),
            ("again-step", "press enter\n", &[(1, &[1, 201]), (2, &[1, 202]), (3, &[1, 203])], 3),
            // With something in between it is another one.
            ("again-text", "type \"oi\"\npress enter\n", &[(1, &[1]), (4, &[2])], 4),
            ("again-other", "press shift+enter\n", &[(1, &[1]), (3, &[2])], 3),
        ] {
            let (ok, summary, sent, asked) = ends(name, &[WRITES, &[again], &["done \"Enviei.\"\n"], &["done \"Enviei.\"\n"]], shows).await;
            let is_held = inputs == 2;
            assert_eq!((sent, ok), (inputs, !is_held), "{name}: {summary}");
            assert_eq!(asked.contains("Nobody can tell whether it was taken"), is_held, "{name}: whether the model reads why");
            assert_eq!(summary.contains("não vi a tela mudar"), is_held, "{name}: {summary}");
        }
    }
}
