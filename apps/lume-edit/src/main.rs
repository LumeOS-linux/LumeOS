// SPDX-License-Identifier: GPL-3.0-only
//! lume-edit: the lume text editor.
//!
//! The backend is the COSMIC Text Editor's, used as a library (fork
//! third_party/cosmic-edit, branch lume-lib): the buffer and its editor
//! (cosmic-text), syntax highlighting (syntect), load and save, the text box
//! widget. Everything around it is ours, in the lume look: a header bar with
//! the file's name and folder, tabs, an opaque text pane.
//!
//! Defaults and keys follow the GNOME Text Editor it replaces: word wrap on,
//! no line numbers, tabs 8 wide, the system monospace font; Ctrl+T new tab,
//! Ctrl+O open, Ctrl+S save, Ctrl+Shift+S save as, Ctrl+W close tab,
//! Ctrl+Q quit, Ctrl+Tab / Ctrl+Shift+Tab and Alt+1…9 switch tabs,
//! Ctrl+plus / Ctrl+minus / Ctrl+0 zoom; Ctrl+Shift+T reopens the last
//! closed file, Alt+W toggles wrapping. Lines (lines.rs): Ctrl+D delete,
//! Ctrl+Alt+D copy down, Alt+Up/Down move, Ctrl+L select. In the text box
//! (the cosmic-edit fork): Tab inserts a real tab, Insert toggles overwrite,
//! Ctrl+Shift+Backspace/Delete delete to the line's start/end, Ctrl+Up/Down
//! go to the previous line's start / the next line's end. The final newline
//! is implicit: never shown, always saved.
//!
//!   lume-edit [FILE...]

mod context;
mod dbus;
mod close;
mod doc;
mod menu;
mod popup;
mod portal;
mod recent;
mod find;
mod lines;
mod session;
mod view;
mod watch;

use std::any::TypeId;
use std::hash::Hash;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cosmic_config;
use cosmic::iced::advanced::graphics::text::font_system;
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::{self, Alignment, Event, Length, Limits, Subscription, clipboard, event, window};
use cosmic::widget;
use cosmic::{Application, ApplicationExt, Element, action, executor};
use cosmic_edit::text_box::text_box;
use cosmic_edit::{AppTheme, Config};
use cosmic_text::{Cursor, Edit, Selection};

use crate::doc::Doc;

/// Zoom steps, each one font_size_zoom_step (1 px) on the configured size.
const ZOOM_MIN: i8 = -8;
const ZOOM_MAX: i8 = 24;

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let paths = parse_args();
    if dbus::start_or_forward(&paths) {
        return Ok(());
    }
    cosmic_edit::init();
    cosmic_edit::localize::localize();
    if let Some(family) = system_monospace() {
        font_system().write().unwrap().raw().db_mut().set_monospace_family(&family);
    }
    let settings = Settings::default()
        .size_limits(Limits::NONE.min_width(360.0).min_height(180.0))
        .size(cosmic::iced::Size::new(900.0, 700.0))
        .exit_on_close(false);
    let settings = lume_ui::settings(settings);
    cosmic::app::run::<App>(settings, Flags { paths })
}

fn parse_args() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for arg in std::env::args().skip(1) {
        let path = match url::Url::parse(&arg) {
            Ok(url) if url.scheme() == "file" => url.to_file_path().ok(),
            Ok(_) => None,
            Err(_) => Some(PathBuf::from(&arg)),
        };
        match path.map(std::path::absolute) {
            Some(Ok(path)) => paths.push(path),
            _ => log::warn!("ignored argument {arg:?}"),
        }
    }
    paths
}

/// The family fontconfig gives "monospace" (GNOME's "Monospace 11"), asked
/// once at startup.
fn system_monospace() -> Option<String> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", "monospace"]).output().ok()?;
    let family = String::from_utf8(out.stdout).ok()?;
    let family = family.trim();
    (out.status.success() && !family.is_empty()).then(|| family.to_string())
}

/// The COSMIC editor's config with the GNOME Text Editor's defaults.
fn editor_config(dark: bool) -> Config {
    let mut config = Config::default();
    config.app_theme = if dark { AppTheme::Dark } else { AppTheme::Light };
    config.word_wrap = true;
    config.line_numbers = false;
    config.highlight_current_line = false;
    config.tab_width = 8;
    // "Monospace 11": 11 pt is 14.67 px.
    config.font_size = 15;
    // GNOME's line-height 1.2 over its font: 24 px lines at 15 px.
    config.line_height_mul_100 = 160;
    config
}

