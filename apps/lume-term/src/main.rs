// SPDX-License-Identifier: GPL-3.0-only
//! lume-term: LumeOS Terminal.
//!
//! Built on the COSMIC Terminal library backend (`alacritty_terminal`,
//! `terminal_box`, `TerminalPaneGrid`, `CursorAnimation`, `com.system76.CosmicTerm`),
//! paired with a cohesive LumeOS chrome:
//! - 3 chrome modes (`Tabs` 38 px, `Minimal` 34 px, `Sidebar` 220 px floating)
//! - Curated sober LumeOS palettes + live `lume_ui::theme::subscription()`
//! - Split panes with crisp 1 px dividers, live padding (8..=24 px) & opacity (65..=100 %)
//! - Optional 24 px bottom status bar
//! - Ghostty-style floating find overlay (`Ctrl+Shift+F`)
//! - LumeOS Preferences sheet (`Ctrl+,`) persisted atomically to `~/.config/lumeos/term.json`
//!
//!   lume-term [-w DIR] [-e COMMAND ARGS...]

mod lume;
mod menu;
mod nevoa;
mod palettes;
mod prefs;
mod tab_dnd;
mod trace;

use std::any::TypeId;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::{event::Event as TermEvent, term, tty};
use cosmic::app::{Core, Settings, Task};
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet, CosmicConfigEntry};
use cosmic::iced::advanced::graphics::text::cosmic_text::Color as TextColor;
use cosmic::iced::advanced::graphics::text::font_system;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Physical};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    self, Alignment, Background, Border, Color, Event, Length, Limits, Shadow, Subscription, Vector, clipboard, event,
    futures::SinkExt, stream,
};
use cosmic::widget::menu::key_bind::KeyBind;
use cosmic::widget::{self, PaneGrid, pane_grid, segmented_button};
use cosmic::{Application, ApplicationExt, Element, action, executor};
use cosmic_term::config::{self as tconfig, AppTheme, ColorSchemeKind, Config};
use cosmic_term::menu::MenuState;
use cosmic_term::terminal_box::cursor_anim::CursorAnimation;
use cosmic_term::{Action, Terminal, TerminalPaneGrid, shortcuts, terminal_box::terminal_box};
use tokio::sync::mpsc;

use lume::{ChromeMode, TermChrome, TermPrefs};

/// The COSMIC Terminal config this frontend reads (font, colors, shortcuts).
const COSMIC_TERM_ID: &str = "com.system76.CosmicTerm";
const NEW_TAB_TITLE: &str = "Terminal";
/// Selection highlight: white on LumeOS blue.
const SELECTION_FG: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
const SELECTION_BG: (u8, u8, u8) = (0x0A, 0x84, 0xFF);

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

    let lume_prefs = TermPrefs::load();
    let lume_settings = StartupLumeSettings::load();
    let mut settings = Settings::default()
        // Keep opaque while blur & transparency are locked OFF so winit emits a
        // full-window wl_surface opaque_region and Hyprland can occlusion-cull.
        .transparent(false)
        .size_limits(Limits::NONE.min_width(420.0).min_height(220.0));
    if config.app_theme != AppTheme::System {
        settings = settings.theme(config.app_theme.theme());
    }
    // Text the size of GNOME's, interface at its own size.
    let settings = apply_lume_settings(settings, lume_settings.text_scale);
    if nevoa::on() {
        lume_ui::sidebar::init(<App as Application>::APP_ID);
    }
    let flags = Flags {
        config,
        config_handler,
        startup_options: Some(startup_options),
        term_config: term::Config {
            scrolling_history: 100_000,
            default_cursor_style: lume_prefs.cursor_style.to_alacritty(),
            ..Default::default()
        },
        lume_prefs,
        lume_settings,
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
            | Action::PaneSplitVertical
            | Action::PaneSplitHorizontal
            | Action::PaneFocusLeft
            | Action::PaneFocusRight
            | Action::PaneFocusUp
            | Action::PaneFocusDown
            | Action::PaneToggleMaximized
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

/// Startup values read once from `~/.config/lumeos/settings.json` so
/// `lume-term` avoids re-opening and re-parsing the file multiple times before
/// the first window appears.
#[derive(Clone, Debug, PartialEq)]
struct StartupLumeSettings {
    text_scale: Option<f32>,
    accent: Option<Color>,
    shell_opacity: f32,
    blur_enabled: bool,
    shell_animations: bool,
}

impl Default for StartupLumeSettings {
    fn default() -> Self {
        Self {
            text_scale: None,
            accent: None,
            shell_opacity: 1.0,
            blur_enabled: false,
            shell_animations: true,
        }
    }
}

impl StartupLumeSettings {
    fn path() -> PathBuf {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
            .join("lumeos/settings.json")
    }

    fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .map(|raw| Self::parse(&raw))
            .unwrap_or_default()
    }

    fn parse(raw: &str) -> Self {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Self::default();
        };
        let text_scale = val
            .get("ui_font_size")
            .and_then(|v| v.as_f64())
            .filter(|px| px.is_finite())
            .map(|px| (px.clamp(10.5, 18.0) as f32) / 13.0);
        let accent = val.get("accent").and_then(|v| v.as_str()).and_then(parse_hex_color);
        let shell_opacity =
            val.get("shell_opacity").and_then(|v| v.as_f64()).map_or(lume_ui::tokens::shell::OPACITY, |o| o.clamp(0.5, 1.0) as f32);
        let blur_enabled = val.get("blur_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
        let shell_animations = val.get("shell_animations").and_then(|v| v.as_bool()).unwrap_or(true);
        Self { text_scale, accent, shell_opacity, blur_enabled, shell_animations }
    }

    fn cursor_animation(&self) -> CursorAnimation {
        if self.shell_animations { CursorAnimation::Full } else { CursorAnimation::Blink }
    }

    fn initial_palette(&self, dark: bool) -> lume_ui::palette::Palette {
        let accent = self.accent.unwrap_or_else(|| lume_ui::theme::accent(None, dark));
        lume_ui::palette::Palette::new_with_blur(dark, accent, self.shell_opacity, self.blur_enabled)
    }
}

