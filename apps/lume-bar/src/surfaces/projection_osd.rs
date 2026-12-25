//! The display-mode picker (`ProjectionOsd.qml`): Laptop Only · Mirror · Extend
//! · Display Only, the Win+P / Super+B twin of `power_osd.rs`.
//!
//! Reads the live Hyprland monitors on every open (`lume_shell_core::monitors`),
//! preselects the current projection mode (or Extend if indeterminate), and
//! applies the chosen mode AFTER the card's exit fade so the modeset never
//! turns off an output underneath a visible layer.
//!
//! A monitor that was turned off may sleep: then only its own button brings it
//! back, and the card stays, asks for that and closes when it is lit. Closed
//! before, nothing changes.

use std::time::Instant;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::mouse;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Rectangle, Size, Subscription};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::monitors::{self, Projectable, Projected, Projection};
use lume_shell_core::lidswitch;
use lume_ui::palette;
use lume_ui::shell::button::{self, button};
use tokio::sync::oneshot;

use super::power_osd::{
    CARD_H, KeyCmd, Picker, PickerColors, Tile, after_exit, card_w, picker_card,
    subscription,
};
use super::{Cx, Placement, Screen, Shared, Surface};

/// Height of the card when no external display is connected (`ProjectionOsd.qml`).
const EMPTY_H: f32 = 56.0;
/// Fallback tile index when the current mode cannot be matched (Extend).
const FALLBACK_INDEX: usize = 2;

struct ModeOption {
    mode: Projection,
    label: &'static str,
}

const TILE_COUNT: usize = 4;
const CARD_W: f32 = card_w(TILE_COUNT);

const MODES: [ModeOption; TILE_COUNT] = [
    ModeOption { mode: Projection::Internal, label: "Laptop Only" },
    ModeOption { mode: Projection::Duplicate, label: "Mirror" },
    ModeOption { mode: Projection::Extend, label: "Extend" },
    ModeOption { mode: Projection::External, label: "Display Only" },
];

#[derive(Debug, Clone)]
pub enum Msg {
    Prev,
    Next,
    Activate,
    Close,
    Frame(Instant),
    Hover(usize, bool),
    Press(usize),
    Loaded(u64, Projectable),
    /// What came of waiting for a monitor, since that opening of the card.
    Answered(u64, Projected),
}

fn map_key(cmd: KeyCmd) -> Msg {
    match cmd {
        KeyCmd::Prev => Msg::Prev,
        KeyCmd::Next => Msg::Next,
        KeyCmd::Activate => Msg::Activate,
        KeyCmd::Close => Msg::Close,
    }
}

/// A choice that has no monitor to show it yet.
enum Asleep {
    /// Waiting for `names`. It ends when `_stop` goes.
    Waiting { names: Vec<String>, _stop: oneshot::Sender<()> },
    /// `names` did not wake up.
    NoAnswer { names: Vec<String> },
}

/// Centered modal display-mode picker (`lume_projection_osd`).
#[derive(Default)]
pub struct ProjectionOsd {
    picker: Picker,
    /// What there was as it opened.
    all: Projectable,
    asleep: Option<Asleep>,
    /// `None` only until the first read completes.
    can_project: Option<bool>,
    /// The mode the outputs were in when the card opened.
    current: Option<Projection>,
    /// Bumped on every open so stale async reads are ignored.
    epoch: u64,
    /// Avoids snapping back if the user already stepped before `Loaded` arrived.
    user_moved: bool,
    closing: bool,
}

impl ProjectionOsd {
    fn can_project(&self) -> bool {
        self.can_project == Some(true)
    }

    /// Whether choosing `mode` changes something: the one it is in does too
    /// while a monitor that would be in it sleeps.
    fn changes(&self, mode: Projection) -> bool {
        self.current != Some(mode) || (mode != Projection::Internal && !self.all.asleep.is_empty())
    }

    /// Mirror only where one can show the picture of another.
    fn usable(&self, index: usize) -> bool {
        MODES.get(index).is_some_and(|opt| opt.mode != Projection::Duplicate || self.all.mirrors)
    }

    fn step(&mut self, delta: isize, animated: bool) {
        let usable: [bool; TILE_COUNT] = std::array::from_fn(|i| self.usable(i));
        if self.can_project() && self.picker.step(delta, MODES.len(), |i| usable[i], animated) {
            self.user_moved = true;
        }
    }

