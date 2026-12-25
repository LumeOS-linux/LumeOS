// SPDX-License-Identifier: GPL-3.0-only

//! The dialog: the app's icon with a lock, "<App> wants to make changes.",
//! polkit's sentence, the user (a picker when there are several), the
//! password, Details (folded) and Cancel / Authenticate. On the popups' glass
//! (F70) when lume-comp has it; on the opaque card otherwise.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cosmic::Element;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{Space, stack};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget::{self, button, column, container, image, row, svg, text};
use lume_ui::palette::{self, Palette};

use crate::request::{PKEXEC_ACTION, Shown};
use crate::secret::Secret;

/// The card's width and corner radius (concentric with the 32 px capsules at
/// an 18 px margin); the air around it in the surface for its shadow.
pub const CARD_WIDTH: f32 = 320.0;
const RADIUS: f32 = 34.0;
const PAD: f32 = 18.0;
pub const AIR: f32 = 24.0;
/// The surface: the card centered in it, room to grow (Details, a note).
const SURFACE: (u32, u32) = ((CARD_WIDTH + 2.0 * AIR) as u32, 640);

/// The size of the dialog's surface, in the drawing that is built in.
pub fn surface() -> (u32, u32) {
    if lume_ui::tokens::now().nevoa() { crate::view::SURFACE } else { SURFACE }
}

/// What the dialog's surface asks of the bar's room: the new drawing's sheet is
/// in the middle of the whole screen, today's of what the bar leaves.
pub fn exclusive_zone() -> i32 {
    if lume_ui::tokens::now().nevoa() { -1 } else { 0 }
}

/// The most bullets (or echoed characters) the field shows: what fits.
const FIELD_SHOWS: usize = 32;

pub(crate) const LOCK_SVG: &[u8] = include_bytes!("../assets/lock_fill.svg");
pub(crate) const CHEVRON_RIGHT_SVG: &[u8] = include_bytes!("../assets/chevron_right.svg");
pub(crate) const CHEVRON_DOWN_SVG: &[u8] = include_bytes!("../assets/chevron_down.svg");
pub(crate) const CHECK_SVG: &[u8] = include_bytes!("../assets/check.svg");
/// LumeOS's own icon of updates: the one of the approved drawing.
pub(crate) const UPDATE_SVG: &[u8] = include_bytes!("../assets/update.svg");
pub(crate) const ALERT_SVG: &[u8] = include_bytes!("../assets/exclamationmark_circle_fill.svg");

#[derive(Debug, Clone)]
pub enum Msg {
    Submit,
    Cancel,
    ToggleDetails,
    ToggleUsers,
    Pick(usize),
    /// The pointer came to this row of the list of users, or left it.
    Over(usize, bool),
}

/// What Enter does, when no button took it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enter {
    Submit,
    /// Of the open list, the user in use: the list closes, and what is typed stays.
    CloseUsers,
    Pick(usize),
}

/// A key for the field. The field is drawn here and fed from the keyboard
/// (the surface has it exclusively), not a `text_input`: there is no
/// selection, so nothing to copy, cut, drag or export as the primary
/// selection, and no context menu.
#[derive(Debug, Clone)]
pub enum Key {
    /// What a key typed (a character, or a composed one).
    Text(Secret),
    /// Backspace: the last character.
    Erase,
    /// Ctrl+Backspace, Ctrl+U: everything.
    EraseAll,
    /// Ctrl+V, Shift+Insert: the clipboard's text goes in (nothing comes out).
    Paste,
    Submit,
    /// The arrows, in the list of users.
    Up,
    Down,
}

/// What the dialog says under the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    Refused(Option<String>),
    Pam { text: String, error: bool },
    Unavailable,
}

/// The icon beside the title; with none it is the plate with a lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Icon {
    /// Of the app that asks, when it is known for certain.
    App(PathBuf),
    /// Ours, to install or update software.
    Update,
}

/// PackageKit's actions that install software or update it, and ours. Not the
/// one of a package nobody known has signed: our icon would vouch for it.
const UPDATES: &[&str] = &[
    "org.lumeos.update.apply",
    "org.freedesktop.packagekit.package-install",
    "org.freedesktop.packagekit.package-reinstall",
    "org.freedesktop.packagekit.system-update",
    "org.freedesktop.packagekit.upgrade-system",
    "org.freedesktop.packagekit.trigger-offline-update",
    "org.freedesktop.packagekit.trigger-offline-upgrade",
];
const UPDATE_HELPER: &str = "/usr/lib/lumeos/lume-update-helper";