fn parse_hex_color(s: &str) -> Option<Color> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let v = |i: usize, n: usize| u8::from_str_radix(h.get(i..i + n)?, 16).ok();
    match h.len() {
        6 => Some(Color::from_rgb8(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
        3 => Some(Color::from_rgb8(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)),
        _ => None,
    }
}

/// Same text-scale setup as `lume_ui::settings()`, reusing the `ui_font_size`
/// already parsed by [`StartupLumeSettings::load`] instead of re-reading
/// `settings.json`.
fn apply_lume_settings(settings: Settings, saved_scale: Option<f32>) -> Settings {
    if let Some(scale) = saved_scale {
        cosmic::font::set_text_scale(scale * 13.0 / 14.0);
        lume_ui::text::set_scale(scale);
    } else if let Some(cosmic_scale) = lume_ui::gnome_text_scale() {
        cosmic::font::set_text_scale(cosmic_scale);
        lume_ui::text::set_scale(cosmic_scale * 14.0 / 13.0);
    }
    settings.scale_factor(1.0)
}

fn set_monospace_family_if_changed(
    fs: &mut cosmic::iced::advanced::graphics::text::cosmic_text::FontSystem,
    name: &str,
) -> bool {
    use cosmic::iced::advanced::graphics::text::cosmic_text::Family;
    if fs.db().family_name(&Family::Monospace) == name {
        return false;
    }
    fs.db_mut().set_monospace_family(name);
    true
}

fn set_monospace_family(name: &str) {
    use cosmic::iced::advanced::graphics::text::cosmic_text::Family;
    let fs = font_system();
    if fs.read().unwrap().db().family_name(&Family::Monospace) == name {
        return;
    }
    let mut guard = fs.write().unwrap();
    set_monospace_family_if_changed(guard.raw(), name);
}

pub struct Flags {
    config: Config,
    config_handler: Option<cosmic_config::Config>,
    startup_options: Option<tty::Options>,
    term_config: term::Config,
    lume_prefs: TermPrefs,
    lume_settings: StartupLumeSettings,
}

#[derive(Clone, Debug)]
pub enum Message {
    TermEventTx(TermTx),
    TermEvent(pane_grid::Pane, segmented_button::Entity, TermEvent),
    Key(Modifiers, Physical, Key),
    Config(Box<Config>),
    /// Live LumeOS theme/accent/mode update from `lume_ui::theme::subscription()`.
    Look(lume_ui::palette::Palette),
    /// The system theme (or its mode) changed.
    SystemTheme,
    TabNew,
    TabActivate(segmented_button::Entity),
    TabClose(Option<segmented_button::Entity>),
    TabDragStart(pane_grid::Pane, segmented_button::Entity),
    TabDragEnd,
    /// Dropped on the tab at this place.
    TabDrop(usize, Option<tab_dnd::TabTransfer>),
    /// Something dragged came over the tab at this place, or left it.
    TabDropHover(usize, bool),
    PaneSplit(pane_grid::Axis),
    PaneSplitTarget(pane_grid::Pane, pane_grid::Axis),
    PaneFind(pane_grid::Pane),
    PaneMaximizeTarget(pane_grid::Pane),
    PaneCloseTarget(pane_grid::Pane),
    /// The pane in use closes, with every tab of it.
    PaneClose,
    Closing(nevoa::ClosingMsg),
    PaneClicked(pane_grid::Pane),
    PaneResized(pane_grid::ResizeEvent),
    PaneDragged(pane_grid::DragEvent),
    PaneFocusAdjacent(pane_grid::Direction),
    PaneToggleMaximized,
    MenuToggle,
    MenuClose,
    MenuPrewarm,
    MenuNav(menu::MenuNav),
    /// The row of the ⋯ menu that the pointer went to, or that it left them.
    MenuPoint(Option<menu::MenuItem>),
    MenuFrame,
    MenuPopupClosed(iced::window::Id),
    FromMenu(Box<Message>),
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
    /// Window-level unfocus event from the subscription (still fires while
    /// `TerminalBox` is disabled under the open `⋯` menu).
    SurfaceUnfocused(iced::window::Id),
    WindowOpened(iced::window::Id, iced::Size),
    WindowResized(iced::window::Id, iced::Size),
    Drag,
    Lights(lume_ui::lights::Event),
    WindowMenu,
    ToggleMaximize,
    WindowMode(lume_ui::window_state::Mode),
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
}

pub struct App {
    core: Core,
    config: Config,
    /// Live LumeOS shell palette (accent + mode).
    look: lume_ui::palette::Palette,
    /// Extra LumeOS terminal preferences (`~/.config/lumeos/term.json`).
    lume: TermPrefs,
    pane_model: TerminalPaneGrid,
    terminal_ids: HashMap<pane_grid::Pane, widget::Id>,
    /// Cached working directories per tab (refreshed on title/tab events, never in `view()`).
    tab_cwds: HashMap<segmented_button::Entity, PathBuf>,
    term_tx: Option<TermTx>,
    themes: HashMap<(String, ColorSchemeKind), alacritty_terminal::term::color::Colors>,
    /// Every palette (LumeOS, lume, COSMIC's, Ptyxis', custom).
    palettes: Vec<palettes::Palette>,
    show_all_palettes: bool,
    /// The palette being made or edited in the preferences.
    draft: Option<prefs::Draft>,
    key_binds: HashMap<KeyBind, Action>,
    startup_options: Option<tty::Options>,
    term_config: term::Config,
    cursor_animation: CursorAnimation,
    /// Whether the window has the keyboard: the terminals heard a focus-out
    /// (DECSET 1004) when it left, and hear a focus-in with the focus back.
    window_focused: bool,
    /// Native LumeOS traffic lights state (hyprbars disabled for `org.lumeos.Term`).
    lights: lume_ui::lights::State,
    title: String,
    modifiers: Modifiers,
    find: bool,
    find_pane: Option<pane_grid::Pane>,
    find_value: String,
    find_id: widget::Id,
    /// (current, total) for the find counter; total stops at FIND_COUNT_MAX.
    find_count: Option<(usize, usize)>,
    /// The pane asked about before it closes (`nevoa`).
    closing: Option<nevoa::Closing>,
    /// Unified header `⋯` action menu state, open/close animation, and its own
    /// Wayland `xdg_popup` surface so animating it never redraws the terminal.
    menu: bool,
    menu_anim: Option<lume_ui::Anim>,
    menu_popup: Option<iced::window::Id>,
    menu_popup_shape: menu::Shape,
    menu_popup_ready: bool,
    menu_popup_maximized: bool,
    /// How much wider the menu is for its letters, and what it was measured
    /// with: how large they are, their face, the shortcuts of the user's own.
    menu_wider: u16,
    menu_measured: Option<(f32, iced::Font, shortcuts::Shortcuts)>,
    menu_focus: Option<usize>,
    config_handler: Option<cosmic_config::Config>,
    /// The preferences dialog, when open, and its page.
    prefs: Option<prefs::Page>,
    prefs_anim: Option<lume_ui::Anim>,
    prefs_close_hover: bool,
    /// The preferences' list of fonts is open (`nevoa`).
    fonts_open: bool,
    /// The terminal font, for previews (palette cards).
    term_font: iced::Font,
    find_anim: Option<lume_ui::Anim>,
    /// A tab switch's motion: the terminal's entrance.
    tab_motion: lume_ui::TabMotion,
    font_names: Vec<String>,
    /// Last known logical window size for `ext-background-effect` blur clipping.
    win_size: iced::Size,
    /// Last applied compositor blur rectangles (logical px), to avoid redundant commits.
    applied_blur: Option<Vec<(i32, i32, i32, i32)>>,
    /// Active outgoing tab drag `(pane, entity)` started from this window.
    tab_dragging: Option<(pane_grid::Pane, segmented_button::Entity)>,
    /// The place of the tab that one dragged is over, which it can take.
    tab_drop: Option<usize>,
}

/// Counting stops here ("1000+"): the scrollback holds up to 100 000 lines.
const FIND_COUNT_MAX: usize = 1000;

/// Matches of `value` in the whole scrollback, and which one the selection
/// (the current match) is, 1-based.
fn count_matches(terminal: &Terminal, value: &str) -> Option<(usize, usize)> {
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

/// What a pane's × does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closes {
    /// The tab in use closes, and the pane with the last one.
    Tab,
    Pane,
    /// The pane would, with several tabs: it is asked.
    Asks,
}

impl Closes {
    fn of(nevoa: bool, tabs: usize) -> Closes {
        match (nevoa, tabs) {
            (false, _) => Closes::Tab,
            (true, ..=1) => Closes::Pane,
            (true, _) => Closes::Asks,
        }
    }
}

impl App {
    fn color_scheme_kind(&self) -> ColorSchemeKind {
        match self.config.app_theme {
            AppTheme::Dark => ColorSchemeKind::Dark,
            AppTheme::Light => ColorSchemeKind::Light,
            AppTheme::System => {
                if self.look.dark {
                    ColorSchemeKind::Dark
                } else {
                    ColorSchemeKind::Light
                }
            }
        }
    }

    fn active_terminal(&self) -> Option<&Mutex<Terminal>> {
        let tabs = self.pane_model.active()?;
        tabs.data::<Mutex<Terminal>>(tabs.active())
    }

    fn focused_terminal_id(&self) -> widget::Id {
        self.terminal_ids.get(&self.pane_model.focused()).cloned().unwrap_or_else(widget::Id::unique)
    }

    /// Derives cohesive LumeOS chrome tokens from the active terminal's palette
    /// background/foreground + live opacity and LumeOS accent.
    pub(crate) fn chrome(&self) -> TermChrome {
        let fallback_bg: Color = self.core.system_theme().cosmic().bg_color().into();
        let fallback_fg: Color = self.core.system_theme().cosmic().on_bg_color().into();
        let (bg, fg) = self
            .active_terminal()
            .map(|t| {
                let t = t.lock().unwrap();
                let [br, bg_c, bb, _] = t.metadata_set[t.default_attrs().metadata].bg.as_rgba();
                let fg_c = t
                    .default_attrs()
                    .color_opt
                    .map(|c| {
                        let [fr, fg_v, fb, _] = c.as_rgba();
                        Color::from_rgb8(fr, fg_v, fb)
                    })
                    .unwrap_or(fallback_fg);
                (Color::from_rgb8(br, bg_c, bb), fg_c)
            })
            .unwrap_or((fallback_bg, fallback_fg));
        TermChrome::from_surface(bg, fg, self.lume.opacity_ratio(), self.look.accent)
    }

    /// What is written on the selection, and its ground.
    fn selection(&self) -> (TextColor, TextColor) {
        let rgb = |(r, g, b): (u8, u8, u8)| TextColor::rgb(r, g, b);
        if !nevoa::on() {
            return (rgb(SELECTION_FG), rgb(SELECTION_BG));
        }
        let of = |c: Color| {
            let [r, g, b, _] = c.into_rgba8();
            TextColor::rgb(r, g, b)
        };
        let look = self.window_look();
        (of(look.control.on_accent), of(look.accent))
    }

    /// Gives the terminals open the selection's colours as they are now.
    fn paint_selection(&self) {
        let colors = Some(self.selection());
        for (_, tabs) in self.pane_model.panes.iter() {
            for terminal in tabs.iter().filter_map(|tab| tabs.data::<Mutex<Terminal>>(tab)) {
                let mut terminal = terminal.lock().unwrap();
                if terminal.selection_colors != colors {
                    terminal.selection_colors = colors;
                    terminal.needs_update = true;
                }
            }
        }
    }

    /// Keyboard to the find field while it is open, else to the focused terminal.
    /// Call with no terminal locked.
    fn focus_terminal(&self) -> Task<Message> {
        if self.window_focused {
            self.pane_model.update_terminal_focus();
        }
        if self.find {
            widget::text_input::focus(self.find_id.clone())
        } else {
            widget::text_input::focus(self.focused_terminal_id())
        }
    }

    /// Once (marked in org.lumeos.Term `lume_palettes`): LumeOS' curated sober
    /// palettes (`Lume Graphite` / `Lume Paper`) replace COSMIC Terminal's or
    /// legacy default palettes. Any user-chosen palette stays untouched.
    fn adopt_lume_palettes(&mut self) {
        let Ok(own) = cosmic_config::Config::new(Self::APP_ID, 1) else { return };
        if own.get::<bool>("lume_palettes").unwrap_or(false) {
            return;
        }
        let Some(handler) = self.config_handler.clone() else { return };
        let is_default_dark = |name: &str| {
            name.is_empty() || name == tconfig::COSMIC_THEME_DARK || name == palettes::ADWAITA_DARK
        };
        let is_default_light = |name: &str| {
            name.is_empty() || name == tconfig::COSMIC_THEME_LIGHT || name == palettes::ADWAITA_LIGHT
        };
        if is_default_dark(&self.config.syntax_theme_dark)
            && let Err(err) = self.config.set_syntax_theme_dark(&handler, palettes::LUME_DARK.to_string())
        {
            log::warn!("failed to save the Lume dark palette: {err}");
        }
        if is_default_light(&self.config.syntax_theme_light)
            && let Err(err) = self.config.set_syntax_theme_light(&handler, palettes::LUME_LIGHT.to_string())
        {
            log::warn!("failed to save the Lume light palette: {err}");
        }
        if let Err(err) = own.set("lume_palettes", true) {
            log::warn!("failed to mark the Lume palettes adopted: {err}");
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
        let inherited = if self.config.tab_new_inherit_working_directory {
            self.active_terminal().and_then(|t| t.lock().unwrap().working_directory())
        } else {
            None
        };
        let pane = self.pane_model.focused();
        self.new_tab_in(pane, inherited)
    }

    fn new_tab_in(&mut self, pane: pane_grid::Pane, inherited_dir: Option<PathBuf>) -> Task<Message> {
        let Some(tx) = self.term_tx.clone() else {
            log::warn!("new tab before the terminal event channel");
            return Task::none();
        };
        let kind = self.color_scheme_kind();
        let fallback = match kind {
            ColorSchemeKind::Dark => palettes::LUME_DARK,
            ColorSchemeKind::Light => palettes::LUME_LIGHT,
        };
        let cosmic_fallback = match kind {
            ColorSchemeKind::Dark => tconfig::COSMIC_THEME_DARK,
            ColorSchemeKind::Light => tconfig::COSMIC_THEME_LIGHT,
        };
        let Some(colors) = self
            .themes
            .get(&self.config.syntax_theme(kind, None))
            .or_else(|| self.themes.get(&(fallback.to_string(), kind)))
            .or_else(|| self.themes.get(&(cosmic_fallback.to_string(), kind)))
            .copied()
        else {
            log::error!("no terminal color scheme found");
            return Task::none();
        };
        let selection = self.selection();
        let mut options = self.startup_options.take().unwrap_or_default();
        if options.working_directory.is_none() {
            options.working_directory = inherited_dir;
        }
        let Some(tabs) = self.pane_model.panes.get_mut(pane) else { return Task::none() };
        let initial_size = tabs.data::<Mutex<Terminal>>(tabs.active()).map(|t| {
            let sz = t.lock().unwrap().size();
            (sz.width, sz.height)
        });
        let entity = tabs.insert().text(NEW_TAB_TITLE).closable().activate().id();
        match Terminal::new_with_size(
            pane,
            entity,
            tx,
            self.term_config.clone(),
            options,
            &self.config,
            colors,
            None,
            None,
            initial_size,
        ) {
            Ok(mut terminal) => {
                terminal.selection_colors = Some(selection);
                terminal.set_config(&self.config, kind, &self.themes);
                let initial_cwd = terminal.working_directory();
                tabs.data_set::<Mutex<Terminal>>(entity, Mutex::new(terminal));
                if let Some(dir) = initial_cwd {
                    self.tab_cwds.insert(entity, dir);
                }
            }
            Err(err) => {
                log::error!("failed to open terminal: {err}");
                tabs.remove(entity);
            }
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    fn close_tab_in(&mut self, pane: pane_grid::Pane, entity: Option<segmented_button::Entity>) -> Task<Message> {
        let empty = {
            let Some(tabs) = self.pane_model.panes.get_mut(pane) else { return Task::none() };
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
            self.tab_cwds.remove(&entity);
            tabs.iter().next().is_none()
        };
        if empty {
            return self.drop_pane(pane);
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    /// `pane` goes, with the tabs it still has; the window with the last one.
    fn drop_pane(&mut self, pane: pane_grid::Pane) -> Task<Message> {
        let Some((tabs, sibling)) = self.pane_model.panes.close(pane) else {
            return self.close_window();
        };
        for tab in tabs.iter() {
            self.tab_cwds.remove(&tab);
        }
        self.terminal_ids.remove(&pane);
        self.closing = self.closing.filter(|asked| asked.pane != pane);
        if self.find_pane == Some(pane) {
            self.find = false;
            self.find_pane = None;
            self.find_count = None;
        }
        if self.pane_model.focused() == pane {
            self.pane_model.set_focus(sibling);
        }
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    /// What closes a pane was pressed: its header's ×, or its row in the menu.
    fn close_pane(&mut self, pane: pane_grid::Pane) -> Task<Message> {
        let Some(tabs) = self.pane_model.panes.get(pane) else { return Task::none() };
        match Closes::of(nevoa::on(), tabs.iter().count()) {
            Closes::Tab => self.close_tab_in(pane, None),
            Closes::Pane => self.drop_pane(pane),
            Closes::Asks => {
                self.pane_model.set_focus(pane);
                self.closing = Some(nevoa::Closing { pane, on_close: false });
                Task::none()
            }
        }
    }

    fn close_tab(&mut self, entity: Option<segmented_button::Entity>) -> Task<Message> {
        let pane = self.pane_model.focused();
        self.close_tab_in(pane, entity)
    }

    fn split_pane_target(&mut self, target: pane_grid::Pane, axis: pane_grid::Axis) -> Task<Message> {
        self.pane_model.set_focus(target);
        let inherited = if self.config.tab_new_inherit_working_directory {
            self.active_terminal().and_then(|t| t.lock().unwrap().working_directory())
        } else {
            None
        };
        let result = self.pane_model.panes.split(
            axis,
            target,
            segmented_button::ModelBuilder::default().build(),
        );
        if let Some((pane, _)) = result {
            self.terminal_ids.insert(pane, widget::Id::unique());
            self.pane_model.panes_created += 1;
            self.pane_model.set_focus(pane);
            return self.new_tab_in(pane, inherited);
        }
        Task::none()
    }

    fn split_pane(&mut self, axis: pane_grid::Axis) -> Task<Message> {
        let target = self.pane_model.focused();
        self.split_pane_target(target, axis)
    }

    fn refresh_active_cwd(&mut self) {
        let Some(tabs) = self.pane_model.active() else { return };
        let entity = tabs.active();
        if let Some(t) = tabs.data::<Mutex<Terminal>>(entity)
            && let Some(dir) = t.lock().unwrap().working_directory()
        {
            self.tab_cwds.insert(entity, dir);
        }
    }

    fn refresh_cwd(&mut self, pane: pane_grid::Pane, entity: segmented_button::Entity) {
        if let Some(tabs) = self.pane_model.panes.get(pane)
            && let Some(t) = tabs.data::<Mutex<Terminal>>(entity)
            && let Some(dir) = t.lock().unwrap().working_directory()
        {
            self.tab_cwds.insert(entity, dir);
        }
    }

    fn activate_nth(&mut self, n: usize) -> Task<Message> {
        if let Some(tabs) = self.pane_model.active_mut() {
            let entity = tabs.iter().nth(n);
            if let Some(entity) = entity {
                tabs.activate(entity);
            }
        }
        self.refresh_active_cwd();
        Task::batch([self.update_title(), self.focus_terminal()])
    }

    fn step_tab(&mut self, forward: bool) -> Task<Message> {
        let Some(tabs) = self.pane_model.active() else { return Task::none() };
        let len = tabs.iter().count();
        if len == 0 {
            return Task::none();
        }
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
            Action::PaneSplitVertical => self.update(Message::PaneSplit(pane_grid::Axis::Vertical)),
            Action::PaneSplitHorizontal => self.update(Message::PaneSplit(pane_grid::Axis::Horizontal)),
            Action::PaneFocusLeft => self.update(Message::PaneFocusAdjacent(pane_grid::Direction::Left)),
            Action::PaneFocusRight => self.update(Message::PaneFocusAdjacent(pane_grid::Direction::Right)),
            Action::PaneFocusUp => self.update(Message::PaneFocusAdjacent(pane_grid::Direction::Up)),
            Action::PaneFocusDown => self.update(Message::PaneFocusAdjacent(pane_grid::Direction::Down)),
            Action::PaneToggleMaximized => self.update(Message::PaneToggleMaximized),
            Action::ZoomIn => self.update(Message::Zoom(1)),
            Action::ZoomOut => self.update(Message::Zoom(-1)),
            Action::ZoomReset => self.update(Message::Zoom(0)),
            Action::WindowClose => self.close_window(),
            Action::Find => self.update(Message::Find(true)),
            Action::Settings => self.update(Message::PrefsOpen),
            _ => Task::none(),
        }
    }

    /// Cached shortened working directory for the active tab (zero I/O in `view()`).
    fn active_location(&self) -> (String, String) {
        let dir = self.pane_model.active().and_then(|tabs| self.tab_cwds.get(&tabs.active()));
        let full = dir.map(|p| lume::shorten_home(p)).unwrap_or_else(|| self.title.clone());
        let short = dir.map(|p| lume::dir_basename(p)).unwrap_or_else(|| self.title.clone());
        (full, short)
    }

    /// The bar's tabs, and where the active one's plate is.
    pub(crate) fn tab_items<'a>(
        &self,
        tabs: &'a segmented_button::Model<segmented_button::SingleSelect>,
        now: std::time::Instant,
    ) -> (Vec<lume_ui::HeaderTab<'a, Message>>, (f32, f32)) {
        let active = tabs.active();
        let moves = self.lume.chrome_mode == ChromeMode::Tabs && self.pane_model.panes.panes.len() == 1;
        let edges = if moves {
            self.tab_motion.edges(now)
        } else {
            let idx = tabs.iter().position(|e| e == active).unwrap_or(0) as f32;
            (idx, idx + 1.0)
        };
        let items = tabs.iter().enumerate().map(|(i, entity)| lume_ui::HeaderTab {
            label: tabs.text(entity).unwrap_or(NEW_TAB_TITLE),
            active: entity == active,
            glow: if moves { self.tab_motion.name(i, now) } else { f32::from(entity == active) },
            on_select: Message::TabActivate(entity),
            on_close: Message::TabClose(Some(entity)),
        });
        (items.collect(), edges)
    }

    /// The message of the pointer over the `⋯` button: its menu gets ready.
    pub(crate) fn menu_prewarms(&self) -> Option<Message> {
        (self.menu_popup.is_none() && cosmic::iced::platform_specific::shell::commands::motion::is_supported())
            .then_some(Message::MenuPrewarm)
    }

    /// Single unified 46 px LumeOS header (approved `term-unified-header.html` spec):
    /// - Left: macOS traffic lights (`58 px` slot)
    /// - Center: Segmented Pill Track (`Trilho Segmentado`, `1 Tab: Pill`)
    /// - Right: `⋯` action menu button + `⌄` Window Menu chevron (`58 px` slot)
    /// - Subtle `1 px` bottom divider separating header from terminal canvas.
    fn header_view<'a>(
        &'a self,
        tabs: &'a segmented_button::Model<segmented_button::SingleSelect>,
        chrome: TermChrome,
        now: std::time::Instant,
    ) -> Element<'a, Message> {
        const SIDE_SLOT_W: f32 = 58.0;
        const MAX_TAB_W: f32 = 200.0;

        let tab_count = tabs.iter().count();
        let mode = self.lume.chrome_mode;
        let bar_bg = lume::glass_bar_bg(chrome.is_dark);

        let lights = widget::container(lume_ui::lights::view(self.lights, chrome.is_dark, Message::Lights))
            .width(SIDE_SLOT_W)
            .align_x(Alignment::Start)
            .align_y(Alignment::Center);

        let focused_pane = self.pane_model.focused();
        let tab_entities: Vec<(segmented_button::Entity, String)> = tabs
            .iter()
            .map(|entity| {
                let lbl = tabs.text(entity).unwrap_or(NEW_TAB_TITLE).to_string();
                (entity, lbl)
            })
            .collect();

        let center: Element<'a, Message> = if mode == ChromeMode::Tabs || (mode == ChromeMode::Minimal && tab_count > 1) {
            let (items, edges) = self.tab_items(tabs, now);
            let tab_meta = tab_entities.clone();
            let look = tab_dnd::Look::Of(chrome.is_dark);
            lume_ui::header_tabs_translucent_wrapped(
                items,
                edges,
                MAX_TAB_W,
                chrome.is_dark,
                move |i, tab_el| {
                    let Some((entity, title)) = tab_meta.get(i).cloned() else {
                        return tab_el;
                    };
                    let src = tab_dnd::drag_source(tab_el, focused_pane, entity, i, title, look);
                    tab_dnd::drop_zone(src, 1000 + i as u64, i)
                },
            )
        } else {
            let (full_loc, _) = self.active_location();
            let title_fg = lume::title_bar_fg(chrome.is_dark);
            let label = if self.title.is_empty() { full_loc } else { self.title.clone() };
            widget::container(
                lume_ui::text::emphasized(label, lume_ui::text::Style::Subheadline)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(title_fg)),
            )
            .width(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .clip(true)
            .into()
        };

        let more_btn = header_icon_btn_with_enter(
            lume::icons::more(),
            self.menu_active(),
            chrome,
            Message::MenuToggle,
            self.menu_prewarms(),
        );
        let win_menu = lume_ui::lights::window_menu_button(chrome.is_dark, Message::WindowMenu);
        let right = widget::container(
            widget::row::with_children(vec![more_btn, win_menu])
                .spacing(4)
                .align_y(Alignment::Center),
        )
        .width(SIDE_SLOT_W)
        .align_x(Alignment::End)
        .align_y(Alignment::Center);

        let bar_row = widget::container(
            widget::row::with_children(vec![lights.into(), center, right.into()])
                .spacing(12)
                .height(Length::Fill)
                .align_y(Alignment::Center),
        )
        .padding([0.0, 12.0])
        .width(Length::Fill)
        .height(lume::HEADER_UNIFIED_H - 1.0);

        let header_drop_lit = self.tab_drop.is_some();
        let div_color = if header_drop_lit { chrome.accent } else { chrome.div };
        let bar = widget::column::with_children(vec![
            widget::mouse_area(bar_row).on_press(Message::Drag).into(),
            hairline_h(div_color),
        ]);

        let header_box: Element<'a, Message> = widget::container(bar)
            .width(Length::Fill)
            .height(lume::HEADER_UNIFIED_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bar_bg)),
                text_color: Some(chrome.fg),
                icon_color: Some(chrome.fg_sec),
                border: if header_drop_lit {
                    Border { width: 1.5, color: Color { a: 0.72, ..chrome.accent }, radius: 0.0.into() }
                } else {
                    Border::default()
                },
                ..Default::default()
            })))
            .into();
        header_box
    }

    /// Floating LumeOS vertical sessions sidebar (`220 px`, `radius 12 px`,
    /// `1 px` hairline border, matching `docs/term-lume.html` `.vert-sidebar`).
    fn sidebar_view<'a>(
        &'a self,
        tabs: &'a segmented_button::Model<segmented_button::SingleSelect>,
        chrome: TermChrome,
    ) -> Element<'a, Message> {
        let active = tabs.active();
        let count = tabs.iter().count();
        let closable = count > 1 || self.pane_model.panes.panes.len() > 1;

        let header = widget::container(
            widget::row::with_children(vec![
                lume_ui::text::emphasized("SESSIONS", lume_ui::text::Style::Footnote)
                    .class(cosmic::style::Text::Color(chrome.fg_ter))
                    .width(Length::Fill)
                    .into(),
                lume_ui::text::mono(format!("{count}"), lume_ui::text::Style::Footnote)
                    .class(cosmic::style::Text::Color(chrome.fg_ter))
                    .into(),
            ])
            .align_y(Alignment::Center),
        )
        .padding([4, 8, 4, 8]);

        let focused_pane = self.pane_model.focused();
        let items: Vec<Element<'a, Message>> = tabs
            .iter()
            .enumerate()
            .map(|(i, entity)| {
                let is_active = entity == active;
                let title = tabs.text(entity).unwrap_or(NEW_TAB_TITLE);
                let cwd =
                    self.tab_cwds.get(&entity).map_or_else(|| "~".to_string(), |cwd| lume::shorten_home(cwd));
                let dot_color = if is_active { chrome.status_green } else { chrome.status_blue };

                let labels = widget::column::with_children(vec![
                    lume_ui::text::emphasized(title, lume_ui::text::Style::Callout)
                        .wrapping(Wrapping::None)
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                        .class(cosmic::style::Text::Color(if is_active { chrome.fg } else { chrome.fg_sec }))
                        .into(),
                    lume_ui::text::mono(cwd, lume_ui::text::Style::Footnote)
                        .wrapping(Wrapping::None)
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                        .class(cosmic::style::Text::Color(chrome.fg_ter))
                        .into(),
                ])
                .spacing(2)
                .width(Length::Fill);

                let mut row_items: Vec<Element<'a, Message>> = vec![status_dot(dot_color), labels.into()];
                if closable {
                    row_items.push(widget::Space::new().width(18.0).into());
                }
                let btn = widget::button::custom(
                    widget::row::with_children(row_items)
                        .spacing(8)
                        .padding([7, 9])
                        .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(0)
                .class(sidebar_item_class(is_active, chrome))
                .on_press(Message::TabActivate(entity));

                let row_el: Element<'a, Message> = if closable {
                    let close_btn = widget::button::custom(widget::icon::icon(lume::icons::close()).size(10))
                        .width(18.0)
                        .height(18.0)
                        .padding(4.0)
                        .class(small_icon_class(chrome, 5.0))
                        .on_press(Message::TabClose(Some(entity)));
                    let overlay = widget::container(close_btn)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .padding([0, 7])
                        .align_x(Alignment::End)
                        .align_y(Alignment::Center);
                    iced::widget::hover(btn, overlay)
                } else {
                    btn.into()
                };
                let src = tab_dnd::drag_source(
                    row_el,
                    focused_pane,
                    entity,
                    i,
                    title.to_string(),
                    tab_dnd::Look::Of(chrome.is_dark),
                );
                tab_dnd::drop_zone(src, 1500 + i as u64, i)
            })
            .collect();

        let list = widget::scrollable(widget::column::with_children(items).spacing(4).width(Length::Fill))
            .direction(lume_ui::thin_scrollbar())
            .class(cosmic::style::iced::Scrollable::Minimal)
            .height(Length::Fill);

        let new_btn = widget::button::custom(
            widget::row::with_children(vec![
                widget::icon::icon(lume::icons::add()).size(13).into(),
                lume_ui::text::emphasized("New Session", lume_ui::text::Style::Callout).into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(28.0)
        .padding([0, 10])
        .class(sidebar_new_class(chrome))
        .on_press(Message::TabNew);

        let footer = widget::column::with_children(vec![
            hairline_h(chrome.div),
            widget::container(new_btn).padding([8, 0, 0, 0]).width(Length::Fill).into(),
        ]);

        let panel = widget::container(
            widget::column::with_children(vec![header.into(), list.into(), footer.into()])
                .spacing(4)
                .height(Length::Fill),
        )
        .width(Length::Fixed(lume::SIDEBAR_W))
        .height(Length::Fill)
        .padding([10, 8])
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(chrome.sidebar_bg)),
            text_color: Some(chrome.fg),
            icon_color: Some(chrome.fg_sec),
            border: Border { radius: 12.0.into(), width: 1.0, color: chrome.div },
            ..Default::default()
        })));

        widget::container(panel).padding([8, 4, 8, 8]).height(Length::Fill).into()
    }

    /// What the status bar says: the shell and where it is; the tabs and
    /// panes, the font, the grid.
    pub(crate) fn status_words(&self) -> (String, [String; 3]) {
        let (full_dir, _) = self.active_location();
        let pane_count = self.pane_model.panes.panes.len();
        let tab_count = self.pane_model.active().map(|t| t.iter().count()).unwrap_or(1);
        let (cols, rows, effective_pt) = self
            .active_terminal()
            .map(|t| {
                let t = t.lock().unwrap();
                let sz = t.size();
                let base = f32::from(self.config.font_size.max(1));
                let step = f32::from(self.config.font_size_zoom_step_mul_100) / 100.0;
                let pt = (base + f32::from(t.zoom_adj()) * step).max(6.0).round() as u16;
                (sz.columns(), sz.screen_lines(), pt)
            })
            .unwrap_or((80, 24, self.config.font_size));

        let shell_name = std::env::var("SHELL")
            .ok()
            .and_then(|s| s.rsplit('/').next().map(str::to_string))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "sh".to_string());

        let tabs_lbl = if tab_count == 1 { "1 tab".to_string() } else { format!("{tab_count} tabs") };
        let panes_lbl = if pane_count == 1 { "1 pane".to_string() } else { format!("{pane_count} panes") };

        (
            format!("{shell_name} · {full_dir}"),
            [
                format!("{tabs_lbl} · {panes_lbl}"),
                format!("{} {}pt", self.config.font_name, effective_pt),
                format!("{cols} × {rows}"),
            ],
        )
    }

    /// Subtle 24 px bottom status bar matching `term-unified-header.html`:
    /// left: green dot + shell · full cwd; right: tab/pane counts + font & grid.
    fn status_bar_view(&self, chrome: TermChrome) -> Element<'_, Message> {
        let (place, [counts, font, grid]) = self.status_words();
        let left = widget::row::with_children(vec![
            status_dot(chrome.status_green),
            lume_ui::text::mono(place, lume_ui::text::Style::Subheadline)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(chrome.fg_sec))
                .into(),
        ])
        .spacing(7)
        .align_y(Alignment::Center);

        let right: Vec<Element<'_, Message>> = vec![
            lume_ui::text::mono(counts, lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Color(chrome.fg_sec))
                .into(),
            lume_ui::text::mono(font, lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Color(chrome.fg_ter))
                .into(),
            lume_ui::text::mono(grid, lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Color(chrome.fg_ter))
                .into(),
        ];

        let bar_bg = lume::glass_bar_bg(chrome.is_dark);
        let inner = widget::container(
            widget::row::with_children(vec![
                widget::container(left).width(Length::Fill).clip(true).into(),
                widget::row::with_children(right).spacing(12).align_y(Alignment::Center).into(),
            ])
            .spacing(12)
            .height(Length::Fill)
            .align_y(Alignment::Center),
        )
        .padding([0, 13])
        .width(Length::Fill)
        .height(lume::STATUS_BAR_H - 1.0);

        widget::container(widget::column::with_children(vec![hairline_h(chrome.div), inner.into()]))
            .width(Length::Fill)
            .height(lume::STATUS_BAR_H)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bar_bg)),
                text_color: Some(chrome.fg_sec),
                ..Default::default()
            })))
            .into()
    }

    /// Floating Ghostty-style Find bar (`Ctrl+Shift+F`, `docs/term-lume.html` `.find-pop`):
    /// top-right card, 12 px radius, 1 px hairline edge, clean shadow, match counter,
    /// `↑` / `↓` / `×`.
    fn find_bar(&self, chrome: TermChrome) -> Element<'_, Message> {
        if nevoa::on() {
            return self.find_at(self.nevoa_find());
        }
        let input = self.find_input();
        let count = self.find_words();

        let row = widget::row::with_children(vec![
            widget::container(widget::icon::icon(lume::icons::find()).size(13))
                .padding([0, 2, 0, 4])
                .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    icon_color: Some(chrome.fg_sec),
                    ..Default::default()
                })))
                .into(),
            input.into(),
            widget::container(
                lume_ui::text::mono(count, lume_ui::text::Style::Subheadline)
                    .class(cosmic::style::Text::Color(chrome.fg_sec)),
            )
            .padding([0, 4])
            .into(),
            find_nav_btn(lume::icons::arrow_up(), chrome, Message::FindPrevious),
            find_nav_btn(lume::icons::arrow_down(), chrome, Message::FindNext),
            find_nav_btn(lume::icons::close(), chrome, Message::Find(false)),
        ])
        .spacing(4)
        .align_y(Alignment::Center);

        let card = widget::container(row)
            .width(Length::Fixed(348.0))
            .padding([6, 8])
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(chrome.popover_bg)),
                text_color: Some(chrome.fg),
                icon_color: Some(chrome.fg_sec),
                border: Border { radius: 12.0.into(), width: 1.0, color: chrome.edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if chrome.is_dark { 0.42 } else { 0.18 }),
                    offset: Vector::new(0.0, 12.0),
                    blur_radius: 32.0,
                },
                ..Default::default()
            })));
        self.find_at(card.into())
    }

    pub(crate) fn find_input(&self) -> widget::TextInput<'_, Message> {
        let shift = self.modifiers.contains(Modifiers::SHIFT);
        widget::text_input::text_input("Find in scrollback…", &self.find_value)
            .id(self.find_id.clone())
            .on_input(Message::FindValue)
            .on_submit(move |_| if shift { Message::FindNext } else { Message::FindPrevious })
            .width(Length::Fill)
    }

    /// Which match it is on, of how many.
    pub(crate) fn find_words(&self) -> String {
        match self.find_count {
            Some((i, n)) if n >= FIND_COUNT_MAX => format!("{i}/{n}+"),
            Some((i, n)) => format!("{i}/{n}"),
            None => "0/0".to_string(),
        }
    }

    /// The find bar's `card` in its corner, as it comes.
    fn find_at<'a>(&self, card: Element<'a, Message>) -> Element<'a, Message> {
        let card = widget::mouse_area(card).interaction(iced::mouse::Interaction::Idle).on_press(Message::FindFocus);
        let p = self.find_anim.map(|a| a.value()).unwrap_or(1.0);
        widget::container(lume_ui::appear(card, p, -6.0, 0.97))
            .padding([10, 12])
            .width(Length::Fill)
            .align_x(Alignment::End)
            .into()
    }

    /// The header of `pane`: what runs in it, and its buttons.
    fn pane_bar<'a>(
        &self,
        pane: pane_grid::Pane,
        name: String,
        maximized: bool,
        chrome: TermChrome,
    ) -> pane_grid::TitleBar<'a, Message, cosmic::Theme, cosmic::Renderer> {
        let focused = pane == self.pane_model.focused();
        let find_active = self.find && self.find_pane == Some(pane);
        let dot_color = if focused { chrome.status_green } else { chrome.fg_ter };
        let title_el = widget::row::with_children(vec![
            status_dot(dot_color),
            lume_ui::text::mono(name, lume_ui::text::Style::Footnote)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(if focused { chrome.fg } else { chrome.fg_sec }))
                .into(),
        ])
        .spacing(6)
        .align_y(Alignment::Center);

        let controls = widget::row::with_children(vec![
            pane_mini_btn(lume::icons::find(), find_active, chrome, Message::PaneFind(pane)),
            pane_mini_btn(lume::icons::split(), false, chrome, Message::PaneSplitTarget(pane, pane_grid::Axis::Vertical)),
            pane_mini_btn(lume::icons::split_h(), false, chrome, Message::PaneSplitTarget(pane, pane_grid::Axis::Horizontal)),
            pane_mini_btn(
                if maximized { lume::icons::restore() } else { lume::icons::maximize() },
                maximized,
                chrome,
                Message::PaneMaximizeTarget(pane),
            ),
            pane_mini_btn(lume::icons::close(), false, chrome, Message::PaneCloseTarget(pane)),
        ])
        .spacing(2)
        .align_y(Alignment::Center);

        let bar_bg = if focused {
            lume::glass_bar_bg(chrome.is_dark)
        } else {
            chrome.chrome_bg
        };
        let bar_border = chrome.div;
        pane_grid::TitleBar::new(
            widget::container(title_el)
                .height(lume::PANE_HEADER_H)
                .align_y(Alignment::Center)
                .clip(true),
        )
        .controls(pane_grid::Controls::new(
            widget::container(controls)
                .height(lume::PANE_HEADER_H)
                .align_y(Alignment::Center),
        ))
        .always_show_controls()
        .padding([0.0, 8.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(bar_bg)),
            border: Border { width: 1.0, color: bar_border, radius: 0.0.into() },
            ..Default::default()
        })))
    }

    fn panes_view(&self, chrome: TermChrome, now: std::time::Instant) -> Element<'_, Message> {
        let pane_count = self.pane_model.panes.panes.len();
        let focused_pane = self.pane_model.focused();
        let pad = f32::from(self.lume.padding);
        // When opaque (100%), let terminal_box paint opaque directly (fast path);
        // when translucent (< 100%), root container paints `chrome.bg` at the
        // target alpha and terminal_box keeps its default quad at 0.0 to avoid
        // double-alpha stacking while preserving cell backgrounds & borders.
        // In `nevoa` the page is under it, round where the sessions are beside it.
        let own_ground = self.lume.opacity >= lume::MAX_OPACITY && !(nevoa::on() && self.round_ground());
        let box_opacity = if own_ground { 1.0 } else { 0.0 };

        let stage: Element<'_, Message> = if pane_count == 1 {
            let body: Element<'_, Message> = if let Some(tabs) = self.pane_model.active()
                && let Some(terminal) = tabs.data::<Mutex<Terminal>>(tabs.active())
            {
                let terminal_id = self.focused_terminal_id();
                let tb: Element<'_, Message> = terminal_box(terminal, &self.key_binds)
                    .id(terminal_id)
                    .disabled(self.prefs.is_some() || self.menu || self.closing.is_some())
                    .on_context_menu(move |menu| Message::ContextMenu(focused_pane, menu))
                    .on_open_hyperlink(Some(Box::new(Message::LaunchUrl)))
                    .on_window_focused(|| Message::WindowFocused)
                    .on_window_unfocused(|| Message::WindowUnfocused)
                    .cursor_animation(self.cursor_animation)
                    .cursor_line(nevoa::cursor_line())
                    .opacity(box_opacity)
                    .padding(pad)
                    .sharp_corners(true)
                    .show_headerbar(true)
                    .into();
                if self.lume.chrome_mode == ChromeMode::Tabs {
                    lume_ui::tab_entrance(tb, self.tab_motion.content(now), move |_| chrome.bg)
                } else {
                    tb
                }
            } else {
                widget::Space::new().width(Length::Fill).height(Length::Fill).into()
            };
            let pane_body = layered(body, self.find.then(|| self.find_bar(chrome)));
            pane_body
        } else {
            let grid = PaneGrid::new(&self.pane_model.panes, |pane, tab_model, is_maximized| {
                let entity = tab_model.active();
                let terminal_id = self.terminal_ids.get(&pane).cloned().unwrap_or_else(widget::Id::unique);
                let is_focused = pane == focused_pane;
                let pane_title = tab_model.text(entity).unwrap_or(NEW_TAB_TITLE);
                let pane_cwd = self
                    .tab_cwds
                    .get(&entity)
                    .map(|p| lume::dir_basename(p))
                    .unwrap_or_else(|| pane_title.to_string());
                let header_label = if pane_title.is_empty() || pane_title == NEW_TAB_TITLE {
                    pane_cwd
                } else {
                    pane_title.to_string()
                };

                let find_active = self.find && self.find_pane == Some(pane);
                let title_bar = if nevoa::on() {
                    self.nevoa_pane_bar(pane, header_label, is_maximized)
                } else {
                    self.pane_bar(pane, header_label, is_maximized, chrome)
                };

                let raw_term: Element<'_, Message> = if let Some(terminal) = tab_model.data::<Mutex<Terminal>>(entity) {
                    let pane_border = if nevoa::on() {
                        // Its header has it too: `nevoa_panes`.
                        Border::default()
                    } else {
                        let color = if is_focused { Color { a: 0.42, ..chrome.accent } } else { chrome.div };
                        Border { width: 1.0, color, radius: 0.0.into() }
                    };
                    terminal_box(terminal, &self.key_binds)
                        .id(terminal_id)
                        .disabled(self.prefs.is_some() || self.menu || self.closing.is_some())
                        .on_context_menu(move |menu| Message::ContextMenu(pane, menu))
                        .on_open_hyperlink(Some(Box::new(Message::LaunchUrl)))
                        .on_window_focused(|| Message::WindowFocused)
                        .on_window_unfocused(|| Message::WindowUnfocused)
                        .cursor_animation(self.cursor_animation)
                        .cursor_line(nevoa::cursor_line())
                        .opacity(box_opacity)
                        .padding(pad)
                        .sharp_corners(true)
                        .show_headerbar(true)
                        .border(pane_border)
                        .into()
                } else {
                    widget::Space::new().width(Length::Fill).height(Length::Fill).into()
                };

                let content = layered(raw_term, find_active.then(|| self.find_bar(chrome)));

                pane_grid::Content::new(content).title_bar(title_bar)
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .spacing(nevoa::PANES_GAP)
            .min_size(nevoa::PANE_MIN)
            .on_click(Message::PaneClicked)
            .on_resize(6, Message::PaneResized)
            .on_drag(Message::PaneDragged);
            if nevoa::on() { self.nevoa_panes(grid.into(), chrome.bg) } else { grid.into() }
        };

        stage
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
                self.refresh_cwd(pane, entity);
                return self.update_title();
            }
            TermEvent::ResetTitle => {
                if let Some(tabs) = self.pane_model.panes.get_mut(pane) {
                    tabs.text_set(entity, NEW_TAB_TITLE);
                }
                self.refresh_cwd(pane, entity);
                return self.update_title();
            }
            TermEvent::MouseCursorDirty | TermEvent::Wakeup => self.with_terminal(pane, entity, |t| t.needs_update = true),
            TermEvent::Exit => return self.close_tab_in(pane, Some(entity)),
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

    fn style(&self) -> Option<iced::theme::Style> {
        let theme = self.core.system_theme();
        // Transparent so the `⋯` menu `xdg_popup` clears transparent around its
        // rounded card and shadow; the main window stays `.transparent(false)`
        // and paints its own opaque `chrome.bg` on the root container.
        Some(iced::theme::Style {
            background_color: Color::TRANSPARENT,
            icon_color: theme.cosmic().on_bg_color().into(),
            text_color: theme.cosmic().on_bg_color().into(),
        })
    }

    fn on_close_requested(&self, id: iced::window::Id) -> Option<Message> {
        (Some(id) != self.core.main_window_id()).then_some(Message::MenuPopupClosed(id))
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view), libcosmic's is off.
        core.window.show_headerbar = false;
        lume_ui::shell::window::own_frame(&mut core.window);
        let all_palettes = palettes::all(&flags.config);
        let pane_model = TerminalPaneGrid::new(segmented_button::ModelBuilder::default().build());
        let mut terminal_ids = HashMap::new();
        terminal_ids.insert(pane_model.focused(), widget::Id::unique());
        let look = flags
            .lume_settings
            .initial_palette(core.system_is_dark());
        let cursor_animation = flags.lume_settings.cursor_animation();
        let tab_motion = lume_ui::TabMotion::new(0, 1, flags.lume_settings.shell_animations);

        let mut app = App {
            core,
            key_binds: key_binds(&flags.config),
            term_font: term_font(&flags.config.font_name),
            config: flags.config,
            look,
            lume: flags.lume_prefs,
            pane_model,
            terminal_ids,
            tab_cwds: HashMap::new(),
            term_tx: None,
            themes: palettes::themes(&all_palettes),
            palettes: all_palettes,
            show_all_palettes: false,
            draft: None,
            startup_options: flags.startup_options,
            term_config: flags.term_config,
            cursor_animation,
            window_focused: true,
            lights: lume_ui::lights::State::default(),
            title: NEW_TAB_TITLE.to_string(),
            modifiers: Modifiers::empty(),
            find: false,
            find_pane: None,
            find_value: String::new(),
            find_id: widget::Id::unique(),
            find_count: None,
            menu: false,
            menu_anim: None,
            menu_popup: None,
            menu_popup_shape: menu::Shape::default(),
            closing: None,
            menu_popup_ready: false,
            menu_popup_maximized: false,
            menu_wider: 0,
            menu_measured: None,
            menu_focus: None,
            config_handler: flags.config_handler,
            prefs: None,
            font_names: Vec::new(),
            prefs_anim: None,
            prefs_close_hover: false,
            fonts_open: false,
            find_anim: None,
            tab_motion,
            win_size: iced::Size::new(960.0, 640.0),
            applied_blur: None,
            tab_dragging: None,
            tab_drop: None,
        };
        app.adopt_lume_palettes();
        let blur_task = app.sync_blur_region();
        (app, blur_task)
    }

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
        self.prefs.map(|page| if nevoa::on() { self.nevoa_prefs(page) } else { self.prefs_view(page) })
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.menu_active() {
            return self.menu_set(false);
        }
        if self.fonts_open {
            return self.prefs_update(prefs::PrefsMsg::Fonts(false));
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
        if trace::on()
            && matches!(
                message,
                Message::Frame | Message::MenuFrame | Message::MenuToggle | Message::MenuClose | Message::MenuPopupClosed(_)
            )
        {
            let p = self.menu_anim.map(|a| a.value());
            trace::mark(format_args!("update {} menu {} anim {p:?}", message_tag(&message), self.menu));
        }
        let task = self.update_body(message);
        let sync = self.sync_menu_popup_layout();
        self.track_tab();
        Task::batch([task, sync])
    }

    fn view_window(&self, id: iced::window::Id) -> Element<'_, Message> {
        if self.menu_popup == Some(id) {
            if trace::on() {
                trace::mark(format_args!("view popup anim {:?}", self.menu_anim.map(|a| a.value())));
            }
            return self.menu_popup_view(self.chrome());
        }
        widget::Space::new().into()
    }

    fn view(&self) -> Element<'_, Message> {
        if trace::on() && self.menu {
            trace::mark(format_args!("view main menu anim {:?}", self.menu_anim.map(|a| a.value())));
        }
        let chrome = self.chrome();
        let root_bg = if self.lume.opacity >= lume::MAX_OPACITY || chrome.bg.a >= 0.999 {
            Some(Background::Color(chrome.bg))
        } else {
            None
        };
        let Some(tabs) = self.pane_model.active() else {
            return widget::container(widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                    background: root_bg,
                    ..Default::default()
                })))
                .into();
        };
        let now = std::time::Instant::now();
        let panes = self.panes_view(chrome, now);
        let root = if nevoa::on() {
            self.nevoa_window(tabs, panes, chrome.bg, now)
        } else {
            self.window_view(tabs, panes, chrome, root_bg, now)
        };

        // Frames only while something in the main window animates (the `⋯`
        // menu is paced on its own `xdg_popup` surface).
        lume_ui::pace::paced(
            layered(root, self.nevoa_closing().or_else(|| self.menu.then(|| menu::menu_backdrop(self.menu_active())))),
            self.animating(now),
            |_| Message::Frame,
        )
    }

    fn subscription(&self) -> Subscription<Message> {
        struct TermEvents;
        struct ConfigWatch;
        let mut of = vec![
            lume_ui::theme::subscription().map(Message::Look),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
            event::listen_with(|event, status, window| subscription_event_message(event, status, window)),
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
        ];
        if nevoa::on() {
            // In full screen the compositor has no glass behind the bar.
            of.push(lume_ui::window_state::subscription().map(Message::WindowMode));
        }
        Subscription::batch(of)
    }
}

