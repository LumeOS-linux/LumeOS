//! What a screen reader asks for, through a whole window as iced hands it on:
//! to every widget there is, whatever it was meant for.

use cosmic::Element;
use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::widget::button as plain;
use cosmic::iced::{Event, Size, mouse};
use cosmic::iced_accessibility::accesskit::{Action, ActionRequest, NodeId, TreeId};
use cosmic::iced_accessibility::{A11yId, Id};
use cosmic::widget::{self, text};

/// What `action`, asked of the `n`th of the `buttons` in `view`, gets out of it.
fn asked<'a>(view: Element<'a, &'static str>, buttons: usize, n: usize, action: Action) -> Vec<&'static str> {
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let mut ui = UserInterface::build(view, Size::new(600.0, 100.0), Cache::default(), &mut renderer);
    let tree = ui.a11y_nodes(mouse::Cursor::Unavailable);
    let all: Vec<_> = tree.root().iter().chain(tree.children()).filter(|n| n.node().supports_action(Action::Click)).collect();
    assert_eq!(all.len(), buttons, "{all:#?}");
    // From left to right, as they are seen; the outer of two in one place first.
    let mut all: Vec<(f64, f64, NodeId)> = all
        .iter()
        .map(|n| {
            let at = n.node().bounds().expect("a place");
            (at.x0, -at.x1, NodeId::from(A11yId::clone(n.id())))
        })
        .collect();
    all.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let target_node = all[n].2;
    let request = ActionRequest { action, target_tree: TreeId::ROOT, target_node, data: None };
    // As iced_winit's `conversion::a11y`: the number, and no name.
    let event = Event::A11y(Id::from(target_node.0), request);
    let mut said = Vec::new();
    let _ = ui.update(&[event], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut said);
    said
}

fn named(name: &'static str) -> widget::button::Button<'static, &'static str> {
    widget::button::custom(text(name)).id(Id::new(name))
}

#[test]
fn a_click_asked_of_one_button_presses_that_one_alone() {
    let row = || {
        let unnamed = widget::button::custom(text("open")).on_press("open");
        widget::row::with_children(vec![unnamed.into(), named("save").on_press("save").into(), named("close").on_press("close").into()]).into()
    };
    for (n, says) in ["open", "save", "close"].into_iter().enumerate() {
        assert_eq!(asked(row(), 3, n, Action::Click), [says]);
        assert!(asked(row(), 3, n, Action::Focus).is_empty(), "only a click presses");
    }
}

#[test]
fn one_that_is_off_gives_nobody_its_click() {
    // One on each side of it: the first on the way was who acted, whatever was asked.
    let row = widget::row::with_children(vec![named("open").on_press("open").into(), named("save").into(), named("close").on_press("close").into()]);
    assert_eq!(asked(row.into(), 3, 1, Action::Click), [""; 0]);
}

#[test]
fn a_button_in_a_button_has_its_own_click() {
    let card = || {
        let inner = widget::container(named("close").on_press("close")).padding(20);
        widget::button::custom(inner).id(Id::new("card")).on_press("card").into()
    };
    assert_eq!(asked(card(), 2, 0, Action::Click), ["card"]);
    assert_eq!(asked(card(), 2, 1, Action::Click), ["close"]);
}

/// iced's own: it knew the one asked for, but for one with a name.
#[test]
fn the_plain_button_answers_by_its_name_too() {
    let row = || {
        let one = |name: &'static str| plain(text(name)).id(Id::new(name)).on_press(name);
        widget::row::with_children(vec![one("save").into(), one("close").into()]).into()
    };
    assert_eq!(asked(row(), 2, 0, Action::Click), ["save"]);
    assert_eq!(asked(row(), 2, 1, Action::Click), ["close"]);
}
