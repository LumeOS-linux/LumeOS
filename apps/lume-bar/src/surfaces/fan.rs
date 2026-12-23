//! The Fan + GPU island (FanIsland.qml): ThinkPad fan level picker, CPU
//! temperature / fan RPM readout, and amdgpu clock preference on AC.

use std::rc::Rc;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Subscription};
use cosmic::widget::{self, container, svg, text};
use lume_shell_core::fan;
use lume_ui::shell::row::hover_gate;

use super::bluetooth::spinner_svg as spinner;
use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface};
use crate::Look;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
/// One spoke step of the spinner (Spinner.qml: one turn per 900 ms).
const SPIN_STEP: Duration = Duration::from_millis(112);

const AUTORENEW_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 6v3l4-4-4-4v3c-4.42 0-8 3.58-8 8 0 1.57.46 3.03 1.24 4.26L6.7 14.8c-.45-.83-.7-1.79-.7-2.8 0-3.31 2.69-6 6-6zm6.76 1.74L17.3 9.2c.44.84.7 1.79.7 2.8 0 3.31-2.69 6-6 6v-3l-4 4 4 4v-3c4.42 0 8-3.58 8-8 0-1.57-.46-3.03-1.24-4.26z"/></svg>"##;
const ERROR_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm1 15h-2v-2h2v2zm0-4h-2V7h2v6z"/></svg>"##;