/// Decides whether a `KeyPressed` event should be forwarded to `Message::Key`.
///
/// Uncaptured (`Ignored`) keys always pass through (including shortcuts left
/// uncaptured by `TerminalBox`). Already-`Captured` keys are skipped only when
/// they are plain typing (no Ctrl/Alt/Super and not a function/Insert key), so
/// typing in the terminal does not trigger a synchronous `view()` + redraw
/// before the PTY echoes, while shortcuts captured by a focused `text_input`
/// (such as Ctrl+Shift+T/W/F, Ctrl+comma, zoom, pane focus, F-keys, or
/// Shift+Insert while the find bar is open) still reach `Message::Key`.
fn should_dispatch_key(status: event::Status, modifiers: Modifiers, key: &Key) -> bool {
    use cosmic::iced::keyboard::key::Named;
    if status == event::Status::Ignored {
        return true;
    }
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return true;
    }
    matches!(
        key,
        Key::Named(
            Named::Insert
                | Named::F1
                | Named::F2
                | Named::F3
                | Named::F4
                | Named::F5
                | Named::F6
                | Named::F7
                | Named::F8
                | Named::F9
                | Named::F10
                | Named::F11
                | Named::F12
                | Named::F13
                | Named::F14
                | Named::F15
                | Named::F16
                | Named::F17
                | Named::F18
                | Named::F19
                | Named::F20
                | Named::F21
                | Named::F22
                | Named::F23
                | Named::F24
                | Named::F25
                | Named::F26
                | Named::F27
                | Named::F28
                | Named::F29
                | Named::F30
                | Named::F31
                | Named::F32
                | Named::F33
                | Named::F34
                | Named::F35
        )
    )
}

