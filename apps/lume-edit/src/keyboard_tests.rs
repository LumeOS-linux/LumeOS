// SPDX-License-Identifier: GPL-3.0-only
//! Where the keyboard is after a press outside the text, in the window as it is drawn.

use std::time::Duration;

use cosmic::iced::advanced::widget::{Id, Operation, operation};
use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::core::{clipboard, mouse, window as core_window};
use cosmic::iced::futures::{StreamExt, executor::block_on};
use cosmic::iced::keyboard::{Event as Keys, Location, key};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::runtime::{Action, task};
use cosmic::iced::{Point, Rectangle, Size};
use lume_ui::symbol::sym;

use super::*;

const SIZE: Size = Size::new(1000.0, 700.0);
/// In the text, clear of the sidebar and of the find bar.
const TEXT: Point = Point::new(700.0, 400.0);
/// What the file has: one word, long enough to press on, with no letter that a test types.
const WRITTEN: &str = "lumenlumenlumenlumenlumenlumenlumenlumen";

/// What is written in the window, and where; and what has the keyboard.
#[derive(Default)]
struct Words(Vec<(String, Rectangle)>, Option<Rectangle>);

impl Operation for Words {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn operation::Focusable) {
        if state.is_focused() {
            assert!(self.1.replace(bounds).is_none(), "two have the keyboard");
        }
    }

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_owned(), bounds));
    }
}

struct Window {
    app: App,
    cache: Cache,
    renderer: cosmic::Renderer,
    tokio: tokio::runtime::Runtime,
    dir: PathBuf,
}

