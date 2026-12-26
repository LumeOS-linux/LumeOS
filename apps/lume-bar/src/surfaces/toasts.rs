//! Notification toasts (NotificationPopups.qml): ONE card per app, at most
//! three, in the top-right corner of the monitor that had focus when the app
//! notified. A newcomer from an app on screen joins its card (count, a card
//! peeking under it) and restarts its life; the count expands the group in
//! place (up to three cards); a click plays the exit first and then opens
//! the app (opening closes a non-resident notification, which would yank the
//! card away mid-animation). Hovering or expanding holds the group on EVERY
//! monitor (the service's holds), otherwise the first screen's timer closed
//! it everywhere.
//!
//! The groups themselves are the service's (`State::popups`); this overlay
//! keeps only their motion, life timers and what is hovered or expanded. One
//! `reveal` drives opacity, the 4 px drop and the box height together, so
//! they never drift apart; the box heights come from the model (fixed 64 px
//! cards), never from measuring.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::platform_specific::shell::commands::layer_surface::Anchor;
use cosmic::iced::platform_specific::shell::commands::motion;
use cosmic::iced::{Alignment, Border, Length, Padding, Point, Rectangle, Size, Subscription, Vector};
use cosmic::widget::{self, container, mouse_area};
use lume_shell_core::notifications::{self, Command, Id, Notification, State};
use lume_ui::anim::{self, ease};
use lume_ui::text::{self as ui_text, Style as TextStyle};

use super::notifications::nevoa;
use super::notifications::pill::{self, CLOSE_OVERHANG, Msgs, Opts, PILL_H, Tokens};
use super::{Geometry, Overlay, OverlayCx, Screen, Shared};

const DEFAULT_WIDTH: f32 = pill::CARD_W + CLOSE_OVERHANG;
const SIDE: f32 = 10.0;
/// Between two groups; inside each box, so it collapses with the toast.
const GAP: f32 = 4.0;
/// The older cards an expanded group shows under its front one.
const OLDER_SHOWN: usize = 2;

/// Whether an expanded group of `count`, `kept` of them here, shows them all.
fn all_in_sight(count: usize, kept: usize) -> bool {
    count <= kept.min(1 + OLDER_SHOWN)
}

/// Between the cards of an expanded group.
const OLDER_GAP: f32 = 4.0;
const DEFAULT_LIFE: Duration = Duration::from_millis(5000);
/// Dedicated macOS toast motion timings (smooth horizontal slide from right edge).
const TOAST_IN_MS: u64 = 290;
const TOAST_OUT_MS: u64 = 200;
const TOAST_EXPAND_MS: u64 = 240;
const TOAST_SLIDE_X: f32 = 48.0;

/// Room at the cards' left for their shadow.
fn bleed() -> f32 {
    super::bleed().0
}

