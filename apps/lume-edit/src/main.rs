// SPDX-License-Identifier: GPL-3.0-only
//! lume-edit: the lume text editor.
//!
//! The backend is the COSMIC Text Editor's, used as a library (fork
//! third_party/cosmic-edit, branch lume-lib): the buffer and its editor
//! (cosmic-text), syntax highlighting (syntect), load and save, the text box
//! widget. Everything around it is ours, after macOS Tahoe's TextEdit and
//! Safari (chrome.rs, find.rs, view.rs): a unified toolbar, tabs in a
//! capsule, a find bar that comes down over the text, a footer, all of them
//! and the text one opaque surface.
//!
//! Defaults and keys follow the GNOME Text Editor it replaces: word wrap on,
//! line numbers in code and not in plain text, tabs 8 wide, the system monospace font; Ctrl+T new tab,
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

mod chrome;
mod context;
mod dbus;
mod disk;
mod close;
mod doc;
mod menu;
mod nevoa;
mod popup;
mod portal;
mod recent;
mod find;
#[cfg(test)]
mod keyboard_tests;
mod lines;
mod session;
mod sidebar;
mod view;
mod watch;

use std::any::TypeId;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cosmic_config;
use cosmic::iced::advanced::graphics::text::font_system;
use cosmic::iced::futures::{SinkExt, channel::mpsc::Sender};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::{self, Event, Length, Limits, Subscription, clipboard, event, window};
use cosmic::widget;
use cosmic::{Application, ApplicationExt, Element, action, executor};
use cosmic_edit::tab::Save;
use cosmic_edit::text_box::text_box;
use cosmic_edit::write::{Refusal, refusal};
use cosmic_edit::{AppTheme, Config};
use cosmic_text::{Cursor, Edit, Selection};

use crate::doc::{Doc, Saving};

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
    lume_ui::sidebar::init(<App as Application>::APP_ID);
    let done = cosmic::app::run::<App>(settings, Flags { paths });
    // A thread that waits for a disk keeps the process, and with it the name:
    // the next one is to open a window of its own.
    dbus::stop();
    done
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

/// The chip slides to the tab; the text changes at once, as in Safari.
const TAB_SWITCH: lume_ui::tab_motion::Timing =
    lume_ui::tab_motion::Timing { pill_ms: 160.0, name_ms: 160.0, content_ms: 0.0 };

/// The COSMIC editor's config with the GNOME Text Editor's defaults.
fn editor_config(dark: bool) -> Config {
    let mut config = Config::default();
    config.app_theme = if dark { AppTheme::Dark } else { AppTheme::Light };
    config.word_wrap = true;
    config.syntax_theme_dark = "Lume Dark".into();
    config.syntax_theme_light = "Lume Light".into();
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
    /// A key with Ctrl that a field, or the text, took for itself.
    FieldKey(Modifiers, Key),
    /// Ctrl+Shift+T: the last closed file again.
    ReopenTab,
    /// The window took the keyboard for the first time: the text gets it.
    FirstFocus,
    /// The text took the keyboard.
    TextFocused,
    /// A button of the mouse came up in the window, whoever had the press.
    Released,
    /// Tab came up: it may have taken the keyboard somewhere else.
    Tabbed,
    /// What has the keyboard, once that was looked at.
    Holds(widget::Id),
    /// The text box changed the buffer (typing, undo, paste…).
    Changed,
    /// The text changed, with no draft of it on its way.
    Typed,
    NewTab,
    TabActivate(usize),
    TabClose(usize),
    OpenDialog,
    OpenResult(Vec<PathBuf>),
    Save,
    SaveAsDialog,
    /// Where to save the tab of this id, as chosen.
    SaveAsResult(String, Option<PathBuf>),
    /// And whether another tab has that file.
    SaveTo { id: String, path: PathBuf, close: bool, taken: bool },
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
    /// The toolbar's magnifier: the find bar, or away with it.
    FindToggle,
    /// The text box's right-click menu opened or closed.
    ContextMenu(bool),
    /// Where the right button was pressed on the text (the right-click menu
    /// of the material opens there).
    ContextAt(iced::Point),
    /// The compositor closed a popup menu (a press elsewhere).
    PopupDone(window::Id),
    /// A window's new width (the main one's places the ⋯ menu's popup).
    WindowWidth(window::Id, f32),
    WindowMode(lume_ui::window_state::Mode),
    /// The popups' material (F70): its card at the theme's polarity and
    /// Popup transparency (`popup::material_of`), None while off.
    Material(Option<popup::Material>, Box<lume_ui::palette::Palette>),
    ContextAction(context::Edit),
    Surface(cosmic::surface::Action<Message>),
    Quit,
    Close(close::Msg),
    Watch(watch::Msg),
    /// The notice of the files that could not be read was read itself.
    UnreadSeen,
    /// And the one of a draft that could not be written.
    UndraftedSeen,
    /// Quits, whatever is lost: only the button that says so.
    QuitAnyway,
    /// Not to quit, after all.
    Stay,
    /// And the one of a file that could not be saved.
    UnsavedSeen,
    /// The text of the tab of this id is not written yet.
    SlowSave(String),
    /// Closing waits for a save since a while.
    StillSaving,
    /// The text of the tab of this id was written, or not.
    Saved(String, Arc<Save>, doc::Written),
    /// The copy a cut save left: shown in a tab of its own, or taken away.
    OpenKept,
    DiscardKept,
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
    Sidebar(sidebar::Message),
    Session(session::Msg),
}

pub struct App {
    core: Core,
    config: Config,
    options: menu::Options,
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
    /// The shell's palette, for the set `nevoa` (`nevoa.rs`).
    palette: lume_ui::palette::Palette,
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
    sidebar: sidebar::Sidebar,
    /// The files last asked for that could not be read, and why, until OK is
    /// pressed or others are asked for.
    unread: Vec<(PathBuf, std::io::ErrorKind)>,
    /// What could not be saved, the last one last, until the notice of it is
    /// closed or its tab is saved.
    unsaved: Vec<Unsaved>,
    /// The app goes once what is being saved is.
    leaving: bool,
    /// Why quitting would lose what is not saved: it was asked for, and the
    /// drafts could not be written.
    unkept: Option<std::io::ErrorKind>,
    /// The button that does not quit.
    stay_id: widget::Id,
    /// The window or a tab has waited for that long enough to say so.
    waited: bool,
    /// Something is on its way, as of the last message: the frame that shows
    /// it where it stops is asked for by the one before.
    moving: bool,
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
    /// The window's colours, and which of the two looks its parts have.
    fn look(&self) -> view::Look {
        if lume_ui::tokens::now().nevoa() {
            view::Look::of(&self.palette, self.active_window())
        } else {
            view::Look::current()
        }
    }

    /// Whether the window looks like the one in use. Its own menu is a surface
    /// that takes the keyboard from it, and is still of it.
    fn active_window(&self) -> bool {
        self.lights.active || (lume_ui::tokens::now().nevoa() && self.popup.is_some())
    }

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

    fn open_path(&mut self, path: PathBuf) -> Task<Message> {
        self.open_paths(vec![path])
    }

    /// Those that cannot be read open no tab: a notice over the text says so.
    fn open_paths(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        self.unread.clear();
        Task::batch(paths.into_iter().map(|path| self.open_one(path)).collect::<Vec<_>>())
    }

