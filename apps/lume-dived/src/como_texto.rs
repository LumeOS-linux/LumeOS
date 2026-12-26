//! A text that goes to a field as a text, and never as keys: a button that has the keyboard by then is not pressed by it. The field says first that
//! it takes one, then the window is looked at, and only then all of a line goes in at once. The program may lose it all the same, or have gone on to
//! another field and not told, so the field is read before and after: without the line in it the task ends, and nothing is written a second time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_wm::lume_comp::InputRefused;
use lume_wm::{DiveInputOp, DiveReason, WmState};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::direct::SCREEN;
use crate::escrito::{self, signs};
use crate::porta::De;
use crate::scene::{Caret, Olhar, SceneClient};
use crate::trace;

/// So much goes in at once: lume-comp gives a program no more in one piece.
const MOST: usize = 4000;
/// How often the field may be another one by the time that the text comes. A page may still be telling of the line before.
pub(crate) const TRIES: usize = 3;
/// How long a field may take to show a line.
const SHOWS_IN: Duration = Duration::from_millis(800);
/// How long it may take to say what it holds.
const SAYS_IN: Duration = Duration::from_millis(200);
/// So many letters before the caret are read: all that may go in at once, and what an editor made of it.
const BEHIND: i32 = 2 * MOST as i32;

const TAKES_NONE: &str = "não foi feito: this program takes no text but on keys, and there a text may press a button, so none goes there. Nothing of this was typed. \
     If the same service has a page, open that in the browser with open. If not, tell the user so with say, and stop";
const SAYS_TAKES_NONE: &str = "Não escrevi: este programa não aceita texto de um jeito seguro. Escreva você, ou peça para eu abrir o mesmo serviço no navegador.";
const TOO_OLD: &str = "não foi feito: the lume-comp that runs cannot put a text in a field yet. Nothing of this was typed. Tell the user so with say, and stop";
const SAYS_TOO_OLD: &str = "Não escrevi: a sessão aberta ainda é da versão anterior do sistema. Saia da sessão, entre de novo e peça outra vez.";
const IS_TAKEN: &str = "não foi feito: an input method of the user has the fields. Nothing of this was typed. Tell the user so with say, and stop";
const SAYS_IS_TAKEN: &str = "Não escrevi: há outro método de escrita ligado neste computador. Desligue-o e peça de novo.";
const NOT_STILL: &str = "não foi feito: the field went on changing, so nobody knows where the text would go. Nothing of this was typed. Wait, look at the new picture, and try it once more";
const SAYS_NOT_STILL: &str = "Não escrevi: o campo não parou de mudar. Espere a página ficar pronta e peça de novo.";
/// It went out, so none of these says that nothing was done.
const LOST: &str = "the field does not hold the line that went to it";
const SAYS_LOST: &str = "Parei: o texto que escrevi não apareceu inteiro no campo, e pode ter caído noutro lugar. Não o escrevi outra vez nem apertei Enter. Confira na tela.";
const ELSEWHERE: &str = "the line went to another field than the one that it was for";
const SAYS_ELSEWHERE: &str = "Parei: a página mudou de campo enquanto eu escrevia, e o texto ficou no outro campo. Não o apaguei, não o repeti nem apertei Enter. Confira na tela.";

/// Nothing of this line went out by then, and others of the text may have.
const MOVED: &str = "the page went on to another field before the line went out, so it was not written there";
const SAYS_MOVED: &str = "Parei: a página mudou de campo antes de eu acabar de escrever. Não escrevi nesse outro campo nem apertei Enter. Confira na tela.";

const HAS_BREAKS: &str = "não foi feito: this text has more than one line, and in this field a line break is an Enter, which may press what comes up under it, so the text does not go there with its breaks. \
     Nothing of this was typed. Tell the user so with say, and offer to write it as one paragraph. Write it so only if they ask for that";
const SAYS_HAS_BREAKS: &str = "Não escrevi: o texto tem várias linhas, e aqui mudar de linha é um Enter, que podia aceitar um aviso que abrisse nessa hora. Se quiser, peça para eu escrever tudo num parágrafo só.";

const NO_ENTER: &str = "não foi feito: in a page the Dive presses Enter only in a search and in the address bar, for it may press what comes up under it. Nothing was pressed or typed. \
     To send, click the button that sends: the user is asked about it. A text goes in without a line break at its end. If there is no such button, tell the user with say that the text is written and that they send it, and stop";
const SAYS_NO_ENTER: &str = "Não apertei Enter: numa página ele podia aceitar um aviso que abrisse nessa hora. Se o texto já está no campo, confira e envie você.";

const SENDS_AT_ITS_END: &str = "não foi feito: the Enter at the end of this text sends it, and the user is asked about that only once the text stands in its field. Nothing of this was typed. \
     Write the text without the line break at its end, look at the new picture, and then click what sends it or press enter";
const SAYS_SENDS_AT_ITS_END: &str = "Não escrevi: primeiro ponho o texto no campo, e só depois pergunto se envio. Peça de novo.";

const NO_FIREFOX: &str = "não foi feito: the Dive does not write in Firefox yet, nor in the browsers made from it, and presses no key there: it only looks, clicks and scrolls. Nothing was typed or pressed. \
     Tell the user so with say, and stop";
/// It ends the request, so no model says that it wrote there.
const SAYS_NO_FIREFOX: &str = "Ainda não escrevo nem aperto teclas no Firefox, nem nos navegadores feitos a partir dele. Peça no Chrome.";

/// The names that Firefox and the browsers made from it go by. With what may come behind it, as in "firefox-esr".
const OF_FIREFOX: [&str; 11] = ["firefox", "librewolf", "waterfox", "floorp", "icecat", "palemoon", "seamonkey", "torbrowser", "mullvadbrowser", "zenbrowser", "ffpwa"];
/// The ones that are names of other things too, where nothing says that it is the browser.
const MAY_BE_OF_FIREFOX: [&str; 3] = ["zen", "mullvad", "tor"];

/// Whether a window goes by the name of Firefox or of a browser made from it: `app_id` or one part of it between two dots begins with that name.
fn is_of_firefox(app_id: &str) -> bool {
    let name = app_id.to_lowercase();
    let is_the_browser = |rest: &str| rest.strip_prefix(['-', '_', ' ']).is_some_and(|rest| rest.starts_with("browser"));
    name.split('.').any(|part| part == "zen" || OF_FIREFOX.iter().any(|of| part.starts_with(of)) || MAY_BE_OF_FIREFOX.iter().filter_map(|of| part.strip_prefix(of)).any(is_the_browser))
}

/// Whether `op` types something or presses a key. To let go of one is neither.
fn is_of_the_keyboard(op: &DiveInputOp) -> bool {
    matches!(op, DiveInputOp::TypeText { .. } | DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { pressed: true, .. })
}

const NO_SUPER: &str = "não foi feito: the Dive presses no shortcut with super, and does not open the launcher: such a key goes to the window in front and nowhere else. Nothing was pressed. \
     To open an app write open \"Name\"";
const SAYS_NO_SUPER: &str = "Ainda não uso atalhos com a tecla Super, nem abro o lançador.";

fn is_super(key: &str) -> bool {
    let name = key.trim().to_lowercase();
    lume_dive_core::keys::canonical(key).is_some_and(lume_dive_core::keys::is_super) || ["super", "meta", "hyper", "mod4", "logo"].iter().any(|of| name.starts_with(of))
}

/// Whether none of `keys` is Super, by whatever name.
pub(crate) fn without_super(keys: &[String]) -> Result<(), String> {
    if super_is_out() && keys.iter().any(|key| is_super(key)) { Err(NO_SUPER.into()) } else { Ok(()) }
}

/// The keys that `ops` press.
fn pressed(ops: &[DiveInputOp]) -> Vec<String> {
    ops.iter()
        .flat_map(|op| match op {
            DiveInputOp::KeyCombo { keys } => keys.clone(),
            DiveInputOp::KeySym { keysym, pressed: true } => vec![keysym.clone()],
            _ => Vec::new(),
        })
        .collect()
}

/// Of Super none goes anywhere, and of Firefox neither a letter nor a key goes to `id`. A scene presses keys too.
pub(crate) fn may_type(wm: &WmState, id: &str, ops: &[DiveInputOp]) -> Result<(), String> {
    without_super(&pressed(ops))?;
    if firefox_is_out() && ops.iter().any(is_of_the_keyboard) { may_have_keys(wm, id) } else { Ok(()) }
}

fn may_have_keys(wm: &WmState, id: &str) -> Result<(), String> {
    let is_so = firefox_is_out() && wm.windows.iter().any(|w| w.id == id && is_of_firefox(&w.app_id));
    if is_so { Err(NO_FIREFOX.into()) } else { Ok(()) }
}

