// SPDX-License-Identifier: GPL-3.0-or-later
//! Fullscreen interactive Guided Physical Arrangement Wizard overlay
//! (`lume_arrange_wizard`).
//!
//! Triggered via shell IPC (`lume-bar msg arrange start` from Settings → Displays).
//! Lights up each secondary monitor in sequence with a giant beacon number and
//! guides the user on the anchor monitor to click or press an arrow key
//! (`Left`, `Right`, `Up`, `Down`) indicating where that display physically sits.
//!
//! Once all displays are placed, computes the exact Zero-Gap / Zero-Overlap
//! layout via [`lume_shell_core::monitor_solver`], applies it through
//! [`lume_shell_core::monitors::apply`], and saves the EDID-keyed profile via
//! [`lume_shell_core::display_profiles`]. Zero cost at rest.

use std::cell::RefCell;
use std::collections::HashMap;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::font::Weight;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, KeyboardInteractivity, Layer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Font, Length, Padding, Point, Rectangle, Shadow, Size, Subscription,
    Vector, event, window,
};
use cosmic::widget::{self, container, text};
use lume_shell_core::monitor_solver::MonitorBox;
use lume_shell_core::monitors::{self, Monitor, Spec};
use lume_shell_core::{display_profiles, lidswitch, monitor_heuristics, monitor_solver};

use lume_ui::relief::relief;
use lume_ui::shell::button::{self, button};
use lume_ui::shell::focus;
use lume_ui::shell::sheet::{card, sheet};
use lume_ui::text::{self as style, Style};
use lume_ui::tokens;

use super::display_identify::{marked, numeral};
use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit};
use crate::Look;

/// Saving comes after applying: where that fails, the displays did move.
const NOT_APPLIED: &str = "Couldn’t apply or save this arrangement. Try again.";

/// Physical direction of a secondary display relative to the anchor display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Up => "Above",
            Self::Down => "Below",
        }
    }

    /// Where it puts display `number`, in words: "Left of Display 1", "Below Display 1".
    fn beside(self, number: usize) -> String {
        let of = if matches!(self, Self::Left | Self::Right) { " of" } else { "" };
        format!("{}{of} Display {number}", self.label())
    }

    fn arrow(self) -> &'static str {
        match self {
            Self::Left => "←",
            Self::Right => "→",
            Self::Up => "↑",
            Self::Down => "↓",
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Start,
    Loaded(u64, Vec<Monitor>),
    PickDirection(Direction),
    StepBack,
    Cancel,
    Apply,
    Applied(u64, Result<(), String>),
}

struct WizardSession {
    serial: u64,
    /// Full monitor list read from Hyprland (including any disabled/mirrored entries).
    all_monitors: Vec<Monitor>,
    /// Indices into `all_monitors` of active standalone monitors participating in arrangement.
    active_indices: Vec<usize>,
    /// Index into `active_indices` chosen as the anchor monitor (`#1`).
    anchor_local: usize,
    /// Queue of secondary monitor indices (into `active_indices`) to place one by one.
    queue: Vec<usize>,
    /// Direction chosen for each placed item in `queue[0..choices.len()]`.
    choices: Vec<Direction>,
    applying: bool,
    /// It was not applied, or not saved. Why is in the log.
    failed: bool,
}

