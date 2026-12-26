//! What a screen reader asks for, through a whole window as iced hands it on:
//! to every widget there is, whatever it was meant for.

use cosmic::Element;
use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::widget::button as plain;
use cosmic::iced::{Event, Size, mouse};
use cosmic::iced_accessibility::accesskit::{Action, ActionRequest, Node, NodeId, Role, TreeId};
use cosmic::iced_accessibility::{A11yId, Id, described};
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

type Told = Option<(Vec<(String, f64, f64)>, Option<String>)>;

/// The buttons a window tells of, by name, with their top and foot, and the
/// one with the keyboard; `None` if it tells of nothing.
fn told<'a>(view: Element<'a, &'static str>, height: f32, first: impl FnOnce(&mut UserInterface<'a, &'static str, cosmic::Theme, cosmic::Renderer>, &mut cosmic::Renderer)) -> Told {
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let size = Size::new(300.0, height);
    let mut ui = UserInterface::build(view, size, Cache::default(), &mut renderer);
    first(&mut ui, &mut renderer);
    let (tree, focus) = ui.a11y_described(&renderer, mouse::Cursor::Unavailable)?;
    let update = described(NodeId(9_000_000_000), "w", (300.0, f64::from(height)), tree, focus.as_ref()).expect("a tree");
    let of = |id: &NodeId| update.nodes.iter().find(|(n, _)| n == id).map(|(_, n)| n);
    // As the consumer calls a button: its own name, or the labels in it.
    let name = |n: &Node| n.label().map_or_else(|| n.children().iter().filter_map(of).filter(|c| c.role() == Role::Label).filter_map(|c| c.value()).collect::<Vec<_>>().join(" "), str::to_string);
    let mut all: Vec<_> = update.nodes.iter().filter(|(_, n)| n.role() == Role::Button).map(|(_, n)| (name(n), n.bounds().unwrap().y0, n.bounds().unwrap().y1)).collect();
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    Some((all, of(&update.focus).filter(|n| n.role() == Role::Button).map(name)))
}

fn block(name: &'static str) -> Element<'static, &'static str> {
    named(name).width(100).height(40).on_press(name).into()
}

#[test]
fn a_button_is_called_by_its_words_and_told_where_it_is_scrolled_to() {
    use cosmic::iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
    let view = || {
        let rows = widget::column::with_children(vec![block("one"), block("two"), block("three"), block("four")]);
        widget::scrollable(rows).id(Id::new("list")).height(100).into()
    };
    let at = |all: Told| all.unwrap().0;
    let row = |name: &str, top: f64, foot: f64| (name.to_string(), top, foot);
    assert_eq!(at(told(view(), 100.0, |_, _| ())), [row("one", 0.0, 40.0), row("two", 40.0, 80.0), row("three", 80.0, 100.0)]);
    let down = |ui: &mut UserInterface<'_, _, _, _>, r: &mut cosmic::Renderer| ui.operate(r, &mut scroll_to::<()>(Id::new("list"), AbsoluteOffset { x: Some(0.0), y: Some(50.0) }));
    assert_eq!(at(told(view(), 100.0, down)), [row("two", 0.0, 30.0), row("three", 30.0, 70.0), row("four", 70.0, 100.0)]);
}

#[test]
fn the_one_with_the_keyboard_is_told() {
    use cosmic::iced::advanced::widget::operation::focusable;
    let view = || widget::column::with_children(vec![block("save"), block("close")]).into();
    assert_eq!(told(view(), 100.0, |_, _| ()).unwrap().1, None);
    let give = |ui: &mut UserInterface<'_, _, _, _>, r: &mut cosmic::Renderer| ui.operate(r, &mut focusable::focus::<()>(Id::new("close")));
    assert_eq!(told(view(), 100.0, give).unwrap().1.as_deref(), Some("close"));
}

#[test]
fn under_a_dialog_the_window_tells_of_nothing() {
    let under = |open: bool| {
        let p = widget::popover(block("save"));
        if open { p.popup(block("sure?")).into() } else { p.into() }
    };
    assert_eq!(told(under(false), 100.0, |_, _| ()).unwrap().0.len(), 1);
    assert_eq!(told(under(true), 100.0, |_, _| ()), None);
}

