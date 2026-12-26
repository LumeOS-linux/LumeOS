// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-settings: the shell's Settings as a window of its own, the port of
//! lumeos's modules/settings (SettingsWindow.qml and its pages).
//!
//! A GNOME Files-style window: a sidebar with the sections in three groups
//! (search toggle, title and "⋯" menu on top; search by label and keyword),
//! and the page pane (back/forward, the section's title, close). Pages are
//! built on their first visit and only run while on screen (see `pages`).
//!
//! It reads and writes the shell's settings.json (lume-settings-core
//! `store`); the QML shell watches the file and applies.
//!
//!   lume-settings [SECTION]   open (or raise) at SECTION (appearance, about...)
//!   lume-settings --close     close a running one
//!   lume-settings --quit      close it and end its process
//!   lume-settings --status    "shown <section>" of a running one

mod by_pointer;
mod color_picker;
mod demo;
mod even_row;
#[cfg(test)]
mod harness;
mod icons;
mod instance;
mod lang;
mod look;
mod mini;
mod names;
mod private_title;
mod profile;
mod pages;
mod sections;
mod select;
mod sheet_focus;
mod widgets;

use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::font::Weight;
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::widget::Stack;
use cosmic::iced::{self, Alignment, Background, Border, Color, Event, Length, Size, Subscription, event, window};
use cosmic::widget;
use cosmic::{Application, ApplicationExt, Element, executor};
use lume_settings_core::store::{self, Store};

use instance::Request;
use look::Look;
use pages::{Ctx, PageMsg, Pages};
use sections::{Info, Section};
use widgets::text;

const APP_ID: &str = "org.lumeos.Settings";
/// LumeOS Settings geometry: full-bleed straight Sequoia sidebar (248 px,
/// matches docs/settings-lume.html), subtle 1px vertical divider, 28 px search.
const SIDEBAR_INSET: f32 = 0.0;
const SIDEBAR_W: f32 = 248.0;
/// Back and forward in the new look's bar, as in Files.
const NAV_BTN: f32 = 30.0;
/// Between the two of them.
const NAV_GAP: f32 = 2.0;
/// Around the page, in the new look.
const PAGE_PAD: f32 = 26.0;
const SEARCH_H: f32 = widgets::TOOLBAR_H;
const ITEM_H: f32 = 32.0;
const NAV_PAD_X: f32 = 8.0;
/// From the search field to what it found.
const SEARCH_GAP: f32 = 10.0;
const STRIP_H: f32 = 54.0;
/// What a closed window still writes has this long before the process ends.
const QUIT_AFTER_MS: u64 = 400;
/// How long the process has to end by itself.
const QUIT_WAITS: Duration = Duration::from_secs(2);
const PAGE_TOP: f32 = 0.0;

fn main() -> cosmic::iced::Result {
    let arg = std::env::args().nth(1);
    let request = match arg.as_deref() {
        Some("-h" | "--help") => {
            println!("usage: lume-settings [SECTION | prewarm | --close | --quit | --status]");
            return Ok(());
        }
        // prewarm (the bar, after boot): start hidden when nobody runs it.
        Some("prewarm") => "prewarm".to_string(),
        Some("--close") => "close".to_string(),
        Some("--quit") => "quit".to_string(),
        Some("--status") => "status".to_string(),
        Some(s) => format!("open {s}"),
        None => "open".to_string(),
    };
    let prewarm = request == "prewarm";
    // A running instance is warm already: prewarm asks it nothing.
    if let Some(answer) = instance::forward(if prewarm { "status" } else { &request }) {
        if request == "status" {
            println!("{answer}");
        }
        if request == "quit" && !(answer == "ok" && instance::ended(Duration::from_secs(5))) {
            eprintln!("lume-settings: the one that is running did not end ({answer})");
            std::process::exit(1);
        }
        return Ok(());
    }
    icons::set_dropdown_check();
    match request.as_str() {
        "close" => return Ok(()),
        // One that is there and does not answer did not end.
        "quit" if instance::ended(Duration::ZERO) => return Ok(()),
        "quit" => {
            eprintln!("lume-settings: the one that is running does not answer");
            std::process::exit(1);
        }
        "status" => {
            println!("not running");
            return Ok(());
        }
        _ => {}
    }
    if !instance::claim() {
        // Lost the race to another start: hand it the request.
        if !prewarm {
            instance::forward(&request);
        }
        return Ok(());
    }
    let section = arg.as_deref().and_then(open_target).unwrap_or(Section::Appearance);
    // No main window: the window comes and goes (show, hide) while the
    // process stays, warm, for the next open.
    // No MSAA: it costs every frame with a mesh about 1 ms of GPU even at
    // 1100x720 (measured on the dummy, F71), and much more at 4K. The
    // Displays pictures smooth their edges themselves (`art::Raster`).
    let settings = Settings::default().no_main_window(true).exit_on_close(false);
    let flags = Flags { section, hidden: prewarm };
    let result = cosmic::app::run::<App>(lume_ui::settings(settings), flags);
    instance::release();
    result
}

/// The section of `id`, and a place inside it: `displays/dock` (the Dock &
/// Edge Zones tab), `displays/android` (Universal Control), `devices/pair` (the pairing dialog, with its code).
fn open_target(id: &str) -> Option<Section> {
    let (section, inside) = id.split_once('/').unwrap_or((id, ""));
    let target = Section::from_id(section);
    match inside {
        "dock" => pages::displays::request_dock_tab(),
        "android" => pages::displays::request_android_tab(),
        "pair" => pages::devices::request_pair_modal(),
        "check" if target == Some(Section::Updates) => pages::updates::request_check(),
        _ => {}
    }
    target
}

/// Tells the frame clock the refresh of the display the window opens on
/// (the focused one): a page's motion steps by its refreshes.
fn read_refresh() -> Task<Message> {
    cosmic::task::future(async {
        let hz = if lume_shell_core::hypr::is_lume_comp() {
            lume_shell_core::monitors::lume_wm::lume_comp::snapshot()
                .await
                .ok()
                .and_then(|wm| wm.focused_output_ref().map(|o| o.refresh_hz))
        } else {
            lume_shell_core::hypr::request("j/monitors")
                .await
                .ok()
                .and_then(|j| serde_json::from_str::<Vec<lume_shell_core::hypr::Monitor>>(&j).ok())
                .and_then(|ms| ms.iter().find(|m| m.focused).map(|m| m.refresh))
        };
        if let Some(hz) = hz {
            lume_ui::pace::set_refresh(hz as f32);
        }
        Message::Nop
    })
}

struct Flags {
    section: Section,
    /// Started by prewarm: no window, the pages built.
    hidden: bool,
}

/// The window's size and its least (the QML's).
const WINDOW_SIZE: Size = Size::new(1100.0, 720.0);
const WINDOW_MIN: Size = Size::new(900.0, 600.0);

#[derive(Debug, Clone)]
enum Message {
    Select(Section),
    Back,
    Forward,
    Query(String),
    SearchSubmit,
    Drag,
    /// The compositor asks the window to go (Super+Q, the title bar's ×), or
    /// its surface ended.
    CloseRequested(window::Id),
    Key(Key, Modifiers),
    Page(PageMsg),
    Instance(Request),
    /// Ends the process, with no window open.
    Quit,
    StoreChanged,
    /// The shell's look changed (light/dark, accent): lume_ui::theme.
    Palette(lume_ui::palette::Palette),
    /// Window traffic lights (LumeOS Coral / Blue / Teal).
    Lights(lume_ui::lights::Event),
    /// Window menu chevron (`⌄`, same options as hyprbars).
    WindowMenu,
    SelectOpen(select::OpenRequest),
    SelectHover(Option<usize>),
    SelectPick(usize),
    /// A click on a row of the open list.
    SelectClick(usize),
    SelectClose,
    /// A list is about to be drawn for the first time. It is scrolled to its
    /// chosen row only then: before, there is nothing to scroll, and after, its
    /// first rows were seen.
    SelectShown(window::Id),
    Scale(f32),
    /// What the compositor says a window is: full screen, maximized.
    Mode(window::Id, lume_ui::window_state::Mode),
    Frame,
    /// The loop went round since a title was asked for (`private_title`).
    Titled(window::Id),
    /// The window is being drawn, told while `private_title` waits for it.
    Drawn(window::Id),
    Demo(Demo),
    Nop,
}