impl Drop for Window {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // No second panic, wherever the first one was.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| eprintln!("{}", self.state())));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Window {
    /// A file of a project is open, and its text has the keyboard.
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lume-edit-keyboard-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("proj/inside")).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        std::fs::write(dir.join("proj/Cargo.toml"), "").unwrap();
        std::fs::write(dir.join("proj/note.txt"), format!("{WRITTEN}\n")).unwrap();
        let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        cosmic_edit::init();
        let mut app = {
            let _in = tokio.enter();
            App::init(Core::default(), Flags { paths: Vec::new() }).0
        };
        // Nothing of whoever runs this is read or written.
        app.config_handler = None;
        app.session.elsewhere = Some(dir.join("state"));
        app.sidebar = sidebar::Sidebar::new(None);
        app.docs = vec![app.new_doc()];
        app.active = 0;
        app.core.set_main_window_id(Some(window::Id::unique()));
        app.lights.active = true;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = block_on(new).expect("tiny-skia renderer");
        let mut window = Self { app, cache: Cache::default(), renderer, tokio, dir };
        let task = window.app.open_one(window.dir.join("proj/note.txt"));
        window.done(task);
        window.rests();
        window.click(TEXT);
        window.types("a");
        assert_eq!(window.typed(), "a");
        window
    }

    /// Where everything is, for a test that fails.
    fn state(&mut self) -> String {
        let text = self.app.doc().text();
        let cursor = {
            let editor = self.app.doc().tab.editor.lock().unwrap();
            (editor.cursor(), editor.selection())
        };
        let mut words = Words::default();
        self.with(|ui, renderer| ui.operate(renderer, &mut words));
        format!("text {text:?}, cursor and selection {cursor:?}, search {:?}, keyboard {:?}, shown {:?}", self.app.find.query(), words.1, words.0)
    }

    /// What was typed after what the file had, whose last line ending is not in the text.
    fn typed(&self) -> String {
        let text = self.app.doc().text();
        text.strip_prefix(WRITTEN).unwrap_or_else(|| panic!("{text:?}")).trim_end().to_owned()
    }

    fn with<T>(&mut self, look: impl FnOnce(&mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>, &mut cosmic::Renderer) -> T) -> T {
        let _alone = nevoa::tests::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ui = UserInterface::build(self.app.view(), SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        let seen = look(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        seen
    }

    /// What `task` comes to, but for what takes longer than a moment, as a draft does.
    fn done(&mut self, task: Task<Message>) {
        let Some(mut stream) = task::into_stream(task) else { return };
        while let Ok(Some(action)) = self.tokio.block_on(async { tokio::time::timeout(Duration::from_millis(400), stream.next()).await }) {
            match action {
                // Some look at all of the window first, and only then do what they are for.
                Action::Widget(operation) => {
                    let mut next = Some(operation);
                    while let Some(mut operation) = next.take() {
                        self.with(|ui, renderer| ui.operate(renderer, operation.as_mut()));
                        if let operation::Outcome::Chain(more) = operation.finish() {
                            next = Some(more);
                        }
                    }
                }
                Action::Output(cosmic::Action::App(message)) => self.send(message),
                _ => {}
            }
        }
    }

    fn send(&mut self, message: Message) {
        let task = {
            let _in = self.tokio.enter();
            Application::update(&mut self.app, message)
        };
        self.done(task);
    }

    fn event(&mut self, event: Event, at: Point) {
        let mut messages = Vec::new();
        let moves = matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. }));
        let status = self.with(|ui, renderer| ui.update(&[event.clone()], mouse::Cursor::Available(at), renderer, &mut clipboard::Null, &mut messages).1[0]);
        // What the widgets say goes first, as it does in a window.
        messages.extend(heard(event, status, self.app.core.main_window_id().unwrap()));
        for message in messages {
            self.send(message);
        }
        if moves {
            // Drawn each time, the two presses of a double click would be too far apart.
            return;
        }
        // The text only gets its size, and its lines, when it is drawn: a click before that finds none.
        let ink = Style { text_color: cosmic::iced::Color::BLACK, ..Default::default() };
        self.with(|ui, renderer| ui.draw(renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Available(at)));
    }

    /// What slides is where it stops, and is drawn there.
    fn rests(&mut self) {
        std::thread::sleep(Duration::from_millis(600));
        self.send(Message::Frame);
        self.event(Event::Window(core_window::Event::RedrawRequested(Instant::now())), TEXT);
    }

    fn down(&mut self, at: Point) {
        self.event(Event::Mouse(mouse::Event::CursorMoved { position: at }), at);
        self.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), at);
    }

    fn up(&mut self, at: Point) {
        self.event(Event::Mouse(mouse::Event::CursorMoved { position: at }), at);
        self.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)), at);
    }

    fn click(&mut self, at: Point) {
        // Two of them are never a double click.
        std::thread::sleep(Duration::from_millis(520));
        self.down(at);
        self.up(at);
        self.rests();
    }

    /// The other button, which opens a menu over what it is on.
    fn right_click(&mut self, at: Point) {
        self.event(Event::Mouse(mouse::Event::CursorMoved { position: at }), at);
        self.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)), at);
        self.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)), at);
        self.rests();
    }

    /// Where what has the keyboard is.
    fn keyboard(&mut self) -> Option<Rectangle> {
        let mut words = Words::default();
        self.with(|ui, renderer| ui.operate(renderer, &mut words));
        words.1
    }

    fn selection(&self) -> Selection {
        self.app.doc().tab.editor.lock().unwrap().selection()
    }

    /// What Tab does outside a field.
    fn tab(&mut self) {
        self.done(cosmic::iced::widget::operation::focus_next());
    }

    /// Where it says `what`, the first one from the top.
    fn place(&mut self, what: &str) -> Point {
        let mut words = Words::default();
        self.with(|ui, renderer| ui.operate(renderer, &mut words));
        let found = words.0.iter().filter(|(said, _)| said == what).min_by(|a, b| a.1.y.total_cmp(&b.1.y));
        found.unwrap_or_else(|| panic!("no {what:?} in {:?}", words.0)).1.center()
    }

    fn press(&mut self, what: &str) {
        let at = self.place(what);
        self.click(at);
    }

    /// The bar's, by its sign: the one of Apple's font, or what stands for it where there is no such font.
    fn press_sign(&mut self, sign: lume_ui::symbol::Symbol) {
        let at = self.sign(sign);
        self.click(at);
    }

    /// Where the bar has `sign`.
    fn sign(&mut self, sign: lume_ui::symbol::Symbol) -> Point {
        let mut words = Words::default();
        self.with(|ui, renderer| ui.operate(renderer, &mut words));
        let sign = [sign.char().to_string(), lume_ui::symbol::fallback_glyph(sign).to_owned()];
        let drawn = sign.iter().find(|sign| words.0.iter().any(|(said, _)| said == *sign));
        let drawn = drawn.unwrap_or_else(|| panic!("none of {sign:?} is there"));
        self.place(drawn)
    }

    fn types(&mut self, letter: &str) {
        self.key(Key::Character(letter.into()), Some(letter));
    }

    fn key(&mut self, key: Key, text: Option<&str>) {
        self.event(
            Event::Keyboard(Keys::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
                text: text.map(Into::into),
                repeat: false,
            }),
            TEXT,
        );
    }
}

