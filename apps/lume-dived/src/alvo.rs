// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether what an act lands on is what the model saw. The picture and the list of the window are not of one moment: a button that got
//! another name between the two is «Ver» in the picture and «Comprar» in the list, and the model chose by the picture.
//!
//! So the window is read before the picture as well, and the two lists decide: the same object, with the same name, of the same kind, over the
//! same point, and in the same line where others are called the same, for a list uses one object for another line. What only looks other, as a
//! button that lights up, is the same. Where the lists do not tell, the picture does, over all of the line.
//!
//! Not seen: a page that draws the new name before it tells of it, and tells the old one until after the click.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use lume_wm::WmState;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::scene::{Element, ObjRef, Scene};

/// The list before the picture holds it up no longer than this. Without it the picture decides.
const LISTS_BEFORE: Duration = Duration::from_millis(400);
/// And so long for the lines of those that are called the same, together. There may be one in each line of a long table.
const LINES_IN: Duration = Duration::from_millis(250);
const MOST_LINES: usize = 60;

/// What the window told at one moment.
#[derive(Clone)]
pub(crate) struct Lista {
    cena: Arc<Scene>,
    /// What stands in the line of each that is not the only one of its name.
    linhas: HashMap<ObjRef, String>,
}

/// What the lists say of one target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Viu {
    Mesmo,
    Outro,
    /// For the picture to tell.
    NaoDiz,
}

/// Whether `a` and `b` cannot be told from each other by what they are called. Nothing is said of a field: what it is called may be its text.
fn is_called_as(a: &Element, b: &Element) -> bool {
    a.role == b.role && (a.is_editable() || a.name == b.name)
}

fn has_twins(cena: &Scene, element: &Element) -> bool {
    cena.elements.iter().any(|e| e.obj != element.obj && !e.offscreen && e.role == element.role && e.name == element.name)
}

impl Lista {
    /// To call right before a picture.
    pub(crate) async fn le(shared: &Arc<Mutex<SharedState>>, wm: &WmState) -> Option<Self> {
        let cena = tokio::time::timeout(LISTS_BEFORE, crate::actions::scene_of(shared, wm)).await.ok()?;
        Some(Self::de(shared, cena).await)
    }

    /// The list that was read already, with its lines.
    pub(crate) async fn de(shared: &Arc<Mutex<SharedState>>, cena: Arc<Scene>) -> Self {
        let client = shared.lock().await.scene_client.clone();
        let twins: Vec<&Element> = cena.elements.iter().filter(|e| !e.offscreen && !e.is_editable() && has_twins(&cena, e)).take(MOST_LINES).collect();
        let linhas = if twins.is_empty() { HashMap::new() } else { client.lines_apart(&twins, LINES_IN).await };
        Self { cena, linhas }
    }

    /// Whether `element` of this list, which the model got with the picture, was in the one `before` it, under the point `at`.
    pub(crate) fn viu(&self, before: Option<&Self>, element: &Element, at: (f64, f64)) -> Viu {
        let Some(before) = before.filter(|before| !before.cena.elements.is_empty()) else { return Viu::NaoDiz };
        let Some(was) = before.cena.elements.iter().find(|e| e.obj == element.obj) else {
            return if before.cena.elements_at(at.0, at.1).is_empty() { Viu::NaoDiz } else { Viu::Outro };
        };
        if !is_called_as(was, element) || !was.rect.contains(at.0, at.1) {
            return Viu::Outro;
        }
        self.same_line(element, before.linhas.get(&element.obj).map(String::as_str))
    }

    /// Whether `line` is the one of `element` here. Of what has a name for itself nobody asks.
    pub(crate) fn same_line(&self, element: &Element, line: Option<&str>) -> Viu {
        if element.is_editable() || !has_twins(&self.cena, element) {
            return Viu::Mesmo;
        }
        match (self.linhas.get(&element.obj), line) {
            (Some(is), Some(was)) if is == was => Viu::Mesmo,
            (Some(_), Some(_)) => Viu::Outro,
            _ => Viu::NaoDiz,
        }
    }

    #[cfg(test)]
    pub(crate) fn lines(&self) -> usize {
        self.linhas.len()
    }

    #[cfg(test)]
    pub(crate) fn viu_at(&self, before: &Self, at: (f64, f64)) -> Viu {
        self.viu(Some(before), self.cena.elements_at(at.0, at.1)[0], at)
    }

