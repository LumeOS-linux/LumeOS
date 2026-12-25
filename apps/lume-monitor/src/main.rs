// SPDX-License-Identifier: GPL-3.0-only
//! lume Monitor: what runs on the machine and what it takes, in a window of
//! its own, after macOS Tahoe's Activity Monitor. A table of apps or
//! processes under a toolbar with a tab for each resource, and the machine's
//! graphs under it.
//!
//! - One process for the session, resident with no window: the bar's pill
//!   (or `lume-monitor open|toggle`) maps a window over a warm process, never
//!   a cold start. Hidden it costs nothing: the sampler
//!   (`lume_shell_core::proctable`, a thread) and the palette watch run only
//!   while the window is up, or for the moment `warm` asks for. Minimized, or
//!   on a desktop that is not shown, the theme is not watched and the sampler
//!   is paused: nothing is read until it is seen again.
//! - Requests arrive on the QML app's socket (link.rs), so the pill reaches
//!   this app unchanged.
//! - The table's model (table.rs) is apart from its drawing (grid.rs); the
//!   numbers become text once a reading, not once a frame.
//! - Quitting asks an app's windows to close, then sends SIGTERM; SIGKILL only
//!   by Force Quit in the dialog. The signals are scripts/procmon.py's to send
//!   (`proctable::quit`), which has the only list of what may not be ended.
//! - The toolbar is the window's glass (`lume_ui::sidebar`): the compositor's
//!   blur under it, as clear as Settings says; the rest is opaque.
//! - The window's frame is the app's, as in the other LumeOS apps: a strip on
//!   top with the traffic lights and the window menu's `⌄`. Its close, as the
//!   compositor's (Super+Q), only hides.

mod chart;
mod fmt;
mod foot;
mod grid;
mod icons;
mod link;
mod look;
mod nevoa;
mod over;
mod table;
mod text;

use std::any::TypeId;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::font::Weight;
use cosmic::iced::keyboard::{self, Key as Pressed, key::Named};
use cosmic::iced::widget::scrollable::AbsoluteOffset;
use cosmic::iced::widget::{pin, scrollable, stack};
use cosmic::iced::{self, Alignment, Color, Event as IcedEvent, Length, Padding, Point, Size, Subscription, event, window};
use cosmic::widget::{self, Space, container, mouse_area};
use cosmic::{ApplicationExt, Element, executor};
use lume_shell_core::proctable::{self, Id, Sample, What};
use lume_shell_core::{hypr, procmon};
use lume_ui::palette::Palette;
use lume_ui::symbol::{Symbol, sym};
use lume_ui::window_state::Mode;
use lume_ui::{glass, lights, shell, sidebar, unified, virtual_list};

use link::Verb;
use look::Look;
use over::Dialog;
use table::{Field, Key, Scope, Tab, Table, Target};

const APP_ID: &str = "org.lumeos.Monitor";
/// The approved design's window; it opens at it each time.
const SIZE: Size = Size::new(965.0, 660.0);
/// The toolbar still fits, and some rows over the foot.
const MIN_SIZE: Size = Size::new(920.0, 420.0);
/// How long `warm` keeps the sampler on.
const WARM_HOLD: Duration = Duration::from_millis(1500);
/// After a request to quit, before the table is read again.
const SETTLE: Duration = Duration::from_millis(350);
/// Asked to quit this long ago and still there: it does not answer.
const DEAF: Duration = Duration::from_secs(3);
/// The strip's parts, from the window's left edge.
const TITLE_X: f32 = 103.0;
const ACTIONS_X: f32 = 209.0;
const TABS_GAP: f32 = 12.0;
const SEARCH_W: f32 = 175.0;
const ACTION_GLYPH: f32 = 14.5;
/// What holds a dialog: the keyboard goes round its buttons and no others.
const DIALOG: &str = "dialog";
/// The window opens on numbers this old at most, or on none.
const STALE: Duration = Duration::from_secs(5);

/// Already up, maybe buried or on another desktop: bring it to the desktop
/// being looked at, focus it and put it on top, in one dispatch so the three
/// steps keep their order (monitor-app.qml `raise()`).
const RAISE: &str = "function() local ws = hl.get_active_workspace() \
for _, w in ipairs(hl.get_windows()) do if w.class == 'org.lumeos.Monitor' then \
local sel = 'address:' .. w.address \
if ws and w.workspace and w.workspace.id ~= ws.id then \
hl.dispatch(hl.dsp.window.move({window=sel, workspace=ws.id, follow=false})) end \
hl.dispatch(hl.dsp.focus({window=sel})) \
hl.dispatch(hl.dsp.window.alter_zorder({mode='top', window=sel})) end end end";

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let word = std::env::args().nth(1).unwrap_or_else(|| "open".into());
    // prewarm (the shell, after boot): start hidden when nobody runs it.
    let prewarm = word == "prewarm";
    let verb = if prewarm { Some(Verb::Ping) } else { Verb::parse(&word) };
    let Some(verb) = verb else {
        eprintln!("usage: lume-monitor [open|toggle|prewarm|warm|close|status|quit]");
        std::process::exit(2);
    };

    match link::send(verb) {
        Ok(Some(status)) => {
            println!("{status}");
            return Ok(());
        }
        Ok(None) => return Ok(()),
        Err(_) => {}
    }
    match verb {
        Verb::Close | Verb::Quit => return Ok(()),
        Verb::Status => std::process::exit(1),
        Verb::Ping if !prewarm => return Ok(()),
        _ => {}
    }

    let lock = match link::claim() {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            // Another launch is starting it: wait for it to answer, then ask.
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if link::send(verb).is_ok() {
                    break;
                }
            }
            return Ok(());
        }
        Err(err) => {
            eprintln!("lume-monitor: start lock: {err}");
            std::process::exit(1);
        }
    };
    let listener = match link::bind() {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("lume-monitor: socket: {err}");
            std::process::exit(1);
        }
    };

    let settings = Settings::default().no_main_window(true).exit_on_close(false);
    let start = match verb {
        Verb::Ping => Start::Hidden,
        Verb::Warm => Start::Warm,
        _ => Start::Shown,
    };
    let flags = Flags { listener, lock, start };
    sidebar::init(APP_ID);
    cosmic::app::run::<App>(lume_ui::settings(settings), flags)
}

