// SPDX-License-Identifier: GPL-3.0-only
//! lume-term: the lume terminal.
//!
//! The backend is COSMIC Terminal's, used as a library (fork
//! third_party/cosmic-term, branch lume-lib): terminal emulation
//! (alacritty_terminal), the renderer widget (`terminal_box`), color schemes,
//! shortcuts and the config the COSMIC Terminal settings write
//! (com.system76.CosmicTerm), so font and colors chosen there apply here too.
//! Everything on screen around the terminal is ours: a header bar with the
//! new-tab button, the title (one tab) or Ghostty-style tabs (several), and
//! the close button; Ghostty-style find floating over the terminal
//! (Ctrl+Shift+F), searching as you type, with a match counter; Ptyxis-style
//! preferences (Ctrl+, or the menu button), see `prefs`.
//!
//!   lume-term [-w DIR] [-e COMMAND ARGS...]

mod menu;
mod palettes;
mod prefs;

use std::any::TypeId;
use std::collections::HashMap;
use std::sync::Mutex;

use alacritty_terminal::{event::Event as TermEvent, term, tty};
use cosmic::app::{Core, Settings, Task};
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet, CosmicConfigEntry};
use cosmic::iced::advanced::graphics::text::font_system;
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Physical};
use cosmic::iced::{self, Event, Length, Limits, Subscription, clipboard, event, futures::SinkExt, stream};
use cosmic::widget::menu::key_bind::KeyBind;
use cosmic::widget::{self, pane_grid, segmented_button};
use cosmic::{Application, ApplicationExt, Element, action, executor};
use cosmic_term::config::{self as tconfig, ColorSchemeKind, Config};
use cosmic_term::menu::MenuState;
use cosmic_term::terminal_box::cursor_anim::CursorAnimation;
use cosmic_term::{Action, Terminal, TerminalPaneGrid, shortcuts, terminal_box::terminal_box};
use tokio::sync::mpsc;

/// The COSMIC Terminal config this frontend reads (font, colors, shortcuts).
const COSMIC_TERM_ID: &str = "com.system76.CosmicTerm";
const NEW_TAB_TITLE: &str = "Terminal";
/// The selection: white on GNOME's blue (Adwaita's, as in the kitty themes),
/// in both modes, instead of the cells' colors swapped.
const SELECTION_FG: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
const SELECTION_BG: (u8, u8, u8) = (0x35, 0x84, 0xE4);

type TermTx = mpsc::UnboundedSender<(pane_grid::Pane, segmented_button::Entity, TermEvent)>;

fn main() -> cosmic::iced::Result {
    let startup_options = parse_args();

    tty::setup_env();
    // Same as COSMIC Terminal: better compatibility than its own TERM.
    unsafe { std::env::set_var("TERM", "xterm-256color") };
    cosmic_term::localize::localize();

    let (config_handler, config) = match cosmic_config::Config::new(COSMIC_TERM_ID, tconfig::CONFIG_VERSION) {
        Ok(handler) => {
            let config = Config::get_entry(&handler).unwrap_or_else(|(errs, config)| {
                log::info!("errors loading config: {errs:?}");
                config
            });
            (Some(handler), config)
        }
        Err(err) => {
            log::error!("failed to create config handler: {err}");
            (None, Config::default())
        }
    };

    let settings = Settings::default()
        .theme(config.app_theme.theme())
        .size_limits(Limits::NONE.min_width(360.0).min_height(180.0));
    // Text the size of GNOME's, interface at its own size.
    let settings = lume_ui::settings(settings);
    let flags = Flags {
        config,
        config_handler,
        startup_options: Some(startup_options),
        term_config: term::Config { scrolling_history: 100_000, ..Default::default() },
    };
    cosmic::app::run::<App>(settings, flags)
}

/// `-w DIR` / `--working-directory DIR`, then `-e`/`--command`/`--` and the
/// program with its arguments.
fn parse_args() -> tty::Options {
    let mut args = std::env::args().skip(1);
    let mut working_directory = None;
    let mut program: Option<String> = None;
    let mut program_args = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-w" | "--working-directory" => working_directory = args.next().map(Into::into),
            "-e" | "--command" | "--" => {
                program = args.next();
                program_args.extend(args.by_ref());
            }
            _ => log::warn!("ignored argument {arg:?}"),
        }
    }
    tty::Options {
        shell: program.map(|p| tty::Shell::new(p, program_args)),
        working_directory,
        ..Default::default()
    }
}