    fn apply(&mut self, index: usize, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match &self.asleep {
            _ if self.closing => return Task::none(),
            Some(Asleep::Waiting { .. }) => return Task::none(),
            // The modes again, to choose once more.
            Some(Asleep::NoAnswer { .. }) => {
                self.asleep = None;
                return Task::none();
            }
            None if self.can_project() && !self.usable(index) => return Task::none(),
            None => {}
        }
        let mode = MODES.get(index).map(|opt| opt.mode).filter(|_| self.can_project());
        if let Some(mode) = mode {
            self.picker.snap(index);
            let names = self.all.waits_for(mode);
            if !names.is_empty() {
                return self.wait(mode, names);
            }
        }
        self.closing = true;
        cx.close();
        let Some(mode) = mode.filter(|mode| self.changes(*mode)) else {
            return Task::none();
        };
        after_exit(cx.shared.animations, async move {
            // The panel's on/off is now the user's decision: the lid policy
            // (lume_shell_core::lidswitch) stands by until the next lid
            // event, as after a Displays Apply. The flag is written before
            // the change, so the policy reads it before the outputs move.
            lidswitch::request_override();
            match monitors::project(mode, std::future::pending()).await {
                Ok(Projected::Done) => {}
                Ok(other) => log::warn!("projection_osd: {mode:?}: {other:?}"),
                Err(err) => log::warn!("projection_osd: {err}"),
            }
        })
    }

    /// Asks for `mode`, with the card open until one of `names` is lit.
    fn wait(&mut self, mode: Projection, names: Vec<String>) -> Task<Msg> {
        let (stop, stopped) = oneshot::channel::<()>();
        self.asleep = Some(Asleep::Waiting { names, _stop: stop });
        self.picker.stop();
        let epoch = self.epoch;
        cosmic::task::future(async move {
            lidswitch::request_override();
            let done = monitors::project(mode, async {
                let _ = stopped.await;
            })
            .await;
            Msg::Answered(epoch, done.unwrap_or_else(|err| {
                log::warn!("projection_osd: {err}");
                Projected::NoAnswer
            }))
        })
    }
}

impl Surface for ProjectionOsd {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_projection_osd";
    const WIDTH: f32 = CARD_W;
    const MAX_HEIGHT: f32 = CARD_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD_EXCLUSIVE: bool = true;
    const PIECE: Option<&'static str> = Some("display-mode");
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("display-mode", "Display mode: laptop only, duplicate, extend, second only"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.closing = false;
        self.user_moved = false;
        self.asleep = None;
        self.picker.stop();
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        cosmic::task::future(async move { Msg::Loaded(epoch, monitors::read_projectable().await) })
    }