/// How the process comes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Shown,
    /// prewarm: resident, no window and no sampler. Nobody is about to look.
    Hidden,
    /// warm (the pointer on the bar's pill): no window, one reading.
    Warm,
}

struct Flags {
    listener: UnixListener,
    lock: File,
    start: Start,
}

#[derive(Debug, Clone)]
enum Message {
    Link(Verb),
    Look(Box<Palette>),
    /// A reading of the sampler of this epoch.
    Sample(u64, Arc<Sample>),
    Icons(icons::Found),
    /// Who keeps the machine awake. None: it could not be told.
    Awake(Option<HashSet<u32>>),
    WarmEnd(u64),
    Focus(window::Id, bool),
    Mode(window::Id, Mode),
    Resized(window::Id, Size),
    Scale(window::Id, f32),
    CloseRequested(window::Id),
    /// Whether the window can be seen: not minimized, on a desktop shown.
    Seen(bool),
    Lights(lights::Event),
    WindowMenu,
    Drag,
    Zoom,
    Tab(Tab),
    /// Tab: the next tab or the one before; in a dialog, its buttons.
    TabBy(isize),
    Menu(bool),
    MenuLit(Option<Scope>),
    Scope(Scope),
    Order(Field),
    Range(virtual_list::Update),
    Select(Option<Key>),
    Toggle(Key),
    Step(isize),
    /// The selected app opened or closed with the arrows.
    Unfold(bool),
    /// The dialog on the selected row, or on the one given.
    Details(Option<Key>),
    AskQuit,
    Quit(bool),
    /// What came of a request to quit.
    Quitted(Arc<str>, Result<(), String>),
    ReadNow,
    CloseDialog,
    Enter,
    /// Escape: closes what is on top.
    Escape,
    Search(String),
    FocusSearch,
    SearchFocus(bool),
    /// A character typed with the search not focused starts one.
    Type(String),
    Moment(Option<(Point, f64)>),
    Heat(Option<(Point, f64)>),
    Core(Option<(Point, usize)>),
    Noop,
}

struct App {
    core: Core,
    look: Look,
    /// The capsules', from settings.json: read when the theme is.
    material: glass::Material,
    lights: lights::State,
    table: Table,
    list: virtual_list::State,
    icons: icons::Icons,
    history: foot::History,
    drawn: foot::Drawn,
    /// The sampler, while the window is up or a warm hold lasts.
    sampler: Option<proctable::Handle>,
    /// Bumped on each start and stop of the sampler: a late reading from an
    /// earlier one is dropped.
    epoch: u64,
    /// When the last reading came.
    read_at: Option<Instant>,
    /// Asked who keeps the machine awake, and not answered yet.
    awake_asked: bool,
    win: Option<window::Id>,
    size: Size,
    scale: f32,
    focused: bool,
    /// As the compositor last said of it.
    mode: Mode,
    /// False while minimized or on another desktop: the sampler is paused.
    seen: bool,
    warm_gen: u64,
    /// The menu under the title, and the row of it under the pointer.
    menu: Option<Option<Scope>>,
    dialog: Option<Dialog>,
    hover: Option<foot::Hover>,
    /// The keys go to the search.
    searching: bool,
    /// Where each app asked to quit started, and when it was first asked.
    asked: HashMap<Id, Instant>,
    search_id: widget::Id,
    list_id: widget::Id,
    listener: Arc<Mutex<Option<UnixListener>>>,
    _lock: File,
}