/// The COSMIC Terminal shortcuts this frontend handles. The others are left
/// out of the map on purpose: the terminal widget swallows every key in it, so
/// an unhandled one would reach neither the app nor the shell.
fn handled(action: &Action) -> bool {
    matches!(
        action,
        Action::Copy
            | Action::CopyOrSigint
            | Action::Paste
            | Action::SelectAll
            | Action::TabNew
            | Action::TabNewNoProfile
            | Action::TabClose
            | Action::TabNext
            | Action::TabPrev
            | Action::TabActivate0
            | Action::TabActivate1
            | Action::TabActivate2
            | Action::TabActivate3
            | Action::TabActivate4
            | Action::TabActivate5
            | Action::TabActivate6
            | Action::TabActivate7
            | Action::TabActivate8
            | Action::ZoomIn
            | Action::ZoomOut
            | Action::ZoomReset
            | Action::WindowClose
            | Action::Find
            | Action::Settings
    )
}

fn key_binds(config: &Config) -> HashMap<KeyBind, Action> {
    shortcuts::ShortcutsConfig::new(config.shortcuts_custom.clone())
        .key_binds()
        .into_iter()
        .filter(|(_, action)| handled(action))
        .collect()
}

/// A Font for the family `name`; families are leaked once each (iced fonts
/// need a static name).
fn term_font(name: &str) -> iced::Font {
    static NAMES: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap();
    let name = match names.iter().find(|n| **n == name) {
        Some(n) => *n,
        None => {
            let n: &'static str = Box::leak(name.to_string().into_boxed_str());
            names.push(n);
            n
        }
    };
    iced::Font::with_name(name)
}

/// The cursor's animations: kitty's trail and a fading blink, or with the
/// shell's animations off (settings.json `shell_animations`) a plain blink.
/// Read once, at start.
fn cursor_animation() -> CursorAnimation {
    let path = format!("{}/.config/lumeos/settings.json", std::env::var("HOME").unwrap_or_default());
    let animations = std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .and_then(|settings| settings.get("shell_animations")?.as_bool())
        .unwrap_or(true);
    if animations { CursorAnimation::Full } else { CursorAnimation::Blink }
}

fn set_monospace_family(name: &str) {
    font_system().write().unwrap().raw().db_mut().set_monospace_family(name);
}

pub struct Flags {
    config: Config,
    config_handler: Option<cosmic_config::Config>,
    startup_options: Option<tty::Options>,
    term_config: term::Config,
}

#[derive(Clone, Debug)]
pub enum Message {
    TermEventTx(TermTx),
    TermEvent(pane_grid::Pane, segmented_button::Entity, TermEvent),
    Key(Modifiers, Physical, Key),
    Config(Box<Config>),
    /// The system theme (or its mode) changed.
    SystemTheme,
    TabNew,
    TabActivate(segmented_button::Entity),
    TabClose(Option<segmented_button::Entity>),
    Copy,
    CopyOrSigint,
    Paste,
    PasteValue(String),
    SelectAll,
    Zoom(i8),
    ContextMenu(pane_grid::Pane, Option<MenuState>),
    LaunchUrl(String),
    Modifiers(Modifiers),
    /// The window got the keyboard back: the terminal widget dropped its
    /// focus when it lost it, and only we can hand it back.
    WindowFocused,
    /// The window lost the keyboard: a focus-out report for the terminals.
    WindowUnfocused,
    Drag,
    WindowClose,
    Find(bool),
    FindValue(String),
    FindNext,
    FindPrevious,
    /// A press on the find card outside its controls.
    FindFocus,
    PrefsOpen,
    Prefs(prefs::PrefsMsg),
    /// An animation frame.
    Frame,
    MenuToggle,
    MenuClose,
    /// A menu item: closes the menu, then does its message.
    FromMenu(Box<Message>),
}

pub struct App {
    core: Core,
    config: Config,
    pane_model: TerminalPaneGrid,
    term_tx: Option<TermTx>,
    themes: HashMap<(String, ColorSchemeKind), alacritty_terminal::term::color::Colors>,
    /// Every palette (COSMIC's, Ptyxis', the custom ones).
    palettes: Vec<palettes::Palette>,
    show_all_palettes: bool,
    /// The palette being made or edited in the preferences.
    draft: Option<prefs::Draft>,
    key_binds: HashMap<KeyBind, Action>,
    startup_options: Option<tty::Options>,
    term_config: term::Config,
    terminal_id: widget::Id,
    cursor_animation: CursorAnimation,
    /// Whether the window has the keyboard: the terminals heard a focus-out
    /// (DECSET 1004) when it left, and hear a focus-in with the focus back.
    window_focused: bool,
    title: String,
    modifiers: Modifiers,
    find: bool,
    find_value: String,
    find_id: widget::Id,
    /// (current, total) for the find counter; total stops at FIND_COUNT_MAX.
    find_count: Option<(usize, usize)>,
    config_handler: Option<cosmic_config::Config>,
    /// The preferences dialog, when open, and its page.
    prefs: Option<prefs::Page>,
    prefs_anim: Option<lume_ui::Anim>,
    /// The terminal font, for previews (palette cards).
    term_font: iced::Font,
    menu: bool,
    menu_anim: Option<lume_ui::Anim>,
    find_anim: Option<lume_ui::Anim>,
    /// A tab switch's motion: the pill, the names, the terminal's entrance.
    tab_motion: lume_ui::TabMotion,
    font_names: Vec<String>,
}