fn subscription_event_message(event: Event, status: event::Status, window: iced::window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(KeyEvent::KeyPressed { key, physical_key, modifiers, .. })
            if should_dispatch_key(status, modifiers, &key) =>
        {
            Some(Message::Key(modifiers, physical_key, key))
        }
        Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => Some(Message::Modifiers(modifiers)),
        Event::Window(iced::window::Event::Unfocused) => Some(Message::SurfaceUnfocused(window)),
        Event::Window(iced::window::Event::Opened { size, .. }) => Some(Message::WindowOpened(window, size)),
        Event::Window(iced::window::Event::Resized(size)) => Some(Message::WindowResized(window, size)),
        _ => None,
    }
}

impl App {
    /// The window as it is but in the set `nevoa`: its header, the sessions'
    /// sidebar and the panes, the status bar.
    fn window_view<'a>(
        &'a self,
        tabs: &'a segmented_button::Model<segmented_button::SingleSelect>,
        panes: Element<'a, Message>,
        chrome: TermChrome,
        root_bg: Option<Background>,
        now: std::time::Instant,
    ) -> Element<'a, Message> {
        let header = self.header_view(tabs, chrome, now);
        let body: Element<'a, Message> = if self.lume.chrome_mode == ChromeMode::Sidebar {
            widget::row::with_children(vec![self.sidebar_view(tabs, chrome), panes])
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            panes
        };

        let content_surface = widget::container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(chrome.bg)),
                text_color: Some(chrome.fg),
                icon_color: Some(chrome.fg_sec),
                ..Default::default()
            })));

        // Root paints `chrome.bg` while opaque (the window's style clears
        // transparent so the `⋯` menu popup gets transparent corners/shadow),
        // and stays transparent when translucent so the glass bars show blur.
        let mut column = widget::column::with_capacity(3).push(header).push(content_surface);
        if self.lume.show_status_bar {
            column = column.push(self.status_bar_view(chrome));
        }
        widget::container(column)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: root_bg,
                text_color: Some(chrome.fg),
                icon_color: Some(chrome.fg_sec),
                ..Default::default()
            })))
            .into()
    }

    /// Temporarily a no-op while blur & transparency are locked OFF (window is
    /// opaque with `transparent(false)` and `no_blur = true`).
    fn sync_blur_region(&mut self) -> Task<Message> {
        self.applied_blur = None;
        Task::none()
    }

    fn update_body(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TermEventTx(tx) => {
                let first = self.term_tx.is_none();
                self.term_tx = Some(tx);
                if first {
                    set_monospace_family(&self.config.font_name);
                    return self.new_tab();
                }
            }
            Message::TermEvent(pane, entity, event) => return self.on_term_event(pane, entity, event),
            Message::Key(_, _, _) if self.prefs.is_some() || self.closing.is_some() => {}
            Message::Key(modifiers, physical, key) => {
                if self.menu_active()
                    && let Some(nav) = menu::menu_nav_key(&key, modifiers)
                {
                    return self.menu_nav(nav);
                }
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
            Message::Look(palette) => {
                let mode_changed = self.look.dark != palette.dark;
                self.look = palette;
                if nevoa::on() {
                    lume_ui::sidebar::reload();
                    self.paint_selection();
                }
                let blur_task = self.sync_blur_region();
                if mode_changed && self.config.app_theme == AppTheme::System {
                    return Task::batch([
                        cosmic::command::set_theme(self.config.app_theme.theme()),
                        self.config_applied(),
                        blur_task,
                    ]);
                }
                return blur_task;
            }
            Message::SystemTheme => return self.config_applied(),
            Message::TabNew => return self.new_tab(),
            Message::TabActivate(entity) => {
                if let Some(tabs) = self.pane_model.active_mut() {
                    tabs.activate(entity);
                }
                self.refresh_active_cwd();
                return Task::batch([self.update_title(), self.focus_terminal()]);
            }
            Message::TabClose(entity) => return self.close_tab(entity),
            Message::TabDragStart(pane, entity) => {
                self.tab_dragging = Some((pane, entity));
            }
            // Wherever it was let go, and whoever took it: what runs in the
            // tab is of this window, so the tab stays.
            Message::TabDragEnd => {
                self.tab_dragging = None;
                self.tab_drop = None;
            }
            // One may be left after the next was come over.
            Message::TabDropHover(place, true) => self.tab_drop = Some(place),
            Message::TabDropHover(place, false) => {
                self.tab_drop = self.tab_drop.filter(|over| *over != place);
            }
            Message::TabDrop(place, data) => {
                self.tab_drop = None;
                let Some(transfer) = data else { return Task::none() };
                let focused = self.pane_model.focused();
                // The end of the drag may be told before the drop.
                let src = self.tab_dragging.or_else(|| {
                    let entity = self.pane_model.panes.get(focused)?.iter().nth(transfer.tab_idx)?;
                    Some((focused, entity))
                });
                if let Some((pane, entity)) = src
                    && pane == focused
                    && let Some(tabs) = self.pane_model.panes.get_mut(pane)
                    && tab_dnd::take_place(tabs, entity, place)
                {
                    return Task::batch([self.update_title(), self.focus_terminal()]);
                }
            }
            Message::PaneSplit(axis) => return self.split_pane(axis),
            Message::PaneSplitTarget(pane, axis) => return self.split_pane_target(pane, axis),
            Message::PaneFind(pane) => {
                self.pane_model.set_focus(pane);
                self.refresh_active_cwd();
                let open = !(self.find && self.find_pane == Some(pane));
                return self.update(Message::Find(open));
            }
            Message::PaneMaximizeTarget(pane) => {
                self.pane_model.set_focus(pane);
                if self.pane_model.panes.maximized() == Some(pane) {
                    self.pane_model.panes.restore();
                } else {
                    self.pane_model.panes.maximize(pane);
                }
                return self.focus_terminal();
            }
            Message::PaneCloseTarget(pane) => {
                return self.close_pane(pane);
            }
            Message::PaneClose => return self.close_pane(self.pane_model.focused()),
            Message::Closing(message) => {
                let Some(asked) = self.closing.as_mut() else { return Task::none() };
                let closes = match message {
                    nevoa::ClosingMsg::Step => {
                        asked.on_close = !asked.on_close;
                        return Task::none();
                    }
                    nevoa::ClosingMsg::Press => asked.on_close,
                    nevoa::ClosingMsg::Close => true,
                    nevoa::ClosingMsg::Cancel => false,
                };
                let pane = asked.pane;
                self.closing = None;
                return if closes { self.drop_pane(pane) } else { self.focus_terminal() };
            }
            Message::MenuToggle => {
                let open = !self.menu_active();
                return self.menu_set(open);
            }
            Message::MenuClose => {
                return self.menu_set(false);
            }
            Message::MenuPrewarm => return self.menu_prewarm(),
            Message::MenuNav(nav) => return self.menu_nav(nav),
            Message::MenuPoint(item) => self.menu_point(item),
            Message::MenuFrame => return self.menu_frame(),
            Message::MenuPopupClosed(id) => {
                if self.menu_popup == Some(id) {
                    let was_open = self.menu;
                    self.menu_popup = None;
                    self.menu_popup_ready = false;
                    self.menu = false;
                    self.menu_focus = None;
                    self.menu_anim = None;
                    if was_open {
                        return self.focus_terminal();
                    }
                }
                cosmic::iced::runtime::window::changed(None);
            }
            Message::FromMenu(inner) => {
                let close = self.menu_close_now();
                let action = self.update(*inner);
                return Task::batch([close, action]);
            }
            Message::PaneClicked(pane) => {
                self.pane_model.set_focus(pane);
                self.refresh_active_cwd();
                return Task::batch([self.update_title(), self.focus_terminal()]);
            }
            Message::PaneResized(pane_grid::ResizeEvent { split, ratio }) => {
                self.pane_model.panes.resize(split, ratio);
            }
            Message::PaneDragged(pane_grid::DragEvent::Dropped { pane, target }) => {
                self.pane_model.panes.drop(pane, target);
            }
            Message::PaneDragged(_) => {}
            Message::PaneFocusAdjacent(direction) => {
                if let Some(adjacent) = self.pane_model.panes.adjacent(self.pane_model.focused(), direction) {
                    self.pane_model.set_focus(adjacent);
                    self.refresh_active_cwd();
                    return Task::batch([self.update_title(), self.focus_terminal()]);
                }
            }
            Message::PaneToggleMaximized => {
                if self.pane_model.panes.maximized().is_some() {
                    self.pane_model.panes.restore();
                } else {
                    self.pane_model.panes.maximize(self.pane_model.focused());
                }
                return self.focus_terminal();
            }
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
                self.pane_model.set_focus(pane);
                if let Some(tabs) = self.pane_model.panes.get(pane)
                    && let Some(t) = tabs.data::<Mutex<Terminal>>(tabs.active())
                {
                    t.lock().unwrap().context_menu = None;
                }
            }
            Message::Modifiers(modifiers) => self.modifiers = modifiers,
            Message::WindowFocused => {
                self.window_focused = true;
                let blur_task = self.sync_blur_region();
                if self.prefs.is_none() {
                    return Task::batch([self.focus_terminal(), blur_task]);
                }
                return blur_task;
            }
            Message::WindowUnfocused => {
                self.window_focused = false;
                self.pane_model.unfocus_all_terminals();
                return self.sync_blur_region();
            }
            Message::SurfaceUnfocused(id) => {
                if self.core.main_window_id().is_some_and(|main_id| main_id != id)
                    || (!self.window_focused && !self.menu_active())
                {
                    cosmic::iced::runtime::window::changed(None);
                    return Task::none();
                }
                self.window_focused = false;
                self.pane_model.unfocus_all_terminals();
                let blur_task = self.sync_blur_region();
                let menu_task = self.menu_set(false);
                return Task::batch([blur_task, menu_task]);
            }
            Message::WindowOpened(id, size) => {
                if self.core.main_window_id().is_some_and(|main_id| main_id != id) {
                    return self.menu_popup_opened(id);
                }
                self.win_size = size;
                return self.sync_blur_region();
            }
            Message::WindowResized(id, size) => {
                if self.core.main_window_id().is_some_and(|main_id| main_id != id) {
                    cosmic::iced::runtime::window::changed(None);
                    return Task::none();
                }
                let changed = self.win_size != size;
                self.win_size = size;
                let blur_task = self.sync_blur_region();
                if changed {
                    return Task::batch([blur_task, self.menu_popup_resized()]);
                }
                return blur_task;
            }
            Message::Drag => return self.drag(),
            Message::Lights(ev) => match self.lights.update(ev) {
                Some(lume_ui::lights::Light::Close) => return self.close_window(),
                Some(lume_ui::lights::Light::Minimize) => lume_ui::lights::minimize(),
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => return lume_ui::shell::window::menu(self.core.main_window_id()),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return iced::window::toggle_maximize(id);
                }
            }
            Message::WindowMode(mode) => lume_ui::sidebar::set_fullscreen(mode.fullscreen),
            Message::WindowClose => return self.close_window(),
            Message::Find(open) => {
                if open && !self.find {
                    self.find_anim = Some(lume_ui::Anim::open(160));
                }
                self.find = open;
                self.find_pane = if open { Some(self.pane_model.focused()) } else { None };
                if open {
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
                    if let Some(t) = self.active_terminal() {
                        t.lock().unwrap().clear_search();
                    }
                }
                return self.focus_terminal();
            }
            Message::FindValue(value) => {
                self.find_value = value;
                if self.find_value.is_empty() {
                    self.find_count = None;
                    if let Some(t) = self.active_terminal() {
                        let mut terminal = t.lock().unwrap();
                        terminal.clear_search();
                        terminal.term.lock().selection = None;
                        terminal.needs_update = true;
                    }
                } else {
                    return self.find_step(false);
                }
            }
            Message::FindNext => return self.find_step(true),
            Message::FindPrevious => return self.find_step(false),
            Message::FindFocus => return self.focus_terminal(),
            Message::PrefsOpen => return self.prefs_open(prefs::Page::Appearance),
            Message::Frame => {
                self.prefs_frame();
                if self.find_anim.is_some_and(|a| !a.running()) {
                    self.find_anim = None;
                }
            }
            Message::Prefs(msg) => {
                let t = self.prefs_update(msg);
                return Task::batch([t, self.sync_blur_region()]);
            }
            Message::LaunchUrl(url) => {
                open_external_url(&url);
            }
        }
        Task::none()
    }

    /// Whether something in the main window moves at `now`: the find bar, the
    /// settings sheet or, with one pane, the tab pills. The `⋯` menu runs on
    /// its own `xdg_popup` surface so its frames do not wake the main window.
    fn animating(&self, now: std::time::Instant) -> bool {
        let pill_motion = self.lume.chrome_mode == ChromeMode::Tabs
            && self.pane_model.panes.panes.len() == 1
            && self.tab_motion.running(now);
        self.prefs_anim.is_some() || self.find_anim.is_some() || pill_motion
    }

    /// Tells the tab motion which tab is active now (only animates in Pill Tabs mode).
    fn track_tab(&mut self) {
        if self.lume.chrome_mode != ChromeMode::Tabs || self.pane_model.panes.panes.len() > 1 {
            return;
        }
        let Some(tabs) = self.pane_model.active() else { return };
        let active = tabs.active();
        let index = tabs.iter().position(|e| e == active).unwrap_or(0);
        let count = tabs.iter().count();
        self.tab_motion.sync(index, count, std::time::Instant::now());
    }
}