#[derive(Debug, Clone)]
pub enum Msg {
    Tick,
    Spin,
    Sample(u64, fan::FanInfo, fan::GpuInfo),
    SetFan(&'static str),
    FanDone(&'static str, Result<(), String>),
    SetGpu(&'static str),
    GpuDone(&'static str, Result<(), String>),
}

#[derive(Default)]
pub struct Fan {
    fan: fan::FanInfo,
    gpu: fan::GpuInfo,
    fan_pending: Option<&'static str>,
    fan_error: String,
    gpu_pending: Option<&'static str>,
    gpu_error: String,
    /// Bumped on write completion so an in-flight poll read cannot overwrite an optimistic pick.
    sample_gen: u64,
    /// The spinner's lead spoke, 0..8.
    spin: u8,
}

impl Fan {
    fn read_now(&self) -> Task<Msg> {
        let epoch = self.sample_gen;
        cosmic::task::future(async move {
            let (f, g) = tokio::task::spawn_blocking(|| (fan::read_fan(), fan::read_gpu()))
                .await
                .unwrap_or_default();
            Msg::Sample(epoch, f, g)
        })
    }

    fn errors_visible(&self) -> (bool, bool) {
        (
            !self.fan_error.is_empty() && self.fan_pending.is_none(),
            self.gpu.available && !self.gpu_error.is_empty() && self.gpu_pending.is_none(),
        )
    }
}

impl Surface for Fan {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_fan_island";
    const WIDTH: f32 = 300.0;
    const PLACEMENT: Placement = Placement::UnderPill;
    const SERVICES: &'static [&'static str] = &[];

    fn on_warm(&mut self, _shared: &Shared) -> Task<Msg> {
        self.read_now()
    }

    fn on_open(&mut self, _shared: &Shared, _: &Screen) -> Task<Msg> {
        self.fan_error.clear();
        self.gpu_error.clear();
        self.read_now()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let poll = cosmic::iced::time::every(POLL_INTERVAL).map(|_| Msg::Tick);
        // The spinner turns only while a helper runs.
        if self.fan_pending.is_some() || self.gpu_pending.is_some() {
            Subscription::batch([poll, cosmic::iced::time::every(SPIN_STEP).map(|_| Msg::Spin)])
        } else {
            poll
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        let before_err = self.errors_visible();
        let before_gpu = self.gpu.available;

        let task = match msg {
            Msg::Tick => self.read_now(),
            Msg::Spin => {
                self.spin = (self.spin + 1) % 8;
                Task::none()
            }
            Msg::Sample(epoch, f, g) => {
                if epoch >= self.sample_gen {
                    self.fan = f;
                    self.gpu = g;
                }
                Task::none()
            }
            Msg::SetFan(level) => {
                if self.fan_pending.is_some() {
                    return Task::none();
                }
                self.fan_pending = Some(level);
                self.fan_error.clear();
                cosmic::task::future(async move { Msg::FanDone(level, fan::set_fan(level).await) })
            }
            Msg::FanDone(level, res) => {
                self.fan_pending = None;
                match res {
                    Ok(()) => {
                        // Optimistic: keep the chosen row lit until the confirmation read lands.
                        self.fan.level = level.into();
                        self.fan_error.clear();
                        // Wake the bar's system sampler immediately so the topbar
                        // fan pill updates without waiting for the 10 s quiet tick.
                        lume_shell_core::system::refresh();
                    }
                    Err(e) => self.fan_error = e,
                }
                self.sample_gen += 1;
                self.read_now()
            }
            Msg::SetGpu(mode) => {
                if self.gpu_pending.is_some() {
                    return Task::none();
                }
                self.gpu_pending = Some(mode);
                self.gpu_error.clear();
                cosmic::task::future(async move { Msg::GpuDone(mode, fan::set_gpu(mode).await) })
            }
            Msg::GpuDone(mode, res) => {
                self.gpu_pending = None;
                match res {
                    Ok(()) => {
                        self.gpu.pref = mode.into();
                        self.gpu_error.clear();
                    }
                    Err(e) => self.gpu_error = e,
                }
                self.sample_gen += 1;
                self.read_now()
            }
        };

        if self.errors_visible() != before_err || self.gpu.available != before_gpu {
            cx.remeasure();
        }
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        if kit::nevoa() {
            return self.panel(look);
        }
        let mut col: Vec<Element<'a, Msg>> = Vec::new();

        let fan_header = if self.fan.temp_c > 0 {
            format!("Fan · {} RPM · CPU {} °C", self.fan.rpm, self.fan.temp_c)
        } else {
            format!("Fan · {} RPM", self.fan.rpm)
        };
        col.push(section_header(fan_header, look.fg_subtle, 2.0));

        let fan_busy = self.fan_pending.is_some();
        for (mode, icon, label, detail) in [
            ("auto", RowIcon::Autorenew, "Automatic", "EC follows the temperature"),
            ("4", RowIcon::Symbol("mode_fan"), "Medium", "level 4"),
            ("7", RowIcon::Symbol("mode_fan"), "High", "level 7"),
            ("full-speed", RowIcon::Symbol("mode_fan"), "Maximum", "full speed, loudest"),
        ] {
            col.push(option_row(
                look,
                icon,
                label,
                detail,
                self.fan.level == mode,
                self.fan_pending == Some(mode),
                fan_busy,
                Msg::SetFan(mode),
                self.spin,
            ));
        }

        if !self.fan_error.is_empty() && !fan_busy {
            col.push(error_row(look, &self.fan_error));
        }

        if self.gpu.available {
            col.push(section_divider(look));

            let mut gpu_header = String::from("GPU");
            if self.gpu.mhz > 0 {
                gpu_header.push_str(&format!(" · {} MHz", self.gpu.mhz));
            }
            gpu_header.push_str(if self.gpu.on_ac { " · on AC" } else { " · on battery" });
            col.push(section_header(gpu_header, look.fg_subtle, 0.0));

            let gpu_busy = self.gpu_pending.is_some();
            let held = self.gpu.pref == "high" && !self.gpu.on_ac;
            let high_detail = if held { "paused on battery" } else { "on AC only, automatic on battery" };

            for (mode, icon, label, detail) in [
                ("auto", RowIcon::Autorenew, "Automatic", "driver scales the clock"),
                ("high", RowIcon::Symbol("speed"), "Maximum", high_detail),
            ] {
                col.push(option_row(
                    look,
                    icon,
                    label,
                    detail,
                    self.gpu.pref == mode,
                    self.gpu_pending == Some(mode),
                    gpu_busy,
                    Msg::SetGpu(mode),
                    self.spin,
                ));
            }

            if !self.gpu_error.is_empty() && !gpu_busy {
                col.push(error_row(look, &self.gpu_error));
            }
        }

        hover_gate(container(widget::column::with_children(col).spacing(2)).padding(10).width(Length::Fill))
    }
}

impl Fan {
    /// The approved panel: the fan's level, and the graphics card's clock.
    fn panel<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let (fan, gpu) = (&self.fan, &self.gpu);
        let pick = |icon, name: &str, detail: &'static str, on: bool, waits: bool, busy: bool, say: Msg| {
            let ink = kit::disc_ink(look, on);
            let mark = match icon {
                RowIcon::Symbol(name) => kit::icon(name, 15.0, ink),
                RowIcon::Autorenew => inline_svg(AUTORENEW_SVG, 15.0, ink),
            };
            let row = kit::disc_row(look, mark, name.into()).detail(detail).on(on).height(42.0).on_press_maybe((!busy).then_some(say));
            if waits { row.trailing(spinner(14.0, look.fg_subtle, self.spin)).view() } else { row.view() }
        };
        let heat = if fan.temp_c > 0 { format!(" · CPU {} °C", fan.temp_c) } else { String::new() };
        let mut col = vec![kit::heading(look, format!("Fan · {} RPM{heat}", fan.rpm), None)];
        let busy = self.fan_pending.is_some();
        for (level, icon, name, detail) in [
            ("auto", RowIcon::Autorenew, "Automatic", "EC follows the temperature"),
            ("4", RowIcon::Symbol("mode_fan"), "Medium", "level 4"),
            ("7", RowIcon::Symbol("mode_fan"), "High", "level 7"),
            ("full-speed", RowIcon::Symbol("mode_fan"), "Maximum", "full speed, loudest"),
        ] {
            let waits = self.fan_pending == Some(level);
            col.push(pick(icon, name, detail, fan.level == level, waits, busy, Msg::SetFan(level)));
        }
        let (fan_failed, gpu_failed) = self.errors_visible();
        if fan_failed {
            col.push(failure(look, &self.fan_error));
        }
        if gpu.available {
            col.push(kit::rule(look));
            let clock = if gpu.mhz > 0 { format!(" · {} MHz", gpu.mhz) } else { String::new() };
            let power = if gpu.on_ac { "on AC" } else { "on battery" };
            col.push(kit::heading(look, format!("GPU{clock} · {power}"), None));
            let held = gpu.pref == "high" && !gpu.on_ac;
            let high = if held { "paused on battery" } else { "on AC only, automatic on battery" };
            let busy = self.gpu_pending.is_some();
            for (mode, icon, name, detail) in [
                ("auto", RowIcon::Autorenew, "Automatic", "driver scales the clock"),
                ("high", RowIcon::Symbol("speed"), "Maximum", high),
            ] {
                let waits = self.gpu_pending == Some(mode);
                col.push(pick(icon, name, detail, gpu.pref == mode, waits, busy, Msg::SetGpu(mode)));
            }
        }
        if gpu_failed {
            col.push(failure(look, &self.gpu_error));
        }
        let col = widget::column::with_children(col).padding(Padding { top: 8.0, bottom: 6.0, ..Padding::ZERO });
        hover_gate(col.width(Length::Fill))
    }
}

/// What went wrong, whole: it may be the command that is to be run.
fn failure<'a>(look: &Look, words: &'a str) -> Element<'a, Msg> {
    let words = lume_ui::text::styled(words, lume_ui::text::Style::Subheadline, false)
        .wrapping(Wrapping::WordOrGlyph)
        .class(cosmic::style::Text::Color(look.fg_subtle))
        .width(Length::Fill);
    let line = vec![inline_svg(ERROR_SVG, 13.0, look.fg_subtle), words.into()];
    container(widget::row::with_children(line).spacing(6).align_y(Alignment::Center))
        .padding(Padding { top: 4.0, right: kit::PAD, bottom: 2.0, left: kit::PAD })
        .width(Length::Fill)
        .into()
}