#[derive(Debug, Clone)]
pub enum Msg {
    State(Box<State>),
    Tick,
    /// The pointer entered or left a group on a monitor.
    Hover { key: String, output: String, on: bool },
    Activate { key: String, id: Id },
    /// The front card's X: the whole group leaves the toasts (it stays in
    /// the history).
    Dismiss(String),
    /// An expanded group's card X: that one leaves its group only.
    DropMember { key: String, id: Id },
    ToggleExpand { key: String, output: String },
    /// Expand or collapse the stacked deck when multiple notification groups are visible.
    ToggleDeck,
    /// A colour picker card's hex or chip: copy that format.
    CopyColor { key: String, id: Id, fmt: &'static str, text: String },
    /// A screenshot card's button.
    ShotAction { key: String, id: Id, action: &'static str },
    /// A freedesktop action button (`Show`, `Keep...`, `Turn Off`, …).
    InvokeAction { key: String, id: Id, action: String },
    Nothing,
}

/// One group's motion and life.
#[derive(Debug, Clone)]
struct Toast {
    born: Instant,
    exit_at: Option<Instant>,
    /// Opened from the latch, once the exit has played.
    pending_activate: Option<Id>,
    /// A trashed screenshot alone in its group: dismissed once the exit played.
    pending_dismiss: Option<Id>,
    /// The colour format a click just copied on this group's card.
    color_copied: Option<(Id, &'static str)>,
    expanded: bool,
    expand_from: f32,
    expand_at: Instant,
    /// When it became a group (the peek eases in).
    peek_at: Option<Instant>,
    touched: i64,
    /// None while held (or leaving), and with no `life` to run out.
    deadline: Option<Instant>,
    /// None = until somebody closes it.
    life: Option<Duration>,
    /// Outputs where the pointer is on it.
    hovered: HashSet<String>,
    /// The output it was expanded on (expanded = being read there).
    expanded_on: String,
    /// The hold this overlay told the service, per output.
    held_sent: HashSet<String>,
}

#[derive(Default)]
pub struct Toasts {
    toasts: HashMap<String, Toast>,
    monitors: Vec<String>,
    focused: String,
    animations: bool,
    /// False (default) = actionable notifications route to `island_toasts`;
    /// true = show all notifications in top-right `toasts`.
    show_all: bool,
    /// False (default) = multiple active toast groups collapse into a macOS stacked deck.
    deck_expanded: bool,
    /// Configured notification card width (`settings.json` `notification_width`).
    card_w: f32,
    /// Whether the bar is on an output, learnt from `geometry` (the top
    /// margin there is under the bar).
    bar_on: RefCell<BTreeMap<String, bool>>,
    /// The service's latest groups, in order.
    state: State,
}

impl Overlay for Toasts {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_notification_popup";
    const PIECE: Option<&'static str> = Some("notifications");
    const SERVICES: &'static [&'static str] = &[];
    /// Same corner as the centre and the CC, which list them anyway.
    const HIDE_UNDER: &'static [&'static str] = &["notifications", "cc"];

    /// Map only on monitors that currently have visible toasts so idle sessions
    /// keep zero 85%-height swapchains allocated across monitors.
    fn outputs(&self) -> Vec<String> {
        self.monitors
            .iter()
            .filter(|m| !self.keys_on(m).is_empty())
            .cloned()
            .collect()
    }

    /// Card-sized and FIXED: the stack's height animates, and a layer
    /// resized every frame stutters and blinks.
    fn geometry(&self, screen: &Screen) -> Geometry {
        self.bar_on.borrow_mut().insert(screen.name.clone(), screen.bar);
        let top_margin = if screen.bar { crate::BAR_H as i32 } else { 0 };
        let width = self.toast_width();
        Geometry {
            anchor: Anchor::TOP | Anchor::RIGHT,
            margin: (top_margin, 0, 0, 0),
            size: ((width + SIDE + bleed()) as u32, (screen.height * 0.85).round().max(PILL_H) as u32),
        }
    }

    fn input(&self, output: &str) -> Vec<Rectangle> {
        let now = Instant::now();
        let width = self.toast_width();
        let keys = self.keys_on(output);
        let mut y = self.top(output);
        let mut out = Vec::new();
        if keys.len() > 1 && !self.deck_expanded {
            if let Some(key) = keys.first()
                && let Some((t, latest)) = self.toast_of(key)
            {
                let reveal = self.reveal(t, now);
                let total = self.total_count(&keys);
                let body = pill::card_height(latest) + pill::deck_peek_height(total);
                if reveal > 0.01 {
                    out.push(Rectangle::new(Point::new(bleed(), y), Size::new(width, body * reveal)));
                }
            }
            return out;
        }
        if keys.len() > 1 && self.deck_expanded {
            // "Show less" pill header above expanded stack.
            out.push(Rectangle::new(Point::new(bleed(), y), Size::new(width, 26.0)));
            y += 26.0 + 6.0;
        }
        for key in keys {
            let Some((t, _)) = self.toast_of(&key) else { continue };
            let reveal = self.reveal(t, now);
            let body = self.body_h(&key, t, now);
            if reveal > 0.01 {
                out.push(Rectangle::new(Point::new(bleed(), y), Size::new(width, body * reveal)));
            }
            y += (body + 2.0 + GAP) * reveal;
        }
        out
    }

    fn blur_region(&self, output: &str, _geometry: Geometry) -> Option<Vec<Rectangle>> {
        if motion::is_supported() {
            return Some(self.glass_bounds(output, Instant::now()));
        }
        let now = Instant::now();
        let keys = self.keys_on(output);
        let mut y = self.top(output);
        let mut out = Vec::new();
        let card_x = bleed() + CLOSE_OVERHANG;
        let card_w = self.card_w;
        if keys.len() > 1 && !self.deck_expanded {
            if let Some(key) = keys.first()
                && let Some((t, latest)) = self.toast_of(key)
            {
                let reveal = self.reveal(t, now);
                if reveal > 0.15 {
                    let inner_h = pill::card_inner_height(latest) * reveal;
                    let rect = Rectangle::new(Point::new(card_x, y + CLOSE_OVERHANG), Size::new(card_w, inner_h));
                    out.extend(super::overlay::rounded_blur_rects(rect, pill::corner()));
                }
            }
            return Some(out);
        }
        if keys.len() > 1 && self.deck_expanded {
            y += 26.0 + 6.0;
        }
        for key in keys {
            let Some((t, _)) = self.toast_of(&key) else { continue };
            let reveal = self.reveal(t, now);
            let body = self.body_h(&key, t, now);
            if reveal > 0.15 {
                let inner_h = (body - CLOSE_OVERHANG).max(0.0) * reveal;
                let rect = Rectangle::new(Point::new(card_x, y + CLOSE_OVERHANG), Size::new(card_w, inner_h));
                out.extend(super::overlay::rounded_blur_rects(rect, pill::corner()));
            }
            y += (body + 2.0 + GAP) * reveal;
        }
        Some(out)
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if changed == "settings" {
            self.show_all = !cx.shared.config.island_actionable_toasts;
            self.card_w = cx.shared.config.notification_width;
            self.sync(Instant::now());
        }
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx) -> Task<Msg> {
        let now = Instant::now();
        self.animations = cx.shared.animations;
        self.show_all = !cx.shared.config.island_actionable_toasts;
        self.card_w = cx.shared.config.notification_width;
        match msg {
            Msg::State(state) => {
                self.monitors = cx.shared.sv.hypr.monitors.iter().map(|m| m.name.clone()).collect();
                self.focused = cx.shared.sv.hypr.monitors.iter().find(|m| m.focused).map(|m| m.name.clone()).unwrap_or_default();
                self.state = *state;
                self.sync(now);
            }
            Msg::Tick => {}
            Msg::Hover { key, output, on } => {
                if let Some(t) = self.toasts.get_mut(&key) {
                    if on {
                        t.hovered.insert(output);
                    } else {
                        t.hovered.remove(&output);
                    }
                }
                self.send_holds(&key);
            }
            Msg::Activate { key, id } => {
                if self.leave(&key, id, now) {
                    notifications::send(Command::Activate(id));
                } else if let Some(t) = self.toasts.get_mut(&key) {
                    t.pending_activate = Some(id);
                }
            }
            Msg::Dismiss(key) => {
                if let Some(id) = self.toast_of(&key).map(|(_, n)| n.id) {
                    self.leave(&key, id, now);
                }
            }
            Msg::DropMember { key, id } => notifications::send(Command::DropPopupMember(key, id)),
            Msg::ToggleExpand { key, output } => {
                let value = self.toasts.get(&key).map(|t| self.expand_t(t, now));
                if let Some(t) = self.toasts.get_mut(&key) {
                    t.expand_from = value.unwrap_or(0.0);
                    t.expanded = !t.expanded;
                    t.expand_at = now;
                    t.expanded_on = output;
                }
                self.send_holds(&key);
            }
            Msg::ToggleDeck => {
                self.deck_expanded = !self.deck_expanded;
            }
            Msg::CopyColor { key, id, fmt, text } => {
                pill::copy_text(&text);
                if let Some(t) = self.toasts.get_mut(&key) {
                    t.color_copied = Some((id, fmt));
                }
            }
            Msg::ShotAction { key, id, action } => self.shot_action(&key, id, action, now),
            Msg::InvokeAction { key, id, action } => {
                notifications::send(Command::InvokeAction(id, action));
                self.leave(&key, id, now);
            }
            Msg::Nothing => {}
        }
        self.reap(now);
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let now = Instant::now();
        let look = &shared.look;
        let t = Tokens::new(look);
        let width = shared.config.notification_width + CLOSE_OVERHANG;
        let keys = self.keys_on(output);
        let mut col: Vec<Element<'a, Msg>> = Vec::new();

        // macOS Sequoia/Tahoe stacked deck when multiple notification groups are active.
        if keys.len() > 1 && !self.deck_expanded {
            // Only the front card moves here, so only it asks for frames.
            let mut busy = false;
            if let Some(key) = keys.first()
                && let Some((toast, latest)) = self.toast_of(key)
            {
                busy = self.revealing(toast, now);
                let reveal = self.reveal(toast, now);
                let total = self.total_count(&keys);
                let front = pill::pill(
                    latest,
                    look,
                    &t,
                    Opts {
                        card_w: self.card_w,
                        loose: true,
                        count: total,
                        expanded: false,
                        can_expand: false,
                        bg: t.toast_bg,
                        hovered: !toast.hovered.is_empty(),
                        hover_veil: false,
                        color_copied: copied(toast, latest.id),
                        stack_hint: None,
                    },
                    Msgs {
                        activate: Msg::ToggleDeck,
                        dismiss: Msg::Dismiss(key.clone()),
                        slot: Some(Msg::ToggleDeck),
                        enter: Msg::Nothing,
                        exit: Msg::Nothing,
                        invoke: Some(invoke_msg(key, latest.id)),
                        copy: Some(copy_msg(key, latest.id)),
                        shot: Some(shot_msg(key, latest.id)),
                    },
                );
                let deck = pill::with_deck(front, pill::card_inner_height(latest), &t, look, total, 1.0);
                let body = pill::card_height(latest) + pill::deck_peek_height(total);
                let group = mouse_area(container(deck).height(body))
                    .on_enter(Msg::Hover { key: key.clone(), output: output.to_string(), on: true })
                    .on_exit(Msg::Hover { key: key.clone(), output: output.to_string(), on: false });
                let group = widget::motion(group)
                    .opacity(reveal.powf(0.85))
                    .offset(Vector::new((1.0 - reveal) * TOAST_SLIDE_X, 0.0));
                col.push(
                    container(group)
                        .padding(Padding { top: 1.0, ..Padding::ZERO })
                        .height((body + 2.0 + GAP) * reveal)
                        .clip(reveal < 0.999)
                        .into(),
                );
            }
            let body = container(widget::column::with_children(col).width(width))
                .padding(Padding { top: self.top(output), right: SIDE, left: bleed(), bottom: 0.0 })
                .width(Length::Fill)
                .align_x(Alignment::End);
            return lume_ui::pace::paced(body, busy, |_| Msg::Tick);
        }

        if keys.len() > 1 && self.deck_expanded {
            let pill_bg = look.card.bg;
            let pill_edge = look.card.edge;
            let collapse_btn = mouse_area(
                container(
                    ui_text::emphasized("Show less", TextStyle::Footnote)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .padding([4, 10])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(pill_bg.into()),
                    border: Border { radius: 11.0.into(), width: 1.0, color: pill_edge },
                    ..Default::default()
                }))),
            )
            .interaction(cosmic::iced::mouse::Interaction::Pointer)
            .on_press(Msg::ToggleDeck);
            let collapse_btn: Element<'a, Msg> = if super::kit::nevoa() {
                nevoa::capsule(look, "chevron_up", 11.0, Some("Show less"), false, Msg::ToggleDeck)
            } else {
                collapse_btn.into()
            };
            col.push(
                container(collapse_btn)
                    .width(Length::Fill)
                    .height(26)
                    .align_x(Alignment::End)
                    .align_y(Alignment::Center)
                    .into(),
            );
            col.push(widget::Space::new().height(6).into());
        }

        let expand_dur = Duration::from_millis(TOAST_EXPAND_MS + 20);
        let mut busy = false;
        // One under another, they cast what the centre's do.
        let alone = keys.len() == 1;
        for key in keys {
            let Some((toast, latest)) = self.toast_of(&key) else { continue };
            let Some(popup) = self.state.popups.iter().find(|p| p.key == key) else { continue };
            if self.revealing(toast, now)
                || self.animations
                    && (now.duration_since(toast.expand_at) < expand_dur
                        || toast.peek_at.is_some_and(|p| now.duration_since(p) < Duration::from_millis(200)))
            {
                busy = true;
            }
            let reveal = self.reveal(toast, now);
            let expand = self.expand_t(toast, now);
            let peek_f = self.peek_t(toast, now) * (1.0 - expand);
            let count = (popup.count as usize).max(popup.members.len());

            let front = pill::pill(
                latest,
                look,
                &t,
                Opts {
                    card_w: self.card_w,
                    // Open, its cards stand one under another too.
                    loose: alone && !toast.expanded,
                    count,
                    expanded: false,
                    can_expand: false,
                    bg: t.toast_bg,
                    hovered: !toast.hovered.is_empty(),
                    hover_veil: false,
                    color_copied: copied(toast, latest.id),
                    // No count of the others once it opens with all of them in
                    // sight. Today's look keeps it.
                    stack_hint: (super::kit::nevoa() && all_in_sight(count, popup.members.len())).then_some((count, 1.0 - expand)),
                },
                Msgs {
                    activate: Msg::Activate { key: key.clone(), id: latest.id },
                    dismiss: Msg::Dismiss(key.clone()),
                    slot: (count > 1).then(|| Msg::ToggleExpand { key: key.clone(), output: output.to_string() }),
                    enter: Msg::Nothing,
                    exit: Msg::Nothing,
                    invoke: Some(invoke_msg(&key, latest.id)),
                    copy: Some(copy_msg(&key, latest.id)),
                    shot: Some(shot_msg(&key, latest.id)),
                },
            );
            let mut stack: Vec<Element<'a, Msg>> =
                vec![pill::with_deck(front, pill::card_inner_height(latest), &t, look, count, peek_f)];
            if expand > 0.0 {
                for older in popup.members.iter().skip(1).take(OLDER_SHOWN) {
                    let card = pill::pill(
                        older,
                        look,
                        &t,
                        Opts {
                            card_w: self.card_w,
                            loose: false,
                            count: 1,
                            expanded: false,
                            can_expand: false,
                            bg: t.toast_bg,
                            hovered: !toast.hovered.is_empty(),
                            hover_veil: false,
                            color_copied: copied(toast, older.id),
                            stack_hint: None,
                        },
                        Msgs {
                            activate: Msg::Activate { key: key.clone(), id: older.id },
                            dismiss: Msg::DropMember { key: key.clone(), id: older.id },
                            slot: None,
                            enter: Msg::Nothing,
                            exit: Msg::Nothing,
                            invoke: Some(invoke_msg(&key, older.id)),
                            copy: Some(copy_msg(&key, older.id)),
                            shot: Some(shot_msg(&key, older.id)),
                        },
                    );
                    stack.push(widget::Space::new().height(OLDER_GAP * expand).into());
                    stack.push(
                        container(widget::motion(card).opacity(expand))
                            .height(pill::card_height(older) * expand)
                            .clip(true)
                            .into(),
                    );
                }
            }
            let body = self.body_h(&key, toast, now);
            let group = widget::column::with_children(stack).width(Length::Fill);
            // Unclipped: the cards' shadows spill into the gap (each older
            // card clips its own slide).
            let group = mouse_area(container(group).height(body))
                .on_enter(Msg::Hover { key: key.clone(), output: output.to_string(), on: true })
                .on_exit(Msg::Hover { key: key.clone(), output: output.to_string(), on: false });
            let group = widget::motion(group)
                .opacity(reveal.powf(0.85))
                .offset(Vector::new((1.0 - reveal) * TOAST_SLIDE_X, 0.0));
            col.push(
                container(group)
                    .padding(Padding { top: 1.0, ..Padding::ZERO })
                    .height((body + 2.0 + GAP) * reveal)
                    // Clipped only while it grows or shrinks; at rest the
                    // shadow is whole.
                    .clip(reveal < 0.999)
                    .into(),
            );
        }
        let body = container(widget::column::with_children(col).width(width))
            .padding(Padding { top: self.top(output), right: SIDE, left: bleed(), bottom: 0.0 })
            .width(Length::Fill)
            .align_x(Alignment::End);
        lume_ui::pace::paced(body, busy, |_| Msg::Tick)
    }

    fn subscription(&self) -> Subscription<Msg> {
        let state = Subscription::run(state_stream);
        // Per-window `lume_ui::pace::paced` draws the motion; this only ends lives and exits.
        let tick = wake_at(self.next_due()).map(|()| Msg::Tick);
        // A screenshot card's thumbnail decodes off the UI thread: redraw when it lands.
        let thumbs = if self.toasts.is_empty() {
            Subscription::none()
        } else {
            Subscription::run(pill::shot_thumbs::ready_stream).map(|()| Msg::Nothing)
        };
        let turns = if self.toasts.is_empty() || !super::kit::nevoa() {
            Subscription::none()
        } else {
            Subscription::run(pill::turns).map(|()| Msg::Nothing)
        };
        Subscription::batch([state, tick, thumbs, turns])
    }
}