// ---------------------------------------------------------------------------
// Small LumeOS Chrome UI Builders

fn status_dot<'a>(color: Color) -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(6)
        .height(6)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

fn hairline_h<'a>(color: Color) -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(color)),
            ..Default::default()
        })))
        .into()
}

fn message_tag(message: &Message) -> &'static str {
    match message {
        Message::Frame => "Frame",
        Message::MenuFrame => "MenuFrame",
        Message::MenuToggle => "MenuToggle",
        Message::MenuClose => "MenuClose",
        Message::MenuPopupClosed(_) => "MenuPopupClosed",
        _ => "other",
    }
}

/// `base` with `top`, when there is one, as a layer above it (the `⋯` menu
/// over the window, the find bar over a terminal).
///
/// Always a [`Stack`](iced::widget::Stack), with a top layer or not: the
/// widget tree keeps its shape and only gains or loses the last layer.
/// Swapping `base` for a stack of it would shift everything under it one
/// level in the tree, so iced would drop and rebuild the state of all of it
/// (every terminal, label and button) each time the layer comes and goes.
pub(crate) fn layered<'a>(base: Element<'a, Message>, top: Option<Element<'a, Message>>) -> Element<'a, Message> {
    let mut layers = Vec::with_capacity(2);
    layers.push(base);
    layers.extend(top);
    iced::widget::Stack::with_children(layers).width(Length::Fill).height(Length::Fill).into()
}