impl WizardSession {
    fn from_monitors(serial: u64, all_monitors: Vec<Monitor>) -> Option<Self> {
        let active_indices: Vec<usize> = all_monitors
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                !m.disabled && m.mirror.is_none() && !monitor_heuristics::is_virtual_connector(&m.name)
            })
            .map(|(i, _)| i)
            .collect();

        if active_indices.len() < 2 {
            return None;
        }

        let primary_global = monitor_heuristics::pick_primary_index(&all_monitors).unwrap_or(active_indices[0]);
        let anchor_local = active_indices
            .iter()
            .position(|&gi| gi == primary_global)
            .unwrap_or(0);

        let mut queue: Vec<usize> = (0..active_indices.len())
            .filter(|&li| li != anchor_local)
            .collect();
        queue.sort_by(|&a, &b| all_monitors[active_indices[a]].name.cmp(&all_monitors[active_indices[b]].name));

        Some(Self {
            serial,
            all_monitors,
            active_indices,
            anchor_local,
            queue,
            choices: Vec::new(),
            applying: false,
            failed: false,
        })
    }

    fn anchor_name(&self) -> &str {
        &self.all_monitors[self.active_indices[self.anchor_local]].name
    }

    fn current_target_local(&self) -> Option<usize> {
        self.queue.get(self.choices.len()).copied()
    }

    fn is_review(&self) -> bool {
        self.choices.len() >= self.queue.len()
    }

    fn display_num(&self, local_idx: usize) -> usize {
        if local_idx == self.anchor_local {
            return 1;
        }
        self.queue
            .iter()
            .position(|&li| li == local_idx)
            .map_or(local_idx + 1, |pos| pos + 2)
    }

    fn local_of_output(&self, output: &str) -> Option<usize> {
        self.active_indices
            .iter()
            .position(|&gi| self.all_monitors[gi].name == output)
    }

    fn monitor_at(&self, local_idx: usize) -> &Monitor {
        &self.all_monitors[self.active_indices[local_idx]]
    }

    /// Solves the chosen directions sequentially through [`monitor_solver::solve_drag`]
    /// and finalizes via [`monitor_solver::solve_layout`] for guaranteed
    /// Zero-Gap, Zero-Overlap, and `(0, 0)` origin invariants.
    fn compute_solved_monitors(&self) -> Vec<Monitor> {
        let mut out = self.all_monitors.clone();
        let dims: Vec<(i32, i32)> = self
            .active_indices
            .iter()
            .map(|&gi| {
                let (w, h) = out[gi].logical_size();
                (w.max(1), h.max(1))
            })
            .collect();

        let (aw, ah) = dims[self.anchor_local];
        let mut placed_locals: Vec<usize> = vec![self.anchor_local];
        let mut placed_boxes: Vec<MonitorBox> = vec![MonitorBox::new(0, 0, aw, ah)];

        for (&sec_local, &dir) in self.queue.iter().zip(&self.choices) {
            let (sw, sh) = dims[sec_local];
            // Desired flush position relative to the anchor monitor (centered on perpendicular axis).
            let anchor_box = placed_boxes[0];
            let (tx, ty) = match dir {
                Direction::Left => (anchor_box.x - sw, anchor_box.y + (anchor_box.h - sh) / 2),
                Direction::Right => (anchor_box.right(), anchor_box.y + (anchor_box.h - sh) / 2),
                Direction::Up => (anchor_box.x + (anchor_box.w - sw) / 2, anchor_box.y - sh),
                Direction::Down => (anchor_box.x + (anchor_box.w - sw) / 2, anchor_box.bottom()),
            };

            // Append candidate and run solve_drag so multiple monitors on the same
            // side stack cleanly outward with zero overlap and >= 16 px seam.
            let mut trial = placed_boxes.clone();
            let new_idx = trial.len();
            trial.push(MonitorBox::new(tx, ty, sw, sh));
            let solved_pos = monitor_solver::solve_drag(&trial, new_idx, tx, ty);
            for (b, &(x, y)) in trial.iter_mut().zip(&solved_pos) {
                b.x = x;
                b.y = y;
            }
            placed_boxes = trial;
            placed_locals.push(sec_local);
        }

        // Normalize and verify via solve_layout rooted at anchor (index 0 in placed_boxes).
        let final_pos = monitor_solver::solve_layout(&placed_boxes, 0);
        for (&li, &(x, y)) in placed_locals.iter().zip(&final_pos) {
            let gi = self.active_indices[li];
            out[gi].x = x;
            out[gi].y = y;
        }
        out
    }
}

impl WizardSession {
    /// What a display that is not the first says of itself.
    fn beacon_says(&self, local: usize) -> String {
        if self.current_target_local() == Some(local) {
            return "THIS DISPLAY — pick its position on Display 1".to_string();
        }
        let placed = self.queue.iter().position(|&li| li == local).and_then(|qi| self.choices.get(qi));
        placed.map_or_else(|| "Waiting for next step…".to_string(), |d| format!("Placed {} {}", d.arrow(), d.beside(1)))
    }
}

/// Interactive fullscreen physical display arrangement wizard.
#[derive(Default)]
pub struct ArrangeWizard {
    serial: u64,
    loading: bool,
    session: Option<WizardSession>,
    screen_sizes: RefCell<HashMap<String, (f32, f32)>>,
}

