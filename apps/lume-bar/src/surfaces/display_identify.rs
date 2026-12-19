// SPDX-License-Identifier: GPL-3.0-or-later
//! Visual display identification overlay (`lume_display_identify`).
//!
//! Triggered via shell IPC (`lume-bar msg identify show [seconds]`, e.g.
//! `"identify show 4"` from Settings → Displays). Maps one click-through
//! frosted-glass badge on every connected output displaying its giant `1`, `2`,
//! `3` numeral alongside model, connector, resolution, refresh rate, and scale
//! for `N` seconds. Zero cost at rest (no mapped layers when hidden).

use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::font::Weight;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{Anchor, Layer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Padding, Rectangle, Shadow, Vector};
use cosmic::widget::{self, container, text};
use lume_shell_core::{monitor_heuristics, monitors};

use super::{Geometry, Overlay, OverlayCx, Screen, Shared, kit};

const DEFAULT_DURATION_SECS: u64 = 4;
const MIN_DURATION_SECS: u64 = 1;
const MAX_DURATION_SECS: u64 = 15;
const CARD_W: u32 = 340;
const CARD_H: u32 = 224;

#[derive(Debug, Clone)]
pub enum Msg {
    Show(u64),
    Hide(u64),
    Close,
}

#[derive(Debug, Clone)]
struct IdentifyEntry {
    index: usize,
    name: String,
    label: String,
    width: i32,
    height: i32,
    refresh: f64,
    scale: f64,
    logical_w: i32,
    logical_h: i32,
    is_primary: bool,
}

/// Click-through per-output identification badge overlay.
#[derive(Default)]
pub struct DisplayIdentify {
    visible: bool,
    epoch: u64,
    entries: Vec<IdentifyEntry>,
}

impl DisplayIdentify {
    fn snapshot(&mut self, shared: &Shared<'_>) {
        let mut mons = shared.sv.hypr.monitors.clone();
        mons.sort_by(|a, b| (a.x, a.y, &a.name).cmp(&(b.x, b.y, &b.name)));
        let primary = monitor_heuristics::pick_primary_hypr_name(&mons).map(str::to_string);

        self.entries = mons
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let (lw, lh) = m.logical_size();
                let sc = monitors::snap_scale(m.scale);
                let friendly = monitors::label(&m.name, &m.make, &m.model, &m.description);
                let is_primary = primary.as_deref() == Some(m.name.as_str());
                IdentifyEntry {
                    index: i + 1,
                    name: m.name,
                    label: friendly,
                    width: m.width,
                    height: m.height,
                    refresh: m.refresh,
                    scale: sc,
                    logical_w: lw.round() as i32,
                    logical_h: lh.round() as i32,
                    is_primary,
                }
            })
            .collect();
    }
}

fn format_scale_badge(scale: f64) -> String {
    let thousandths = (scale * 1000.0).round() as i64;
    if thousandths % 10 != 0 && (scale * 8.0 - (scale * 8.0).round()).abs() < 1e-4 {
        format!("{}×", thousandths as f64 / 1000.0)
    } else {
        format!("{}×", (scale * 100.0).round() / 100.0)
    }
}

fn parse_show_secs(arg: &str) -> Option<u64> {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed == "show" {
        return Some(DEFAULT_DURATION_SECS);
    }
    if let Some(rest) = trimmed.strip_prefix("show") {
        let num = rest.trim();
        if num.is_empty() {
            return Some(DEFAULT_DURATION_SECS);
        }
        return Some(num.parse::<u64>().unwrap_or(DEFAULT_DURATION_SECS));
    }
    trimmed.parse::<u64>().ok()
}