#[cfg(test)]
fn header_icon_btn<'a>(
    handle: widget::icon::Handle,
    active: bool,
    chrome: TermChrome,
    on_press: Message,
) -> Element<'a, Message> {
    header_icon_btn_with_enter(handle, active, chrome, on_press, None)
}

fn header_icon_btn_with_enter<'a>(
    handle: widget::icon::Handle,
    active: bool,
    chrome: TermChrome,
    on_press: Message,
    on_enter: Option<Message>,
) -> Element<'a, Message> {
    let style = move |bg: Option<Color>, fg: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.icon_color = Some(fg);
        s.text_color = Some(fg);
        s.border_radius = 7.0.into();
        s
    };
    let button = widget::button::custom(widget::icon::icon(handle).size(14))
        .width(26.0)
        .height(26.0)
        .padding(6.0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                if active {
                    style(Some(chrome.accent_soft), chrome.accent)
                } else {
                    style(None, chrome.fg_sec)
                }
            }),
            disabled: Box::new(move |_| style(None, chrome.fg_ter)),
            hovered: Box::new(move |_, _| {
                if active {
                    style(Some(chrome.accent_soft), chrome.accent)
                } else {
                    style(Some(chrome.ctl), chrome.fg)
                }
            }),
            pressed: Box::new(move |_, _| style(Some(chrome.ctl_hover), chrome.fg)),
        })
        // Enter while focused and accessibility's Click: libcosmic ties both
        // to on_press, which a pointer only gets on the release.
        .on_press(on_press.clone());
    pressed_at_once(button.into(), on_press, on_enter)
}