pub struct Flags {
    paths: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum Message {
    Key(Modifiers, Key),
    /// Ctrl+Shift+T: the last closed file again.
    ReopenTab,
    /// The window took the keyboard for the first time: the text gets it.
    FirstFocus,
    /// The text box changed the buffer (typing, undo, paste…).
    Changed,
    NewTab,
    TabActivate(usize),
    TabClose(usize),
    OpenDialog,
    OpenResult(Vec<PathBuf>),
    Save,
    SaveAsDialog,
    SaveAsResult(usize, Option<PathBuf>),
    Copy,
    Cut,
    Paste,
    PasteValue(String),
    Undo,
    Redo,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Selecting with the pointer past the top or bottom edge.
    AutoScroll(Option<f32>),
    Scroll(f32),
    Find(find::Message),
    /// The text box's right-click menu opened or closed.
    ContextMenu(bool),
    /// Where the right button was pressed on the text (the right-click menu
    /// of the material opens there).
    ContextAt(iced::Point),
    /// The compositor closed a popup menu (a press elsewhere).
    PopupDone(window::Id),
    /// A window's new width (the main one's places the ⋯ menu's popup).
    WindowWidth(window::Id, f32),
    /// The popups' material (F70): its card at the theme's polarity and
    /// Popup transparency (`popup::material_of`), None while off.
    Material(Option<popup::Material>),
    ContextAction(context::Edit),
    Surface(cosmic::surface::Action<Message>),
    Quit,
    Close(close::Msg),
    Watch(watch::Msg),
    Drag,
    /// The window's traffic lights (`lume_ui::lights`): the pointer over
    /// them, the window's focus, a light pressed.
    Lights(lume_ui::lights::Event),
    /// The `⌄` at the header's right end: the compositor's window menu.
    WindowMenu,
    /// A double-click on the header: maximized ↔ not.
    ToggleMaximize,
    MenuToggle,
    MenuClose,
    /// A menu item: closes the menu, then does the item's message.
    FromMenu(Box<Message>),
    /// A view option of the menu (the menu stays open).
    Toggle(menu::Toggle),
    /// An animation frame (only while something animates).
    Frame,
    /// A frame after a restored tab was first drawn: its cursor goes in.
    ApplyCursor,
    Nop,
    Dbus(dbus::Event),
    Recent(recent::Message),
    Session(session::Msg),
}

pub struct App {
    core: Core,
    config: Config,
    /// Where the menu's view options are kept.
    config_handler: Option<cosmic_config::Config>,
    menu: bool,
    menu_anim: Option<lume_ui::Anim>,
    /// A menu on a popup of the popups' material (`popup.rs`), while open.
    popup: Option<popup::Popup>,
    /// The popups' material: its card while it is on (Settings and
    /// lume-comp), at the theme's polarity, None otherwise. An open popup
    /// menu draws with it as it is now (`App::popup_view`).
    material: Option<lume_ui::palette::PopupGlass>,
    /// Where the right button was last pressed on the text.
    context_at: Option<iced::Point>,
    /// The main window's width.
    window_width: f32,
    /// A tab switch's motion: the chip, the names, the text's entrance.
    tab_motion: lume_ui::TabMotion,
    docs: Vec<Doc>,
    active: usize,
    zoom: i8,
    text_box_id: widget::Id,
    context_open: bool,
    edit_binds: std::collections::HashMap<cosmic::widget::menu::KeyBind, context::Edit>,
    dialog_open: bool,
    /// Files of closed tabs, the last one on top (Ctrl+Shift+T).
    closed: Vec<PathBuf>,
    /// The text box asked for the keyboard before the window was up (init):
    /// asked again when the window first takes focus.
    focus_pending: bool,
    recent: recent::State,
    /// The auto-scroll speed and a counter that restarts its timer.
    auto_scroll: Option<(f32, u32)>,
    find: find::Find,
    close: close::State,
    watcher: watch::Watcher,
    session: session::State,
    /// The traffic lights' state: the window's focus, the pointer on them.
    lights: lume_ui::lights::State,
}

impl App {
    fn doc(&self) -> &Doc {
        &self.docs[self.active]
    }

    fn doc_mut(&mut self) -> &mut Doc {
        &mut self.docs[self.active]
    }

    fn new_doc(&self) -> Doc {
        let mut doc = Doc::new(&self.config);
        doc.tab.set_zoom_adj(self.zoom);
        doc
    }

    /// Opens `path` in a tab: the one that has it already, else the current
    /// tab if it is untitled and untouched, else a new tab.
    fn open_path(&mut self, path: PathBuf) -> Task<Message> {
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let record = recent::record(canonical.clone());
        if let Some(i) = self.docs.iter().position(|d| d.path() == Some(canonical.as_path())) {
            return Task::batch([self.activate(i), record]);
        }
        let mut doc = Doc::open(&self.config, path);
        doc.tab.set_zoom_adj(self.zoom);
        if self.docs.get(self.active).is_some_and(Doc::pristine) {
            self.docs[self.active] = doc;
        } else {
            self.docs.push(doc);
            self.active = self.docs.len() - 1;
        }
        self.watcher.sync(&self.docs);
        Task::batch([self.after_switch(), record, self.save_session()])
    }

    fn save_session(&mut self) -> Task<Message> {
        self.session.save_async(&self.docs, self.active, self.zoom)
    }

    fn activate(&mut self, index: usize) -> Task<Message> {
        if index >= self.docs.len() {
            return Task::none();
        }
        let switched = self.active != index;
        self.active = index;
        let switch = self.after_switch();
        if switched { Task::batch([switch, self.save_session()]) } else { switch }
    }