struct App {
    core: Core,
    /// The window, while it is up.
    win: Option<window::Id>,
    /// Currently open Wayland `xdg_popup` for a LumeSelect dropdown.
    select_popup: Option<select::PopupState>,
    /// Drives 3 `RedrawRequested` frames after `SelectPick` so `LumeSelect::update`
    /// flushes `take_result` immediately even if the user doesn't move the pointer.
    select_flush: u8,
    /// Mirrors `pages::shortcuts::Page`'s active key-recording target so Escape
    /// cancels recording instead of dismissing a modal or closing Settings.
    shortcut_recording: Option<String>,
    ctx: Ctx,
    pages: Pages,
    section: Section,
    back: Vec<Section>,
    forward: Vec<Section>,
    query: String,
    demo_scroll: Option<usize>,
    /// The account row: the user's name (passwd) and initials.
    account: (String, String),
    lights: lume_ui::lights::State,
    maximized: bool,
    /// What the window is called, and whether a secret may be drawn in it.
    title: private_title::Title,
}

static PAGE_SCROLL: std::sync::LazyLock<widget::Id> = std::sync::LazyLock::new(|| widget::Id::new("settings-page"));

/// One step of the profiling demo (LUME_SETTINGS_DEMO): page changes, then
/// a long scroll, then the window closes and the marks are written.
#[derive(Debug, Clone)]
enum Demo {
    Page(usize),
    Scroll(usize),
    End,
}

const DEMO_PAGES: [Section; 8] = [
    Section::Keyboard,
    Section::Wifi,
    Section::Displays,
    Section::About,
    Section::Appearance,
    Section::Power,
    Section::Mouse,
    Section::Shortcuts,
];
/// Down and back, 9 px a frame of the monitor.
const DEMO_SCROLL_STEPS: usize = 360;

/// The local user for the account row: the name from passwd's GECOS (its
/// first field), else the login; and its initials (two at most).
pub(crate) fn account() -> (String, String) {
    let login = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let gecos = std::fs::read_to_string("/etc/passwd")
        .ok()
        .and_then(|p| {
            p.lines()
                .map(|l| l.split(':').collect::<Vec<_>>())
                .find(|f| f.len() > 4 && f[0] == login)
                .map(|f| f[4].split(',').next().unwrap_or("").trim().to_string())
        })
        .unwrap_or_default();
    let raw = if gecos.is_empty() { login } else { gecos };
    let mut chars = raw.chars();
    let name = match chars.next() {
        Some(first) if first.is_lowercase() => format!("{}{}", first.to_uppercase(), chars.as_str()),
        _ => raw,
    };
    let initials = name.split_whitespace().take(2).filter_map(|w| w.chars().next()).flat_map(char::to_uppercase).collect();
    (name, initials)
}

fn later(ms: u64, msg: Message) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(Duration::from_millis(ms)).await;
        msg
    })
}

static SEARCH_ID: std::sync::LazyLock<widget::Id> = std::sync::LazyLock::new(|| widget::Id::new("settings-search"));

/// The window's own selector in Lua (Hyprland 0.57 dispatches).
fn lua_for_window(body: &str) -> String {
    format!(
        "function() for _, w in ipairs(hl.get_windows()) do if w.class == '{APP_ID}' then local sel = 'address:' .. w.address {body} end end end"
    )
}

/// Brings the window to the workspace being looked at, focuses and raises
/// it (native `lume-comp` IPC when running under `lume-comp`, else Hyprland Lua).
fn raise_task() -> Task<Message> {
    if lume_shell_core::hypr::is_lume_comp() {
        return cosmic::task::future(async move {
            if let Ok(wm) = lume_shell_core::monitors::lume_wm::lume_comp::snapshot().await
                && let Some(win) = wm.windows.iter().find(|w| w.app_id == APP_ID)
            {
                let active_ws = wm
                    .focused_output_ref()
                    .map(|o| o.active_workspace)
                    .filter(|&id| id > 0)
                    .or_else(|| wm.workspaces.iter().find(|ws| ws.active && ws.id > 0).map(|ws| ws.id));
                if let Some(ws_id) = active_ws
                    && win.workspace_id != ws_id
                {
                    let _ = lume_shell_core::monitors::lume_wm::lume_comp::send_action(
                        lume_shell_core::monitors::lume_wm::WmAction::MoveWindowToWorkspace {
                            id: win.id.clone(),
                            workspace: ws_id,
                        },
                    )
                    .await;
                }
                let _ = lume_shell_core::monitors::lume_wm::lume_comp::send_action(
                    lume_shell_core::monitors::lume_wm::WmAction::FocusWindow { id: win.id.clone() },
                )
                .await;
            }
            Message::Nop
        });
    }
    let body = "local ws = hl.get_active_workspace() \
        if ws and w.workspace and w.workspace.id ~= ws.id then \
        hl.dispatch(hl.dsp.window.move({window=sel, workspace=ws.id, follow=false})) end \
        hl.dispatch(hl.dsp.focus({window=sel})) \
        hl.dispatch(hl.dsp.window.alter_zorder({mode='top', window=sel})) \
        hl.timer(function() local v = hl.get_window(sel) \
        if v and v.at and v.size then hl.dispatch(hl.dsp.cursor.move({\
        x=math.floor(v.at.x + v.size.x / 2), y=math.floor(v.at.y + v.size.y / 2)})) end \
        end, {timeout=60, type='oneshot'})";
    let expr = lua_for_window(body);
    cosmic::task::future(async move {
        lume_shell_core::hypr::dispatch(&expr).await;
        Message::Nop
    })
}

/// Opened from the launcher, the window maps while the launcher's layer
/// still holds the keyboard, and focus goes back to the previous window when
/// that layer unmaps: shortly after mapping, take it (the QML's focusKick).
fn focus_kick() -> Task<Message> {
    if lume_shell_core::hypr::is_lume_comp() {
        return cosmic::task::future(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Ok(wm) = lume_shell_core::monitors::lume_wm::lume_comp::snapshot().await
                && let Some(win) = wm.windows.iter().find(|w| w.app_id == APP_ID && !w.focused)
            {
                let _ = lume_shell_core::monitors::lume_wm::lume_comp::send_action(
                    lume_shell_core::monitors::lume_wm::WmAction::FocusWindow { id: win.id.clone() },
                )
                .await;
            }
            Message::Nop
        });
    }
    let body = "hl.dispatch(hl.dsp.focus({window=sel})) \
        hl.dispatch(hl.dsp.window.alter_zorder({mode='top', window=sel})) \
        hl.dispatch(hl.dsp.cursor.move({x=math.floor(w.at.x + w.size.x / 2), y=math.floor(w.at.y + w.size.y / 2)}))";
    let expr = format!(
        "function() local a = hl.get_active_window() if a and a.class == '{APP_ID}' then return end ({})() end",
        lua_for_window(body)
    );
    cosmic::task::future(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        lume_shell_core::hypr::dispatch(&expr).await;
        Message::Nop
    })
}

fn store_changes() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(1, async |mut out| {
        use iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let path = store::default_path();
            if let Err(e) = lume_settings_core::watch::watch_file_while(&path, || !tx.is_closed(), || {
                let _ = tx.send(());
            }) {
                log::warn!("watching {}: {e}", path.display());
            }
        });
        while rx.recv().await.is_some() {
            if out.send(Message::StoreChanged).await.is_err() {
                break;
            }
        }
        std::future::pending().await
    })
}