impl Icon {
    /// The theme is asked for an app's icon only, never for an action's: there
    /// an update looks like the store it is not.
    fn of(shown: &Shown, theme: impl Fn(&str) -> Option<PathBuf>) -> Option<Icon> {
        if let Some(app) = shown.requester.icon.as_deref().and_then(theme) {
            return Some(Icon::App(app));
        }
        // Our helper by pkexec's own action, where its policy is not installed.
        let runs = shown.program.as_deref().and_then(|line| line.split(' ').next());
        let ours = shown.action_id == PKEXEC_ACTION && runs == Some(UPDATE_HELPER);
        (ours || UPDATES.contains(&shown.action_id.as_str())).then_some(Icon::Update)
    }

    pub(crate) fn view<'a, M: 'a>(&self, size: f32) -> Element<'a, M> {
        match self {
            Icon::App(p) if p.extension().is_some_and(|e| e == "svg") => {
                svg(svg::Handle::from_path(p)).width(size).height(size).into()
            }
            Icon::App(p) => image(image::Handle::from_path(p)).width(size).height(size).into(),
            Icon::Update => svg(svg::Handle::from_memory(UPDATE_SVG)).width(size).height(size).into(),
        }
    }
}

/// One request on screen.
pub struct Dialog {
    pub serial: u64,
    pub shown: Arc<Shown>,
    pub picked: usize,
    pub users_open: bool,
    /// The row the arrows went to, in the open list of users: the one Enter
    /// takes. The rows are not on Tab's way.
    pub marked: Option<usize>,
    /// The row under the pointer. It is only lit: a click takes it, not Enter.
    pub over: Option<usize>,
    pub details_open: bool,
    /// What is typed: a fixed buffer, wiped on every way out.
    pub password: Secret,
    /// The bullets shown while the helper checks (the password itself has
    /// gone to it).
    pub checking: usize,
    /// The helper's question when it is not the usual password prompt.
    pub prompt: Option<String>,
    pub echo: bool,
    pub busy: bool,
    pub note: Option<Note>,
    pub(crate) icon: Option<Icon>,
}

impl Dialog {
    pub fn new(serial: u64, shown: Arc<Shown>, picked: usize) -> Dialog {
        let icon = Icon::of(&shown, lume_shell_core::icons::lookup);
        Dialog {
            serial,
            shown,
            picked,
            users_open: false,
            marked: None,
            over: None,
            details_open: false,
            password: Secret::field(),
            checking: 0,
            prompt: None,
            echo: false,
            busy: false,
            note: None,
            icon,
        }
    }

    /// The helper asks `text`: a prompt that says only "Password" is the
    /// usual one and needs no words of its own.
    pub fn ask(&mut self, text: &str, echo: bool) {
        let t = text.trim().trim_end_matches(':').trim();
        self.prompt =
            (!t.is_empty() && !t.eq_ignore_ascii_case("password")).then(|| text.trim().to_string());
        self.echo = echo;
        self.busy = false;
    }

    /// An arrow: opens the list of users, or goes to the next of its rows.
    /// Today's drawing shows no such row, so there it does nothing.
    pub fn step(&mut self, down: bool) -> bool {
        let users = self.shown.identities.len();
        if self.busy || users < 2 || !lume_ui::tokens::now().nevoa() {
            return false;
        }
        self.marked = Some(if self.users_open {
            let by = if down { 1 } else { users - 1 };
            (self.marked.unwrap_or(self.picked) + by) % users
        } else {
            self.picked
        });
        self.users_open = true;
        true
    }

    /// Opens or closes the list of users, with no row marked.
    pub fn show_users(&mut self, open: bool) {
        self.users_open = open;
        self.marked = None;
        self.over = None;
    }

    /// The pointer came to a row of the list, or left it: going up, it comes to
    /// the next one before it has left this one.
    pub fn pointed(&mut self, at: usize, on: bool) {
        if on {
            self.over = Some(at);
        } else if self.over == Some(at) {
            self.over = None;
        }
    }

    /// The one row that is lit: with the arrows in use, the one Enter takes.
    pub fn lit(&self) -> Option<usize> {
        self.marked.or(self.over)
    }

    pub fn enter(&self) -> Enter {
        match self.marked.filter(|_| self.users_open) {
            None => Enter::Submit,
            Some(at) if at == self.picked => Enter::CloseUsers,
            Some(at) => Enter::Pick(at),
        }
    }