    /// Opens `path` in a tab: the one that has it already, else the current
    /// tab if it is untitled and untouched, else a new tab.
    fn open_one(&mut self, path: PathBuf) -> Task<Message> {
        let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(i) = self.docs.iter().position(|d| d.path() == Some(canonical.as_path())) {
            return Task::batch([self.activate(i), recent::record(canonical)]);
        }
        let mut doc = match Doc::open(&self.config, path) {
            Ok(doc) => doc,
            Err(e) => {
                log::error!("failed to open {canonical:?}: {e}");
                self.unread.push((canonical, e.kind()));
                return Task::none();
            }
        };
        doc.tab.set_zoom_adj(self.zoom);
        if self.docs.get(self.active).is_some_and(Doc::pristine) {
            self.docs[self.active] = doc;
        } else {
            self.docs.push(doc);
            self.active = self.docs.len() - 1;
        }
        self.watcher.sync(&self.docs);
        Task::batch([self.after_switch(), recent::record(canonical), self.save_session()])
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
    fn note_motion(&mut self) {
        let now = Instant::now();
        self.moving = self.tab_motion.running(now) || self.find.moving(now) || self.sidebar.moving(now);
    }

    fn focus_text(&mut self) -> Task<Message> {
        self.find.text_focused();
        widget::text_input::focus(self.text_box_id.clone())
    }

    /// The keyboard to where it was before a press outside the text took it: the
    /// find bar's field, or the text. Not while something open wants it, nor when
    /// anything in the window has it.
    fn keyboard_back(&self) -> Task<Message> {
        let wanted = self.close.is_open()
            || self.dialog_open
            || self.menu
            || self.popup.is_some()
            || self.recent.is_open()
            || matches!(self.banner(), Banner::Unkept(..));
        if wanted {
            return Task::none();
        }
        who_types(Some(self.find.keyboard().unwrap_or(&self.text_box_id).clone()))
    }

    fn after_switch(&mut self) -> Task<Message> {
        Task::batch([self.shown(), self.focus_text()])
    }

    /// As [`Self::after_switch`], the keyboard left where it is.
    fn shown(&mut self) -> Task<Message> {
        self.context_open = false;
        self.recent.close();
        self.doc().tab.editor.lock().unwrap().set_redraw(true);
        self.find.on_buffer_changed(&self.docs[self.active].tab, &self.config);
        let path = self.doc().path().map(PathBuf::from);
        let sidebar = self.sidebar.follow(path.as_deref());
        Task::batch([self.update_title(), sidebar])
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
        if let Some(saving) = self.docs.get_mut(index).and_then(|doc| doc.saving.as_mut()) {
            saving.close = true;
            return still_saving_later();
        }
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
            let _ = self.session.save_sync(&self.docs, self.active, self.zoom);
            return iced::exit();
        }
        if let Some(path) = self.docs[index].path() {
            self.closed.retain(|p| p != path);
            self.closed.push(path.to_path_buf());
        }
        let gone = self.docs.remove(index);
        self.unsaved.retain(|unsaved| unsaved.tab != gone.draft_id);
        if self.active > index || self.active >= self.docs.len() {
            self.active = self.active.saturating_sub(1);
        }
        self.watcher.sync(&self.docs);
        Task::batch([self.after_switch(), self.save_session()])
    }

    fn save(&mut self) -> Task<Message> {
        if self.doc().path().is_none() {
            return self.update(Message::SaveAsDialog);
        }
        if self.doc().saving.is_none() && self.doc_mut().asks_to_save() {
            self.quitting_answered();
            return Task::none();
        }
        self.start_save(self.active, None, false)
    }

    /// Saving answers the notice that quitting would lose something: what
    /// comes of the save is said in its place. Asked to quit again, it asks
    /// again.
    fn quitting_answered(&mut self) {
        if !self.leaving {
            self.unkept = None;
        }
    }

    /// Writes the text of tab `index` on a thread, to `to` or to its file:
    /// the window goes on meanwhile. `close` closes the tab once it is saved.
    fn start_save(&mut self, index: usize, to: Option<PathBuf>, close: bool) -> Task<Message> {
        let Some(doc) = self.docs.get_mut(index) else {
            return Task::none();
        };
        let save = doc.begin_save(to);
        if let Some(saving) = &mut doc.saving {
            saving.close |= close;
        }
        self.quitting_answered();
        save.map_or_else(Task::none, |save| self.write(index, save))
    }

    /// The files that tabs other than `index` have open, or are being saved to.
    fn files_of_others(&self, index: usize) -> Vec<PathBuf> {
        let others = self.docs.iter().enumerate().filter(|(i, _)| *i != index).map(|(_, doc)| doc);
        others
            .flat_map(|doc| {
                let saving = doc.saving.as_ref();
                let next = saving.and_then(|saving| saving.next.as_ref()).map(|next| next.path.as_path());
                [doc.path(), saving.map(|saving| saving.path.as_path()), next]
            })
            .flatten()
            .map(Path::to_path_buf)
            .collect()
    }

    fn write(&self, index: usize, save: Save) -> Task<Message> {
        let (doc, save) = (&self.docs[index], Arc::new(save));
        let id = doc.draft_id.clone();
        cosmic::task::stream(cosmic::iced::stream::channel(1, |mut tell: Sender<Message>| async move {
            let writing = save.clone();
            let mut writing = std::pin::pin!(disk::away(move || doc::write(&writing)));
            let done = match tokio::time::timeout(SLOW, &mut writing).await {
                Ok(done) => done,
                Err(_) => {
                    let _ = tell.send(Message::SlowSave(id.clone())).await;
                    writing.await
                }
            };
            let done = done.unwrap_or_else(|| Err(Arc::new(std::io::Error::other("it stopped half way"))));
            let _ = tell.send(Message::Saved(id, save, done)).await;
        }))
    }

    fn saved(&mut self, id: &str, save: &Save, done: doc::Written) -> Task<Message> {
        // The tab may have moved, or be gone.
        let Some(index) = self.docs.iter().position(|doc| doc.draft_id == id) else {
            self.unsaved.extend(done.err().map(|e| Unsaved::new(id, save, e)));
            return Task::none();
        };
        let doc = &mut self.docs[index];
        let saving = doc.saving.take().unwrap_or_default();
        let before = doc.path().map(Path::to_path_buf);
        let done = doc.end_save(save, done);
        doc.refresh();
        let (path, dirty) = (doc.path().map(Path::to_path_buf), doc.dirty);
        // What another program did to it meanwhile was not looked at.
        let waits = watch::handle_changed(std::slice::from_mut(doc), path.as_slice(), Instant::now());
        let mut tasks: Vec<_> = waits.into_iter().map(settle_later).collect();
        if path != before {
            self.watcher.sync(&self.docs);
        }
        let ok = done.is_ok();
        self.unsaved.retain(|unsaved| unsaved.tab != id);
        match done {
            Ok(()) => {
                tasks.extend(path.clone().map(recent::record));
                tasks.push(self.save_session());
            }
            // The tab asks what to do.
            Err(e)
                if matches!(refusal(&e), Some(Refusal::Changed))
                    && self.docs[index].save_over
                    && path.as_ref() == Some(&save.path) =>
            {
                tasks.push(self.activate(index));
            }
            Err(e) => {
                self.unsaved.push(Unsaved::new(id, save, e));
                if dirty {
                    tasks.push(self.session.schedule_draft());
                }
            }
        }
        if index == self.active {
            tasks.push(self.update_title());
            tasks.push(self.sidebar.follow(path.as_deref()));
        }
        match saving.next {
            // Another file, or the text as it was later.
            Some(next) if next.path != save.path || ok && !next.is(save) => {
                let doc = &mut self.docs[index];
                if doc.path() != Some(next.path.as_path()) || !doc.asks_to_save() {
                    doc.saving = Some(Saving { path: next.path.clone(), close: saving.close, ..Saving::default() });
                    tasks.push(self.write(index, next));
                }
            }
            // Typed in since: that is asked about.
            _ if ok && saving.close && !self.leaving => tasks.push(self.close_tab(index)),
            _ => {}
        }
        self.waited &= self.closing_waits();
        if self.leaving && !self.docs.iter().any(|doc| doc.saving.is_some()) {
            tasks.push(self.finish_close(close::Outcome::Exit));
        }
        Task::batch(tasks)
    }