/// Who saves by the button and goes on typing loses nothing.
#[test]
fn what_is_typed_after_the_button_that_saves_is_in_the_text() {
    let mut window = Window::new("save");
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    assert_eq!(std::fs::read_to_string(window.dir.join("proj/note.txt")).unwrap(), format!("{WRITTEN}a\n"), "that is the button");
    window.types("b");
    assert_eq!(window.typed(), "ab");
}

#[test]
fn what_is_typed_after_the_sidebar_comes_and_goes_is_in_the_text() {
    let mut window = Window::new("sidebar");
    window.press_sign(sym::SIDEBAR_LEFT);
    assert!(window.app.sidebar.width(Instant::now()) > 0.0);
    window.types("b");
    assert_eq!(window.typed(), "ab", "open");
    window.press("inside");
    window.types("c");
    assert_eq!(window.typed(), "abc", "a folder of it");
    window.press_sign(sym::SIDEBAR_LEFT);
    assert_eq!(window.app.sidebar.width(Instant::now()), 0.0);
    window.types("d");
    assert_eq!(window.typed(), "abcd", "closed");
}

/// The menu is a popup of its own on the window's material, and the compositor
/// closes it at a press elsewhere.
#[test]
fn what_is_typed_after_the_menu_goes_is_in_the_text() {
    let mut window = Window::new("menu");
    window.press_sign(sym::ELLIPSIS);
    assert!(window.app.menu);
    window.app.menu = false;
    let id = window::Id::unique();
    window.app.popup = Some(popup::Popup { id, kind: popup::Kind::Main });
    window.send(Message::PopupDone(id));
    window.rests();
    window.types("b");
    assert_eq!(window.typed(), "ab");
}

/// The menu opened by Tab and Enter: the arrow goes to a row, and the button
/// has the keyboard no more ([`Words`] stands no two).
#[test]
fn an_arrow_takes_the_keyboard_from_the_button_to_its_menu() {
    if !lume_ui::tokens::now().nevoa() {
        return;
    }
    let mut window = Window::new("menu-keys");
    let more = window.sign(sym::ELLIPSIS);
    let on_it = (0..60).any(|_| {
        window.tab();
        window.keyboard().is_some_and(|on| on.contains(more))
    });
    assert!(on_it, "Tab never came to the button");
    window.key(Key::Named(Named::Enter), None);
    window.rests();
    assert!(window.app.menu);
    window.key(Key::Named(Named::ArrowDown), None);
    let row = window.keyboard().expect("a row has the keyboard");
    assert!(!row.contains(more), "{row:?}");
    assert_eq!(window.typed(), "a");
}

/// A row chosen by Enter had the keyboard; and the button closes its menu, too.
#[test]
fn what_is_typed_after_the_menu_was_gone_about_by_keys_is_in_the_text() {
    use cosmic::iced::advanced::widget::operation::focusable::unfocus;

    let mut window = Window::new("menu-back");
    window.app.menu_set(true);
    window.rests();
    window.done(task::widget(unfocus()));
    window.send(Message::FromMenu(Box::new(Message::Nop)));
    window.rests();
    assert!(!window.app.menu);
    window.types("b");
    assert_eq!(window.typed(), "ab", "drawn in the window");

    let open = |window: &mut Window| {
        window.app.popup = Some(popup::Popup { id: window::Id::unique(), kind: popup::Kind::Main });
        window.done(task::widget(unfocus()));
    };
    open(&mut window);
    window.send(Message::FromMenu(Box::new(Message::Nop)));
    window.types("c");
    assert_eq!(window.typed(), "abc", "a popup");

    window.app.material = Some(popup::Material { opacity: 0.8, tone: 0.0 }.glass());
    open(&mut window);
    window.send(Message::MenuToggle);
    assert!(window.app.popup.is_none());
    window.types("d");
    assert_eq!(window.typed(), "abcd", "closed by its button");
}