    pub fn view<'a>(&'a self, look: &Palette, offset_x: f32) -> Element<'a, Msg> {
        // The drawing of `view.rs`. What follows is today's, whole, until it goes.
        if lume_ui::tokens::now().nevoa() {
            return crate::view::view(self, look, offset_x);
        }
        let fg = look.fg;
        let subtle = look.fg_subtle;
        let mut col: Vec<Element<'a, Msg>> = Vec::new();

        // The app's icon with the lock.
        let icon: Element<'a, Msg> = match &self.icon {
            Some(icon) => icon.view(64.0),
            None => fallback_icon(look),
        };
        let badge = disc(
            look,
            13.0,
            glyph(
                LOCK_SVG,
                15.0,
                if look.dark {
                    Color::from_rgb8(0xf2, 0xf2, 0xf7)
                } else {
                    Color::from_rgb8(0x3c, 0x3c, 0x43)
                },
            ),
            26.0,
        );
        let top: Element<'a, Msg> = if self.icon.is_some() {
            stack![
                container(icon).width(70).height(70),
                container(badge)
                    .width(70)
                    .height(70)
                    .align_right(70)
                    .align_bottom(70)
            ]
            .into()
        } else {
            container(icon).width(70).height(70).into()
        };
        col.push(
            container(top)
                .padding(Padding {
                    bottom: 12.0,
                    ..Padding::ZERO
                })
                .into(),
        );

        col.push(label(self.shown.title(), 13.0, cosmic::font::bold(), fg).into());
        col.push(Space::new().height(5).into());
        col.push(
            label(
                self.shown.message.clone(),
                11.5,
                cosmic::font::default(),
                fg,
            )
            .into(),
        );
        col.push(Space::new().height(3).into());
        let ask = match &self.prompt {
            Some(p) => p.clone(),
            None if self.shown.identities.len() > 1 => {
                "Choose a user and enter their password to allow this.".into()
            }
            None => "Enter your password to allow this.".into(),
        };
        col.push(label(ask, 11.5, cosmic::font::default(), subtle).into());
        col.push(Space::new().height(14).into());

        // Who answers.
        col.push(self.user_row(look));
        if self.users_open {
            col.push(Space::new().height(6).into());
            col.push(self.user_list(look));
        }
        col.push(Space::new().height(8).into());
        col.push(self.field(look));
        if let Some(n) = &self.note {
            col.push(self.note_row(look, n));
        }
        col.push(Space::new().height(10).into());
        col.push(self.details(look));
        col.push(Space::new().height(16).into());
        col.push(self.buttons(look));

        let content = column::with_children(col)
            .width(Length::Fill)
            .padding(Padding {
                top: 22.0,
                right: PAD,
                bottom: PAD,
                left: PAD,
            });
        let card = card(look, content.into());
        // The card centered in the surface; a shake moves it sideways when
        // lume-comp cannot move the surface itself.
        let left = (AIR + offset_x).max(0.0);
        let right = (AIR - offset_x).max(0.0);
        container(container(card).width(CARD_WIDTH))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                top: 0.0,
                bottom: 0.0,
                left,
                right,
            })
            .align_y(Alignment::Center)
            .into()
    }

    fn user_row<'a>(&'a self, look: &Palette) -> Element<'a, Msg> {
        // The manager never shows a request without users, and `picked` is
        // always one of them; nothing is drawn rather than trusting that.
        let Some(id) = self.shown.identities.get(self.picked) else {
            return Space::new().into();
        };
        let several = self.shown.identities.len() > 1;
        let mut r: Vec<Element<'a, Msg>> =
            vec![avatar(look, &id.initial(), self.picked), names(look, id)];
        if several {
            r.push(glyph(
                if self.users_open {
                    CHEVRON_DOWN_SVG
                } else {
                    CHEVRON_RIGHT_SVG
                },
                10.0,
                look.fg_subtle,
            ));
        }
        let inner = row::with_children(r)
            .spacing(9)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 5.0,
            });
        let inner = container(inner)
            .height(38)
            .align_y(Alignment::Center)
            .width(Length::Fill);
        let msg = (several && !self.busy).then_some(Msg::ToggleUsers);
        bubble(look, 19.0, plain_button(look, inner.into(), 19.0, msg))
    }

    fn user_list<'a>(&'a self, look: &Palette) -> Element<'a, Msg> {
        let rows = self.shown.identities.iter().enumerate().map(|(i, id)| {
            let picked = i == self.picked;
            let mut r: Vec<Element<'a, Msg>> =
                vec![avatar(look, &id.initial(), i), names(look, id)];
            if picked {
                r.push(glyph(CHECK_SVG, 11.0, look.accent));
            }
            let inner = container(
                row::with_children(r)
                    .spacing(9)
                    .align_y(Alignment::Center)
                    .padding(Padding {
                        top: 0.0,
                        right: 10.0,
                        bottom: 0.0,
                        left: 4.0,
                    }),
            )
            .height(36)
            .align_y(Alignment::Center)
            .width(Length::Fill);
            plain_button(look, inner.into(), 13.0, Some(Msg::Pick(i)))
        });
        bubble(
            look,
            18.0,
            container(column::with_children(rows.collect::<Vec<_>>()).spacing(0))
                .padding(5)
                .into(),
        )
    }

    /// Applies a key to the field; true when it changed.
    pub fn edit(&mut self, key: &Key) -> bool {
        if self.busy {
            return false;
        }
        let before = self.password.chars();
        match key {
            Key::Text(t) => {
                self.password.push_str(t.as_str());
            }
            Key::Erase => self.password.pop(),
            Key::EraseAll => self.password.wipe(),
            Key::Paste | Key::Submit | Key::Up | Key::Down => return false,
        }
        let changed = self.password.chars() != before;
        if changed {
            // Typing is in the field again, and Enter sends what is there.
            self.marked = None;
        }
        if changed && matches!(self.note, Some(Note::Refused(_))) {
            self.note = None;
        }
        changed
    }

    fn field<'a>(&'a self, look: &Palette) -> Element<'a, Msg> {
        let typed = if self.busy {
            self.checking
        } else {
            self.password.chars()
        };
        // What it shows: bullets (only their number comes from the password),
        // or the answer itself when the helper asked for an echoed one.
        let (shown, color) = if typed == 0 {
            (
                if self.echo { "Answer" } else { "Password" }.to_string(),
                look.fg_subtle,
            )
        } else if self.echo && !self.busy {
            let s = self.password.as_str();
            let skip = s.chars().count().saturating_sub(FIELD_SHOWS);
            (s.chars().skip(skip).collect(), look.fg)
        } else {
            ("\u{2022}".repeat(typed.min(FIELD_SHOWS)), look.fg)
        };
        let caret: Element<'a, Msg> = if self.busy {
            Space::new().width(1.5).into()
        } else {
            let accent = look.accent;
            container(Space::new().width(1.5).height(16))
                .class(cosmic::style::Container::custom(move |_| {
                    container::Style {
                        background: Some(Background::Color(accent)),
                        border: Border {
                            radius: 1.0.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }
                }))
                .into()
        };
        let mut parts: Vec<Element<'a, Msg>> = Vec::new();
        let words = text(shown)
            .size(lume_ui::text::px(13.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(color));
        if typed == 0 {
            // The caret before the placeholder, as in a text field.
            parts.push(caret);
            parts.push(Space::new().width(1).into());
            parts.push(words.into());
        } else {
            parts.push(words.into());
            parts.push(Space::new().width(1).into());
            parts.push(caret);
        }
        let input = container(
            row::with_children(parts)
                .align_y(Alignment::Center)
                .height(Length::Fill),
        )
        .padding([0, 12])
        .height(32)
        .width(Length::Fill)
        .align_y(Alignment::Center)
        .clip(true);
        let well: Element<'a, Msg> = match look.glass {
            Some(g) => lume_ui::relief::relief(input, g.track, 12.0).into(),
            None => container(input)
                .class(cosmic::style::Container::custom({
                    let bg = palette::over(look.card.bg, look.fg, 0.06);
                    move |_| container::Style {
                        background: Some(Background::Color(bg)),
                        border: Border {
                            radius: 12.0.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }
                }))
                .into(),
        };
        // The ring: the accent while it takes input, red after a refusal.
        let refused = matches!(self.note, Some(Note::Refused(_)));
        let ring = if refused {
            Color {
                a: 0.40,
                ..look.danger
            }
        } else {
            Color {
                a: 0.45,
                ..look.accent
            }
        };
        container(well)
            .padding(3)
            .class(cosmic::style::Container::custom(move |_| {
                container::Style {
                    border: Border {
                        radius: 15.0.into(),
                        width: 3.0,
                        color: ring,
                    },
                    ..container::Style::default()
                }
            }))
            .into()
    }

    fn note_row<'a>(&'a self, look: &Palette, n: &Note) -> Element<'a, Msg> {
        let (txt, red) = match n {
            Note::Refused(Some(t)) => (t.clone(), true),
            Note::Refused(None) => ("Incorrect password. Try again.".to_string(), true),
            Note::Pam { text, error } => (text.clone(), *error),
            Note::Unavailable => ("Authentication is unavailable right now.".to_string(), true),
        };
        let ink = if red { look.danger } else { look.fg_subtle };
        let mut r: Vec<Element<'a, Msg>> = Vec::new();
        if red {
            r.push(glyph(ALERT_SVG, 12.0, ink));
        }
        r.push(label(txt, 11.0, cosmic::font::default(), ink).into());
        container(row::with_children(r).spacing(5).align_y(Alignment::Center))
            .padding(Padding {
                top: 6.0,
                ..Padding::ZERO
            })
            .into()
    }

    fn details<'a>(&'a self, look: &Palette) -> Element<'a, Msg> {
        let head = row::with_children(vec![
            glyph(
                if self.details_open {
                    CHEVRON_DOWN_SVG
                } else {
                    CHEVRON_RIGHT_SVG
                },
                9.0,
                look.fg_subtle,
            ),
            label(
                "Details".into(),
                11.5,
                cosmic::font::semibold(),
                look.fg_subtle,
            )
            .into(),
        ])
        .spacing(4)
        .align_y(Alignment::Center);
        let head = button::custom(head)
            .padding(0)
            .class(cosmic::style::Button::Text)
            .on_press(Msg::ToggleDetails);
        if !self.details_open {
            return head.into();
        }
        let s = &self.shown;
        let mut rows: Vec<(&str, String, bool)> = vec![("Action", s.action_id.clone(), true)];
        if let Some(v) = &s.vendor {
            rows.push(("Vendor", v.clone(), false));
        }
        if let Some(p) = &s.program {
            rows.push(("Program", p.clone(), true));
        }
        if !s.requester.chain.is_empty() {
            rows.push(("Requested by", s.requester.chain.clone(), true));
        }
        let grid = rows.into_iter().map(|(k, v, mono)| {
            row::with_children(vec![
                container(label(
                    k.into(),
                    11.0,
                    cosmic::font::default(),
                    look.fg_subtle,
                ))
                .width(84)
                .into(),
                text(v)
                    .size(lume_ui::text::px(if mono { 10.5 } else { 11.0 }))
                    .font(if mono {
                        cosmic::font::mono()
                    } else {
                        cosmic::font::default()
                    })
                    .wrapping(Wrapping::WordOrGlyph)
                    .class(cosmic::style::Text::Color(look.fg))
                    .width(Length::Fill)
                    .into(),
            ])
            .spacing(8)
            .into()
        });
        column::with_children(vec![
            head.into(),
            Space::new().height(7).into(),
            bubble(
                look,
                14.0,
                container(column::with_children(grid.collect::<Vec<_>>()).spacing(3))
                    .padding([9, 12])
                    .width(Length::Fill)
                    .into(),
            ),
        ])
        .into()
    }

    fn buttons<'a>(&'a self, look: &Palette) -> Element<'a, Msg> {
        let cancel = bubble(
            look,
            16.0,
            plain_button(
                look,
                centered(label(
                    "Cancel".into(),
                    13.0,
                    cosmic::font::semibold(),
                    look.fg,
                )),
                16.0,
                Some(Msg::Cancel),
            ),
        );
        let can = !self.busy && !self.password.is_empty();
        let ok_label = if self.busy {
            "Checking…"
        } else {
            "Authenticate"
        };
        let ok = accent_button(
            look,
            centered(label(
                ok_label.into(),
                13.0,
                cosmic::font::semibold(),
                look.fg_on_accent,
            )),
            can.then_some(Msg::Submit),
            can,
        );
        row::with_children(vec![
            container(cancel).width(Length::FillPortion(1)).into(),
            container(ok).width(Length::FillPortion(1)).into(),
        ])
        .spacing(10)
        .into()
    }
}