/// When a toast's exit is over, counted from its start.
const EXIT_DONE: Duration = Duration::from_millis(TOAST_OUT_MS + 20);

/// One wake at `at`, none without it: a card standing still needs no clock.
/// Should what was due not be done by then, again every quarter of a second.
pub(super) fn wake_at(at: Option<Instant>) -> Subscription<()> {
    let Some(at) = at else { return Subscription::none() };
    Subscription::run_with(at, |at| {
        let at = *at;
        cosmic::iced::stream::channel(1, async move |mut out: cosmic::iced::futures::channel::mpsc::Sender<()>| {
            use cosmic::iced::futures::SinkExt;
            tokio::time::sleep_until(at.into()).await;
            while out.send(()).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
    })
}

impl Toasts {
    /// The next moment `reap` has something to do: a life that runs out or an
    /// exit that ends. None while every card is held, or there is none.
    fn next_due(&self) -> Option<Instant> {
        self.toasts.values().filter_map(|t| t.exit_at.map(|at| at + EXIT_DONE).or(t.deadline)).min()
    }

    fn toast_width(&self) -> f32 {
        if self.card_w > 0.0 {
            self.card_w + CLOSE_OVERHANG
        } else {
            DEFAULT_WIDTH
        }
    }

    /// The groups shown on `output`, newest app first. A monitor that is gone
    /// falls to the focused one (a group with no screen would never expire).
    /// An output that is no monitor shows them all (the preview window).
    fn keys_on(&self, output: &str) -> Vec<String> {
        // Not a monitor (`lume-bar --preview` draws on "preview"): all of them.
        let anywhere = !self.monitors.iter().any(|m| m == output);
        self.state
            .popups
            .iter()
            .filter(|p| {
                let screen = if self.monitors.contains(&p.screen) { p.screen.as_str() } else { self.focused.as_str() };
                (anywhere || screen == output) && self.toasts.contains_key(&p.key)
            })
            .map(|p| p.key.clone())
            .collect()
    }

    fn total_count(&self, keys: &[String]) -> usize {
        keys.iter()
            .filter_map(|k| self.state.popups.iter().find(|p| &p.key == k))
            .map(|p| (p.count as usize).max(p.members.len()).max(1))
            .sum()
    }

    fn toast_of(&self, key: &str) -> Option<(&Toast, &Notification)> {
        let t = self.toasts.get(key)?;
        let p = self.state.popups.iter().find(|p| p.key == key)?;
        Some((t, p.members.first()?.as_ref()))
    }

    /// Where lume-comp has to look for something to put glass behind. It finds
    /// the shape by itself, so this only keeps it from the empty rest of the
    /// layer: down to the last card, in steps, so that it rarely changes.
    fn glass_bounds(&self, output: &str, now: Instant) -> Vec<Rectangle> {
        const STEP: f32 = 64.0;
        let keys = self.keys_on(output);
        if keys.is_empty() {
            return Vec::new();
        }
        let cards: f32 = if keys.len() > 1 && !self.deck_expanded {
            let latest = keys.first().and_then(|key| self.toast_of(key));
            latest.map_or(0.0, |(_, latest)| pill::card_height(latest)) + pill::deck_peek_height(self.total_count(&keys))
        } else {
            let header = if keys.len() > 1 { 26.0 + 6.0 } else { 0.0 };
            let body = |key: &String| self.toast_of(key).map_or(0.0, |(t, _)| self.body_h(key, t, now) + 2.0 + GAP);
            header + keys.iter().map(body).sum::<f32>()
        };
        let bottom = ((self.top(output) + cards) / STEP).ceil() * STEP;
        vec![Rectangle::new(Point::ORIGIN, Size::new(self.toast_width() + SIDE + bleed(), bottom))]
    }

    fn top(&self, _output: &str) -> f32 {
        SIDE
    }

    /// Whether [`Self::reveal`] has more frames to draw.
    fn revealing(&self, t: &Toast, now: Instant) -> bool {
        let entering = now.saturating_duration_since(t.born) < Duration::from_millis(TOAST_IN_MS + 20);
        self.animations && (entering || t.exit_at.is_some())
    }

    fn reveal(&self, t: &Toast, now: Instant) -> f32 {
        if let Some(at) = t.exit_at {
            let ms = if self.animations { TOAST_OUT_MS as f32 } else { 1.0 };
            let p = now.saturating_duration_since(at).as_secs_f32() * 1000.0 / ms;
            let u = p.clamp(0.0, 1.0);
            return 1.0 - u * u * u;
        }
        let ms = if self.animations { TOAST_IN_MS as f32 } else { 1.0 };
        let p = now.saturating_duration_since(t.born).as_secs_f32() * 1000.0 / ms;
        ease::out_cubic(p.clamp(0.0, 1.0))
    }

    fn expand_t(&self, t: &Toast, now: Instant) -> f32 {
        let target = if t.expanded { 1.0 } else { 0.0 };
        if !self.animations {
            return target;
        }
        let p = (now.saturating_duration_since(t.expand_at).as_secs_f32() * 1000.0 / TOAST_EXPAND_MS as f32).clamp(0.0, 1.0);
        t.expand_from + (target - t.expand_from) * ease::out_cubic(p)
    }

    fn peek_t(&self, t: &Toast, now: Instant) -> f32 {
        let Some(at) = t.peek_at else { return 0.0 };
        if !self.animations {
            return 1.0;
        }
        let p = (now.duration_since(at).as_secs_f32() * 1000.0 / anim::QUICK as f32).clamp(0.0, 1.0);
        ease::out_cubic(p)
    }

    /// The group's height without its gap: the front card, the older ones
    /// sliding out while expanded, the stacked deck blades.
    fn body_h(&self, key: &str, t: &Toast, now: Instant) -> f32 {
        let popup = self.state.popups.iter().find(|p| p.key == key);
        let count = popup.map_or(1, |p| (p.count as usize).max(p.members.len()));
        let front_h = popup
            .and_then(|p| p.members.first())
            .map_or(pill::band_h() + CLOSE_OVERHANG, |n| pill::card_height(n));
        let older_h: f32 = popup.map_or(0.0, |p| {
            p.members
                .iter()
                .skip(1)
                .take(OLDER_SHOWN)
                .map(|n| pill::card_height(n) + OLDER_GAP)
                .sum()
        });
        let expand = self.expand_t(t, now);
        front_h + older_h * expand + pill::deck_peek_height(count) * self.peek_t(t, now) * (1.0 - expand)
    }

    /// Brings the toasts in line with the service's groups (skipping actionable
    /// notifications when `island_actionable_toasts` is enabled).
    fn sync(&mut self, now: Instant) {
        let show_all = self.show_all;
        let regular = |p: &&notifications::Popup| show_all || !p.members.first().is_some_and(|n| n.is_island_actionable());
        let keys: HashSet<&str> = self.state.popups.iter().filter(regular).map(|p| p.key.as_str()).collect();
        // Gone from the service (closed by the app, cleared) or promoted to the
        // Dynamic Island banner: release any holds still sent for them before
        // dropping, or the next toast of that app stays pinned forever.
        for (key, screen) in drop_unlisted(&mut self.toasts, &keys) {
            notifications::send(Command::HoldPopup { key, screen, held: false });
        }
        if self.toasts.len() <= 1 {
            self.deck_expanded = false;
        }
        for p in self.state.popups.iter().filter(regular) {
            let life = p.life(DEFAULT_LIFE);
            let count = (p.count as usize).max(p.members.len());
            let held = self.state.is_held(&p.key);
            let t = self.toasts.entry(p.key.clone()).or_insert_with(|| Toast {
                born: now,
                exit_at: None,
                pending_activate: None,
                pending_dismiss: None,
                color_copied: None,
                expanded: false,
                expand_from: 0.0,
                expand_at: now - Duration::from_secs(1),
                peek_at: None,
                touched: p.touched,
                deadline: life.map(|life| now + life),
                life,
                hovered: HashSet::new(),
                expanded_on: String::new(),
                held_sent: HashSet::new(),
            });
            let other_life = std::mem::replace(&mut t.life, life) != life;
            let touched = t.touched != p.touched;
            if touched {
                t.touched = p.touched;
                // Activity during the exit: cancel it instead of taking the
                // newcomer down with the group.
                let clicked = t.pending_activate.or(t.pending_dismiss);
                if t.exit_at.is_some() && clicked.is_none_or(|id| p.asks_besides(id)) {
                    // A question came in while a clicked one was going: the
                    // click is done with, the question stays.
                    if let Some(id) = clicked {
                        notifications::send(Command::DropPopupMember(p.key.clone(), id));
                    }
                    if let Some(id) = t.pending_activate.take() {
                        notifications::send(Command::Activate(id));
                    }
                    if let Some(id) = t.pending_dismiss.take() {
                        notifications::send(Command::Dismiss(id));
                    }
                    t.exit_at = None;
                    t.born = now;
                }
            }
            // Restarts only a RUNNING timer: a group being read must not
            // expire under the pointer.
            if (touched || other_life) && t.deadline.is_some() {
                t.deadline = life.map(|life| now + life);
            }
            if count > 1 {
                t.peek_at.get_or_insert(now);
            } else {
                t.peek_at = None;
                t.expanded = false;
            }
            // Held on any screen = paused everywhere; let go = a full life again.
            if held {
                t.deadline = None;
            } else if t.deadline.is_none() && t.exit_at.is_none() {
                t.deadline = life.map(|life| now + life);
            }
        }
    }

    /// `id` was dealt with: its group goes. But for a question it leaves
    /// behind, not answered yet: then only it goes, and this says so.
    fn leave(&mut self, key: &str, id: Id, now: Instant) -> bool {
        let stays = self.state.popups.iter().any(|p| p.key == key && p.asks_besides(id));
        if stays {
            notifications::send(Command::DropPopupMember(key.to_string(), id));
        } else {
            self.start_exit(key, now);
        }
        stays
    }

    fn start_exit(&mut self, key: &str, now: Instant) {
        let Some(t) = self.toasts.get_mut(key) else { return };
        if t.exit_at.is_some() {
            return;
        }
        t.deadline = None;
        t.exit_at = Some(now);
        if !self.animations {
            // No exit to play: done at the next reap.
            t.exit_at = Some(now - Duration::from_secs(1));
        }
    }

    /// Life timers that ran out start their exit; exits that played finish:
    /// the group leaves the service's toasts, then the app opens.
    fn reap(&mut self, now: Instant) {
        let expired: Vec<String> =
            self.toasts.iter().filter(|(_, t)| t.deadline.is_some_and(|d| now >= d) && t.exit_at.is_none()).map(|(k, _)| k.clone()).collect();
        for k in expired {
            self.start_exit(&k, now);
        }
        let finished: Vec<String> =
            self.toasts.iter().filter(|(_, t)| t.exit_at.is_some_and(|at| now.duration_since(at) >= EXIT_DONE)).map(|(k, _)| k.clone()).collect();
        for k in finished {
            let Some(t) = self.toasts.remove(&k) else { continue };
            for output in &t.held_sent {
                notifications::send(Command::HoldPopup { key: k.clone(), screen: output.clone(), held: false });
            }
            notifications::send(Command::DismissPopup(k));
            if let Some(id) = t.pending_activate {
                notifications::send(Command::Activate(id));
            }
            if let Some(id) = t.pending_dismiss {
                notifications::send(Command::Dismiss(id));
            }
        }
    }

    /// A screenshot card's button (NotificationPill `shotAct`): every action
    /// is on its way somewhere else, so the group steps aside; a trashed file
    /// takes its notification with it.
    fn shot_action(&mut self, key: &str, id: Id, action: &'static str, now: Instant) {
        let Some(popup) = self.state.popups.iter().find(|p| p.key == key) else { return };
        let Some(n) = popup.members.iter().find(|n| n.id == id) else { return };
        let path = pill::shot_file_path(n);
        let alone = (popup.count as usize).max(popup.members.len()) <= 1;
        match action {
            "open" => {
                if let Some(t) = self.toasts.get_mut(key) {
                    t.pending_activate = Some(id);
                }
            }
            "folder" => {
                if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                    pill::spawn_detached("xdg-open", [dir.as_os_str()]);
                }
            }
            "trash" => {
                pill::spawn_detached("gio", [std::ffi::OsStr::new("trash"), path.as_os_str()]);
                if !alone {
                    notifications::send(Command::Dismiss(id));
                    return;
                }
                if let Some(t) = self.toasts.get_mut(key) {
                    t.pending_dismiss = Some(id);
                }
            }
            _ => log::info!("notifications: screenshot {action} is not ported yet ({})", path.display()),
        }
        self.start_exit(key, now);
    }

    /// Tells the service which screens are reading the group (hovered or
    /// expanded), only what changed.
    fn send_holds(&mut self, key: &str) {
        let Some(t) = self.toasts.get_mut(key) else { return };
        let mut want: HashSet<String> = t.hovered.clone();
        if t.expanded {
            want.insert(t.expanded_on.clone());
        }
        if t.exit_at.is_some() {
            want.clear();
        }
        for o in want.difference(&t.held_sent) {
            notifications::send(Command::HoldPopup { key: key.to_string(), screen: o.clone(), held: true });
        }
        for o in t.held_sent.difference(&want) {
            notifications::send(Command::HoldPopup { key: key.to_string(), screen: o.clone(), held: false });
        }
        t.held_sent = want;
    }
}

fn copied(t: &Toast, id: Id) -> Option<&'static str> {
    t.color_copied.and_then(|(cid, fmt)| (cid == id).then_some(fmt))
}

