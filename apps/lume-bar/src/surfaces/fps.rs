//! The FPS HUD (modules/fps/FpsHud.qml): one frame-pacing card per screen,
//! top-left, while it is on. The lume:fps-toggle shortcut (Super+Alt+F), or
//! `lume-bar msg fps toggle|show|hide`. Off: no layer, nothing runs. It
//! starts off.
//!
//! What it measures: how often Hyprland hands THIS layer a new frame on THIS
//! output. Hyprland renders an output only when something on it is damaged,
//! so the card changes a pixel on every frame, which keeps the output at its
//! refresh rate whenever the compositor can manage it (the probe's cost: one
//! small damaged rect per frame per output). When Hyprland or the GPU falls
//! behind, frames come late and the numbers drop.
//!
//! The clock is the widget's own `RedrawRequested`: iced sends it to a layer
//! only after that surface's frame callback. The card is ONE widget that
//! counts, formats and draws from its own tree state and asks for its own
//! next frame; a message per frame (`Overlay::animating`) would rebuild and
//! redraw every window of the bar, and measure that.
//!
//! "shell": the main thread's CPU time between two frames. The QML read the
//! gaps of its 16 ms animation timer; here a timer would be the load.

use std::time::Instant;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::text::{self, Renderer as _, paragraph::Plain};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::platform_specific::shell::commands::layer_surface::Anchor;
use cosmic::iced::{Background, Border, Color, Event, Font, Length, Padding, Pixels, Point, Rectangle, Size, window};
use cosmic::widget::container;
use lume_shell_core::fps::{BARS, Meter, thread_cpu_ms};
use lume_ui::shell::sheet::sheet;
use lume_ui::text::Style;
use lume_ui::tokens;

use super::{Geometry, Overlay, OverlayCx, Screen, Shared, bleed, kit};
use crate::{BAR_H, Look};

const CARD_W: f32 = 232.0;
const CARD_H: f32 = 121.0;
const RADIUS: f32 = 14.0;
/// Its gap from the screen's corner (under the bar where there is one).
const GAP: i32 = 10;
const PAD_X: f32 = 12.0;
const INNER: f32 = CARD_W - 2.0 * PAD_X;
/// The rows' tops and line heights: 10 px of padding, 5 px between rows.
const BIG_Y: f32 = 10.0;
const BIG_H: f32 = 32.0;
const SMALL_H: f32 = 14.0;
const TIME_Y: f32 = BIG_Y + BIG_H + 5.0;
const GRAPH_Y: f32 = TIME_Y + SMALL_H + 5.0;
const GRAPH_H: f32 = 26.0;
const USAGE_Y: f32 = GRAPH_Y + GRAPH_H + 5.0;

#[derive(Debug, Clone, Copy)]
pub enum Msg {
    Toggle,
    Show(bool),
}

#[derive(Default)]
pub struct Fps {
    on: bool,
    /// Every monitor's connector, while on.
    outputs: Vec<String>,
}

impl Fps {
    pub fn is_on(&self) -> bool {
        self.on
    }

    fn refresh(&mut self, shared: &Shared) {
        self.outputs =
            if self.on { shared.sv.hypr.monitors.iter().map(|m| m.name.clone()).collect() } else { Vec::new() };
    }
}

impl Overlay for Fps {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_fps_hud";
    const SHORTCUTS: &'static [(&'static str, &'static str, &'static str, &'static str)] =
        &[("fps-toggle", "FPS monitor: show / hide on every screen", "fps", "toggle")];
    const SERVICES: &'static [&'static str] = &["hypr", "sys"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        self.on && Self::SERVICES.contains(&changed)
    }

    fn outputs(&self) -> Vec<String> {
        self.outputs.clone()
    }

    fn geometry(&self, screen: &Screen) -> Geometry {
        let top = if screen.bar { BAR_H as i32 } else { 0 } + GAP;
        if kit::nevoa() {
            // The card where it was, the layer with room for its shadow.
            let (side, below) = bleed();
            return Geometry {
                anchor: Anchor::TOP | Anchor::LEFT,
                margin: (top - GAP, 0, 0, 0),
                size: ((GAP as f32 + CARD_W + side) as u32, (GAP as f32 + CARD_H + below) as u32),
            };
        }
        Geometry {
            anchor: Anchor::TOP | Anchor::LEFT,
            margin: (top, 0, 0, GAP),
            size: (CARD_W as u32, CARD_H as u32),
        }
    }

    /// Display only: every click passes through.
    fn input(&self, _: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if self.on && changed == "hypr" {
            self.refresh(cx.shared);
        }
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        self.on = match msg {
            Msg::Toggle => !self.on,
            Msg::Show(on) => on,
        };
        self.refresh(cx.shared);
        Task::none()
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let hz = shared.sv.hypr.monitors.iter().find(|m| m.name == output).map_or(0.0, |m| m.refresh);
        let nevoa = kit::nevoa();
        let hud = |look| {
            Element::new(Hud {
                output: output.to_string(),
                hz: if hz > 1.0 { hz } else { 60.0 },
                cpu: shared.sv.sys.cpu,
                gpu: shared.sv.sys.gpu,
                look,
                nevoa,
            })
        };
        if !nevoa {
            return hud(shared.look);
        }
        let card = sheet(shared.look, hud).corners(tokens::now().sheet.card_radius);
        container(card).padding(Padding { top: GAP as f32, left: GAP as f32, ..Padding::ZERO }).into()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("fps", "toggle") => Some(Msg::Toggle),
            ("fps", "show") => Some(Msg::Show(true)),
            ("fps", "hide") => Some(Msg::Show(false)),
            _ => None,
        }
    }
}