/// The same for all of `vai`, before anything is asked about it.
pub(crate) fn may_go(wm: &WmState, vai: &crate::porta::Vai<'_>) -> Result<(), String> {
    use crate::porta::Vai;
    match vai {
        // One that was held before counts for whatever is pressed with it.
        Vai::Entrada { ops, presas, .. } if crate::direct::presses(ops) && without_super(&presas.teclas).is_err() => Err(NO_SUPER.into()),
        Vai::Entrada { ops, janela, .. } => may_type(wm, janela, ops),
        Vai::Texto { janela, .. } | Vai::Cena { janela } => may_have_keys(wm, janela),
        // One that holds a key while it lasts.
        Vai::Arrasto { presas, janela, .. } if !presas.teclas.is_empty() => may_have_keys(wm, janela),
        _ => Ok(()),
    }
}

/// What the user reads when `why` ends the request, as no other act there would do.
pub(crate) fn nobody_can(why: &str) -> Option<&'static str> {
    [(NO_FIREFOX, SAYS_NO_FIREFOX), (NO_MOVIDESK, SAYS_NO_MOVIDESK)].into_iter().find(|(known, _)| why.contains(known)).map(|(_, says)| says)
}

const NO_MOVIDESK: &str = "não foi feito: the Dive does nothing in Movidesk yet: it only looks and scrolls there. Nothing was clicked, typed or pressed. Do not try it in another way. \
     Tell the user so with say, and stop";
const SAYS_NO_MOVIDESK: &str = "Nesta versão ainda não mexo no Movidesk. Leia comigo, mas clique e envie você.";

/// Whether a page is of Movidesk, by all of the name of its site. The title counts only where the address is not told.
fn is_of_movidesk(address: Option<&str>, title: &str) -> bool {
    let url = address.and_then(|address| reqwest::Url::parse(address.trim()).ok()).filter(|url| ["http", "https"].contains(&url.scheme()));
    match url.as_ref().and_then(|url| url.host_str()) {
        Some(host) => {
            let host = host.trim_end_matches('.');
            host == "movidesk.com" || host.ends_with(".movidesk.com")
        }
        None => title.to_lowercase().contains("movidesk"),
    }
}

/// To call for `vai` right after [`crate::trava::deixa`], which has just read the address of the page: whether it is of a site where the Dive does nothing.
pub(crate) fn may_touch(st: &SharedState, vai: &crate::porta::Vai<'_>) -> Result<(), String> {
    use crate::porta::Vai;
    let id = match vai {
        Vai::Entrada { ops, janela, .. } if ops.iter().any(is_of_the_keyboard) || crate::direct::presses(ops) => *janela,
        Vai::Arrasto { janela, .. } | Vai::Texto { janela, .. } | Vai::Cena { janela } => *janela,
        _ => return Ok(()),
    };
    let Some(window) = st.wm_state.windows.iter().find(|w| w.id == id && crate::actions::is_browser(&w.app_id)) else { return Ok(()) };
    let address = crate::trava::page_of(st, id).or_else(|| crate::trava::page_in_the_picture(st, id));
    if is_of_movidesk(address.as_deref(), &window.title) { Err(NO_MOVIDESK.into()) } else { Ok(()) }
}

#[cfg(not(test))]
const fn firefox_is_out() -> bool {
    true
}

#[cfg(not(test))]
const fn super_is_out() -> bool {
    true
}

/// The tests of what happens around a key that stays down have Super too.
#[cfg(test)]
fn super_is_out() -> bool {
    tests::SUPER_IS_OUT.get()
}

/// Most tests have a window of Firefox for any browser, so it is out only in those that say so.
#[cfg(test)]
fn firefox_is_out() -> bool {
    tests::FIREFOX_IS_OUT.get()
}

/// Why a text that would send itself does not go out: the yes to it would be for a text that is not there yet.
pub(crate) const FIRST_THE_TEXT: &str = SENDS_AT_ITS_END;

/// Whether a line break may go into a field of a page as a part of its text. Browsers and the editors in them take one so where all of the text goes in
/// at once: a break by itself is lost, and the lines around it stand as one.
#[cfg(not(test))]
fn pages_take_breaks() -> bool {
    true
}

#[cfg(test)]
fn pages_take_breaks() -> bool {
    tests::PAGES_TAKE_BREAKS.get()
}

/// Why the breaks of a text do not go to a terminal in a page.
pub(crate) const BREAKS_STAY_OUT: &str = HAS_BREAKS;

/// Why an Enter that may send does not go to a page.
pub(crate) const ENTER_STAYS_OUT: &str = NO_ENTER;

/// The programs that take a text with line breaks, beside the pages of a browser. One comes in here only once it was measured with such a text. In the
/// Editor they go on keys, as its letters do, and there no key presses anything.
const TAKES_LINES: [&str; 1] = ["lume-edit"];

/// The browsers whose pages take one, by all of the name that the window goes by, in small letters. lume-comp has the same list, and
/// has to change along with it.
const BROWSERS: [&str; 26] = [
    "firefox", "org.mozilla.firefox", "firefox-esr", "firefox-developer-edition", "firefox-nightly", "librewolf", "io.gitlab.librewolf-community", "zen", "zen-browser", "app.zen_browser.zen",
    "google-chrome", "google-chrome-stable", "google-chrome-beta", "google-chrome-unstable", "com.google.chrome", "chromium", "chromium-browser", "org.chromium.chromium",
    "brave-browser", "com.brave.browser", "vivaldi", "vivaldi-stable", "com.vivaldi.vivaldi", "microsoft-edge", "microsoft-edge-stable", "com.microsoft.edge",
];
/// How the windows of a site that is installed as an app begin. Its own name comes next, and then the profile: "chrome-hnpfjngllnobngcgfapefoaidbinmjnm-Default",
/// "chrome-web.whatsapp.com__-Profile_1".
const BROWSER_APPS: [&str; 4] = ["chrome-", "brave-", "msedge-", "vivaldi-"];

fn has_pages(app_id: &str) -> bool {
    let name = app_id.to_lowercase();
    let of_a_site = |rest: &str| rest.rsplit_once('-').is_some_and(|(site, profile)| !site.is_empty() && (profile == "default" || profile.starts_with("profile")));
    BROWSERS.contains(&name.as_str()) || BROWSER_APPS.iter().filter_map(|begins| name.strip_prefix(begins)).any(of_a_site)
}

/// How a line break inside of a text goes to a window. The one that ends a text is an Enter anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Breaks {
    /// Along with the lines around it.
    InTheText,
    /// By the key, as before: only where the letters are keys too.
    ByEnter,
    Nowhere,
}

pub(crate) fn breaks(wm: &WmState, id: &str) -> Breaks {
    match wm.windows.iter().find(|w| w.id == id) {
        Some(window) if crate::espaco::lumeos(window).is_some_and(|name| TAKES_LINES.contains(&name)) => Breaks::ByEnter,
        // In no terminal, where each line may run.
        Some(window) if pages_take_breaks() && has_pages(&window.app_id) && !crate::pergunta::runs_commands(window) => Breaks::InTheText,
        _ => Breaks::Nowhere,
    }
}

/// Before the first letter of `all`: whether its line breaks may go to `id`, where the keyboard is as `olhar` says.
pub(crate) fn may_break(wm: &WmState, id: &str, olhar: Option<&Olhar>, all: &str) -> Result<(), String> {
    let inside = all.strip_suffix('\n').unwrap_or(all);
    let goes = !inside.contains('\n')
        || match breaks(wm, id) {
            Breaks::ByEnter => true,
            Breaks::InTheText => olhar.is_some_and(Olhar::tem_linhas),
            Breaks::Nowhere => false,
        };
    if goes { Ok(()) } else { Err(HAS_BREAKS.into()) }
}

/// Whether [`may_break`] let the breaks of `all` through along with its lines, and the field has to be known to be of no terminal first.
pub(crate) fn go_along(wm: &WmState, id: &str, all: &str) -> bool {
    all.strip_suffix('\n').unwrap_or(all).contains('\n') && breaks(wm, id) == Breaks::InTheText
}

/// Whether a line break in `all` can only be a part of the text, in a page that takes one so.
pub(crate) fn has_only_inner_breaks(all: &str) -> bool {
    is_on() && pages_take_breaks() && !all.ends_with('\n') && !all.contains(['\t', '\r'])
}

/// Whether `all` ends in an Enter that goes to a program which is no browser. For a page [`ENTER_STAYS_OUT`] is said.
pub(crate) fn sends_at_its_end(wm: &WmState, id: &str, all: &str) -> bool {
    is_on() && all.ends_with('\n') && !takes_keys(wm, id) && !wm.windows.iter().any(|w| w.id == id && crate::actions::is_browser(&w.app_id))
}