/// Counting stops here ("1000+"): the scrollback holds up to 100 000 lines.
const FIND_COUNT_MAX: usize = 1000;

/// Matches of `value` in the whole scrollback, and which one the selection
/// (the current match) is, 1-based.
fn count_matches(terminal: &Terminal, value: &str) -> Option<(usize, usize)> {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Direction, Line, Point};
    use alacritty_terminal::term::search::{RegexIter, RegexSearch};
    let mut regex = RegexSearch::new(value).ok()?;
    let term = terminal.term.lock();
    let current = term.selection.as_ref().and_then(|s| s.to_range(&term)).map(|r| r.start);
    let start = Point::new(Line(-(term.history_size() as i32)), Column(0));
    let end = Point::new(Line(term.screen_lines() as i32 - 1), Column(term.columns() - 1));
    let mut total = 0;
    let mut index = 0;
    for m in RegexIter::new(start, end, Direction::Right, &term, &mut regex) {
        total += 1;
        if Some(*m.start()) == current {
            index = total;
        }
        if total >= FIND_COUNT_MAX {
            break;
        }
    }
    Some((index, total))
}

impl App {
    fn color_scheme_kind(&self) -> ColorSchemeKind {
        self.config.color_scheme_kind(self.core.system_theme())
    }

    fn active_terminal(&self) -> Option<&Mutex<Terminal>> {
        let tabs = self.pane_model.active()?;
        tabs.data::<Mutex<Terminal>>(tabs.active())
    }

    /// Keyboard to the find field while it is open, else to the terminal.
    /// The active terminal is told it has the focus (a focus-in report, once,
    /// for a program that asked for them), as COSMIC Terminal does. Call it
    /// with no terminal locked.
    fn focus_terminal(&self) -> Task<Message> {
        if self.window_focused {
            self.pane_model.update_terminal_focus();
        }
        if self.find {
            widget::text_input::focus(self.find_id.clone())
        } else {
            widget::text_input::focus(self.terminal_id.clone())
        }
    }

    /// Once (marked in org.lumeos.Term): lume's palettes replace COSMIC
    /// Terminal's default ones (or none) as the palette of each mode. A
    /// palette chosen later in the preferences stays.
    fn adopt_lume_palettes(&mut self) {
        let Ok(own) = cosmic_config::Config::new(Self::APP_ID, 1) else { return };
        if own.get::<bool>("lume_palettes").unwrap_or(false) {
            return;
        }
        let Some(handler) = self.config_handler.clone() else { return };
        let default = |name: &str, cosmic: &str| name.is_empty() || name == cosmic;
        if default(&self.config.syntax_theme_dark, tconfig::COSMIC_THEME_DARK)
            && let Err(err) = self.config.set_syntax_theme_dark(&handler, palettes::LUME_DARK.to_string())
        {
            log::warn!("failed to save the dark palette: {err}");
        }
        if default(&self.config.syntax_theme_light, tconfig::COSMIC_THEME_LIGHT)
            && let Err(err) = self.config.set_syntax_theme_light(&handler, palettes::LUME_LIGHT.to_string())
        {
            log::warn!("failed to save the light palette: {err}");
        }
        if let Err(err) = own.set("lume_palettes", true) {
            log::warn!("failed to mark the palettes adopted: {err}");
        }
    }

    fn close_window(&self) -> Task<Message> {
        match self.core.main_window_id() {
            Some(id) => iced::window::close(id),
            None => iced::exit(),
        }
    }

    fn find_step(&mut self, forwards: bool) -> Task<Message> {
        self.find_count = None;
        if !self.find_value.is_empty() {
            let value = self.find_value.clone();
            let count = self.active_terminal().and_then(|t| {
                let mut terminal = t.lock().unwrap();
                terminal.search(&value, forwards);
                count_matches(&terminal, &value)
            });
            self.find_count = count;
        }
        self.focus_terminal()
    }