fn decode_key(e: Event, _status: event::Status, _id: window::Id) -> Option<Msg> {
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = e else {
        return None;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key {
        Key::Named(Named::Escape) => Some(Msg::Cancel),
        Key::Named(Named::Backspace) => Some(Msg::StepBack),
        Key::Named(Named::Enter) => Some(Msg::Apply),
        Key::Named(Named::ArrowLeft) => Some(Msg::PickDirection(Direction::Left)),
        Key::Named(Named::ArrowRight) => Some(Msg::PickDirection(Direction::Right)),
        Key::Named(Named::ArrowUp) => Some(Msg::PickDirection(Direction::Up)),
        Key::Named(Named::ArrowDown) => Some(Msg::PickDirection(Direction::Down)),
        Key::Character(c) => match c.as_str() {
            "a" | "A" | "h" | "H" => Some(Msg::PickDirection(Direction::Left)),
            "d" | "D" | "l" | "L" => Some(Msg::PickDirection(Direction::Right)),
            "w" | "W" | "k" | "K" => Some(Msg::PickDirection(Direction::Up)),
            "s" | "S" | "j" | "J" => Some(Msg::PickDirection(Direction::Down)),
            _ => None,
        },
        _ => None,
    }
}

fn action_button<'a>(
    label_text: String,
    accent: Color,
    primary: bool,
    on_press: Option<Msg>,
) -> Element<'a, Msg> {
    let bg = if primary { accent } else { Color::from_rgba(1.0, 1.0, 1.0, 0.12) };
    let hover = if primary {
        Color { r: (accent.r + 0.08).min(1.0), g: (accent.g + 0.08).min(1.0), b: (accent.b + 0.08).min(1.0), a: accent.a }
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.20)
    };
    let press = if primary {
        Color { r: accent.r * 0.88, g: accent.g * 0.88, b: accent.b * 0.88, a: accent.a }
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
    };
    let edge = if primary { Color::from_rgba(1.0, 1.0, 1.0, 0.22) } else { Color::from_rgba(1.0, 1.0, 1.0, 0.18) };
    let mk = move |c: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(c));
        s.border_radius = 12.0.into();
        s.border_width = 1.0;
        s.border_color = edge;
        s.text_color = Some(Color::WHITE);
        s
    };

    widget::button::custom(
        container(
            text(label_text)
                .size(13.5)
                .font(Font { weight: if primary { Weight::Semibold } else { Weight::Medium }, ..cosmic::font::default() })
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(Color::WHITE)),
        )
        .padding([10, 18])
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(bg)),
        disabled: Box::new(move |_| mk(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
        hovered: Box::new(move |_, _| mk(hover)),
        pressed: Box::new(move |_, _| mk(press)),
    })
    .on_press_maybe(on_press)
    .into()
}

fn dir_button<'a>(dir: Direction, accent: Color) -> Element<'a, Msg> {
    let bg = Color::from_rgba(1.0, 1.0, 1.0, 0.10);
    let hover = Color { a: 0.34, ..accent };
    let press = Color { a: 0.50, ..accent };
    let edge = Color::from_rgba(1.0, 1.0, 1.0, 0.20);
    let mk = move |c: Color, b_edge: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(c));
        s.border_radius = 14.0.into();
        s.border_width = 1.0;
        s.border_color = b_edge;
        s.text_color = Some(Color::WHITE);
        s
    };

    let content = widget::column::with_children(vec![
        text(dir.arrow())
            .size(22.0)
            .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
            .class(cosmic::style::Text::Color(Color::WHITE))
            .into(),
        text(dir.label())
            .size(12.0)
            .font(Font { weight: Weight::Medium, ..cosmic::font::default() })
            .class(cosmic::style::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.85)))
            .into(),
    ])
    .spacing(2)
    .align_x(Alignment::Center);

    widget::button::custom(
        container(content)
            .width(104.0)
            .height(64.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(bg, edge)),
        disabled: Box::new(move |_| mk(bg, edge)),
        hovered: Box::new(move |_, _| mk(hover, accent)),
        pressed: Box::new(move |_, _| mk(press, accent)),
    })
    .on_press(Msg::PickDirection(dir))
    .into()
}

/// `s` in `style`, in `ink` and in the middle of its lines.
fn said<'a>(s: impl Into<String>, of: Style, emphasized: bool, ink: Color) -> Element<'a, Msg> {
    style::styled(s.into(), of, emphasized).align_x(Alignment::Center).class(cosmic::style::Text::Color(ink)).into()
}

fn row_of<'a>(children: Vec<Element<'a, Msg>>, gap: f32) -> Element<'a, Msg> {
    widget::row::with_children(children).spacing(gap).align_y(Alignment::Center).into()
}

/// Between the rows of the sheet that asks.
const ROWS_GAP: f32 = 8.0;