    pub(crate) fn asks_for_the_line(&self, element: &Element) -> bool {
        !element.is_editable() && self.linhas.contains_key(&element.obj)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use lume_wm::DiveInputOp;

    use super::*;
    use crate::porta::{De, Presas, Vai};
    use crate::scene::Rect;
    use crate::scene::tests::{LINES, element};
    use crate::tecla::tests::drawn;
    use crate::trava::{self, Visto};
    use crate::{actions, capture, daemon, direct, direto};

    /// One button of a list: its object, its name and its line, and where it is.
    fn button(obj: &str, name: &str, y: f64) -> Element {
        Element { rect: Rect { x: 100.0, y, w: 80.0, h: 40.0 }, obj: ObjRef::for_test(":1.1", obj), ..element(name, 100.0, y, false) }
    }

    fn cena(elements: &[Element]) -> Arc<Scene> {
        let mut cena = Scene::empty(1, None, "");
        cena.window_id = "1".into();
        cena.elements = elements.to_vec();
        for (i, e) in cena.elements.iter_mut().enumerate() {
            e.id = i as u32 + 1;
        }
        Arc::new(cena)
    }

    fn lista(elements: &[(Element, &str)]) -> Lista {
        let only: Vec<Element> = elements.iter().map(|(e, _)| e.clone()).collect();
        Lista { cena: cena(&only), linhas: elements.iter().filter(|(_, line)| !line.is_empty()).map(|(e, line)| (e.obj.clone(), line.to_string())).collect() }
    }

    #[test]
    fn the_lists_tell_whether_it_is_the_target_that_was_chosen() {
        let ana = (button("/a", "Excluir", 100.0), "Ana");
        let bia = (button("/b", "Excluir", 140.0), "Bia");
        let low = |(e, line): &(Element, &'static str), by: f64| (Element { rect: Rect { y: e.rect.y + by, ..e.rect }, ..e.clone() }, *line);
        let next = (button("/n", "Seguinte", 100.0), "");
        let named = |name: &str| (button("/n", name, 100.0), "");
        let at = (140.0, 120.0);
        for (name, before, now, says) in [
            ("same", vec![next.clone()], vec![next.clone()], Viu::Mesmo),
            ("buys", vec![next.clone()], vec![named("Comprar")], Viu::Outro),
            ("erases", vec![next.clone()], vec![named("Apagar")], Viu::Outro),
            ("another-kind", vec![next.clone()], vec![(Element { role: "link", ..next.0.clone() }, "")], Viu::Outro),
            ("gone-on", vec![low(&next, 60.0)], vec![next.clone()], Viu::Outro),
            // It moved, and is under the point still.
            ("moved-a-bit", vec![low(&next, 10.0)], vec![next.clone()], Viu::Mesmo),
            ("grown-far-away", vec![next.clone()], vec![next.clone(), (button("/z", "Outro", 500.0), "")], Viu::Mesmo),
            ("made-anew", vec![(button("/old", "Seguinte", 100.0), "")], vec![next.clone()], Viu::Outro),
            ("not-listed-before", vec![(button("/z", "Outro", 500.0), "")], vec![next.clone()], Viu::NaoDiz),
            ("no-list-before", vec![], vec![next.clone()], Viu::NaoDiz),
            // A table: each line has one of them, and nothing changed.
            ("lines", vec![ana.clone(), bia.clone()], vec![ana.clone(), bia.clone()], Viu::Mesmo),
            // One came in above, and all went down by one.
            ("pushed", vec![ana.clone(), bia.clone()], vec![(button("/c", "Excluir", 100.0), "Caio"), low(&ana, 40.0), low(&bia, 40.0)], Viu::Outro),
            // The same objects, for other lines.
            ("used-again", vec![ana.clone(), bia.clone()], vec![(ana.0.clone(), "Caio"), (bia.0.clone(), "Ana")], Viu::Outro),
            ("line-not-told", vec![ana.clone(), bia.clone()], vec![(ana.0.clone(), ""), bia.clone()], Viu::NaoDiz),
        ] {
            let (before, now) = (lista(&before), lista(&now));
            let chosen = now.cena.elements_at(at.0, at.1)[0].clone();
            assert_eq!(now.viu(Some(&before), &chosen, at), says, "{name}");
        }
        // What a field is called may be its text.
        let field = |name: &str| (Element { role: "entry", states: 1 << crate::scene::STATE_EDITABLE, ..button("/f", name, 100.0) }, "");
        assert_eq!(lista(&[field("oi")]).viu(Some(&lista(&[field("")])), &field("oi").0, at), Viu::Mesmo);
    }

    /// Whether a click, or a drag to there, goes out: with these lists, these lines right before it, and the picture then and now.
    async fn goes(name: &str, before: Option<Lista>, now: Lista, line: &'static str, (was, is): (&[u32], &[u32]), drags: bool) -> bool {
        let (shared, ..) = trava::tests::vista(&format!("alvo-{name}"), Some(crate::scene::tests::mostra("1", None, None, &[]))).await;
        let antes = trava::Antes::le(&shared).await;
        Visto::de(&shared, antes, Some(Arc::clone(&now.cena)), Some(drawn(was))).await;
        Visto::com_listas(&shared, before, Some(now)).await;
        capture::PICTURE.set(Some(drawn(is)));
        LINES.set(Some(Box::new(move |_| Some(line.to_string()).filter(|line| !line.is_empty()))));
        let presas = Presas::default();
        let (click, points) = ([DiveInputOp::PointerClick { x: Some(140.0), y: Some(120.0), button: lume_wm::DiveMouseButton::Left, count: 1 }], [(140.0, 400.0), (140.0, 120.0)]);
        let vai = if drags { Vai::Arrasto { pontos: &points, presas: &presas, janela: "1" } } else { Vai::Entrada { ops: &click, presas: &presas, janela: "1" } };
        let went = trava::deixa(&shared, &vai, De::Ia).await;
        LINES.take();
        capture::PICTURE.set(None);
        crate::scene::tests::OLHAR.take();
        went.is_ok()
    }

    /// The lists decide where they tell, and the picture only where they do not.
    #[tokio::test]
    async fn a_click_and_both_ends_of_a_drag_go_to_what_was_chosen() {
        let (ana, bia) = ((button("/a", "Excluir", 100.0), "Ana"), (button("/b", "Excluir", 140.0), "Bia"));
        let (table, next) = (lista(&[ana.clone(), bia.clone()]), lista(&[(button("/n", "Seguinte", 100.0), "")]));
        let buys = lista(&[(button("/n", "Comprar", 100.0), "")]);
        let lit: (&[u32], &[u32]) = (&[0], &[0, 200]);
        let same: (&[u32], &[u32]) = (&[0], &[0]);
        for (name, before, now, line, pictures, wanted) in [
            ("same", Some(next.clone()), next.clone(), "", same, true),
            ("lights-up", Some(next.clone()), next.clone(), "", lit, true),
            ("buys", Some(next.clone()), buys.clone(), "", same, false),
            ("line", Some(table.clone()), table.clone(), "Ana", lit, true),
            // The same button, and all that is about it looks the same.
            ("line-of-another", Some(table.clone()), table.clone(), "Caio", same, false),
            ("line-not-told-same", Some(table.clone()), table.clone(), "", same, true),
            ("line-not-told-other", Some(table.clone()), table.clone(), "", lit, false),
            ("no-list-same", None, next.clone(), "", same, true),
            ("no-list-other", None, next.clone(), "", lit, false),
            ("not-told-of-same", Some(lista(&[])), lista(&[]), "", same, true),
            ("not-told-of-other", Some(lista(&[])), lista(&[]), "", (&[0], &[]), false),
        ] {
            for drags in [false, true] {
                assert_eq!(goes(&format!("{name}-{drags}"), before.clone(), now.clone(), line, pictures, drags).await, wanted, "{name}, by a drag: {drags}");
            }
        }
    }

    /// How a task goes on over a window that gets another list `after` each picture: how it ends, how many clicks went out and how many questions.
    async fn over(name: &str, replies: &[&[&str]], after: impl Fn(usize) -> Arc<Scene> + 'static) -> (bool, String, usize, String) {
        let name = format!("alvo-{name}");
        let (cli, mind) = direct::tests::writes(&name, replies, false);
        let (shared, seen, task) = direct::tests::turn_of(&name, "clica no botão", mind).await;
        let shots = Rc::new(Cell::new(0));
        let of = Rc::clone(&shots);
        actions::tests::describe_app(move || (*after(of.get())).clone());
        fn counts(shots: Rc<Cell<usize>>) {
            capture::AFTER_SHOT.set(Some(Box::new(move || {
                shots.set(shots.get() + 1);
                counts(shots);
            })));
        }
        counts(Rc::clone(&shots));
        let (_, ok, summary) = direto::tests::ends(&shared, task).await;
        capture::AFTER_SHOT.take();
        actions::tests::describe_screen(None);
        (ok, summary, daemon::tests::inputs(&seen), std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap())
    }

    /// The answer is for the picture, and what it names is another one in the list: nothing goes out, and the model chooses again by a new
    /// picture.
    #[tokio::test]
    async fn a_target_that_changed_with_its_picture_is_chosen_again() {
        let click: &[&str] = &["click 70 60\n"];
        let done: &[&str] = &["done \"Cliquei.\"\n"];
        let one = |name: &str| cena(&[button("/n", name, 100.0)]);
        let once = move |shots| one(if shots == 0 { "Seguinte" } else { "Comprar" });
        let (ok, summary, clicks, asked) = over("chosen-before", &[click, done, done], once).await;
        assert_eq!((ok, clicks), (false, 0), "{summary}: {asked}");
        // It stays from then on.
        let (ok, summary, clicks, asked) = over("once", &[click, click, done], once).await;
        assert_eq!((ok, summary.as_str(), clicks, asked.lines().count()), (true, "Cliquei.", 1, 3), "{asked}");
        assert!(asked.contains("Comprar") && !asked.contains("Seguinte"), "{asked}");
        // Each picture has another one: it is chosen three times, and then it stops.
        let (ok, summary, clicks, asked) = over("always", &[click, click, click, click, done], move |shots| one(if shots % 2 == 0 { "Seguinte" } else { "Apagar" })).await;
        assert_eq!((ok, clicks, asked.lines().count()), (false, 0, 3), "{summary}: {asked}");
        assert!(summary.contains("mudou três vezes seguidas"), "{summary}");
        // By its number it goes the same way.
        let by_number: &[&str] = &["press #1\n"];
        let (ok, _, clicks, asked) = over("number", &[by_number, by_number, by_number, by_number, done], move |shots| one(if shots % 2 == 0 { "Seguinte" } else { "Apagar" })).await;
        assert_eq!((ok, clicks), (false, 0), "{asked}");
        // Nothing changes: at once, also where another line has the same button.
        let table = cena(&[button("/a", "Excluir", 100.0), button("/b", "Excluir", 140.0)]);
        let (ok, summary, clicks, asked) = over("table", &[click, done], move |_| Arc::clone(&table)).await;
        assert_eq!((ok, clicks, asked.lines().count()), (true, 1, 2), "{summary}: {asked}");
    }

    /// A clock on the page is no reason to look again, and what takes the place of the page is.
    #[tokio::test]
    async fn one_picture_is_enough_where_only_something_else_changes() {
        let (click, done): (&[&str], &[&str]) = (&["click 70 60\n"], &["done \"Cliquei.\"\n"]);
        // Where nothing changed since the click the second picture is taken anew, up to four times.
        for (name, moves, turns, pictures) in [("still", false, false, 5), ("clock", true, false, 5), ("page", false, true, 6)] {
            let taken = Rc::new(Cell::new(0));
            let (tells, seen) = (Rc::clone(&taken), Rc::clone(&taken));
            crate::scene::tests::OLHAR.set(Some(Box::new(move |_| Some(crate::scene::tests::mostra("1", Some(if turns && seen.get() == 0 { "https://a.com/" } else { "https://a.com/b" }), None, &[])))));
            let (ok, summary, clicks, asked) = over(name, &[click, done], move |shots| {
                tells.set(shots);
                let clock = if moves { format!("Faltam {shots}") } else { "Faltam 9".into() };
                cena(&[button("/n", "Seguinte", 100.0), button("/clock", &clock, 400.0 + if moves { shots as f64 * 50.0 } else { 0.0 })])
            })
            .await;
            crate::scene::tests::OLHAR.take();
            assert_eq!((ok, clicks, taken.get()), (true, 1, pictures), "{name}: {summary}: {asked}");
        }
    }

    /// What is asked about the «Excluir» of a table, and whether it goes: `line` tells what stands in the line of each, before the question and
    /// after it.
    async fn asked(name: &str, now: Lista, line: impl Fn(&Element, bool) -> Option<String> + 'static) -> (Option<String>, Result<(), String>) {
        use crate::confirm;
        let (shared, ..) = trava::tests::vista(&format!("alvo-{name}"), Some(crate::scene::tests::mostra("1", Some("https://loja.com/a"), None, &[]))).await;
        shared.lock().await.config.asks = lume_dive_core::config::Asks::Always;
        let is_after = Rc::new(Cell::new(false));
        let after = Rc::clone(&is_after);
        LINES.set(Some(Box::new(move |e| line(e, after.get()))));
        let mut listed = (*now.cena).clone();
        (listed.app_id, listed.has_page) = ("firefox".into(), true);
        listed.elements.iter_mut().for_each(|e| e.page = Some(1.0));
        let listed = Arc::new(listed);
        actions::tests::describe_screen(Some((*listed).clone()));
        let antes = trava::Antes::le(&shared).await;
        Visto::de(&shared, antes, Some(Arc::clone(&listed)), Some(drawn(&[0]))).await;
        let list = Lista::de(&shared, listed).await;
        Visto::com_listas(&shared, Some(list.clone()), Some(list)).await;
        capture::PICTURE.set(Some(drawn(&[0])));
        crate::scene::tests::ADDRESS.set(Some("https://loja.com/a"));
        let mut cards = confirm::tests::cards(&*shared.lock().await);
        let click = [DiveInputOp::PointerClick { x: Some(140.0), y: Some(120.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        let presas = Presas::default();
        let vai = Vai::Entrada { ops: &click, presas: &presas, janela: "1" };
        let answers = async {
            let Ok(Some((question, says))) = tokio::time::timeout(Duration::from_secs(2), cards.recv()).await else { return None };
            is_after.set(true);
            if name.contains("drawn") {
                capture::PICTURE.set(Some(drawn(&[])));
            }
            tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
            says.send(true).unwrap();
            Some(question.line())
        };
        let (went, line) = tokio::join!(daemon::as_task(&shared, crate::porta::passes(&shared, &vai)), answers);
        LINES.take();
        crate::scene::tests::ADDRESS.set(None);
        capture::PICTURE.set(None);
        actions::tests::describe_screen(None);
        crate::scene::tests::OLHAR.take();
        (line, went.map(|_| ()))
    }

    /// The question names the line of the button and no other, and the yes is for that line alone.
    #[tokio::test]
    async fn a_yes_is_for_the_line_that_the_question_named() {
        let (ana, bia) = ((button("/a", "Excluir", 100.0), ""), (button("/b", "Excluir", 140.0), ""));
        let table = lista(&[ana.clone(), bia]);
        let of = |e: &Element| Some(if e.obj == ObjRef::for_test(":1.1", "/a") { "Ana" } else { "Bia" }.to_string());
        let (line, went) = asked("stays", table.clone(), move |e, _| of(e)).await;
        let line = line.unwrap_or_else(|| panic!("it asks: {went:?}"));
        assert!(line.contains("«Excluir», ao lado de «Ana»?") && !line.contains("Bia"), "{line}");
        assert_eq!(went, Ok(()));
        // A line came in while the user read, and the same button is of somebody else now.
        let (line, went) = asked("goes-on", table.clone(), move |e, after| if after { Some("Caio".into()) } else { of(e) }).await;
        assert!(line.is_some() && went.is_err(), "{line:?} {went:?}");
        // Nobody tells the line of either.
        let (line, went) = asked("not-told", table, |_, _| None).await;
        assert!(line.is_none() && went.as_ref().is_err_and(|why| *why == crate::pergunta::NO_LINE), "{line:?} {went:?}");
        // The only one is asked about as ever, and it names its line where there is one. That line has to stay all the same.
        let only = lista(&[ana]);
        let (line, went) = asked("only-one", only.clone(), |_, _| None).await;
        assert!(line.is_some_and(|line| line.contains("«Excluir»")) && went.is_ok(), "{went:?}");
        // Nothing is said about it at all, and it is drawn otherwise once the user read.
        let (line, went) = asked("only-drawn", only.clone(), |_, _| None).await;
        assert!(line.is_some() && went.is_err(), "{went:?}");
        let (line, went) = asked("only-line", only.clone(), |_, _| Some("Ana".into())).await;
        assert!(line.as_ref().is_some_and(|line| line.contains("«Excluir», ao lado de «Ana»?")) && went.is_ok(), "{line:?} {went:?}");
        let (line, went) = asked("only-line-goes-on", only, |_, after| Some(if after { "Bia" } else { "Ana" }.into())).await;
        assert!(line.is_some() && went.is_err(), "{line:?} {went:?}");
    }
}