/// A click on what is no button, and one that only moves the window.
#[test]
fn what_is_typed_after_a_press_on_the_title_or_the_foot_is_in_the_text() {
    let mut window = Window::new("title");
    window.press("note.txt");
    window.types("b");
    assert_eq!(window.typed(), "ab", "the title");
    window.press("UTF-8");
    window.types("c");
    assert_eq!(window.typed(), "abc", "the foot");
    let at = window.place("note.txt");
    window.event(Event::Mouse(mouse::Event::CursorMoved { position: at }), at);
    window.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), at);
    // The compositor has the pointer from here on, and no release comes.
    let away = Point::new(at.x + 60.0, at.y);
    window.event(Event::Mouse(mouse::Event::CursorMoved { position: away }), away);
    window.types("d");
    assert_eq!(window.typed(), "abcd", "the window moved");
}

/// The window that opens files is cancelled.
#[test]
fn what_is_typed_after_no_file_was_chosen_is_in_the_text() {
    let mut window = Window::new("open");
    window.press_sign(sym::SIDEBAR_LEFT);
    window.app.dialog_open = true;
    window.send(Message::OpenResult(Vec::new()));
    window.types("b");
    assert_eq!(window.typed(), "ab");
}

/// The other tab's text has the keyboard, also when the search had it.
#[test]
fn a_tab_that_comes_to_the_front_has_the_keyboard_in_its_text() {
    let mut window = Window::new("tabs");
    window.send(Message::NewTab);
    window.rests();
    window.press_sign(sym::MAGNIFYINGGLASS);
    window.types("x");
    window.press("note.txt");
    window.types("b");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("x", "ab"));
}

/// The keyboard goes back to the search it was in, and not to the text under it.
#[test]
fn a_search_keeps_the_keyboard_through_the_buttons_of_the_bar() {
    let mut window = Window::new("search");
    window.press_sign(sym::MAGNIFYINGGLASS);
    window.types("x");
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    window.types("y");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("xy", "a"));
    window.press_sign(sym::SIDEBAR_LEFT);
    window.types("z");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("xyz", "a"));
    window.press("Aa");
    window.types("w");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("xyzw", "a"));
    // With the bar still open, and the keyboard in the text again.
    window.click(TEXT);
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    window.types("b");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("xyzw", "ab"));
    // Where to go to a line keeps it too.
    window.send(Message::Find(find::Message::OpenGoToLine));
    window.rests();
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    window.types("1");
    assert_eq!(window.typed(), "ab");
}

/// The right button puts the keyboard in a field, and what is pasted there is not for the document.
#[test]
fn a_field_keeps_the_keyboard_that_the_right_button_gave_it() {
    for replace in [false, true] {
        let mut window = Window::new(if replace { "right-replace" } else { "right-search" });
        window.send(Message::Find(find::Message::OpenReplace));
        window.rests();
        if replace {
            window.key(Key::Named(Named::Tab), None);
        }
        let field = window.keyboard().expect("the field");
        window.click(TEXT);
        assert_ne!(window.keyboard(), Some(field));
        window.right_click(field.center());
        assert_eq!(window.keyboard(), Some(field), "replace: {replace}");
        window.types("x");
        assert_eq!(window.typed(), "a", "replace: {replace}");
    }
}

/// Tab goes to a field without a word of it, and a button of the bar gives the keyboard back there.
#[test]
fn a_field_that_tab_went_to_gets_the_keyboard_back() {
    let mut window = Window::new("tab-field");
    window.send(Message::Find(find::Message::OpenFind));
    window.rests();
    let field = window.keyboard().expect("the field");
    window.click(TEXT);
    let to = (0..40).find(|_| {
        window.tab();
        window.event(
            Event::Keyboard(Keys::KeyReleased {
                key: Key::Named(Named::Tab),
                modified_key: Key::Named(Named::Tab),
                physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                location: Location::Standard,
                modifiers: Modifiers::empty(),
            }),
            TEXT,
        );
        window.keyboard() == Some(field)
    });
    assert!(to.is_some(), "Tab never got there");
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    assert_eq!(window.keyboard(), Some(field));
    window.types("x");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("x", "a"));
}