impl Overlay for DisplayIdentify {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_display_identify";
    const LAYER: Layer = Layer::Overlay;
    const SERVICES: &'static [&'static str] = &["hypr"];

    fn view_affected_by(&self, changed: &'static str) -> bool {
        self.visible && changed == "hypr"
    }

    fn outputs(&self) -> Vec<String> {
        if !self.visible {
            return Vec::new();
        }
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    fn geometry(&self, _screen: &Screen) -> Geometry {
        Geometry {
            anchor: Anchor::empty(),
            margin: (0, 0, 0, 0),
            size: (CARD_W, CARD_H),
        }
    }

    /// Purely visual: 100% click-through on every output.
    fn input(&self, _output: &str) -> Vec<Rectangle> {
        Vec::new()
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "identify" {
            return None;
        }
        let arg = arg.trim();
        if arg == "hide" || arg == "close" {
            return Some(Msg::Close);
        }
        parse_show_secs(arg).map(Msg::Show)
    }

    fn on_services(&mut self, changed: &'static str, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        if self.visible && changed == "hypr" {
            self.snapshot(cx.shared);
        }
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut OverlayCx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Show(secs) => {
                let dur = secs.clamp(MIN_DURATION_SECS, MAX_DURATION_SECS);
                self.epoch = self.epoch.wrapping_add(1);
                let epoch = self.epoch;
                self.snapshot(cx.shared);
                self.visible = !self.entries.is_empty();
                if !self.visible {
                    return Task::none();
                }
                cosmic::task::future(async move {
                    tokio::time::sleep(Duration::from_secs(dur)).await;
                    Msg::Hide(epoch)
                })
            }
            Msg::Hide(epoch) => {
                if epoch == self.epoch {
                    self.visible = false;
                    self.entries.clear();
                }
                Task::none()
            }
            Msg::Close => {
                self.epoch = self.epoch.wrapping_add(1);
                self.visible = false;
                self.entries.clear();
                Task::none()
            }
        }
    }

    fn view<'a>(&'a self, output: &str, shared: &Shared<'a>) -> Element<'a, Msg> {
        let Some(entry) = self.entries.iter().find(|e| e.name == output) else {
            return widget::Space::new().into();
        };

        let look = kit::obsidian_popup_look(&shared.look, 1.0);
        let accent = shared.look.accent;
        let card_bg = Color::from_rgba(0.035, 0.042, 0.062, 0.90);
        let card_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.14);
        let card_shadow = Color::from_rgba(0.0, 0.0, 0.0, 0.56);

        let num_ring_bg = Color { a: 0.22, ..accent };
        let num_ring_edge = Color { a: 0.55, ..accent };
        let numeral = container(
            text(entry.index.to_string())
                .size(68.0)
                .font(Font { weight: Weight::Bold, ..cosmic::font::default() })
                .class(cosmic::style::Text::Color(Color::WHITE)),
        )
        .width(104.0)
        .height(104.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(num_ring_bg)),
            border: Border { radius: 28.0.into(), width: 1.5, color: num_ring_edge },
            ..Default::default()
        })));

        let conn_bg = Color::from_rgba(1.0, 1.0, 1.0, 0.11);
        let mut pills: Vec<Element<'a, Msg>> = vec![
            container(
                text(entry.name.clone())
                    .size(11.5)
                    .font(Font::MONOSPACE)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(Color::WHITE)),
            )
            .padding([3, 9])
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(conn_bg)),
                border: Border { radius: 999.0.into(), ..Default::default() },
                ..Default::default()
            })))
            .into(),
        ];

        if entry.is_primary {
            let p_bg = Color { a: 0.26, ..accent };
            pills.push(
                container(
                    text("Primary")
                        .size(11.0)
                        .font(Font { weight: Weight::Semibold, ..cosmic::font::default() })
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(accent)),
                )
                .padding([3, 9])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(p_bg)),
                    border: Border { radius: 999.0.into(), ..Default::default() },
                    ..Default::default()
                })))
                .into(),
            );
        }

        let title = text(entry.label.clone())
            .size(15.0)
            .font(Font { weight: Weight::Semibold, ..cosmic::font::default() })
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg));

        let hz = if entry.refresh.is_finite() && entry.refresh > 0.0 {
            format!("{:.0} Hz", entry.refresh.round())
        } else {
            "60 Hz".to_string()
        };
        let specs_line = format!(
            "{}×{} @ {hz} · {} ({}×{})",
            entry.width,
            entry.height,
            format_scale_badge(entry.scale),
            entry.logical_w,
            entry.logical_h,
        );
        let specs = text(specs_line)
            .size(11.5)
            .font(Font::MONOSPACE)
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg_subtle));

        let col = widget::column::with_children(vec![
            numeral.into(),
            widget::Space::new().height(4).into(),
            title.into(),
            widget::row::with_children(pills).spacing(6).align_y(Alignment::Center).into(),
            specs.into(),
        ])
        .spacing(5)
        .align_x(Alignment::Center);

        container(
            container(col)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding::from([16, 18]))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: 24.0.into(), width: 1.0, color: card_edge },
                    shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 12.0), blur_radius: 32.0 },
                    ..Default::default()
                }))),
        )
        .padding(8)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_parses_show_duration_and_close() {
        let ov = DisplayIdentify::default();
        assert!(matches!(ov.ipc("identify", "show 4"), Some(Msg::Show(4))));
        assert!(matches!(ov.ipc("identify", "show"), Some(Msg::Show(4))));
        assert!(matches!(ov.ipc("identify", "hide"), Some(Msg::Close)));
        assert!(matches!(ov.ipc("identify", "close"), Some(Msg::Close)));
        assert!(ov.ipc("other", "show 4").is_none());
    }
}