    /// After the current tab changed: redraw it, retitle, give it the keyboard.
    fn after_switch(&mut self) -> Task<Message> {
        self.context_open = false;
        self.recent.close();
        self.doc().tab.editor.lock().unwrap().set_redraw(true);
        self.find.on_buffer_changed(&self.docs[self.active].tab, &self.config);
        Task::batch([self.update_title(), widget::text_input::focus(self.text_box_id.clone())])
    }

    fn update_title(&mut self) -> Task<Message> {
        let doc = self.doc();
        let title = if doc.dirty { format!("\u{2022} {}", doc.title) } else { doc.title.clone() };
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    /// The active tab's buffer changed: refresh its labels (and the window
    /// title only when the dot appears or goes).
    fn changed(&mut self) -> Task<Message> {
        let was = self.doc().dirty;
        self.doc_mut().refresh();
        self.find.on_buffer_changed(&self.docs[self.active].tab, &self.config);
        let now = self.doc().dirty;
        let title = if now != was { self.update_title() } else { Task::none() };
        let session = if now {
            self.session.schedule_draft()
        } else if was {
            self.save_session()
        } else {
            Task::none()
        };
        Task::batch([title, session])
    }

    /// Moves the current tab one place left (-1) or right (1).
    fn move_tab(&mut self, by: isize) -> Task<Message> {
        let Some(to) = self.active.checked_add_signed(by).filter(|&to| to < self.docs.len()) else {
            return Task::none();
        };
        self.docs.swap(self.active, to);
        self.active = to;
        // The tab moved with its text: no switch to animate.
        self.tab_motion.snap(to, self.docs.len(), Instant::now());
        Task::none()
    }

    fn close_tab(&mut self, index: usize) -> Task<Message> {
        if self.close.request_tab(&self.docs, index) {
            return self.activate(index);
        }
        self.force_close_tab(index)
    }

    fn force_close_tab(&mut self, index: usize) -> Task<Message> {
        if index >= self.docs.len() {
            return Task::none();
        }
        // The last tab closes the window, as in the GNOME Text Editor.
        if self.docs.len() == 1 {
            // Drop the closed tab before persisting so it and its draft do not return on relaunch.
            self.docs[0] = self.new_doc();
            self.active = 0;
            self.session.save_sync(&self.docs, self.active, self.zoom);
            return iced::exit();
        }
        if let Some(path) = self.docs[index].path() {
            self.closed.retain(|p| p != path);
            self.closed.push(path.to_path_buf());
        }
        self.docs.remove(index);
        if self.active > index || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.watcher.sync(&self.docs);
        Task::batch([self.after_switch(), self.save_session()])
    }

    fn save(&mut self) -> Task<Message> {
        let Some(path) = self.doc().path().map(PathBuf::from) else {
            return self.update(Message::SaveAsDialog);
        };
        let was = self.doc().dirty;
        let ok = self.doc_mut().save();
        let mut tasks = vec![self.changed(), recent::record(path)];
        if ok && !was {
            tasks.push(self.save_session());
        }
        Task::batch(tasks)
    }

    fn open_save_as(&mut self, index: usize) -> Option<Task<Message>> {
        if self.dialog_open {
            return None;
        }
        let doc = self.docs.get(index)?;
        let filename = doc.path().map(|_| doc.title.clone()).unwrap_or_else(|| "Untitled.txt".to_string());
        let dir = doc.path().and_then(|p| p.parent()).map(PathBuf::from);
        self.dialog_open = true;
        Some(portal::save_file(dir, filename, move |path| Message::SaveAsResult(index, path)))
    }

    fn finish_close(&mut self, outcome: close::Outcome) -> Task<Message> {
        match outcome {
            close::Outcome::None => Task::none(),
            close::Outcome::Focus => widget::text_input::focus(self.text_box_id.clone()),
            close::Outcome::CloseTab(index) => self.force_close_tab(index),
            close::Outcome::SaveAs(index) => {
                let switch = if index != self.active { self.activate(index) } else { Task::none() };
                match self.open_save_as(index) {
                    Some(task) => Task::batch([switch, task]),
                    None => {
                        self.close.abort_pending();
                        Task::none()
                    }
                }
            }
            close::Outcome::UpdateTitle => self.update_title(),
            close::Outcome::Exit => {
                self.session.save_sync(&self.docs, self.active, self.zoom);
                iced::exit()
            }
        }
    }

    fn set_zoom(&mut self, zoom: i8) -> Task<Message> {
        let clamped = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        if clamped == self.zoom {
            return Task::none();
        }
        self.zoom = clamped;
        for doc in &mut self.docs {
            doc.tab.set_zoom_adj(self.zoom);
        }
        self.save_session()
    }

    /// Re-applies the config (wrap, tab width, syntax theme) to every tab.
    fn apply_config(&mut self) {
        for doc in &mut self.docs {
            doc.tab.set_config(&self.config);
            doc.tab.editor.lock().unwrap().set_redraw(true);
        }
    }

    fn on_key(&mut self, mods: Modifiers, key: Key) -> Task<Message> {
        if self.close.is_open() || self.dialog_open {
            return Task::none();
        }
        let ctrl = mods.control();
        let shift = mods.shift();
        match &key {
            Key::Named(Named::Tab) if ctrl => {
                let n = self.docs.len();
                let next = if shift { (self.active + n - 1) % n } else { (self.active + 1) % n };
                self.activate(next)
            }
            // Shift moves the tab, as in the GNOME Text Editor.
            Key::Named(Named::PageUp) if ctrl && shift => self.move_tab(-1),
            Key::Named(Named::PageDown) if ctrl && shift => self.move_tab(1),
            Key::Named(Named::PageUp) if ctrl => self.activate(self.active.saturating_sub(1)),
            Key::Named(Named::PageDown) if ctrl => self.activate(self.active + 1),
            Key::Named(Named::ArrowUp | Named::ArrowDown) if mods.alt() && !ctrl => {
                let up = key == Key::Named(Named::ArrowUp);
                if lines::move_lines(&self.doc().tab, up) { self.changed() } else { Task::none() }
            }
            Key::Character(c) if mods.alt() && !ctrl => match c.parse::<usize>() {
                Ok(n @ 1..=9) => self.activate(n - 1),
                _ if c.eq_ignore_ascii_case("w") => self.update(Message::Toggle(menu::Toggle::WordWrap)),
                _ => Task::none(),
            },
            Key::Character(c) if ctrl && mods.alt() => match c.to_lowercase().as_str() {
                "d" if !shift => {
                    lines::duplicate(&self.doc().tab);
                    self.changed()
                }
                _ => Task::none(),
            },
            Key::Character(c) if ctrl && !shift && matches!(c.to_lowercase().as_str(), "d" | "l") => {
                if c.eq_ignore_ascii_case("d") {
                    lines::delete(&self.doc().tab);
                    self.changed()
                } else {
                    lines::select_line(&self.doc().tab);
                    Task::none()
                }
            }
            Key::Character(c) if ctrl => {
                let message = match (c.to_lowercase().as_str(), shift) {
                    ("t", false) => Message::NewTab,
                    ("t", true) => Message::ReopenTab,
                    ("o", false) => Message::OpenDialog,
                    ("s", false) => Message::Save,
                    ("s", true) => Message::SaveAsDialog,
                    ("w", false) => Message::TabClose(self.active),
                    ("q", false) => Message::Quit,
                    ("c", false) => Message::Copy,
                    ("x", false) => Message::Cut,
                    ("v", false) => Message::Paste,
                    ("z", false) => Message::Undo,
                    ("z", true) | ("y", false) => Message::Redo,
                    ("a", false) => Message::SelectAll,
                    ("f", false) => Message::Find(find::Message::OpenFind),
                    ("h", false) => Message::Find(find::Message::OpenReplace),
                    ("i", false) => Message::Find(find::Message::OpenGoToLine),
                    ("g", false) => Message::Find(find::Message::Next),
                    ("g", true) => Message::Find(find::Message::Previous),
                    ("+" | "=", _) => Message::ZoomIn,
                    ("-" | "_", _) => Message::ZoomOut,
                    ("0", false) => Message::ZoomReset,
                    _ => return Task::none(),
                };
                self.update(message)
            }
            _ => Task::none(),
        }
    }

    fn header(&self) -> Element<'_, Message> {
        let doc = self.doc();
        let start = widget::row::with_capacity(2)
            .push(lume_ui::header_button(
                widget::icon::from_name("document-open-symbolic").handle(),
                self.recent.is_open(),
                Message::Recent(recent::Message::Toggle),
            ))
            .push(lume_ui::header_button(widget::icon::from_name("tab-new-symbolic").handle(), false, Message::NewTab))
            .spacing(2)
            .align_y(Alignment::Center);
        let mut title = widget::column::with_capacity(2)
            .push(widget::text::heading(doc.label.as_str()).wrapping(iced::widget::text::Wrapping::None))
            .align_x(Alignment::Center);
        if !doc.folder.is_empty() {
            title = title.push(
                widget::text::caption(doc.folder.as_str())
                    .wrapping(iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Custom(lume_ui::dim)),
            );
        }
        let center = widget::container(title).center(Length::Fill).clip(true).into();
        let end = widget::row::with_capacity(2)
            .push(lume_ui::header_button(
                widget::icon::from_name("document-save-symbolic").handle(),
                false,
                Message::Save,
            ))
            .push(lume_ui::header_button(
                lume_ui::icons::more(),
                self.menu || self.popup_is(|k| *k == popup::Kind::Main),
                Message::MenuToggle,
            ))
            .spacing(2)
            .align_y(Alignment::Center);
        // The window's frame (the compositor leaves `org.lumeos.*` windows to
        // the app): the lights at the left end, the window menu's `⌄` at the right.
        let dark = cosmic::theme::active().cosmic().is_dark;
        lume_ui::header_bar_framed(
            lume_ui::lights::view(self.lights, dark, Message::Lights),
            start.into(),
            center,
            end.into(),
            lume_ui::lights::window_menu_button(dark, Message::WindowMenu),
            Message::Drag,
            Message::ToggleMaximize,
        )
    }
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Edit";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view), libcosmic's is off.
        core.window.show_headerbar = false;
        let mut config = editor_config(core.system_is_dark());
        let config_handler = menu::config_handler();
        menu::load(config_handler.as_ref(), &mut config);
        let mut app = App {
            core,
            config,
            config_handler,
            menu: false,
            popup: None,
            material: None,
            context_at: None,
            window_width: 0.0,
            tab_motion: lume_ui::TabMotion::new(0, 1, lume_ui::anim::shell_animations()),
            menu_anim: None,
            docs: Vec::new(),
            active: 0,
            zoom: 0,
            text_box_id: widget::Id::unique(),
            context_open: false,
            edit_binds: context::key_binds(),
            dialog_open: false,
            closed: Vec::new(),
            focus_pending: true,
            recent: recent::State::default(),
            auto_scroll: None,
            find: find::Find::new(),
            close: close::State::default(),
            watcher: watch::Watcher::new(),
            session: session::State::default(),
            lights: lume_ui::lights::State::default(),
        };
        if let Some(restored) = session::restore(&app.config, ZOOM_MIN, ZOOM_MAX) {
            app.zoom = restored.zoom;
            app.docs = restored.docs;
            app.active = restored.active;
        }
        if app.docs.is_empty() {
            app.docs.push(app.new_doc());
        }
        let mut tasks = Vec::new();
        for path in flags.paths {
            tasks.push(app.open_path(path));
        }
        tasks.push(app.after_switch());
        (app, Task::batch(tasks))
    }