/// No icon in the theme for the app nor the action: a plate with a lock.
fn fallback_icon<'a>(look: &Palette) -> Element<'a, Msg> {
    let ink = if look.dark {
        Color::from_rgb8(0xf2, 0xf2, 0xf7)
    } else {
        Color::from_rgb8(0x48, 0x48, 0x4e)
    };
    let (top, bottom) = if look.dark {
        (
            Color::from_rgb8(0x6a, 0x6a, 0x70),
            Color::from_rgb8(0x48, 0x48, 0x4e),
        )
    } else {
        (
            Color::from_rgb8(0xfa, 0xfa, 0xfc),
            Color::from_rgb8(0xdc, 0xdc, 0xe2),
        )
    };
    let plate = container(glyph(LOCK_SVG, 30.0, ink))
        .width(58)
        .height(58)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::custom(move |_| {
            container::Style {
                background: Some(Background::Gradient(cosmic::iced::Gradient::Linear(
                    cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(
                        std::f32::consts::PI,
                    ))
                    .add_stop(0.0, top)
                    .add_stop(1.0, bottom),
                ))),
                border: Border {
                    radius: 14.0.into(),
                    width: 1.0,
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.12),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                    offset: Vector::new(0.0, 1.0),
                    blur_radius: 3.0,
                },
                ..container::Style::default()
            }
        }));
    container(plate)
        .width(64)
        .height(64)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
}