/// The window that saves under another name is cancelled, with the keyboard in the search.
#[test]
fn a_search_keeps_the_keyboard_when_no_name_was_given() {
    let mut window = Window::new("no-name");
    window.press_sign(sym::MAGNIFYINGGLASS);
    let field = window.keyboard().expect("the field");
    window.app.dialog_open = true;
    let id = window.app.doc().draft_id.clone();
    window.send(Message::SaveAsResult(id, None));
    assert_eq!(window.keyboard(), Some(field));
    window.types("x");
    assert_eq!((window.app.find.query(), window.typed().as_str()), ("x", "a"));
}

/// A selection made in a field, let go outside of it, is of that field.
#[test]
fn a_field_keeps_the_keyboard_when_a_drag_in_it_ends_outside() {
    let mut window = Window::new("drag");
    for (opens, typed) in [(find::Message::OpenFind, ["x", "y"]), (find::Message::OpenGoToLine, ["1", "2"])] {
        window.click(TEXT);
        window.send(Message::Find(opens));
        window.rests();
        typed.iter().for_each(|letter| window.types(letter));
        let field = window.keyboard().expect("the field");
        assert!(!field.contains(TEXT));
        // From the text to the field, which takes the keyboard, and out at its other end.
        window.click(TEXT);
        std::thread::sleep(Duration::from_millis(520));
        window.down(Point::new(field.x + field.width - 4.0, field.center_y()));
        window.up(Point::new(field.x + 1.0, field.y + field.height + 200.0));
        window.rests();
        assert_eq!(window.keyboard(), Some(field), "{typed:?}");
        // It goes over what was selected.
        window.types("7");
        assert_eq!(window.typed(), "a");
    }
    // The one of the line hides the search, which has what was typed in it.
    assert_eq!(window.app.find.query(), "7");
}

/// The field of the recent files, which its button opens. There is no other in the
/// editor: the sidebar has none.
#[test]
fn the_field_of_the_recent_files_keeps_the_keyboard() {
    let mut window = Window::new("recent");
    window.press_sign(sym::FOLDER);
    assert!(window.app.recent.is_open());
    let field = window.keyboard().expect("the field");
    assert!(!field.contains(TEXT));
    window.types("x");
    window.click(field.center());
    assert_eq!(window.keyboard(), Some(field));
    window.types("y");
    assert_eq!(window.typed(), "a");
    // A press beside it closes it, and the text has the keyboard.
    window.click(TEXT);
    assert!(!window.app.recent.is_open());
    window.types("b");
    assert_eq!(window.typed(), "ab");
}

#[test]
fn what_is_selected_in_the_text_stays_when_the_button_comes_up() {
    let mut window = Window::new("select");
    let text = window.keyboard().expect("the text");
    // In its first line, and past the end of it.
    let line = |x: f32| Point::new(text.x + x, text.y + 14.0);
    std::thread::sleep(Duration::from_millis(520));
    window.down(line(100.0));
    window.up(line(100.0));
    window.down(line(100.0));
    let word = window.selection();
    assert_ne!(word, Selection::None);
    window.up(line(100.0));
    window.rests();
    assert_eq!((window.selection(), window.keyboard()), (word, Some(text)));
    window.types("z");
    assert_eq!(window.app.doc().text().trim_end(), "z", "over the word");

    // Dragged from the end to the start, and let go over the bar.
    std::thread::sleep(Duration::from_millis(520));
    window.down(TEXT);
    let over = Point::new(text.x + 1.0, 10.0);
    window.event(Event::Mouse(mouse::Event::CursorMoved { position: line(1.0) }), line(1.0));
    window.event(Event::Mouse(mouse::Event::CursorMoved { position: over }), over);
    let all = window.selection();
    assert_ne!(all, Selection::None);
    window.up(over);
    window.rests();
    assert_eq!((window.selection(), window.keyboard()), (all, Some(text)));
    window.types("w");
    assert_eq!(window.app.doc().text().trim_end(), "w");
}