#[derive(Clone, Copy)]
enum RowIcon {
    Symbol(&'static str),
    Autorenew,
}

fn medium_font() -> cosmic::font::Font {
    cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() }
}

fn section_header<'a>(label: String, color: Color, top_pad: f32) -> Element<'a, Msg> {
    container(text(label).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).wrapping(Wrapping::None).class(cosmic::style::Text::Color(color)))
        .padding(Padding { top: top_pad, right: 0.0, bottom: 4.0, left: 8.0 })
        .into()
}

fn section_divider<'a>(look: &Look) -> Element<'a, Msg> {
    let color = look.card.divider;
    container(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(color.into()),
                ..Default::default()
            }))),
    )
    .width(Length::Fill)
    .height(11)
    .align_y(Alignment::Center)
    .padding([0, 8])
    .into()
}

#[allow(clippy::too_many_arguments)]
fn option_row<'a>(
    look: &Look,
    icon: RowIcon,
    label: &'static str,
    detail: &'static str,
    active: bool,
    pending: bool,
    busy: bool,
    on_pick: Msg,
    spin: u8,
) -> Element<'a, Msg> {
    let glyph_color = if active { Color::WHITE } else { look.fg };
    // On the popups' material the disc is the material's (`kit::disc`, as the Control Center's):
    // `look.pill` there is a light veil, and made opaque it was a white disc under a white glyph.
    let glass = look.glass.is_some();
    let disc_bg = if active { look.accent } else { Color { a: 1.0, ..look.pill } };
    let disc_edge = look.card.edge;
    let glyph: Element<'a, Msg> = match icon {
        RowIcon::Symbol(name) => kit::icon(name, 15.0, glyph_color),
        RowIcon::Autorenew => inline_svg(AUTORENEW_SVG, 15.0, glyph_color),
    };

    let disc = container(glyph)
        .width(28)
        .height(28)
        .center_x(28)
        .center_y(28)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            // On the glass the disc's relief is under it.
            background: (!glass).then(|| disc_bg.into()),
            border: Border {
                radius: 14.0.into(),
                width: if active || glass { 0.0 } else { 1.0 },
                color: if active || glass { Color::TRANSPARENT } else { disc_edge },
            },
            ..Default::default()
        })));
    let disc = kit::disc(look, 14.0, active.then_some(look.accent), disc);

    let labels = widget::column::with_children(vec![
        text(label)
            .size(lume_ui::text::px(13.0))
            .font(medium_font())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg))
            .width(Length::Fill)
            .into(),
        text(detail)
            .size(lume_ui::text::px(11.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .width(Length::Fill)
            .into(),
    ])
    .spacing(0)
    .width(Length::Fill);

    let trailing: Element<'a, Msg> = if pending {
        spinner_svg(look.fg_subtle, spin)
    } else {
        widget::Space::new().width(14).height(14).into()
    };

    let content = widget::row::with_children(vec![
        disc.into(),
        widget::Space::new().width(10).into(),
        labels.into(),
        widget::Space::new().width(6).into(),
        container(trailing).width(14).height(14).center_x(14).center_y(14).into(),
    ])
    .align_y(Alignment::Center);

    let button = widget::button::custom(
        container(content)
            .padding(Padding { top: 0.0, right: 10.0, bottom: 0.0, left: 6.0 })
            .height(42)
            .width(Length::Fill)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(0)
    .class(kit::bare_button(look.fg, 9.0))
    .on_press_maybe((!busy).then_some(on_pick));
    kit::row_veil(look, button, 9.0).enabled(!busy).into()
}