/// Else a window would say nothing as soon as the pointer rests on a button.
#[test]
fn a_tip_by_the_pointer_hides_nothing() {
    use cosmic::iced::widget::tooltip;
    let view = || tooltip(block("save"), text("Saves it"), tooltip::Position::Bottom).into();
    let over = |ui: &mut UserInterface<'_, _, _, _>, r: &mut cosmic::Renderer| {
        let at = mouse::Cursor::Available(cosmic::iced::Point::new(20.0, 20.0));
        let moved = Event::Mouse(mouse::Event::CursorMoved { position: cosmic::iced::Point::new(20.0, 20.0) });
        let _ = ui.update(&[moved], at, r, &mut clipboard::Null, &mut Vec::new());
    };
    assert_eq!(told(view(), 100.0, over).unwrap().0.len(), 1);
}

/// Room and lines are nothing left unsaid; a widget that is silent is.
#[test]
fn a_window_knows_whether_all_of_it_is_told() {
    let is_partial = |view: Element<'static, &'static str>| {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut ui = UserInterface::build(view, Size::new(300.0, 100.0), Cache::default(), &mut renderer);
        ui.a11y_described(&renderer, mouse::Cursor::Unavailable).unwrap().0.is_partial()
    };
    let with = |other: Element<'static, &'static str>| widget::scrollable(widget::column::with_children(vec![block("save"), other])).into();
    assert!(!is_partial(with(widget::Space::new().height(10).into())));
    // It says nothing of itself yet (26/12): when it does, take another here.
    assert!(is_partial(with(cosmic::iced::widget::progress_bar(0.0..=1.0, 0.5).into())));
}

/// Every node of the window but the window.
fn nodes<'a>(view: Element<'a, &'static str>) -> Vec<Node> {
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let mut ui = UserInterface::build(view, Size::new(300.0, 100.0), Cache::default(), &mut renderer);
    let (tree, focus) = ui.a11y_described(&renderer, mouse::Cursor::Unavailable).unwrap();
    assert!(!tree.is_partial());
    described(NodeId(9_000_000_000), "w", (300.0, 100.0), tree, focus.as_ref()).unwrap().nodes.into_iter().skip(1).map(|(_, n)| n).collect()
}

#[test]
fn a_field_tells_what_it_is_and_never_what_is_written() {
    let plain = nodes(widget::text_input("Search files", "my diary").on_input(|_| "typed").into());
    let secret = nodes(widget::secure_input("Password", "hunter2", None, true).on_input(|_| "typed").into());
    // With the eye open it is a password no less.
    let shown = nodes(widget::secure_input("Password", "hunter2", Some("eye"), false).on_input(|_| "typed").into());
    assert_eq!((plain[0].role(), plain[0].placeholder()), (Role::TextInput, Some("Search files")));
    assert!(plain[0].supports_action(Action::Focus) && !plain[0].supports_action(Action::Click));
    assert!(!plain[0].is_disabled() && !plain[0].is_read_only());
    assert_eq!((secret[0].role(), secret[0].placeholder()), (Role::PasswordInput, Some("Password")));
    assert_eq!(shown[0].role(), Role::PasswordInput);
    for all in [plain, secret, shown] {
        let all = format!("{all:?}");
        assert!(!all.contains("diary") && !all.contains("hunter2"), "{all}");
    }
    let off = nodes(widget::text_input("Name", "").into());
    assert!(off[0].is_disabled());
}

