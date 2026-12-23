//! Close-app confirmation card for system-tray items and Mouseless
//! (`SysTray.qml` `confirmPopup` / `askConfirmClose`).
//!
//! Shows the app's colored icon, a macOS-alert style prompt, and Cancel / Quit
//! buttons. Confirming triggers `tray::quit_app` (or `flatpak kill` for
//! Mouseless); if the item has no quit entry in its DBusMenu, the card switches
//! in place under the same icon to [`super::traymenu::TrayMenu`].

use std::path::{Path, PathBuf};
use std::rc::Rc;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{
    Background, Border, Color, ContentFit, Event as IcedEvent, Length, Padding, Subscription, event, keyboard,
};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::tray;
use crate::icon_cache;
use lume_ui::palette::over;
use lume_ui::shell::button::{Kind, button};

use super::kit;
use super::traymenu;
use super::{Cx, Event, Request, Screen, Shared, Surface, SurfaceMsg, run};
use crate::topbar::{Ctx, color_rgba8};
use crate::{Look, Message, trayglyphs};

const PAD: f32 = 14.0;
const TOP_PAD: f32 = PAD + 2.0;
const ICON_SIZE: f32 = 44.0;
/// The card's width in the new look.
const NEVOA_W: f32 = 260.0;
const BUTTON_H: f32 = 28.0;
/// The bold 13 px title's line, and the box it is centred in. At iced's 1.2
/// and in 18 px the leg of «g» in «Log Out?» was cut (seen on the VM): the
/// box leaves room under the line for g, p, q, y and ç.
pub(super) const TITLE_LINE: LineHeight = LineHeight::Relative(1.3);
pub(super) const TITLE_H: f32 = 22.0;
/// The body's two lines at 11 px and 1.3, with the same room under the last.
const BODY_LINE: LineHeight = LineHeight::Relative(1.3);
const BODY_H: f32 = 34.0;
/// Design system control corner (`SysTray.qml` `buttonRadius: Theme.radiusCtl`).
const BUTTON_RADIUS: f32 = lume_ui::tokens::RADIUS_CTL;
const BUTTON_GAP: f32 = 10.0;
/// Destructive alert button fill (`SysTray.qml` `destructive: "#ED5F5D"`).
const DESTRUCTIVE: Color = Color::from_rgb8(0xED, 0x5F, 0x5D);
const MOUSELESS_ID: &str = "net.sonuscape.mouseless";

/// Fallback Material `mouse` glyph when Mouseless has no exported icon file.
const MOUSE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M13 1.07V9h7c0-4.08-3.05-7.44-7-7.93zM4 15c0 4.42 3.58 8 8 8s8-3.58 8-8v-4H4v4zm7-13.93C7.05 1.56 4 4.92 4 9h7V1.07z"/></svg>"#;

/// What the quit confirmation card acts on: an SNI tray item or Mouseless.
#[derive(Debug, Clone)]
pub enum Target {
    Item {
        service: String,
        path: String,
        menu: String,
        title: String,
        key: String,
        icon: tray::Icon,
        monochrome: bool,
    },
    Mouseless {
        icon_path: PathBuf,
    },
}

impl Target {
    pub fn from_item(item: &tray::Item) -> Self {
        Self::Item {
            service: item.service.clone(),
            path: item.path.clone(),
            menu: item.menu.clone(),
            title: item.title.clone(),
            key: item.key.clone(),
            icon: item.icon.clone(),
            monochrome: item.monochrome,
        }
    }