/// Whether the first one of `letters`, which are all that is left of a text, goes on a key.
pub(crate) fn is_a_key(letters: &[char], breaks: Breaks) -> bool {
    match letters {
        ['\t', ..] | ['\n'] => true,
        ['\n', ..] => breaks != Breaks::InTheText,
        _ => false,
    }
}

/// Without it all of a text goes on keys, as before.
#[cfg(not(test))]
pub(crate) const fn is_on() -> bool {
    true
}

/// The tests of what happens around a text have it on keys, but for those that say so.
#[cfg(test)]
pub(crate) fn is_on() -> bool {
    tests::IS_ON.get()
}

/// Whether what is written in `id` goes on keys: the launcher, which is no window, and the Editor. Neither has a button that a text would press.
/// They are known by the program that runs, and never by a title. A window that nobody knows of is none of them.
pub(crate) fn takes_keys(wm: &WmState, id: &str) -> bool {
    id == SCREEN || wm.windows.iter().find(|w| w.id == id).is_some_and(crate::espaco::takes)
}

/// The text of `ops`, when that is all there is in them and it is for a field of `id`.
pub(crate) fn text_of<'a>(wm: &WmState, ops: &'a [DiveInputOp], id: &str, de: De<'_>) -> Option<&'a str> {
    match ops {
        [DiveInputOp::TypeText { text }] if is_on() && matches!(de, De::Texto(_)) && !takes_keys(wm, id) => Some(text),
        _ => None,
    }
}

/// Whether `ops` would type letters where only a text may go. A scene writes on its board, which asks for its own rules.
pub(crate) fn is_barred(wm: &WmState, ops: &[DiveInputOp], id: &str, de: De<'_>) -> bool {
    is_on() && !matches!(de, De::Cena | De::TextoDaCena(_)) && !takes_keys(wm, id) && ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { .. }))
}

/// For the model, why nothing goes on keys instead.
pub(crate) const BARRED: &str = TAKES_NONE;
pub(crate) const COMP_TOO_OLD: &str = TOO_OLD;

/// What goes in at once of `letters`, which begin with one: up to the end of the line, or a letter at a time for a text with a pace of its own. A
/// long line breaks off behind a word, so that no sign is cut in two.
pub(crate) fn piece(letters: &[char], one_by_one: bool, breaks: Breaks) -> (Vec<DiveInputOp>, usize) {
    let line = (0..letters.len()).take_while(|at| !is_a_key(&letters[*at..], breaks)).count();
    let mut count = if one_by_one { 1 } else { line };
    let mut bytes = 0;
    if let Some(over) = letters[..count].iter().position(|letter| {
        bytes += letter.len_utf8();
        bytes > MOST
    }) {
        count = letters[..over].iter().rposition(|letter| *letter == ' ').map_or(over, |at| at + 1);
    }
    (vec![DiveInputOp::TypeText { text: letters[..count].iter().collect() }], count)
}

/// Whether lume-comp turned the text down for the field alone, which may be asked again.
pub(crate) fn is_another_field(err: &std::io::Error) -> bool {
    InputRefused::reason_of(err) == Some(DiveReason::FieldChanged)
}

/// For the model, what lume-comp said of a text.
pub(crate) fn why(err: &std::io::Error) -> Option<&'static str> {
    match InputRefused::reason_of(err)? {
        DiveReason::NoTextInput => Some(TAKES_NONE),
        DiveReason::InputMethodInUse => Some(IS_TAKEN),
        DiveReason::FieldChanged => Some(NOT_STILL),
        DiveReason::LinesInTerminal => Some(HAS_BREAKS),
        _ => None,
    }
}

/// What the user reads when the model insists on what was turned down for `why`.
pub(crate) fn says(why: &str) -> Option<&'static str> {
    [(TAKES_NONE, SAYS_TAKES_NONE), (TOO_OLD, SAYS_TOO_OLD), (IS_TAKEN, SAYS_IS_TAKEN), (HAS_BREAKS, SAYS_HAS_BREAKS), (NO_ENTER, SAYS_NO_ENTER), (SENDS_AT_ITS_END, SAYS_SENDS_AT_ITS_END), (NOT_STILL, SAYS_NOT_STILL), (NO_SUPER, SAYS_NO_SUPER)].into_iter().find(|(known, _)| why.contains(known)).map(|(_, says)| says)
}

/// What the user reads when `why` ends the task.
pub(crate) fn ends_with(why: &str) -> Option<&'static str> {
    [(LOST, SAYS_LOST), (ELSEWHERE, SAYS_ELSEWHERE), (MOVED, SAYS_MOVED)].into_iter().find(|(known, _)| why.contains(known)).map(|(_, says)| says)
}

/// The field with the keyboard right before a line goes to it.
pub(crate) struct Before {
    client: SceneClient,
    id: String,
    olhar: Option<Olhar>,
    says: Option<String>,
    carets: Vec<Caret>,
}

async fn look(client: &SceneClient, wm: &WmState, id: &str) -> Option<Olhar> {
    let window = wm.windows.iter().find(|w| w.id == id)?;
    client.olha(window, wm).await
}

pub(crate) async fn before(shared: &Arc<Mutex<SharedState>>, id: &str) -> Before {
    let (client, wm) = {
        let st = shared.lock().await;
        (st.scene_client.clone(), st.wm_state.clone())
    };
    let olhar = look(&client, &wm, id).await;
    let (says, carets) = match &olhar {
        Some(olhar) => {
            let (says, carets) = tokio::join!(tokio::time::timeout(SAYS_IN, client.text_at(olhar)), tokio::time::timeout(SAYS_IN, client.so_many_before_the_caret(olhar, BEHIND)));
            (says.ok().flatten(), carets.unwrap_or_default())
        }
        None => (None, Vec::new()),
    };
    Before { client, id: id.into(), olhar, says, carets }
}

/// Whether the caret stands behind the end of `text` now, and did not before, with room for all of it. One part of the field is enough: an editor
/// made of paragraphs tells nothing of the whole, and the paragraph may still tell of the time before while the words in it are right.
fn stands_behind(was: &[Caret], now: &[Caret], text: &str) -> bool {
    // An editor puts accents and makes signs of its own.
    let words = escrito::letters(text);
    let long = words.len();
    let ends = |says: &str| if words.is_empty() { signs(says).ends_with(&signs(text)) } else { escrito::letters(says).ends_with(&words) && escrito::times_in_lines(text, says) > 0 };
    now.iter().any(|one| !was.contains(one) && usize::try_from(one.caret).is_ok_and(|caret| caret >= long) && ends(&one.says))
}

/// Whether a field that said `was` holds `text` as well by now.
fn has_come(was: Option<&str>, now: Option<&str>, text: &str) -> bool {
    let Some(now) = now else { return false };
    let is_new = || escrito::times_in_lines(text, now) > was.map_or(0, |was| escrito::times_in_lines(text, was));
    if text.contains('\n') {
        return if escrito::letters(text).is_empty() { was.is_some_and(|was| signs(was) != signs(now)) } else { is_new() };
    }
    // A game takes each word out of its field with the space behind it.
    let is_taken = text == " " && now.trim().is_empty() && was.is_some_and(|was| !was.trim().is_empty());
    is_taken || was.is_some_and(|was| was != now && escrito::holds_it_too(was, text, now)) && (escrito::letters(text).is_empty() || is_new())
}

impl Before {
    /// Whether the line may still go to the field that was there `at_first`, by what has the keyboard now.
    pub(crate) fn is_still(&self, at_first: Option<&Self>) -> Result<(), String> {
        let Some(now) = self.olhar.as_ref().filter(|now| now.campo().is_some()) else { return Err(MOVED.into()) };
        match at_first.map(|first| first.olhar.as_ref()) {
            Some(Some(first)) if !first.same_place(now) => Err(MOVED.into()),
            _ => Ok(()),
        }
    }

    /// After `text` went out: whether it is in the field. Of what stands there nothing is told.
    pub(crate) async fn holds(&self, shared: &Arc<Mutex<SharedState>>, text: &str) -> Result<(), String> {
        let began = Instant::now();
        let went = self.reads(shared, text, began).await;
        let is = match &went {
            Ok(()) => "there",
            Err(why) if why == ELSEWHERE => "elsewhere",
            Err(_) => "lost",
        };
        trace::emit("direct.inserted", json!({ "is": is, "ms": began.elapsed().as_millis() as u64, "letters": text.chars().count() }));
        went
    }