/// `button`, which opens a menu, with its message sent by the pointer's press.
pub(crate) fn pressed_at_once<'a>(button: Element<'a, Message>, on_press: Message, on_enter: Option<Message>) -> Element<'a, Message> {
    // The pointer's press, as menus open (and as the bar's popovers do): on
    // the release the menu would wait the whole click, ~0.1 s, to move. A
    // stack hands each event to its top layer first; this one takes the
    // press over the button, so the button never sees it and has nothing to
    // publish on the release. Keys and accessibility actions go on to it.
    // Without an interaction of its own, hover and cursor stay the button's.
    let mut area = widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill)).on_press(on_press);
    if let Some(enter_msg) = on_enter {
        area = area.on_enter(enter_msg);
    }
    iced::widget::Stack::with_children(vec![button, area.into()]).into()
}

fn pane_mini_btn<'a>(
    handle: widget::icon::Handle,
    active: bool,
    chrome: TermChrome,
    on_press: Message,
) -> Element<'a, Message> {
    let style = move |bg: Option<Color>, fg: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.icon_color = Some(fg);
        s.text_color = Some(fg);
        s.border_radius = 5.0.into();
        s
    };
    widget::button::custom(widget::icon::icon(handle).size(11))
        .width(20.0)
        .height(20.0)
        .padding(4.5)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                if active {
                    style(Some(chrome.accent_soft), chrome.accent)
                } else {
                    style(None, chrome.fg_sec)
                }
            }),
            disabled: Box::new(move |_| style(None, chrome.fg_ter)),
            hovered: Box::new(move |_, _| {
                if active {
                    style(Some(chrome.accent_soft), chrome.accent)
                } else {
                    style(Some(chrome.ctl_hover), chrome.fg)
                }
            }),
            pressed: Box::new(move |_, _| style(Some(chrome.tab_on), chrome.fg)),
        })
        .on_press(on_press)
        .into()
}

fn find_nav_btn<'a>(handle: widget::icon::Handle, chrome: TermChrome, on_press: Message) -> Element<'a, Message> {
    widget::button::custom(widget::icon::icon(handle).size(13))
        .width(24.0)
        .height(24.0)
        .padding(5.5)
        .class(small_icon_class(chrome, 6.0))
        .on_press(on_press)
        .into()
}

fn small_icon_class(chrome: TermChrome, radius: f32) -> cosmic::style::Button {
    let style = move |bg: Option<Color>, fg: Color| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.icon_color = Some(fg);
        s.border_radius = radius.into();
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(None, chrome.fg_sec)),
        disabled: Box::new(move |_| style(None, chrome.fg_ter)),
        hovered: Box::new(move |_, _| style(Some(chrome.ctl_hover), chrome.fg)),
        pressed: Box::new(move |_, _| style(Some(chrome.tab_on), chrome.fg)),
    }
}

fn sidebar_item_class(active: bool, chrome: TermChrome) -> cosmic::style::Button {
    let mk = move |bg: Option<Color>, border_color: Color, border_width: f32| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.text_color = Some(chrome.fg);
        s.icon_color = Some(chrome.fg_sec);
        s.border_radius = 9.0.into();
        s.border_width = border_width;
        s.border_color = border_color;
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| {
            if active {
                mk(Some(chrome.tab_on), chrome.div, 1.0)
            } else {
                mk(None, Color::TRANSPARENT, 1.0)
            }
        }),
        disabled: Box::new(move |_| mk(None, Color::TRANSPARENT, 0.0)),
        hovered: Box::new(move |_, _| {
            if active {
                mk(Some(chrome.tab_on), chrome.div, 1.0)
            } else {
                mk(Some(chrome.ctl), Color::TRANSPARENT, 1.0)
            }
        }),
        pressed: Box::new(move |_, _| mk(Some(chrome.ctl_hover), chrome.div, 1.0)),
    }
}

fn sidebar_new_class(chrome: TermChrome) -> cosmic::style::Button {
    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.text_color = Some(chrome.fg);
        s.icon_color = Some(chrome.fg);
        s.border_radius = 8.0.into();
        s.border_width = 1.0;
        s.border_color = chrome.div;
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(chrome.ctl)),
        disabled: Box::new(move |_| mk(chrome.ctl)),
        hovered: Box::new(move |_, _| mk(chrome.ctl_hover)),
        pressed: Box::new(move |_, _| mk(chrome.tab_on)),
    }
}

