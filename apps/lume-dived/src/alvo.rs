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
        let linhas = if twins.is_empty() { HashMap::new() } else { client.lines_of(&twins, LINES_IN).await };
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

    pub(crate) fn asks_for_the_line(&self, element: &Element) -> bool {
        !element.is_editable() && self.linhas.contains_key(&element.obj)
    }

    /// Whether anything that both lists have is something else in this one, or somewhere else. Then the picture between them is of neither.
    pub(crate) fn mudou(&self, before: Option<&Self>) -> bool {
        self.cena.elements.iter().filter(|e| !e.offscreen && !e.menu).any(|e| self.viu(before, e, e.rect.center()) == Viu::Outro)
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
            assert_eq!(now.mudou(Some(&before)), says == Viu::Outro, "{name}: whether to look again");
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

    #[tokio::test]
    async fn what_changed_between_the_picture_and_the_list_is_pictured_again() {
        let click: &[&str] = &["click 70 60\n"];
        let done: &[&str] = &["done \"Cliquei.\"\n"];
        let one = |name: &str| cena(&[button("/n", name, 100.0)]);
        // It was another one right after the first picture, and stays: the model gets the picture of that one, and no click is lost.
        let (ok, summary, clicks, asked) = over("once", &[click, done], move |shots| one(if shots == 0 { "Seguinte" } else { "Comprar" })).await;
        assert_eq!((ok, summary.as_str(), clicks), (true, "Cliquei.", 1), "{asked}");
        assert!(asked.contains("Comprar") && !asked.contains("Seguinte"), "{asked}");
        // Each picture has another one: two new looks, and it stops.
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
}