/// What this display shows in the new look: the first one asks, the others
/// say which they are.
fn nevoa<'a>(s: &'a WizardSession, local: usize, look: Look) -> Element<'a, Msg> {
    let lit = s.current_target_local() == Some(local);
    let page = if local == s.anchor_local {
        let content = |p: Look| {
            let rows = match s.current_target_local() {
                Some(target) => question(s, target, p),
                None => review(s, p),
            };
            widget::column::with_children(rows).spacing(ROWS_GAP).width(Length::Fill).align_x(Alignment::Center)
        };
        sheet(look, content).padding([26.0, 28.0]).width(480.0).view()
    } else {
        beacon(s, local, lit, look)
    };
    let (dim, accent) = (look.sheet.scrim_capture, look.accent);
    container(page)
        .center(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(dim)),
            border: Border { width: if lit { 6.0 } else { 0.0 }, color: accent, ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// Where the display being placed is.
fn question<'a>(s: &'a WizardSession, target: usize, p: Look) -> Vec<Element<'a, Msg>> {
    let (m, number) = (s.monitor_at(target), s.display_num(target));
    let here = widget::column::with_children(vec![
        said("Display 1", Style::Headline, true, p.fg),
        style::mono(s.anchor_name(), Style::Footnote).class(cosmic::style::Text::Color(p.fg_subtle)).into(),
    ]);
    let here = marked(
        here.spacing(2).align_x(Alignment::Center).into(),
        Size::new(126.0, 64.0),
        tokens::now().sheet.card_radius,
        Some(2.0),
        &p,
    );
    let compass = widget::column::with_children(vec![
        direction(Direction::Up, p),
        row_of(vec![direction(Direction::Left, p), here, direction(Direction::Right, p)], 12.0),
        direction(Direction::Down, p),
    ]);
    let compass = container(compass.spacing(12).align_x(Alignment::Center)).padding(Padding { top: 8.0, bottom: 6.0, ..Padding::ZERO });
    let mut actions = vec![action("Cancel (Esc)", button::Kind::Neutral, Some(Msg::Cancel), p)];
    if !s.choices.is_empty() {
        actions.push(action("Back", button::Kind::Neutral, Some(Msg::StepBack), p));
    }
    let look_for = format!("Look for the glowing #{number} beacon ({} · {}) relative to this screen.", m.label, m.name);
    vec![
        said(format!("Step {} of {}", s.choices.len() + 1, s.queue.len()), Style::Subheadline, true, p.accent_text()),
        said(format!("Where is Display {number} located?"), Style::Title2, true, p.fg),
        said(look_for, Style::Body, false, p.fg_subtle),
        compass.into(),
        said("Click a direction or press Left / Right / Up / Down", Style::Subheadline, false, p.fg_subtle),
        actions_row(actions),
    ]
}

/// Where every display goes, before it is applied.
fn review<'a>(s: &'a WizardSession, p: Look) -> Vec<Element<'a, Msg>> {
    let solved = s.compute_solved_monitors();
    let summary = card(p, |p| {
        let rows = s.active_indices.iter().map(|&gi| {
            let m = &solved[gi];
            let (w, h) = m.logical_size();
            let name = style::text(format!("{} ({})", m.label, m.name), Style::Row).width(Length::Fill);
            let place = style::mono(format!("{}, {} · {w}×{h}", m.x, m.y), Style::Callout).wrapping(Wrapping::None);
            row_of(vec![name.into(), place.class(cosmic::style::Text::Color(p.fg_subtle)).into()], 16.0)
        });
        widget::column::with_children(rows.collect::<Vec<_>>()).spacing(6)
    });
    let mut col = vec![
        said("Ready to Apply", Style::Subheadline, true, p.accent_text()),
        said("Zero-Gap Display Arrangement", Style::Title2, true, p.fg),
        said("Aligned with no gaps or overlaps, and saved for these displays.", Style::Body, false, p.fg_subtle),
        // A little more air than the column's: the card is a part of its own.
        container(summary.padding([12.0, 16.0]).width(Length::Fill).view()).padding(Padding { top: 4.0, ..Padding::ZERO }).into(),
    ];
    if s.failed {
        col.push(said(NOT_APPLIED, Style::Callout, false, p.danger));
    }
    let free = |message| (!s.applying).then_some(message);
    col.push(actions_row(vec![
        action("Cancel", button::Kind::Neutral, free(Msg::Cancel), p),
        action("Back", button::Kind::Neutral, free(Msg::StepBack), p),
        action(if s.applying { "Applying…" } else { "Apply & Save (Enter)" }, button::Kind::Primary, free(Msg::Apply), p),
    ]));
    col
}

