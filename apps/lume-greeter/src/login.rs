// SPDX-License-Identifier: GPL-3.0-only
//! The login in the visual `nevoa`: the lock screen's clock and sheet
//! (`nevoa`), with who else there is and the desktop in the sheet, and the
//! power buttons in one of their own under it. Only how it is drawn.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::widget::{column, stack};
use cosmic::iced::{Alignment, Length, Padding};
use cosmic::widget::{self, container, icon};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Size, icon_button};
use lume_ui::shell::menu::{self, menu};
use lume_ui::shell::segmented::segmented;
use lume_ui::shell::select::select;
use lume_ui::shell::sheet::sheet;
use lume_ui::text::{self as letter, Style};
use lume_ui::tokens;

use crate::nevoa::{self, Around, Field, Said, Screen};
use crate::power::PowerAction;
use crate::sessions::SessionKind;
use crate::{GreeterApp, Message, RunMode, placed};

/// The sheet of the power buttons, and what is over and under it.
const POWER_H: f32 = 74.0;
const POWER_OVER: f32 = 22.0;
const POWER_UNDER: f32 = 24.0;
/// From the sheet's edge to the desktop's button, and over it to its menu.
const DESKTOP_LOW: f32 = 14.0;
const MENU_GAP: f32 = 4.0;
const MENU_W: f32 = 276.0;

const SLEEP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M20.5 14.5A8.5 8.5 0 0 1 9.5 3.5a8.5 8.5 0 1 0 11 11z"/></svg>"#;
/// Turned as the bar's own (`arrow_counterclockwise`).
const RESTART: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 2.64-6.36"/><path d="M3 3v6h6"/></svg>"#;
const SHUT_DOWN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v8"/><path d="M18.36 6.64a9 9 0 1 1-12.73 0"/></svg>"#;

fn screen(app: &GreeterApp, look: Palette) -> Screen<'_> {
    let user = app.current_user();
    let said = match (&app.error_message, &app.notice) {
        (Some(why), _) => Said::Wrong(why),
        (None, _) if app.authenticating => Said::Busy,
        (None, _) if app.prevented.is_some() => Said::Warn(app.prevented.as_deref().unwrap_or_default()),
        (None, _) if app.caps_lock => Said::CapsLock,
        (None, Some(notice)) => Said::Note(notice),
        (None, None) => Said::Hint("Press Enter to log in"),
    };
    Screen {
        look,
        wallpaper: app.wallpaper.as_ref(),
        wall_dark: app.wall_dark,
        date: &app.clock.date_text,
        time: &app.clock.time_text,
        status: &app.system_status,
        desktop: Some(if app.mode == RunMode::Demo { "Demo" } else { desktop(app) }),
        name: &user.display_name,
        initials: &user.initials,
        picture: app.avatar.as_ref(),
        said,
    }
}

fn desktop(app: &GreeterApp) -> &str {
    app.sessions.get(app.selected_session).map_or("No session", |s| s.name.as_str())
}

/// The wallpaper; the clock too where the controls are not.
pub fn backdrop(app: &GreeterApp, look: Palette, active: bool) -> Element<'_, Message> {
    let screen = screen(app, look);
    if active || app.leaving {
        return nevoa::backdrop(screen, active);
    }
    let clock = container(nevoa::clock(&screen)).center(Length::Fill);
    stack![nevoa::backdrop(screen, false), clock].width(Length::Fill).height(Length::Fill).into()
}

/// Everything else, over it.
pub fn controls(app: &GreeterApp, look: Palette) -> Element<'_, Message> {
    let input = app.password_input().size(nevoa::input_text()).padding(0).style(nevoa::input_style(look));
    let field = Field {
        input: input.into(),
        layout: app.layout.as_deref(),
        caps_lock: app.caps_lock,
        empty: app.password.is_empty(),
        covered: app.ask.is_some(),
        phase: app.spinner_phase,
        submit: Message::Submit,
    };
    let people = (app.users.len() > 1).then(|| {
        let one = |(i, u): (usize, &'_ crate::users::UserEntry)| {
            (Cow::from(u.display_name.clone()), i == app.selected_user, Message::SelectUser(i))
        };
        segmented(app.users.iter().enumerate().map(one).collect(), look).view()
    });
    let open = app.session_menu_open;
    let chooser = select(desktop(app), open, Some(Message::ToggleSessionMenu), Length::Shrink, look);
    let foot = column![widget::Space::new().height(POWER_OVER), power(look), widget::Space::new().height(POWER_UNDER)];
    let around = Around { people, desktop: Some(chooser), foot: foot.into() };
    let mut layers = vec![nevoa::screen(screen(app, look), field, around)];
    if open {
        // A press anywhere else closes the menu.
        let away = widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill));
        layers.push(away.on_press(Message::CloseSessionMenu).into());
        let low = POWER_UNDER + POWER_H + POWER_OVER + DESKTOP_LOW + tokens::now().control.height + MENU_GAP;
        let pad = Padding { bottom: low, ..Padding::ZERO };
        layers.push(placed(desktops(app, look), Horizontal::Center, Vertical::Bottom, pad));
    }
    stack(layers).width(Length::Fill).height(Length::Fill).into()
}

fn desktops(app: &GreeterApp, look: Palette) -> Element<'_, Message> {
    let mut lines = vec![menu::header("DESKTOP SESSION")];
    lines.extend(app.sessions.iter().enumerate().map(|(i, s)| {
        let kind = match s.kind {
            SessionKind::Wayland => "Wayland",
            SessionKind::X11 => "X11",
        };
        let line = menu::item(s.name.as_str(), Message::SelectSession(i)).key(kind);
        line.checked(i == app.selected_session).into()
    }));
    menu(lines, look).marks_left().width(MENU_W).view()
}

fn power<'a>(look: Palette) -> Element<'a, Message> {
    let one = move |action: PowerAction, picture: &'static [u8], p: Palette| {
        let picture = icon::from_svg_bytes(picture).symbolic(true);
        // Its name is written under it.
        let button = icon_button(picture, action.label(), p).no_tip().size(Size::Large);
        let name = letter::text(action.label(), Style::Subheadline).class(cosmic::style::Text::Color(p.fg));
        let one = column![button.on_press(Message::PowerPressed(action)).view(), name].spacing(6).align_x(Alignment::Center);
        // As wide as the drawing's, or as a longer name.
        column![widget::Space::new().width(52), one].align_x(Alignment::Center)
    };
    let sheet = sheet(look, move |p| {
        widget::row::with_capacity(3)
            .push(one(PowerAction::Sleep, SLEEP, p))
            .push(one(PowerAction::Restart, RESTART, p))
            .push(one(PowerAction::ShutDown, SHUT_DOWN, p))
            .spacing(28)
    });
    sheet.padding(Padding { top: 10.0, right: 24.0, bottom: 8.0, left: 24.0 }).low().view()
}