impl cosmic::Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        // Tab is this app's: the next tab, or a dialog's next button. Enter
        // must never be a button's of the bar.
        core.set_keyboard_nav(false);
        let mut app = App {
            core,
            look: Look::new(lume_ui::theme::current(), false),
            material: glass::Material::current(),
            lights: lights::State::default(),
            table: Table::default(),
            list: virtual_list::State::new(24),
            icons: icons::Icons::default(),
            history: foot::History::default(),
            drawn: foot::Drawn::default(),
            sampler: None,
            epoch: 0,
            read_at: None,
            awake_asked: false,
            win: None,
            size: SIZE,
            scale: 1.0,
            focused: false,
            mode: Mode::default(),
            seen: true,
            warm_gen: 0,
            menu: None,
            dialog: None,
            hover: None,
            searching: false,
            asked: HashMap::new(),
            search_id: widget::Id::unique(),
            list_id: widget::Id::unique(),
            listener: Arc::new(Mutex::new(Some(flags.listener))),
            _lock: flags.lock,
        };
        let task = match flags.start {
            Start::Shown => app.show(),
            Start::Hidden => Task::none(),
            Start::Warm => app.warm(),
        };
        (app, task)
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // The strip and the page paint all of the window.
        Some(iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    fn view(&self) -> Element<'_, Message> {
        // No main window: every window goes through view_window.
        Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.win != Some(id) {
            return Space::new().into();
        }
        let look = &self.look;
        // With the frame that draws the strip, and before the bar is made.
        if look.nevoa {
            sidebar::declare_bar(id, self.focused);
        } else {
            sidebar::declare_top(id, self.strip_height(), self.focused);
        }
        let says = grid::Says {
            select: |k| Message::Select(Some(k)),
            open: |k| Message::Details(Some(k)),
            toggle: Message::Toggle,
            order: Message::Order,
            range: Message::Range,
        };
        let titles = grid::titles(&self.table, look, self.scale, &says);
        let rows = grid::rows(&self.table, &self.list, self.list_id.clone(), &self.icons, look, self.scale, says);
        // They go into the page under the titles, which are solid.
        let rows = shell::melt::melting(rows, look.bg);
        // An empty part of the table lets the selection go.
        let rows = mouse_area(container(rows).width(Length::Fill).height(Length::Fill)).on_press(Message::Select(None));
        let foot = foot::Foot {
            tab: self.table.tab,
            history: &self.history,
            system: &self.table.sample.system,
            drawn: &self.drawn,
            look,
            scale: self.scale,
            on_moment: Message::Moment,
            on_heat: Message::Heat,
            width: self.size.width,
            on_core: Message::Core,
        }
        .view();
        let body = container(widget::column::with_children(vec![titles, rows.into(), foot]))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(foot::fill(look.bg));
        let strip = if look.nevoa { self.bar() } else { self.strip() };
        let page = widget::column::with_children(vec![strip, shell::window::page(body, false, &look.palette)]);
        let mut layers: Vec<Element<'_, Message>> = vec![page.into()];
        if let Some(hover) = self.hover
            && self.dialog.is_none()
            && let Some((lines, note)) = foot::tip(self.table.tab, &self.history, &self.table.sample.system, look, hover)
        {
            layers.push(over::tip(hover.point(), lines, note, self.size.width, look));
        }
        if let Some(lit) = self.menu {
            let (menu, x, y) = if look.nevoa {
                let (x, y) = nevoa::menu_at();
                (nevoa::scopes(self.table.scope, over::MENU_W, look), x, y)
            } else {
                let menu = over::menu(self.table.scope, lit, look, Message::Scope, Message::MenuLit);
                (menu, TITLE_X - 8.0, 46.0)
            };
            let away = mouse_area(Space::new().width(Length::Fill).height(Length::Fill)).on_press(Message::Menu(false));
            layers.push(away.into());
            layers.push(pin(menu).x(x).y(y).into());
        }
        if let Some(dialog) = &self.dialog {
            let says =
                over::Says { cancel: Message::CloseDialog, quit: Message::Quit(false), force: Message::Quit(true) };
            let card = container(over::dialog(dialog, &self.icons, look, says)).id(widget::Id::new(DIALOG));
            // Nothing under it is to be pressed or scrolled.
            layers.push(if look.nevoa {
                shell::dialog::scrim(card, None, look.palette)
            } else {
                let veil = container(card).center_x(Length::Fill).center_y(Length::Fill);
                iced::widget::opaque(veil.class(foot::fill(Color::from_rgba(0.0, 0.0, 0.0, 0.18))))
            });
        }
        stack(layers).into()
    }

    /// The window is gone (libcosmic calls this on the surface's end): the
    /// state follows it.
    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::CloseRequested(id))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Link(verb) => match verb {
                Verb::Open => return self.show(),
                Verb::Toggle => {
                    return if self.win.is_some() && self.focused { self.hide() } else { self.show() };
                }
                Verb::Close => return self.hide(),
                Verb::Warm => return self.warm(),
                Verb::Quit => return iced::exit(),
                Verb::Ping | Verb::Status => {}
            },
            Message::Look(palette) => self.dress(&palette),
            Message::Sample(epoch, sample) => {
                // One under way when the window went out of sight is not
                // of the time it is back.
                if epoch == self.epoch && self.seen {
                    return self.sampled(sample);
                }
            }
            Message::Icons(found) => self.icons.put(found),
            Message::Awake(pids) => {
                self.awake_asked = false;
                // Late for a window closed or for another tab, it would be old
                // by the time it is seen.
                if self.is_awake_in_sight() {
                    self.table.set_awake(pids);
                }
            }
            Message::WarmEnd(generation) => {
                if generation == self.warm_gen && self.win.is_none() {
                    self.stop_sampler();
                }
            }
            Message::Focus(id, focused) => {
                if self.win == Some(id) {
                    self.focused = focused;
                    self.look.focused = focused;
                    self.lights.update(lights::Event::Focus(focused));
                }
            }
            Message::Mode(id, mode) => {
                if self.win == Some(id) {
                    self.mode = mode;
                    sidebar::set_fullscreen(mode.fullscreen);
                }
            }
            Message::Resized(id, size) => {
                if self.win == Some(id) {
                    self.size = size;
                }
            }
            Message::Scale(id, scale) => {
                if self.win == Some(id) && scale.is_finite() && scale > 0.0 {
                    lume_ui::scroll::set_display_scale(scale);
                    self.scale = scale;
                }
            }
            Message::Lights(event) => match self.lights.update(event) {
                // Resident: the close hides, as the compositor's does.
                Some(lights::Light::Close) => return self.hide(),
                Some(lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lights::minimize();
                }
                Some(lights::Light::Zoom) => lights::zoom(),
                None => {}
            },
            Message::WindowMenu => return shell::window::menu(self.win),
            Message::Zoom => lights::zoom(),
            Message::Drag => return self.core.drag(self.win),
            Message::CloseRequested(id) => {
                if self.win == Some(id) {
                    return self.hide();
                }
            }
            Message::Seen(seen) => {
                if self.win.is_none() || self.seen == seen {
                    return Task::none();
                }
                log::debug!("seen: {seen}");
                self.seen = seen;
                if seen {
                    // The theme is not watched meanwhile.
                    self.dress(&lume_ui::theme::current());
                } else {
                    self.table.forget_impact();
                    self.table.set_awake(None);
                }
                self.hover = None;
                if let Some(sampler) = &self.sampler {
                    sampler.pause(!seen);
                }
            }
            Message::Tab(tab) => return self.set_tab(tab),
            Message::TabBy(by) if self.dialog.is_some() => return focus_in_dialog(by),
            Message::TabBy(by) => return Task::batch([self.leave_search(), self.set_tab(self.table.tab.next(by))]),
            Message::Menu(open) => self.menu = (open && self.table.tab != Tab::Network).then_some(None),
            Message::MenuLit(lit) => {
                if self.menu.is_some() {
                    self.menu = Some(lit);
                }
            }
            Message::Scope(scope) => {
                self.menu = None;
                self.table.set_scope(scope);
                return self.to_top();
            }
            Message::Order(field) => {
                self.table.order_by(field);
                return self.to_top();
            }
            Message::Range(update) => {
                // Another first row is a scroll; more of them, a taller window.
                if update.range.start != self.list.range(self.table.rows.len()).start {
                    self.table.scrolled(Instant::now());
                }
                self.list.apply(update);
            }
            Message::Select(key) => {
                self.table.selected = key;
                return self.leave_search();
            }
            Message::Toggle(key) => {
                self.table.selected = Some(key.clone());
                self.table.toggle(&key);
            }
            Message::Step(by) => {
                if self.is_table_on_top() && self.table.step(by).is_some() {
                    return Task::batch([self.leave_search(), self.reveal()]);
                }
            }
            Message::Unfold(open) => {
                let row = self.table.selected_row().map(|i| &self.table.rows[i]);
                if self.is_table_on_top()
                    && let Some(key) = row.filter(|r| r.open == Some(!open)).map(|r| r.key.clone())
                {
                    self.table.toggle(&key);
                }
            }
            Message::Details(key) => {
                if !self.is_table_on_top() {
                    return Task::none();
                }
                if key.is_some() {
                    self.table.selected = key;
                }
                self.dialog = self.table.target().map(Dialog::Details);
                // Its columns are of more than one tab.
                self.look_at();
                return self.leave_search();
            }
            Message::AskQuit => {
                if self.is_table_on_top()
                    && let Some(target) = self.table.target().filter(|t| t.guard.is_free())
                {
                    let again = self.is_deaf(&target);
                    self.dialog = Some(Dialog::Quit { target, again });
                    return self.leave_search();
                }
            }
            Message::Quit(force) => {
                if let Some(Dialog::Quit { target, again }) = self.dialog.take() {
                    return self.quit(target, force, again);
                }
            }
            Message::Quitted(name, result) => {
                if let Err(why) = result {
                    if self.win.is_some() && self.dialog.is_none() {
                        self.menu = None;
                        self.dialog = Some(Dialog::Failed(name, why));
                        return self.leave_search();
                    }
                    return Task::none();
                }
                return cosmic::task::future(async {
                    tokio::time::sleep(SETTLE).await;
                    Message::ReadNow
                });
            }
            Message::ReadNow => {
                if let Some(sampler) = self.sampler.as_ref().filter(|_| self.seen) {
                    sampler.now();
                }
            }
            Message::CloseDialog => {
                self.dialog = None;
                self.look_at();
            }
            Message::Enter => match self.dialog {
                Some(Dialog::Quit { .. }) => return self.update(Message::Quit(false)),
                Some(_) => return self.update(Message::CloseDialog),
                // In the search it is the end of a word, not a row's.
                None if self.searching => {}
                None => return self.update(Message::Details(None)),
            },
            Message::Escape => {
                if self.menu.take().is_some() {
                } else if self.dialog.is_some() {
                    return self.update(Message::CloseDialog);
                } else if !self.table.query.is_empty() {
                    self.table.set_query(String::new());
                    return self.to_top();
                }
            }
            Message::Search(query) => {
                self.table.set_query(query);
                return self.to_top();
            }
            Message::FocusSearch => {
                if self.win.is_some() && self.dialog.is_none() {
                    self.menu = None;
                    return self.focus_search();
                }
            }
            Message::SearchFocus(on) => self.searching = on,
            Message::Type(text) => {
                if self.win.is_some() && self.is_table_on_top() {
                    let query = format!("{}{text}", self.table.query);
                    self.table.set_query(query);
                    return Task::batch([self.focus_search(), self.to_top()]);
                }
            }
            Message::Moment(at) => self.hover = at.map(|(p, t)| foot::Hover::Moment(p, t)),
            Message::Heat(at) => self.hover = at.map(|(p, t)| foot::Hover::Heat(p, t)),
            Message::Core(at) => self.hover = at.map(|(p, i)| foot::Hover::Core(p, i)),
            Message::Noop => {}
        }
        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run_with(LinkKey(self.listener.clone()), |key| {
                let listener = key.0.lock().ok().and_then(|mut l| l.take());
                serve(listener)
            })
            .map(Message::Link),
        ];
        if self.win.is_some() {
            if self.seen {
                subs.push(lume_ui::theme::subscription().map(|p| Message::Look(Box::new(p))));
            }
            // Not seen it can still be closed, from the Dock.
            subs.push(window_events());
            if hypr::is_lume_comp() {
                subs.push(Subscription::run(seen_stream).map(Message::Seen));
            }
        }
        Subscription::batch(subs)
    }
}