    fn on_close(&mut self) {
        self.closing = true;
        // What waited is let go of.
        self.asleep = None;
        self.picker.stop();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Answered(epoch, done) => {
                if epoch != self.epoch || self.closing {
                    return Task::none();
                }
                let Some(Asleep::Waiting { names, .. }) = self.asleep.take() else { return Task::none() };
                if done == Projected::NoAnswer {
                    self.asleep = Some(Asleep::NoAnswer { names });
                } else {
                    self.closing = true;
                    cx.close();
                }
            }
            Msg::Loaded(epoch, all) => {
                if epoch != self.epoch {
                    return Task::none();
                }
                let can = monitors::can_project(&all.monitors);
                let current = monitors::current_projection(&all.monitors);
                let shape_changed = self.can_project != Some(can);
                self.can_project = Some(can);
                self.all = all;
                self.current = current;
                if can && !self.user_moved {
                    let idx = current
                        .and_then(|cur| MODES.iter().position(|m| m.mode == cur))
                        .unwrap_or(FALLBACK_INDEX);
                    self.picker.snap(idx);
                }
                if shape_changed {
                    cx.remeasure();
                }
            }
            Msg::Frame(now) => self.picker.tick(now),
            Msg::Hover(i, on) => self.picker.set_hover(i, on),
            Msg::Press(i) => return self.apply(i, cx),
            Msg::Close => {
                self.closing = true;
                cx.close();
            }
            // Where there is no mode to go to: back to them, or nothing.
            Msg::Prev | Msg::Next if self.asleep.is_some() => {
                self.asleep.take_if(|asleep| matches!(asleep, Asleep::NoAnswer { .. }));
            }
            Msg::Prev => {
                self.step(-1, cx.shared.animations);
            }
            Msg::Next => {
                self.step(1, cx.shared.animations);
            }
            Msg::Activate => return self.apply(self.picker.selected, cx),
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        match self.can_project {
            None => widget::Space::new().width(CARD_W).height(CARD_H).into(),
            Some(false) => container(
                text("No external display connected")
                    .size(lume_ui::text::Style::Body.size())
                    .class(cosmic::style::Text::Color(shared.look.fg_subtle)),
            )
            .width(CARD_W)
            .height(EMPTY_H)
            .center_x(CARD_W)
            .center_y(EMPTY_H)
            .into(),
            Some(true) if self.asleep.is_some() => {
                let (title, under, name, msg) = match &self.asleep {
                    Some(Asleep::NoAnswer { names }) => {
                        (format!("{} did not turn on", listed(names)), "Check its power and its cable.", "Choose Again", Msg::Activate)
                    }
                    Some(Asleep::Waiting { names, .. }) => {
                        (format!("Press the power button on {}", listed(names)), "It is asleep. Waiting for it to wake up\u{2026}", "Cancel", Msg::Close)
                    }
                    None => unreachable!("asked above"),
                };
                let line = |words: String, style: lume_ui::text::Style, ink: Color| text(words).size(style.size()).align_x(Alignment::Center).class(cosmic::style::Text::Color(ink));
                let said = widget::column::with_children(vec![
                    line(title, lume_ui::text::Style::Body, shared.look.fg).font(cosmic::font::semibold()).into(),
                    line(under.to_string(), lume_ui::text::Style::Subheadline, shared.look.fg_subtle).into(),
                    widget::Space::new().height(6.0).into(),
                    button(name, shared.look).size(button::Size::Normal).no_tip().on_press(msg).view(),
                ])
                .spacing(4)
                .align_x(Alignment::Center);
                container(said).padding([0.0, 16.0]).width(CARD_W).height(CARD_H).center_x(CARD_W).center_y(CARD_H).into()
            }
            Some(true) => {
                let colors = PickerColors::from_look(&shared.look);
                let tiles = MODES
                    .iter()
                    .enumerate()
                    .map(|(i, opt)| {
                        let is_sel = self.picker.selected == i;
                        let hovered = self.picker.hovered == Some(i);
                        let usable = self.usable(i);
                        let ink = if !usable { colors.disabled_ink } else if is_sel { colors.on_sel } else { colors.fg };
                        let cut = if !usable {
                            colors.disabled_bg
                        } else if is_sel {
                            colors.sel_bg
                        } else if hovered {
                            colors.plate_hover
                        } else {
                            colors.plate_bg
                        };
                        Tile {
                            label: opt.label,
                            usable,
                            graphic: match colors.nevoa {
                                Some(_) => pierced(opt.mode, ink),
                                None => ProjectionGlyph { mode: opt.mode, ink, cut }.into(),
                            },
                        }
                    })
                    .collect();
                picker_card("Display Mode", &self.picker, colors, tiles, Msg::Hover, Msg::Press, None, Msg::Frame)
            }
        }
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        subscription(open, map_key)
    }
}

/// `names` as they are said: "A", "A or B", "A, B or C".
fn listed(names: &[String]) -> String {
    match names {
        [] => "the monitor".into(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} or {last}", most.join(", ")),
    }
}

