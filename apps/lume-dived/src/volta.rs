// SPDX-License-Identifier: GPL-3.0-or-later
//! A click that led somewhere else than it was meant to, and from which the model went back, is not done again at once at the same
//! place of the same screen: the model hears so first. The direct Dive clicked three times on one point once, and each time an
//! advertisement opened. It hears it once: a click that it writes again after that is what the user wants, as when an app is to be
//! opened and closed three times.
//!
//! What a click was meant for only the model knows, so it is taken from what it does next. Where it only goes back, the click was
//! wrong. Where it does anything else, or nothing led elsewhere (a counter, the next page), it may be repeated. In doubt nothing is
//! refused.

use std::sync::Arc;

use lume_wm::{DiveMouseButton, WmState};

use crate::scene::Scene;

/// It begins as every refusal does of something that surely was not done.
const REFUSED: &str = "não foi feito: this same click led to another page or window before in this task, and you went back from there. \
     If it was the wrong thing, find another way, like scrolling, a shortcut or another element. If the task really wants this click, \
     write it again and it goes out";
/// Of a click on the same thing, in points of the screen.
const NEAR: f64 = 12.0;
/// The tabs, the buttons and the address of a browser are in this much of its top.
const TOP: f64 = 90.0;

/// What an act is, seen from here. A click is told by [`Volta::click`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    /// It leaves where one is: back, close, Escape.
    Back,
    Scroll,
    /// Text without Enter, a drag.
    Work,
    /// It may lead somewhere by itself.
    Leads,
    /// It waits, or only moves the pointer.
    Nothing,
}

impl Did {
    pub(crate) fn keys(keys: &[String]) -> Self {
        let keys: Vec<String> = keys.iter().map(|key| key.trim().to_lowercase()).collect();
        match keys.join("+").as_str() {
            "escape" | "esc" | "alt+left" | "ctrl+w" | "ctrl+f4" | "alt+f4" | "ctrl+tab" | "ctrl+shift+tab" | "ctrl+page_up" | "ctrl+pageup" | "alt+tab" => Self::Back,
            "page_up" | "page_down" | "pageup" | "pagedown" | "home" | "end" | "up" | "down" | "space" => Self::Scroll,
            _ => Self::Leads,
        }
    }

    pub(crate) fn text(text: &str) -> Self {
        if text.contains('\n') { Self::Leads } else { Self::Work }
    }

    pub(crate) fn system(nome: &str) -> Self {
        if matches!(crate::router::normalize_pt(nome).as_str(), "fechar" | "minimizar" | "focar") { Self::Back } else { Self::Leads }
    }
}

/// The window in front and its title, without what only counts in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Place(String, String);