fn label<'a>(
    s: String,
    size: f32,
    font: cosmic::font::Font,
    color: Color,
) -> widget::Text<'a, cosmic::Theme> {
    text(s)
        .size(lume_ui::text::px(size))
        .font(font)
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(color))
}

fn centered<'a>(t: widget::Text<'a, cosmic::Theme>) -> Element<'a, Msg> {
    container(t.wrapping(Wrapping::None))
        .width(Length::Fill)
        .height(32)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
}

pub(crate) fn glyph<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style {
            color: Some(color),
        })))
        .into()
}

/// The card: the popups' glass (its two contact shadows, rim and wire), or
/// the opaque card.
fn card<'a>(look: &Palette, content: Element<'a, Msg>) -> Element<'a, Msg> {
    let c = look.card;
    match look.glass {
        Some(g) => lume_ui::frame::framed(content, c.bg, RADIUS, c.frame, g.contact[0])
            .and_shadow(g.contact[1])
            .into(),
        None => lume_ui::frame::framed(
            content,
            c.bg,
            RADIUS,
            c.frame,
            Shadow {
                color: c.shadow,
                offset: Vector::new(0.0, 10.0),
                blur_radius: 24.0,
            },
        )
        .into(),
    }
}

/// A bubble of the glass (F70): `content` on a convex plate.
fn bubble<'a>(look: &Palette, radius: f32, content: Element<'a, Msg>) -> Element<'a, Msg> {
    match look.glass {
        Some(g) => lume_ui::relief::relief(content, g.bubble, radius).into(),
        None => {
            let bg = look.button;
            container(content)
                .class(cosmic::style::Container::custom(move |_| {
                    container::Style {
                        background: Some(Background::Color(bg)),
                        border: Border {
                            radius: radius.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }
                }))
                .into()
        }
    }
}