    fn system_theme_update(&mut self, _keys: &[&'static str], theme: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        let dark = theme.is_dark;
        if matches!(self.config.app_theme, AppTheme::Dark) != dark {
            self.config.app_theme = if dark { AppTheme::Dark } else { AppTheme::Light };
            self.apply_config();
        }
        Task::none()
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.close.view(&self.docs, Message::Close)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        (self.core.main_window_id() == Some(id)).then_some(Message::Quit)
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        Some(Message::Quit)
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.close.is_open() {
            return self.update(Message::Close(close::Msg::Cancel));
        }
        if self.popup.is_some() {
            let close = self.popup_close();
            return Task::batch([close, widget::text_input::focus(self.text_box_id.clone())]);
        }
        if self.menu {
            self.menu_set(false);
            return widget::text_input::focus(self.text_box_id.clone());
        }
        if self.recent.close() || self.find.close() {
            return widget::text_input::focus(self.text_box_id.clone());
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        self.tab_motion.sync(self.active, self.docs.len(), Instant::now());
        task
    }

    fn view(&self) -> Element<'_, Message> {
        let doc = self.doc();
        let now = Instant::now();
        let mut column = widget::column::with_capacity(4).push(self.header());
        if self.docs.len() > 1 {
            let tabs = self
                .docs
                .iter()
                .enumerate()
                .map(|(i, d)| lume_ui::HeaderTab {
                    label: d.label.as_str(),
                    active: i == self.active,
                    glow: self.tab_motion.name(i, now),
                    on_select: Message::TabActivate(i),
                    on_close: Message::TabClose(i),
                })
                .collect();
            column = column.push(
                widget::container(lume_ui::header_tabs(tabs, self.tab_motion.edges(now)))
                    .padding([0, 6, 4, 6])
                    .height(lume_ui::tokens::TAB_H + 4.0),
            );
        }
        let mut text = text_box(&doc.tab.editor, self.config.metrics(doc.tab.zoom_adj()))
            .id(self.text_box_id.clone())
            .padding([8, 12])
            .on_changed(Message::Changed)
            .on_auto_scroll(Message::AutoScroll)
            .has_context_menu(self.context_open)
            .on_context_menu(Message::ContextMenu)
            .hard_tabs();
        if let Some((matches, current)) = self.find.painted() {
            let (others, now) = find::match_colors(cosmic::theme::active().cosmic().is_dark);
            text = text.find_matches(matches, current, others, now);
        }
        if self.config.highlight_current_line {
            text = text.highlight_current_line();
        }
        if self.config.line_numbers {
            text = text.line_numbers();
        }
        // The text pane paints its own opaque fill, as the root does under
        // everything: the syntax themes leave the background to the app.
        // The disk banner (or an empty slot) always comes first, so the text
        // box stays the column's second child and keeps its state; the find
        // capsule floats over the text in a layer of its own (or an empty
        // one), never pushing it down.
        let bar: Element<'_, Message> = if doc.disk_changed {
            watch::banner(Message::Watch(watch::Msg::Reload), Message::Watch(watch::Msg::Ignore))
        } else {
            widget::Space::new().into()
        };
        let find: Element<'_, Message> = match self.find.view(&self.config) {
            Some(bar) => bar.map(Message::Find),
            None => widget::Space::new().into(),
        };
        let has_selection = doc.tab.editor.lock().unwrap().selection() != Selection::None;
        // On the popups' material the right-click menu is the app's own
        // popup (`popup.rs`), opened where the press was; off it, libcosmic's.
        let text = popup::right_press(text, Message::ContextAt);
        let tree = self.material.is_none().then(|| context::tree(&self.edit_binds, has_selection));
        let mut text = widget::context_menu(text, tree)
            .on_close(Message::ContextMenu(false))
            .on_surface_action(Message::Surface);
        if let Some(id) = self.core.main_window_id() {
            text = text.window_id(id);
        }
        // A tab switch brings the new text in from the side it was reached
        // by (only the drawing moves; the text box keeps its state).
        let text = lume_ui::tab_entrance(text, self.tab_motion.content(now), view::content_bg);
        let pane_column = widget::column::with_capacity(2).push(bar).push(text).width(Length::Fill).height(Length::Fill);
        let content = iced::widget::Stack::with_children(vec![pane_column.into(), find])
            .width(Length::Fill)
            .height(Length::Fill);
        let pane = widget::container(content).width(Length::Fill).height(Length::Fill).class(view::fill(view::content_bg));
        let window = widget::container(column.push(pane))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(view::fill(view::window_bg));
        // Always a stack, a popover on top when open: the root never changes
        // kind, so the text box keeps its state (focus) when a popover goes.
        let overlay = if self.menu {
            self.menu_view()
        } else if self.recent.is_open() {
            self.recent.view()
        } else {
            widget::Space::new().into()
        };
        iced::widget::Stack::with_children(vec![window.into(), overlay])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    /// The popup menus of the material (`popup.rs`).
    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        match &self.popup {
            Some(popup) if popup.id == id => self.popup_view(popup),
            _ => widget::Space::new().into(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            event::listen_with(|event, status, window_id| match event {
                Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) if status == event::Status::Ignored => {
                    Some(Message::Key(modifiers, key))
                }
                Event::Window(window::Event::CloseRequested) => {
                    Some(Message::Close(close::Msg::WindowClose(window_id)))
                }
                Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => {
                    Some(Message::Find(find::Message::Modifiers(modifiers)))
                }
                Event::Window(window::Event::Opened { size, .. } | window::Event::Resized(size)) => {
                    Some(Message::WindowWidth(window_id, size.width))
                }
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Popup(
                    event::wayland::PopupEvent::Done,
                    _,
                    id,
                ))) => Some(Message::PopupDone(id)),
                _ => None,
            }),
            watch::subscription().map(Message::Watch),
            lume_ui::theme::subscription().map(|palette| Message::Material(popup::material_of(palette))),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
        ];
        if self.close.is_open() {
            subscriptions.push(close::escape_subscription().map(Message::Close));
        }
        if self.focus_pending {
            struct FirstFocus;
            subscriptions.push(
                event::listen_with(|event, _, _| match event {
                    Event::Window(window::Event::Focused) => Some(Message::FirstFocus),
                    _ => None,
                })
                .with(TypeId::of::<FirstFocus>())
                .map(|(_, m)| m),
            );
        }
        // Frames only while something animates.
        if self.menu_anim.is_some() || self.tab_motion.running(Instant::now()) {
            subscriptions.push(iced::window::frames().map(|_| Message::Frame));
        }
        // One frame, only while the current tab waits for its restored cursor.
        if self.doc().pending_cursor.is_some() {
            struct CursorFrame;
            subscriptions.push(
                iced::window::frames().with(TypeId::of::<CursorFrame>()).map(|_| Message::ApplyCursor),
            );
        }
        subscriptions.push(dbus::subscription().map(Message::Dbus));
        // Only while selecting past an edge: a 10 ms tick, as upstream.
        if let Some((speed, counter)) = self.auto_scroll {
            #[derive(Clone, Copy)]
            struct AutoScroll {
                counter: u32,
                speed: f32,
            }
            impl Hash for AutoScroll {
                fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                    TypeId::of::<Self>().hash(state);
                    self.counter.hash(state);
                }
            }
            subscriptions.push(
                iced::time::every(Duration::from_millis(10))
                    .with(AutoScroll { counter, speed })
                    .map(|(a, _)| Message::Scroll(a.speed)),
            );
        }
        Subscription::batch(subscriptions)
    }
}

