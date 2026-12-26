//! Whether a space that is down is in the field that it was for. A button takes one once the key comes up, and a page that is slow shows for a
//! while what is over: that nothing seems to have changed says nothing. So in a browser the key comes up only where the field itself shows the
//! space right before its caret, and was not showing one there before. How many letters a field holds is no answer: one that was on its way still
//! counts like the space.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::actions;
use crate::daemon::SharedState;
use crate::escrito::signs;
use crate::scene::{Caret, Olhar, SceneClient};

/// How long a field may take to say where its caret is, before the first letter.
const TELLS_IN: Duration = Duration::from_millis(300);
/// So many of the last letters stand before the space. An editor may make something else of those before them.
const LAST: usize = 2;

pub(crate) struct Cursor {
    client: SceneClient,
    /// `None`: no field has the keyboard, and so none will show anything.
    olhar: Option<Olhar>,
    /// Right before the space went down.
    was: Vec<Caret>,
    /// A space of this text was seen in it, so nothing older than what came after that is on its way.
    is_followed: bool,
    /// The text is for a game that takes each word out of its field with the space behind it.
    pub(crate) is_a_race: bool,
}

impl Cursor {
    /// The field that the text goes to. `None` outside of a browser: the Editor and the launcher have no button
    /// that a space would press.
    pub(crate) async fn de(shared: &Arc<Mutex<SharedState>>, id: &str) -> Option<Self> {
        let (client, wm) = {
            let st = shared.lock().await;
            (st.scene_client.clone(), st.wm_state.clone())
        };
        let window = wm.windows.iter().find(|w| w.id == id && actions::is_browser(&w.app_id))?;
        if !client.tells_of_carets().await {
            return None;
        }
        let olhar = client.olha(window, &wm).await;
        let mut one = Self { client, olhar, was: Vec::new(), is_followed: false, is_a_race: false };
        one.looks().await;
        Some(one)
    }

    /// To call right before a space goes down.
    pub(crate) async fn looks(&mut self) {
        let Some(olhar) = &self.olhar else { return };
        self.was = tokio::time::timeout(TELLS_IN, self.client.before_the_caret(olhar)).await.unwrap_or_default();
    }

    /// A key went out that may do more in an editor than it says, or letters were taken back.
    pub(crate) fn forgets(&mut self) {
        self.is_followed = false;
    }

    /// Whether the space behind `before`, the text so far, is in the field by now.
    pub(crate) async fn shows_it(&mut self, before: &[char]) -> bool {
        let Some(olhar) = &self.olhar else { return false };
        let now = self.client.before_the_caret(olhar).await;
        let is_in = is_new(&self.was, &now, before, self.is_followed) || self.is_a_race && is_emptied(&self.was, &now, before);
        self.is_followed |= is_in;
        is_in
    }
}

fn plain(text: &str) -> Vec<char> {
    signs(text).into_iter().flat_map(char::to_lowercase).collect()
}

/// The end of the word that `before` ends with, as [`plain`] tells it.
fn last_of(before: &[char]) -> Vec<char> {
    let word = before.iter().rposition(|c| c.is_whitespace()).map_or(before, |at| &before[at + 1..]);
    plain(&word[word.len().saturating_sub(LAST)..].iter().collect::<String>())
}

/// Whether the field held all of the word and holds nothing now.
fn is_emptied(was: &[Caret], now: &[Caret], before: &[char]) -> bool {
    let last = last_of(before);
    !last.is_empty() && now.iter().any(|one| one.caret == 0 && was.iter().any(|was| was.obj == one.obj && plain(&was.says).ends_with(&last)))
}