    fn display_name(&self) -> String {
        match self {
            Target::Mouseless { .. } => "Mouseless".to_string(),
            Target::Item { key, title, .. } => {
                if let Some(name) = override_name(key) {
                    return name.to_string();
                }
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
                let key_trimmed = key.trim();
                if !key_trimmed.is_empty() {
                    return key_trimmed.to_string();
                }
                "this app".to_string()
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Sets the item or Mouseless entry that the card asks to quit.
    Target(Target),
    /// Dismisses the card (Cancel button or Escape).
    Cancel,
    /// Executes the quit action (Quit button).
    Confirm,
    /// Result of `tray::quit_app(service, menu)`.
    QuitResult(u64, bool),
    /// Messages routed to the embedded fallback menu when `quit_app` returns `false`.
    Menu(traymenu::Msg),
}

enum ResolvedIcon {
    Svg { handle: svg::Handle, monochrome: bool },
    Raster(image::Handle),
    Fallback,
}

#[derive(Default)]
pub struct TrayQuit {
    target: Option<Target>,
    icon: Option<ResolvedIcon>,
    resolved_fg: Option<[u8; 4]>,
    quitting: bool,
    /// Embedded DBusMenu shown in place when `tray::quit_app` returns `false`.
    fallback: Option<traymenu::TrayMenu>,
    generation: u64,
    /// The screen it opened on, handed on to the embedded menu.
    screen: Option<Screen>,
}

impl TrayQuit {
    fn ensure_icon(&mut self, fg: Color) {
        let fg_bytes = color_rgba8(fg);
        if self.icon.is_some() && self.resolved_fg == Some(fg_bytes) {
            return;
        }
        self.icon = self.target.as_ref().map(|t| resolve_icon(t, fg_bytes));
        self.resolved_fg = Some(fg_bytes);
    }
}

impl Surface for TrayQuit {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_tray_quit";
    const WIDTH: f32 = 240.0;
    const SERVICES: &'static [&'static str] = &["tray"];

    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        match &self.fallback {
            // The menu takes the card's place.
            Some(_) => traymenu::card_w(),
            None if kit::nevoa() => NEVOA_W,
            None => Self::WIDTH,
        }
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        self.screen = Some(screen.clone());
        self.quitting = false;
        self.fallback = None;
        self.generation = self.generation.wrapping_add(1);
        self.ensure_icon(shared.look.fg);
        Task::none()
    }

    fn on_close(&mut self) {
        self.quitting = false;
        self.fallback = None;
        self.generation = self.generation.wrapping_add(1);
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Target(target) => {
                self.target = Some(target);
                self.icon = None;
                self.resolved_fg = None;
                self.quitting = false;
                self.fallback = None;
                self.generation = self.generation.wrapping_add(1);
                self.ensure_icon(cx.shared.look.fg);
            }
            Msg::Cancel => {
                if let Some(menu) = &mut self.fallback {
                    return menu.update(traymenu::Msg::Close, cx).map(|a| a.map(Msg::Menu));
                }
                cx.close();
            }
            Msg::Confirm => {
                if self.quitting {
                    return Task::none();
                }
                match self.target.clone() {
                    None => cx.close(),
                    Some(Target::Mouseless { .. }) => {
                        cx.close();
                        return run(kill_mouseless());
                    }
                    Some(Target::Item { service, menu, .. }) => {
                        self.quitting = true;
                        let seq = self.generation;
                        return cosmic::task::future(async move {
                            Msg::QuitResult(seq, tray::quit_app(&service, &menu).await)
                        });
                    }
                }
            }
            Msg::QuitResult(seq, ok) => {
                if seq != self.generation {
                    return Task::none();
                }
                self.quitting = false;
                if ok {
                    cx.close();
                    return Task::none();
                }
                match self.target.clone() {
                    Some(Target::Item { service, path, menu, .. }) => {
                        if menu.is_empty() || menu == "/" {
                            cx.close();
                            return run(async move { tray::context_menu(&service, &path, 0, 0).await });
                        }
                        let mut m = traymenu::TrayMenu::default();
                        m.set_target(traymenu::Target { service, menu });
                        let task = match &self.screen {
                            Some(screen) => m.on_open(cx.shared, screen).map(|a| a.map(Msg::Menu)),
                            None => Task::none(),
                        };
                        self.fallback = Some(m);
                        cx.remeasure();
                        return task;
                    }
                    _ => cx.close(),
                }
            }
            Msg::Menu(m) => {
                if let Some(menu) = &mut self.fallback {
                    return menu.update(m, cx).map(|a| a.map(Msg::Menu));
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        if let Some(menu) = &self.fallback {
            return menu.view(shared).map(Msg::Menu);
        }

        let look = &shared.look;
        let name = self.target.as_ref().map(Target::display_name).unwrap_or_else(|| "this app".to_string());
        let icon_el = render_icon(self.icon.as_ref(), look);

        let title = container(
            text(format!("Quit {name}?"))
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::bold())
                .line_height(TITLE_LINE)
                .wrapping(Wrapping::None)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(Length::Fill)
        .height(TITLE_H)
        .center_x(Length::Fill)
        .center_y(TITLE_H)
        .clip(true);

        let body = container(
            text(format!("{name} will stop running in the background."))
                .size(lume_ui::text::px(11.0))
                .line_height(BODY_LINE)
                .wrapping(Wrapping::Word)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        )
        .width(Length::Fill)
        .height(BODY_H)
        .center_x(Length::Fill)
        .clip(true);

        let can_quit = self.target.is_some() && !self.quitting;
        let buttons = widget::row::with_children(vec![
            cancel_button(look, Msg::Cancel, false),
            destructive_button(look, "Quit", can_quit.then_some(Msg::Confirm)),
        ])
        .spacing(BUTTON_GAP)
        .width(Length::Fill);

        widget::column::with_children(vec![
            container(icon_el).width(Length::Fill).height(ICON_SIZE).center_x(Length::Fill).center_y(ICON_SIZE).into(),
            kit::gap(10.0),
            title.into(),
            kit::gap(3.0),
            body.into(),
            kit::gap(12.0),
            buttons.into(),
        ])
        .padding(Padding { top: TOP_PAD, right: PAD, bottom: PAD, left: PAD })
        .width(Length::Fill)
        .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        event::listen_with(|ev, _, _| match ev {
            IcedEvent::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                ..
            }) => Some(Msg::Cancel),
            _ => None,
        })
    }
}

/// Stable widget id for a tray slot so `trayquit` and `traymenu` anchor under
/// the clicked icon without touching `Seg::id` in `main.rs`.
pub fn anchor_id(index: usize) -> WidgetId {
    if index == crate::right::MOUSELESS_SEG {
        WidgetId::new("tray-mouseless")
    } else {
        WidgetId::new(format!("tray-{index}"))
    }
}

/// Builds the task sequence that targets and opens `trayquit` under `anchor`.
pub fn open_task(target: Target, anchor: WidgetId) -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(Request::Close("trayquit")))))
        .chain(Task::done(cosmic::Action::App(Message::Surfaces(Event::Msg(SurfaceMsg::trayquit(Msg::Target(target)))))))
        .chain(Task::done(cosmic::Action::App(Message::Surfaces(Event::Request(Request::Open("trayquit", Some(anchor)))))))
}