/// The same diagram as [`ProjectionGlyph`]'s with its marks as holes: the new
/// look's plates let the glass through, so nothing is of their colour.
fn drawing(mode: Projection) -> String {
    let marks = match mode {
        Projection::Duplicate => "<rect x='7' y='11' width='12' height='7' rx='1.5'/><rect x='37' y='5' width='15' height='9' rx='1.5'/>",
        Projection::Extend => "<path d='M14 12h8.5v6H14zM32.5 12h13v6h-13z'/>",
        Projection::Internal | Projection::External => "",
    };
    // A lit screen is filled; a dark one is its outline, fainter.
    let lit = |on: bool| if on { "" } else { " opacity='.45'" };
    let fill = |on: bool| if on { "black" } else { "none" };
    let laptop = mode != Projection::External;
    let screen = mode != Projection::Internal;
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='58' height='30' viewBox='0 0 58 30'>\
         <mask id='m' maskUnits='userSpaceOnUse' x='0' y='0' width='58' height='30'><path d='M0 0h58v30H0z' fill='white'/><g fill='black'>{marks}</g></mask>\
         <g mask='url(#m)' stroke-width='1.5'>\
         <g{}><rect x='2.75' y='7.75' width='20.5' height='13.5' rx='1.75' fill='{}' stroke='black'/><rect y='23' width='26' height='2.5' rx='1.25'/></g>\
         <g{}><rect x='31.75' y='.75' width='25.5' height='17.5' rx='1.75' fill='{}' stroke='black'/><path d='M43 19h3v4h-3z'/><rect x='38.5' y='23' width='12' height='2' rx='1'/></g>\
         </g></svg>",
        lit(laptop),
        fill(laptop),
        lit(screen),
        fill(screen),
    )
}

/// [`drawing`] in `ink`, made once for each mode.
fn pierced<'a, M: 'static>(mode: Projection, ink: Color) -> Element<'a, M> {
    use std::sync::LazyLock;
    static HANDLES: LazyLock<[svg::Handle; TILE_COUNT]> =
        LazyLock::new(|| std::array::from_fn(|i| svg::Handle::from_memory(drawing(MODES[i].mode).into_bytes())));
    let at = MODES.iter().position(|m| m.mode == mode).unwrap_or(FALLBACK_INDEX);
    svg(HANDLES[at].clone())
        .width(ProjectionGlyph::W)
        .height(ProjectionGlyph::H)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(ink) })))
        .into()
}

/// The 58 × 30 laptop + external monitor diagram drawn directly in quads,
/// matching `ProjectionOsd.qml`: a lit screen is filled, a dark screen is an
/// outline only, and mirror/extend window marks are cut in the plate's colour.
struct ProjectionGlyph {
    mode: Projection,
    ink: Color,
    cut: Color,
}

impl ProjectionGlyph {
    const W: f32 = 58.0;
    const H: f32 = 30.0;
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for ProjectionGlyph {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(Self::W), Length::Fixed(Self::H))
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &cosmic::Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(Size::new(Self::W, Self::H))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let origin = layout.bounds();
        let laptop_lit =
            matches!(self.mode, Projection::Internal | Projection::Duplicate | Projection::Extend);
        let screen_lit =
            matches!(self.mode, Projection::Duplicate | Projection::Extend | Projection::External);
        let lap_ink = if laptop_lit { self.ink } else { palette::over(self.cut, self.ink, 0.45) };
        let mon_ink = if screen_lit { self.ink } else { palette::over(self.cut, self.ink, 0.45) };

        let mut quad = |x: f32,
                        y: f32,
                        w: f32,
                        h: f32,
                        radius: f32,
                        fill: Color,
                        border_w: f32,
                        border_c: Color| {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle { x: origin.x + x, y: origin.y + y, width: w, height: h },
                    border: Border { radius: radius.into(), width: border_w, color: border_c },
                    ..renderer::Quad::default()
                },
                Background::Color(fill),
            );
        };

        // Laptop (left): screen + base.
        quad(
            2.0,
            7.0,
            22.0,
            15.0,
            2.5,
            if laptop_lit { lap_ink } else { Color::TRANSPARENT },
            1.5,
            lap_ink,
        );
        quad(0.0, 23.0, 26.0, 2.5, 1.25, lap_ink, 0.0, Color::TRANSPARENT);

        // External display (right): screen + neck + foot.
        quad(
            31.0,
            0.0,
            27.0,
            19.0,
            2.5,
            if screen_lit { mon_ink } else { Color::TRANSPARENT },
            1.5,
            mon_ink,
        );
        quad(43.0, 19.0, 3.0, 4.0, 0.0, mon_ink, 0.0, Color::TRANSPARENT);
        quad(38.5, 23.0, 12.0, 2.0, 1.0, mon_ink, 0.0, Color::TRANSPARENT);

        // Content marks: same window on both (mirror), one window across both (extend).
        match self.mode {
            Projection::Duplicate => {
                quad(7.0, 11.0, 12.0, 7.0, 1.5, self.cut, 0.0, Color::TRANSPARENT);
                quad(37.0, 5.0, 15.0, 9.0, 1.5, self.cut, 0.0, Color::TRANSPARENT);
            }
            Projection::Extend => {
                quad(14.0, 12.0, 8.5, 6.0, 0.0, self.cut, 0.0, Color::TRANSPARENT);
                quad(32.5, 12.0, 13.0, 6.0, 0.0, self.cut, 0.0, Color::TRANSPARENT);
            }
            Projection::Internal | Projection::External => {}
        }
    }
}