    fn update_title(&mut self) -> Task<Message> {
        let title = self
            .pane_model
            .active()
            .and_then(|tabs| tabs.text(tabs.active()).map(str::to_string))
            .unwrap_or_else(|| NEW_TAB_TITLE.to_string());
        self.title = title.clone();
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    fn new_tab(&mut self) -> Task<Message> {
        let Some(tx) = self.term_tx.clone() else {
            log::warn!("new tab before the terminal event channel");
            return Task::none();
        };
        let kind = self.color_scheme_kind();
        let fallback = match kind {
            ColorSchemeKind::Dark => tconfig::COSMIC_THEME_DARK,
            ColorSchemeKind::Light => tconfig::COSMIC_THEME_LIGHT,
        };
        let Some(colors) = self
            .themes
            .get(&self.config.syntax_theme(kind, None))
            .or_else(|| self.themes.get(&(fallback.to_string(), kind)))
            .copied()
        else {
            log::error!("no terminal color scheme found");
            return Task::none();
        };
        let mut options = self.startup_options.take().unwrap_or_default();
        if options.working_directory.is_none() && self.config.tab_new_inherit_working_directory {
            options.working_directory =
                self.active_terminal().and_then(|t| t.lock().unwrap().working_directory());
        }
        let pane = self.pane_model.focused();
        let Some(tabs) = self.pane_model.active_mut() else { return Task::none() };
        let entity = tabs.insert().text(NEW_TAB_TITLE).closable().activate().id();
        match Terminal::new(pane, entity, tx, self.term_config.clone(), options, &self.config, colors, None, None) {
            Ok(mut terminal) => {
                use cosmic::iced::advanced::graphics::text::cosmic_text::Color as TextColor;
                let rgb = |(r, g, b): (u8, u8, u8)| TextColor::rgb(r, g, b);
                terminal.selection_colors = Some((rgb(SELECTION_FG), rgb(SELECTION_BG)));
                terminal.set_config(&self.config, kind, &self.themes);
                tabs.data_set::<Mutex<Terminal>>(entity, Mutex::new(terminal));
            }
            Err(err) => {
                log::error!("failed to open terminal: {err}");
                tabs.remove(entity);
            }
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    fn close_tab(&mut self, entity: Option<segmented_button::Entity>) -> Task<Message> {
        let Some(tabs) = self.pane_model.active_mut() else { return Task::none() };
        let entity = entity.unwrap_or_else(|| tabs.active());
        if entity == tabs.active()
            && let Some(position) = tabs.position(entity)
        {
            if position > 0 {
                tabs.activate_position(position - 1);
            } else {
                tabs.activate_position(position + 1);
            }
        }
        tabs.remove(entity);
        if tabs.iter().next().is_none() {
            return self.close_window();
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    fn activate_nth(&mut self, n: usize) -> Task<Message> {
        if let Some(tabs) = self.pane_model.active_mut() {
            let entity = tabs.iter().nth(n);
            if let Some(entity) = entity {
                tabs.activate(entity);
            }
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    fn step_tab(&mut self, forward: bool) -> Task<Message> {
        let Some(tabs) = self.pane_model.active() else { return Task::none() };
        let len = tabs.iter().count();
        let pos: usize = tabs.position(tabs.active()).map(Into::into).unwrap_or(0);
        let next = if forward { (pos + 1) % len } else { (pos + len - 1) % len };
        self.activate_nth(next)
    }

    fn run_action(&mut self, action: Action) -> Task<Message> {
        match action {
            Action::Copy => self.update(Message::Copy),
            Action::CopyOrSigint => self.update(Message::CopyOrSigint),
            Action::Paste => self.update(Message::Paste),
            Action::SelectAll => self.update(Message::SelectAll),
            Action::TabNew | Action::TabNewNoProfile => self.new_tab(),
            Action::TabClose => self.close_tab(None),
            Action::TabNext => self.step_tab(true),
            Action::TabPrev => self.step_tab(false),
            Action::TabActivate0 => self.activate_nth(0),
            Action::TabActivate1 => self.activate_nth(1),
            Action::TabActivate2 => self.activate_nth(2),
            Action::TabActivate3 => self.activate_nth(3),
            Action::TabActivate4 => self.activate_nth(4),
            Action::TabActivate5 => self.activate_nth(5),
            Action::TabActivate6 => self.activate_nth(6),
            Action::TabActivate7 => self.activate_nth(7),
            Action::TabActivate8 => self.activate_nth(8),
            Action::ZoomIn => self.update(Message::Zoom(1)),
            Action::ZoomOut => self.update(Message::Zoom(-1)),
            Action::ZoomReset => self.update(Message::Zoom(0)),
            Action::WindowClose => self.close_window(),
            Action::Find => self.update(Message::Find(true)),
            Action::Settings => self.update(Message::PrefsOpen),
            _ => Task::none(),
        }
    }

    /// Find, Ghostty style: a card floating at the terminal's top right.
    /// Enter searches up the scrollback, Shift+Enter down. Only the card
    /// takes the mouse; the rest of the layer lets it through to the terminal.
    fn find_bar(&self) -> Element<'_, Message> {
        let shift = self.modifiers.contains(Modifiers::SHIFT);
        let input = widget::text_input::search_input("Find…", &self.find_value)
            .id(self.find_id.clone())
            .on_input(Message::FindValue)
            .on_submit(move |_| if shift { Message::FindNext } else { Message::FindPrevious })
            .width(Length::Fixed(300.0));
        let count = match self.find_count {
            Some((i, n)) if n >= FIND_COUNT_MAX => format!("{i}/{n}+"),
            Some((i, n)) => format!("{i}/{n}"),
            None => "0/0".to_string(),
        };
        let row = widget::row::with_children(vec![
            input.into(),
            widget::container(lume_ui::text::body(count))
                .padding([0, 8])
                .class(cosmic::style::Container::Custom(Box::new(|theme| {
                    let mut c: iced::Color = theme.cosmic().on_bg_color().into();
                    c.a *= 0.6;
                    cosmic::iced::widget::container::Style { text_color: Some(c), ..Default::default() }
                })))
                .into(),
            lume_ui::header_icon("go-up-symbolic", Some(Message::FindPrevious)),
            lume_ui::header_icon("go-down-symbolic", Some(Message::FindNext)),
            lume_ui::header_icon("window-close-symbolic", Some(Message::Find(false))),
        ])
        .spacing(2)
        .align_y(iced::Alignment::Center);
        let card = widget::container(row)
            .padding(8)
            .class(cosmic::style::Container::Custom(Box::new(|theme| {
                let cosmic = theme.cosmic();
                let mut edge: iced::Color = cosmic.on_bg_color().into();
                edge.a = 0.14;
                cosmic::iced::widget::container::Style {
                    background: Some(iced::Background::Color(cosmic.primary(theme.transparent).base.into())),
                    text_color: Some(cosmic.on_bg_color().into()),
                    icon_color: Some(cosmic.on_bg_color().into()),
                    border: iced::Border { radius: lume_ui::tokens::RADIUS_GROUP.into(), width: 1.0, color: edge },
                    shadow: iced::Shadow {
                        color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                        offset: iced::Vector::new(0.0, 4.0),
                        blur_radius: 16.0,
                    },
                    ..Default::default()
                }
            })));
        let card = widget::mouse_area(card).interaction(iced::mouse::Interaction::Idle).on_press(Message::FindFocus);
        let p = self.find_anim.map(|a| a.value()).unwrap_or(1.0);
        widget::container(lume_ui::appear(card, p, -6.0, 0.97))
            .padding([10, 14])
            .width(Length::Fill)
            .align_x(iced::Alignment::End)
            .into()
    }

    fn with_terminal(&self, pane: pane_grid::Pane, entity: segmented_button::Entity, f: impl FnOnce(&mut Terminal)) {
        if let Some(tabs) = self.pane_model.panes.get(pane)
            && let Some(terminal) = tabs.data::<Mutex<Terminal>>(entity)
        {
            f(&mut terminal.lock().unwrap());
        }
    }

    fn on_term_event(&mut self, pane: pane_grid::Pane, entity: segmented_button::Entity, event: TermEvent) -> Task<Message> {
        match event {
            TermEvent::ClipboardLoad(term::ClipboardType::Clipboard, callback) => {
                return clipboard::read().map(move |data| {
                    callback(&data.unwrap_or_default());
                    action::none()
                });
            }
            TermEvent::ClipboardStore(term::ClipboardType::Clipboard, data) => return clipboard::write(data),
            TermEvent::ColorRequest(index, f) => self.with_terminal(pane, entity, |t| {
                let text = f(t.effective_color(index));
                t.input_no_scroll(text.into_bytes());
            }),
            TermEvent::PtyWrite(text) => self.with_terminal(pane, entity, |t| t.input_no_scroll(text.into_bytes())),
            TermEvent::TextAreaSizeRequest(f) => self.with_terminal(pane, entity, |t| {
                let text = f(t.size().into());
                t.input_no_scroll(text.into_bytes());
            }),
            TermEvent::Title(title) => {
                if let Some(tabs) = self.pane_model.panes.get_mut(pane) {
                    let overridden = tabs
                        .data::<Mutex<Terminal>>(entity)
                        .is_some_and(|t| t.lock().unwrap().tab_title_override.is_some());
                    if !overridden {
                        tabs.text_set(entity, title);
                    }
                }
                return self.update_title();
            }
            TermEvent::ResetTitle => {
                if let Some(tabs) = self.pane_model.panes.get_mut(pane) {
                    tabs.text_set(entity, NEW_TAB_TITLE);
                }
                return self.update_title();
            }
            TermEvent::MouseCursorDirty | TermEvent::Wakeup => self.with_terminal(pane, entity, |t| t.needs_update = true),
            TermEvent::Exit => return self.close_tab(Some(entity)),
            _ => {}
        }
        Task::none()
    }
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Term";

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
        set_monospace_family(&flags.config.font_name);
        let all_palettes = palettes::all(&flags.config);
        let app = App {
            core,
            key_binds: key_binds(&flags.config),
            term_font: term_font(&flags.config.font_name),
            config: flags.config,
            pane_model: TerminalPaneGrid::new(segmented_button::ModelBuilder::default().build()),
            term_tx: None,
            themes: palettes::themes(&all_palettes),
            palettes: all_palettes,
            show_all_palettes: false,
            draft: None,
            startup_options: flags.startup_options,
            term_config: flags.term_config,
            terminal_id: widget::Id::unique(),
            cursor_animation: cursor_animation(),
            window_focused: true,
            title: NEW_TAB_TITLE.to_string(),
            modifiers: Modifiers::empty(),
            find: false,
            find_value: String::new(),
            find_id: widget::Id::unique(),
            find_count: None,
            config_handler: flags.config_handler,
            prefs: None,
            font_names: prefs::monospace_families(),
            prefs_anim: None,
            menu: false,
            menu_anim: None,
            find_anim: None,
            tab_motion: lume_ui::TabMotion::new(0, 1, lume_ui::anim::shell_animations()),
        };
        let mut app = app;
        app.adopt_lume_palettes();
        (app, Task::none())
    }

    // The mode (dark, light) changed: the open terminals take the other
    // palette at once; the header, tabs and menus follow the theme by
    // themselves. libcosmic calls these before it stores the new theme, so
    // the palette is picked in a message that comes after.
    fn system_theme_update(&mut self, _keys: &[&'static str], _theme: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        cosmic::task::message(Message::SystemTheme)
    }

    fn system_theme_mode_update(
        &mut self,
        _keys: &[&'static str],
        _mode: &cosmic::cosmic_theme::ThemeMode,
    ) -> Task<Message> {
        cosmic::task::message(Message::SystemTheme)
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.prefs.map(|page| self.prefs_view(page))
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.menu {
            return self.update(Message::MenuClose);
        }
        if self.prefs.is_some() {
            return self.prefs_update(prefs::PrefsMsg::Close);
        }
        if self.find {
            return self.update(Message::Find(false));
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.update_body(message);
        self.track_tab();
        task
    }
    fn view(&self) -> Element<'_, Message> {
        let space_xxs = self.core.system_theme().cosmic().spacing.space_xxs;
        let pane = self.pane_model.focused();
        let Some(tabs) = self.pane_model.active() else {
            return widget::Space::new().width(Length::Fill).height(Length::Fill).into();
        };

        // The tabs' capsule across the header, a lone tab too, with the
        // new-tab button beside it (macOS Tahoe's Finder); the header takes
        // the terminal's own background, so they read as one surface.
        let active = tabs.active();
        let now = std::time::Instant::now();
        let center = lume_ui::header_tabs(
            tabs.iter()
                .enumerate()
                .map(|(i, entity)| lume_ui::HeaderTab {
                    label: tabs.text(entity).unwrap_or(NEW_TAB_TITLE),
                    active: entity == active,
                    glow: self.tab_motion.name(i, now),
                    on_select: Message::TabActivate(entity),
                    on_close: Message::TabClose(Some(entity)),
                })
                .collect(),
            self.tab_motion.edges(now),
        );
        let background = tabs
            .data::<Mutex<Terminal>>(active)
            .map(|t| {
                let t = t.lock().unwrap();
                let [r, g, b, _] = t.metadata_set[t.default_attrs().metadata].bg.as_rgba();
                iced::Color::from_rgb8(r, g, b)
            })
            .unwrap_or_else(|| self.core.system_theme().cosmic().bg_color().into());
        // No close button: windows close with the Hyprland shortcut. No
        // menu button either: the menu opens on a right click.
        let row = widget::row::with_children(vec![
            center,
            lume_ui::header_round_button(lume_ui::icons::add(), false, Message::TabNew),
        ])
        .spacing(lume_ui::tokens::TAB_ADD_GAP)
        .align_y(iced::Alignment::Center);
        let header = lume_ui::header_bar_compact(row.into(), Message::Drag, background);

        let mut column = widget::column::with_capacity(2).push(header);
        if let Some(terminal) = tabs.data::<Mutex<Terminal>>(tabs.active()) {
            let terminal: Element<'_, Message> = terminal_box(terminal, &self.key_binds)
                .id(self.terminal_id.clone())
                .on_context_menu(move |menu| Message::ContextMenu(pane, menu))
                .on_open_hyperlink(Some(Box::new(Message::LaunchUrl)))
                .on_window_focused(|| Message::WindowFocused)
                .on_window_unfocused(|| Message::WindowUnfocused)
                .cursor_animation(self.cursor_animation)
                // Opaque: no alpha of its own (COSMIC Terminal's opacity is
                // not used), white in the light mode.
                .opacity(1.0)
                .padding(space_xxs)
                .show_headerbar(true)
                .into();
            // A switch brings the new terminal in from the side it was
            // reached by, on the terminal's own background (as the header).
            let entrance = lume_ui::tab_entrance(terminal, self.tab_motion.content(now), move |_| background);
            let terminal: Element<'_, Message> = widget::container(entrance)
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| widget::container::Style {
                    background: Some(iced::Background::Color(background)),
                    ..Default::default()
                })))
                .into();
            column = column.push(if self.find {
                iced::widget::Stack::with_children(vec![terminal, self.find_bar()])
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
            } else {
                terminal
            });
        }
        if self.menu {
            return iced::widget::Stack::with_children(vec![column.into(), self.menu_view()])
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }
        column.into()
    }

    fn subscription(&self) -> Subscription<Message> {
        struct TermEvents;
        struct ConfigWatch;
        // Frames only while something animates.
        let animating = self.prefs_anim.is_some()
            || self.menu_anim.is_some()
            || self.find_anim.is_some()
            || self.tab_motion.running(std::time::Instant::now());
        Subscription::batch([
            if animating { iced::window::frames().map(|_| Message::Frame) } else { Subscription::none() },
            event::listen_with(|event, _status, _window| match event {
                Event::Keyboard(KeyEvent::KeyPressed { key, physical_key, modifiers, .. }) => {
                    Some(Message::Key(modifiers, physical_key, key))
                }
                Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => Some(Message::Modifiers(modifiers)),
                _ => None,
            }),
            Subscription::run_with(TypeId::of::<TermEvents>(), |_| {
                stream::channel(100, |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    output.send(Message::TermEventTx(tx)).await.unwrap();
                    while let Some((pane, entity, event)) = rx.recv().await {
                        output.send(Message::TermEvent(pane, entity, event)).await.unwrap();
                    }
                    panic!("terminal event channel closed");
                })
            }),
            cosmic_config::config_subscription(TypeId::of::<ConfigWatch>(), COSMIC_TERM_ID.into(), tconfig::CONFIG_VERSION)
                .map(|update| Message::Config(Box::new(update.config))),
        ])
    }
}

impl App {
    fn update_body(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TermEventTx(tx) => {
                let first = self.term_tx.is_none();
                self.term_tx = Some(tx);
                if first {
                    return self.new_tab();
                }
            }
            Message::TermEvent(pane, entity, event) => return self.on_term_event(pane, entity, event),
            Message::Key(_, _, _) if self.prefs.is_some() || self.menu => {}
            Message::Key(modifiers, physical, key) => {
                let hit = self
                    .key_binds
                    .iter()
                    .find(|(bind, _)| bind.matches(modifiers, &key, Some(&physical)))
                    .map(|(_, action)| *action);
                // With the find field focused, editing keys belong to it.
                let editing = matches!(
                    hit,
                    Some(Action::Copy | Action::CopyOrSigint | Action::Paste | Action::SelectAll)
                );
                if let Some(action) = hit
                    && !(self.find && editing)
                {
                    return self.run_action(action);
                }
            }
            Message::Config(config) => {
                if *config != self.config {
                    self.config = *config;
                    return self.config_applied();
                }
            }
            Message::SystemTheme => return self.config_applied(),
            Message::TabNew => return self.new_tab(),
            Message::TabActivate(entity) => {
                if let Some(tabs) = self.pane_model.active_mut() {
                    tabs.activate(entity);
                }
                return Task::batch([self.update_title(), self.focus_terminal()]);
            }
            Message::TabClose(entity) => return self.close_tab(entity),
            Message::Copy => {
                let text = self.active_terminal().and_then(|t| t.lock().unwrap().term.lock().selection_to_string());
                if let Some(text) = text {
                    return Task::batch([clipboard::write(text), self.focus_terminal()]);
                }
            }
            Message::CopyOrSigint => {
                let copied = self.active_terminal().and_then(|t| {
                    let mut terminal = t.lock().unwrap();
                    let mut term = terminal.term.lock();
                    if let Some(text) = term.selection_to_string() {
                        term.selection = None;
                        drop(term);
                        terminal.needs_update = true;
                        return Some(text);
                    }
                    drop(term);
                    // 0x03 is ^C
                    terminal.input_scroll(b"\x03".as_slice());
                    None
                });
                if let Some(text) = copied {
                    return Task::batch([clipboard::write(text), self.focus_terminal()]);
                }
            }
            Message::Paste => {
                return clipboard::read().map(|value| match value {
                    Some(value) => action::app(Message::PasteValue(value)),
                    None => action::none(),
                });
            }
            Message::PasteValue(value) => {
                if let Some(t) = self.active_terminal() {
                    t.lock().unwrap().paste(value);
                }
                return self.focus_terminal();
            }
            Message::SelectAll => {
                if let Some(t) = self.active_terminal() {
                    t.lock().unwrap().select_all();
                }
            }
            Message::Zoom(step) => {
                let kind = self.color_scheme_kind();
                if let Some(t) = self.active_terminal() {
                    let mut terminal = t.lock().unwrap();
                    let adj = match step {
                        0 => 0,
                        s => terminal.zoom_adj().saturating_add(s),
                    };
                    terminal.set_zoom_adj(adj);
                    terminal.set_config(&self.config, kind, &self.themes);
                }
            }
            Message::ContextMenu(pane, _menu) => {
                // The main menu (the header has no button for it): forget
                // what the right press recorded, the menu is ours.
                if let Some(tabs) = self.pane_model.panes.get(pane)
                    && let Some(t) = tabs.data::<Mutex<Terminal>>(tabs.active())
                {
                    t.lock().unwrap().context_menu = None;
                }
                self.menu_set(true);
            }
            Message::Modifiers(modifiers) => self.modifiers = modifiers,
            // As COSMIC Terminal does. Without it the widget stays unfocused
            // after any trip of the keyboard elsewhere (focus follows the
            // mouse here), and a click cannot fix it while the program asked
            // for mouse reports (Claude Code does): the widget passes such a
            // click to the program and does not take the focus.
            // The focus-in report goes with it (focus_terminal); with the menu
            // or the preferences open it waits for them to close, as in
            // COSMIC Terminal with its context drawer.
            Message::WindowFocused => {
                self.window_focused = true;
                if self.prefs.is_none() && !self.menu {
                    return self.focus_terminal();
                }
            }
            Message::WindowUnfocused => {
                self.window_focused = false;
                self.pane_model.unfocus_all_terminals();
            }
            Message::Drag => return self.drag(),
            Message::WindowClose => return self.close_window(),
            Message::Find(open) => {
                if open && !self.find {
                    self.find_anim = Some(lume_ui::Anim::open(200));
                }
                self.find = open;
                if open {
                    // A selection seeds the search, as in COSMIC Terminal.
                    let selection = self
                        .active_terminal()
                        .and_then(|t| t.lock().unwrap().term.lock().selection_to_string());
                    if let Some(text) = selection {
                        self.find_value = text;
                    }
                    if !self.find_value.is_empty() {
                        return self.find_step(false);
                    }
                } else {
                    self.find_value.clear();
                    self.find_count = None;
                }
                return self.focus_terminal();
            }
            Message::FindValue(value) => {
                // Searching as you type: a new value starts again from the
                // bottom, upwards (the terminal resets the match on change).
                self.find_value = value;
                if self.find_value.is_empty() {
                    self.find_count = None;
                    if let Some(t) = self.active_terminal() {
                        let mut terminal = t.lock().unwrap();
                        terminal.term.lock().selection = None;
                        terminal.needs_update = true;
                    }
                } else {
                    return self.find_step(false);
                }
            }
            Message::FindNext => return self.find_step(true),
            Message::FindFocus => return self.focus_terminal(),
            Message::PrefsOpen => return self.prefs_open(prefs::Page::Appearance),
            Message::Frame => {
                self.prefs_frame();
                let menu = self.menu;
                self.menu_frame();
                if self.find_anim.is_some_and(|a| !a.running()) {
                    self.find_anim = None;
                }
                // The menu is gone only now: the view's root changed back
                // from the stack, so the terminal widget is a new, unfocused
                // one (the focus given when the close began went to the old).
                if menu && !self.menu {
                    return self.focus_terminal();
                }
            }
            Message::MenuToggle => self.menu_set(!self.menu),
            Message::MenuClose => {
                self.menu_set(false);
                return self.focus_terminal();
            }
            Message::FromMenu(msg) => {
                self.menu_set(false);
                return match *msg {
                    // "Keyboard Shortcuts": the dialog on that page.
                    Message::Prefs(prefs::PrefsMsg::Page(page)) => self.prefs_open(page),
                    msg => self.update(msg),
                };
            }
            Message::Prefs(msg) => return self.prefs_update(msg),
            Message::FindPrevious => return self.find_step(false),
            Message::LaunchUrl(url) => {
                let _ = std::process::Command::new("xdg-open")
                    .arg(url)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
        }
        Task::none()
    }


    /// Tells the tab motion which tab is active now (a switch slides).
    fn track_tab(&mut self) {
        let Some(tabs) = self.pane_model.active() else { return };
        let active = tabs.active();
        let index = tabs.iter().position(|e| e == active).unwrap_or(0);
        let count = tabs.iter().count();
        self.tab_motion.sync(index, count, std::time::Instant::now());
    }
}