/// Resolves the tray item (or Mouseless) at `index` and opens `trayquit` under it.
pub fn open_for(s: &Ctx<'_>, index: usize) -> Task<Message> {
    let target = if index == crate::right::MOUSELESS_SEG {
        let Some(icon_path) = s.sv.tray.mouseless.clone() else {
            return Task::none();
        };
        Target::Mouseless { icon_path }
    } else {
        let Some(item) = s.sv.tray.items.get(index) else {
            return Task::none();
        };
        Target::from_item(item)
    };
    open_task(target, anchor_id(index))
}

/// How tall an alert's buttons are.
pub(super) fn button_h() -> f32 {
    if kit::nevoa() { lume_ui::tokens::now().control.height } else { BUTTON_H }
}

/// The new look's button that Enter presses: its ring is on its edge, and takes no room.
fn ringed<'a, M: 'a>(look: &Look, button: Element<'a, M>) -> Element<'a, M> {
    let t = &lume_ui::tokens::now().control;
    let border = Border { radius: t.radius.into(), width: t.focus_w, color: look.accent };
    let ring = container(widget::Space::new().width(Length::Fill).height(t.height))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style { border, ..Default::default() })));
    cosmic::iced::widget::stack![button, ring].into()
}

/// An alert's Cancel, ringed in the accent when it is the one Enter presses (`default`).
pub(super) fn cancel_button<'a, M: Clone + 'static>(look: &Look, on_press: M, default: bool) -> Element<'a, M> {
    neutral_button(look, "Cancel", Some(on_press), default)
}