/// What a display that is not the first shows, its number first.
fn beacon<'a>(s: &'a WizardSession, local: usize, lit: bool, look: Look) -> Element<'a, Msg> {
    let m = s.monitor_at(local);
    let radius = tokens::now().sheet.radius;
    let content = |p: Look| {
        let number = marked(numeral(s.display_num(local), p.fg), Size::new(136.0, 136.0), radius, lit.then_some(3.0), &p);
        widget::column::with_children(vec![
            number,
            said(format!("{} · {}", m.label, m.name), Style::Title2, true, p.fg),
            said(s.beacon_says(local), Style::Body, lit, if lit { p.accent_text() } else { p.fg_subtle }),
        ])
        .spacing(12)
        .align_x(Alignment::Center)
    };
    let page = sheet(look, content).padding(32).view();
    if !lit {
        return page;
    }
    let accent = look.accent;
    let line = container(widget::Space::new().width(Length::Fill).height(Length::Fill)).class(cosmic::style::Container::Custom(
        Box::new(move |_| container::Style {
            border: Border { radius: radius.into(), width: 3.0, color: accent },
            ..Default::default()
        }),
    ));
    cosmic::iced::widget::Stack::with_children(vec![page, line.into()]).into()
}

fn action<'a>(name: &'static str, kind: button::Kind, message: Option<Msg>, p: Look) -> Element<'a, Msg> {
    button(name, p).kind(kind).size(button::Size::Large).on_press_maybe(message).view()
}

/// What closes the sheet, as far from the rest as a dialog's.
fn actions_row<'a>(actions: Vec<Element<'a, Msg>>) -> Element<'a, Msg> {
    let top = (tokens::now().dialog.actions_gap - ROWS_GAP).max(0.0);
    container(row_of(actions, 10.0)).padding(Padding { top, ..Padding::ZERO }).into()
}

/// The button of a direction, a control as tall as the display it is around.
fn direction<'a>(dir: Direction, p: Look) -> Element<'a, Msg> {
    let (set, c) = (tokens::now(), p.control);
    let radius = set.sheet.card_radius;
    let content = widget::column::with_children(vec![
        said(dir.arrow(), Style::Title2, true, p.fg),
        said(dir.label(), Style::Callout, false, p.fg),
    ]);
    let plate = move |fill: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = fill.map(Background::Color);
        s.border_radius = radius.into();
        s
    };
    let press = widget::button::custom(container(content.spacing(2).align_x(Alignment::Center)).center_x(104.0).center_y(64.0))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| plate(None)),
            disabled: Box::new(move |_| plate(None)),
            hovered: Box::new(move |_, _| plate(Some(c.hover))),
            pressed: Box::new(move |_, _| plate(Some(c.pressed))),
        })
        .on_press(Msg::PickDirection(dir));
    relief(focus::ring(press, radius, &p), button::raised(set, &p, [c.top, c.base]), radius).into()
}