#[test]
fn a_switch_tells_whether_it_is_on_and_a_click_turns_it() {
    use cosmic::iced_accessibility::accesskit::Toggled;
    let switch = |on: bool| widget::toggler(on).on_toggle(|to| if to { "on" } else { "off" });
    for (on, is, says) in [(true, Toggled::True, "off"), (false, Toggled::False, "on")] {
        let all = nodes(switch(on).into());
        assert_eq!((all[0].role(), all[0].toggled()), (Role::Switch, Some(is)));
        let row = || widget::row::with_children(vec![switch(on).into(), named("save").on_press("save").into()]).into();
        assert_eq!(asked(row(), 2, 0, Action::Click), [says]);
        assert_eq!(asked(row(), 2, 1, Action::Click), ["save"]);
    }
    let off = nodes(widget::toggler(true).into());
    assert!(off[0].is_disabled() && !off[0].supports_action(Action::Click));
}

/// LumeOS's own that hold others: what is in them is told as it would be alone.
#[test]
fn what_holds_others_hides_nothing_of_them() {
    let p = crate::palette::Palette::current();
    let paced = |e: Element<'static, &'static str>| crate::pace::paced(e, false, |_| "frame");
    // Two groups in a capsule, with the line there is between them.
    let look = crate::glass::Look::new(false, crate::glass::Material::Opaque);
    let group = crate::glass::group(vec![block("back"), block("on")], look);
    let all = nodes(paced(group.into()));
    assert_eq!(all.iter().filter(|n| n.role() == Role::Button).count(), 2, "{all:#?}");
    let level = nodes(crate::shell::level::level(0.25, crate::shell::level::Kind::Good, p));
    assert_eq!((level[0].role(), level[0].numeric_value()), (Role::ProgressIndicator, Some(0.25)));
}

#[test]
fn our_switch_tells_whether_it_is_on_and_a_click_turns_it() {
    use cosmic::iced_accessibility::accesskit::Toggled;
    let p = crate::palette::Palette::current();
    let switch = |on: bool| crate::shell::switch::switch(on, |to| if to { "on" } else { "off" }, p);
    for (on, is, says) in [(true, Toggled::True, "off"), (false, Toggled::False, "on")] {
        let all = nodes(switch(on).into());
        assert_eq!((all[0].role(), all[0].toggled()), (Role::Switch, Some(is)));
        let row = widget::row::with_children(vec![switch(on).into(), named("save").on_press("save").into()]);
        assert_eq!(asked(row.into(), 2, 0, Action::Click), [says]);
    }
    let off = nodes(switch(true).disabled().into());
    assert!(off[0].is_disabled() && !off[0].supports_action(Action::Click));
}

/// Of a long list only what is in sight, and where it is seen.
#[test]
fn a_list_with_its_own_wheel_tells_what_shows() {
    let view = |then: Option<f32>| {
        let rows = widget::column::with_children(vec![block("one"), block("two"), block("three"), block("four")]);
        let list = crate::shell::fast_wheel::fast_wheel(rows).id(Id::new("list")).height(100.0);
        let down = move |ui: &mut UserInterface<'_, _, _, _>, r: &mut cosmic::Renderer| {
            use cosmic::iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
            if let Some(y) = then {
                ui.operate(r, &mut scroll_to::<()>(Id::new("list"), AbsoluteOffset { x: Some(0.0), y: Some(y) }));
            }
        };
        told(list.into(), 100.0, down).unwrap().0
    };
    let row = |name: &str, top: f64, foot: f64| (name.to_string(), top, foot);
    assert_eq!(view(None), [row("one", 0.0, 40.0), row("two", 40.0, 80.0), row("three", 80.0, 100.0)]);
    assert_eq!(view(Some(50.0)), [row("two", 0.0, 30.0), row("three", 30.0, 70.0), row("four", 70.0, 100.0)]);
}