/// A round well with `content` (the lock's badge).
fn disc<'a>(look: &Palette, radius: f32, content: Element<'a, Msg>, size: f32) -> Element<'a, Msg> {
    let inner = container(content)
        .width(size)
        .height(size)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);
    match look.glass {
        Some(g) => lume_ui::relief::relief(inner, g.disc, radius).into(),
        None => {
            let bg = look.card.bg;
            inner
                .class(cosmic::style::Container::custom(move |_| {
                    container::Style {
                        background: Some(Background::Color(Color { a: 1.0, ..bg })),
                        border: Border {
                            radius: radius.into(),
                            width: 1.0,
                            color: Color::from_rgba(0.0, 0.0, 0.0, 0.10),
                        },
                        ..container::Style::default()
                    }
                }))
                .into()
        }
    }
}

/// The full name over the login, or the login alone when they are the same.
fn names<'a>(look: &Palette, id: &crate::request::Identity) -> Element<'a, Msg> {
    let mut lines: Vec<Element<'a, Msg>> = vec![
        label(
            id.real_name.clone(),
            12.5,
            cosmic::font::semibold(),
            look.fg,
        )
        .into(),
    ];
    if id.real_name != id.name {
        lines.push(
            label(
                id.name.clone(),
                11.0,
                cosmic::font::default(),
                look.fg_subtle,
            )
            .into(),
        );
    }
    column::with_children(lines).width(Length::Fill).into()
}

const AVATARS: [(u8, u8, u8); 3] = [(0x98, 0x98, 0x9e), (0x46, 0x8c, 0xc6), (0xe6, 0x6f, 0x58)];

fn avatar<'a>(look: &Palette, initial: &str, i: usize) -> Element<'a, Msg> {
    let (r, g, b) = AVATARS[i % AVATARS.len()];
    let color = Color::from_rgb8(r, g, b);
    let t = container(
        text(initial.to_string())
            .size(lume_ui::text::px(12.0))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(Color::WHITE)),
    )
    .width(28)
    .height(28)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);
    match look.glass {
        Some(gl) => lume_ui::relief::relief(t, gl.lit_disc(color), 14.0).into(),
        None => t
            .class(cosmic::style::Container::custom(move |_| {
                container::Style {
                    background: Some(Background::Color(color)),
                    border: Border {
                        radius: 14.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                }
            }))
            .into(),
    }
}