impl<'a, M: 'a> From<ProjectionGlyph> for Element<'a, M> {
    fn from(glyph: ProjectionGlyph) -> Self {
        Element::new(glyph)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projectable(outputs: &[(&str, bool)], asleep: &[&str]) -> Projectable {
        let of = |name: &str, on: bool| monitors::Monitor { name: name.into(), label: format!("The {name}"), disabled: !on, ..Default::default() };
        let mut monitors: Vec<_> = outputs.iter().map(|(name, on)| of(name, *on)).collect();
        monitors.extend(asleep.iter().map(|name| of(name, false)));
        Projectable { monitors, asleep: asleep.iter().map(|s| s.to_string()).collect(), mirrors: true }
    }

    #[test]
    fn it_waits_only_for_monitors_that_all_sleep() {
        let all = projectable(&[("eDP-1", true)], &["HDMI-A-1", "DP-2"]);
        assert!(monitors::can_project(&all.monitors));
        assert_eq!(all.waits_for(Projection::External), ["The HDMI-A-1", "The DP-2"]);
        assert!(all.waits_for(Projection::Internal).is_empty());
        // One that is on its cable is there at once, lit or not.
        for on in [true, false] {
            let all = projectable(&[("eDP-1", true), ("DP-1", on)], &["DP-2"]);
            assert!(all.waits_for(Projection::Extend).is_empty());
        }
        assert_eq!(listed(&["A".into()]), "A");
        assert_eq!(listed(&["A".into(), "B".into()]), "A or B");
    }

    #[test]
    fn the_mode_it_is_in_is_asked_for_again_while_a_monitor_sleeps() {
        let mut osd = ProjectionOsd { all: projectable(&[("eDP-1", true), ("DP-1", true)], &[]), current: Some(Projection::Extend), ..Default::default() };
        assert!(!osd.changes(Projection::Extend) && osd.changes(Projection::External));
        osd.all.asleep.push("DP-2".into());
        assert!(osd.changes(Projection::Extend));
        osd.current = Some(Projection::Internal);
        assert!(!osd.changes(Projection::Internal));
    }

    #[test]
    fn mirror_is_passed_over_where_there_is_none() {
        let mut osd = ProjectionOsd { all: projectable(&[("eDP-1", true), ("DP-1", true)], &[]), can_project: Some(true), ..Default::default() };
        osd.step(1, false);
        assert_eq!(osd.picker.selected, 1);
        osd.all.mirrors = false;
        osd.picker.snap(0);
        osd.step(1, false);
        assert_eq!(osd.picker.selected, 2);
    }

    /// Closing the card, whichever way, lets go of the wait.
    #[test]
    fn a_closed_card_waits_for_nothing() {
        let mut osd = ProjectionOsd::default();
        let (stop, mut stopped) = oneshot::channel();
        osd.asleep = Some(Asleep::Waiting { names: vec!["A".into()], _stop: stop });
        assert_eq!(stopped.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        osd.on_close();
        assert_eq!(stopped.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    }

    #[test]
    fn a_dark_screen_is_an_outline_and_the_marks_are_holes() {
        for (mode, dark, marks) in
            [(Projection::Internal, 1, 0), (Projection::Duplicate, 0, 2), (Projection::Extend, 0, 1), (Projection::External, 1, 0)]
        {
            let svg = drawing(mode);
            assert_eq!(svg.matches("fill='none'").count(), dark, "{mode:?}");
            assert_eq!(svg.matches("opacity='.45'").count(), dark, "{mode:?}");
            let holes = svg.split_once("<g fill='black'>").unwrap().1.split_once("</g></mask>").unwrap().0;
            assert_eq!(holes.matches('<').count(), marks, "{mode:?}");
        }
    }
}