/// The buttons a window tells of, by name and place, and whether it is all of
/// it. Each is then clicked where it is said to be, with the mouse there is,
/// and has to be the one that answers.
fn clicked(view: impl Fn() -> Element<'static, &'static str>, scrolled: f32) -> (Vec<(String, f64, f64)>, bool) {
    use cosmic::iced::advanced::widget::operation::scrollable::{AbsoluteOffset, scroll_to};
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let size = Size::new(300.0, 200.0);
    let mut ui = UserInterface::build(view(), size, Cache::default(), &mut renderer);
    ui.operate(&renderer, &mut scroll_to::<()>(Id::new("list"), AbsoluteOffset { x: Some(0.0), y: Some(scrolled) }));
    let (tree, focus) = ui.a11y_described(&renderer, mouse::Cursor::Unavailable).expect("no overlay");
    let update = described(NodeId(9_000_000_000), "w", (300.0, 200.0), tree, focus.as_ref()).expect("a tree");
    let is_whole = update.nodes[0].1.author_id().is_some();
    let of = |id: &NodeId| update.nodes.iter().find(|(n, _)| n == id).map(|(_, n)| n);
    let mut all = Vec::new();
    for (_, node) in update.nodes.iter().filter(|(_, n)| n.role() == Role::Button) {
        let mut name: String = node.children().iter().filter_map(of).filter_map(|c| c.value()).collect();
        let b = node.bounds().unwrap();
        let position = cosmic::iced::Point::new(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
        let mut said = Vec::new();
        for event in [mouse::Event::CursorMoved { position }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
            let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(position), &mut renderer, &mut clipboard::Null, &mut said);
        }
        // One with no words in it goes by what it answers.
        if name.is_empty() && said.len() == 1 {
            name = format!("<{}>", said[0]);
        } else {
            assert_eq!(said, [name.as_str()], "clicked at {position:?}");
        }
        all.push((name, b.y0, b.y1));
    }
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    (all, is_whole)
}

fn names(all: &[(String, f64, f64)]) -> Vec<&str> {
    all.iter().map(|(name, ..)| name.as_str()).collect()
}

fn on_one_another(layers: Vec<Element<'static, &'static str>>) -> Element<'static, &'static str> {
    cosmic::iced::widget::Stack::with_children(layers).into()
}

fn four() -> Element<'static, &'static str> {
    widget::column::with_children(vec![block("one"), block("two"), block("three"), block("four")]).into()
}

/// What shuts a menu when it is clicked, as the programs make it: it hears the
/// click, and gives the pointer no other shape.
fn away() -> Element<'static, &'static str> {
    use cosmic::iced::Length::Fill;
    widget::mouse_area(widget::Space::new().width(Fill).height(Fill)).on_press("away").into()
}

#[test]
fn behind_what_shuts_a_menu_there_is_nothing() {
    let (all, is_whole) = clicked(|| on_one_another(vec![four(), away()]), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["<away>"], true));
}

#[test]
fn a_menu_over_half_a_list_hides_that_half() {
    use cosmic::iced::widget::opaque;
    let plate = || opaque(widget::Space::new().width(100).height(70));
    let (all, is_whole) = clicked(move || on_one_another(vec![four(), plate()]), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["three", "four"], true));
}

/// A click may go through it, and what is under it may not be seen.
#[test]
fn under_a_plate_that_is_only_drawn_nothing_is_said_and_it_is_known() {
    let drawn = |color: cosmic::iced::Color| {
        let style = move |_: &cosmic::Theme| widget::container::Style { background: Some(color.into()), ..Default::default() };
        let plate = widget::container(widget::Space::new().width(100).height(40));
        plate.class(cosmic::style::Container::Custom(Box::new(style))).into()
    };
    let (all, is_whole) = clicked(|| on_one_another(vec![four(), drawn(cosmic::iced::Color::WHITE)]), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["two", "three", "four"], false));
    let (all, is_whole) = clicked(|| on_one_another(vec![four(), drawn(cosmic::iced::Color::TRANSPARENT)]), 0.0);
    assert_eq!((all.len(), is_whole), (4, true), "nothing is drawn");
}

#[test]
fn what_is_covered_in_a_list_is_where_the_list_is_scrolled_to() {
    use cosmic::iced::widget::opaque;
    let view = || {
        let plate = widget::column::with_children(vec![widget::Space::new().height(80).into(), opaque(widget::Space::new().width(100).height(40))]);
        let more = ["five", "six", "seven", "eight"].map(block);
        let rows = widget::column::with_children(vec![four(), widget::column::with_children(more).into()]);
        widget::scrollable(on_one_another(vec![rows.into(), plate.into()])).id(Id::new("list")).height(200).into()
    };
    let (all, is_whole) = clicked(view, 0.0);
    assert_eq!((names(&all), is_whole), (vec!["one", "two", "four", "five"], true));
    let (all, _) = clicked(view, 50.0);
    assert_eq!(names(&all), ["two", "four", "five", "six", "seven"]);
    // Little of the first shows now, and its middle is where that is.
    assert_eq!((all[0].1, all[0].2), (0.0, 30.0));
}