    async fn reads(&self, shared: &Arc<Mutex<SharedState>>, text: &str, began: Instant) -> Result<(), String> {
        let Some(field) = &self.olhar else { return Err(LOST.into()) };
        loop {
            let (says, carets) = tokio::join!(tokio::time::timeout(SAYS_IN, self.client.text_at(field)), tokio::time::timeout(SAYS_IN, self.client.so_many_before_the_caret(field, BEHIND)));
            let (says, carets) = (says.ok().flatten(), carets.unwrap_or_default());
            // One that tells all that it holds is believed, and the caret is only for one that does not.
            let is_there = if says.is_some() && self.says.is_some() || text.contains('\n') { has_come(self.says.as_deref(), says.as_deref(), text) } else { stands_behind(&self.carets, &carets, text) };
            if is_there {
                return Ok(());
            }
            if began.elapsed() >= SHOWS_IN {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Where it is then may be told by the field that has the keyboard now.
        let wm = shared.lock().await.wm_state.clone();
        let Some(now) = look(&self.client, &wm, &self.id).await.filter(|now| now.campo().is_some() && !field.same_place(now)) else { return Err(LOST.into()) };
        let carets = tokio::time::timeout(SAYS_IN, self.client.so_many_before_the_caret(&now, BEHIND)).await.unwrap_or_default();
        Err(if stands_behind(&[], &carets, text) { ELSEWHERE.into() } else { LOST.into() })
    }
}


#[cfg(test)]
pub(crate) mod tests {
    use serde_json::Value;

    use super::*;
    use crate::daemon;
    use crate::direct::tests::sent;
    use crate::scene::tests::{CURSOR, OLHAR, SAYS, TERMINAL, WIDTH, campo, element, mostra};
    use crate::scene::{Element, ObjRef};
    use crate::trava::tests::vista_de;

    thread_local! {
        pub(crate) static IS_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(crate) static PAGES_TAKE_BREAKS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
        pub(crate) static FIREFOX_IS_OUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(crate) static SUPER_IS_OUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    const SITE: Option<&str> = Some("https://chat.com/c/1");

    /// What the window does with a text.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Does {
        Takes,
        /// The keyboard went to a button meanwhile, and the program says nothing.
        Loses,
        /// Of each line only the beginning.
        Cuts,
        /// A word amid it is another one of the same length, also where the field does not tell its text as a whole.
        Swaps,
        SwapsInParagraphs,
        /// Its beginning is not there.
        Eats,
        /// The breaks of the lines are not there, or a space is there for each.
        Glues,
        Spaces,
        /// A comma less, and it is another amount.
        LosesAComma,
        /// The page went on to another field.
        GoesOn,
        /// The field is another one so many times by the time that the text comes.
        Changes(usize),
        TakesNone,
        IsTaken,
        /// The field is made of paragraphs. It does not tell its text as a whole, and the caret only in the one that it is in.
        InParagraphs,
        /// It turns the text down, and by then another field has the keyboard.
        Moves,
        /// A box comes up once the field was asked.
        Opens,
        /// The user clicks in the window once the field was asked, or once it got the text and before it says so, or in another window.
        Clicked,
        ClickedLate,
        ClickedElsewhere,
        /// And the window did not say whether the text came.
        ClickedUnsure,
    }

    #[derive(Default)]
    struct Page {
        holds: String,
        other: String,
        number: u64,
        changed: usize,
        is_in_the_other: bool,
        has_a_box: bool,
    }

    /// A field with room for more than one line.
    fn area() -> Element {
        Element { states: campo().states | 1 << crate::scene::STATE_MULTI_LINE, ..campo() }
    }

    fn other() -> Element {
        Element { states: area().states, ..element("Outro", 0.0, 90.0, false) }
    }

    /// How it ends to write `text` in a window of `app` that holds `had`, and what went out.
    async fn writes(name: &str, app: &str, had: &str, text: &str, does: Does, wpm: Option<u16>) -> (Result<(), String>, Vec<String>) {
        let site = SITE.filter(|_| crate::actions::is_browser(app));
        let (shared, _tela, sock, seen) = vista_de(app, &format!("como-texto-{name}"), Some(mostra("1", site, Some(&area()), &[]))).await;
        let page = Arc::new(std::sync::Mutex::new(Page { holds: had.into(), ..Page::default() }));
        let at = Arc::clone(&page);
        let there = sock.clone();
        daemon::tests::puts_text(&sock, move |op| {
            let clicks = match does {
                Does::Clicked => (op["type"] == "prepare_text").then_some("1"),
                Does::ClickedLate | Does::ClickedUnsure => (op["type"] == "insert_text").then_some("1"),
                Does::ClickedElsewhere => Some("2"),
                _ => None,
            };
            if let Some(id) = clicks {
                daemon::tests::hand_in(&there, id);
            }
            let mut page = at.lock().unwrap();
            let refuses = |reason: &str| json!({ "ok": false, "error": "refused: no", "reason": reason, "ops_done": 0, "typed": 0 });
            if op["type"] == "prepare_text" {
                page.number += 1;
                page.has_a_box = does == Does::Opens;
                return match does {
                    Does::TakesNone => refuses("no_text_input"),
                    Does::IsTaken => refuses("input_method_in_use"),
                    _ => json!({ "ok": true, "field": page.number, "ops_done": 1, "typed": 0 }),
                };
            }
            let text = op["text"].as_str().unwrap();
            if op["field"] != page.number || does == Does::Moves && page.changed == 0 || matches!(does, Does::Changes(times) if page.changed < times) {
                page.changed += 1;
                page.is_in_the_other = does == Does::Moves;
                return refuses("field_changed");
            }
            match does {
                Does::Loses => {}
                Does::Cuts => page.holds.extend(text.chars().take(3)),
                Does::GoesOn => {
                    page.other.push_str(text);
                    page.is_in_the_other = true;
                }
                Does::InParagraphs => page.holds = text.into(),
                Does::Swaps => page.holds.push_str(&text.replace("dia", "tio")),
                Does::SwapsInParagraphs => page.holds = text.replace("dia", "tio"),
                Does::Eats => page.holds.extend(text.chars().skip(4)),
                Does::Spaces => page.holds.push_str(&text.replace('\n', " ")),
                Does::LosesAComma => page.holds.push_str(&text.replace(',', "")),
                Does::Glues => page.holds.push_str(&text.replace('\n', "")),
                _ => page.holds.push_str(text),
            }
            if does == Does::ClickedUnsure {
                return json!({ "ok": false, "error": "refused: the app did not confirm the input in time", "reason": "not_confirmed", "ops_done": 1, "typed": 0 });
            }
            json!({ "ok": true, "inserted": text.chars().count(), "ops_done": 1, "typed": 0 })
        });
        let at = Arc::clone(&page);
        OLHAR.set(Some(Box::new(move |id| {
            let page = at.lock().unwrap();
            Some(if page.has_a_box { mostra(id, site, Some(&area()), &["/caixa"]) } else { mostra(id, site, Some(&if page.is_in_the_other { other() } else { area() }), &[]) })
        })));
        let at = Arc::clone(&page);
        CURSOR.set(Some(Box::new(move |field| {
            let page = at.lock().unwrap();
            let says = if field == "Outro" { &page.other } else { &page.holds };
            let all: Vec<char> = says.chars().collect();
            Some((all.len() as i32, all.iter().collect()))
        })));
        let at = Arc::clone(&page);
        SAYS.set(Some(Box::new(move || (!matches!(does, Does::InParagraphs | Does::SwapsInParagraphs)).then(|| at.lock().unwrap().holds.clone()))));
        IS_ON.set(true);
        let went = daemon::as_task(&shared, crate::direct::write(&shared, text, wpm, false)).await;
        IS_ON.set(false);
        (OLHAR.take(), CURSOR.take(), SAYS.take());
        (went, ways(&seen))
    }

    /// The text went out, the window did not say that it came, and the hand of the user was there meanwhile: nobody says that nothing was done.
    #[tokio::test]
    async fn a_text_that_nobody_confirmed_behind_the_hand_is_not_called_undone() {
        let (went, ways) = writes("unsure-hand", "org.gnome.Notes", "", "bom dia", Does::ClickedUnsure, None).await;
        let why = went.unwrap_err();
        assert!(!why.contains("não foi feito") && crate::mao::ends_with(&why).is_some_and(|says| says.contains("pode ter caído")), "{why}");
        assert_eq!(ways, ["prepare", "bom dia"]);
    }

    fn ways(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
        let way = |op: &Value| match op["type"].as_str().unwrap() {
            "prepare_text" => "prepare".into(),
            "insert_text" => op["text"].as_str().unwrap().to_string(),
            "type_text" => format!("keys {}", op["text"].as_str().unwrap()),
            "key_sym" => format!("keys {} {}", op["keysym"].as_str().unwrap(), op["pressed"]),
            _ => op["keys"][0].as_str().unwrap_or("other").to_string(),
        };
        sent(seen).iter().map(way).collect()
    }

    #[test]
    fn a_line_goes_in_at_once_and_a_long_one_breaks_off_behind_a_word() {
        let of = |text: &str, one_by_one| {
            let (ops, count) = piece(&text.chars().collect::<Vec<_>>(), one_by_one, Breaks::ByEnter);
            let [DiveInputOp::TypeText { text }] = &ops[..] else { panic!("{ops:?}") };
            assert_eq!(text.chars().count(), count);
            text.clone()
        };
        assert_eq!(of("bom dia, 😀\ntudo", false), "bom dia, 😀");
        assert_eq!(of("bom\tdia", false), "bom");
        assert_eq!(of("bom dia", true), "b");
        let long = "são ".repeat(1500);
        let first = of(&long, false);
        assert!(first.len() <= MOST && first.len() > MOST - 10 && first.ends_with(' '));
        assert!(of(&"ã".repeat(3000), false).len() <= MOST, "one without a space as well");
    }

    #[test]
    fn a_line_is_there_only_where_it_was_not_before() {
        for (name, was, now, text, is) in [
            ("came", "", "bom dia", "bom dia", true),
            ("behind", "olá, ", "olá, bom dia", "bom dia", true),
            ("amid", "olá, Ana", "olá, bom dia Ana", "bom dia ", true),
            ("the-same-stood-there", "bom dia", "bom dia", "bom dia", false),
            ("the-same-again", "bom dia", "bom diabom dia", "bom dia", true),
            ("lost", "olá", "olá", "bom dia", false),
            ("cut", "", "bom", "bom dia", false),
            ("a-word-of-another", "olá, ", "olá, bom tio Ana", "bom dia Ana", false),
            ("a-long-one-cut", "", "bom dia a todos vo", "bom dia a todos vocês", false),
            ("only-signs", "", ":)", ":)", true),
            ("taken-by-a-game", "casa", "", " ", true),
            ("nothing-taken", "", "", " ", false),
        ] {
            assert_eq!(has_come(Some(was), Some(now), text), is, "{name}");
        }
        assert!(!has_come(None, Some("bom dia"), "bom dia") && !has_come(Some(""), None, "bom dia"), "one that does not say");
        let at = |caret, says: &str| vec![Caret { obj: ObjRef::for_test("a", "p"), caret, says: says.into() }];
        for (name, was, now, is) in [("came", at(2, "oi"), at(9, "oibom dia"), true), ("stood-there", at(7, "bom dia"), at(7, "bom dia"), false), ("no-break", at(0, ""), at(7, "Bom\u{a0}dia"), true), ("cut", at(0, ""), at(5, "bom d"), false), ("only-its-end", at(0, ""), at(3, "dia"), false), ("accents", at(0, ""), at(7, "bóm día"), true)] {
            assert_eq!(stands_behind(&was, &now, "bom dia"), is, "{name}");
        }
    }

    #[tokio::test]
    async fn all_of_a_text_goes_in_at_once() {
        TERMINAL.set(Some(crate::scene::Terminal::No));
        let (went, ways) = writes("lines", "google-chrome", "olá, ", "bom dia\ntudo bem?", Does::Takes, Some(600)).await;
        TERMINAL.set(None);
        assert_eq!((went, ways.join("|")), (Ok(()), "prepare|bom dia\ntudo bem?".into()), "with a break in it, whatever its pace: a break by itself is lost");
        let (went, ways) = writes("program", "org.gnome.Notes", "", "bom dia", Does::Takes, None).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "prepare|bom dia".into()));
        // The programs that were measured are in a list, and no other one gets a letter or an Enter of it.
        for app in ["org.gnome.Notes", "teams-for-linux", "nobody.knows.it", "org.knowledge.App", "foot", "org.lumeos.Term", "test:lume-files", "test:lume-settings", "lume-edit"] {
            let (went, ways) = writes(&format!("lines-{app}"), app, "", "bom dia\ntudo bem?", Does::Takes, None).await;
            assert_eq!(ways, [""; 0], "{app}: {went:?}");
            assert!(went.is_err(), "{app}");
        }
        let (went, ways) = writes("lines-editor", "test:lume-edit", "", "oi\ntu", Does::Takes, None).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "keys oi|Return|keys tu".into()));
        let at = |app: &str| WmState { windows: vec![crate::daemon::tests::window("1", app, (0, 0, 800, 600), true)], ..WmState::default() };
        assert_eq!([breaks(&at("nobody.knows.it"), "1"), breaks(&at("foot"), "1"), breaks(&at("firefox"), SCREEN), breaks(&at("test:lume-edit"), "1")], [Breaks::Nowhere, Breaks::Nowhere, Breaks::Nowhere, Breaks::ByEnter]);
        let (went, ways) = writes("paragraphs", "google-chrome", "", "bom dia", Does::InParagraphs, None).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "prepare|bom dia".into()), "an editor that tells nothing of the whole");
        let (went, ways) = writes("pace", "google-chrome", "", "a b", Does::Takes, Some(600)).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "prepare|a|prepare| |prepare|b".into()), "one that has its own pace");
    }

    /// In a page an Enter in the middle of a text may press what comes up under it. So none goes out there: the breaks go in with the text, all of it
    /// at once, or nothing does.
    #[tokio::test]
    async fn no_text_for_a_page_has_an_enter_in_it() {
        for app in ["google-chrome", "firefox"] {
            PAGES_TAKE_BREAKS.set(false);
            for text in ["bom dia\ntudo bem?", "bom dia\n\n", "\nbom dia", "- um\n- dois\n"] {
                let (went, ways) = writes(&format!("breaks-none-{app}-{}", text.len()), app, "", text, Does::Takes, None).await;
                assert_eq!(ways, [""; 0], "{app} {text:?}: {went:?}");
                assert_eq!(crate::espaco::says(&went.unwrap_err()).as_deref(), Some(SAYS_HAS_BREAKS), "{app} {text:?}");
            }
            PAGES_TAKE_BREAKS.set(true);
            for is in [crate::scene::Terminal::Yes, crate::scene::Terminal::Untold] {
                TERMINAL.set(Some(is));
                let (went, ways) = writes(&format!("breaks-terminal-{app}-{is:?}"), app, "", "ls\nrm -r fotos", Does::Takes, None).await;
                assert_eq!(ways, [""; 0], "{app} {is:?}: {went:?}");
                assert_eq!(crate::espaco::says(&went.unwrap_err()).as_deref(), Some(SAYS_HAS_BREAKS), "{app} {is:?}");
            }
            TERMINAL.set(Some(crate::scene::Terminal::No));
            // Nor to a box that nobody could read in, or that does not say how wide it is.
            for width in [Some(9), Some(-1), None] {
                WIDTH.set(width);
                let (went, ways) = writes(&format!("breaks-narrow-{app}-{width:?}"), app, "", "ls\nrm -r fotos", Does::Takes, None).await;
                assert_eq!(ways, [""; 0], "{app} {width:?}: {went:?}");
                assert_eq!(crate::espaco::says(&went.unwrap_err()).as_deref(), Some(SAYS_HAS_BREAKS), "{app} {width:?}");
            }
            WIDTH.set(Some(300));
            let (went, ways) = writes(&format!("breaks-go-{app}"), app, "olá", "bom dia\n\ntudo bem?\n", Does::Takes, None).await;
            assert_eq!((went, ways.join("|")), (Ok(()), "prepare|bom dia\n\ntudo bem?|Return".into()), "{app}: only the last one sends");
            // The first line alone is not all of it.
            let (went, ways) = writes(&format!("breaks-cut-{app}"), app, "", "bom\ntudo bem?\n", Does::Cuts, None).await;
            assert_eq!(ways, ["prepare", "bom\ntudo bem?"], "{app}: {went:?}");
            assert_eq!(crate::direct::ends_with(&went.unwrap_err()), Some(SAYS_LOST), "{app}");
            TERMINAL.set(None);
        }
        let wm = WmState { windows: vec![crate::daemon::tests::window("1", "firefox", (0, 0, 800, 600), true)], ..WmState::default() };
        let one_line = Element { states: 1 << crate::scene::STATE_EDITABLE, ..campo() };
        assert!(may_break(&wm, "1", Some(&mostra("1", SITE, Some(&one_line), &[])), "a\nb").is_err(), "a field of one line has no room for two");
        assert!(may_break(&wm, "1", None, "a\nb").is_err() && may_break(&wm, "1", None, "a b\n").is_ok());
        // In a terminal each line runs, also in one that is no page.
        let shell = WmState { windows: vec![crate::daemon::tests::window("1", "foot", (0, 0, 800, 600), true)], ..WmState::default() };
        let area = mostra("1", None, Some(&area()), &[]);
        for on in [true, false] {
            PAGES_TAKE_BREAKS.set(on);
            assert!(may_break(&shell, "1", Some(&area), "ls\nrm -r fotos").is_err(), "{on}");
        }
        PAGES_TAKE_BREAKS.set(false);
    }

    /// Each browser of that family, also one that takes no line breaks, and no program that has the name only in the middle of its own.
    #[test]
    fn firefox_is_known_by_all_its_names() {
        for name in [
            "firefox", "Firefox", "org.mozilla.firefox", "firefox-esr", "firefox-developer-edition", "firefoxdeveloperedition", "firefox-nightly", "librewolf", "io.gitlab.librewolf-community",
            "zen", "zen-browser", "app.zen_browser.zen", "waterfox", "net.waterfox.waterfox", "floorp", "one.ablaze.floorp", "Mullvad Browser", "mullvad-browser", "net.mullvad.MullvadBrowser",
            "Tor Browser", "org.torproject.torbrowser-launcher", "FFPWA-01H7Q2",
        ] {
            assert!(is_of_firefox(name), "{name}");
        }
        // All of the list of the line breaks is of one family or of the other.
        assert_eq!(BROWSERS.iter().filter(|name| is_of_firefox(name)).count(), 10);
        for name in ["", "google-chrome", "chromium", "brave-browser", "microsoft-edge", "vivaldi-stable", "chrome-web.whatsapp.com__-Default", "my-firefox", "com.example.sync-firefox-tabs", "zenity", "zenmap", "mullvad-vpn", "torrent", "tor-monitor", "org.lumeos.Edit", "foot"] {
            assert!(!is_of_firefox(name), "{name}");
        }
    }

    /// No letter, no key and no scene, and nobody is asked. What the pointer does there goes on.
    #[tokio::test]
    async fn nothing_of_the_keyboard_goes_to_firefox() {
        use crate::porta::{Presas, Vai, passes};
        FIREFOX_IS_OUT.set(true);
        let combo = |keys: &[&str]| vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }];
        let click = vec![DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let goes_up = vec![DiveInputOp::KeySym { keysym: "Control_L".into(), pressed: false }];
        let keyboard = [
            combo(&["Return"]), combo(&["ctrl", "Return"]), combo(&["ctrl", "v"]), combo(&["Delete"]), combo(&["ctrl", "l"]), combo(&["Tab"]), combo(&["Page_Down"]),
            vec![DiveInputOp::TypeText { text: "a".into() }], vec![DiveInputOp::KeySym { keysym: "Control_L".into(), pressed: true }], [click.clone(), combo(&["a"])].concat(),
        ];
        let mut wrong = Vec::new();
        for (app, is_out) in [("firefox", true), ("net.waterfox.waterfox", true), ("google-chrome", false)] {
            let (shared, _tela, _sock, seen) = vista_de(app, &format!("no-firefox-{app}"), Some(mostra("1", SITE, Some(&area()), &[]))).await;
            let mut cards = {
                let mut st = shared.lock().await;
                st.config.asks = lume_dive_core::config::Asks::Always;
                crate::confirm::tests::cards(&st)
            };
            let (free, held) = (Presas::default(), Presas { teclas: vec!["Shift".into()], ..Presas::default() });
            let mut all: Vec<Vai<'_>> = keyboard.iter().map(|ops| Vai::Entrada { ops, presas: &free, janela: "1" }).collect();
            all.push(Vai::Texto { tudo: "oi", presas: &free, janela: "1" });
            all.push(Vai::Cena { janela: "1" });
            all.push(Vai::Arrasto { pontos: &[(5.0, 5.0), (9.0, 9.0)], presas: &held, janela: "1" });
            for (at, vai) in all.iter().enumerate() {
                if !is_out {
                    let wm = shared.lock().await.wm_state.clone();
                    if may_go(&wm, vai).is_err() {
                        wrong.push(format!("{app} {at}: turned down"));
                    }
                    continue;
                }
                let went = tokio::time::timeout(Duration::from_secs(5), passes(&shared, vai)).await.map(|went| went.map(drop));
                if !matches!(&went, Ok(Err(why)) if crate::pergunta::nobody_can(why) == Some(SAYS_NO_FIREFOX)) || !cards.none_came() {
                    wrong.push(format!("{app} {at}: {went:?}"));
                }
            }
            let wm = shared.lock().await.wm_state.clone();
            let of_the_pointer = [Vai::Entrada { ops: &click, presas: &free, janela: "1" }, Vai::Entrada { ops: &goes_up, presas: &free, janela: "1" }, Vai::Arrasto { pontos: &[(5.0, 5.0), (9.0, 9.0)], presas: &free, janela: "1" }];
            if of_the_pointer.iter().any(|vai| may_go(&wm, vai).is_err()) {
                wrong.push(format!("{app}: the pointer is turned down"));
            }
            if !sent(&seen).is_empty() {
                wrong.push(format!("{app}: {:?}", sent(&seen)));
            }
        }
        // Nor by a way that nobody asked at.
        let (shared, _tela, _sock, seen) = vista_de("firefox", "no-firefox-last", Some(mostra("1", SITE, Some(&area()), &[]))).await;
        let passe = passes(&shared, &Vai::Brilho).await.unwrap();
        let (went, _) = daemon::as_task(&shared, daemon::send_direct(&shared, combo(&["Escape"]), "1", &passe, De::Cena)).await;
        if went != Err(NO_FIREFOX.into()) || !sent(&seen).is_empty() {
            wrong.push(format!("last: {went:?}"));
        }
        let (went, ways) = writes("no-firefox-text", "firefox", "", "bom dia", Does::Takes, None).await;
        if !went.as_ref().is_err_and(|why| nobody_can(why).is_some()) || !ways.is_empty() {
            wrong.push(format!("text: {went:?} {ways:?}"));
        }
        FIREFOX_IS_OUT.set(false);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// By whatever name, alone or with others, in one act or held for the next one: nothing goes out, and nobody is asked.
    #[tokio::test]
    async fn super_never_goes_out() {
        use crate::porta::{Presas, Vai, passes};
        SUPER_IS_OUT.set(true);
        let combo = |keys: &[&str]| vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }];
        let click = vec![DiveInputOp::PointerClick { x: Some(5.0), y: Some(5.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let sym = |name: &str, pressed| vec![DiveInputOp::KeySym { keysym: name.into(), pressed }];
        let mut wrong = Vec::new();
        let (shared, _tela, _sock, seen) = vista_de("google-chrome", "no-super", Some(mostra("1", SITE, Some(&area()), &[]))).await;
        let mut cards = {
            let mut st = shared.lock().await;
            st.config.asks = lume_dive_core::config::Asks::Always;
            crate::confirm::tests::cards(&st)
        };
        let (free, held) = (Presas::default(), Presas { teclas: vec!["Super_L".into()], ..Presas::default() });
        for name in ["super", "Super_L", "super_r", "meta", "logo", "win", "cmd", "command", "mod4"] {
            for ops in [combo(&[name]), combo(&[name, "space"]), combo(&["ctrl", name, "q"]), sym(name, true), [combo(&["a"]), combo(&[name, "l"])].concat()] {
                for janela in ["1", SCREEN] {
                    let went = passes(&shared, &Vai::Entrada { ops: &ops, presas: &free, janela }).await.map(drop);
                    if !went.as_ref().is_err_and(|why| crate::pergunta::nobody_can(why).is_none() && crate::espaco::says(why).as_deref() == Some(SAYS_NO_SUPER)) || !cards.none_came() {
                        wrong.push(format!("{ops:?}: {went:?}"));
                    }
                }
            }
            assert!(without_super(&[name.to_string()]).is_err(), "{name}, held");
        }
        for ops in [combo(&["space"]), combo(&["ctrl", "c"]), click.clone()] {
            // For this reason, and not only because nobody can be asked while a key is down.
            let went = passes(&shared, &Vai::Entrada { ops: &ops, presas: &held, janela: "1" }).await.map(drop);
            if went != Err(NO_SUPER.into()) || !cards.none_came() {
                wrong.push(format!("with super held: {ops:?}: {went:?}"));
            }
        }
        let wm = shared.lock().await.wm_state.clone();
        for ops in [combo(&["ctrl", "c"]), combo(&["alt", "Left"]), combo(&["shift", "Tab"]), combo(&["s"]), sym("Super_L", false), click] {
            if may_go(&wm, &Vai::Entrada { ops: &ops, presas: &free, janela: "1" }).is_err() {
                wrong.push(format!("turned down: {ops:?}"));
            }
        }
        let passe = passes(&shared, &Vai::Brilho).await.unwrap();
        let (went, _) = daemon::as_task(&shared, daemon::send_direct(&shared, combo(&["super", "space"]), "1", &passe, De::Cena)).await;
        if went != Err(NO_SUPER.into()) || !sent(&seen).is_empty() {
            wrong.push(format!("last: {went:?} {:?}", sent(&seen)));
        }
        SUPER_IS_OUT.set(false);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // Nothing tells the model to press it.
        assert!([crate::espaco::NO_LAUNCHER, crate::pergunta::LINE_UNSEEN, NO_SUPER].iter().all(|why| !why.contains("super+") && why.contains("open \"Name\"")));
    }

    /// The first time the model hears of the other way, and may take it. The user reads why only of one that does it again.
    #[tokio::test]
    async fn a_model_that_presses_super_hears_how_to_open_an_app() {
        SUPER_IS_OUT.set(true);
        const DONE: &[&str] = &["done \"Feito.\"\n"];
        let mut wrong = Vec::new();
        for (name, then, ends, goes) in [("again", &["press super\n"][..], (false, SAYS_NO_SUPER), 0), ("holds-it", &["hold super\n"], (false, SAYS_NO_SUPER), 0), ("another-way", &["press ctrl+l\n"], (true, "Feito."), 1)] {
            let name = format!("super-{name}");
            let (cli, mind) = crate::direct::tests::writes(&name, &[&["press super+e\n"], then, DONE, DONE], false);
            let (shared, seen, task) = crate::direct::tests::turn_of(&name, "abre os arquivos", mind).await;
            let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
            let heard = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap();
            if (ok, summary.as_str()) != ends || sent(&seen).len() != goes || !heard.contains("presses no shortcut with super") {
                wrong.push(format!("{name}: {ok} {summary} {:?}", sent(&seen)));
            }
        }
        SUPER_IS_OUT.set(false);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The site by all of its name, and the title only where no address is told.
    #[test]
    fn movidesk_is_known_by_its_address() {
        for (address, title, is) in [
            (Some("https://movidesk.com/"), "", true), (Some("https://vfr.movidesk.com/Ticket/Edit/123"), "Chamado", true), (Some("HTTPS://VFR.MOVIDESK.COM/"), "", true), (Some("https://vfr.movidesk.com./"), "", true),
            (Some("https://movidesk.com.exemplo.com/"), "Movidesk", false), (Some("https://naomovidesk.com/"), "Movidesk", false), (Some("https://exemplo.com/movidesk.com"), "Movidesk", false),
            (Some("https://helpdesklite.exemplo.com/enviar"), "Confirmar e enviar ao Movidesk", false), (Some("https://movidesk.com@exemplo.com/"), "", false),
            (None, "Chamado 12 - Movidesk - Google Chrome", true), (None, "MOVIDESK", true), (None, "Chamado 12", false), (Some("about:blank"), "Movidesk", true), (Some(""), "Movidesk", true),
        ] {
            assert_eq!(is_of_movidesk(address, title), is, "{address:?} {title:?}");
        }
    }

    /// Neither a click nor a letter goes there, and nobody is asked. To look, to scroll and to let go goes on, and so does another site.
    #[tokio::test]
    async fn nothing_but_a_look_goes_to_movidesk() {
        use crate::porta::{Presas, Vai, passes};
        let combo = |keys: &[&str]| vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }];
        let enter = combo(&["Return"]);
        let (keys, shift) = (combo(&["ctrl", "v"]), vec![DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed: true }]);
        let down = vec![DiveInputOp::PointerButton { button: lume_wm::DiveMouseButton::Left, pressed: true }];
        let scrolls = vec![DiveInputOp::PointerMoveAbs { x: 5.0, y: 5.0 }, DiveInputOp::PointerScroll { dx: 0.0, dy: 3.0 }];
        let up = vec![DiveInputOp::KeySym { keysym: "Shift_L".into(), pressed: false }];
        let free = Presas::default();
        let mut wrong = Vec::new();
        for (name, was, site, title, is_out) in [
            ("there", "https://vfr.movidesk.com/1", "https://vfr.movidesk.com/1", "Chamado", true), ("another-site", "https://chat.com/c/1", "https://chat.com/c/1", "Movidesk", false),
            // The address of before is none for the page that is there now.
            ("came-there", "https://chat.com/c/1", "https://vfr.movidesk.com/1", "Chamado", true),
        ] {
            let (shared, _tela, _sock, seen) = vista_de("google-chrome", &format!("movidesk-{name}"), Some(mostra("1", Some(was), Some(&area()), &[]))).await;
            let mut cards = {
                let mut st = shared.lock().await;
                st.config.asks = lume_dive_core::config::Asks::Always;
                st.wm_state.windows.iter_mut().for_each(|w| w.title = title.into());
                crate::confirm::tests::cards(&st)
            };
            OLHAR.set(Some(Box::new(move |id| Some(mostra(id, Some(site), Some(&area()), &[])))));
            CURSOR.set(Some(Box::new(|_| Some((0, String::new())))));
            for (at, vai) in [&enter, &keys, &shift, &down].map(|ops| Vai::Entrada { ops, presas: &free, janela: "1" }).into_iter().chain([Vai::Texto { tudo: "bom dia", presas: &free, janela: "1" }]).enumerate() {
                if !is_out {
                    let _ = crate::trava::deixa(&shared, &vai, De::Ia).await;
                    let st = shared.lock().await;
                    if may_touch(&st, &vai).is_err() {
                        wrong.push(format!("{name} {at}: turned down"));
                    }
                    continue;
                }
                let went = tokio::time::timeout(Duration::from_secs(5), passes(&shared, &vai)).await.map(|went| went.map(drop));
                // A key that only goes with others is let out by the picture, and what comes with it is not.
                if name == "came-there" && at == 2 {
                    continue;
                }
                let is_so = |why: &String| name == "came-there" || crate::pergunta::nobody_can(why) == Some(SAYS_NO_MOVIDESK);
                if !matches!(&went, Ok(Err(why)) if is_so(why)) || !cards.none_came() {
                    wrong.push(format!("{name} {at}: {went:?}"));
                }
            }
            for ops in [&scrolls, &up] {
                if may_touch(&*shared.lock().await, &Vai::Entrada { ops, presas: &free, janela: "1" }).is_err() {
                    wrong.push(format!("{name}: {ops:?} is turned down"));
                }
            }
            if !sent(&seen).is_empty() {
                wrong.push(format!("{name}: {:?}", sent(&seen)));
            }
            (OLHAR.take(), CURSOR.take());
        }
        // No address is told: the title says it.
        for (title, is_out) in [("Chamado - Movidesk", true), ("Chamado", false)] {
            let (shared, _tela, ..) = vista_de("google-chrome", &format!("movidesk-untold-{is_out}"), None).await;
            let mut st = shared.lock().await;
            st.wm_state.windows.iter_mut().for_each(|w| w.title = title.into());
            for vai in [Vai::Entrada { ops: &enter, presas: &free, janela: "1" }, Vai::Arrasto { pontos: &[(5.0, 5.0), (9.0, 9.0)], presas: &free, janela: "1" }] {
                if may_touch(&st, &vai).is_err() != is_out {
                    wrong.push(format!("untold {title}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// By all of its name, and never by a part of it.
    #[test]
    fn only_a_browser_by_its_whole_name_has_pages() {
        for name in [
            "firefox", "org.mozilla.firefox", "Google-chrome", "google-chrome-beta", "chromium", "org.chromium.Chromium", "brave-browser", "microsoft-edge", "vivaldi-stable", "zen",
            "chrome-hnpfjngllnobngcgfapefoaidbinmjnm-Default", "chrome-web.whatsapp.com__-Profile_1", "msedge-cifhbcnohmdccbgoicgdjpfamggdegmo-Default", "brave-abc-Default",
        ] {
            assert!(has_pages(name), "{name}");
        }
        for name in [
            "", "org.lumeos.Term", "lume-term", "org.knowledge.App", "zenity", "operator", "chrome-remote-desktop", "chrome-", "chrome--Default", "chrome-terminal", "chromium-bsu", "my-firefox",
            "firefox-terminal", "foot", "kitty", "code", "org.lumeos.Edit", "Chrome",
        ] {
            assert!(!has_pages(name), "{name}");
        }
    }

    #[test]
    fn lines_that_went_in_together_are_all_looked_for() {
        for (name, was, now, is) in [
            ("came", "", "um\ndois", true),
            ("as-paragraphs", "olá", "olá\num\ndois", true),
            ("as-a-list", "", "• um\n• dois", true),
            ("a-space-for-the-break", "", "um dois", false),
            ("only-the-last", "", "dois", false),
            ("only-the-first", "", "um", false),
            ("stood-there", "um\ndois", "um\ndois", false),
            ("once-more", "um\ndois", "um\ndois um\ndois", true),
        ] {
            assert_eq!(has_come(Some(was), Some(now), "um\ndois"), is, "{name}");
        }
        for (name, text, now, is) in [
            // CKEditor makes one new paragraph of it.
            ("empty-line-left-out", "um\n\ndois três", "um\ndois três", true),
            ("line-missing", "um\n\ndois três", "um", false),
            ("word-missing", "um\n\ndois três", "um\ndois", false),
            ("word-missing-amid", "um dois\n\ntrês", "um\ntrês", false),
            ("break-lost", "um\ndois", "umdois", false),
            ("a-list", "1. um\n2. dois", "um\ndois", true),
            ("words-glued", "um grande\ndois", "umgrande\ndois", false),
        ] {
            assert_eq!(has_come(Some(""), Some(now), text), is, "{name}");
        }
    }

    /// The program lost it, or cut it off, or it stands in another field: the Enter behind it does not go out, and nothing goes out again.
    #[tokio::test]
    async fn a_line_that_is_not_in_its_field_ends_it_before_the_enter() {
        for (name, does, reads) in [("lost", Does::Loses, SAYS_LOST), ("cut", Does::Cuts, SAYS_LOST), ("other", Does::GoesOn, SAYS_ELSEWHERE)] {
            let (went, ways) = writes(name, "google-chrome", "", "bom dia\n", does, None).await;
            assert_eq!(ways, ["prepare", "bom dia"], "{name}: {went:?}");
            assert_eq!(crate::direct::ends_with(&went.unwrap_err()), Some(reads), "{name}");
        }
        // Whatever of it is right, and also in a field that held something before.
        for (name, had, text, does) in [
            ("swapped", "olá, ", "bom dia a todos os colegas", Does::Swaps),
            ("swapped-in-a-paragraph", "", "bom dia a todos os colegas", Does::SwapsInParagraphs),
            ("eaten", "olá, ", "bom dia a todos os colegas", Does::Eats),
            ("glued", "olá, ", "bom dia\ntudo bem?", Does::Glues),
            ("a-space-for-the-break", "", "bom dia\ntudo bem?", Does::Spaces),
            ("another-amount", "", "são 1,5 kg", Does::LosesAComma),
            ("eaten-lines", "", "bom dia\ntudo bem?", Does::Eats),
        ] {
            TERMINAL.set(Some(crate::scene::Terminal::No));
            let (went, _) = writes(name, "google-chrome", had, text, does, None).await;
            TERMINAL.set(None);
            assert_eq!(went.err().as_deref().and_then(crate::direct::ends_with), Some(SAYS_LOST), "{name}");
        }
    }

    #[tokio::test]
    async fn a_field_that_is_another_one_is_looked_at_again_and_not_for_long() {
        let (went, ways) = writes("changes-twice", "google-chrome", "", "bom dia", Does::Changes(2), None).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "prepare|bom dia|prepare|bom dia|prepare|bom dia".into()));
        let (went, ways) = writes("changes-on", "google-chrome", "", "bom dia", Does::Changes(9), None).await;
        assert_eq!((ways.len(), crate::espaco::says(&went.unwrap_err()).as_deref()), (2 * TRIES, Some(SAYS_NOT_STILL)));
    }

    /// By the same look, and not only by the picture that the act was allowed on.
    #[tokio::test]
    async fn a_line_does_not_follow_the_keyboard_to_another_field() {
        let of = |olhar| Before { client: SceneClient::default(), id: "1".into(), olhar, says: None, carets: Vec::new() };
        let (first, same, moved, gone) = (of(Some(mostra("1", SITE, Some(&campo()), &[]))), of(Some(mostra("1", SITE, Some(&campo()), &[]))), of(Some(mostra("1", SITE, Some(&other()), &[]))), of(Some(mostra("1", SITE, None, &[]))));
        assert!(first.is_still(None).is_ok() && same.is_still(Some(&first)).is_ok());
        assert_eq!((moved.is_still(Some(&first)), gone.is_still(None), of(None).is_still(None)), (Err(MOVED.into()), Err(MOVED.into()), Err(MOVED.into())));
        let (went, ways) = writes("moves", "google-chrome", "", "bom dia\n", Does::Moves, None).await;
        assert!(went.is_err());
        assert_eq!(ways, ["prepare", "bom dia", "prepare"], "nothing went in, and nothing goes to the other one");
    }

    /// What came up after the field said that it takes a text is seen before the text goes in.
    #[tokio::test]
    async fn a_box_that_comes_up_meanwhile_gets_nothing() {
        let (went, ways) = writes("box", "google-chrome", "", "bom dia", Does::Opens, None).await;
        assert!(went.is_err());
        assert_eq!(ways, ["prepare"]);
    }

    /// The hand of the user in that window ends it, and in another one it does not. What went out before the field showed it may be anywhere.
    #[tokio::test]
    async fn a_click_of_the_user_in_the_window_ends_the_text() {
        for (name, does, ways, reads) in [
            ("before", Does::Clicked, "prepare|bom dia", Some("não fiz lá o que ia fazer")),
            ("late", Does::ClickedLate, "prepare|bom dia", Some("pode ter caído noutro sítio")),
            ("elsewhere", Does::ClickedElsewhere, "prepare|bom dia", None),
        ] {
            let (went, went_out) = writes(&format!("hand-{name}"), "google-chrome", "", "bom dia", does, None).await;
            assert_eq!(went_out.join("|"), ways, "{name}");
            let says = went.err().map(|why| crate::direct::ends_with(&why).unwrap_or("nothing"));
            assert!(says.is_some() == reads.is_some() && says.unwrap_or_default().contains(reads.unwrap_or_default()), "{name}: {says:?}");
        }
        let (went, ways) = writes("hand-pace", "google-chrome", "", "a b", Does::ClickedLate, Some(600)).await;
        assert!(went.is_err() && ways.len() == 2, "nothing goes on by itself: {ways:?}");
    }

    /// Nothing but the launcher and the Editor gets a letter by keys, whatever a window calls itself, and also where no text can go.
    #[tokio::test]
    async fn no_other_program_gets_a_text_on_keys() {
        for app in ["google-chrome", "firefox", "org.gnome.Notes", "lume-edit", "Editor", "lume-launcher-ui", "test:lume-files"] {
            for (does, reads) in [(Does::TakesNone, SAYS_TAKES_NONE), (Does::IsTaken, SAYS_IS_TAKEN)] {
                let (went, ways) = writes(&format!("none-{app}-{does:?}"), app, "", "bom dia\n", does, None).await;
                assert_eq!(ways, ["prepare"], "{app}: {went:?}");
                assert_eq!(crate::espaco::says(&went.unwrap_err()).as_deref(), Some(reads), "{app}");
            }
        }
        let (went, ways) = writes("editor", "test:lume-edit", "", "oi", Does::Takes, None).await;
        assert_eq!((went, ways.join("|")), (Ok(()), "keys oi".into()));
        // Not even what comes to the last door by another way.
        let wm = crate::daemon::tests::window("1", "firefox", (0, 0, 800, 600), true);
        let wm = WmState { windows: vec![wm], ..WmState::default() };
        let text = [DiveInputOp::TypeText { text: "oi".into() }];
        assert!(!is_barred(&wm, &text, "1", De::Ia), "it is off");
        IS_ON.set(true);
        assert!(is_barred(&wm, &text, "1", De::Ia) && is_barred(&wm, &text, "gone", De::Ia) && !is_barred(&wm, &text, SCREEN, De::Ia) && !is_barred(&wm, &text, "1", De::Cena));
        IS_ON.set(false);
    }

    /// One from before this cannot put a text anywhere, and gets no keys for it.
    #[tokio::test]
    async fn an_older_comp_gets_nothing() {
        let (shared, _tela, _sock, seen) = vista_de("google-chrome", "como-texto-older", Some(mostra("1", SITE, Some(&campo()), &[]))).await;
        CURSOR.set(Some(Box::new(|_| Some((0, String::new())))));
        IS_ON.set(true);
        let went = daemon::as_task(&shared, crate::direct::write(&shared, "bom dia", None, false)).await;
        IS_ON.set(false);
        CURSOR.take();
        assert!(ways(&seen).is_empty());
        assert_eq!(crate::espaco::says(&went.unwrap_err()).as_deref(), Some(SAYS_TOO_OLD));
    }
}