    fn banner(&self) -> Banner<'_> {
        let doc = self.doc();
        let saving = self.docs.iter().any(|doc| doc.saving.is_some());
        if let Some(why) = self.unkept.filter(|_| (self.waited || !saving) && self.docs.iter().any(|doc| doc.dirty)) {
            Banner::Unkept(why, saving)
        } else if self.waited && self.leaving {
            Banner::Leaving
        } else if self.waited && doc.saving.as_ref().is_some_and(|saving| saving.close) {
            Banner::Closing
        } else if doc.save_over {
            Banner::SaveOver
        } else if let Some(unsaved) = self.unsaved.last() {
            Banner::Unsaved(unsaved)
        } else if let Some(why) = self.session.failed {
            Banner::Undrafted(why)
        } else if !self.unread.is_empty() {
            Banner::Unread
        } else if doc.saving.as_ref().is_some_and(|saving| saving.slow) {
            Banner::Slow
        } else if doc.kept.is_some() {
            Banner::Kept
        } else if doc.disk_changed {
            Banner::DiskChanged
        } else {
            Banner::None
        }
    }

    /// Whether the window, or a tab, closes once a save is done.
    fn closing_waits(&self) -> bool {
        self.docs.iter().filter_map(|doc| doc.saving.as_ref()).any(|saving| self.leaving || saving.close)
    }

    fn open_save_as(&mut self, index: usize) -> Option<Task<Message>> {
        if self.dialog_open {
            return None;
        }
        let doc = self.docs.get(index)?;
        let filename = doc.path().map(|_| doc.title.clone()).unwrap_or_else(|| "Untitled.txt".to_string());
        let dir = doc.path().and_then(|p| p.parent()).map(PathBuf::from);
        let id = doc.draft_id.clone();
        self.dialog_open = true;
        Some(portal::save_file(dir, filename, move |path| Message::SaveAsResult(id, path)))
    }

    fn finish_close(&mut self, outcome: close::Outcome) -> Task<Message> {
        match outcome {
            close::Outcome::None => Task::none(),
            close::Outcome::Focus => self.focus_text(),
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
            close::Outcome::Save(index) => self.start_save(index, None, true),
            // What is being saved is, first; asked twice, not even that.
            close::Outcome::Exit if !self.leaving && self.docs.iter().any(|doc| doc.saving.is_some()) => {
                self.leaving = true;
                self.unkept = self.session.save_now(&self.docs, self.active, self.zoom).err();
                still_saving_later()
            }
            close::Outcome::Exit => match self.session.save_sync(&self.docs, self.active, self.zoom) {
                // It would be lost: only who is told so quits.
                Err(why) if self.docs.iter().any(|doc| doc.dirty) => {
                    self.unkept = Some(why);
                    if self.docs.iter().any(|doc| doc.saving.is_some()) {
                        self.waited = true;
                        return Task::none();
                    }
                    // A save later on is not to quit.
                    self.leaving = false;
                    let switch = match self.docs.iter().position(|doc| doc.dirty) {
                        // Not the text's keyboard: that is Cancel's, below.
                        Some(index) if !self.doc().dirty => {
                            self.active = index;
                            Task::batch([self.shown(), self.save_session()])
                        }
                        _ => Task::none(),
                    };
                    Task::batch([switch, widget::button::focus(self.stay_id.clone())])
                }
                _ => iced::exit(),
            },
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
}

/// The one notice over the text. Those further up cover those below.
enum Banner<'a> {
    /// Why the drafts are not kept, and whether something is being saved.
    Unkept(std::io::ErrorKind, bool),
    Leaving,
    Closing,
    SaveOver,
    Unsaved(&'a Unsaved),
    Undrafted(std::io::ErrorKind),
    Unread,
    Slow,
    Kept,
    DiskChanged,
    None,
}

/// How long a save, or typing the password for it, takes with nothing said.
const SLOW: Duration = Duration::from_secs(10);

/// A save that failed: of the tab of this id, to this file.
struct Unsaved {
    tab: String,
    path: PathBuf,
    why: Arc<std::io::Error>,
}

impl Unsaved {
    fn new(tab: &str, save: &Save, why: Arc<std::io::Error>) -> Self {
        Self { tab: tab.to_string(), path: save.path.clone(), why }
    }
}

/// One timer, only when closing waits for a save: most are done by then, and
/// nothing is said of them.
fn still_saving_later() -> Task<Message> {
    cosmic::task::future(async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        Message::StillSaving
    })
}

/// One timer, only for a file that has just changed.
fn settle_later(wait: watch::Wait) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(wait.delay()).await;
        Message::Watch(watch::Msg::Settle(wait))
    })
}

fn quoted(path: &Path) -> String {
    let name = path.file_name().map_or(path.to_string_lossy(), |n| n.to_string_lossy());
    format!("“{name}”")
}

/// What to say of a file that could not be saved.
fn unsaved_notice(path: &Path, e: &std::io::Error) -> String {
    format!("{} wasn’t saved: {}.", quoted(path), why_not(e))
}

/// What to say when what is typed is on the screen and nowhere else.
fn undrafted_notice(kind: std::io::ErrorKind) -> String {
    format!("What you type isn’t kept if the app stops, until you save: {}.", why_not(&kind.into()))
}

/// Tells which part of the window has the keyboard ([`Message::Holds`]). When none has, `to` gets it. A field takes it
/// at a press of the right button, and from Tab, without a word.
fn who_types(to: Option<widget::Id>) -> Task<Message> {
    use iced::core::widget::operation::{Focusable, Operation, Outcome, focusable};

    struct Who {
        to: Option<widget::Id>,
        /// What has it, by its name when it has one.
        by: Option<Option<widget::Id>>,
    }

    impl Operation<widget::Id> for Who {
        fn focusable(&mut self, id: Option<&widget::Id>, _: iced::Rectangle, state: &mut dyn Focusable) {
            if state.is_focused() {
                self.by = Some(id.cloned());
            }
        }

        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<widget::Id>)) {
            operate(self);
        }

        fn finish(&self) -> Outcome<widget::Id> {
            match (&self.by, &self.to) {
                (Some(Some(id)), _) => Outcome::Some(id.clone()),
                (None, Some(to)) => Outcome::Chain(Box::new(focusable::focus(to.clone()))),
                _ => Outcome::None,
            }
        }
    }

    iced::runtime::task::widget(Who { to, by: None }).map(|id| cosmic::Action::App(Message::Holds(id)))
}

/// What the app is told of `event` in the window `window_id`, past what the widgets do with it.
fn heard(event: Event, status: event::Status, window_id: window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) if status == event::Status::Ignored => {
            Some(Message::Key(modifiers, key))
        }
        // The find bar's fields keep all that is typed in them.
        Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, .. }) if modifiers.control() => {
            Some(Message::FieldKey(modifiers, key))
        }
        Event::Mouse(iced::mouse::Event::ButtonReleased(_)) => Some(Message::Released),
        Event::Keyboard(KeyEvent::KeyReleased { key: Key::Named(Named::Tab), .. }) => Some(Message::Tabbed),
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
    }
}

/// What to say when quitting would lose what is not saved.
fn unkept_notice(kind: std::io::ErrorKind, saving: bool) -> String {
    use std::io::ErrorKind;
    let what = if saving { "Still saving, and drafts can’t be kept" } else { "Drafts can’t be kept" };
    let known = matches!(kind, ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::ReadOnlyFilesystem);
    let why = if known { format!(": {}", why_not(&kind.into())) } else { String::new() };
    format!("{what}{why}. If you quit now, unsaved changes are lost.")
}

fn why_not(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::PermissionDenied => "you don’t have permission to write it".to_string(),
        ErrorKind::ReadOnlyFilesystem => "the disk is read-only".to_string(),
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "there’s no space left on the disk".to_string(),
        ErrorKind::NotFound => "its folder isn’t there".to_string(),
        ErrorKind::IsADirectory => "a folder has that name".to_string(),
        // Those of our own say it themselves.
        ErrorKind::Other if e.get_ref().is_some() => e.to_string().trim_end_matches('.').to_string(),
        // The system's own words are in the log.
        _ => "something went wrong while writing it".to_string(),
    }
}