/// The card: see the module's doc.
struct Hud {
    output: String,
    hz: f64,
    cpu: u8,
    gpu: Option<u8>,
    look: Look,
    /// On the new look's sheet, which draws the card.
    nevoa: bool,
}

type Line = Plain<<cosmic::Renderer as text::Renderer>::Paragraph>;

struct HudState {
    hz: f64,
    meter: Meter,
    /// The frames' time origin.
    start: Instant,
    /// Flips on every frame: the pixel that keeps the output rendering.
    tick: bool,
    fps: Line,
    unit: Line,
    screen: Line,
    time: Line,
    usage: Line,
    shell: Line,
}

impl HudState {
    fn new(hz: f64) -> HudState {
        HudState {
            hz,
            meter: Meter::new(hz),
            start: Instant::now(),
            tick: false,
            fps: Line::default(),
            unit: Line::default(),
            screen: Line::default(),
            time: Line::default(),
            usage: Line::default(),
            shell: Line::default(),
        }
    }

    /// More work than two late frames' worth, between two frames.
    fn shell_stalled(&self) -> Option<f64> {
        self.meter.stats().map(|s| s.shell_worst_ms).filter(|ms| *ms > self.meter.late() * 2.0)
    }
}

impl Hud {
    /// Lays the texts out again where they changed (twice a second).
    fn texts(&self, s: &mut HudState) {
        // Theme.fontWeightUi.
        let font = Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() };
        fn set(line: &mut Line, content: &str, size: f32, height: f32, font: Font) {
            line.update(text::Text {
                content,
                bounds: Size::new(INNER, height),
                size: Pixels(size),
                line_height: text::LineHeight::Absolute(Pixels(height)),
                font,
                align_x: text::Alignment::Left,
                align_y: cosmic::iced::alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
                ellipsize: text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)),
            });
        }
        let stats = s.meter.stats();
        let big = stats.map_or_else(|| "--".to_string(), |v| format!("{:.0}", v.fps));
        let time = stats.map_or_else(
            || "measuring…".to_string(),
            |v| {
                let frames = if v.missed == 1 { "missed frame" } else { "missed frames" };
                format!("{:.1} ms · worst {:.0} ms · {} {frames}", v.avg_ms, v.worst_ms, v.missed)
            },
        );
        let usage = match self.gpu {
            Some(gpu) => format!("GPU {gpu}% · CPU {}%", self.cpu),
            None => format!("CPU {}%", self.cpu),
        };
        let shell = s.shell_stalled().map_or_else(|| "shell ok".to_string(), |ms| format!("shell stalled {ms:.0} ms"));
        // The new look's figures keep their width; its longest line fits.
        let (semibold, font) = (cosmic::font::semibold(), font);
        let (big_font, font) = if self.nevoa { (lume_ui::text::tabular(semibold), lume_ui::text::tabular(font)) } else { (semibold, font) };
        let small = if self.nevoa { Style::Footnote.token(tokens::now()).size } else { 11.0 };
        set(&mut s.fps, &big, 26.0, BIG_H, big_font);
        set(&mut s.unit, "fps", 12.0, 15.0, font);
        set(&mut s.screen, &format!("{} · {:.0} Hz", self.output, self.hz), 11.0, SMALL_H, font);
        set(&mut s.time, &time, small, SMALL_H, font);
        set(&mut s.usage, &usage, small, SMALL_H, font);
        set(&mut s.shell, &shell, small, SMALL_H, font);
    }
}