impl App {
    /// The toolbar: the lights, the title and what the table shows, the
    /// actions on the selected row, the tabs, the search and the window
    /// menu's `⌄`.
    fn strip(&self) -> Element<'_, Message> {
        let look = &self.look;
        let glass = glass::Look::new(look.dark, self.material);
        let lights = container(lights::view(self.lights, look.dark, Message::Lights))
            .width(TITLE_X)
            .padding(Padding { left: lights::LEFT, ..Padding::ZERO });
        let title = self.title(Length::Fixed(ACTIONS_X - TITLE_X));

        let target = self.table.target();
        let action = |glyph, on: Option<Message>| {
            let color = if on.is_some() { look.fg } else { Color { a: 0.35, ..look.fg } };
            let glyph = container(action_glyph(glyph, color)).center_x(Length::Fixed(20.0));
            glass::button(glyph, on, glass)
        };
        let free = target.as_ref().is_some_and(|t| t.guard.is_free());
        let actions = glass::group(
            vec![
                action(sym::XMARK_OCTAGON, free.then_some(Message::AskQuit)),
                action(sym::INFO_CIRCLE, target.is_some().then_some(Message::Details(None))),
            ],
            glass,
        );
        let tabs = Tab::ALL.map(|tab| {
            let on = tab == self.table.tab;
            // As wide on as off: the others stay where they are.
            let bold = text::label(tab.label(), 12.5, Weight::Semibold, if on { look.fg } else { Color::TRANSPARENT });
            let words: Element<'_, Message> = if on {
                bold.into()
            } else {
                let plain = text::label(tab.label(), 12.5, Weight::Medium, look.fg);
                stack![bold, container(plain).center_x(Length::Fill)].into()
            };
            glass::toggle_button(container(words).padding([0.0, 7.0]), on, Some(Message::Tab(tab)), glass)
        });
        let tabs = glass::capsule(widget::row::with_children(tabs), glass);

        let items: Vec<Element<'_, Message>> = vec![
            lights.into(),
            title,
            actions.into(),
            Space::new().width(TABS_GAP).into(),
            tabs.into(),
            Space::new().width(Length::Fill).into(),
            self.search(glass),
            Space::new().width(8.0).into(),
            lights::window_menu_button(look.dark, Message::WindowMenu),
            Space::new().width(14.0).into(),
        ];
        // The window's only see-through part, over the compositor's blur.
        let plate = sidebar::plate(unified::Colors::new(look.dark).strip, self.focused);
        let row = widget::row::with_children(items).height(Length::Fill).align_y(Alignment::Center);
        let line = container(Space::new()).width(Length::Fill).height(1.0 / self.scale).class(foot::fill(look.line));
        let strip = container(widget::column::with_children(vec![row.into(), line.into()]))
            .width(Length::Fill)
            .height(self.strip_height())
            .class(foot::fill(plate));
        unified::strip(strip, Message::Drag, Message::Zoom)
    }

    /// The window's name over what the table shows, which opens its menu.
    fn title(&self, width: Length) -> Element<'_, Message> {
        let look = &self.look;
        let size = if look.nevoa { nevoa::row_size() } else { 14.0 };
        let ink = if look.nevoa && !self.focused { look.sub } else { look.fg };
        let scoped = self.table.tab != Tab::Network;
        let sub = if scoped { self.table.scope.label() } else { "Interfaces" };
        let mut under: Vec<Element<'_, Message>> = vec![text::label(sub, 11.0, Weight::Normal, look.sub).into()];
        if scoped {
            under.push(text::glyph(sym::CHEVRON_DOWN, 7.5, Weight::Semibold, look.sub).into());
        }
        let under = widget::row::with_children(under).spacing(4).height(14).align_y(Alignment::Center);
        let title = container(text::label("Monitor", size, Weight::Semibold, ink)).height(18).align_y(Alignment::Center);
        let title = container(widget::column::with_children(vec![title.into(), under.into()])).width(width);
        if scoped { mouse_area(title).on_press(Message::Menu(self.menu.is_none())).into() } else { title.into() }
    }

    /// The new look's: the window's buttons at the right, and before them this
    /// app's controls with no capsule.
    fn bar(&self) -> Element<'_, Message> {
        let look = &self.look;
        let target = self.table.target();
        let action = |glyph, on: Option<Message>| {
            let ink = nevoa::action_ink(on.is_some(), look);
            nevoa::action(action_glyph(glyph, ink), on, look)
        };
        let free = target.as_ref().is_some_and(|t| t.guard.is_free());
        let actions = [
            action(sym::XMARK_OCTAGON, free.then_some(Message::AskQuit)),
            action(sym::INFO_CIRCLE, target.is_some().then_some(Message::Details(None))),
        ];
        let tabs = Tab::ALL.map(|tab| (tab.label().into(), tab == self.table.tab, Message::Tab(tab)));
        let tabs = shell::segmented::segmented(tabs.into(), look.palette).in_bar().view();
        let search = nevoa::search(self.search_row(), self.searching, nevoa::search_width(self.size.width), look);
        let search = mouse_area(search).on_press(Message::FocusSearch).into();
        nevoa::bar(self.lights, self.mode.maximized, look, self.title(Length::Fill), actions, tabs, search)
    }

    fn strip_height(&self) -> f32 {
        grid::snap(unified::STRIP_H, self.scale)
    }

    fn search(&self, glass: glass::Look) -> Element<'_, Message> {
        let pad = glass::CAPSULE_PAD;
        let field = container(self.search_row()).width(SEARCH_W - 2.0 * pad).padding([0.0, 9.0 - pad]);
        let mut glass = glass;
        if self.searching {
            glass.edge = Some(self.look.accent);
        }
        mouse_area(glass::capsule(field, glass)).on_press(Message::FocusSearch).into()
    }

    /// The magnifier and what is typed.
    fn search_row(&self) -> Element<'_, Message> {
        let look = self.look;
        let (size, on_selected, selected) = if look.nevoa {
            (lume_ui::text::px(nevoa::row_size()), look.on_accent, look.accent)
        } else {
            (12.5, look.fg, Color { a: 0.35, ..look.accent })
        };
        let style = move |_: &cosmic::Theme| widget::text_input::Appearance {
            background: Color::TRANSPARENT.into(),
            border_radius: 0.0.into(),
            border_offset: None,
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
            label_color: look.sub,
            placeholder_color: look.sub,
            selected_text_color: on_selected,
            icon_color: None,
            text_color: Some(look.fg),
            selected_fill: selected,
        };
        let input = widget::text_input::inline_input("Search", self.table.query.as_str())
            .id(self.search_id.clone())
            .on_input(Message::Search)
            .on_focus(Message::SearchFocus(true))
            .on_unfocus(Message::SearchFocus(false))
            .size(size)
            .font(cosmic::font::default())
            .style(cosmic::style::TextInput::Custom {
                active: Box::new(style),
                error: Box::new(style),
                hovered: Box::new(style),
                focused: Box::new(style),
                disabled: Box::new(style),
            })
            .padding(0)
            .width(Length::Fill);
        widget::row::with_children(vec![
            text::glyph(sym::MAGNIFYINGGLASS, 12.5, Weight::Medium, look.sub).into(),
            input.into(),
        ])
        .spacing(6)
        .align_y(Alignment::Center)
        .into()
    }

    /// Shows the window, or raises it when it is up but not in use.
    fn show(&mut self) -> Task<Message> {
        if self.win.is_some() {
            if self.focused {
                return Task::none();
            }
            return cosmic::task::future(async {
                raise().await;
                Message::Noop
            });
        }
        let (id, opened) = window::open(window::Settings {
            size: SIZE,
            min_size: Some(MIN_SIZE),
            resizable: true,
            // The frame is the strip's: no server-side one.
            decorations: false,
            transparent: false,
            exit_on_close_request: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: APP_ID.to_string(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.win = Some(id);
        self.size = SIZE;
        self.focused = false;
        self.seen = true;
        self.lights = lights::State::default();
        link::SHOWN.store(true, std::sync::atomic::Ordering::Relaxed);
        self.mode = Mode::default();
        sidebar::set_fullscreen(false);
        self.dress(&lume_ui::theme::current());
        if self.sampler.is_none() && self.read_at.is_none_or(|at| at.elapsed() > STALE) {
            self.forget();
        }
        // A warm hold's sampler stays on: the window opens on its numbers.
        self.warm_gen = self.warm_gen.wrapping_add(1);

        let mut tasks = vec![
            opened.then(|id| window::scale_factor(id).map(move |s| cosmic::Action::App(Message::Scale(id, s)))),
            self.set_window_title("Monitor".into(), id),
            self.to_top(),
        ];
        if self.sampler.is_none() {
            tasks.push(self.start_sampler());
        }
        Task::batch(tasks)
    }

    fn hide(&mut self) -> Task<Message> {
        let Some(id) = self.win.take() else {
            return Task::none();
        };
        self.focused = false;
        self.seen = true;
        link::SHOWN.store(false, std::sync::atomic::Ordering::Relaxed);
        self.stop_sampler();
        // What belongs to one opening goes back to where it started.
        self.menu = None;
        self.dialog = None;
        self.hover = None;
        self.searching = false;
        self.asked.clear();
        self.table.selected = None;
        self.table.set_query(String::new());
        self.forget();
        window::close(id)
    }

    /// The numbers and the graphs of a time that is over.
    fn forget(&mut self) {
        self.read_at = None;
        self.table.clear();
        self.history = foot::History::default();
        self.drawn = foot::Drawn::default();
    }

    fn dress(&mut self, palette: &Palette) {
        self.look = Look::new(*palette, self.focused);
        self.material = glass::Material::current();
        sidebar::reload();
    }

    /// Neither a dialog nor the menu is over it: its keys are its own.
    fn is_table_on_top(&self) -> bool {
        self.dialog.is_none() && self.menu.is_none()
    }

    /// Two readings while hidden: the window then opens on numbers read now,
    /// not on the ones the last opening left.
    fn warm(&mut self) -> Task<Message> {
        if self.win.is_some() {
            return Task::none();
        }
        self.warm_gen = self.warm_gen.wrapping_add(1);
        let generation = self.warm_gen;
        let end = cosmic::task::future(async move {
            tokio::time::sleep(WARM_HOLD).await;
            Message::WarmEnd(generation)
        });
        if self.sampler.is_some() { end } else { Task::batch([self.start_sampler(), end]) }
    }

    fn start_sampler(&mut self) -> Task<Message> {
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        let (tx, rx) = iced::futures::channel::mpsc::unbounded();
        match proctable::start(self.table.tab.look(), !self.seen, move |s| tx.unbounded_send(s).is_ok()) {
            Ok(handle) => self.sampler = Some(handle),
            Err(err) => log::error!("lume-monitor: sampler: {err}"),
        }
        iced::Task::run(rx, move |s| cosmic::Action::App(Message::Sample(epoch, s)))
    }

    /// Dropping the handle ends its thread.
    fn stop_sampler(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.sampler = None;
    }

    fn sampled(&mut self, sample: Arc<Sample>) -> Task<Message> {
        self.read_at = Some(Instant::now());
        self.history.push(&sample.system);
        let missing = self.icons.missing(&sample);
        let hold = self.dialog.is_some() || self.menu.is_some();
        self.table.take(sample, hold, Instant::now());
        if let Some(Dialog::Details(target)) = &mut self.dialog
            && let Some(now) = self.table.target().filter(|t| t.key == target.key)
        {
            *target = now;
        }
        let mut tasks = Vec::new();
        if !missing.is_empty() {
            tasks.push(cosmic::task::future(async move {
                Message::Icons(tokio::task::spawn_blocking(move || icons::find(missing)).await.unwrap_or_default())
            }));
        }
        tasks.push(self.ask_awake());
        Task::batch(tasks)
    }

    fn is_awake_in_sight(&self) -> bool {
        self.table.tab == Tab::Energy && self.win.is_some() && self.seen
    }

    fn ask_awake(&mut self) -> Task<Message> {
        if !self.is_awake_in_sight() || std::mem::replace(&mut self.awake_asked, true) {
            return Task::none();
        }
        cosmic::task::future(async {
            let pids = proctable::sleep_blockers().await;
            Message::Awake(pids.inspect_err(|err| log::debug!("lume-monitor: inhibitors: {err}")).ok())
        })
    }

    /// Tells the sampler what is in sight.
    fn look_at(&self) {
        let Some(sampler) = &self.sampler else { return };
        let mut look = self.table.tab.look();
        if matches!(self.dialog, Some(Dialog::Details(_))) {
            (look.memory, look.disk, look.gpu) = (true, true, true);
        }
        sampler.look(look);
    }

    fn set_tab(&mut self, tab: Tab) -> Task<Message> {
        if self.dialog.is_some() || tab == self.table.tab {
            return Task::none();
        }
        self.menu = None;
        self.hover = None;
        self.table.set_awake(None);
        self.table.set_tab(tab);
        self.look_at();
        Task::batch([self.to_top(), self.ask_awake()])
    }

    fn to_top(&mut self) -> Task<Message> {
        self.list.reset();
        scrollable::scroll_to(self.list_id.clone(), AbsoluteOffset { x: None, y: Some(0.0) })
    }

    /// The field tells of a press on it, not of a focus it is given.
    fn focus_search(&mut self) -> Task<Message> {
        self.searching = true;
        widget::text_input::focus(self.search_id.clone())
    }

    /// The keys go to the table, or to the dialog that opens. A letter goes
    /// back to the search.
    fn leave_search(&mut self) -> Task<Message> {
        self.searching = false;
        iced::runtime::task::widget(iced::advanced::widget::operation::focusable::unfocus())
    }

    /// Scrolls the selected row into sight.
    fn reveal(&self) -> Task<Message> {
        let row_h = grid::snap(grid::ROW_H, self.scale);
        // Clear of what the rows go into.
        let under = if self.look.nevoa { grid::snap(lume_ui::tokens::now().window.melt_h, self.scale) } else { 0.0 };
        let Some(to) = self
            .table
            .selected_row()
            .and_then(|row| self.list.reveal_under(under, row, row_h, 0.0, grid::snap(grid::EDGE, self.scale)))
        else {
            return Task::none();
        };
        scrollable::scroll_to(self.list_id.clone(), AbsoluteOffset { x: None, y: Some(to) })
    }

    /// Asked to quit a while ago, and still there.
    fn is_deaf(&self, target: &Target) -> bool {
        target.roots.iter().any(|id| self.asked.get(id).is_some_and(|at| at.elapsed() > DEAF))
    }

    fn quit(&mut self, target: Target, force: bool, again: bool) -> Task<Message> {
        // This app is resident: its quit is its window's close.
        if target.ids.iter().any(|id| id.pid == std::process::id()) {
            return self.hide();
        }
        let now = Instant::now();
        self.asked.retain(|_, at| at.elapsed() < Duration::from_secs(600));
        for id in &target.roots {
            self.asked.entry(*id).or_insert(now);
        }
        let Target { key, name, ids, roots, .. } = target;
        let what = match key {
            Key::App(_) => What::App(roots),
            Key::Process(id) => What::Process(id),
            Key::Interface(_) => return Task::none(),
        };
        cosmic::task::future(async move {
            // An app closes by its windows, so it can ask about unsaved work;
            // one that did not is told to end.
            if !force && !again && close_windows(&ids).await {
                return Message::Quitted(name, Ok(()));
            }
            Message::Quitted(name, proctable::quit(what, force).await)
        })
    }
}

/// An action of the toolbar's, in either look.
fn action_glyph<'a>(glyph: Symbol, color: Color) -> lume_ui::text::Text<'a> {
    text::glyph(glyph, ACTION_GLYPH, Weight::Medium, color)
}

/// Asks the windows of these processes to close: false when none was asked.
async fn close_windows(ids: &[Id]) -> bool {
    let windows = match procmon::read_windows().await {
        Ok(windows) => windows,
        Err(err) => {
            log::warn!("lume-monitor: windows not read: {err}");
            return false;
        }
    };
    let mut any = false;
    for w in &windows {
        // Checked after the windows were read: a pid that is still the
        // process of the table was it then, and the window is its own.
        if !owner(w.pid.into(), ids).is_some_and(Id::is_running) {
            continue;
        }
        if procmon::default_dry_run() {
            log::warn!("dry run: window {} not closed", w.address);
            any = true;
        } else {
            any |= procmon::close_window(&w.address).await;
        }
    }
    any
}

fn owner(pid: i64, ids: &[Id]) -> Option<Id> {
    ids.iter().copied().find(|id| i64::from(id.pid) == pid)
}

/// Brings the window that is up to the desktop looked at, in front and focused.
async fn raise() {
    if !hypr::is_lume_comp() {
        return hypr::dispatch(RAISE).await;
    }
    let steps = match lume_wm::lume_comp::snapshot().await {
        Ok(wm) => wm.bring_here(APP_ID, std::process::id()),
        Err(err) => return log::warn!("lume-monitor: windows not read: {err}"),
    };
    for step in steps {
        if let Err(err) = lume_wm::lume_comp::send_action(step).await {
            log::warn!("lume-monitor: not brought to the front: {err}");
        }
    }
}

/// The socket server, keyed by type alone: it runs once for the process.
struct LinkKey(Arc<Mutex<Option<UnixListener>>>);

impl Hash for LinkKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        TypeId::of::<LinkKey>().hash(state);
    }
}