/// What to say of files that could not be read.
fn unread_notice(files: &[(PathBuf, std::io::ErrorKind)]) -> String {
    use std::io::ErrorKind;
    let name = |path: &PathBuf| quoted(path);
    match files {
        [(path, kind)] => {
            let name = name(path);
            match kind {
                ErrorKind::InvalidData => format!("{name} can’t be opened: it isn’t UTF-8 text."),
                ErrorKind::PermissionDenied => format!("{name} can’t be opened: you don’t have permission to read it."),
                ErrorKind::IsADirectory => format!("{name} can’t be opened: it’s a folder."),
                _ => format!("{name} can’t be opened: something went wrong while reading it."),
            }
        }
        _ => {
            let names: Vec<_> = files.iter().take(3).map(|(path, _)| name(path)).collect();
            let more = files.len() - names.len();
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            format!("{} files can’t be opened: {}{more}.", files.len(), names.join(", "))
        }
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
        lume_ui::shell::window::own_frame(&mut core.window);
        let mut config = editor_config(core.system_is_dark());
        let config_handler = menu::config_handler();
        let options = menu::load(config_handler.as_ref(), &mut config);
        let sidebar = sidebar::Sidebar::new(config_handler.as_ref());
        let mut app = App {
            core,
            config,
            options,
            config_handler,
            menu: false,
            popup: None,
            material: None,
            palette: lume_ui::palette::Palette::current(),
            context_at: None,
            window_width: 0.0,
            tab_motion: lume_ui::TabMotion::with_timing(0, 1, lume_ui::anim::shell_animations(), TAB_SWITCH),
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
            sidebar,
            unread: Vec::new(),
            unsaved: Vec::new(),
            leaving: false,
            unkept: None,
            // Named: a unique one is taken over by whatever notice stood there.
            stay_id: widget::Id::new("stay"),
            waited: false,
            moving: false,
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
        tasks.push(app.open_paths(flags.paths));
        // After those that are opened now were asked for.
        std::thread::spawn(cosmic_edit::write::expire);
        tasks.push(app.after_switch());
        app.tab_motion.snap(app.active, app.docs.len(), Instant::now());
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
        self.close.view(&self.docs, &self.look(), Message::Close)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        (self.core.main_window_id() == Some(id)).then_some(Message::Quit)
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        Some(Message::Quit)
    }

    fn on_escape(&mut self) -> Task<Message> {
        if matches!(self.banner(), Banner::Unkept(_, false)) {
            return self.update(Message::Stay);
        }
        if self.close.is_open() {
            return self.update(Message::Close(close::Msg::Cancel));
        }
        if self.popup.is_some() {
            let close = self.popup_close();
            return Task::batch([close, self.focus_text()]);
        }
        if self.menu {
            self.menu_set(false);
            return self.focus_text();
        }
        if self.recent.close() || self.find.close() {
            self.note_motion();
            return self.focus_text();
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.handle(message);
        self.tab_motion.sync(self.active, self.docs.len(), Instant::now());
        self.note_motion();
        task
    }

    fn view(&self) -> Element<'_, Message> {
        let doc = self.doc();
        let look = self.look();
        let now = Instant::now();
        let tabs: Element<'_, Message> =
            if self.docs.len() > 1 { self.tabs(&look, now) } else { widget::Space::new().into() };
        let (numbers, line) = self.shows();
        // Prose has the wider margins of a page; code starts at the numbers.
        let (left, right) = match (doc.is_text(), numbers) {
            (true, false) => (36.0, 28.0),
            (false, false) => (18.0, 4.0),
            (_, true) => (0.0, 4.0),
        };
        let mut text = text_box(&doc.tab.editor, self.config.metrics(doc.tab.zoom_adj()))
            .id(self.text_box_id.clone())
            .on_focus(Message::TextFocused)
            .padding(iced::Padding { top: 6.0, right: 0.0, bottom: 0.0, left })
            .look(look.text_box(right))
            .on_changed(Message::Changed)
            .on_auto_scroll(Message::AutoScroll)
            .has_context_menu(self.context_open)
            .on_context_menu(Message::ContextMenu)
            .hard_tabs();
        // One message starts the wait for the next draft, not one at each key.
        if !self.session.draft_waits() {
            text = text.on_typed(Message::Typed);
        }
        if let Some((matches, current)) = self.find.painted() {
            let (others, now) = find::match_colors(look.dark);
            text = text.find_matches(matches, current, others, now);
        }
        if line {
            text = text.highlight_current_line();
        }
        if numbers {
            text = text.line_numbers();
        }
        let banner = self.banner();
        doc.kept_shown(matches!(banner, Banner::Kept), now);
        let banner: Element<'_, Message> = match banner {
            Banner::Unkept(why, saving) => {
                let stay = (!saving).then(|| (self.stay_id.clone(), Message::Stay));
                let elsewhere = (doc.dirty && doc.saving.is_none()).then_some(Message::SaveAsDialog);
                let quit = ("Quit Now", Message::QuitAnyway);
                chrome::asks_to_lose(unkept_notice(why, saving), stay, elsewhere, quit, &look)
            }
            Banner::Leaving => {
                let what = "Still saving. Closing again quits now: what isn’t saved is kept, and is here when you’re back.";
                chrome::notice(what, vec![("Quit Now", Message::Quit)], &look)
            }
            Banner::Closing => chrome::notice("Still saving. This tab closes once it’s saved.", Vec::new(), &look),
            Banner::SaveOver => {
                let buttons = vec![
                    ("Cancel", Message::Watch(watch::Msg::Later)),
                    ("Reload", Message::Watch(watch::Msg::Reload)),
                    ("Save Anyway", Message::Watch(watch::Msg::SaveOver)),
                ];
                chrome::notice("The file has changed on disk. Save over it?", buttons, &look)
            }
            Banner::Unsaved(Unsaved { tab, path, why }) => {
                let mut buttons = vec![("OK", Message::UnsavedSeen)];
                if *tab == doc.draft_id {
                    buttons.insert(0, ("Save As…", Message::SaveAsDialog));
                }
                chrome::notice(unsaved_notice(path, why), buttons, &look)
            }
            Banner::Undrafted(why) => {
                chrome::notice(undrafted_notice(why), vec![("OK", Message::UndraftedSeen)], &look)
            }
            Banner::Unread => chrome::notice(unread_notice(&self.unread), vec![("OK", Message::UnreadSeen)], &look),
            Banner::Slow => chrome::notice("Still saving. You can go on writing meanwhile.", Vec::new(), &look),
            Banner::Kept => {
                let buttons = vec![("Discard Copy", Message::DiscardKept), ("Open Copy", Message::OpenKept)];
                chrome::notice("Saving this file was cut short once. A copy of what it had was kept.", buttons, &look)
            }
            Banner::DiskChanged => {
                let buttons = vec![
                    ("Reload", Message::Watch(watch::Msg::Reload)),
                    ("Ignore", Message::Watch(watch::Msg::Ignore)),
                ];
                chrome::notice("The file has changed on disk.", buttons, &look)
            }
            Banner::None => widget::Space::new().into(),
        };
        let has_selection = doc.tab.editor.lock().unwrap().selection() != Selection::None;
        // On the popups' material the right-click menu is the app's own
        // popup (`popup.rs`), opened where the press was, and in the set
        // `nevoa` always; else libcosmic's.
        let text = popup::right_press(text, Message::ContextAt);
        let tree = (!self.own_context()).then(|| context::tree(&self.edit_binds, has_selection));
        let mut text = widget::context_menu(text, tree)
            .on_close(Message::ContextMenu(false))
            .on_surface_action(Message::Surface);
        if let Some(id) = self.core.main_window_id() {
            text = text.window_id(id);
        }
        // Each part always has its place in the column, empty or not, so the
        // text box keeps its own, and its state with it.
        let beside = self.sidebar.width(now);
        let mut page = vec![
            tabs,
            self.find.view(&self.config, &look).map(Message::Find),
            banner,
            widget::container(text).width(Length::Fill).height(Length::Fill).into(),
            self.footer(&look, now),
        ];
        let (window, lights) = if let Some(p) = &look.nevoa {
            // The window's buttons are in the bar.
            (self.nevoa_window(page, &look, p, now), widget::Space::new().into())
        } else {
            page.insert(0, self.toolbar(&look, beside));
            let column = widget::container(widget::column::with_children(page)).width(Length::Fill).height(Length::Fill);
            let row = widget::row::with_children(vec![self.sidebar.view(doc.path(), &look, now, f32::INFINITY), column.into()]);
            let window =
                widget::container(row).width(Length::Fill).height(Length::Fill).class(view::fill(view::surface));
            (window.into(), self.lights(&look))
        };
        // Always a stack, a popover on top when open: the root never changes
        // kind, so the text box keeps its state (focus) when a popover goes.
        let overlay = if self.menu {
            self.menu_view()
        } else if self.recent.is_open() {
            self.recent.view(&look)
        } else {
            widget::Space::new().into()
        };
        iced::widget::Stack::with_children(vec![window, lights, overlay])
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

    /// In the set `nevoa` the bar and the sidebar, which may be clear, and the
    /// page paint all of the window.
    fn style(&self) -> Option<iced::theme::Style> {
        self.look().nevoa.map(|p| iced::theme::Style {
            background_color: cosmic::iced::Color::TRANSPARENT,
            text_color: p.fg,
            icon_color: p.fg,
        })
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            event::listen_with(heard),
            watch::subscription().map(Message::Watch),
            lume_ui::theme::subscription().map(|palette| Message::Material(popup::material_of(palette), Box::new(palette))),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
            lume_ui::window_state::subscription().map(Message::WindowMode),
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
        if self.menu_anim.is_some() || self.moving {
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
    /// Whether the right-click menu is the app's own (`popup.rs`).
    fn own_context(&self) -> bool {
        self.material.is_some() || self.look().nevoa.is_some()
    }

    /// The app's own update; `update` follows it with the tabs' motion.
    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Key(_, Key::Named(Named::Escape)) if self.popup.is_some() => {
                let close = self.popup_close();
                return Task::batch([close, self.focus_text()]);
            }
            Message::Key(mods, key) => return self.on_key(mods, key),
            // From the find bar one goes to the next, to Replace, to a line.
            Message::FieldKey(mods, Key::Character(c))
                if self.find.is_open() && !mods.alt() && matches!(c.to_lowercase().as_str(), "f" | "g" | "h" | "i") =>
            {
                return self.on_key(mods, Key::Character(c));
            }
            Message::FieldKey(..) => {}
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
                    return self.focus_text();
                }
            }
            Message::TextFocused => self.find.text_focused(),
            Message::Released => return self.keyboard_back(),
            Message::Tabbed => return who_types(None),
            Message::Holds(id) if id == self.text_box_id => self.find.text_focused(),
            Message::Holds(id) => self.find.focused(&id),
            Message::Changed => return self.changed(),
            Message::Typed => {
                self.doc_mut().refresh();
                if self.doc().dirty {
                    return self.session.schedule_draft();
                }
            }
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
                return if paths.is_empty() { self.keyboard_back() } else { self.open_paths(paths) };
            }
            Message::Save => return self.save(),
            Message::SaveAsDialog => return self.open_save_as(self.active).unwrap_or_else(Task::none),
            Message::SaveAsResult(id, path) => {
                self.dialog_open = false;
                let close = self.close.take_pending();
                // The tab may have moved, or be gone.
                let index = self.docs.iter().position(|doc| doc.draft_id == id);
                let (Some(path), Some(index)) = (path, index) else {
                    return self.keyboard_back();
                };
                // Two tabs of one file would write over each other.
                let others = self.files_of_others(index);
                return cosmic::task::future(async move {
                    let taken = disk::is_one_of(&path, others).await;
                    Message::SaveTo { id, path, close, taken }
                });
            }
            Message::SaveTo { id, path, close, taken } => {
                let Some(index) = self.docs.iter().position(|doc| doc.draft_id == id) else { return Task::none() };
                if !taken && !self.files_of_others(index).contains(&path) {
                    return self.start_save(index, Some(path), close);
                }
                self.quitting_answered();
                let why = "it’s open in another tab. Save there, or choose another name";
                self.unsaved.push(Unsaved { tab: id, path, why: Arc::new(std::io::Error::other(why)) });
                return self.activate(index);
            }
            Message::Saved(id, save, done) => return self.saved(&id, &save, done),
            Message::OpenKept => {
                let Some(copy) = self.doc().kept.clone() else { return Task::none() };
                return match std::fs::read_to_string(&copy) {
                    Ok(text) => {
                        let mut doc = self.new_doc();
                        doc.tab.show(&text);
                        doc.tab.editor.lock().unwrap().set_changed(true);
                        doc.refresh();
                        self.docs.push(doc);
                        self.active = self.docs.len() - 1;
                        Task::batch([self.after_switch(), self.save_session()])
                    }
                    Err(e) => {
                        log::error!("failed to open {copy:?}: {e}");
                        self.unread = vec![(copy, e.kind())];
                        Task::none()
                    }
                };
            }
            Message::DiscardKept => {
                if let Some(copy) = self.doc_mut().kept.take() {
                    cosmic_edit::write::discard(&copy);
                }
                return self.focus_text();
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
                let mut scroll = editor.with_buffer(|buffer| buffer.scroll());
                scroll.vertical += delta;
                editor.set_scroll(scroll);
            }
            Message::Find(msg) => {
                let (task, edited) =
                    self.find.update(msg, &self.docs[self.active].tab, &mut self.config, &self.text_box_id);
                return if edited { Task::batch([task, self.changed()]) } else { task };
            }
            Message::FindToggle => {
                let message = if self.find.is_open() { find::Message::Close } else { find::Message::OpenFind };
                return self.update(Message::Find(message));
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
                    let waits = watch::handle_changed(&mut self.docs, &paths, Instant::now());
                    return Task::batch(waits.into_iter().map(settle_later));
                }
                watch::Msg::Settle(wait) => {
                    let before: Vec<_> = self.docs.iter().map(|d| (d.dirty, d.disk_stamp)).collect();
                    if let Some(again) = watch::settle(&mut self.docs, &wait, Instant::now()) {
                        return settle_later(again);
                    }
                    let reloaded = self
                        .docs
                        .iter()
                        .zip(before)
                        .any(|(d, (was_dirty, stamp))| d.dirty != was_dirty || (!d.dirty && d.disk_stamp != stamp));
                    if reloaded {
                        return Task::batch([self.update_title(), self.save_session()]);
                    }
                }
                watch::Msg::Reload if self.doc().saving.is_some() => {}
                watch::Msg::Reload => {
                    if let Err(e) = self.doc_mut().reload() {
                        self.unread = self.doc().path().map(|path| (path.to_path_buf(), e.kind())).into_iter().collect();
                        return Task::none();
                    }
                    return Task::batch([self.changed(), self.focus_text()]);
                }
                watch::Msg::Later => {
                    self.doc_mut().save_over = false;
                    return self.focus_text();
                }
                watch::Msg::SaveOver => {
                    self.doc_mut().ignore_disk();
                    return Task::batch([self.save(), self.focus_text()]);
                }
                watch::Msg::Ignore => {
                    self.doc_mut().ignore_disk();
                    return self.focus_text();
                }
            },
            // The compositor has the pointer from here on: no release comes.
            Message::Drag => return Task::batch([self.core.drag(None), self.keyboard_back()]),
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
            // As with the drag, the button may come up in the compositor's menu.
            Message::WindowMenu => {
                let menu = lume_ui::shell::window::menu(self.core.main_window_id());
                return Task::batch([menu, self.keyboard_back()]);
            }
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return window::toggle_maximize(id);
                }
            }
            Message::ContextMenu(open) => {
                let at = self.context_at.take();
                // The right button elsewhere, with the menu open: it opens there.
                let there = lume_ui::tokens::now().nevoa() && at.is_some();
                if !open && !there {
                    // A press on the text closes a popup menu, as the scrim
                    // of the menu drawn in the window does.
                    self.context_open = false;
                    return self.popup_close();
                }
                // Marked open only where a menu does open (`popup::context_opens`).
                match popup::context_opens(self.own_context(), at) {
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
            Message::PopupDone(id) => {
                self.popup_done(id);
                return self.keyboard_back();
            }
            Message::WindowMode(mode) => lume_ui::sidebar::set_fullscreen(mode.fullscreen),
            Message::WindowWidth(id, width) => {
                if self.core.main_window_id() == Some(id) {
                    self.window_width = width;
                }
            }
            Message::Material(material, palette) => {
                self.palette = *palette;
                lume_ui::sidebar::reload();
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
                        let close = self.popup_close();
                        return Task::batch([close, self.focus_text()]);
                    }
                    let open = self.popup_open(popup::Kind::Main, iced::Point::ORIGIN);
                    return Task::batch([open, lume_ui::shell::focus::let_go()]);
                }
                let opens = !self.menu;
                self.menu_set(opens);
                if opens {
                    return lume_ui::shell::focus::let_go();
                }
            }
            Message::MenuClose => {
                self.menu_set(false);
                let close = self.popup_close();
                return Task::batch([close, self.focus_text()]);
            }
            Message::FromMenu(message) => {
                self.menu_set(false);
                // A row chosen by Enter had the keyboard, and goes with its
                // popup; first, for what is chosen may give it to a field.
                let back = if self.popup.is_some() {
                    widget::text_input::focus(self.find.keyboard().unwrap_or(&self.text_box_id).clone())
                } else {
                    Task::none()
                };
                let close = self.popup_close();
                let then = self.update(*message);
                return Task::batch([close, back.chain(then)]);
            }
            Message::Toggle(toggle) => self.toggle(toggle),
            Message::Frame => {
                let was = self.menu;
                self.menu_frame();
                // The row with the keyboard is gone with the menu.
                if was && !self.menu {
                    return self.keyboard_back();
                }
            }
            Message::ApplyCursor => {
                let doc = self.doc_mut();
                if let Some(cursor) = doc.pending_cursor.take() {
                    let mut editor = doc.tab.editor.lock().unwrap();
                    editor.set_cursor(cursor);
                    editor.set_redraw(true);
                }
            }
            Message::Nop => {}
            Message::SlowSave(id) => {
                let doc = self.docs.iter_mut().find(|doc| doc.draft_id == id);
                if let Some(saving) = doc.and_then(|doc| doc.saving.as_mut()) {
                    saving.slow = true;
                }
            }
            Message::StillSaving => self.waited = self.closing_waits(),
            Message::QuitAnyway => {
                let _ = self.session.save_sync(&self.docs, self.active, self.zoom);
                return iced::exit();
            }
            Message::Stay => {
                (self.leaving, self.unkept) = (false, None);
                return self.focus_text();
            }
            Message::UndraftedSeen => {
                self.session.failed = None;
                return self.focus_text();
            }
            Message::UnsavedSeen => {
                self.unsaved.pop();
                return self.focus_text();
            }
            Message::UnreadSeen => {
                self.unread.clear();
                return self.focus_text();
            }
            Message::Dbus(dbus::Event::Open(paths)) => {
                let mut tasks = Vec::new();
                if paths.is_empty() {
                    tasks.push(self.update(Message::NewTab));
                } else {
                    tasks.push(self.open_paths(paths));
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
                recent::Action::Close => return self.focus_text(),
                recent::Action::Open(path) => return self.open_path(path),
                recent::Action::Browse => return self.update(Message::OpenDialog),
            },
            Message::Sidebar(sidebar::Message::Toggle) => {
                self.sidebar.toggle(self.config_handler.as_ref());
                self.sidebar.again();
                let path = self.doc().path().map(PathBuf::from);
                return self.sidebar.follow(path.as_deref());
            }
            Message::Sidebar(sidebar::Message::Open(path)) => return self.open_path(path),
            Message::Sidebar(msg) => return self.sidebar.update(msg),
            Message::Session(msg) => {
                match msg {
                    // Not one written before the disk was found full.
                    session::Msg::Written(seq, Ok(session::Outcome::Written)) if self.session.is_news(seq) => {
                        self.unkept = None;
                    }
                    // Typed since it was said that all is kept.
                    session::Msg::Written(_, Err(why)) if self.leaving => self.unkept = Some(why),
                    _ => {}
                }
                return self.session.update(msg, &self.docs, self.active, self.zoom);
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    /// An app with a tab of `path`, for which a cut save left `copy`.
    fn app_with_a_copy(tag: &str) -> (App, PathBuf, PathBuf) {
        let name = format!("{tag}-{}", std::process::id());
        let dir = std::env::temp_dir().join(format!("lume-edit-app-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::fs::canonicalize(&dir).unwrap().join("note.txt");
        std::fs::write(&path, "half\n").unwrap();
        let copies = dirs::state_dir().unwrap().join("lume-edit/kept");
        std::fs::create_dir_all(&copies).unwrap();
        let copy = copies.join(name);
        std::fs::write(&copy, "half\nand the rest\n").unwrap();
        std::fs::write(copy.with_extension("path"), path.to_str().unwrap()).unwrap();
        cosmic_edit::init();
        let (mut app, _) = App::init(Core::default(), Flags { paths: Vec::new() });
        app.docs = vec![app.new_doc()];
        app.active = 0;
        let _ = app.open_one(path.clone());
        assert_eq!((app.docs.len(), app.doc().kept.as_ref()), (1, Some(&copy)));
        (app, path, copy)
    }

    /// Draws the window, and again `later`; then saves the tab.
    fn look_and_save(app: &mut App, later: Duration) {
        drop(app.view());
        std::thread::sleep(later);
        drop(app.view());
        app.doc_mut().save().unwrap();
    }

    #[test]
    fn a_copy_nobody_was_told_of_stays_when_the_file_is_saved() {
        const LOOKED: Duration = Duration::from_millis(1100);
        // Covered by the notice of a file that was not opened.
        let (mut app, _, copy) = app_with_a_copy("unread");
        app.unread.push((PathBuf::from("/a.png"), ErrorKind::InvalidData));
        look_and_save(&mut app, LOOKED);
        assert!(copy.exists());
        // It is told of now.
        app.unread.clear();
        assert!(matches!(app.banner(), Banner::Kept));
        look_and_save(&mut app, LOOKED);
        assert!(!copy.exists() && app.doc().kept.is_none());

        // By that of another tab.
        let (mut app, path, copy) = app_with_a_copy("unsaved");
        let why = Arc::new(std::io::Error::from(ErrorKind::StorageFull));
        app.unsaved.push(Unsaved { tab: "other".into(), path: path.with_file_name("other"), why });
        look_and_save(&mut app, LOOKED);
        assert!(copy.exists());

        // And only for an instant.
        app.unsaved.clear();
        look_and_save(&mut app, Duration::ZERO);
        assert!(copy.exists());
        cosmic_edit::write::discard(&copy);
    }

    /// The menu takes the keyboard from the window, whose bar stays as it was.
    #[test]
    fn the_window_is_the_one_in_use_while_its_menu_is_open() {
        let nevoa = lume_ui::tokens::now().nevoa();
        let mut app = app_with_typed(&["typed\n"]);
        assert!(app.active_window());
        app.popup = Some(popup::Popup { id: window::Id::unique(), kind: popup::Kind::Context { has_selection: false } });
        app.lights.active = false;
        assert_eq!(app.active_window(), nevoa);
        app.popup = None;
        assert!(!app.active_window());
    }

    /// Where to go to a line is not the search: its button is not lit.
    #[test]
    fn only_the_search_lights_its_button() {
        let mut app = app_with_typed(&["typed\n"]);
        let _ = app.update(Message::Find(find::Message::OpenGoToLine));
        assert!(app.find.is_open() && !app.find.is_find_open());
        let _ = app.update(Message::Find(find::Message::OpenReplace));
        assert!(app.find.is_find_open());
    }

    #[test]
    fn a_tab_is_not_saved_over_the_file_of_another() {
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-taken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "a\n").unwrap();
        let (mut app, _) = App::init(Core::default(), Flags { paths: Vec::new() });
        app.docs = vec![Doc::open(&app.config, a.clone()).unwrap(), app.new_doc(), app.new_doc()];
        let ids: Vec<_> = app.docs.iter().map(|doc| doc.draft_id.clone()).collect();
        let to = |app: &mut App, i: usize, path: &Path, taken| {
            let _ = app.handle(Message::SaveTo { id: ids[i].clone(), path: path.into(), close: true, taken });
        };
        // Told so by the disk, or known here: nothing is written, and it is said.
        for taken in [true, false] {
            to(&mut app, 1, &a, taken);
            let said = app.unsaved.pop().unwrap();
            assert!(app.docs[1].saving.is_none() && (&said.tab, &said.path) == (&ids[1], &a));
        }
        // Its own file, and one that nobody has, are; nor one that another is
        // on its way to.
        to(&mut app, 0, &a, false);
        to(&mut app, 1, &b, false);
        assert!(app.unsaved.is_empty() && app.docs[..2].iter().all(|doc| doc.saving.is_some()));
        to(&mut app, 2, &b, false);
        assert!(app.docs[2].saving.is_none() && app.unsaved.len() == 1);
        // The tab was closed while the file was chosen, or looked at.
        app.unsaved.clear();
        let _ = app.force_close_tab(1);
        to(&mut app, 1, &a, true);
        let _ = app.handle(Message::SaveAsResult(ids[1].clone(), Some(a)));
        assert!(app.unsaved.is_empty() && app.docs.len() == 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_save_that_finds_the_file_gone_or_made_meanwhile_says_so() {
        cosmic_edit::init();
        let dir = std::env::temp_dir().join(format!("lume-edit-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = std::fs::canonicalize(&dir).unwrap().join("a.txt");
        let changed = || Err(Arc::new(std::io::Error::from(Refusal::Changed)));
        for (to, there, asks) in [(None, false, false), (None, true, true), (Some(dir.join("new.txt")), true, false)] {
            std::fs::write(&a, "a\n").unwrap();
            let (mut app, _) = App::init(Core::default(), Flags { paths: Vec::new() });
            app.docs = vec![Doc::open(&app.config, a.clone()).unwrap()];
            app.active = 0;
            let save = app.docs[0].begin_save(to.clone()).unwrap();
            std::fs::remove_file(&a).unwrap();
            if there {
                std::fs::write(&a, "of another\n").unwrap();
            }
            let id = app.docs[0].draft_id.clone();
            let _ = app.saved(&id, &save, changed());
            // Either it is asked about, or told of; never neither.
            assert_eq!(matches!(app.banner(), Banner::SaveOver), asks, "{to:?} {there}");
            assert_eq!(matches!(app.banner(), Banner::Unsaved(_)), !asks, "{to:?} {there}");
            assert!(there || app.docs[0].dirty);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An app of as many new tabs, with this text typed in them.
    fn app_with_typed(texts: &[&str]) -> App {
        cosmic_edit::init();
        let (mut app, _) = App::init(Core::default(), Flags { paths: Vec::new() });
        app.docs = texts.iter().map(|_| app.new_doc()).collect();
        app.active = 0;
        for (doc, text) in app.docs.iter_mut().zip(texts).filter(|(_, text)| !text.is_empty()) {
            doc.tab.show(text);
            doc.tab.editor.lock().unwrap().set_changed(true);
            doc.refresh();
        }
        app
    }

    #[test]
    fn quitting_never_loses_what_no_draft_has() {
        let dir = std::env::temp_dir().join(format!("lume-edit-unkept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Not a folder: nothing can be written in it, whoever runs this.
        std::fs::write(dir.join("state"), "").unwrap();
        for saving in [false, true] {
            // The tab in front has nothing to lose, the other one does.
            let mut app = app_with_typed(&["", "typed\n"]);
            app.session.elsewhere = Some(dir.join("state"));
            if saving {
                assert!(app.docs[1].begin_save(Some(dir.join("a.txt"))).is_some());
            }
            // Asked twice, as closing the window does: it stays, and says so.
            for _ in 0..2 {
                let _ = app.update(Message::Quit);
            }
            assert!(matches!(app.banner(), Banner::Unkept(_, s) if s == saving), "{saving}");
            assert!(!app.session.quitting() && app.leaving == saving);
            assert_eq!(app.docs[1].text(), "typed\n");
            drop(app.view());
            if !saving {
                assert_eq!(app.active, 1);
                let _ = app.on_escape();
                assert!(!matches!(app.banner(), Banner::Unkept(..)) && !app.session.quitting());
            }
            // The disk is well again: it quits, and the draft has the text.
            let well = dir.join(format!("well-{saving}"));
            app.session.elsewhere = Some(well.clone());
            let _ = app.update(Message::Quit);
            assert!(app.session.quitting());
            let draft = well.join("drafts").join(format!("{}.txt", app.docs[1].draft_id));
            assert_eq!(std::fs::read_to_string(draft).unwrap(), "typed\n");
        }
        // A folder that went away is made again.
        let mut app = app_with_typed(&["typed\n"]);
        app.session.elsewhere = Some(dir.join("gone/away"));
        let _ = app.update(Message::Quit);
        assert!(app.session.quitting());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn whatever_the_disk_says_quitting_asks_first() {
        let kinds = [
            ErrorKind::StorageFull,
            ErrorKind::QuotaExceeded,
            ErrorKind::ReadOnlyFilesystem,
            ErrorKind::PermissionDenied,
            ErrorKind::NotFound,
        ];
        for why in kinds {
            let mut app = app_with_typed(&["typed\n"]);
            app.session.broken = Some(why);
            let _ = app.update(Message::Quit);
            assert!(matches!(app.banner(), Banner::Unkept(k, false) if k == why), "{why:?}");
            assert!(!app.session.quitting());
        }
        // Nothing to lose: it quits, whatever becomes of the session.
        let mut app = app_with_typed(&[""]);
        app.session.broken = Some(ErrorKind::StorageFull);
        let _ = app.update(Message::Quit);
        assert!(app.unkept.is_none());
    }

    /// The notice opens with the keyboard on Cancel: Enter, for who did not
    /// read it, stays and loses nothing.
    #[test]
    fn enter_on_the_notice_of_what_would_be_lost_stays() {
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::core::{clipboard, mouse};
        use cosmic::iced::futures::{StreamExt, executor::block_on};
        use cosmic::iced::keyboard::{Event as Keys, Key, Location, Modifiers, key};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::runtime::{Action, task};
        use cosmic::iced::{Event, Size};

        let size = Size::new(1000.0, 700.0);
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = block_on(new).expect("tiny-skia renderer");
        let mut cache = Cache::default();
        let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _in = tokio.enter();
        // The one with something to lose in front, and behind another.
        // And over the notice of a save that failed, which stood in its place.
        for (texts, before) in [(&["typed\n"][..], false), (&["", "typed\n"][..], false), (&["typed\n"][..], true)] {
            let mut app = app_with_typed(texts);
            app.session.broken = Some(ErrorKind::StorageFull);
            if before {
                let id = app.docs[0].draft_id.clone();
                let save = app.docs[0].begin_save(Some("/proc/nothing".into())).unwrap();
                let _ = app.saved(&id, &save, Err(Arc::new(ErrorKind::StorageFull.into())));
                assert!(matches!(app.banner(), Banner::Unsaved(_)));
                cache = UserInterface::build(app.view(), size, cache, &mut renderer).into_cache();
            }
            let asked = app.update(Message::Quit);
            assert!(matches!(app.banner(), Banner::Unkept(_, false)));
            let mut messages = Vec::new();
            let mut ui = UserInterface::build(app.view(), size, cache, &mut renderer);
            if let Some(mut stream) = task::into_stream(asked) {
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                while let std::task::Poll::Ready(Some(action)) = stream.poll_next_unpin(&mut cx) {
                    if let Action::Widget(mut operation) = action {
                        ui.operate(&renderer, operation.as_mut());
                    }
                }
            }
            let press = |key: Key, code, text: Option<&str>| {
                Event::Keyboard(Keys::KeyPressed {
                    key: key.clone(),
                    modified_key: key,
                    physical_key: key::Physical::Code(code),
                    location: Location::Standard,
                    modifiers: Modifiers::empty(),
                    text: text.map(Into::into),
                    repeat: false,
                })
            };
            // A letter first: it is not the text's any more.
            let letter = press(Key::Character("x".into()), key::Code::KeyX, Some("x"));
            let enter = press(Key::Named(key::Named::Enter), key::Code::Enter, None);
            let _ = ui.update(&[letter, enter], mouse::Cursor::Unavailable, &mut renderer, &mut clipboard::Null, &mut messages);
            cache = ui.into_cache();
            assert!(matches!(messages[..], [Message::Stay]), "{} tabs: {messages:?}", texts.len());
            let _ = app.update(Message::Stay);
            assert!(!app.session.quitting() && !matches!(app.banner(), Banner::Unkept(..)));
            assert_eq!(app.doc().text(), "typed\n");
        }
    }

    #[test]
    fn it_never_says_that_what_is_not_kept_is() {
        let mut app = app_with_typed(&["typed\n"]);
        let dir = std::env::temp_dir().join(format!("lume-edit-says-{}", std::process::id()));
        app.session.elsewhere = Some(dir.clone());
        let save = app.docs[0].begin_save(Some("/proc/nothing".into())).unwrap();
        let _ = app.update(Message::Quit);
        let _ = app.update(Message::StillSaving);
        assert!(matches!(app.banner(), Banner::Leaving));
        // Typed meanwhile, and that does not fit.
        let _ = app.update(Message::Session(session::Msg::Written(u64::MAX, Err(ErrorKind::StorageFull))));
        assert!(matches!(app.banner(), Banner::Unkept(ErrorKind::StorageFull, true)));
        // The save fails too: it stays, and a save later on does not quit.
        app.session.broken = Some(ErrorKind::StorageFull);
        let id = app.docs[0].draft_id.clone();
        let _ = app.saved(&id, &save, Err(Arc::new(ErrorKind::StorageFull.into())));
        assert!(matches!(app.banner(), Banner::Unkept(ErrorKind::StorageFull, false)));
        assert!(!app.leaving && !app.session.quitting());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The notice that quitting would lose something gives way to what comes
    /// of a save, and does not come back by itself.
    #[test]
    fn saving_is_an_answer_to_the_notice_of_quitting() {
        let dir = std::env::temp_dir().join(format!("lume-edit-answer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::fs::canonicalize(&dir).unwrap().join("note.txt");
        std::fs::write(&path, "as it was\n").unwrap();
        let asked = |texts: &[&str]| {
            let mut app = app_with_typed(texts);
            app.session.broken = Some(ErrorKind::StorageFull);
            let _ = app.update(Message::Quit);
            assert!(matches!(app.banner(), Banner::Unkept(ErrorKind::StorageFull, false)));
            app
        };
        let save_as = |app: &App, path: &Path, taken| Message::SaveTo {
            id: app.docs[0].draft_id.clone(),
            path: path.into(),
            close: false,
            taken,
        };
        let late = || Message::Session(session::Msg::Written(u64::MAX, Err(ErrorKind::StorageFull)));

        // Save As on the disk that is full: it says why, and still quits only
        // after asking.
        let mut app = asked(&["typed\n"]);
        let to = path.with_file_name("other.txt");
        let _ = app.update(save_as(&app, &to, false));
        let id = app.docs[0].draft_id.clone();
        app.docs[0].saving = None;
        let save = app.docs[0].begin_save(Some(to.clone())).unwrap();
        let _ = app.saved(&id, &save, Err(Arc::new(ErrorKind::StorageFull.into())));
        assert!(matches!(app.banner(), Banner::Unsaved(u) if u.path == to));
        // The draft that is tried then does not fit either.
        let _ = app.update(late());
        assert!(matches!(app.banner(), Banner::Unsaved(_)));
        let _ = app.update(Message::Quit);
        assert!(matches!(app.banner(), Banner::Unkept(..)) && !app.session.quitting());

        // Save As over the file of another tab: refused, and it says so.
        let mut app = asked(&["typed\n"]);
        let _ = app.update(save_as(&app, &path, true));
        assert!(matches!(app.banner(), Banner::Unsaved(u) if u.path == path));

        // Ctrl+S on a file another program changed: it asks about that.
        let mut app = app_with_typed(&[""]);
        let mut doc = Doc::open(&app.config, path.clone()).unwrap();
        doc.tab.editor.lock().unwrap().set_changed(true);
        doc.refresh();
        app.docs = vec![doc];
        app.session.broken = Some(ErrorKind::StorageFull);
        let _ = app.update(Message::Quit);
        assert!(matches!(app.banner(), Banner::Unkept(..)));
        std::fs::write(&path, "of another program\n").unwrap();
        app.docs[0].disk_changed = true;
        let _ = app.save();
        assert!(matches!(app.banner(), Banner::SaveOver));

        // One written before the disk was full says nothing of now.
        let mut app = asked(&["typed\n"]);
        let _ = app.update(Message::Session(session::Msg::Written(1, Ok(session::Outcome::Written))));
        assert!(matches!(app.banner(), Banner::Unkept(..)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_quitting_would_lose_is_said() {
        let full = unkept_notice(ErrorKind::StorageFull, true);
        assert_eq!(full, "Still saving, and drafts can’t be kept: there’s no space left on the disk. If you quit now, unsaved changes are lost.");
        let unknown = unkept_notice(ErrorKind::NotADirectory, false);
        assert_eq!(unknown, "Drafts can’t be kept. If you quit now, unsaved changes are lost.");
    }

    #[test]
    fn closing_a_tab_takes_its_error_away_and_no_other() {
        cosmic_edit::init();
        let (mut app, _) = App::init(Core::default(), Flags { paths: Vec::new() });
        app.docs = vec![app.new_doc(), app.new_doc(), app.new_doc()];
        app.active = 0;
        for index in [0, 1] {
            let why = Arc::new(std::io::Error::from(ErrorKind::StorageFull));
            app.unsaved.push(Unsaved { tab: app.docs[index].draft_id.clone(), path: "/a".into(), why });
        }
        let stays = app.docs[0].draft_id.clone();
        let _ = app.force_close_tab(1);
        assert_eq!(app.unsaved.iter().map(|unsaved| &unsaved.tab).collect::<Vec<_>>(), [&stays]);
    }

    #[test]
    fn the_notice_names_the_files_and_says_why() {
        let file = |name: &str, kind| (PathBuf::from("/tmp").join(name), kind);
        let one = [file("a.png", ErrorKind::InvalidData)];
        assert_eq!(unread_notice(&one), "“a.png” can’t be opened: it isn’t UTF-8 text.");
        let five: Vec<_> = ["a", "b", "c", "d", "e"].map(|n| file(n, ErrorKind::InvalidData)).into();
        assert_eq!(unread_notice(&five), "5 files can’t be opened: “a”, “b”, “c” and 2 more.");
        let unsaved = |kind| unsaved_notice(Path::new("/etc/hosts"), &std::io::Error::from(kind));
        assert_eq!(unsaved(ErrorKind::PermissionDenied), "“hosts” wasn’t saved: you don’t have permission to write it.");
        assert_eq!(unsaved(ErrorKind::StorageFull), "“hosts” wasn’t saved: there’s no space left on the disk.");
        // Never the system's words, whatever it was.
        for kind in [ErrorKind::BrokenPipe, ErrorKind::TimedOut, ErrorKind::Other] {
            assert_eq!(unsaved(kind), "“hosts” wasn’t saved: something went wrong while writing it.");
            let unread = unread_notice(&[file("a.csv", kind)]);
            assert_eq!(unread, "“a.csv” can’t be opened: something went wrong while reading it.");
        }
        let io = unsaved_notice(Path::new("/etc/hosts"), &std::io::Error::from_raw_os_error(5));
        assert_eq!(io, "“hosts” wasn’t saved: something went wrong while writing it.");
        let ours = unsaved_notice(Path::new("/etc/hosts"), &Refusal::Changed.into());
        assert_eq!(ours, "“hosts” wasn’t saved: another program changed it meanwhile.");
    }
}