/// A button with no plate of its own (it sits on a bubble): a veil under the
/// pointer and pressed.
fn plain_button<'a>(
    look: &Palette,
    content: Element<'a, Msg>,
    radius: f32,
    on_press: Option<Msg>,
) -> Element<'a, Msg> {
    let (hover, pressed) = match look.glass {
        Some(g) => (g.hover, g.pressed),
        None => (look.button_hover, look.button_pressed),
    };
    let fg = look.fg;
    let style = move |veil: Color| {
        let mut s = button::Style::new();
        s.background = Some(Background::Color(veil));
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    button::custom(content)
        .padding(0)
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(Color::TRANSPARENT)),
            disabled: Box::new(move |_| style(Color::TRANSPARENT)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press_maybe(on_press)
        .into()
}

/// The default button: the accent capsule.
fn accent_button<'a>(
    look: &Palette,
    content: Element<'a, Msg>,
    on_press: Option<Msg>,
    enabled: bool,
) -> Element<'a, Msg> {
    let accent = look.accent;
    let fg = look.fg_on_accent;
    let base = if enabled {
        accent
    } else {
        Color { a: 0.55, ..accent }
    };
    let hover = palette::over(accent, fg, 0.08);
    let pressed = palette::over(accent, Color::BLACK, 0.16);
    let style = move |fill: Color| {
        let mut s = button::Style::new();
        s.background = Some(Background::Color(fill));
        s.border_radius = 16.0.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    let b = button::custom(content)
        .padding(0)
        .width(Length::Fill)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(base)),
            disabled: Box::new(move |_| style(base)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press_maybe(on_press);
    match look.glass {
        // The lit relief of the glass around it: specular top, contact shadow.
        Some(g) if enabled => lume_ui::relief::relief(b, g.lit_disc(accent), 16.0).into(),
        _ => b.into(),
    }
}

/// The shake of a refused password: four half-swings that shrink (9, 7, 4,
/// 2 px) and stop in place, 400 ms; never past zero at the end.
pub const SHAKE: [(f32, u64); 5] = [(-9.0, 48), (7.0, 72), (-4.0, 80), (2.0, 80), (0.0, 120)];