fn serve(listener: Option<UnixListener>) -> std::pin::Pin<Box<dyn cosmic::iced::futures::Stream<Item = Verb> + Send>> {
    match listener {
        Some(listener) => Box::pin(link::serve(listener)),
        None => Box::pin(cosmic::iced::futures::stream::pending()),
    }
}

/// Whether the window can be seen, each time that changes. Only while the
/// window is up: lume-comp then says every change of its windows and desktops,
/// and nothing between two.
fn seen_stream() -> impl cosmic::iced::futures::Stream<Item = bool> {
    cosmic::iced::stream::channel(4, move |mut out: cosmic::iced::futures::channel::mpsc::Sender<bool>| async move {
        use cosmic::iced::futures::SinkExt;

        let mut rx = lume_wm::lume_comp::subscribe();
        let mut last = true;
        while rx.changed().await.is_ok() {
            let seen = seen_in(&rx.borrow_and_update());
            if seen != last {
                last = seen;
                if out.send(seen).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// Before it is mapped nothing is known of the window: it counts as seen.
fn seen_in(wm: &lume_wm::WmState) -> bool {
    wm.window_of_app(APP_ID, std::process::id()).is_none_or(|w| wm.is_shown(w))
}

/// The window's size, scale, focus and close, and its keys. Only while it is
/// up.
fn window_events() -> Subscription<Message> {
    event::listen_with(|ev, status, id| match ev {
        IcedEvent::Window(window::Event::Focused) => Some(Message::Focus(id, true)),
        IcedEvent::Window(window::Event::Unfocused) => Some(Message::Focus(id, false)),
        IcedEvent::Window(window::Event::Resized(size)) => Some(Message::Resized(id, size)),
        IcedEvent::Window(window::Event::Rescaled(scale)) => Some(Message::Scale(id, scale)),
        // The compositor's close (Super+Q): libcosmic hands on_close_requested
        // only the surface's end, never this request.
        IcedEvent::Window(window::Event::CloseRequested) => Some(Message::CloseRequested(id)),
        IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, text, .. }) => {
            key_pressed(&key, modifiers, repeat, text.as_deref(), status == event::Status::Ignored)
        }
        IcedEvent::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Window(
            event::wayland::WindowEvent::WindowState(state),
        ))) => Some(Message::Mode(id, Mode::from_state(state))),
        _ => None,
    })
}

/// What a key does. `ignored`: nothing with the focus took it, neither the
/// search nor a dialog's button.
fn key_pressed(key: &Pressed, modifiers: keyboard::Modifiers, repeat: bool, text: Option<&str>, ignored: bool) -> Option<Message> {
    let plain = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
    match key.as_ref() {
        Pressed::Named(Named::Escape) => Some(Message::Escape),
        Pressed::Named(Named::ArrowDown) if plain => Some(Message::Step(1)),
        Pressed::Named(Named::ArrowUp) if plain => Some(Message::Step(-1)),
        Pressed::Named(Named::ArrowRight) if plain && ignored => Some(Message::Unfold(true)),
        Pressed::Named(Named::ArrowLeft) if plain && ignored => Some(Message::Unfold(false)),
        Pressed::Named(Named::PageDown) if plain => Some(Message::Step(12)),
        Pressed::Named(Named::PageUp) if plain => Some(Message::Step(-12)),
        Pressed::Named(Named::Tab) if ignored && plain => Some(Message::TabBy(if modifiers.shift() { -1 } else { 1 })),
        Pressed::Named(Named::Delete) if ignored && !repeat && plain => Some(Message::AskQuit),
        // A button with the focus took it: Enter on Cancel only cancels.
        Pressed::Named(Named::Enter) if ignored && !repeat && plain => Some(Message::Enter),
        Pressed::Character("f") if modifiers.control() => Some(Message::FocusSearch),
        _ if ignored && plain => text
            .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
            .map(|t| Message::Type(t.to_string())),
        _ => None,
    }
}

/// The focus goes to the dialog's next button, or to the one before, and
/// never to what is behind it.
fn focus_in_dialog(by: isize) -> Task<Message> {
    use iced::advanced::widget::operation::{focusable, scoped};
    if by < 0 {
        iced::runtime::task::widget(scoped(widget::Id::new(DIALOG), focusable::focus_previous()))
    } else {
        iced::runtime::task::widget(scoped(widget::Id::new(DIALOG), focusable::focus_next()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_seen_unless_minimized_or_on_a_desktop_not_shown() {
        use lume_wm::{WmState, WmWindow, WmWorkspace};
        let desktop = |id, output: &str, active| WmWorkspace { id, output: output.into(), active, ..Default::default() };
        let mut wm = WmState {
            // The same numbers on both screens.
            workspaces: vec![desktop(1, "A", true), desktop(2, "A", false), desktop(1, "B", false), desktop(2, "B", true)],
            ..Default::default()
        };
        assert!(seen_in(&wm), "not mapped yet");
        wm.windows = vec![WmWindow { app_id: APP_ID.into(), workspace_id: 1, output: "A".into(), ..Default::default() }];
        assert!(seen_in(&wm));
        wm.windows[0].minimized = true;
        assert!(!seen_in(&wm));
        wm.windows[0].minimized = false;
        wm.windows[0].workspace_id = 2;
        assert!(!seen_in(&wm));
        wm.windows[0].output = "B".into();
        assert!(seen_in(&wm));
    }

    #[test]
    fn enter_and_delete_are_the_windows_only_when_no_button_took_them() {
        let press = |key: Named, ignored| key_pressed(&Pressed::Named(key), keyboard::Modifiers::empty(), false, None, ignored);
        assert!(matches!(press(Named::Enter, true), Some(Message::Enter)));
        assert!(matches!(press(Named::Delete, true), Some(Message::AskQuit)));
        // Force Quit with the focus is pressed by Enter: that is all of it.
        assert!(press(Named::Enter, false).is_none());
        assert!(press(Named::Delete, false).is_none());
        assert!(key_pressed(&Pressed::Named(Named::Enter), keyboard::Modifiers::empty(), true, None, true).is_none(), "held");
    }

    #[test]
    fn tab_is_the_next_tab_and_shift_the_one_before() {
        let tab = |modifiers| key_pressed(&Pressed::Named(Named::Tab), modifiers, false, None, true);
        assert!(matches!(tab(keyboard::Modifiers::empty()), Some(Message::TabBy(1))));
        assert!(matches!(tab(keyboard::Modifiers::SHIFT), Some(Message::TabBy(-1))));
        assert!(tab(keyboard::Modifiers::CTRL).is_none());
    }

    #[test]
    fn the_smallest_window_has_room_for_the_strip_and_some_rows() {
        assert!(MIN_SIZE.width <= SIZE.width && MIN_SIZE.height <= SIZE.height);
        let rows = MIN_SIZE.height - unified::STRIP_H - grid::TITLES_H - foot::HEIGHT;
        assert!(rows >= 6.0 * grid::ROW_H, "{rows}");
        // The widest tab's columns leave a name some room.
        for tab in Tab::ALL {
            let columns: f32 = tab.columns().iter().map(|c| c.width + 1.0).sum();
            assert!(MIN_SIZE.width - columns >= 220.0, "{tab:?}");
        }
    }
}