/// Whether one of the carets in `now` stands behind a space that was not there in `was`. Either it stands behind the last letters as well, or those
/// were there already, and then whatever the page made of them with the space, the space is the one that came.
fn is_new(was: &[Caret], now: &[Caret], before: &[char], is_followed: bool) -> bool {
    let last = last_of(before);
    let were_there = was.iter().map(|one| plain(&one.says)).any(|says| says.last().is_some_and(|c| !matches!(c, ' ' | '\n' | '\u{fffc}')) && (is_followed || !last.is_empty() && says.ends_with(&last)));
    now.iter().any(|one| {
        let says = plain(&one.says);
        let Some((' ', rest)) = says.split_last() else { return false };
        !was.contains(one) && (were_there || rest.ends_with(&last))
    })
}

/// Whether a field of the browser with the keyboard tells where its caret is. Where it does not, nobody would know where a space went.
pub(crate) async fn tells(client: &SceneClient, window: &lume_wm::WmWindow, wm: &lume_wm::WmState) -> bool {
    if !client.tells_of_carets().await {
        return true;
    }
    let began = Instant::now();
    loop {
        let looks = async {
            let olhar = client.olha(window, wm).await?;
            Some(!client.before_the_caret(&olhar).await.is_empty())
        };
        // A field that was clicked just now may not be told of yet.
        if tokio::time::timeout(TELLS_IN, looks).await.ok().flatten() == Some(true) {
            return true;
        }
        if began.elapsed() >= TELLS_IN {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon;
    use crate::direct::tests::{sent, typed};
    use crate::scene::ObjRef;
    use crate::scene::tests::{CURSOR, LETTERS, campo, mostra};
    use crate::trava::tests::vista_de;

    const SITE: Option<&str> = Some("https://chat.com/c/1");

    fn at(part: &str, caret: i32, says: &str) -> Caret {
        Caret { obj: ObjRef::for_test("a", part), caret, says: says.into() }
    }

    #[test]
    fn only_a_space_that_was_not_there_is_the_one() {
        for (name, was, now, before, is_followed, is) in [
            ("came", at("p", 3, "bom"), at("p", 4, "bom "), "bom", false, true),
            ("no-break", at("p", 3, "bom"), at("p", 4, "bom\u{a0}"), "bom", false, true),
            ("a-letter-came-late", at("p", 2, "bo"), at("p", 3, "bom"), "bom", false, false),
            ("both-came-late", at("p", 2, "bo"), at("p", 4, "bom "), "bom", false, true),
            // The word before ended the same, and nothing of this one is there yet.
            ("the-one-before", at("p", 3, "de "), at("p", 3, "de "), "de e", true, false),
            ("the-text-before", at("p", 5, "olá, "), at("p", 5, "olá, "), "bom", false, false),
            // The caret goes behind what was there, and what is written comes later.
            ("only-the-caret", at("p", 0, ""), at("p", 5, "olá, "), "bom", false, false),
            ("only-the-caret-mid", at("p", 2, "ol"), at("p", 5, "olá, "), "bom", false, false),
            ("amid-a-text", at("p", 8, "olá, bom"), at("p", 9, "olá, bom "), "bom", false, true),
            ("page-mends-the-word", at("p", 3, "voc"), at("p", 5, "você "), "voc", false, true),
            ("page-makes-a-sign", at("p", 5, "oi :)"), at("p", 6, "oi 🙂 "), "oi :)", true, true),
            ("page-mends-late", at("p", 2, "vo"), at("p", 5, "você "), "voc", false, false),
            ("made-large", at("p", 0, ""), at("p", 2, "E "), "e", false, true),
            ("new-part", at("p", 3, "fim"), at("q", 4, "bom "), "fim\nbom", false, true),
            ("behind-a-picture", at("p", 1, "\u{fffc}"), at("p", 2, "\u{fffc} "), "bom", true, false),
            ("two-spaces", at("p", 4, "bom "), at("p", 5, "bom  "), "bom ", true, true),
            ("two-spaces-late", at("p", 4, "bom "), at("p", 4, "bom "), "bom ", true, false),
            ("begins-with-one", at("p", 0, ""), at("p", 1, " "), "", false, true),
        ] {
            assert_eq!(is_new(&[was], &[now], &before.chars().collect::<Vec<_>>(), is_followed), is, "{name}");
        }
        assert!(!is_new(&[], &[], &['a'], true), "a field that says nothing");
        let word = ['b', 'o', 'm'];
        assert!(is_emptied(&[at("p", 3, "bom")], &[at("p", 0, "")], &word), "a race took the word");
        assert!(!is_emptied(&[at("p", 2, "bo")], &[at("p", 0, "")], &word) && !is_emptied(&[at("p", 0, "")], &[at("p", 0, "")], &word) && !is_emptied(&[at("p", 3, "bom")], &[], &word));
    }

    /// How it ends to write `text` where the field says `says` of what went out so far and of how long the space is down, what went out, and how
    /// long the space was down. The window looks the same all along.
    async fn writes(name: &str, text: &str, says: impl Fn(&str, Option<Duration>) -> Option<(i32, String)> + 'static) -> (Result<(), String>, Vec<String>, Duration) {
        let (shared, _tela, _sock, seen) = vista_de("google-chrome", &format!("cursor-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
        let (came, down) = (Arc::clone(&seen), std::cell::Cell::new(None::<Instant>));
        let told = std::rc::Rc::new(move || {
            let ops = sent(&came);
            if down.get().is_none() && ops.iter().any(|op| op["keysym"] == "space") {
                down.set(Some(Instant::now()));
            }
            says(&ops.iter().filter_map(typed).collect::<String>(), down.get().map(|at| at.elapsed()))
        });
        // How many letters it holds is told as late as the letters.
        let counts = std::rc::Rc::clone(&told);
        LETTERS.set(Some(Box::new(move || counts().map(|(caret, _)| caret))));
        CURSOR.set(Some(Box::new(move |_| told())));
        let ways = || -> Vec<String> { sent(&seen).iter().map(|op| op["text"].as_str().or(op["keys"][0].as_str()).map_or_else(|| format!("{} {}", op["keysym"].as_str().unwrap(), op["pressed"]), String::from)).collect() };
        let times = async {
            let mut down = None;
            loop {
                let now = ways();
                if down.is_none() && now.iter().any(|op| op == "space true") {
                    down = Some(Instant::now());
                }
                if now.iter().any(|op| op == "space false") {
                    return down.unwrap().elapsed();
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let mut held = Duration::ZERO;
        let went = {
            let writes = daemon::as_task(&shared, crate::direct::write(&shared, text, None, false));
            tokio::pin!(writes, times);
            let went = loop {
                tokio::select! {
                    went = &mut writes => break went,
                    long = &mut times, if held.is_zero() => held = long.max(Duration::from_millis(1)),
                }
            };
            // Where the text ends with that space, it may be over before the key is seen to come up.
            if held.is_zero() && ways().iter().any(|op| op == "space false") {
                held = times.await;
            }
            went
        };
        (CURSOR.take(), LETTERS.take());
        (went, ways(), held)
    }

    fn all(typed: &str) -> Option<(i32, String)> {
        Some((typed.chars().count() as i32, typed.into()))
    }

    /// One letter of the word is told late, and comes while the space is down. The space is on a button, and the window looks as before.
    #[tokio::test]
    async fn a_letter_that_comes_late_is_no_space() {
        let late = |typed: &str, down: Option<Duration>| {
            let is = match (typed.chars().count(), down) {
                (0, _) => "",
                (1..=2, _) => "b",
                (3, _) | (_, None) => "bo",
                (_, Some(down)) if down < Duration::from_millis(2) => "bo",
                _ => "bom",
            };
            all(is)
        };
        let (went, ways, held) = writes("late", "bom dia", late).await;
        assert_eq!(ways, ["bo", "m", "space true", "Tab", "space false"], "{went:?}");
        assert!(held >= Duration::from_millis(150), "{held:?}");
        let says = crate::direct::ends_with(&went.unwrap_err()).unwrap();
        assert!(says.contains("ele pode ter sido aceito"), "{says}");
    }

    /// The page stands still: the window looks as it did, and that is what it looked like before.
    #[tokio::test]
    async fn a_window_that_looks_the_same_lets_no_space_go() {
        for (name, stops_at) in [("bom", 3), ("nothing", 0)] {
            let (went, ways, _) = writes(&format!("still-{name}"), "bom dia", move |typed, _| all(&typed.chars().take(stops_at).collect::<String>())).await;
            assert_eq!(ways, ["bo", "m", "space true", "Tab", "space false"], "{name}: {went:?}");
            assert_eq!(crate::direct::ends_with(&went.unwrap_err()), Some("Parei: não sei se o último espaço entrou no texto. Se um aviso tinha acabado de abrir, ele pode ter sido aceito. Confira na tela."), "{name}");
        }
    }

    #[tokio::test]
    async fn a_text_goes_out_whole_where_its_spaces_are_seen() {
        const WHOLE: &[&str] = &["bo", "m", "space true", "space false", "di", "a"];
        for name in ["plain", "no-break", "had-a-text", "bar-that-adds-the-rest", "page-mends-the-word", "slow"] {
            let (went, ways, held) = writes(name, "bom dia", move |typed, down| match name {
                "no-break" => all(&typed.replace(' ', "\u{a0}")),
                "had-a-text" => all(&format!("olá, {typed}")),
                // The caret stands before what the bar adds, and only what is before it is told.
                "bar-that-adds-the-rest" => Some((typed.chars().count() as i32, typed.into())),
                "page-mends-the-word" => all(&typed.replace("bom ", "Bon ")),
                "slow" if down.is_some_and(|down| down < Duration::from_millis(110)) => all("bom"),
                _ => all(typed),
            })
            .await;
            assert_eq!((went, ways.iter().map(String::as_str).collect::<Vec<_>>()), (Ok(()), WHOLE.to_vec()), "{name}");
            assert!(if name == "slow" { held >= Duration::from_millis(100) } else { held < Duration::from_millis(120) }, "{name}: {held:?}");
        }
    }

    /// Nobody would know where a space goes: nothing is typed, and the user reads why. Without a space it is as ever.
    #[tokio::test]
    async fn a_field_that_tells_of_no_caret_gets_no_text_with_a_space() {
        for (name, text, goes) in [("space", "bom dia", false), ("none", "bom", true)] {
            let (shared, _tela, _sock, seen) = vista_de("google-chrome", &format!("cursor-mute-{name}"), Some(mostra("1", SITE, Some(&campo()), &[]))).await;
            CURSOR.set(Some(Box::new(|_| None)));
            let went = daemon::as_task(&shared, crate::direct::write(&shared, text, None, false)).await;
            CURSOR.take();
            assert_eq!((went.is_ok(), daemon::tests::inputs(&seen) > 0), (goes, goes), "{name}: {went:?}");
            assert!(goes || crate::espaco::says(&went.unwrap_err()).is_some_and(|says| says.starts_with("Não escrevi: não consigo ler este campo")), "{name}");
        }
    }

    /// The Editor and the launcher are as ever: neither has a button that a space would press.
    #[tokio::test]
    async fn no_caret_is_asked_for_outside_of_a_browser() {
        let (shared, _tela, _sock, seen) = vista_de("test:lume-edit", "cursor-editor", Some(mostra("1", None, Some(&campo()), &[]))).await;
        CURSOR.set(Some(Box::new(|_: &str| -> Option<(i32, String)> { panic!("nobody asks") })));
        assert!(Cursor::de(&shared, "1").await.is_none() && Cursor::de(&shared, crate::direct::SCREEN).await.is_none());
        let wm = shared.lock().await.wm_state.clone();
        assert!(crate::espaco::takes(wm.windows.iter().find(|w| w.id == "1").unwrap()));
        let presas = crate::porta::Presas::default();
        assert_eq!(crate::espaco::confere(&shared, &crate::porta::Vai::Texto { tudo: "bom dia", presas: &presas, janela: "1" }).await, Ok(()));
        CURSOR.take();
        assert_eq!(daemon::tests::inputs(&seen), 0);
    }
}