/// Where the shake is `ms` after it started (for when lume-comp cannot move
/// the surface): eased between the stops.
pub fn shake_at(ms: u64) -> Option<f32> {
    let mut from = 0.0;
    let mut t0 = 0;
    for (to, dur) in SHAKE {
        if ms < t0 + dur {
            let u = (ms - t0) as f32 / dur as f32;
            let e = if u < 0.5 {
                2.0 * u * u
            } else {
                1.0 - (-2.0 * u + 2.0).powi(2) / 2.0
            };
            return Some(from + (to - from) * e);
        }
        from = to;
        t0 += dur;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shake_stops_in_place_and_never_overshoots_at_the_end() {
        assert_eq!(shake_at(0), Some(0.0));
        let total: u64 = SHAKE.iter().map(|s| s.1).sum();
        assert_eq!(total, 400);
        assert_eq!(shake_at(total), None);
        // The last swing goes from +2 to 0 and never below 0.
        let last_start = total - SHAKE[4].1;
        for ms in last_start..total {
            let x = shake_at(ms).unwrap();
            assert!((0.0..=2.0).contains(&x), "{ms}: {x}");
        }
        // Never wider than 9 px.
        assert!((0..total).all(|ms| shake_at(ms).unwrap().abs() <= 9.0));
    }

    /// Hears the log of the whole test process: only what is looked for in it
    /// is this test's.
    struct Heard;
    static HEARD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    impl log::Log for Heard {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            HEARD.lock().unwrap().push(r.args().to_string());
        }
        fn flush(&self) {}
    }

    fn asked(action: &str, details: &[(&str, &str)], app: Option<&str>) -> Shown {
        let details = details.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let requester = crate::request::Requester {
            name: app.map_or_else(String::new, |_| "An App".into()),
            icon: app.map(Into::into),
            ..Default::default()
        };
        Shown::new(action, "m", &details, Vec::new(), requester)
    }

    /// A theme with a drawing for every name but `no-icon`.
    fn theme(name: &str) -> Option<PathBuf> {
        (name != "no-icon").then(|| PathBuf::from(format!("/theme/{name}.svg")))
    }

    #[test]
    fn an_update_has_our_icon_and_the_theme_is_not_asked() {
        let never = |name: &str| -> Option<PathBuf> { panic!("the theme was asked for {name}") };
        for action in UPDATES {
            assert_eq!(Icon::of(&asked(action, &[], None), never), Some(Icon::Update), "{action}");
        }
        let pkexec = |line| Icon::of(&asked(PKEXEC_ACTION, &[("command_line", line)], None), never);
        assert_eq!(pkexec("/usr/lib/lumeos/lume-update-helper --apply"), Some(Icon::Update));
        assert_eq!(pkexec("/usr/lib/lumeos/lume-update-helper-2"), None);
        assert_eq!(pkexec("/tmp/x /usr/lib/lumeos/lume-update-helper"), None);
        // Only pkexec says what runs.
        let other = asked("org.example.do", &[("command_line", UPDATE_HELPER)], None);
        assert_eq!(Icon::of(&other, never), None);
    }

    #[test]
    fn any_other_action_with_no_app_has_the_lock() {
        for action in ["org.example.do", PKEXEC_ACTION, "org.freedesktop.packagekit.package-remove", "org.freedesktop.packagekit.package-install-untrusted", "org.lumeos.update.apply.not", ""] {
            assert_eq!(Icon::of(&asked(action, &[], None), theme), None, "{action}");
        }
    }

    #[test]
    fn an_app_that_is_known_keeps_its_own_icon() {
        for action in ["org.example.do", "org.lumeos.update.apply"] {
            let app = Icon::of(&asked(action, &[], Some("an-app")), theme);
            assert_eq!(app, Some(Icon::App("/theme/an-app.svg".into())), "{action}");
        }
        // One the theme has no icon of is as one with no app.
        assert_eq!(Icon::of(&asked("org.example.do", &[], Some("no-icon")), theme), None);
        assert_eq!(Icon::of(&asked("org.lumeos.update.apply", &[], Some("no-icon")), theme), Some(Icon::Update));
    }

    /// The drawing that is built in is one that is drawn.
    #[test]
    fn our_icon_is_drawn() {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::core::{Font, Size, mouse};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let new = <cosmic::Renderer as Headless>::new(Font::DEFAULT, 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let icon: Element<'_, Msg> = Icon::Update.view(48.0);
        let mut ui = UserInterface::build(icon, Size::new(48.0, 48.0), Cache::default(), &mut renderer);
        let style = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: 1.0 };
        ui.draw(&mut renderer, &cosmic::theme::system_dark(), &style, mouse::Cursor::Unavailable);
        let shot = renderer.screenshot(Size::new(48, 48), 1.0, Color::WHITE);
        let at = |x: usize, y: usize| <[u8; 3]>::try_from(&shot[(y * 48 + x) * 4..][..3]).unwrap();
        // The dark plate, and the star on it.
        assert!(at(24, 5).iter().all(|c| *c < 0x60), "{:?}", at(24, 5));
        let star = at(34, 15);
        assert!(star[0] > 0xe0 && star[2] < 0xa0, "{star:?}");
    }

    /// Asks with an answer that may be seen, types `answer` and draws it.
    fn draw_answer(answer: &str) {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::core::{Font, Size, mouse};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let mut dialog = Dialog::new(1, Arc::new(crate::manager::tests::shown(1)), 0);
        dialog.ask("Verification code:", true);
        assert!(dialog.edit(&Key::Text(Secret::new(answer.into()))));
        let look = Palette::new(true, Color::WHITE, 1.0);
        let new = <cosmic::Renderer as Headless>::new(Font::DEFAULT, 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        let size = Size::new(surface().0 as f32, surface().1 as f32);
        let mut ui = UserInterface::build(dialog.view(&look, 0.0), size, Cache::default(), &mut renderer);
        let style = Style { icon_color: Color::WHITE, text_color: Color::WHITE, scale_factor: 1.0 };
        ui.draw(&mut renderer, &cosmic::theme::system_dark(), &style, mouse::Cursor::Unavailable);
    }

    #[test]
    fn an_answer_that_is_seen_is_not_in_the_log_at_trace() {
        let heard = |mark: &str| HEARD.lock().unwrap().iter().any(|said| said.contains(mark));
        log::set_boxed_logger(Box::new(Heard)).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        // Without the limit it is there: this test would see it.
        draw_answer("zebra41");
        assert!(heard("zebra41"));
        crate::limit_log();
        draw_answer("girafa72");
        assert!(!heard("girafa72"));
    }
}