/// An alert's button that loses nothing; inactive without `on_press`.
pub(super) fn neutral_button<'a, M: Clone + 'static>(
    look: &Look,
    label: &'static str,
    on_press: Option<M>,
    default: bool,
) -> Element<'a, M> {
    if kit::nevoa() {
        let button = button(label, *look).strong().width(Length::Fill).on_press_maybe(on_press).view();
        return if default { ringed(look, button) } else { button };
    }
    let (ink, a_rest, a_hover, a_press) =
        if look.dark { (Color::WHITE, 0.11, 0.16, 0.22) } else { (Color::BLACK, 0.06, 0.09, 0.14) };
    let bg_rest = over(look.card.bg, ink, a_rest);
    let bg_hover = over(look.card.bg, ink, a_hover);
    let bg_press = over(look.card.bg, ink, a_press);
    let fg = over(bg_rest, look.fg, 0.85);
    let ring = look.accent;
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = BUTTON_RADIUS.into();
        if default {
            s.border_width = 2.0;
            s.border_color = ring;
        }
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    widget::button::custom(
        container(
            text(label)
                .size(lume_ui::text::px(12.0))
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(fg)),
        )
        .width(Length::Fill)
        .height(BUTTON_H)
        .center_x(Length::Fill)
        .center_y(BUTTON_H),
    )
    .width(Length::Fill)
    .height(BUTTON_H)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(bg_rest)),
        disabled: Box::new(move |_| style(bg_rest)),
        hovered: Box::new(move |_, _| style(bg_hover)),
        pressed: Box::new(move |_, _| style(bg_press)),
    })
    .on_press_maybe(on_press)
    .into()
}

/// An alert's button that does what cannot be undone (Quit, Log Out); inactive without `on_press`.
pub(super) fn destructive_button<'a, M: Clone + 'static>(
    look: &Look,
    label: &'static str,
    on_press: Option<M>,
) -> Element<'a, M> {
    if kit::nevoa() {
        return button(label, *look).kind(Kind::Danger).strong().width(Length::Fill).on_press_maybe(on_press).view();
    }
    let bg_rest = DESTRUCTIVE;
    let bg_hover = scale_rgb(DESTRUCTIVE, 1.06);
    let bg_press = scale_rgb(DESTRUCTIVE, 1.0 / 1.15);
    let bg_disabled = over(look.card.bg, DESTRUCTIVE, 0.55);
    let fg = Color::WHITE;
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = BUTTON_RADIUS.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    widget::button::custom(
        container(
            text(label)
                .size(lume_ui::text::px(12.0))
                .font(cosmic::font::bold())
                .class(cosmic::style::Text::Color(fg)),
        )
        .width(Length::Fill)
        .height(BUTTON_H)
        .center_x(Length::Fill)
        .center_y(BUTTON_H),
    )
    .width(Length::Fill)
    .height(BUTTON_H)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(bg_rest)),
        disabled: Box::new(move |_| style(bg_disabled)),
        hovered: Box::new(move |_, _| style(bg_hover)),
        pressed: Box::new(move |_, _| style(bg_press)),
    })
    .on_press_maybe(on_press)
    .into()
}

fn scale_rgb(c: Color, factor: f32) -> Color {
    Color {
        r: (c.r * factor).clamp(0.0, 1.0),
        g: (c.g * factor).clamp(0.0, 1.0),
        b: (c.b * factor).clamp(0.0, 1.0),
        a: c.a,
    }
}

fn render_icon<'a>(icon: Option<&'a ResolvedIcon>, look: &Look) -> Element<'a, Msg> {
    match icon {
        Some(ResolvedIcon::Svg { handle, monochrome: true }) => {
            let fg = look.fg;
            svg(handle.clone())
                .width(ICON_SIZE)
                .height(ICON_SIZE)
                .content_fit(ContentFit::Contain)
                .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(fg) })))
                .into()
        }
        Some(ResolvedIcon::Svg { handle, monochrome: false }) => {
            svg(handle.clone()).width(ICON_SIZE).height(ICON_SIZE).content_fit(ContentFit::Contain).into()
        }
        Some(ResolvedIcon::Raster(handle)) => {
            image(handle.clone()).width(ICON_SIZE).height(ICON_SIZE).content_fit(ContentFit::Contain).into()
        }
        Some(ResolvedIcon::Fallback) | None => kit::icon("desktopcomputer", 34.0, look.fg_subtle),
    }
}