impl App {
    /// The app's own update; `update` follows it with the tabs' motion.
    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Key(_, Key::Named(Named::Escape)) if self.popup.is_some() => {
                let close = self.popup_close();
                return Task::batch([close, widget::text_input::focus(self.text_box_id.clone())]);
            }
            Message::Key(mods, key) => return self.on_key(mods, key),
            Message::ReopenTab => {
                while let Some(path) = self.closed.pop() {
                    if path.is_file() && !self.docs.iter().any(|d| d.path() == Some(path.as_path())) {
                        return self.open_path(path);
                    }
                }
            }
            Message::FirstFocus => {
                self.focus_pending = false;
                if !self.find.is_open() && !self.close.is_open() && !self.dialog_open {
                    return widget::text_input::focus(self.text_box_id.clone());
                }
            }
            Message::Changed => return self.changed(),
            Message::NewTab => {
                let doc = self.new_doc();
                self.docs.push(doc);
                self.active = self.docs.len() - 1;
                return Task::batch([self.after_switch(), self.save_session()]);
            }
            Message::TabActivate(i) => return self.activate(i),
            Message::TabClose(i) => return self.close_tab(i),
            Message::OpenDialog => {
                self.recent.close();
                if !self.dialog_open {
                    let dir = self.doc().path().and_then(|p| p.parent()).map(PathBuf::from);
                    self.dialog_open = true;
                    return portal::open_files(dir, Message::OpenResult);
                }
            }
            Message::OpenResult(paths) => {
                self.dialog_open = false;
                if !paths.is_empty() {
                    let tasks: Vec<_> = paths.into_iter().map(|p| self.open_path(p)).collect();
                    return Task::batch(tasks);
                }
            }
            Message::Save => return self.save(),
            Message::SaveAsDialog => return self.open_save_as(self.active).unwrap_or_else(Task::none),
            Message::SaveAsResult(index, path) => {
                self.dialog_open = false;
                let mut recorded = None;
                let saved = if let Some(path) = path
                    && let Some(doc) = self.docs.get_mut(index)
                {
                    let prev = doc.tab.path_opt.replace(path.clone());
                    let ok = doc.save();
                    if ok {
                        recorded = Some(path);
                    } else {
                        doc.tab.path_opt = prev;
                    }
                    doc.refresh();
                    self.watcher.sync(&self.docs);
                    ok
                } else {
                    false
                };
                let record = recorded.map(recent::record).unwrap_or_else(Task::none);
                if self.close.has_pending() {
                    let outcome = self.close.after_save_as(saved);
                    return Task::batch([record, self.finish_close(outcome)]);
                }
                if saved {
                    let title = if index == self.active { self.update_title() } else { Task::none() };
                    return Task::batch([record, title, self.save_session()]);
                }
            }
            Message::Copy => {
                if let Some(text) = self.doc().tab.editor.lock().unwrap().copy_selection() {
                    return clipboard::write(text);
                }
            }
            Message::Cut => {
                let text = {
                    let mut editor = self.doc().tab.editor.lock().unwrap();
                    let text = editor.copy_selection();
                    editor.start_change();
                    editor.delete_selection();
                    editor.finish_change();
                    text
                };
                if let Some(text) = text {
                    return Task::batch([clipboard::write(text), self.changed()]);
                }
            }
            Message::Paste => {
                return clipboard::read().map(|value| match value {
                    Some(value) => action::app(Message::PasteValue(value)),
                    None => action::none(),
                });
            }
            Message::PasteValue(value) => {
                {
                    let mut editor = self.doc().tab.editor.lock().unwrap();
                    editor.start_change();
                    editor.insert_string(&value, None);
                    editor.finish_change();
                }
                return self.changed();
            }
            Message::Undo => {
                self.doc().tab.editor.lock().unwrap().undo();
                return self.changed();
            }
            Message::Redo => {
                self.doc().tab.editor.lock().unwrap().redo();
                return self.changed();
            }
            Message::SelectAll => {
                let mut editor = self.doc().tab.editor.lock().unwrap();
                editor.set_cursor(Cursor::new(0, 0));
                let end = editor.with_buffer(|buffer| {
                    let last = buffer.lines.len().saturating_sub(1);
                    Cursor::new(last, buffer.lines[last].text().len())
                });
                editor.set_selection(Selection::Normal(end));
            }
            Message::ZoomIn => return self.set_zoom(self.zoom.saturating_add(1)),
            Message::ZoomOut => return self.set_zoom(self.zoom.saturating_sub(1)),
            Message::ZoomReset => return self.set_zoom(0),
            Message::AutoScroll(speed) => {
                let counter = self.auto_scroll.map(|(_, c)| c.wrapping_add(1)).unwrap_or_default();
                self.auto_scroll = speed.map(|s| (s, counter));
            }
            Message::Scroll(delta) => {
                let mut editor = self.doc().tab.editor.lock().unwrap();
                editor.with_buffer_mut(|buffer| {
                    let mut scroll = buffer.scroll();
                    scroll.vertical += delta;
                    buffer.set_scroll(scroll);
                });
            }
            Message::Find(msg) => {
                let (task, edited) =
                    self.find.update(msg, &self.docs[self.active].tab, &mut self.config, &self.text_box_id);
                return if edited { Task::batch([task, self.changed()]) } else { task };
            }
            Message::Quit => {
                let outcome = self.close.request_quit();
                return self.finish_close(outcome);
            }
            Message::Close(msg) => {
                let outcome = self.close.update(msg, &mut self.docs, self.core.main_window_id());
                return self.finish_close(outcome);
            }
            Message::Watch(msg) => match msg {
                watch::Msg::Ready(handle) => {
                    self.watcher.attach(handle);
                    self.watcher.sync(&self.docs);
                }
                watch::Msg::Changed(paths) => {
                    let before: Vec<_> = self.docs.iter().map(|d| (d.dirty, d.disk_stamp)).collect();
                    let title = watch::handle_changed(&mut self.docs, self.active, &paths);
                    let reloaded = self
                        .docs
                        .iter()
                        .zip(before)
                        .any(|(d, (was_dirty, stamp))| d.dirty != was_dirty || (!d.dirty && d.disk_stamp != stamp));
                    let mut tasks = Vec::new();
                    if title {
                        tasks.push(self.update_title());
                    }
                    if reloaded {
                        tasks.push(self.save_session());
                    }
                    if !tasks.is_empty() {
                        return Task::batch(tasks);
                    }
                }
                watch::Msg::Reload => {
                    self.doc_mut().reload();
                    return Task::batch([self.changed(), widget::text_input::focus(self.text_box_id.clone())]);
                }
                watch::Msg::Ignore => {
                    self.doc_mut().disk_changed = false;
                    return widget::text_input::focus(self.text_box_id.clone());
                }
            },
            Message::Drag => return self.core.drag(None),
            Message::Lights(event) => match self.lights.update(event) {
                // As the compositor's close and Ctrl+Q: no prompt; the session and the
                // unsaved drafts are saved, then the app exits.
                Some(lume_ui::lights::Light::Close) => return self.update(Message::Quit),
                Some(lume_ui::lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                }
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => lume_ui::lights::window_menu(),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return window::toggle_maximize(id);
                }
            }
            Message::ContextMenu(open) => {
                let at = self.context_at.take();
                if !open {
                    // A press on the text closes a popup menu, as the scrim
                    // of the menu drawn in the window does.
                    self.context_open = false;
                    return self.popup_close();
                }
                // Marked open only where a menu does open (`popup::context_opens`).
                match popup::context_opens(self.material.is_some(), at) {
                    popup::ContextOpens::Popup(at) => {
                        let has_selection = self.doc().tab.editor.lock().unwrap().selection() != Selection::None;
                        let open = self.popup_open(popup::Kind::Context { has_selection }, at);
                        self.context_open = true;
                        return open;
                    }
                    popup::ContextOpens::Cosmic => self.context_open = true,
                    popup::ContextOpens::Nothing => {}
                }
            }
            Message::ContextAt(at) => self.context_at = Some(at),
            Message::ContextAction(edit) => {
                self.context_open = false;
                let close = self.popup_close();
                return Task::batch([close, self.update(edit.message())]);
            }
            Message::PopupDone(id) => self.popup_done(id),
            Message::WindowWidth(id, width) => {
                if self.core.main_window_id() == Some(id) {
                    self.window_width = width;
                }
            }
            Message::Material(material) => {
                // An open popup menu draws with it from its next frame.
                self.material = material.map(popup::Material::glass);
                if material.is_none() {
                    return self.popup_close();
                }
            }
            Message::Surface(action) => return cosmic::task::message(cosmic::Action::Surface(action)),
            Message::MenuToggle => {
                self.recent.close();
                // On the material the ⋯ menu is a popup of its own (`popup.rs`).
                if self.material.is_some() {
                    if self.popup_is(|k| *k == popup::Kind::Main) {
                        return self.popup_close();
                    }
                    return self.popup_open(popup::Kind::Main, iced::Point::ORIGIN);
                }
                self.menu_set(!self.menu);
            }
            Message::MenuClose => {
                self.menu_set(false);
                let close = self.popup_close();
                return Task::batch([close, widget::text_input::focus(self.text_box_id.clone())]);
            }
            Message::FromMenu(message) => {
                self.menu_set(false);
                let close = self.popup_close();
                return Task::batch([close, self.update(*message)]);
            }
            Message::Toggle(toggle) => self.toggle(toggle),
            Message::Frame => self.menu_frame(),
            Message::ApplyCursor => {
                let doc = self.doc_mut();
                if let Some(cursor) = doc.pending_cursor.take() {
                    let mut editor = doc.tab.editor.lock().unwrap();
                    editor.set_cursor(cursor);
                    editor.set_redraw(true);
                }
            }
            Message::Nop => {}
            Message::Dbus(dbus::Event::Open(paths)) => {
                let mut tasks = Vec::new();
                if paths.is_empty() {
                    tasks.push(self.update(Message::NewTab));
                } else {
                    for path in paths {
                        tasks.push(self.open_path(path));
                    }
                }
                if let Some(id) = self.core.main_window_id() {
                    tasks.push(window::minimize(id, false).chain(window::gain_focus(id)));
                }
                return Task::batch(tasks);
            }
            Message::Recent(msg) => match {
                if matches!(msg, recent::Message::Toggle) {
                    self.menu_set(false);
                }
                self.recent.update(msg)
            } {
                recent::Action::None => {}
                recent::Action::Task(task) => return task,
                recent::Action::Close => return widget::text_input::focus(self.text_box_id.clone()),
                recent::Action::Open(path) => return self.open_path(path),
                recent::Action::Browse => return self.update(Message::OpenDialog),
            },
            Message::Session(msg) => return self.session.update(msg, &self.docs, self.active, self.zoom),
        }
        Task::none()
    }
}