impl Overlay for ArrangeWizard {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_arrange_wizard";
    const LAYER: Layer = Layer::Overlay;
    const SERVICES: &'static [&'static str] = &[];

    fn outputs(&self) -> Vec<String> {
        let Some(s) = &self.session else {
            return Vec::new();
        };
        s.active_indices
            .iter()
            .map(|&gi| s.all_monitors[gi].name.clone())
            .collect()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        self.screen_sizes
            .borrow_mut()
            .insert(screen.name.clone(), (screen.width, screen.height));
        Geometry {
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            margin: (0, 0, 0, 0),
            size: (screen.width.round().max(1.0) as u32, screen.height.round().max(1.0) as u32),
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        if self.session.is_none() {
            return Vec::new();
        }
        let (w, h) = self
            .screen_sizes
            .borrow()
            .get(output)
            .copied()
            .unwrap_or((1920.0, 1080.0));
        vec![Rectangle::new(Point::ORIGIN, Size::new(w.ceil().max(1.0), h.ceil().max(1.0)))]
    }

    fn keyboard(&self, output: &str) -> KeyboardInteractivity {
        match &self.session {
            Some(s) if s.anchor_name() == output => KeyboardInteractivity::Exclusive,
            _ => KeyboardInteractivity::None,
        }
    }

    fn subscription(&self) -> Subscription<Msg> {
        if self.session.is_some() {
            event::listen_with(decode_key)
        } else {
            Subscription::none()
        }
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "arrange" {
            return None;
        }
        match arg.trim() {
            "" | "start" | "toggle" => Some(Msg::Start),
            "cancel" | "close" => Some(Msg::Cancel),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, _cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Start => {
                if self.loading || self.session.is_some() {
                    self.loading = false;
                    self.session = None;
                    self.serial = self.serial.wrapping_add(1);
                    return Task::none();
                }
                self.loading = true;
                self.serial = self.serial.wrapping_add(1);
                let serial = self.serial;
                cosmic::task::future(async move { Msg::Loaded(serial, monitors::read().await) })
            }
            Msg::Loaded(serial, mons) => {
                if serial != self.serial {
                    return Task::none();
                }
                self.loading = false;
                self.session = WizardSession::from_monitors(serial, mons);
                Task::none()
            }
            Msg::PickDirection(dir) => {
                if let Some(s) = self.session.as_mut()
                    && !s.applying
                    && !s.is_review()
                {
                    s.choices.push(dir);
                    s.failed = false;
                }
                Task::none()
            }
            Msg::StepBack => {
                if let Some(s) = self.session.as_mut()
                    && !s.applying
                {
                    s.choices.pop();
                    s.failed = false;
                }
                Task::none()
            }
            Msg::Cancel => {
                self.loading = false;
                self.session = None;
                self.serial = self.serial.wrapping_add(1);
                Task::none()
            }
            Msg::Apply => {
                let Some(s) = self.session.as_mut() else {
                    return Task::none();
                };
                if s.applying || !s.is_review() {
                    return Task::none();
                }
                s.applying = true;
                s.failed = false;
                let serial = s.serial;
                let solved = s.compute_solved_monitors();
                let specs: Vec<Spec> = solved.iter().map(Monitor::to_spec).collect();
                cosmic::task::future(async move {
                    lidswitch::request_override();
                    let res = monitors::apply(specs, true).await;
                    if res.is_ok() {
                        let fps = display_profiles::fingerprints_for_monitors(&solved);
                        let primary = monitor_heuristics::pick_primary_name(&solved).map(str::to_string);
                        let mut store = display_profiles::DisplayProfileStore::load();
                        store.save_profile(&solved, &fps, false, primary);
                        if let Err(e) = store.save() {
                            log::warn!("arrange_wizard: save profile failed: {e}");
                        }
                    }
                    Msg::Applied(serial, res)
                })
            }
            Msg::Applied(serial, res) => {
                if serial != self.serial {
                    return Task::none();
                }
                match res {
                    Ok(()) => {
                        self.session = None;
                    }
                    Err(e) => {
                        log::warn!("arrange_wizard: {e}");
                        if let Some(s) = self.session.as_mut() {
                            s.applying = false;
                            s.failed = true;
                        }
                    }
                }
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let Some(s) = &self.session else {
            return widget::Space::new().into();
        };
        let Some(local_idx) = s.local_of_output(output) else {
            return widget::Space::new().into();
        };

        if kit::nevoa() {
            return nevoa(s, local_idx, shared.look);
        }
        let look = kit::obsidian_popup_look(&shared.look, 1.0);
        let accent = shared.look.accent;
        let scrim = Color::from_rgba(0.02, 0.025, 0.04, 0.72);

        // 1. Anchor monitor hosts the interactive step-by-step control card.
        if local_idx == s.anchor_local {
            let anchor_m = s.monitor_at(s.anchor_local);
            let card_bg = Color::from_rgba(0.05, 0.06, 0.085, 0.94);
            let card_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
            let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, 0.62);

            let card_body: Element<'a, Msg> = if let Some(target_local) = s.current_target_local() {
                let target_m = s.monitor_at(target_local);
                let target_num = s.display_num(target_local);
                let step_label = format!("Step {} of {}", s.choices.len() + 1, s.queue.len());

                let center_tile = container(
                    widget::column::with_children(vec![
                        text("Display 1")
                            .size(13.0)
                            .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
                            .class(cosmic::style::Text::Color(Color::WHITE))
                            .into(),
                        text(anchor_m.name.clone())
                            .size(10.5)
                            .font(Font::MONOSPACE)
                            .class(cosmic::style::Text::Color(look.fg_subtle))
                            .into(),
                    ])
                    .spacing(2)
                    .align_x(Alignment::Center),
                )
                .width(126.0)
                .height(64.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(Color { a: 0.24, ..accent })),
                    border: Border { radius: 14.0.into(), width: 1.5, color: accent },
                    ..Default::default()
                })));

                let compass = widget::column::with_children(vec![
                    dir_button(Direction::Up, accent),
                    widget::row::with_children(vec![
                        dir_button(Direction::Left, accent),
                        center_tile.into(),
                        dir_button(Direction::Right, accent),
                    ])
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into(),
                    dir_button(Direction::Down, accent),
                ])
                .spacing(12)
                .align_x(Alignment::Center);

                let mut footer: Vec<Element<'a, Msg>> = vec![
                    action_button("Cancel (Esc)".into(), accent, false, Some(Msg::Cancel)),
                ];
                if !s.choices.is_empty() {
                    footer.push(action_button("Back".into(), accent, false, Some(Msg::StepBack)));
                }

                widget::column::with_children(vec![
                    text(step_label)
                        .size(11.5)
                        .font(Font { weight: Weight::Semibold, ..cosmic::font::default() })
                        .class(cosmic::style::Text::Color(accent))
                        .into(),
                    text(format!("Where is Display {target_num} located?"))
                        .size(20.0)
                        .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
                        .class(cosmic::style::Text::Color(Color::WHITE))
                        .into(),
                    text(format!(
                        "Look for the glowing #{target_num} beacon ({} · {}) relative to this screen.",
                        target_m.label, target_m.name
                    ))
                    .size(13.0)
                    .class(cosmic::style::Text::Color(look.fg_subtle))
                    .into(),
                    widget::Space::new().height(8).into(),
                    compass.into(),
                    widget::Space::new().height(6).into(),
                    text("Click a direction or press Left / Right / Up / Down")
                        .size(11.5)
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                    widget::row::with_children(footer).spacing(10).align_y(Alignment::Center).into(),
                ])
                .spacing(8)
                .align_x(Alignment::Center)
                .into()
            } else {
                // Review & Apply step.
                let solved = s.compute_solved_monitors();
                let mut rows: Vec<Element<'a, Msg>> = Vec::new();
                for &gi in &s.active_indices {
                    let m = &solved[gi];
                    let (lw, lh) = m.logical_size();
                    rows.push(
                        widget::row::with_children(vec![
                            text(format!("{} ({})", m.label, m.name))
                                .size(13.0)
                                .font(Font { weight: Weight::Medium, ..cosmic::font::default() })
                                .class(cosmic::style::Text::Color(Color::WHITE))
                                .width(Length::Fill)
                                .into(),
                            text(format!("{}, {} · {lw}×{lh}", m.x, m.y))
                                .size(12.0)
                                .font(Font::MONOSPACE)
                                .class(cosmic::style::Text::Color(look.fg_subtle))
                                .into(),
                        ])
                        .spacing(16)
                        .align_y(Alignment::Center)
                        .into(),
                    );
                }
                let summary_box = container(widget::column::with_children(rows).spacing(6))
                    .width(Length::Fill)
                    .padding([12, 16])
                    .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.06))),
                        border: Border { radius: 12.0.into(), width: 1.0, color: Color::from_rgba(1.0, 1.0, 1.0, 0.10) },
                        ..Default::default()
                    })));

                let mut col: Vec<Element<'a, Msg>> = vec![
                    text("Ready to Apply")
                        .size(11.5)
                        .font(Font { weight: Weight::Semibold, ..cosmic::font::default() })
                        .class(cosmic::style::Text::Color(accent))
                        .into(),
                    text("Zero-Gap Display Arrangement")
                        .size(20.0)
                        .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
                        .class(cosmic::style::Text::Color(Color::WHITE))
                        .into(),
                    text("Aligned with zero gaps, zero overlaps, and saved to your EDID profile.")
                        .size(13.0)
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                    summary_box.into(),
                ];
                if s.failed {
                    col.push(
                        text(NOT_APPLIED)
                            .size(12.0)
                            .class(cosmic::style::Text::Color(look.danger))
                            .into(),
                    );
                }
                col.push(
                    widget::row::with_children(vec![
                        action_button("Cancel".into(), accent, false, (!s.applying).then_some(Msg::Cancel)),
                        action_button("Back".into(), accent, false, (!s.applying).then_some(Msg::StepBack)),
                        action_button(
                            if s.applying { "Applying…".into() } else { "Apply & Save (Enter)".into() },
                            accent,
                            true,
                            (!s.applying).then_some(Msg::Apply),
                        ),
                    ])
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into(),
                );
                widget::column::with_children(col)
                    .spacing(10)
                    .align_x(Alignment::Center)
                    .into()
            };

            let card = container(card_body)
                .width(480.0)
                .padding(Padding::from([26, 28]))
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: 24.0.into(), width: 1.0, color: card_edge },
                    shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 18.0), blur_radius: 48.0 },
                    ..Default::default()
                })));

            return container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(scrim)),
                    ..Default::default()
                })))
                .into();
        }

        // 2. Secondary monitors show either the glowing active beacon or a calm placed/waiting badge.
        let m = s.monitor_at(local_idx);
        let num = s.display_num(local_idx);
        let is_active_target = s.current_target_local() == Some(local_idx);
        let subtitle = s.beacon_says(local_idx);

        let ring_bg = if is_active_target {
            Color { a: 0.34, ..accent }
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        };
        let ring_edge = if is_active_target {
            accent
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.20)
        };
        let beacon = container(
            widget::column::with_children(vec![
                container(
                    text(num.to_string())
                        .size(84.0)
                        .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
                        .class(cosmic::style::Text::Color(Color::WHITE)),
                )
                .width(136.0)
                .height(136.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(ring_bg)),
                    border: Border { radius: 34.0.into(), width: if is_active_target { 3.0 } else { 1.0 }, color: ring_edge },
                    ..Default::default()
                })))
                .into(),
                text(format!("{} · {}", m.label, m.name))
                    .size(18.0)
                    .font(Font { weight: Weight::Semibold, ..cosmic::font::default() })
                    .class(cosmic::style::Text::Color(Color::WHITE))
                    .into(),
                text(subtitle)
                    .size(14.0)
                    .class(cosmic::style::Text::Color(if is_active_target { accent } else { look.fg_subtle }))
                    .into(),
            ])
            .spacing(12)
            .align_x(Alignment::Center),
        )
        .padding(32)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.04, 0.05, 0.075, 0.90))),
            border: Border {
                radius: 26.0.into(),
                width: if is_active_target { 2.5 } else { 1.0 },
                color: if is_active_target { accent } else { Color::from_rgba(1.0, 1.0, 1.0, 0.14) },
            },
            ..Default::default()
        })));

        container(beacon)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(scrim)),
                border: Border {
                    width: if is_active_target { 6.0 } else { 0.0 },
                    color: if is_active_target { accent } else { Color::TRANSPARENT },
                    ..Default::default()
                },
                ..Default::default()
            })))
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_mon(name: &str, w: u32, h: u32, scale: f64) -> Monitor {
        Monitor {
            name: name.into(),
            description: name.into(),
            label: name.into(),
            scale,
            width: w,
            height: h,
            refresh: 60.0,
            mode: format!("{w}x{h}@60.00Hz"),
            modes: vec![format!("{w}x{h}@60.00Hz")],
            ..Default::default()
        }
    }

    #[test]
    fn a_placed_display_says_where_it_is() {
        let said = [Direction::Left, Direction::Right, Direction::Up, Direction::Down].map(|d| d.beside(1));
        assert_eq!(said, ["Left of Display 1", "Right of Display 1", "Above Display 1", "Below Display 1"]);
    }

    #[test]
    fn a_beacon_says_whether_it_is_the_one_placed_or_waiting() {
        let mons = vec![mk_mon("HDMI-A-1", 3840, 2160, 1.5), mk_mon("DP-1", 2560, 1440, 1.0), mk_mon("DP-2", 2560, 1440, 1.0)];
        let mut s = WizardSession::from_monitors(1, mons).expect("3 monitors");
        let (first, second) = (s.queue[0], s.queue[1]);
        assert_eq!(s.beacon_says(first), "THIS DISPLAY — pick its position on Display 1");
        assert_eq!(s.beacon_says(second), "Waiting for next step…");
        s.choices.push(Direction::Down);
        assert_eq!(s.beacon_says(first), "Placed ↓ Below Display 1");
        assert_eq!(s.beacon_says(second), "THIS DISPLAY — pick its position on Display 1");
    }

    #[test]
    fn wizard_computes_zero_gap_zero_overlap_for_two_and_three_monitors() {
        let mons = vec![
            mk_mon("eDP-1", 1920, 1200, 1.25),   // 1536x960
            mk_mon("HDMI-A-1", 3840, 2160, 1.6), // 2400x1350 (primary anchor)
            mk_mon("DP-1", 2560, 1440, 1.5),     // 1707x960
        ];
        let mut s = WizardSession::from_monitors(1, mons).expect("3 monitors");
        assert_eq!(s.anchor_name(), "HDMI-A-1");
        // Place both secondaries (e.g. Right and Down).
        s.choices.push(Direction::Right);
        s.choices.push(Direction::Down);
        assert!(s.is_review());

        let solved = s.compute_solved_monitors();
        let boxes: Vec<MonitorBox> = solved
            .iter()
            .map(|m| {
                let (w, h) = m.logical_size();
                MonitorBox::new(m.x, m.y, w, h)
            })
            .collect();
        monitor_solver::verify_invariants(&boxes).unwrap();
    }
}