/// Open `url` via `xdg-open` and reap the child on a tiny background thread so
/// the terminal never accumulates zombie processes.
fn open_external_url(url: &str) {
    match std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(err) => {
            log::warn!("xdg-open failed: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};

    use super::*;

    /// The `⋯` button alone, laid out and driven like a window drives it,
    /// through the software renderer.
    struct MoreButton {
        renderer: cosmic::Renderer,
        cache: cosmic::iced::runtime::user_interface::Cache,
    }

    impl MoreButton {
        fn new() -> Self {
            use cosmic::iced::core::renderer::Headless;
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
            Self { renderer, cache: Default::default() }
        }

        fn ui(&mut self) -> cosmic::iced::runtime::user_interface::UserInterface<'static, Message, cosmic::Theme, cosmic::Renderer> {
            let chrome = lume::TermChrome::from_surface(Color::BLACK, Color::WHITE, 1.0, Color::from_rgb(0.0, 0.5, 1.0));
            let button = header_icon_btn(lume::icons::more(), false, chrome, Message::MenuToggle);
            cosmic::iced::runtime::user_interface::UserInterface::build(
                button,
                cosmic::iced::Size::new(26.0, 26.0),
                std::mem::take(&mut self.cache),
                &mut self.renderer,
            )
        }

        fn send(&mut self, event: Event, cursor: cosmic::iced::mouse::Cursor) -> Vec<Message> {
            let mut messages = Vec::new();
            let mut ui = self.ui();
            let _ = ui.update(&[event], cursor, &mut self.renderer, &mut cosmic::iced::core::clipboard::Null, &mut messages);
            self.cache = ui.into_cache();
            messages
        }

        fn focus(&mut self) {
            use cosmic::iced::core::widget::operation::{self, Operation, Outcome};
            let mut ui = self.ui();
            let mut op: Box<dyn Operation<()>> = Box::new(operation::focusable::focus_next());
            loop {
                ui.operate(&self.renderer, op.as_mut());
                match op.finish() {
                    Outcome::Chain(next) => op = next,
                    Outcome::None | Outcome::Some(()) => break,
                }
            }
            self.cache = ui.into_cache();
        }
    }

    fn toggles(messages: &[Message]) -> usize {
        messages.iter().filter(|m| matches!(m, Message::MenuToggle)).count()
    }

    #[test]
    fn more_button_opens_on_the_press_and_not_again_on_the_release() {
        use cosmic::iced::mouse;
        let mut b = MoreButton::new();
        let over = mouse::Cursor::Available(cosmic::iced::Point::new(13.0, 13.0));
        let _ = b.send(Event::Mouse(mouse::Event::CursorMoved { position: cosmic::iced::Point::new(13.0, 13.0) }), over);
        let pressed = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), over);
        assert_eq!(toggles(&pressed), 1, "the press opens the menu: {pressed:?}");
        let released = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)), over);
        assert_eq!(toggles(&released), 0, "the release of that click must not toggle it back: {released:?}");
    }

    #[test]
    fn more_button_opens_on_a_touch() {
        use cosmic::iced::{mouse, touch};
        let mut b = MoreButton::new();
        let at = cosmic::iced::Point::new(13.0, 13.0);
        let over = mouse::Cursor::Available(at);
        let id = touch::Finger(1);
        let down = b.send(Event::Touch(touch::Event::FingerPressed { id, position: at }), over);
        assert_eq!(toggles(&down), 1, "{down:?}");
        let up = b.send(Event::Touch(touch::Event::FingerLifted { id, position: at }), over);
        assert_eq!(toggles(&up), 0, "{up:?}");
    }

    #[test]
    fn more_button_opens_on_enter_while_focused() {
        use cosmic::iced::keyboard;
        let mut b = MoreButton::new();
        b.focus();
        let enter = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(keyboard::key::Named::Enter),
            modified_key: Key::Named(keyboard::key::Named::Enter),
            physical_key: Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let messages = b.send(enter, cosmic::iced::mouse::Cursor::Unavailable);
        assert_eq!(toggles(&messages), 1, "Enter on the focused ⋯ opens the menu: {messages:?}");
    }

    #[test]
    fn more_button_press_elsewhere_does_nothing() {
        use cosmic::iced::mouse;
        let mut b = MoreButton::new();
        let off = mouse::Cursor::Available(cosmic::iced::Point::new(40.0, 40.0));
        let pressed = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), off);
        let released = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)), off);
        assert_eq!(toggles(&pressed) + toggles(&released), 0);
    }

    const OPEN_LINK_HELPER: &str = "LUME_TERM_TEST_OPEN_LINK_HELPER";
    const OPEN_LINK_LOG: &str = "LUME_TERM_TEST_OPEN_LINK_LOG";

    fn count_zombie_children(parent_pid: u32) -> usize {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return 0;
        };
        let mut zombies = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())) {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((_, after)) = stat.rsplit_once(") ") else {
                continue;
            };
            let mut fields = after.split_whitespace();
            let Some(state) = fields.next() else { continue };
            let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if ppid == parent_pid && state == "Z" {
                zombies += 1;
            }
        }
        zombies
    }

    fn count_lines(path: &Path) -> usize {
        std::fs::read_to_string(path).map_or(0, |s| s.lines().count())
    }

    /// Subprocess helper for `open_external_url_reaps_children_without_zombies`.
    /// No-op in a normal test run.
    #[test]
    fn open_link_reaper_helper() {
        if std::env::var_os(OPEN_LINK_HELPER).is_none() {
            return;
        }
        let log_path = std::path::PathBuf::from(std::env::var_os(OPEN_LINK_LOG).unwrap());
        const RUNS: usize = 10;
        for i in 0..RUNS {
            open_external_url(&format!("https://example.com/{i}"));
        }

        let start = Instant::now();
        while count_lines(&log_path) < RUNS {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "fake xdg-open only logged {} of {RUNS} runs",
                count_lines(&log_path)
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        let my_pid = std::process::id();
        let reap_start = Instant::now();
        while count_zombie_children(my_pid) > 0 && reap_start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let zombies = count_zombie_children(my_pid);
        assert_eq!(zombies, 0, "open_external_url left {zombies} zombie children");
    }

    #[test]
    fn open_external_url_reaps_children_without_zombies() {
        let dir = std::env::temp_dir().join(format!("lume-term-open-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("runs.log");
        let fake = dir.join("xdg-open");
        std::fs::write(
            &fake,
            "#!/bin/sh\necho \"$1\" >>\"$LUME_TERM_TEST_OPEN_LINK_LOG\"\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::open_link_reaper_helper"])
            .env(OPEN_LINK_HELPER, "1")
            .env(OPEN_LINK_LOG, &log_path)
            .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
            .status()
            .unwrap();

        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.success(), "open_link_reaper_helper failed (zombie children left behind)");
    }

    fn key_press_event(modifiers: Modifiers, key: Key) -> Event {
        use cosmic::iced::keyboard::{Location, key::Code};
        Event::Keyboard(KeyEvent::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(Code::KeyA),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        })
    }

    /// In `hoje` a pane's × closes the tab in use and asks nothing.
    #[test]
    fn a_pane_asks_only_in_nevoa_and_with_several_tabs() {
        for tabs in [1, 2, 9] {
            assert_eq!(Closes::of(false, tabs), Closes::Tab);
        }
        assert_eq!(Closes::of(true, 1), Closes::Pane);
        assert_eq!([2, 9].map(|tabs| Closes::of(true, tabs)), [Closes::Asks; 2]);
    }

    #[test]
    fn captured_plain_typing_is_not_dispatched() {
        use cosmic::iced::keyboard::key::Named;
        for (mods, key) in [
            (Modifiers::empty(), Key::Character("x".into())),
            (Modifiers::SHIFT, Key::Character("X".into())),
            (Modifiers::empty(), Key::Character(" ".into())),
            (Modifiers::empty(), Key::Named(Named::Enter)),
            (Modifiers::empty(), Key::Named(Named::Backspace)),
            (Modifiers::empty(), Key::Named(Named::Tab)),
            (Modifiers::empty(), Key::Named(Named::ArrowLeft)),
            (Modifiers::empty(), Key::Named(Named::Escape)),
        ] {
            assert!(
                !should_dispatch_key(event::Status::Captured, mods, &key),
                "plain typing ({mods:?}, {key:?}) must not dispatch when Captured"
            );
            assert!(
                subscription_event_message(key_press_event(mods, key), event::Status::Captured, iced::window::Id::RESERVED)
                    .is_none()
            );
        }
    }

    #[test]
    fn captured_shortcuts_and_function_keys_still_dispatch() {
        use cosmic::iced::keyboard::key::Named;
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        for (mods, key) in [
            (ctrl_shift, Key::Character("t".into())),
            (ctrl_shift, Key::Character("w".into())),
            (ctrl_shift, Key::Character("f".into())),
            (Modifiers::CTRL, Key::Character(",".into())),
            (Modifiers::CTRL, Key::Character("=".into())),
            (Modifiers::ALT, Key::Character("1".into())),
            (Modifiers::LOGO, Key::Character("1".into())),
            (Modifiers::empty(), Key::Named(Named::F11)),
            (Modifiers::SHIFT, Key::Named(Named::Insert)),
        ] {
            assert!(
                should_dispatch_key(event::Status::Captured, mods, &key),
                "shortcut ({mods:?}, {key:?}) must still dispatch when Captured (e.g. find input focused)"
            );
            assert!(matches!(
                subscription_event_message(key_press_event(mods, key), event::Status::Captured, iced::window::Id::RESERVED),
                Some(Message::Key(..))
            ));
        }
    }

    #[test]
    fn ignored_shortcut_dispatches_once() {
        use cosmic::iced::keyboard::key::Code;
        let ctrl_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let key = Key::Character("t".into());

        // Single KeyPressed with Ignored produces exactly one Message::Key.
        let pressed = key_press_event(ctrl_shift, key.clone());
        assert!(matches!(
            subscription_event_message(pressed, event::Status::Ignored, iced::window::Id::RESERVED),
            Some(Message::Key(m, _, k)) if m == ctrl_shift && k == key
        ));

        // Matching KeyReleased does not dispatch a second Message::Key.
        let released = Event::Keyboard(KeyEvent::KeyReleased {
            key: key.clone(),
            modified_key: key,
            physical_key: Physical::Code(Code::KeyT),
            location: cosmic::iced::keyboard::Location::Standard,
            modifiers: ctrl_shift,
        });
        assert!(subscription_event_message(released, event::Status::Ignored, iced::window::Id::RESERVED).is_none());
    }

    #[test]
    fn without_a_choice_the_terminal_starts_in_the_token_s_look() {
        let parsed = StartupLumeSettings::parse("{}");
        for dark in [true, false] {
            let p = parsed.initial_palette(dark);
            assert_eq!(p.accent, lume_ui::theme::accent(None, dark));
            assert_eq!(p.shell, lume_ui::tokens::shell::OPACITY);
        }
    }

    #[test]
    fn startup_lume_settings_parses_all_fields_from_single_json() {
        let parsed = StartupLumeSettings::parse(
            r##"{"ui_font_size":15.0,"accent":"#0a84ff","shell_opacity":0.85,"blur_enabled":true,"shell_animations":false}"##,
        );
        assert_eq!(parsed.text_scale, Some(15.0 / 13.0));
        assert_eq!(parsed.accent, Some(Color::from_rgb8(0x0a, 0x84, 0xff)));
        assert!((parsed.shell_opacity - 0.85).abs() < 1e-6);
        assert!(parsed.blur_enabled);
        assert!(!parsed.shell_animations);
        assert_eq!(parsed.cursor_animation(), CursorAnimation::Blink);

        let short_hex = StartupLumeSettings::parse(r##"{"accent":"#0f8","ui_font_size":99.0}"##);
        assert_eq!(short_hex.accent, Some(Color::from_rgb8(0x00, 0xff, 0x88)));
        assert_eq!(short_hex.text_scale, Some(18.0 / 13.0));
        assert_eq!(short_hex.cursor_animation(), CursorAnimation::Full);

        assert_eq!(StartupLumeSettings::parse("not json"), StartupLumeSettings::default());
    }

    #[test]
    fn set_monospace_family_if_changed_skips_when_already_matching() {
        use cosmic::iced::advanced::graphics::text::cosmic_text::{Family, FontSystem, fontdb};
        let mut db = fontdb::Database::new();
        db.set_monospace_family("JetBrains Mono");
        let mut fs = FontSystem::new_with_locale_and_db("en-US".to_string(), db);

        assert!(!set_monospace_family_if_changed(&mut fs, "JetBrains Mono"));
        assert!(set_monospace_family_if_changed(&mut fs, "Fira Code"));
        assert_eq!(fs.db().family_name(&Family::Monospace), "Fira Code");
        assert!(!set_monospace_family_if_changed(&mut fs, "Fira Code"));
    }

    #[test]
    fn window_resize_and_open_events_carry_their_window_id() {
        let popup_id = iced::window::Id::unique();
        let sz = iced::Size::new(300.0, 380.0);
        let opened = Event::Window(iced::window::Event::Opened { position: None, size: sz });
        let resized = Event::Window(iced::window::Event::Resized(sz));
        assert!(matches!(
            subscription_event_message(opened, event::Status::Ignored, popup_id),
            Some(Message::WindowOpened(id, s)) if id == popup_id && s == sz
        ));
        assert!(matches!(
            subscription_event_message(resized, event::Status::Ignored, popup_id),
            Some(Message::WindowResized(id, s)) if id == popup_id && s == sz
        ));
    }

    #[test]
    fn window_unfocused_subscription_event_carries_window_id() {
        let win_id = iced::window::Id::unique();
        let ev = Event::Window(iced::window::Event::Unfocused);
        assert!(matches!(
            subscription_event_message(ev, event::Status::Ignored, win_id),
            Some(Message::SurfaceUnfocused(id)) if id == win_id
        ));
    }
}