/// Two of one name in a window are no one's: it is not told at all, rather
/// than have what is asked of the one done to the other.
#[test]
fn a_window_with_two_of_one_name_is_not_told() {
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    for (names, is_told) in [(["one", "two"], true), (["one", "one"], false)] {
        let view: Element<'static, &'static str> = widget::column::with_children(names.map(block)).into();
        let mut ui = UserInterface::build(view, Size::new(300.0, 200.0), Cache::default(), &mut renderer);
        let (tree, focus) = ui.a11y_described(&renderer, mouse::Cursor::Unavailable).expect("no overlay");
        assert_eq!(described(NodeId(9_000_000_000), "w", (300.0, 200.0), tree, focus.as_ref()).is_ok(), is_told, "{names:?}");
    }
}

/// A window with a menu open: only its rows answer, and every one that is told.
#[test]
fn with_a_menu_open_every_button_told_is_the_one_that_answers() {
    let menu = || {
        let rows = widget::column::with_children(vec![block("copy"), block("paste")]);
        let menu = cosmic::iced::widget::opaque(rows);
        widget::container(menu).padding([90, 0, 0, 140]).into()
    };
    // As large as the window, and not as the list alone: the menu is beside it,
    // and over the middle of what shuts it.
    let window = |layers| -> Element<'static, &'static str> {
        use cosmic::iced::Length::Fill;
        cosmic::iced::widget::Stack::with_children(layers).width(Fill).height(Fill).into()
    };
    let (all, is_whole) = clicked(|| window(vec![four(), away(), menu()]), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["copy", "paste"], true));
    // Without what shuts it, those beside it too.
    let (all, _) = clicked(|| window(vec![four(), menu()]), 0.0);
    assert_eq!(all.len(), 6, "{all:?}");
}

/// What a click in the middle of the first of four gets, through what is over it.
fn through(over: Element<'static, &'static str>) -> Vec<&'static str> {
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let mut ui = UserInterface::build(on_one_another(vec![four(), over]), Size::new(300.0, 200.0), Cache::default(), &mut renderer);
    let position = cosmic::iced::Point::new(50.0, 20.0);
    let mut said = Vec::new();
    for event in [mouse::Event::CursorMoved { position }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
        let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(position), &mut renderer, &mut clipboard::Null, &mut said);
    }
    said
}

#[derive(Debug)]
struct Dragged;

impl cosmic::iced::clipboard::mime::AsMimeTypes for Dragged {
    fn available(&self) -> std::borrow::Cow<'static, [String]> {
        std::borrow::Cow::Owned(Vec::new())
    }

    fn as_bytes(&self, _: &str) -> Option<std::borrow::Cow<'static, [u8]>> {
        None
    }
}

/// Nothing is drawn, and no click gets through: what is under is not told.
#[test]
fn under_what_keeps_the_press_nothing_is_said() {
    use cosmic::iced::Length::Fill;
    let room = || widget::Space::new().width(Fill).height(Fill);
    assert_eq!(through(widget::Space::new().into()), ["one"]);
    let strip = move || crate::unified::strip(room(), "drag", "double");
    let source = move || Element::from(widget::dnd_source::DndSource::<&'static str, Dragged>::new(room()));
    // It only wants to know that the pointer is there, and keeps the press.
    let watched = move || Element::from(widget::mouse_area(room()).on_enter("in"));
    for over in [&strip as &dyn Fn() -> Element<'static, &'static str>, &source, &watched] {
        assert!(!through(over()).contains(&"one"));
        let (all, is_whole) = clicked(|| on_one_another(vec![four(), over()]), 0.0);
        assert!(all.is_empty() && is_whole, "{all:?}");
    }
}

#[test]
fn a_capsule_that_leaves_keeps_its_clicks_until_it_is_gone() {
    let look = crate::glass::Look::new(false, crate::glass::Material::Opaque);
    let capsule = move || {
        let capsule = crate::glass::capsule(widget::Space::new().width(100).height(10), look);
        widget::motion(capsule).opacity(0.2).leaving(true).into()
    };
    assert!(through(capsule()).is_empty());
    let (all, is_whole) = clicked(|| on_one_another(vec![four(), capsule()]), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["two", "three", "four"], true));
}