/// Who goes about by the keyboard finds it as without the mouse.
#[test]
fn a_press_changes_nothing_of_what_the_keyboard_does() {
    let mut window = Window::new("tab");
    let text = window.keyboard();
    window.tab();
    let next = window.keyboard();
    assert!(next.is_some() && next != text);
    // What it presses by Enter keeps it.
    window.send(Message::Save);
    assert_eq!(window.keyboard(), next);
    // After a press on the bar, Tab goes on from the text as before.
    window.press_sign(sym::SQUARE_AND_ARROW_DOWN);
    assert_eq!(window.keyboard(), text);
    window.tab();
    assert_eq!(window.keyboard(), next);

    // In the search, Tab goes from a field to the other, also after a button of it.
    let tab = || Key::Named(Named::Tab);
    window.click(TEXT);
    window.send(Message::Find(find::Message::OpenReplace));
    window.rests();
    let search = window.keyboard();
    window.key(tab(), None);
    let replace = window.keyboard();
    assert!(replace.is_some() && replace != search);
    window.press("Aa");
    assert_eq!(window.keyboard(), replace);
    window.key(tab(), None);
    assert_eq!(window.keyboard(), search);
    assert_eq!(window.typed(), "a");
}

/// What the window says to who reads it and not its pixels (the feature `a11y`).
#[cfg(feature = "a11y")]
mod told {
    use cosmic::iced_accessibility::accesskit::{Action as Asked, Node, NodeId, Role, Toggled, TreeUpdate};
    use cosmic::iced_accessibility::{COMPLETE, described};

    use super::*;

    const ROOT: NodeId = NodeId(9_000_000_000);

    fn read(ui: &mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>, renderer: &cosmic::Renderer) -> TreeUpdate {
        let (tree, focus) = ui.a11y_described(renderer, mouse::Cursor::Unavailable).expect("nothing over it");
        described(ROOT, "Editor", (f64::from(SIZE.width), f64::from(SIZE.height)), tree, focus.as_ref()).expect("a tree")
    }

    fn words(update: &TreeUpdate, id: NodeId) -> Vec<String> {
        let node = &update.nodes.iter().find(|(i, _)| *i == id).expect("a node").1;
        let own = [node.label(), node.value()].into_iter().flatten().filter(|w| !w.trim().is_empty()).map(String::from);
        own.chain(node.children().iter().flat_map(|c| words(update, *c))).collect()
    }