/// Resolves the app's colored `.desktop` icon (override desktop/icon or SNI key)
/// before falling back to the item's own tray icon, matching `SysTray.qml`.
fn resolve_icon(target: &Target, fg: [u8; 4]) -> ResolvedIcon {
    match target {
        Target::Mouseless { icon_path } => {
            let path = (!icon_path.as_os_str().is_empty() && icon_path.is_file())
                .then(|| icon_path.clone())
                .or_else(|| icon_cache::lookup(MOUSELESS_ID));
            match path {
                Some(p) => icon_from_path(p, false, fg),
                None => ResolvedIcon::Svg { handle: svg::Handle::from_memory(MOUSE_SVG), monochrome: true },
            }
        }
        Target::Item { key, icon, monochrome, .. } => {
            let ov = trayglyphs::get(key);
            let desktop_icon = ov
                .as_ref()
                .and_then(|o| {
                    o.desktop
                        .and_then(class_icon)
                        .or_else(|| o.window_class.and_then(class_icon))
                        .or_else(|| o.icon.and_then(icon_cache::lookup))
                })
                .or_else(|| class_icon(key))
                .or_else(|| {
                    let norm = key.trim_start_matches('@').replace(['/', ' '], "-");
                    (norm != *key).then(|| class_icon(&norm)).flatten()
                });
            if let Some(p) = desktop_icon {
                return icon_from_path(p, false, fg);
            }
            match icon {
                tray::Icon::File(p) => icon_from_path(p.clone(), *monochrome, fg),
                tray::Icon::Pixels { width, height, rgba } => {
                    let bytes = if *monochrome { tint_rgba(rgba, fg) } else { rgba.clone() };
                    ResolvedIcon::Raster(image::Handle::from_rgba(*width, *height, bytes))
                }
                tray::Icon::None => icon_cache::lookup("application-x-executable")
                    .map(|p| icon_from_path(p, false, fg))
                    .unwrap_or(ResolvedIcon::Fallback),
            }
        }
    }
}

fn class_icon(id: &str) -> Option<PathBuf> {
    if id.is_empty() {
        return None;
    }
    let generic = icon_cache::lookup("application-x-executable");
    icon_cache::for_class(id).filter(|p| generic.as_ref() != Some(p))
}

fn icon_from_path(path: PathBuf, monochrome: bool, fg: [u8; 4]) -> ResolvedIcon {
    if is_svg(&path) {
        ResolvedIcon::Svg { handle: svg::Handle::from_path(path), monochrome }
    } else if monochrome {
        tint_file(&path, fg)
            .map(ResolvedIcon::Raster)
            .unwrap_or_else(|| ResolvedIcon::Raster(image::Handle::from_path(path)))
    } else {
        ResolvedIcon::Raster(image::Handle::from_path(path))
    }
}

fn is_svg(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

fn tint_rgba(src: &[u8], fg: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let a = if fg[3] == 255 { px[3] } else { ((px[3] as u16 * fg[3] as u16 + 127) / 255) as u8 };
        out.extend_from_slice(&[fg[0], fg[1], fg[2], a]);
    }
    out
}

fn tint_file(path: &Path, fg: [u8; 4]) -> Option<image::Handle> {
    match cosmic::iced::advanced::graphics::image::load(&image::Handle::from_path(path)) {
        Ok(buf) => Some(image::Handle::from_rgba(buf.width(), buf.height(), tint_rgba(buf.as_raw(), fg))),
        Err(err) => {
            log::warn!("trayquit monochrome decode {}: {err:?}", path.display());
            None
        }
    }
}

/// Friendly display names matching `SysTray.qml` `trayOverrides`.
fn override_name(key: &str) -> Option<&'static str> {
    match key {
        "vesktop" => Some("Discord"),
        "teams for linux" => Some("Teams"),
        "zapzap" => Some("WhatsApp"),
        "prospect mail" => Some("Outlook"),
        "mailspring" => Some("Mailspring"),
        "spotify-client" => Some("Spotify"),
        "harmony sase" => Some("Perimeter81"),
        _ => None,
    }
}

/// Kills the Mouseless flatpak (`Mouseless.qml` `killProc`).
async fn kill_mouseless() {
    let res = tokio::task::spawn_blocking(|| {
        std::process::Command::new("flatpak")
            .args(["kill", MOUSELESS_ID])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    })
    .await;
    match res {
        Ok(Ok(status)) if status.success() => {}
        Ok(Ok(status)) => log::warn!("trayquit: flatpak kill {MOUSELESS_ID} exited with {status}"),
        Ok(Err(err)) => log::warn!("trayquit: flatpak kill {MOUSELESS_ID}: {err}"),
        Err(err) => log::warn!("trayquit: flatpak kill join error: {err}"),
    }
}