impl App {
    fn animating(&self) -> bool {
        self.demo_scroll.is_some() || self.select_flush > 0
    }

    fn refresh_look(&mut self) {
        let accent = self.ctx.store.get("accent").and_then(|v| v.as_str()).map(str::to_string);
        self.ctx.look = Look::read(accent.as_deref());
        if let Some(px) = self.ctx.store.get("ui_font_size").and_then(|v| v.as_f64())
            && px.is_finite()
        {
            lume_ui::text::set_scale((px.clamp(10.5, 18.0) as f32) / 13.0);
        }
    }

    fn set_status(&self) {
        let state = if self.win.is_some() { "shown" } else { "hidden" };
        *instance::STATUS.lock().unwrap() = format!("{state} {}", self.section.info().id);
    }

    /// Maps the window over the warm process, on `section` when given. A
    /// fresh opening starts as a cold start would: no history, no search.
    fn show(&mut self, section: Option<Section>) -> Task<Message> {
        if self.win.is_some() {
            let go = match section {
                Some(s) => self.go(s, true),
                None => Task::none(),
            };
            return Task::batch([go, raise_task()]);
        }
        profile::mark("open");
        if let Some(s) = section {
            self.section = s;
        }
        self.back = self.section.parent().into_iter().collect();
        self.forward.clear();
        self.query.clear();
        self.lights = lume_ui::lights::State::default();
        let (id, opened) = window::open(window::Settings {
            size: WINDOW_SIZE,
            min_size: Some(WINDOW_MIN),
            // No frame of our own: Hyprland's title bar (hyprbars) is the window's.
            decorations: false,
            // Opaque all over: the compositor leaves out what is behind. With a
            // glass sidebar, `view_window` says what is left of that.
            transparent: false,
            exit_on_close_request: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: APP_ID.to_string(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.win = Some(id);
        self.title = private_title::Title::default();
        self.maximized = false;
        let title = self.name_window(id, private_title::PLAIN);
        lume_ui::sidebar::set_fullscreen(false);
        self.set_status();
        Task::batch([
            opened.map(|_| cosmic::Action::App(Message::Nop)),
            window::scale_factor(id).map(|s| cosmic::Action::App(Message::Scale(s))),
            title,
            self.show_page(),
            focus_kick(),
            read_refresh(),
        ])
    }

    fn name_window(&mut self, id: window::Id, title: &str) -> Task<Message> {
        self.set_window_title(title.into(), id).chain(cosmic::task::message(Message::Titled(id)))
    }

    /// After every message: the title goes before a secret is drawn, and comes back after it is
    /// gone, whatever took it away (its button, another page, the window).
    fn guard_secret(&mut self, event: private_title::Event) -> Task<Message> {
        let title = match self.win {
            Some(id) => self
                .title
                .next(event, self.pages.wants_secret(self.section))
                .map_or_else(Task::none, |title| self.name_window(id, title)),
            None => Task::none(),
        };
        self.pages.allow_secret(self.win.is_some() && self.title.shows());
        title
    }

    fn close_select_popup(&mut self) -> Task<Message> {
        select::set_active_select(None);
        match self.select_popup.take() {
            Some(pop) => cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(pop.id),
            None => Task::none(),
        }
    }

    /// Unmaps the window; the process and its pages stay.
    fn hide(&mut self) -> Task<Message> {
        let popup_close = self.close_select_popup();
        self.shortcut_recording = None;
        let Some(id) = self.win.take() else {
            return popup_close;
        };
        lume_ui::sidebar::set_fullscreen(false);
        self.ctx.page_scroll.reset();
        self.pages.left(self.section);
        self.pages.before_exit();
        self.lights = lume_ui::lights::State::default();
        self.set_status();
        profile::flush();
        // The Displays pictures and their renderer go, while the window is
        // still there to reach the GPU cache.
        let pictures = iced::runtime::image::evict(pages::displays::art::release_all());
        Task::batch([popup_close, pictures.chain(window::close(id))])
    }

    /// Goes to `section`, recording history unless moving along it.
    fn go(&mut self, section: Section, record: bool) -> Task<Message> {
        if section == self.section {
            return self.close_select_popup();
        }
        let popup_close = self.close_select_popup();
        if self.section == Section::Shortcuts {
            self.shortcut_recording = None;
        }
        if record {
            self.back.push(self.section);
            // Into a page of General from elsewhere: General sits between
            // (Back leads there, as in the Tahoe's General › About).
            if let Some(parent) = section.parent().filter(|&p| p != self.section) {
                self.back.push(parent);
            }
            self.forward.clear();
        }
        self.pages.left(self.section);
        // Out of Displays: its pictures and their renderer go.
        let pictures = match self.section {
            Section::Displays => iced::runtime::image::evict(pages::displays::art::release_all()),
            _ => Task::none(),
        };
        // The Mac swaps panes at once, without a slide.
        self.section = section;
        self.set_status();
        Task::batch([popup_close, pictures, self.show_page()])
    }

    fn dismiss_modal(&mut self) -> Task<Message> {
        let msg = match self.section {
            Section::Wifi => Some(PageMsg::Wifi(pages::wifi::Msg::CancelPassword)),
            Section::Displays => Some(PageMsg::Displays(pages::displays::Msg::Revert)),
            Section::Bluetooth => self.pages.dismissal(self.section),
            Section::Updates => self.pages.dismissal(self.section),
            Section::Appearance => Some(PageMsg::Appearance(pages::appearance::Msg::Picker(
                color_picker::PickerMsg::Cancel,
            ))),
            Section::Decorations => Some(PageMsg::Decorations(pages::decorations::Msg::Picker(
                color_picker::PickerMsg::Cancel,
            ))),
            Section::Devices => Some(PageMsg::Devices(pages::devices::Msg::CloseModal)),
            Section::Shortcuts => Some(PageMsg::Shortcuts(pages::shortcuts::Msg::CloseNewModal)),
            _ => None,
        };
        match msg {
            Some(m) => self.update(Message::Page(m)),
            None => Task::none(),
        }
    }

    fn track_shortcut_recording(&mut self, msg: &pages::shortcuts::Msg) {
        const MODAL_RECORD_ID: &str = "__new_shortcut_modal__";
        match msg {
            pages::shortcuts::Msg::StartRecord(id) => {
                if self.shortcut_recording.as_deref() == Some(id.as_str()) {
                    self.shortcut_recording = None;
                } else {
                    self.shortcut_recording = Some(id.clone());
                }
            }
            pages::shortcuts::Msg::StartModalRecord => {
                if self.shortcut_recording.as_deref() == Some(MODAL_RECORD_ID) {
                    self.shortcut_recording = None;
                } else {
                    self.shortcut_recording = Some(MODAL_RECORD_ID.to_string());
                }
            }
            pages::shortcuts::Msg::KeyCaptured(key, _) => {
                let bare = matches!(
                    key,
                    Key::Unidentified
                        | Key::Named(
                            Named::Shift
                                | Named::Control
                                | Named::Alt
                                | Named::Super
                                | Named::Meta
                                | Named::Hyper
                                | Named::AltGraph
                                | Named::CapsLock
                                | Named::NumLock
                                | Named::ScrollLock
                                | Named::Fn
                                | Named::FnLock
                        )
                );
                if !bare {
                    self.shortcut_recording = None;
                }
            }
            pages::shortcuts::Msg::ResetBind(id) | pages::shortcuts::Msg::DeleteCustom(id) => {
                if self.shortcut_recording.as_deref() == Some(id.as_str()) {
                    self.shortcut_recording = None;
                }
            }
            pages::shortcuts::Msg::CloseNewModal | pages::shortcuts::Msg::ClearModalKeys => {
                if self.shortcut_recording.as_deref() == Some(MODAL_RECORD_ID) {
                    self.shortcut_recording = None;
                }
            }
            pages::shortcuts::Msg::ResetAll
            | pages::shortcuts::Msg::OpenNewModal
            | pages::shortcuts::Msg::SubmitNewShortcut => {
                self.shortcut_recording = None;
            }
            _ => {}
        }
    }

    fn show_page(&mut self) -> Task<Message> {
        self.pages
            .show(self.section, &self.ctx)
            .map(|m| cosmic::Action::App(Message::Page(m)))
    }

    fn open_search(&mut self) -> Task<Message> {
        widget::text_input::focus(SEARCH_ID.clone())
    }

    fn close_search(&mut self) {
        self.query.clear();
    }



    // ---- view pieces ------------------------------------------------------

    /// A sidebar row (matches settings-lume.html `.s-nav-item`): 22 px squircle
    /// icon (translucent white plate when active), 13 px Medium/Semibold label,
    /// subtle hover plate on inactive items, accent pill with soft shadow when active.
    fn sidebar_item(&self, info: &'static Info, active_listed: bool) -> Element<'_, Message> {
        let look = self.ctx.look;
        let active = info.section == self.section || (info.section == self.section.sidebar_row() && !active_listed);
        if widgets::nevoa() {
            let place = lume_ui::shell::side::item(info.label, Message::Select(info.section))
                .icon(widgets::tile_state(info, 24.0, 6.5, look.dark, active))
                .chosen(active)
                .focused(self.frame_lights().active);
            return by_pointer::by_pointer(place.view(look.palette));
        }
        let ink = if active { Color::WHITE } else { look.fg };
        let weight = if active { Weight::Semibold } else { Weight::Medium };
        let label = text::<Message>(info.label, 13.0, ink, weight).wrapping(iced::widget::text::Wrapping::None);
        let content = widget::row::with_children(vec![
            widgets::tile_state(info, 24.0, 6.5, look.dark, active),
            label.into(),
        ])
        .spacing(9)
        .align_y(Alignment::Center);
        let accent = look.accent;
        let row = widget::container(content)
            .width(Length::Fill)
            .height(ITEM_H)
            .padding([0, 8])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: active.then_some(Background::Color(accent)),
                border: Border { radius: 9.0.into(), ..Default::default() },
                shadow: if active {
                    iced::Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                        offset: iced::Vector::new(0.0, 2.0),
                        blur_radius: 8.0,
                    }
                } else {
                    iced::Shadow::default()
                },
                ..Default::default()
            })));
        let item: Element<'_, Message> = if active {
            row.into()
        } else {
            widgets::hover_bg(row, Color::from_rgba(0.50, 0.53, 0.59, 0.12), 9.0)
        };
        let item = widget::mouse_area(item).interaction(iced::mouse::Interaction::Pointer).on_press(Message::Select(info.section));
        lume_ui::told::chosen(active, item)
    }

    /// LumeOS account card at the top of the sidebar (matches settings-lume.html `.s-profile`).
    fn account_row(&self) -> Element<'_, Message> {
        use lume_ui::symbol::{sym, symbol};
        let look = self.ctx.look.on_glass();
        let (name, initials) = (&self.account.0, &self.account.1);
        let avatar = if widgets::nevoa() {
            lume_ui::shell::avatar::avatar(initials.as_str(), 0, self.ctx.look.palette)
        } else {
            widgets::squircle_gradient(
                0x2563EB,
                0x14B8A6,
                34.0,
                text::<Message>(initials.as_str(), 14.0, Color::WHITE, Weight::Bold).into(),
            )
        };
        let subtitle = if lume_shell_core::hypr::is_lume_comp() {
            "LumeOS 1.0"
        } else {
            "LumeOS 1.0 · Hyprland"
        };
        // Read on the veil under the pointer too.
        let faint = look.palette.on_row(look.fg_subtle, lume_ui::palette::READS);
        let names = widget::column::with_children(vec![
            text::<Message>(name.as_str(), 13.0, look.fg, Weight::Semibold).wrapping(iced::widget::text::Wrapping::None).into(),
            text::<Message>(subtitle, 11.0, faint, Weight::Normal).into(),
        ])
        .spacing(1)
        .width(Length::Fill);
        let chev_ink = if widgets::nevoa() {
            // As it is on the solid sidebar, and a mark that is seen on glass:
            // `on_row` takes a whole ink.
            look.palette.on_row(look::mix(look.fg, look.sidebar_bg, 0.45), lume_ui::palette::SEEN)
        } else {
            Color { a: 0.45, ..look.fg }
        };
        let chev = symbol(sym::CHEVRON_RIGHT, 10.5, Weight::Semibold)
            .class(cosmic::style::Text::Color(chev_ink));
        let inner = widget::row::with_children(vec![avatar, names.into(), chev.into()])
            .spacing(10)
            .align_y(Alignment::Center);
        if widgets::nevoa() {
            // On the sidebar itself, with a veil under the pointer.
            let row = widget::container(inner).width(Length::Fill).padding([8, 9]);
            let row = widgets::hover_bg(row, look.palette.control.row_lit, lume_ui::tokens::now().side.radius);
            return widget::container(
                widget::mouse_area(row).interaction(iced::mouse::Interaction::Pointer).on_press(Message::Select(Section::About)),
            )
            .padding([0.0, NAV_PAD_X, 4.0, NAV_PAD_X])
            .into();
        }
        let bg = lume_ui::sidebar::plate(look.card_bg, self.lights.active);
        let edge = look.card_edge;
        let card = widget::container(inner)
            .width(Length::Fill)
            .padding([8, 9])
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: widgets::RADIUS_TOOLBAR.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
        widget::container(
            widget::mouse_area(card)
                .interaction(iced::mouse::Interaction::Pointer)
                .on_press(Message::Select(Section::About)),
        )
        .padding([6.0, NAV_PAD_X, 6.0, NAV_PAD_X])
        .into()
    }

    /// The search field (canonical `TOOLBAR_H` = 28 px, `RADIUS_TOOLBAR` = 9 px).
    fn search_field(&self) -> Element<'_, Message> {
        use lume_ui::symbol::{sym, symbol};
        let look = self.ctx.look.on_glass();
        let subtle = Color { a: 0.45, ..look.fg };
        if widgets::nevoa() {
            let input = widget::text_input("Search settings…", &self.query)
                .id(SEARCH_ID.clone())
                .on_input(Message::Query)
                .on_submit(|_| Message::SearchSubmit);
            let clear = (!self.query.is_empty()).then(|| Message::Query(String::new()));
            // In the bar, on the line of the title.
            return widget::container(widgets::search_box(input, clear, true, &look)).padding([0.0, NAV_PAD_X]).into();
        }
        let input_px = widgets::scaled_px(widgets::FONT_CTL);
        let line = widgets::line_px(input_px);
        let input = widget::text_input("Search settings…", &self.query)
            .style(widgets::field_style(widgets::FieldEdge::Capsule, &look))
            .size(input_px)
            .line_height(iced::widget::text::LineHeight::Absolute(line.into()))
            .padding(0)
            .width(Length::Fill)
            .id(SEARCH_ID.clone())
            .on_input(Message::Query)
            .on_submit(|_| Message::SearchSubmit);
        let mut row = widget::row::with_capacity(3)
            .push(symbol(sym::MAGNIFYINGGLASS, 12.0, Weight::Medium).class(cosmic::style::Text::Color(subtle)))
            .push(input)
            .spacing(7)
            .align_y(Alignment::Center);
        if !self.query.is_empty() {
            let clear = widget::button::custom(symbol(sym::XMARK_CIRCLE_FILL, 13.0, Weight::Normal).class(cosmic::style::Text::Color(subtle)))
                .padding(0)
                .class(cosmic::style::Button::Text)
                .on_press(Message::Query(String::new()));
            row = row.push(lume_ui::told::called("Clear", clear));
        }
        let bg = lume_ui::sidebar::plate(look.sidebar_search, self.lights.active);
        let edge = look.card_edge;
        let capsule = widget::container(row)
            .height(SEARCH_H)
            .width(Length::Fill)
            .padding([0, 10])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: widgets::RADIUS_TOOLBAR.into(), width: 1.0, color: edge },
                ..Default::default()
            })));
        widget::container(capsule).padding([0.0, NAV_PAD_X]).into()
    }

    fn sidebar(&self) -> Element<'_, Message> {
        let look = self.ctx.look;
        // Top header band: LumeOS window controls (matches `.win-lights`). In
        // the new look they are in the bar over the sidebar and the page.
        let top_bar = widget::row::with_children(vec![
            lume_ui::lights::view(self.lights, look.dark, Message::Lights),
            widget::Space::new().width(Length::Fill).into(),
        ])
        .align_y(Alignment::Center)
        .width(Length::Fill);
        let top = widget::mouse_area(
            widget::container(top_bar).padding([8.0, NAV_PAD_X, 14.0, 9.0]).width(Length::Fill),
        )
        .begins_a_drag().on_press(Message::Drag);

        let mut col = widget::column::with_capacity(4);
        if !widgets::nevoa() {
            col = col.push(top).push(self.search_field());
        }
        let searching = !self.query.trim().is_empty();
        if !searching {
            col = col.push(self.account_row());
        } else {
            // The bar leaves some of it under the field.
            col = col.push(widget::Space::new().height(if widgets::nevoa() { 0.0 } else { SEARCH_GAP }));
        }

        let groups = sections::filtered(&self.query);
        let active_listed = groups.iter().any(|(_, v)| v.iter().any(|i| i.section == self.section));
        let mut nav = widget::column::with_capacity(groups.len() * 2 + 1).spacing(2);
        if groups.is_empty() {
            nav = nav.push(
                widget::container(text::<Message>("No Results", 12.5, look.on_glass().fg_subtle, Weight::Normal))
                    .center_x(Length::Fill)
                    .padding([16, 0, 0, 0]),
            );
        }
        for (gi, (_, items)) in groups.into_iter().enumerate() {
            if gi > 0 {
                // Crisp 1 px group separator matching `.s-nav-sep`.
                nav = nav.push(
                    widget::container(widgets::fill(look.row_divider, Length::Fill, 1))
                        .padding([6, 8])
                        .width(Length::Fill),
                );
            }
            for item in items {
                nav = nav.push(self.sidebar_item(item, active_listed));
            }
        }
        // The window's only see-through part, over the compositor's blur.
        let bg = if widgets::nevoa() {
            // Of one sheet with the bar over it.
            lume_ui::sidebar::sheet(&look.palette, self.frame_lights().active)
        } else {
            lume_ui::sidebar::plate(look.sidebar_bg, self.lights.active)
        };

        let faded_list = widgets::edge_fade_scroll(
            widget::container(nav).padding([4.0, NAV_PAD_X, 12.0, NAV_PAD_X]).width(Length::Fill),
            self.select_popup.is_some() || self.pages.has_modal(self.section),
            bg,
            22.0,
            18.0,
            20.0,
        );
        col = col.push(faded_list);

        widget::container(col.height(Length::Fill))
            .width(SIDEBAR_W)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                // On whole pixels, as the bar over it ends.
                snap: widgets::nevoa(),
                ..Default::default()
            })))
            .into()
    }

    /// The section's page, scrolled, with `padding` around it.
    fn page_body(&self, padding: [f32; 4]) -> Element<'_, Message> {
        let page: Element<'_, Message> = match self.pages.view(self.section, &self.ctx) {
            Some(v) => v.map(Message::Page),
            None => widget::Space::new().into(),
        };
        let page = widget::container(page).max_width(widgets::PAGE_MAX_W).width(Length::Fill);
        let page = widget::container(page).center_x(Length::Fill);
        lume_ui::shell::fast_wheel::fast_wheel(
            widgets::viewport_spy(
                widget::container(page)
                    .padding(padding)
                    .width(Length::Fill)
                    .into(),
                self.ctx.page_scroll.clone(),
            ),
        )
        .id(PAGE_SCROLL.clone())
        .locked(self.select_popup.is_some() || self.pages.has_modal(self.section))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// The window's focus as its frame shows it. An open list of choices is a
    /// part of the window: in the new look it does not dim it, though the
    /// compositor gives the list the focus.
    fn frame_lights(&self) -> lume_ui::lights::State {
        let active = self.lights.active || (widgets::nevoa() && self.select_popup.is_some());
        lume_ui::lights::State { active, ..self.lights }
    }

    /// The window in the new look: one bar along its top, and under it the
    /// sidebar and the page.
    fn framed(&self) -> Element<'_, Message> {
        use lume_ui::lights::{self, Light};
        use lume_ui::shell::window::{self as frame, Event as Bar};
        use iced::core::text::{Ellipsize, EllipsizeHeightLimit};
        use lume_ui::symbol::{sym, symbol};
        let p = self.ctx.look.palette;
        let t = lume_ui::tokens::now();
        let arrow = |glyph, on: bool, name: &'static str, message: Message| -> Element<'_, Message> {
            let color = if on { p.fg } else { p.off(p.fg, t.control.disabled) };
            let glyph = widget::container(symbol(glyph, 13.0, Weight::Medium).class(cosmic::style::Text::Color(color))).center_x(NAV_BTN).center_y(frame::tool_h());
            if !on {
                return glyph.into();
            }
            let arrow = widget::mouse_area(widgets::hover_bg(glyph, p.control.fill_2, t.control.radius_small))
                .interaction(iced::mouse::Interaction::Pointer)
                .on_press(message);
            lume_ui::told::called(name, arrow)
        };
        let nav = widget::row::with_children(vec![
            arrow(sym::CHEVRON_LEFT, !self.back.is_empty(), "Back", Message::Back),
            arrow(sym::CHEVRON_RIGHT, !self.forward.is_empty(), "Forward", Message::Forward),
        ])
        .spacing(NAV_GAP);
        let name = |section: Section, color: Color, strong: bool| {
            lume_ui::text::styled(section.info().label, lume_ui::text::Style::Title3, strong)
                .wrapping(iced::widget::text::Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(color))
        };
        let here = name(self.section, if self.frame_lights().active { p.fg } else { p.fg_subtle }, true);
        let title: Vec<Element<'_, Message>> = match self.section.parent() {
            Some(parent) => vec![
                widget::mouse_area(name(parent, p.fg_subtle, false))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .on_press(Message::Select(parent))
                    .into(),
                symbol(sym::CHEVRON_RIGHT, 10.0, Weight::Medium).class(cosmic::style::Text::Color(p.fg_subtle)).into(),
                here.into(),
            ],
            None => vec![here.into()],
        };
        // Right after the arrows. The page this one is in is the first to be cut.
        let title = widget::container(widgets::last_whole(title, 8.0)).padding([0.0, t.window.title_end - t.window.gap, 0.0, 0.0]);
        let bar = frame::bar(self.frame_lights(), p, |event| match event {
            Bar::Lights(e) => Message::Lights(e),
            Bar::Menu => Message::WindowMenu,
            Bar::Drag => Message::Drag,
            Bar::Zoom => Message::Lights(lights::Event::Press(Light::Zoom)),
        })
        .maximized(self.maximized)
        .side(self.search_field())
        .nav(nav)
        .tabs(title);
        // What a page leaves over its first block is its own.
        let page = lume_ui::shell::melt::melting(self.page_body([0.0, PAGE_PAD, PAGE_PAD, PAGE_PAD]), p.window.page);
        let page = frame::page(page, true, &p);
        let under = widget::row::with_children(vec![self.sidebar(), page]).width(Length::Fill).height(Length::Fill);
        widget::column::with_children(vec![bar.into(), under.into()]).into()
    }

    fn content(&self) -> Element<'_, Message> {
        use lume_ui::symbol::{sym, symbol};
        let look = self.ctx.look;
        let nav_btn = |s, on: bool, name: &'static str, msg: Message| -> Element<'_, Message> {
            let c = if on { look.fg } else { Color { a: 0.30, ..look.fg } };
            let glyph = widget::container(symbol(s, 11.5, Weight::Semibold).class(cosmic::style::Text::Color(c)))
                .width(26)
                .height(24)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center);
            if on {
                let arrow = widget::mouse_area(widgets::hover_bg(glyph, look.control_hover, 12.0))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .on_press(msg);
                lume_ui::told::called(name, arrow)
            } else {
                glyph.into()
            }
        };
        // LumeOS `.nav-group` floating pill capsule (exact match to docs/settings-lume.html).
        let (nav_bg, nav_edge, dark) = (
            if look.dark { Color::from_rgb8(0x25, 0x28, 0x32) } else { Color::WHITE },
            look.card_edge,
            look.dark,
        );
        let nav = widget::container(
            widget::row::with_children(vec![
                nav_btn(sym::CHEVRON_LEFT, !self.back.is_empty(), "Back", Message::Back),
                nav_btn(sym::CHEVRON_RIGHT, !self.forward.is_empty(), "Forward", Message::Forward),
            ])
            .spacing(1)
            .align_y(Alignment::Center),
        )
        .height(30)
        .padding([0, 3])
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(nav_bg)),
            border: Border { radius: 15.0.into(), width: 1.0, color: nav_edge },
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.28 } else { 0.07 }),
                offset: iced::Vector::new(0.0, 2.0),
                blur_radius: 6.0,
            },
            ..Default::default()
        })));

        let title: Element<'_, Message> = if let Some(parent) = self.section.parent() {
            let parent_btn = widget::mouse_area(
                text::<Message>(parent.info().label, 17.0, look.fg_subtle, Weight::Medium)
                    .wrapping(iced::widget::text::Wrapping::None),
            )
            .interaction(iced::mouse::Interaction::Pointer)
            .on_press(Message::Select(parent));
            let sep = symbol(sym::CHEVRON_RIGHT, 11.0, Weight::Medium)
                .class(cosmic::style::Text::Color(Color { a: 0.40, ..look.fg }));
            let cur = text::<Message>(self.section.info().label, 17.0, look.fg, Weight::Semibold)
                .wrapping(iced::widget::text::Wrapping::None);
            widget::row::with_children(vec![parent_btn.into(), sep.into(), cur.into()])
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        } else {
            text::<Message>(self.section.info().label, 17.0, look.fg, Weight::Semibold)
                .wrapping(iced::widget::text::Wrapping::None)
                .into()
        };

        let win_menu = widget::container(lume_ui::lights::window_menu_button(look.dark, Message::WindowMenu))
            .height(Length::Fill)
            .padding([5.0, 0.0, 0.0, 0.0])
            .align_y(Alignment::Start);
        let strip = widget::row::with_children(vec![
            nav.into(),
            title,
            widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill)).begins_a_drag().on_press(Message::Drag).into(),
            win_menu.into(),
        ])
        .spacing(12)
        .height(STRIP_H)
        .align_y(Alignment::Center)
        .padding([0.0, 10.0, 0.0, 24.0 - SIDEBAR_INSET]);
        let header: Element<'_, Message> = widget::mouse_area(strip).begins_a_drag().on_press(Message::Drag).into();

        // Tahoe 84 px smooth cubic top fade (no divider line, no solid bar):
        // painted beneath `header` in the same layer so scrolled cards melt
        // seamlessly into `content_bg` without an extra GPU layer.
        const TOP_FADE_H: f32 = 84.0;
        let header_with_fade = widgets::top_fade_header(header, look.content_bg, TOP_FADE_H);

        let body = self.page_body([STRIP_H + PAGE_TOP + 10.0, 26.0, 32.0, 26.0 - SIDEBAR_INSET]);

        let content_stack = Stack::new()
            .push(body)
            .push(header_with_fade)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true);

        widget::container(content_stack)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(look.content_bg)),
                text_color: Some(look.fg),
                ..Default::default()
            })))
            .into()
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Select(s) => {
                // Picking a result ends the search (the Mac keeps the field
                // with the result selected; the list returns whole).
                self.close_search();
                return self.go(s, true);
            }
            Message::Back => {
                if let Some(s) = self.back.pop() {
                    self.forward.push(self.section);
                    return self.go(s, false);
                }
            }
            Message::Forward => {
                if let Some(s) = self.forward.pop() {
                    self.back.push(self.section);
                    return self.go(s, false);
                }
            }
            Message::Query(q) => self.query = q,
            Message::SearchSubmit => {
                let first = sections::filtered(&self.query).into_iter().next().and_then(|(_, v)| v.first().map(|i| i.section));
                if let Some(s) = first {
                    self.close_search();
                    return self.go(s, true);
                }
            }
            Message::Drag => {
                if let Some(id) = self.win {
                    return window::drag(id);
                }
            }
            Message::CloseRequested(id) => {
                if self.select_popup.as_ref().is_some_and(|p| p.id == id) {
                    select::set_active_select(None);
                    self.select_popup = None;
                    return cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(id);
                }
                if self.win == Some(id) {
                    return self.hide();
                }
            }
            Message::Key(key, mods) => {
                if let Some(pop) = &mut self.select_popup {
                    let scroll_to = |id: widget::Id, y: f32| {
                        iced::widget::scrollable::scroll_to(
                            id,
                            iced::widget::scrollable::AbsoluteOffset { x: Some(0.0), y: Some(y) },
                        )
                    };
                    match key {
                        Key::Named(Named::Escape) => return self.close_select_popup(),
                        Key::Named(Named::ArrowDown) => {
                            let n = pop.labels.len();
                            if n > 0 {
                                let next = pop.hovered.or(pop.selected).map_or(0, |i| (i + 1).min(n - 1));
                                pop.hovered = Some(next);
                                return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(next));
                            }
                            return Task::none();
                        }
                        Key::Named(Named::ArrowUp) => {
                            let next = pop.hovered.or(pop.selected).map_or(0, |i| i.saturating_sub(1));
                            pop.hovered = Some(next);
                            return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(next));
                        }
                        Key::Named(Named::Home) if !pop.labels.is_empty() => {
                            pop.hovered = Some(0);
                            return scroll_to(pop.scroll_id.clone(), 0.0);
                        }
                        Key::Named(Named::End) if !pop.labels.is_empty() => {
                            let last = pop.labels.len() - 1;
                            pop.hovered = Some(last);
                            return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(last));
                        }
                        Key::Named(Named::PageDown) if !pop.labels.is_empty() => {
                            let last = pop.labels.len() - 1;
                            let next = pop.hovered.or(pop.selected).map_or(0, |i| (i + 8).min(last));
                            pop.hovered = Some(next);
                            return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(next));
                        }
                        Key::Named(Named::PageUp) if !pop.labels.is_empty() => {
                            let next = pop.hovered.or(pop.selected).map_or(0, |i| i.saturating_sub(8));
                            pop.hovered = Some(next);
                            return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(next));
                        }
                        Key::Named(Named::Enter) => {
                            if let Some(idx) = pop.hovered.or(pop.selected) {
                                return self.update(Message::SelectPick(idx));
                            }
                            return self.close_select_popup();
                        }
                        Key::Named(Named::Backspace) => {
                            pop.backspace_typeahead();
                            return Task::none();
                        }
                        Key::Character(ref c)
                            if !mods.control()
                                && !mods.alt()
                                && !mods.logo()
                                && !c.is_empty()
                                && c.chars().all(|ch| !ch.is_control())
                                && (c.as_str() != " " || !pop.typeahead.is_empty()) =>
                        {
                            if let Some(idx) = pop.type_char(c.as_str(), std::time::Instant::now()) {
                                return scroll_to(pop.scroll_id.clone(), pop.scroll_offset_for(idx));
                            }
                            return Task::none();
                        }
                        _ => return Task::none(),
                    }
                }
                if self.section == Section::Shortcuts && self.shortcut_recording.is_some() {
                    // Let the Shortcuts page's own key-capture subscription handle
                    // Escape (cancel recording) and recorded combos like Ctrl+F.
                    return Task::none();
                }
                match key {
                    Key::Named(Named::Escape) => {
                        if self.pages.has_modal(self.section) {
                            return self.dismiss_modal();
                        } else if !self.query.is_empty() {
                            self.close_search();
                        } else {
                            return self.hide();
                        }
                    }
                    Key::Character(c)
                        if mods.control()
                            && c.as_str().eq_ignore_ascii_case("f")
                            && !self.pages.has_modal(self.section) =>
                    {
                        return self.open_search();
                    }
                    _ => {}
                }
            }
            Message::Page(m) => {
                if let PageMsg::Shortcuts(ref sm) = m {
                    self.track_shortcut_recording(sm);
                }
                let asked = self.pages.has_modal(self.section);
                let task = self.pages.update(m, &mut self.ctx).map(|m| cosmic::Action::App(Message::Page(m)));
                let task = match (asked, self.pages.has_modal(self.section)) {
                    // Before a field of the sheet takes the keyboard.
                    (false, true) if widgets::nevoa() => sheet_focus::turned().chain(sheet_focus::start()).chain(task),
                    (true, false) if widgets::nevoa() => Task::batch([task, sheet_focus::turned()]),
                    _ => task,
                };
                // A Displays picture drawn anew, or dragged (drawn as paths):
                // the image let go of leaves the GPU now, not a minute of
                // frames later.
                let task = Task::batch([task, iced::runtime::image::evict(pages::displays::art::stale_images())]);
                return match self.ctx.goto.take() {
                    Some(s) => Task::batch([task, self.go(s, true)]),
                    None => task,
                };
            }
            Message::Instance(req) => match req {
                Request::Open(id) => return self.show(open_target(&id)),
                Request::Close => return self.hide(),
                // As the window closes, and after what that sets off.
                Request::Quit => return Task::batch([self.hide(), later(QUIT_AFTER_MS, Message::Quit)]),
                Request::Status => {}
            },
            Message::Palette(p) => {
                let cosmic_differs = p.dark != cosmic::theme::active().cosmic().is_dark;
                self.ctx.look = Look::new(p.dark, p.accent);
                if cosmic_differs {
                    let theme = if p.dark { cosmic::theme::system_dark() } else { cosmic::theme::system_light() };
                    return cosmic::command::set_theme(theme);
                }
            }
            Message::StoreChanged => {
                if let Err(e) = self.ctx.store.reload() {
                    log::warn!("{e}");
                }
                self.refresh_look();
            }
            Message::Lights(e) => match self.lights.update(e) {
                Some(lume_ui::lights::Light::Close) => return self.hide(),
                Some(lume_ui::lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                }
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::WindowMenu => return lume_ui::shell::window::menu(self.win),
            Message::SelectOpen(req) => {
                let Some(parent) = self.win else {
                    return Task::none();
                };
                let close_old = self.close_select_popup();
                let popup_id = window::Id::unique();
                let settings = select::popup_settings(parent, popup_id, &req);
                let active_id = req.select_id;
                let mut state = select::PopupState::new(popup_id, req);
                // The popups' material, only where lume-comp has it (B3 of R-F70).
                let blur_enabled = self.ctx.store.bool("blur_enabled", false);
                let material = self.ctx.store.get(lume_ui::palette::POPUP_TRANSPARENCY_KEY);
                state.opacity = lume_ui::tone::popup_opacity(material, blur_enabled);
                select::set_active_select(Some(active_id));
                self.select_popup = Some(state);
                let open = cosmic::iced::platform_specific::shell::commands::popup::get_popup(settings);
                return Task::batch([close_old, open]);
            }
            Message::SelectShown(id) => {
                let open = self.select_popup.as_ref().filter(|pop| pop.id == id);
                if let Some((pop, chosen)) = open.and_then(|pop| Some((pop, pop.selected?))) {
                    return iced::widget::scrollable::scroll_to(
                        pop.scroll_id.clone(),
                        iced::widget::scrollable::AbsoluteOffset { x: Some(0.0), y: Some(pop.scroll_offset_for(chosen)) },
                    );
                }
            }
            Message::SelectHover(hovered) => {
                if let Some(pop) = &mut self.select_popup {
                    pop.hovered = hovered;
                }
            }
            Message::SelectClick(idx) => {
                if self.select_popup.as_ref().is_some_and(|pop| pop.takes_clicks(std::time::Instant::now())) {
                    return self.update(Message::SelectPick(idx));
                }
            }
            Message::SelectPick(idx) => {
                select::set_active_select(None);
                if let Some(pop) = self.select_popup.take() {
                    select::put_result(pop.select_id, idx);
                    self.select_flush = 3;
                    let close = cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(pop.id);
                    if let Some(parent) = self.win {
                        return Task::batch([close, window::gain_focus(parent)]);
                    }
                    return close;
                }
            }
            Message::SelectClose => {
                return self.close_select_popup();
            }
            Message::Mode(id, mode) => {
                if self.win == Some(id) {
                    lume_ui::sidebar::set_fullscreen(mode.fullscreen);
                    self.maximized = mode.maximized;
                }
            }
            Message::Scale(scale) => {
                lume_ui::scroll::set_display_scale(scale);
                return iced::runtime::image::evict(pages::displays::art::stale_images());
            }
            Message::Frame => {
                if self.select_flush > 0 {
                    self.select_flush -= 1;
                }
                if let Some(i) = self.demo_scroll {
                    return self.update(Message::Demo(Demo::Scroll(i)));
                }
            }
            Message::Demo(step) => match step {
                Demo::Page(i) if i < DEMO_PAGES.len() => {
                    profile::mark("page");
                    return Task::batch([self.go(DEMO_PAGES[i], true), later(700, Message::Demo(Demo::Page(i + 1)))]);
                }
                Demo::Page(_) => {
                    profile::mark("scroll-start");
                    self.demo_scroll = Some(0);
                }
                Demo::Scroll(i) if i < DEMO_SCROLL_STEPS => {
                    let dy = if i < DEMO_SCROLL_STEPS / 2 { 9.0 } else { -9.0 };
                    let by = iced::widget::scrollable::scroll_by(
                        PAGE_SCROLL.clone(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: dy },
                    );
                    self.demo_scroll = Some(i + 1);
                    return by;
                }
                Demo::Scroll(_) => {
                    self.demo_scroll = None;
                    profile::mark("scroll-end");
                    return later(300, Message::Demo(Demo::End));
                }
                Demo::End => {
                    profile::flush();
                    // The bench waits for the process to end.
                    return iced::exit();
                }
            },
            // Opened again meanwhile: it stays.
            Message::Quit if self.win.is_none() => {
                // The end waits for what is being read (a search for updates
                // takes minutes), and with it the place of the next one.
                std::thread::spawn(|| {
                    std::thread::sleep(QUIT_WAITS);
                    instance::release();
                    std::process::exit(0);
                });
                return iced::exit();
            }
            Message::Quit | Message::Nop | Message::Titled(_) | Message::Drawn(_) => {}
        }
        Task::none()
    }
}