    fn all<'u>(update: &'u TreeUpdate, name: &str) -> Vec<&'u Node> {
        let used = update.nodes.iter().filter(|(_, n)| n.supports_action(Asked::Click));
        let is_it = |id: NodeId, n: &Node| n.label().map_or_else(|| words(update, id).iter().any(|w| w == name), |own| own == name);
        used.filter(|(id, n)| is_it(*id, n)).map(|(_, n)| n).collect()
    }

    /// All of it is told, what is used has a name, and `names` are there;
    /// nothing of the text is.
    fn holds(update: &TreeUpdate, names: &[&str], what: &str) {
        for (id, n) in &update.nodes {
            let mute = n.supports_action(Asked::Click) && words(update, *id).is_empty();
            assert!(!mute, "{what}: with no name: {n:#?}");
            let field = matches!(n.role(), Role::TextInput | Role::PasswordInput);
            assert!(!field || n.label().or(n.placeholder()).is_some(), "{what}: a field with no name: {n:#?}");
        }
        for name in names {
            assert!(!all(update, name).is_empty(), "{what}: no {name}");
        }
        assert_eq!(update.nodes[0].1.author_id(), Some(COMPLETE), "{what}: something in it is silent");
        assert!(!format!("{update:?}").contains(WRITTEN), "{what}: what is written in it is told");
    }

    fn window_of(window: &mut Window) -> TreeUpdate {
        window.with(|ui, renderer| read(ui, renderer))
    }

    fn of(window: &mut Window, which: impl Fn(&App) -> cosmic::Element<'_, Message>) -> TreeUpdate {
        let mut ui = UserInterface::build(which(&window.app), SIZE, Cache::default(), &mut window.renderer);
        read(&mut ui, &window.renderer)
    }

    #[test]
    fn all_of_the_window_is_told_and_by_name_but_what_is_written() {
        let mut window = Window::new("told");
        let update = window_of(&mut window);
        holds(&update, &["Sidebar", "New Tab", "Open", "Save", "Find", "More"], "the window");
        let texts: Vec<_> = update.nodes.iter().filter(|(_, n)| n.role() == Role::MultilineTextInput).collect();
        assert_eq!(texts.len(), 1);
        assert_eq!(update.focus, texts[0].0, "the text has the keyboard");
        assert!(update.nodes.iter().any(|(_, n)| n.value().is_some_and(|v| v.starts_with("Ln 1, Col "))), "the caret's place");

        window.send(Message::Sidebar(sidebar::Message::Toggle));
        window.rests();
        let update = window_of(&mut window);
        holds(&update, &["note.txt", "inside"], "the sidebar");
        assert_eq!(all(&update, "note.txt").iter().filter_map(|n| n.is_selected()).collect::<Vec<_>>(), [true], "the file shown");

        window.send(Message::NewTab);
        window.rests();
        let title = window.app.doc().title.clone();
        let update = window_of(&mut window);
        holds(&update, &[&title], "two tabs");
        let shown: Vec<_> = all(&update, &title).iter().filter_map(|n| n.is_selected()).collect();
        assert_eq!(shown, [true], "the new one is the one shown");
    }

    #[test]
    fn what_opens_over_the_text_is_told_and_by_name() {
        let mut window = Window::new("told-open");
        window.send(Message::Find(find::Message::OpenReplace));
        window.rests();
        let update = window_of(&mut window);
        holds(&update, &["Match Case", "Regular Expression", "Previous", "Next", "Replace", "All", "Done"], "the search");
        let was = window.app.config.find_case_sensitive;
        assert_eq!(all(&update, "Match Case")[0].toggled(), Some(Toggled::from(was)));
        window.send(Message::Find(find::Message::ToggleCaseSensitive));
        let update = window_of(&mut window);
        assert_eq!(all(&update, "Match Case")[0].toggled(), Some(Toggled::from(!was)));
        window.send(Message::Find(find::Message::Close));
        window.rests();

        window.send(Message::MenuToggle);
        window.rests();
        assert!(window.app.menu);
        let update = window_of(&mut window);
        holds(&update, &["Zoom Out", "Zoom In", "New Tab", "Wrap Text", "Show Line Numbers", "Close the menu"], "the menu");
        assert_eq!(all(&update, "Wrap Text")[0].toggled(), Some(Toggled::from(window.app.config.word_wrap)));
        assert!(all(&update, "New Tab")[0].toggled().is_none());
        window.send(Message::MenuClose);
        window.rests();

        window.send(Message::Recent(recent::Message::Toggle));
        window.rests();
        let update = window_of(&mut window);
        holds(&update, &["Browse Files…"], "the recent ones");
        window.send(Message::Recent(recent::Message::Close));

        window.send(Message::TabClose(0));
        window.rests();
        let update = of(&mut window, |app| Application::dialog(app).expect("it asks"));
        holds(&update, &["Cancel", "Discard", "Save"], "what is not saved");
    }

    #[test]
    fn the_menus_of_their_own_are_told_and_by_name() {
        let mut window = Window::new("told-popup");
        window.app.material = popup::material_of(lume_ui::palette::Palette::current().with_popup_material(Some(0.5))).map(popup::Material::glass);
        for (kind, names) in [
            (popup::Kind::Main, &["Zoom Out", "Zoom In", "New Tab", "Save As…", "Wrap Text"][..]),
            (popup::Kind::Context { has_selection: true }, &["Cut", "Copy", "Paste", "Select All"][..]),
        ] {
            let id = window::Id::unique();
            window.app.popup = Some(popup::Popup { id, kind });
            let update = of(&mut window, |app| app.view_window(id));
            holds(&update, names, &format!("{kind:?}"));
        }
    }
}