impl<M: 'static> Widget<M, cosmic::Theme, cosmic::Renderer> for Hud {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<HudState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(HudState::new(self.hz))
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(CARD_W), Length::Fixed(CARD_H))
    }

    fn layout(&mut self, tree: &mut Tree, _: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        let s = tree.state.downcast_mut::<HudState>();
        if s.hz != self.hz {
            *s = HudState::new(self.hz);
        }
        self.texts(s);
        layout::Node::new(Size::new(CARD_W, CARD_H))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let Event::Window(window::Event::RedrawRequested(now)) = event else { return };
        let s = tree.state.downcast_mut::<HudState>();
        s.tick = !s.tick;
        let before = s.meter.stats();
        s.meter.frame(now.saturating_duration_since(s.start).as_secs_f64() * 1000.0, thread_cpu_ms());
        if s.meter.stats() != before {
            self.texts(s);
        }
        shell.request_redraw();
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let s = tree.state.downcast_ref::<HudState>();
        let look = &self.look;
        let b = layout.bounds();
        let amber = if self.nevoa {
            look.warn
        } else if look.dark { Color::from_rgb8(0xFF, 0xC2, 0x66) } else { Color::from_rgb8(0xB2, 0x6A, 0x00) };
        let stats = s.meter.stats();

        if !self.nevoa {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: b,
                    border: Border { color: look.card.edge, width: 1.0, radius: RADIUS.into() },
                    ..renderer::Quad::default()
                },
                Background::Color(look.card.bg),
            );
        }
        let mut rect = |x: f32, y: f32, width: f32, height: f32, color: Color| {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle { x: b.x + x, y: b.y + y, width, height },
                    ..renderer::Quad::default()
                },
                Background::Color(color),
            );
        };
        // The pixel that changes on every frame, unseen inside the card.
        let a = if s.tick { 0.010 } else { 0.020 };
        rect(CARD_W / 2.0, 2.0, 1.0, 1.0, Color { a, ..look.fg });

        // The sweep: a bar per frame, the full height being 3 periods; one
        // past 1.5 (a missed vblank) in red; a gap ahead of the next one.
        rect(PAD_X, GRAPH_Y + GRAPH_H * 2.0 / 3.0, INNER, 1.0, if self.nevoa { look.sheet.line } else { Color { a: 0.10, ..look.fg } });
        let step = INNER / BARS as f32;
        let (bars, head) = s.meter.bars();
        let (full, late) = (s.meter.period() as f32 * 3.0, s.meter.late() as f32);
        for (i, &ms) in bars.iter().enumerate() {
            if ms <= 0.0 || (head..head + 3).contains(&i) {
                continue;
            }
            let h = ((ms / full).min(1.0) * GRAPH_H).max(1.0);
            let color = if ms > late { look.danger } else { Color { a: 0.38, ..look.fg } };
            rect(PAD_X + i as f32 * step, GRAPH_Y + GRAPH_H - h, (step - 1.0).max(1.0), h, color);
        }

        // Neutral while it keeps up, amber when it slips, red when it stutters.
        let fps_color = match stats {
            None => look.fg_subtle,
            Some(v) if v.fps >= self.hz * 0.95 => look.fg,
            Some(v) if v.fps >= self.hz * 0.75 => amber,
            Some(_) => look.danger,
        };
        let time_color = if stats.is_some_and(|v| v.missed > 0) { amber } else { look.fg };
        let shell_color = if s.shell_stalled().is_some() { amber } else { look.fg_subtle };
        let right = |line: &Line| CARD_W - PAD_X - line.min_width();
        let mut line = |line: &Line, x: f32, y: f32, color: Color| {
            renderer.fill_paragraph(line.raw(), Point::new(b.x + x, b.y + y), color, b);
        };
        line(&s.fps, PAD_X, BIG_Y, fps_color);
        // On the number's baseline.
        line(&s.unit, PAD_X + s.fps.min_width() + 4.0, BIG_Y + 13.0, look.fg_subtle);
        line(&s.screen, right(&s.screen), BIG_Y + 14.0, look.fg_subtle);
        line(&s.time, PAD_X, TIME_Y, time_color);
        line(&s.usage, PAD_X, USAGE_Y, look.fg_subtle);
        line(&s.shell, right(&s.shell), USAGE_Y, shell_color);
    }
}