impl Application for App {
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
        let section = flags.section;
        // The sidebar's glass is ours (`lume_ui::sidebar`), one per surface.
        core.set_auto_blur(Default::default());
        core.window.content_container = false;
        core.window.show_headerbar = false;
        let mut store = Store::open(store::default_path());
        store.allow_create();
        let accent = store.get("accent").and_then(|v| v.as_str()).map(str::to_string);
        let look = Look::read(accent.as_deref());
        let mut app = App {
            core,
            win: None,
            select_popup: None,
            select_flush: 0,
            shortcut_recording: None,
            ctx: Ctx { store, look, goto: None, page_scroll: pages::PageScroll::default() },
            pages: Pages::default(),
            section,
            // A page inside General opened by name (deep link) goes back to
            // General, as General › About.
            back: section.parent().into_iter().collect(),
            forward: Vec::new(),
            query: String::new(),
            demo_scroll: None,
            account: account(),
            lights: lume_ui::lights::State::default(),
            maximized: false,
            title: private_title::Title::default(),
        };
        app.set_status();
        let start = if flags.hidden {
            // Every page built and read once, so the first open shows one
            // ready (each refreshes itself when shown).
            let tasks: Vec<_> = sections::ALL
                .iter()
                .map(|i| app.pages.show(i.section, &app.ctx).map(|m| cosmic::Action::App(Message::Page(m))))
                .collect();
            Task::batch(tasks)
        } else {
            app.show(Some(section))
        };
        let demo = if profile::demo() { later(1500, Message::Demo(Demo::Page(0))) } else { Task::none() };
        // The pages are drawn again with its answer.
        let night_light = Task::future(async {
            pages::decorations::ask_night_light().await;
            cosmic::Action::App(Message::Nop)
        });
        (app, Task::batch([start, demo, night_light]))
    }

    /// Light/dark (COSMIC's mode file, written by toggle-theme, or the
    /// portal's color-scheme) and theme edits: repainted live.
    fn system_theme_update(&mut self, _keys: &[&'static str], theme: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        let accent = self.ctx.store.get("accent").and_then(|v| v.as_str()).map(str::to_string);
        self.ctx.look = Look::from_theme(theme, accent.as_deref());
        Task::none()
    }

    /// Transparent surface clear color so Wayland `xdg_popup` dropdowns keep
    /// clean rounded corners for Hyprland Kawase blur while the main window
    /// paints its own `look.content_bg`.
    fn style(&self) -> Option<iced::theme::Style> {
        Some(iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.ctx.look.fg,
            icon_color: self.ctx.look.fg,
        })
    }

    /// The window's surface ended (libcosmic calls this): the state follows.
    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::CloseRequested(id))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let event = match &message {
            Message::Titled(id) if self.win == Some(*id) => private_title::Event::Titled,
            Message::Drawn(id) if self.win == Some(*id) => private_title::Event::Frame,
            _ => private_title::Event::Changed,
        };
        let task = self.handle(message);
        Task::batch([task, self.guard_secret(event)])
    }

    fn view(&self) -> Element<'_, Message> {
        // No main window: the window goes through view_window.
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if let Some(pop) = &self.select_popup
            && pop.id == id
        {
            let shell_opacity = self.ctx.store.f64("shell_opacity", f64::from(lume_ui::tokens::shell::OPACITY)).clamp(0.5, 1.0) as f32;
            let blur_enabled = self.ctx.store.bool("blur_enabled", false);
            let list = select::popup_view(
                pop,
                &self.ctx.look,
                shell_opacity,
                blur_enabled,
                pop.opacity,
                Message::SelectHover,
                Message::SelectClick,
                Message::SelectClose,
            );
            return iced::widget::sensor(list).on_show(move |_| Message::SelectShown(id)).into();
        }
        if self.win != Some(id) {
            return widget::Space::new().into();
        }
        profile::mark("view");
        let look = self.ctx.look;
        lume_ui::sidebar::apply(APP_ID, |key| self.ctx.store.get(key));
        lume_ui::sidebar::declare(id, SIDEBAR_W, self.frame_lights().active);
        let inside: Element<'_, Message> = if widgets::nevoa() {
            self.framed()
        } else {
            widget::row::with_children(vec![self.sidebar(), self.content()]).width(Length::Fill).height(Length::Fill).into()
        };
        let main: Element<'_, Message> = widget::container(inside)
        .width(Length::Fill)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: None,
            text_color: Some(look.fg),
            ..Default::default()
        })))
        .into();
        profile::mark("view-end");
        let main = match profile::demo_pointer() {
            Some(at) => widgets::demo_pointer(main, at),
            None => main,
        };
        // Always keep `main` at child index 0 of an invariant root `Stack` so
        // opening a modal or `LumeSelect` popup never changes the root widget
        // type (which would drop the widget tree, reset `FastWheel` scroll to
        // 0, and regenerate every `LumeSelect`'s `State::id`).
        let covered = widgets::nevoa() && self.pages.has_modal(self.section);
        let main = sheet_focus::under(main, self.section, covered);
        let mut stack = Stack::new().push(main).width(Length::Fill).height(Length::Fill);
        if let Some(modal) = self.pages.modal(self.section, &self.ctx) {
            stack = stack.push(modal.map(Message::Page));
        } else if self.select_popup.is_some() {
            stack = stack.push(
                widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::SelectClose)
                    .on_right_press(Message::SelectClose)
                    .on_middle_press(Message::SelectClose)
                    .on_scroll(|_| Message::Nop),
            );
        }
        let main: Element<'_, Message> = stack.into();
        // Draw marks around the whole window: under it and over it.
        let main: Element<'_, Message> = if profile::on() {
            Stack::new()
                .push(main)
                .push(profile::probe("layout-end", "draw-end"))
                .push_under(profile::probe("layout", "draw-start"))
                .into()
        } else {
            main
        };
        main
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            Subscription::run(instance::requests).map(Message::Instance),
            Subscription::run(store_changes),
            lume_ui::theme::subscription().map(Message::Palette),
            lume_ui::lights::focus().map(|f| Message::Lights(lume_ui::lights::Event::Focus(f))),
            if self.select_popup.is_some() {
                event::listen_with(|event, _, _| match event {
                    Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                        Some(Message::Key(key, modifiers))
                    }
                    _ => None,
                })
            } else {
                event::listen_with(|event, status, _| match (event, status) {
                    (Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }), event::Status::Ignored) => {
                        Some(Message::Key(key, modifiers))
                    }
                    // Esc must also leave the search field, which captures keys.
                    (Event::Keyboard(keyboard::Event::KeyPressed { key: Key::Named(Named::Escape), modifiers, .. }), _) => {
                        Some(Message::Key(Key::Named(Named::Escape), modifiers))
                    }
                    _ => None,
                })
            },
            // The compositor's close (Super+Q, the title bar's ×, or popup_done): with
            // exit_on_close_request off, libcosmic hands on_close_requested
            // only the surface's end, never this request.
            event::listen_with(|event, _, id| match event {
                Event::Window(window::Event::CloseRequested | window::Event::Closed) => Some(Message::CloseRequested(id)),
                Event::Window(window::Event::Rescaled(scale)) => Some(Message::Scale(scale)),
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Window(
                    event::wayland::WindowEvent::WindowState(state),
                ))) => Some(Message::Mode(id, lume_ui::window_state::Mode::from_state(state))),
                _ => None,
            }),
            if self.animating() { lume_ui::anim::frames().map(|_| Message::Frame) } else { Subscription::none() },
            if self.win.is_some() && self.title.waits_for_a_frame() {
                window::frames().map(|(id, _)| Message::Drawn(id))
            } else {
                Subscription::none()
            },
            // Hidden, the pages cost nothing.
            if self.win.is_some() { self.pages.subscription(self.section).map(Message::Page) } else { Subscription::none() },
            if self.win.is_some() { Subscription::run(select::requests).map(Message::SelectOpen) } else { Subscription::none() },
        ])
    }
}