fn copy_msg(key: &str, id: Id) -> Box<dyn Fn(&'static str, String) -> Msg> {
    let key = key.to_string();
    Box::new(move |fmt, text| Msg::CopyColor { key: key.clone(), id, fmt, text })
}

fn shot_msg(key: &str, id: Id) -> Box<dyn Fn(&'static str) -> Msg> {
    let key = key.to_string();
    Box::new(move |action| Msg::ShotAction { key: key.clone(), id, action })
}

fn invoke_msg(key: &str, id: Id) -> Box<dyn Fn(String) -> Msg> {
    let key = key.to_string();
    Box::new(move |action| Msg::InvokeAction { key: key.clone(), id, action })
}

/// The service's state as messages. The service starts with the bar's
/// subscriptions; give it a few seconds, then stop asking (without the
/// service — the QML still owns notifications — nothing ever comes).
fn state_stream() -> impl cosmic::iced::futures::Stream<Item = Msg> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut rx = None;
        for _ in 0..20 {
            rx = notifications::watch();
            if rx.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let Some(mut rx) = rx else { return };
        loop {
            let state = rx.borrow_and_update().clone();
            if out.send(Msg::State(Box::new(state))).await.is_err() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    })
}

/// Removes toasts absent from `keep` and returns every `(key, screen)` hold
/// they still had outstanding so the caller can release them.
fn drop_unlisted(toasts: &mut HashMap<String, Toast>, keep: &HashSet<&str>) -> Vec<(String, String)> {
    let mut released = Vec::new();
    toasts.retain(|k, t| {
        if keep.contains(k.as_str()) {
            true
        } else {
            for output in &t.held_sent {
                released.push((k.clone(), output.clone()));
            }
            false
        }
    });
    released
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use lume_shell_core::notifications::{AppInfo, Popup};

    use super::*;

    fn popup(key: &str, count: u32, touched: i64, expire: i32) -> Popup {
        let n = Notification {
            id: 1,
            expire_timeout: expire,
            app: AppInfo { key: key.into(), ..AppInfo::default() },
            ..Notification::default()
        };
        Popup { key: key.into(), screen: "DP-1".into(), members: vec![Arc::new(n)], count, touched }
    }

    fn with(popups: Vec<Popup>) -> Toasts {
        let mut t = Toasts { animations: true, monitors: vec!["DP-1".into()], ..Toasts::default() };
        t.state.popups = popups;
        t
    }

    #[test]
    fn an_open_group_drops_its_count_only_with_every_card_in_sight() {
        for (count, kept, all) in [(1, 1, true), (2, 2, true), (3, 3, true), (4, 4, false), (5, 20, false), (3, 1, false)] {
            assert_eq!(all_in_sight(count, kept), all, "{kept} kept of {count}");
        }
    }

    #[test]
    fn life_runs_out_then_the_exit_plays_then_it_goes() {
        let now = Instant::now();
        let mut t = with(vec![popup("a", 1, 1, -1)]);
        t.sync(now);
        assert_eq!(t.toasts["a"].life, Some(DEFAULT_LIFE));
        t.reap(now + Duration::from_millis(4900));
        assert!(t.toasts["a"].exit_at.is_none());
        t.reap(now + Duration::from_millis(5000));
        assert!(t.toasts["a"].exit_at.is_some());
        t.reap(now + Duration::from_millis(5000 + TOAST_OUT_MS + 25));
        assert!(t.toasts.is_empty());
    }

    /// How many steps the window asks for when it is drawn.
    fn frames_asked(t: &Toasts) -> usize {
        use cosmic::iced::advanced::clipboard::Null;
        use cosmic::iced::core::renderer::Headless;
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Event, Size, mouse, window};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let (sv, media) = (crate::services::Services::default(), lume_shell_core::media::State::default());
        let shared =
            Shared { look: crate::Look::current(), animations: true, config: Default::default(), sv: &sv, media: &media };
        let mut ui = UserInterface::build(t.view("DP-1", &shared), Size::new(480.0, 900.0), Cache::default(), &mut renderer);
        let mut messages = Vec::new();
        let events = [Event::Window(window::Event::RedrawRequested(Instant::now()))];
        let _ = ui.update(&events, mouse::Cursor::Unavailable, &mut renderer, &mut Null, &mut messages);
        messages.iter().filter(|m| matches!(m, Msg::Tick)).count()
    }

    /// Two apps at once: the deck drew its front card at the very start of its
    /// entrance, unseen, and asked for no other frame. Nothing showed until
    /// something else drew the window (VM, 25/12: neither in four seconds).
    #[test]
    fn a_deck_plays_the_entrance_and_the_exit_of_its_front_card() {
        let now = Instant::now();
        let long_ago = now.checked_sub(Duration::from_secs(1)).unwrap();
        let both = || vec![popup("a", 1, 2, 0), popup("b", 1, 1, 0)];

        let mut alone = with(vec![popup("a", 1, 1, 0)]);
        alone.sync(now + Duration::from_secs(60));
        assert_eq!(frames_asked(&alone), 1, "one app");
        let mut t = with(both());
        t.sync(now + Duration::from_secs(60));
        assert_eq!(frames_asked(&t), 1, "two apps at once");

        let mut t = with(both());
        t.sync(long_ago);
        assert_eq!(frames_asked(&t), 0, "at rest");
        t.toasts.get_mut("a").unwrap().exit_at = Some(now);
        assert_eq!(frames_asked(&t), 1, "the front card leaves");
        t.toasts.get_mut("a").unwrap().exit_at = None;
        t.toasts.get_mut("b").unwrap().born = now + Duration::from_secs(60);
        assert_eq!(frames_asked(&t), 0, "one behind it is not drawn");
        t.animations = false;
        t.toasts.get_mut("a").unwrap().born = now + Duration::from_secs(60);
        assert_eq!(frames_asked(&t), 0, "no animations");
    }

    /// Three at once, and one that comes while the front one leaves: whoever
    /// ends up in front is played, and is whole when the frames stop.
    #[test]
    fn a_deck_plays_who_comes_to_its_front() {
        let now = Instant::now();
        let (long_ago, coming) = (now.checked_sub(Duration::from_secs(1)).unwrap(), now + Duration::from_secs(60));
        let whole = |t: &Toasts, key: &str| t.reveal(&t.toasts[key], Instant::now()) == 1.0;

        // Newest first, as the service lists them.
        let three = || vec![popup("c", 1, 3, 0), popup("b", 1, 2, 0), popup("a", 1, 1, 0)];
        let mut t = with(three());
        t.sync(coming);
        assert_eq!(frames_asked(&t), 1, "three at once");
        let mut t = with(three());
        t.sync(long_ago);
        assert!(frames_asked(&t) == 0 && whole(&t, "c"), "three, come in");

        // "a" leaves as "b" arrives.
        let mut t = with(vec![popup("a", 1, 1, 0)]);
        t.sync(long_ago);
        t.toasts.get_mut("a").unwrap().exit_at = Some(now);
        t.state.popups.insert(0, popup("b", 1, 2, 0));
        t.sync(coming);
        assert_eq!(t.keys_on("DP-1"), ["b", "a"]);
        assert_eq!(frames_asked(&t), 1, "one comes as another leaves");
        // Gone before the other is in: it plays on, alone.
        t.state.popups.retain(|p| p.key == "b");
        t.sync(coming);
        assert_eq!(t.keys_on("DP-1"), ["b"]);
        assert_eq!(frames_asked(&t), 1, "the one that came, alone");

        // The front one leaves with another behind it, never drawn: that one is
        // whole as soon as it is in front.
        let mut t = with(vec![popup("b", 1, 2, 0), popup("a", 1, 1, 0)]);
        t.sync(long_ago);
        t.toasts.get_mut("b").unwrap().exit_at = Some(now);
        assert_eq!(frames_asked(&t), 1, "the front one leaves");
        t.state.popups.retain(|p| p.key == "a");
        t.sync(coming);
        assert_eq!(t.keys_on("DP-1"), ["a"]);
        assert!(whole(&t, "a"), "the one behind it");
    }

    #[test]
    fn wakes_only_when_something_is_due() {
        let now = Instant::now();
        let mut t = with(vec![popup("a", 1, 1, -1), popup("b", 1, 1, 30_000)]);
        assert_eq!(t.next_due(), None);
        t.sync(now);
        // The shortest life first, then its exit's end, then the other's life.
        assert_eq!(t.next_due(), Some(now + DEFAULT_LIFE));
        t.reap(now + DEFAULT_LIFE);
        assert_eq!(t.next_due(), Some(now + DEFAULT_LIFE + EXIT_DONE));
        t.reap(now + DEFAULT_LIFE + EXIT_DONE);
        assert!(!t.toasts.contains_key("a"));
        t.state.popups.retain(|p| p.key == "b");
        assert_eq!(t.next_due(), Some(now + Duration::from_secs(30)));
        // Held: nothing runs, nothing wakes.
        t.state.holds.insert("b".into(), BTreeSet::from(["DP-1".to_string()]));
        t.sync(now + Duration::from_secs(1));
        assert_eq!(t.next_due(), None);
    }

    #[test]
    fn the_apps_timeout_and_activity_restart_only_a_running_timer() {
        let now = Instant::now();
        let mut t = with(vec![popup("sys", 1, 1, 30_000)]);
        t.sync(now);
        assert_eq!(t.toasts["sys"].life, Some(Duration::from_secs(30)));
        // Held: paused, activity does not restart it.
        t.state.holds.insert("sys".into(), BTreeSet::from(["DP-1".to_string()]));
        t.sync(now);
        assert!(t.toasts["sys"].deadline.is_none());
        t.state.popups = vec![popup("sys", 2, 2, 30_000)];
        t.sync(now + Duration::from_secs(1));
        assert!(t.toasts["sys"].deadline.is_none());
        assert!(t.toasts["sys"].peek_at.is_some());
        // Let go: a full life again.
        t.state.holds.clear();
        let later = now + Duration::from_secs(40);
        t.sync(later);
        assert_eq!(t.toasts["sys"].deadline, Some(later + Duration::from_secs(30)));
    }

    /// The norm: 0 = never expires, -1 = as the server likes.
    #[test]
    fn one_with_no_timeout_stays_until_it_is_closed() {
        let now = Instant::now();
        let mut t = with(vec![popup("asks", 1, 1, 0), popup("chat", 1, 1, -1)]);
        t.sync(now);
        assert_eq!(t.next_due(), Some(now + DEFAULT_LIFE), "the chat's");
        t.reap(now + DEFAULT_LIFE);
        t.reap(now + DEFAULT_LIFE + EXIT_DONE);
        assert_eq!(t.toasts.keys().collect::<Vec<_>>(), ["asks"]);
        t.state.popups.retain(|p| p.key == "asks");
        // Read and let go, or told again: still no end.
        t.state.holds.insert("asks".into(), BTreeSet::from(["DP-1".to_string()]));
        t.sync(now + Duration::from_secs(8));
        t.state.holds.clear();
        t.sync(now + Duration::from_secs(9));
        t.state.popups[0].touched = 2;
        t.sync(now + Duration::from_secs(10));
        assert_eq!(t.next_due(), None);
        // Closed by hand, it goes as any other.
        let later = now + Duration::from_secs(3600);
        t.start_exit("asks", later);
        t.reap(later + EXIT_DONE);
        assert!(t.toasts.is_empty());
    }

    /// «Why are you opening it?» with a routine's notice over it.
    #[test]
    fn what_comes_after_a_question_does_not_take_it_away() {
        let now = Instant::now();
        let asks = popup("routines", 1, 1, 60_000);
        let mut both = popup("routines", 2, 2, 10_000);
        both.members.push(asks.members[0].clone());
        let mut t = with(vec![asks]);
        t.sync(now);
        t.state.popups = vec![both];
        t.sync(now + Duration::from_secs(1));
        t.reap(now + Duration::from_secs(12));
        assert!(t.toasts["routines"].exit_at.is_none(), "not answered yet");
        // Answered: what is left has its own time, from now.
        t.state.popups = vec![popup("routines", 1, 2, 10_000)];
        let answered = now + Duration::from_secs(20);
        t.sync(answered);
        assert_eq!(t.next_due(), Some(answered + Duration::from_secs(10)));
    }

    #[test]
    fn activity_during_the_exit_cancels_it_unless_a_click_started_it() {
        let now = Instant::now();
        let mut t = with(vec![popup("a", 1, 1, -1), popup("b", 1, 1, -1)]);
        t.sync(now);
        t.start_exit("a", now);
        t.start_exit("b", now);
        t.toasts.get_mut("b").unwrap().pending_activate = Some(1);
        t.state.popups = vec![popup("a", 2, 2, -1), popup("b", 2, 2, -1)];
        t.sync(now + Duration::from_millis(50));
        assert!(t.toasts["a"].exit_at.is_none());
        assert!(t.toasts["b"].exit_at.is_some());
    }

    fn asking(id: Id) -> Arc<Notification> {
        let mut n = Notification { id, expire_timeout: 60_000, actions: vec![("a0".into(), "Work".into())], ..Notification::default() };
        n.hints.insert("x-lume-pierce".into(), notifications::Hint::Bool(true));
        Arc::new(n)
    }

    #[test]
    fn a_click_on_another_leaves_the_question_there() {
        let now = Instant::now();
        let mut p = popup("routines", 2, 1, 10_000);
        p.members.insert(0, asking(7));
        let mut t = with(vec![p]);
        t.sync(now);
        assert!(t.leave("routines", 1, now), "the notice's button");
        assert!(t.toasts["routines"].exit_at.is_none());
        assert!(!t.leave("routines", 7, now), "the question's own");
        assert!(t.toasts["routines"].exit_at.is_some());
    }

    #[test]
    fn one_of_two_questions_answered_leaves_the_other() {
        let now = Instant::now();
        let mut p = popup("routines", 2, 1, 10_000);
        p.members = vec![asking(8), asking(7)];
        let mut t = with(vec![p]);
        t.sync(now);
        assert!(t.leave("routines", 8, now) && t.toasts["routines"].exit_at.is_none());
    }

    #[test]
    fn a_question_that_comes_during_a_click_s_exit_stays() {
        let now = Instant::now();
        let mut t = with(vec![popup("routines", 1, 1, 10_000)]);
        t.sync(now);
        t.leave("routines", 1, now);
        t.toasts.get_mut("routines").unwrap().pending_activate = Some(1);
        let mut p = popup("routines", 2, 2, 10_000);
        p.members.insert(0, asking(7));
        t.state.popups = vec![p];
        t.sync(now + Duration::from_millis(50));
        let toast = &t.toasts["routines"];
        assert!(toast.exit_at.is_none() && toast.pending_activate.is_none());
    }

    #[test]
    fn a_group_gone_from_the_service_goes_at_once() {
        let now = Instant::now();
        let mut t = with(vec![popup("a", 1, 1, -1)]);
        t.sync(now);
        t.state.popups.clear();
        t.sync(now);
        assert!(t.toasts.is_empty());
    }

    #[test]
    fn drop_unlisted_releases_outstanding_holds() {
        let now = Instant::now();
        let mut t = with(vec![popup("a", 1, 1, -1), popup("b", 1, 1, -1)]);
        t.sync(now);
        t.toasts.get_mut("a").unwrap().held_sent =
            HashSet::from(["DP-1".to_string(), "HDMI-1".to_string()]);
        t.toasts.get_mut("b").unwrap().held_sent = HashSet::from(["DP-1".to_string()]);

        let keep = HashSet::from(["b"]);
        let mut released = drop_unlisted(&mut t.toasts, &keep);
        released.sort();
        assert_eq!(
            released,
            vec![("a".to_string(), "DP-1".to_string()), ("a".to_string(), "HDMI-1".to_string())]
        );
        assert!(!t.toasts.contains_key("a"));
        assert_eq!(t.toasts["b"].held_sent, HashSet::from(["DP-1".to_string()]));
    }

    #[test]
    fn toast_card_width_matches_canonical_card_w() {
        assert_eq!(DEFAULT_WIDTH - CLOSE_OVERHANG, pill::CARD_W);
        assert_eq!(pill::CARD_W, 400.0);

        let now = Instant::now();
        let mut action_n = Notification {
            id: 2,
            actions: vec![("join".into(), "Join Call".into())],
            app: AppInfo { key: "cal".into(), ..AppInfo::default() },
            ..Notification::default()
        };
        let p = Popup { key: "cal".into(), screen: "DP-1".into(), members: vec![Arc::new(action_n.clone())], count: 1, touched: 1 };
        let mut t = with(vec![p]);
        t.sync(now);
        assert_eq!(t.toast_width(), DEFAULT_WIDTH);
        t.card_w = 520.0;
        assert_eq!(t.toast_width(), 520.0 + CLOSE_OVERHANG);
        let screen = Screen { name: "DP-1".into(), width: 1920.0, height: 1080.0, bar: true, focused: true };
        assert_eq!(t.geometry(&screen).size.0, (520.0 + CLOSE_OVERHANG + SIDE + bleed()) as u32);
        let h = t.body_h("cal", &t.toasts["cal"], now);
        assert_eq!(h, pill::card_height(&action_n));

        // Removing real actions (or leaving only Settings noise) drops the footer height.
        action_n.actions = vec![("settings".into(), "Settings".into())];
        assert_eq!(pill::card_height(&action_n), PILL_H + CLOSE_OVERHANG);
    }
}