fn error_row<'a>(look: &Look, msg: &'a str) -> Element<'a, Msg> {
    container(
        widget::row::with_children(vec![
            inline_svg(ERROR_SVG, 13.0, look.fg_subtle),
            // Whole: it may be the command that is to be run.
            text(msg)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::WordOrGlyph)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .width(Length::Fill)
                .into(),
        ])
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding(Padding { top: 2.0, right: 0.0, bottom: 0.0, left: 4.0 })
    .width(Length::Fill)
    .into()
}

fn inline_svg<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// The 8-spoke activity indicator (Spinner.qml, 14 px); `lead` is the
/// brightest spoke.
fn spinner_svg<'a>(color: Color, lead: u8) -> Element<'a, Msg> {
    let [r, g, b, _] = color.into_rgba8();
    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    let mut spokes = String::new();
    for i in 0..8u32 {
        let angle = i * 45;
        let lag = (8 + lead as u32 - i) % 8;
        let opacity = 1.0 - lag as f32 * (0.8 / 7.0);
        spokes.push_str(&format!(
            r#"<rect x="5.95" y="0.28" width="2.1" height="4.34" rx="1.05" fill="{hex}" fill-opacity="{opacity:.3}" transform="rotate({angle} 7 7)"/>"#
        ));
    }
    let doc = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14" viewBox="0 0 14 14">{spokes}</svg>"#
    );
    svg(svg::Handle::from_memory(doc.into_bytes())).width(14).height(14).into()
}