/// Asked past the window, which with this open tells of nothing anyway.
#[test]
fn what_a_modal_popup_shuts_off_is_not_told() {
    let buttons = |modal: bool| {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let view: Element<'static, &'static str> = widget::popover(block("save")).modal(modal).popup(block("sure?")).into();
        let ui = UserInterface::build(view, Size::new(300.0, 200.0), Cache::default(), &mut renderer);
        let tree = ui.a11y_nodes(mouse::Cursor::Unavailable);
        tree.root().iter().chain(tree.children()).filter(|n| n.node().role() == Role::Button).count()
    };
    assert_eq!([buttons(false), buttons(true)], [1, 0]);
}

#[test]
fn what_is_hardly_seen_or_leaves_is_not_told() {
    let at = |opacity: f32, leaving: bool| {
        let view = widget::motion(block("save")).opacity(opacity).leaving(leaving);
        told(view.into(), 100.0, |_, _| ()).unwrap().0.len()
    };
    assert_eq!([at(1.0, false), at(0.5, false), at(0.4, false), at(0.0, false), at(0.9, true)], [1, 1, 0, 0, 0]);
    // On its way in or out, whichever: not told, and the window says there is more.
    let (all, is_whole) = clicked(|| crate::appear(block("save"), 0.9, 0.0, 1.0), 0.0);
    assert!(all.is_empty() && !is_whole);
    let (all, is_whole) = clicked(|| crate::appear(block("save"), 1.0, 0.0, 1.0), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["save"], true));
}

#[test]
fn what_can_be_clicked_says_so_and_answers() {
    let row = |name: &'static str| widget::mouse_area(widget::container(text(name)).width(100).height(40));
    let (all, is_whole) = clicked(move || widget::column::with_children(vec![row("one").on_press("one").into(), row("two").on_release("two").into()]).into(), 0.0);
    assert_eq!((names(&all), is_whole), (vec!["one", "two"], true));
    let both = || widget::row::with_children(vec![row("one").on_press("one").on_release("up").into(), named("save").on_press("save").into()]).into();
    assert_eq!(asked(both(), 2, 0, Action::Click), ["one", "up"], "as the mouse does");
    assert_eq!(asked(both(), 2, 1, Action::Click), ["save"]);
    // Around others that can be clicked, it is what they are on.
    let card = || widget::mouse_area(widget::container(block("save")).padding(20)).on_press("card").into();
    let roles: Vec<_> = nodes(card()).iter().filter(|n| n.supports_action(Action::Click)).map(Node::role).collect();
    assert_eq!(roles, [Role::Group, Role::Button]);
    assert_eq!(asked(card(), 2, 1, Action::Click), ["save"]);
    // Whatever they are: a field, or a button that is off.
    let sheet = |of: Element<'static, &'static str>| nodes(widget::mouse_area(widget::column::with_children(vec![text("Name it").into(), of])).on_press("kept").into());
    for of in [widget::text_input("name", "").on_input(|_| "typed").into(), named("save").into(), widget::toggler(true).into()] {
        assert_eq!(sheet(of)[0].role(), Role::Group);
    }
    // One click on these does nothing, or takes what nobody would let go.
    for idle in [row("one").begins_a_drag().on_press("take"), row("one").on_enter("in"), row("one").on_double_click("twice"), row("one").on_right_press("menu")] {
        assert!(nodes(idle.into()).iter().all(|n| n.role() != Role::Button));
    }
}