impl Place {
    fn of(wm: &WmState) -> Self {
        let title = |title: &str| crate::router::normalize_pt(&title.chars().filter(|c| !c.is_ascii_digit()).collect::<String>());
        crate::daemon::in_front(wm).map(|w| Self(w.id.clone(), title(&w.title))).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
struct Click {
    from: Place,
    at: (f64, f64),
    /// What the app calls it, when it does.
    name: Option<String>,
}

impl Click {
    /// Whether it is on the same thing of the same screen.
    fn is(&self, other: &Self) -> bool {
        let differs = self.name.as_ref().zip(other.name.as_ref()).is_some_and(|(this, that)| this != that);
        self.from == other.from && (self.at.0 - other.at.0).hypot(self.at.1 - other.at.1) <= NEAR && !differs
    }
}

/// One request, from its first picture on.
#[derive(Default)]
pub(crate) struct Volta {
    place: Place,
    scene: Option<Arc<Scene>>,
    /// The name of what the next click is for, when the page was scrolled to show it: the list has something else at that point. It
    /// may be empty.
    shown: Option<String>,
    /// How many acts since the last picture but one may lead somewhere, and the last of them when it is a click.
    leads: usize,
    last: Option<Click>,
    /// A picture came after them, and nothing had changed yet.
    seen: bool,
    /// The click that led elsewhere, and whether the model is on its way back.
    away: Option<(Click, bool)>,
    wrong: Vec<Click>,
    /// The ones that the model heard of.
    told: Vec<Click>,
}

impl Volta {
    /// A new picture.
    pub(crate) fn sees(&mut self, wm: &WmState, scene: Option<Arc<Scene>>) {
        let now = Place::of(wm);
        self.scene = scene;
        self.comes_back(&now);
        if now == self.place {
            self.seen = true;
            return;
        }
        let from = std::mem::replace(&mut self.place, now);
        let led = self.last.take().filter(|click| self.away.is_none() && self.leads == 1 && click.from == from);
        if let Some(click) = led {
            self.away = Some((click, false));
        }
        (self.leads, self.last, self.seen) = (0, None, false);
    }

    fn comes_back(&mut self, now: &Place) {
        if let Some((click, back)) = self.away.take_if(|(click, _)| click.from == *now)
            && back
            && !self.told.iter().any(|told| told.is(&click))
        {
            self.wrong.push(click);
        }
    }

    /// Before an act that is no click.
    pub(crate) fn does(&mut self, did: Did) {
        match (did, self.away.as_mut()) {
            (Did::Nothing, _) => return,
            (Did::Back, Some(away)) => away.1 = true,
            // It works there, so there it wanted to be.
            (Did::Scroll | Did::Work, _) => self.away = None,
            (Did::Back | Did::Leads, _) => {
                self.away = None;
                self.led(None);
            }
        }
        if did == Did::Scroll {
            self.scene = None;
        }
        if matches!(did, Did::Scroll | Did::Work | Did::Leads) {
            // Another thing may be there now.
            self.wrong.retain(|click| click.from != self.place);
        }
    }

    /// The Dive itself scrolled the page, to show the element `name` for the click that comes next. What the page listed is somewhere
    /// else now. Unlike a scroll that the model asks for, it does not tell that the model means to stay or looks for something else.
    pub(crate) fn rolled(&mut self, name: &str) {
        self.scene = None;
        self.shown = Some(crate::router::normalize_pt(name));
    }

    fn led(&mut self, click: Option<Click>) {
        if std::mem::take(&mut self.seen) {
            self.leads = 0;
        }
        self.leads += 1;
        self.last = click;
    }

    /// Before a click at `at`, a point of the screen, with the windows as they are. `Err`: it is not to go out, and why.
    pub(crate) fn click(&mut self, wm: &WmState, at: (f64, f64), button: DiveMouseButton) -> Result<(), String> {
        let shown = self.shown.take();
        if button != DiveMouseButton::Left {
            return Ok(());
        }
        let now = Place::of(wm);
        self.comes_back(&now);
        // Everything that is brought into view comes to about the same point, so one without a name there may be anything.
        let is_any = shown.as_deref() == Some("");
        let name = shown.or_else(|| self.name(at)).filter(|name| !name.is_empty());
        if goes_back(wm, at, name.as_deref()) {
            self.does(Did::Back);
            return Ok(());
        }
        let click = Click { from: now, at, name };
        if let Some(i) = self.wrong.iter().position(|wrong| !is_any && wrong.is(&click)) {
            self.told.push(self.wrong.swap_remove(i));
            return Err(REFUSED.into());
        }
        self.away = None;
        self.led(Some(click).filter(|_| !is_any));
        Ok(())
    }

    /// Of the smallest element there that has one.
    fn name(&self, (x, y): (f64, f64)) -> Option<String> {
        let holds = |e: &&crate::scene::Element| !e.offscreen && !e.name.trim().is_empty() && x >= e.rect.x && y >= e.rect.y && x < e.rect.x + e.rect.w && y < e.rect.y + e.rect.h;
        let there = self.scene.iter().flat_map(|scene| &scene.elements).filter(holds);
        there.min_by(|a, b| (a.rect.w * a.rect.h).total_cmp(&(b.rect.w * b.rect.h))).map(|e| crate::router::normalize_pt(&e.name))
    }
}

/// Whether a click leaves the page or the window: by the name of what is there, or among the tabs and buttons of a browser.
fn goes_back(wm: &WmState, (x, y): (f64, f64), name: Option<&str>) -> bool {
    const LEAVES: [&str; 7] = ["voltar", "back", "fechar", "close", "cancelar", "cancel", "dismiss"];
    let named = name.and_then(|name| name.split(' ').next()).is_some_and(|first| LEAVES.contains(&first));
    named
        || crate::daemon::in_front(wm).is_some_and(|w| {
            let (left, top) = (f64::from(w.x), f64::from(w.y));
            crate::actions::is_browser(&w.app_id) && (left..left + f64::from(w.width)).contains(&x) && (top..top + TOP).contains(&y)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wm(id: &str, title: &str) -> WmState {
        let window = lume_wm::WmWindow { id: id.into(), app_id: "chromium".into(), title: title.into(), width: 1280, height: 800, focused: true, ..Default::default() };
        WmState { windows: vec![window], focused_window: Some(id.into()), ..WmState::default() }
    }

    const AD: (f64, f64) = (384.0, 741.0);
    const LEFT: DiveMouseButton = DiveMouseButton::Left;

    /// One click at [`AD`] on the page, and the picture of what it led to.
    fn led_to(id: &str, title: &str) -> (Volta, WmState) {
        let (mut volta, page) = (Volta::default(), wm("1", "Corrida"));
        volta.sees(&page, None);
        volta.click(&page, AD, LEFT).unwrap();
        volta.sees(&wm(id, title), None);
        (volta, page)
    }

    #[test]
    fn a_click_from_which_one_went_back_is_not_done_again_there() {
        let keys = |keys: &str| Did::keys(&keys.split('+').map(String::from).collect::<Vec<_>>());
        for (id, back) in [("1", keys("alt+left")), ("1", keys("ctrl+w")), ("2", keys("ctrl+w")), ("2", Did::system("fechar"))] {
            let (mut volta, page) = led_to(id, "Oferta 50%");
            volta.does(Did::Nothing);
            volta.does(back);
            // also before a picture shows that it is back
            let why = volta.click(&page, (386.0, 739.0), LEFT).unwrap_err();
            assert!(why.starts_with("não foi feito") && why.contains("another way"), "{why}");
            volta.sees(&page, None);
            // something else is free, and so is the same point on another page or for another button
            volta.click(&page, (600.0, 300.0), LEFT).unwrap();
            volta.click(&page, AD, DiveMouseButton::Right).unwrap();
            volta.click(&wm("1", "Outra"), AD, LEFT).unwrap();
            // it heard so, and wants it all the same
            volta.click(&page, AD, LEFT).unwrap();
        }
        // by a click among the tabs, too
        let (mut volta, page) = led_to("1", "Oferta");
        volta.click(&wm("1", "Oferta"), (30.0, 50.0), LEFT).unwrap();
        volta.sees(&page, None);
        assert!(volta.click(&page, AD, LEFT).is_err());
        // what is under it moved
        volta.does(Did::Scroll);
        volta.click(&page, AD, LEFT).unwrap();
    }

    #[test]
    fn a_click_that_went_well_may_be_repeated() {
        // a counter, and the next page of a list: only a number changes
        let (mut volta, _) = led_to("1", "Corrida 2");
        for page in 3..6 {
            let now = wm("1", &format!("Corrida {page}"));
            volta.click(&now, AD, LEFT).unwrap();
            volta.sees(&now, None);
        }
        // a dialog that was worked in, by keys or by a click, and that closed after it
        for work in [Did::text("Ana"), Did::Scroll, Did::Leads] {
            let (mut volta, page) = led_to("2", "Novo contato");
            volta.does(work);
            volta.sees(&page, None);
            volta.click(&page, AD, LEFT).unwrap();
        }
        let (mut volta, page) = led_to("2", "Novo contato");
        volta.click(&wm("2", "Novo contato"), (500.0, 500.0), LEFT).unwrap();
        volta.sees(&page, None);
        volta.click(&page, AD, LEFT).unwrap();
        // it came back by itself
        let (mut volta, page) = led_to("2", "Aviso");
        volta.sees(&page, None);
        volta.click(&page, AD, LEFT).unwrap();
    }

    /// «Abre a calculadora pela dock e fecha, três vezes.»
    #[test]
    fn what_is_to_be_opened_and_closed_three_times_is_with_one_word_about_it() {
        let (mut volta, page, app) = (Volta::default(), wm("1", "Corrida"), wm("2", "Calculadora"));
        let (mut opened, mut refused) = (0, 0);
        while opened < 3 {
            volta.sees(&page, None);
            if volta.click(&page, AD, LEFT).is_err() {
                refused += 1;
                continue;
            }
            opened += 1;
            volta.sees(&app, None);
            volta.does(Did::system("fechar"));
        }
        assert_eq!(refused, 1);
    }

    #[test]
    fn in_doubt_nothing_is_refused() {
        // two acts before the picture: nobody knows which one led there
        let (mut volta, page) = (Volta::default(), wm("1", "Corrida"));
        volta.sees(&page, None);
        volta.click(&page, AD, LEFT).unwrap();
        volta.does(Did::text("oi\n"));
        volta.sees(&wm("1", "Oferta"), None);
        volta.does(Did::Back);
        volta.sees(&page, None);
        volta.click(&page, AD, LEFT).unwrap();
        // a page that comes late is still of the one click
        volta.sees(&page, None);
        volta.does(Did::Nothing);
        volta.sees(&wm("1", "Oferta"), None);
        volta.does(Did::Back);
        volta.sees(&page, None);
        assert!(volta.click(&page, AD, LEFT).is_err());
    }

    #[test]
    fn another_element_at_the_same_point_is_another_click() {
        let there = |name: &str| {
            let element = crate::scene::tests::element(name, 370.0, 735.0, false);
            let mut scene = Scene::empty(1, None, "");
            scene.elements = vec![element];
            Some(Arc::new(scene))
        };
        for (then, refused) in [("Patrocinado", true), ("Praticar", false)] {
            let (mut volta, page) = (Volta::default(), wm("1", "Corrida"));
            volta.sees(&page, there("Patrocinado"));
            volta.click(&page, AD, LEFT).unwrap();
            volta.sees(&wm("1", "Oferta"), None);
            volta.does(Did::Back);
            volta.sees(&page, there(then));
            assert_eq!(volta.click(&page, AD, LEFT).is_err(), refused, "{then}");
        }
    }

    /// A button that a scroll brought there is not what the list had at that point, which may be a «Voltar».
    #[test]
    fn after_a_scroll_the_list_gives_no_point_its_name() {
        let mut scene = Scene::empty(1, None, "");
        scene.elements = vec![crate::scene::tests::element("Voltar", 370.0, 735.0, false)];
        let (mut volta, page) = (Volta::default(), wm("1", "Corrida"));
        volta.sees(&page, Some(Arc::new(scene)));
        assert_eq!(volta.name(AD).as_deref(), Some("voltar"));
        volta.does(Did::Scroll);
        assert_eq!(volta.name(AD), None);
        volta.click(&page, AD, LEFT).unwrap();
        volta.sees(&wm("1", "Oferta"), None);
        volta.does(Did::Back);
        volta.sees(&page, None);
        assert!(volta.click(&page, AD, LEFT).is_err(), "it was a click like any other");
    }

    /// The button is covered each time, so the Dive scrolls before each click, and brings it to about the same point as any other.
    #[test]
    fn a_wrong_click_is_known_again_after_the_dive_scrolled_for_it() {
        let (mut volta, page, offer) = (Volta::default(), wm("1", "Corrida"), wm("1", "Oferta"));
        let goes = |volta: &mut Volta, name: &str| {
            volta.rolled(name);
            volta.click(&page, AD, LEFT)
        };
        volta.sees(&page, None);
        goes(&mut volta, "Patrocinado").unwrap();
        volta.sees(&offer, None);
        // back by a button that was out of view as well
        volta.rolled("Voltar");
        volta.click(&offer, (400.0, 500.0), LEFT).unwrap();
        volta.sees(&page, None);
        goes(&mut volta, "Praticar").unwrap();
        goes(&mut volta, " ").unwrap();
        assert!(goes(&mut volta, "Patrocinado").is_err());
        goes(&mut volta, "Patrocinado").unwrap();
    }
}
