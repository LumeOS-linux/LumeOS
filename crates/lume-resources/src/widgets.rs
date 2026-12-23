//! UI component builders for the resources view (ports of `MetricTile.qml`,
//! `CoreStrip.qml`, `MemoryBreakdown.qml`, `PillGrid.qml`, `SensorGrid.qml`,
//! `GpuSummary.qml`, `SearchField.qml`, `EmptyState.qml`, `Chip.qml`,
//! `EndButton.qml`, `AppRow.qml`, `ProcRow.qml`, and `ResourcesView.qml` footer).

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, overlay};
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::widget::Stack;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, Event, Font, Length, Padding, Rectangle, Shadow, Size, Vector, keyboard, mouse, window};
use cosmic::widget::{self, container, mouse_area, text};
use lume_shell_core::procmon::{self, Group, Snapshot, Step, Window, app_id_of, display_name, windows_of};
use lume_ui::palette;
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::button::{self, Kind, button};
use lume_ui::text::Style;
use lume_ui::tokens;

use crate::canvas::{self, MemSegment, SparkSeries};
use crate::fmt::{self, GIB, MIB};
use crate::history::{History, cpu_temp, mem_gib, mem_ratio};
use crate::icons::{self, AppIcon, AppIconCache};
use crate::list::{
    ProcEntry, RowEntry, Smoother, Tab, can_end_proc, end_button_label, level_of, row_subtitle, share_of,
    value_text,
};
use crate::theme::{ACCENT_INK, Colors};
use crate::{Config, Msg};

/// Corner radius of header tiles (`Services.Theme.radiusGroup = 12`).
const TILE_RADIUS: f32 = 12.0;
/// Sparkline band height at the bottom of each header tile (`MetricTile.qml`: `22`).
const GRAPH_HEIGHT: f32 = 22.0;
/// What a tile says with nothing read.
const NOT_READ: &str = "–";
/// Corner radius of app rows (`Services.Theme.radiusSelection = 9`).
const ROW_RADIUS: f32 = 9.0;
/// Corner radius of process rows and controls (`Services.Theme.radiusCtl = 7`).
const CTL_RADIUS: f32 = 7.0;

/// Heights of what is round at its ends: a reading, a chip.
const PILL_HEIGHT: f32 = 34.0;
const CHIP_HEIGHT: f32 = 22.0;

/// Qt's text as the QML draws it: Medium unless said otherwise
/// (`common/Theme.qml` font.weight), on a line of the face's own height.
fn face(weight: Weight) -> Font {
    Font { weight, ..cosmic::font::default() }
}

/// The height Qt gives a line of Adwaita Sans at `px`: ascent and descent
/// (1984 and 494 of 2048 units), each rounded. iced's 1.3 is 1-2 px taller.
pub(crate) fn line(px: f32) -> LineHeight {
    LineHeight::Absolute(((px * 1984.0 / 2048.0).round() + (px * 494.0 / 2048.0).round()).into())
}

/// `font` with figures of one width, so that a number that changes stays put.
fn figures(font: Font, colors: Colors) -> Font {
    if colors.nevoa { lume_ui::text::tabular(font) } else { font }
}

/// The default face (Medium).
pub(crate) fn medium() -> Font {
    face(Weight::Medium)
}

// ---------------------------------------------------------------------------
// Metric tiles row (ResourcesView.qml lines 421-482 + MetricTile.qml)
// ---------------------------------------------------------------------------

pub fn tiles_row<'a>(
    snap: &Snapshot,
    history: &'a History,
    tab: Tab,
    has_gpu: bool,
    config: &Config,
    colors: Colors,
) -> Element<'a, Msg> {
    let points = history.points();
    let span_ms = history.span_ms();

    let cpu_pct = (snap.cpu.clamp(0.0, 1.0) * 100.0).round() as u64;
    let cpu_sub = if snap.clocks.cpu_avg > 0 { fmt::ghz(snap.clocks.cpu_avg) } else { String::new() };
    let cpu_lvl = fmt::level(snap.cpu * 100.0, config.cpu_thresholds);

    let mem_r = mem_ratio(snap);
    let mem_pct = (mem_r * 100.0).round() as u64;
    let (used_gib, total_gib) = mem_gib(snap);
    let mem_sub = if snap.mem.total > 0 {
        format!("{used_gib:.1} of {total_gib:.1} GiB")
    } else {
        String::new()
    };
    let mem_lvl = fmt::level(mem_r * 100.0, config.memory_thresholds);

    let temp_c = cpu_temp(snap);
    let heat_val = if temp_c > 0.0 { format!("{}°", temp_c.round() as u64) } else { NOT_READ.to_string() };
    let mut heat_parts = Vec::with_capacity(2);
    if let Some(fan) = snap.fans.first() {
        heat_parts.push(if fan.rpm > 0 { format!("{} rpm", fan.rpm) } else { "fan off".to_string() });
    }
    if let Some(soc) = snap.power.soc {
        heat_parts.push(fmt::watts(soc));
    }
    let heat_sub = heat_parts.join(" · ");
    let heat_lvl = fmt::level(temp_c, config.temperature_thresholds);

    let mut tiles: Vec<Element<'a, Msg>> = Vec::with_capacity(4);
    tiles.push(metric_tile(
        "planner_review",
        "CPU",
        format!("{cpu_pct}%"),
        cpu_sub,
        cpu_lvl,
        tab == Tab::Cpu,
        points,
        SparkSeries::Cpu,
        span_ms,
        Tab::Cpu,
        colors,
    ));
    tiles.push(metric_tile(
        "memory_alt",
        "Memory",
        format!("{mem_pct}%"),
        mem_sub,
        mem_lvl,
        tab == Tab::Memory,
        points,
        SparkSeries::Memory,
        span_ms,
        Tab::Memory,
        colors,
    ));
    tiles.push(metric_tile(
        "thermostat",
        "Heat",
        heat_val,
        heat_sub,
        heat_lvl,
        tab == Tab::Heat,
        points,
        SparkSeries::Heat,
        span_ms,
        Tab::Heat,
        colors,
    ));

    if has_gpu {
        let gpu_val = match snap.gpu.busy {
            Some(b) => format!("{}%", (b.clamp(0.0, 1.0) * 100.0).round() as u64),
            None => NOT_READ.to_string(),
        };
        let gpu_sub = if snap.gpu.vram_total > GIB {
            format!("VRAM {}", fmt::bytes(snap.gpu.vram))
        } else if snap.gpu.gtt_total > 0 {
            format!("GTT {}", fmt::bytes(snap.gpu.gtt))
        } else {
            String::new()
        };
        let gpu_lvl = fmt::level(snap.gpu.busy.unwrap_or(0.0) * 100.0, config.gpu_thresholds);
        tiles.push(metric_tile(
            "developer_board",
            "GPU",
            gpu_val,
            gpu_sub,
            gpu_lvl,
            tab == Tab::Gpu,
            points,
            SparkSeries::Gpu,
            span_ms,
            Tab::Gpu,
            colors,
        ));
    }

    widget::row::with_children(tiles).spacing(8).width(Length::Fill).into()
}

#[allow(clippy::too_many_arguments)]
fn metric_tile<'a>(
    icon_name: &'static str,
    label: &'static str,
    value: String,
    sub: String,
    level: u8,
    selected: bool,
    points: &'a [crate::history::SamplePoint],
    series: SparkSeries,
    span_ms: f64,
    target_tab: Tab,
    colors: Colors,
) -> Element<'a, Msg> {
    let base_bg = if selected { colors.tile_selected } else { colors.card };
    let hover_bg = if selected { colors.tile_selected_hover } else { colors.tile_hover };
    let radius = colors.radius(TILE_RADIUS);
    let pressed_bg = if selected { colors.tile_selected_pressed } else { colors.tile_pressed };
    let (edge, hover_edge) = (colors.cc_edge(base_bg), colors.cc_edge(hover_bg));

    // With nothing read (no sensor), the new look has no line for it.
    let points = if colors.nevoa && value == NOT_READ { &[] } else { points };
    let graph = container(canvas::sparkline(
        points,
        series,
        span_ms,
        colors.severity(level),
        if colors.nevoa { [0.12; 2] } else { [0.18, 0.0] },
        radius,
        GRAPH_HEIGHT,
        colors.nevoa,
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Vertical::Bottom);

    let value_px = if colors.nevoa { Style::Title2.size() } else { 18.0 };
    let header = widget::row::with_children(vec![
        icons::symbol(icon_name, 18.0, colors.fg),
        container(
            text(label)
                .size(12)
                .line_height(line(12.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(colors.fg)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    ])
    .spacing(5)
    .align_y(Alignment::Center);

    let body = container(
        widget::column::with_children(vec![
            header.into(),
            widget::Space::new().height(Length::Fill).into(),
            text(value)
                .size(value_px)
                .line_height(line(value_px))
                .font(figures(cosmic::font::semibold(), colors))
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(colors.fg))
                .into(),
            container(
                text(sub)
                    .size(11)
                    .line_height(line(11.0))
                    .font(medium())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(colors.quiet(colors.fg_subtle, pressed_bg))),
            )
            .width(Length::Fill)
            .clip(true)
            .into(),
            widget::Space::new().height(Length::Fill).into(),
        ])
        .spacing(0)
        .height(Length::Fill)
        .width(Length::Fill),
    )
    .padding(Padding { top: 7.0, right: 8.0, bottom: GRAPH_HEIGHT, left: 8.0 })
    .width(Length::Fill)
    .height(Length::Fill);

    let content = Stack::new().push(graph).push(body).width(Length::Fill).height(Length::Fixed(96.0));

    let make_style = move |bg: Color, border_color: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = radius.into();
        s.border_width = 1.0;
        s.border_color = border_color;
        s.text_color = Some(colors.fg);
        s.icon_color = Some(colors.fg);
        s
    };

    let tile = widget::button::custom(content)
        .width(Length::Fill)
        .height(Length::Fixed(96.0))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(base_bg, edge)),
            disabled: Box::new(move |_| make_style(base_bg, edge)),
            hovered: Box::new(move |_, _| make_style(hover_bg, hover_edge)),
            pressed: Box::new(move |_, _| make_style(pressed_bg, hover_edge)),
        })
        .on_press(Msg::SelectTab(target_tab));
    if colors.nevoa {
        // The plate is the button's, which answers the pointer: only its line is the relief's.
        let line = colors.card_relief(Color::TRANSPARENT);
        return container(relief(tile, line, radius)).width(Length::FillPortion(1)).into();
    }
    let shadow = soft_shadow(colors);
    container(tile)
        .width(Length::FillPortion(1))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(base_bg.into()),
            border: Border { radius: TILE_RADIUS.into(), ..Default::default() },
            shadow,
            ..Default::default()
        })))
        .into()
}

// ---------------------------------------------------------------------------
// Summary block (fixed height 136 px, hidden before snap.ready)
// ---------------------------------------------------------------------------

pub fn summary_block<'a>(
    snap: &'a Snapshot,
    tab: Tab,
    config: &Config,
    free_cache_running: bool,
    colors: Colors,
) -> Element<'a, Msg> {
    if !snap.ready {
        return widget::Space::new().width(Length::Fill).height(Length::Fixed(136.0)).into();
    }

    let inner: Element<'a, Msg> = match tab {
        Tab::Cpu => core_strip(snap, config, colors),
        Tab::Memory => memory_breakdown(snap, config, free_cache_running, colors),
        Tab::Heat => sensor_grid(snap, colors),
        Tab::Gpu => gpu_summary(snap, colors),
    };

    container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(136.0))
        .clip(true)
        .into()
}

/// CPU view summary (`CoreStrip.qml`).
fn core_strip<'a>(snap: &'a Snapshot, config: &Config, colors: Colors) -> Element<'a, Msg> {
    let mut parts: Vec<String> = vec![fmt::plural(snap.cores.len() as u64, "thread", "threads")];
    if snap.clocks.cpu_avg > 0 {
        let mut clk = fmt::ghz(snap.clocks.cpu_avg);
        if snap.clocks.cpu_max > 0 {
            clk.push_str(" / ");
            clk.push_str(&fmt::ghz(snap.clocks.cpu_max));
        }
        parts.push(clk);
    }
    if !snap.load.is_empty() {
        let loads: Vec<String> = snap.load.iter().map(|v| format!("{v:.1}")).collect();
        parts.push(format!("load {}", loads.join(" ")));
    }
    let quiet = parts.join("  ·  ");

    widget::column::with_children(vec![
        canvas::core_strip_bars(&snap.cores, config.cpu_thresholds, colors),
        container(
            text(quiet)
                .size(11)
                .line_height(line(11.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(colors.fg_subtle)),
        )
        .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 2.0 })
        .width(Length::Fill)
        .clip(true)
        .into(),
    ])
    .spacing(10)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/// Memory view summary (`MemoryBreakdown.qml`).
fn memory_breakdown<'a>(
    snap: &Snapshot,
    config: &Config,
    free_cache_running: bool,
    colors: Colors,
) -> Element<'a, Msg> {
    let m = &snap.mem;
    let total = m.total.max(1);
    let avail = m.available.min(total);
    let pressure = fmt::level((1.0 - avail as f64 / total as f64) * 100.0, [85.0, 90.0, 96.0]);

    // translucent in the QML: the bar's parts lie on its plate, the legend's
    // dots on the view's ground
    let on = |base: Color| -> [(&str, &str, u64, Color); 7] { [
        ("apps", "Apps", m.apps, colors.severity(pressure)),
        ("gpu", "GPU", m.gpu, colors.mixed(base, colors.accent, 0.55)),
        ("gpuPool", "GPU cache", m.gpu_pool, colors.mixed(base, colors.accent, 0.30)),
        ("shared", "Shared", m.shared, colors.overlay(base, 0.34)),
        ("kernel", "Kernel", m.kernel, colors.overlay(base, 0.22)),
        ("zram", "zram (compressed)", m.zram, colors.overlay(base, 0.14)),
        ("cache", "Other", m.cache, colors.overlay(base, 0.08)),
    ] };
    let parts = on(colors.card);

    let segments: Vec<MemSegment> = parts.iter().map(|(_, _, value, color)| MemSegment { value: *value, color: *color }).collect();
    let shadow = soft_shadow(colors);
    let bar = container(canvas::memory_bar(segments, total, if colors.nevoa { colors.track_core } else { colors.card }, colors.cc_edge(colors.card)))
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: (!colors.nevoa).then_some(colors.card.into()),
            border: Border { radius: 7.0.into(), ..Default::default() },
            shadow,
            ..Default::default()
        })));

    let can_free = config.free_cache && m.gpu_pool >= 256 * MIB;

    let mut legend_entries: Vec<(&str, &str, u64, Color, bool)> = on(colors.surface)
        .iter()
        .map(|&(k, l, v, c)| (k, l, v, c, false))
        .collect();
    legend_entries.push(("free", "Available", m.available, colors.surface_higher, true));

    // 2 columns × 4 rows (`MemoryBreakdown.qml` lines 100-165).
    let mut grid_rows: Vec<Element<'a, Msg>> = Vec::with_capacity(4);
    for (i, pair) in legend_entries.chunks(2).enumerate() {
        let mut row_items: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
        for &(key, label, value, dot_color, is_free) in pair {
            let dot_border = if is_free { 1.0 } else { 0.0 };
            let dot = container(widget::Space::new())
                .width(8)
                .height(8)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(dot_color.into()),
                    border: Border { radius: 4.0.into(), width: dot_border, color: colors.outline },
                    ..Default::default()
                })));

            let mut cells: Vec<Element<'a, Msg>> = vec![
                dot.into(),
                container(
                    text(label)
                        .size(12)
                        .line_height(line(12.0))
                        .font(medium())
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(colors.fg_subtle)),
                )
                .width(Length::Fill)
                .clip(true)
                .into(),
            ];

            if key == "gpuPool" && can_free {
                cells.push(free_cache_button(free_cache_running, colors));
            }

            cells.push(
                text(fmt::bytes(value))
                    .size(12)
                    .line_height(line(12.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(colors.fg))
                    .into(),
            );

            row_items.push(
                container(widget::row::with_children(cells).spacing(6).align_y(Alignment::Center))
                    .width(Length::FillPortion(1))
                    .height(20)
                    .align_y(Vertical::Center)
                    .into(),
            );
        }
        grid_rows.push(
            widget::row::with_children(row_items)
                .spacing(14)
                .width(Length::Fill)
                .into(),
        );
        // 2 px, but the block is 2 px short of its 136 with the chips: Qt's
        // layout takes them out of the first and the last gap.
        if i < 3 {
            grid_rows.push(widget::Space::new().height(if i == 1 { 2 } else { 1 }).into());
        }
    }
    let legend = widget::column::with_children(grid_rows).spacing(0).width(Length::Fill);

    // Swap & memory pressure chips (`MemoryBreakdown.qml` lines 167-192).
    let mut chip_row: Vec<Element<'a, Msg>> = Vec::new();
    if m.swap_total > 0 {
        let swap_text = if m.swap_used > 0 {
            format!("Swap {} → {} in zram", fmt::bytes(m.swap_used), fmt::bytes(m.zram))
        } else {
            "Swap empty".to_string()
        };
        let high_swap = m.swap_used as f64 >= 0.95 * m.swap_total as f64;
        let tint = if high_swap { colors.danger_soft } else { colors.card };
        chip_row.push(chip("swap_horiz", swap_text, colors.fg, tint, colors));
    }
    if snap.psi.memory_some >= 0.5 {
        let psi_text = format!("Waiting on memory {}%", snap.psi.memory_some.round() as u64);
        let tint = if snap.psi.memory_some >= 10.0 { colors.danger_soft } else { colors.card };
        chip_row.push(chip("hourglass_top", psi_text, colors.fg, tint, colors));
    }

    let mut col: Vec<Element<'a, Msg>> = vec![bar.into(), legend.into()];
    if !chip_row.is_empty() {
        col.push(widget::row::with_children(chip_row).spacing(6).align_y(Alignment::Center).into());
    }

    widget::column::with_children(col).spacing(8).width(Length::Fill).into()
}

/// Compact "Free" button inside the GPU cache legend row (`MemoryBreakdown.qml` lines 132-155).
fn free_cache_button<'a>(busy: bool, colors: Colors) -> Element<'a, Msg> {
    if colors.nevoa {
        if busy {
            return canvas::spinner(12.0, colors.fg);
        }
        return button("Free", colors.look).size(button::Size::Tiny).on_press(Msg::FreeGpuCache).view();
    }
    let rest = colors.surface_higher;
    let hover = Colors::lighter(rest, if colors.dark { 1.18 } else { 0.94 });
    let press = colors.overlay(rest, 0.17);
    let edge = colors.cc_edge(rest);

    let make_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 9.0.into();
        s.border_width = 1.0;
        s.border_color = edge;
        s.text_color = Some(colors.fg);
        s.icon_color = Some(colors.fg);
        s
    };

    let inner: Element<'a, Msg> = if busy {
        container(canvas::spinner(12.0, colors.fg))
            .center_x(Length::Shrink)
            .center_y(Length::Fill)
            .into()
    } else {
        text("Free")
            .size(11)
            .line_height(line(11.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(colors.fg))
            .into()
    };

    widget::button::custom(
        container(inner)
            .padding([0, 7])
            .height(18)
            .center_y(18),
    )
    .padding(0)
    .height(18)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make_style(rest)),
        disabled: Box::new(move |_| make_style(rest)),
        hovered: Box::new(move |_, _| make_style(hover)),
        pressed: Box::new(move |_, _| make_style(press)),
    })
    .on_press_maybe((!busy).then_some(Msg::FreeGpuCache))
    .into()
}

/// Heat view summary (`SensorGrid.qml`).
fn sensor_grid<'a>(snap: &Snapshot, colors: Colors) -> Element<'a, Msg> {
    let mut pills: Vec<(&'static str, String, String)> = Vec::new();
    let cpu_t = cpu_temp(snap);
    if cpu_t > 0.0 {
        pills.push(("planner_review", "CPU".to_string(), format!("{}°", cpu_t.round() as u64)));
    }
    if let Some(g) = snap.temps.iter().find(|t| t.id == "gpu") {
        pills.push(("developer_board", "GPU".to_string(), format!("{}°", g.temp.round() as u64)));
    }
    for fan in &snap.fans {
        let val = if fan.rpm > 0 { format!("{} rpm", fan.rpm) } else { "Off".to_string() };
        pills.push(("mode_fan", fan.label.clone(), val));
    }
    if let Some(soc) = snap.power.soc {
        pills.push(("bolt", "Chip".to_string(), fmt::watts(soc)));
    }
    if snap.power.battery_status == "Discharging"
        && let Some(bat) = snap.power.battery
        && bat > 0.0
    {
        pills.push(("battery_full", "Battery".to_string(), fmt::watts(bat)));
    }
    pill_grid(pills, colors)
}

/// GPU view summary (`GpuSummary.qml`).
fn gpu_summary<'a>(snap: &Snapshot, colors: Colors) -> Element<'a, Msg> {
    let g = &snap.gpu;
    let mut pills: Vec<(&'static str, String, String)> = vec![(
        "developer_board",
        "Busy".to_string(),
        format!("{}%", (g.busy.unwrap_or(0.0).clamp(0.0, 1.0) * 100.0).round() as u64),
    )];
    if g.vram_total > 0 {
        pills.push((
            "memory_alt",
            "VRAM".to_string(),
            format!("{} / {}", fmt::bytes(g.vram), fmt::bytes(g.vram_total)),
        ));
    }
    if g.gtt_total > 0 {
        pills.push((
            "swap_horiz",
            "GTT".to_string(),
            format!("{} / {}", fmt::bytes(g.gtt), fmt::bytes(g.gtt_total)),
        ));
    }
    if snap.clocks.gpu > 0 {
        pills.push(("speed", "Clock".to_string(), fmt::ghz(snap.clocks.gpu)));
    }
    pill_grid(pills, colors)
}

/// 2- or 3-column reading pill grid (`PillGrid.qml`).
fn pill_grid<'a>(pills: Vec<(&'static str, String, String)>, colors: Colors) -> Element<'a, Msg> {
    let cols = if pills.len() > 4 { 3 } else { 2 };
    let edge = colors.cc_edge(colors.card);

    let mut rows: Vec<Element<'a, Msg>> = Vec::new();
    for chunk in pills.chunks(cols) {
        let mut items: Vec<Element<'a, Msg>> = Vec::with_capacity(cols);
        for (icon_name, label, value) in chunk {
            let content = widget::row::with_children(vec![
                icons::symbol(icon_name, 16.0, colors.fg_subtle),
                container(
                    text(label.clone())
                        .size(12)
                        .line_height(line(12.0))
                        .font(medium())
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(colors.fg_subtle)),
                )
                .width(Length::Fill)
                .clip(true)
                .into(),
                text(value.clone())
                    .size(12)
                    .line_height(line(12.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(colors.fg))
                    .into(),
            ])
            .spacing(6)
            .align_y(Alignment::Center);

            if colors.nevoa {
                let pill = container(content)
                    .padding(Padding { top: 0.0, right: 14.0, bottom: 0.0, left: 12.0 })
                    .width(Length::Fill)
                    .height(PILL_HEIGHT)
                    .align_y(Vertical::Center);
                items.push(container(relief(pill, colors.card_relief(colors.card), PILL_HEIGHT / 2.0)).width(Length::FillPortion(1)).into());
                continue;
            }
            items.push(
                container(content)
                    .padding(Padding { top: 0.0, right: 14.0, bottom: 0.0, left: 12.0 })
                    .width(Length::FillPortion(1))
                    .height(PILL_HEIGHT)
                    .align_y(Vertical::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(colors.card.into()),
                        border: Border { radius: (PILL_HEIGHT / 2.0).into(), width: 1.0, color: edge },
                        shadow: soft_shadow(colors),
                        ..Default::default()
                    })))
                    .into(),
            );
        }
        // Keep incomplete last rows aligned to the column grid.
        while items.len() < cols {
            items.push(widget::Space::new().width(Length::FillPortion(1)).height(PILL_HEIGHT).into());
        }
        rows.push(widget::row::with_children(items).spacing(6).width(Length::Fill).into());
    }
    rows.push(widget::Space::new().height(Length::Fill).into());

    widget::column::with_children(rows)
        .spacing(6)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

// ---------------------------------------------------------------------------
// Search field (ResourcesView.qml lines 515-574 + SearchField.qml)
// ---------------------------------------------------------------------------

pub fn search_field<'a>(
    id: widget::Id,
    value: &'a str,
    group_count: u32,
    colors: Colors,
) -> Element<'a, Msg> {
    let placeholder = if group_count > 0 {
        format!("Search {}", fmt::plural(u64::from(group_count), "app", "apps"))
    } else {
        "Search apps".to_string()
    };

    let set = &tokens::now().field;
    let height = if colors.nevoa { set.height } else { 28.0 };
    let input = widget::text_input::inline_input(placeholder, value)
        .id(id)
        .on_input(Msg::SearchInput)
        .on_submit(|_| Msg::SearchSubmit)
        .on_tab(Msg::CycleTab(1))
        .size(13.0)
        .font(face(Weight::Normal))
        .style(search_style(colors))
        .padding(0)
        .width(Length::Fill);

    let row = widget::row::with_children(vec![
        icons::symbol("search", 18.0, colors.fg_subtle),
        input.into(),
    ])
    .spacing(10)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let inner = mouse_area(
        container(row)
            .padding(Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 14.0 })
            .width(Length::Fill)
            .height(height)
            .align_y(Vertical::Center),
    )
    .on_press(Msg::FocusSearch);
    let look = &colors.look.control;

    Element::new(SearchBox {
        content: inner.into(),
        bg: if colors.nevoa { look.fill } else { colors.card },
        edge: if colors.nevoa { look.line } else { colors.cc_edge(colors.card) },
        accent: colors.accent,
        height,
        focus_w: if colors.nevoa { set.focus_w } else { 1.0 },
        radius: if colors.nevoa { set.radius } else { ROW_RADIUS },
        shadow: soft_shadow(colors),
    })
}

/// The field's own text (`SearchField.qml`): no box of its own, a faint
/// placeholder, the selection in the soft accent.
fn search_style(colors: Colors) -> cosmic::style::TextInput {
    let look = move |_: &cosmic::Theme| cosmic::widget::text_input::Appearance {
        background: Color::TRANSPARENT.into(),
        border_radius: 0.0.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: colors.fg_subtle,
        placeholder_color: if colors.nevoa { colors.fg_subtle } else { colors.fg_faint },
        selected_text_color: if colors.nevoa { colors.look.control.on_accent } else { colors.fg },
        icon_color: None,
        text_color: Some(colors.fg),
        selected_fill: colors.accent_soft,
    };
    cosmic::style::TextInput::Custom {
        active: Box::new(look),
        error: Box::new(look),
        hovered: Box::new(look),
        focused: Box::new(look),
        disabled: Box::new(look),
    }
}

/// `MetricTile.qml` and `ResourcesView.qml` (search): the light shadow under
/// the tiles and the search field (offset 1, blur 4, 7 %; 20 % in dark).
fn soft_shadow(colors: Colors) -> Shadow {
    if colors.nevoa {
        return Shadow::default();
    }
    Shadow {
        color: Color::from_rgba(0.0, 0.0, 6.0 / 255.0, if colors.dark { 0.20 } else { 0.07 }),
        offset: Vector::new(0.0, 1.0),
        blur_radius: 4.0,
    }
}

/// Rounded search box (`SearchField.qml` + `ResourcesView.qml` focus ring):
/// flat `colors.card` fill and a 1 px border that switches to `colors.accent`
/// whenever the inner `text_input` holds keyboard focus.
struct SearchBox<'a, M> {
    content: Element<'a, M>,
    bg: Color,
    edge: Color,
    accent: Color,
    height: f32,
    focus_w: f32,
    radius: f32,
    shadow: Shadow,
}

#[derive(Default)]
struct SearchBoxState {
    focused: bool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for SearchBox<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SearchBoxState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SearchBoxState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size { width: Length::Fill, height: Length::Fixed(self.height) }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &cosmic::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<SearchBoxState>();
        let had_ime = shell.input_method().is_enabled();

        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );

        let now_focused = match event {
            Event::Window(window::Event::RedrawRequested(_)) => {
                !had_ime && shell.input_method().is_enabled()
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                cursor.is_over(layout.bounds())
            }
            _ => {
                if !had_ime && shell.input_method().is_enabled() {
                    true
                } else {
                    state.focused
                }
            }
        };
        // Escape only lets the field's focus go (the input itself does that):
        // captured, so a host can tell that press from one meant for the view.
        if state.focused
            && matches!(
                event,
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                })
            )
        {
            shell.capture_event();
        }
        if state.focused != now_focused {
            state.focused = now_focused;
            shell.request_redraw();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<SearchBoxState>();
        let bounds = layout.bounds();
        let (width, color) = if state.focused { (self.focus_w, self.accent) } else { (1.0, self.edge) };
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border { radius: self.radius.into(), width, color },
                shadow: self.shadow,
                ..renderer::Quad::default()
            },
            Background::Color(self.bg),
        );
        self.content
            .as_widget()
            .draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

// ---------------------------------------------------------------------------
// Empty / Loading states (ResourcesView.qml lines 619-648 + EmptyState.qml)
// ---------------------------------------------------------------------------

pub fn loading_state<'a>(list_height: f32, colors: Colors) -> Element<'a, Msg> {
    let inner = widget::column::with_children(vec![
        canvas::spinner(22.0, colors.accent),
        text("Reading processes…")
            .size(12)
            .line_height(line(12.0))
            .font(medium())
            .class(cosmic::style::Text::Color(colors.fg_subtle))
            .into(),
    ])
    .spacing(10)
    .align_x(Alignment::Center);

    container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(list_height))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(list_height))
        .into()
}

pub fn empty_state<'a>(
    error: &'a str,
    search_text: &'a str,
    list_height: f32,
    colors: Colors,
) -> Element<'a, Msg> {
    let is_err = !error.is_empty();
    let icon_name = if is_err { "error" } else { "search" };
    let title = if is_err {
        error.to_string()
    } else {
        let q = fmt::truncate_ellipsis(search_text.trim(), 28);
        format!("No app matches “{q}”")
    };
    let detail = if is_err {
        "Close the panel and open it again to retry"
    } else {
        "Search looks at app names, commands and PIDs"
    };

    let title_px = if colors.nevoa { Style::Headline.size() } else { 14.0 };
    let disc = container(icons::symbol(icon_name, 28.0, colors.fg_subtle))
        .width(56)
        .height(56)
        .center_x(56)
        .center_y(56)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(colors.surface_high.into()),
            border: Border { radius: 28.0.into(), ..Default::default() },
            ..Default::default()
        })));

    let texts = widget::column::with_children(vec![
        text(title)
            .size(title_px)
            .line_height(line(title_px))
            .font(cosmic::font::semibold())
            .class(cosmic::style::Text::Color(colors.fg))
            .align_x(Horizontal::Center)
            .into(),
        container(
            text(detail)
                .size(12)
                .line_height(line(12.0))
                .font(medium())
                .class(cosmic::style::Text::Color(colors.fg_subtle))
                .align_x(Horizontal::Center),
        )
        .max_width(280)
        .into(),
    ])
    .spacing(2)
    .align_x(Alignment::Center);

    let block = widget::column::with_children(vec![disc.into(), texts.into()])
        .spacing(10)
        .align_x(Alignment::Center);

    container(block)
        .width(Length::Fill)
        .height(Length::Fixed(list_height))
        .center_x(Length::Fill)
        .center_y(Length::Fixed(list_height))
        .into()
}

// ---------------------------------------------------------------------------
// Chip (Chip.qml)
// ---------------------------------------------------------------------------

pub fn chip<'a>(
    icon_name: &'static str,
    label: String,
    ink: Color,
    tint: Color,
    colors: Colors,
) -> Element<'a, Msg> {
    let icon_color = if colors.nevoa { ink } else { palette::over(tint, ink, 0.8) };
    let edge = if colors.nevoa { Color::TRANSPARENT } else { colors.outline };
    let content = widget::row::with_children(vec![
        icons::symbol(icon_name, 14.0, icon_color),
        text(label)
            .size(11)
            .line_height(line(11.0))
            .font(medium())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(ink))
            .into(),
    ])
    .spacing(4)
    .align_y(Alignment::Center);

    let chip = container(content).padding([0, 8]).height(CHIP_HEIGHT).align_y(Vertical::Center);
    if colors.nevoa {
        return relief(chip, Relief { wire: Color::TRANSPARENT, ..colors.card_relief(tint) }, CHIP_HEIGHT / 2.0).into();
    }
    chip
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(tint.into()),
            border: Border { radius: (CHIP_HEIGHT / 2.0).into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

// ---------------------------------------------------------------------------
// EndButton (EndButton.qml)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn end_button<'a>(
    target_key: String,
    step: Option<Step>,
    armed: bool,
    stuck: bool,
    small: bool,
    hovered_btn: bool,
    on_click: Msg,
    base_bg: Color,
    colors: Colors,
) -> Element<'a, Msg> {
    let busy = step.is_none();
    let strong = step == Some(Step::Kill);
    let pill = !busy && (armed || stuck);
    let size = if small { 26.0 } else { 30.0 };
    let icon_sz = if small { 14.0 } else { 16.0 };

    if pill && colors.nevoa {
        // Full red only where the next press forces it.
        let button = button(end_button_label(step, armed), colors.look)
            .icon(icons::control(if strong { "bolt_fill" } else { "close" }))
            .kind(if armed && strong { Kind::Danger } else { Kind::Stop })
            .size(if small { button::Size::Tiny } else { button::Size::Small })
            .on_press(on_click);
        let key = target_key.clone();
        return mouse_area(button.view())
            .on_enter(Msg::EndHoverEnter(key))
            .on_exit(Msg::EndHoverExit(target_key))
            .into();
    }

    let bg_rest = if armed && strong {
        Some(colors.danger)
    } else if pill {
        Some(palette::over(base_bg, colors.danger, if colors.dark { 0.14 } else { 0.10 }))
    } else {
        None
    };
    let bg_hover = if armed && strong {
        Colors::lighter(colors.danger, 1.08)
    } else if colors.nevoa {
        colors.look.control.fill
    } else {
        palette::over(base_bg, colors.danger, 0.26)
    };
    let bg_press = if colors.nevoa { colors.look.control.fill_2 } else { palette::over(base_bg, colors.danger, 0.36) };

    let icon_ink = if armed && strong {
        ACCENT_INK
    } else if hovered_btn || pill {
        colors.danger
    } else {
        colors.fg_subtle
    };
    let text_ink = if armed && strong { ACCENT_INK } else { colors.fg };

    let mut content_items: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
    if busy {
        content_items.push(canvas::spinner(if small { 12.0 } else { 14.0 }, colors.fg_subtle));
    } else {
        let icon_name = if strong { "bolt_fill" } else { "close" };
        content_items.push(icons::symbol(icon_name, icon_sz, icon_ink));
        if pill {
            content_items.push(
                text(end_button_label(step, armed))
                    .size(12)
                    .line_height(line(12.0))
                    .font(cosmic::font::semibold())
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(text_ink))
                    .into(),
            );
        }
    }

    let inner = widget::row::with_children(content_items)
        .spacing(4)
        .align_y(Alignment::Center);

    let content_box = if pill {
        container(inner)
            .padding([0, 11])
            .height(size)
            .center_y(size)
    } else {
        container(inner)
            .width(size)
            .height(size)
            .center_x(size)
            .center_y(size)
    };

    let make_style = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = (size / 2.0).into();
        s.text_color = Some(text_ink);
        s.icon_color = Some(icon_ink);
        s
    };

    let btn = widget::button::custom(content_box)
        .padding(0)
        .height(size)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(bg_rest)),
            disabled: Box::new(move |_| make_style(bg_rest)),
            hovered: Box::new(move |_, _| make_style(Some(bg_hover))),
            pressed: Box::new(move |_, _| make_style(Some(bg_press))),
        })
        .on_press_maybe((!busy).then_some(on_click));

    let k_enter = target_key.clone();
    mouse_area(btn)
        .on_enter(Msg::EndHoverEnter(k_enter))
        .on_exit(Msg::EndHoverExit(target_key))
        .into()
}

// ---------------------------------------------------------------------------
// AppRow & ProcRow (AppRow.qml + ProcRow.qml)
// ---------------------------------------------------------------------------

pub struct AppRowViewState<'a> {
    pub entry: &'a RowEntry,
    pub snap: &'a Snapshot,
    pub windows: &'a [Window],
    pub tab: Tab,
    pub smoother: &'a Smoother,
    pub scale_max: f64,
    pub mem_total: u64,
    pub expanded: bool,
    pub current: bool,
    pub hovered: bool,
    pub armed_key: Option<&'a str>,
    pub hovered_proc: Option<&'a str>,
    pub hovered_end: Option<&'a str>,
    pub proc_rows: &'a [ProcEntry],
    pub win_row: bool,
    pub icon_cache: &'a AppIconCache,
    pub colors: Colors,
}

pub fn app_row<'a>(st: AppRowViewState<'a>) -> Element<'a, Msg> {
    let g = &st.entry.group;
    let colors = st.colors;
    let gone = st.entry.gone;
    let ending = st.snap.ending.get(&g.key);
    let step = if gone || !g.killable { None } else { st.snap.next_step(g, st.windows) };
    let armed = st.armed_key == Some(g.key.as_str());
    let wins = if gone { Vec::new() } else { windows_of(g, st.windows) };

    let row_bg = if st.expanded {
        colors.inset_bg
    } else if st.hovered || st.current {
        colors.row_veil
    } else {
        colors.surface
    };

    let fg = if gone { colors.dim_over(row_bg, colors.fg) } else { colors.fg };
    let quiet = |ink: Color| if gone { colors.dim_over(row_bg, ink) } else { colors.quiet(ink, row_bg) };
    let (fg_subtle, fg_faint) = (quiet(colors.fg_subtle), quiet(colors.fg_faint));

    // App icon (28 × 28) or kind fallback glyph (18 px).
    let app_id = app_id_of(g, st.windows);
    let icon_widget: Element<'a, Msg> = match st.icon_cache.get(&app_id) {
        Some(AppIcon::Svg(h)) => widget::svg(h.clone()).width(28).height(28).into(),
        Some(AppIcon::Raster(h)) => widget::image(h.clone()).width(28).height(28).into(),
        None => icons::symbol(icons::kind_fallback(g.kind), 18.0, fg_subtle),
    };
    let icon_box = container(icon_widget).width(28).height(28).center_x(28).center_y(28);

    // Name + subtitle.
    let name_text = display_name(g, st.windows);
    let sub_text = row_subtitle(st.entry, st.snap, st.windows, st.tab, st.smoother);
    let mut sub_row_items: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
    if !gone && ending.is_none() && !g.killable {
        sub_row_items.push(icons::symbol("f7_lock", 11.0, fg_faint));
    }
    sub_row_items.push(
        container(
            text(sub_text)
                .size(11)
                .line_height(line(11.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg_subtle)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    );

    let title_col = widget::column::with_children(vec![
        container(
            text(name_text)
                .size(13)
                .line_height(line(13.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(fg)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
        widget::row::with_children(sub_row_items)
            .spacing(4)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into(),
    ])
    .spacing(1)
    .width(Length::Fill);

    // Right-hand value + 64 × 4 share bar.
    let val_str = value_text(st.entry, st.tab, st.smoother);
    let share = share_of(st.entry, st.tab, st.smoother, st.scale_max);
    let bar_fill_w = if share > 0.004 { (64.0 * share as f32).max(3.0).min(64.0) } else { 0.0 };
    let bar_color = {
        let base = colors.severity(level_of(st.entry, st.tab, st.smoother, st.mem_total));
        if gone { colors.dim_over(row_bg, base) } else { base }
    };
    let track_bg = if colors.nevoa { colors.track_core } else { colors.overlay(row_bg, 0.08) };
    let bar = container(
        container(widget::Space::new())
            .width(Length::Fixed(bar_fill_w))
            .height(4)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: (bar_fill_w > 0.0).then_some(bar_color.into()),
                border: Border { radius: 2.0.into(), ..Default::default() },
                ..Default::default()
            }))),
    )
    .width(64)
    .height(4)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(track_bg.into()),
        border: Border { radius: 2.0.into(), ..Default::default() },
        ..Default::default()
    })));

    let value_col = widget::column::with_children(vec![
        text(val_str)
            .size(12)
            .line_height(line(12.0))
            .font(figures(cosmic::font::semibold(), colors))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(fg_subtle))
            .into(),
        bar.into(),
    ])
    .spacing(5)
    .align_x(Alignment::End);

    // Clickable left+value band (toggles expanded drawer; sibling of EndButton so
    // clicks on EndButton never accidentally toggle expansion).
    let head_left = widget::row::with_children(vec![icon_box.into(), title_col.into(), value_col.into()])
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);

    let key_toggle = g.key.clone();
    let head_clickable: Element<'a, Msg> = if !gone || st.expanded {
        mouse_area(
            container(head_left)
                .height(52)
                .align_y(Vertical::Center)
                .width(Length::Fill),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(Msg::ToggleExpand(key_toggle))
        .into()
    } else {
        container(head_left)
            .height(52)
            .align_y(Vertical::Center)
            .width(Length::Fill)
            .into()
    };

    // End button slot (min width 30 px so value column never shifts on hover).
    let show_end = !gone
        && g.killable
        && (st.hovered || st.current || armed || st.expanded || ending.is_some());
    let end_slot: Element<'a, Msg> = if show_end {
        let on_click = if armed {
            Msg::ConfirmEndGroup(g.key.clone())
        } else {
            Msg::Arm(g.key.clone())
        };
        end_button(
            g.key.clone(),
            step,
            armed,
            ending.is_some_and(|e| e.stuck),
            false,
            st.hovered_end == Some(g.key.as_str()),
            on_click,
            row_bg,
            colors,
        )
    } else {
        widget::Space::new().width(30).height(30).into()
    };

    let header = container(
        widget::row::with_children(vec![head_clickable, end_slot])
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding([0, 8])
    .height(52)
    .width(Length::Fill);

    let mut row_col: Vec<Element<'a, Msg>> = vec![header.into()];

    if st.expanded {
        row_col.push(expanded_drawer(
            g,
            gone,
            &wins,
            st.snap,
            st.tab,
            st.smoother,
            st.entry,
            st.armed_key,
            st.hovered_proc,
            st.hovered_end,
            st.proc_rows,
            st.win_row,
            colors,
        ));
    }

    let bg_opt = if st.expanded || st.hovered || st.current { Some(row_bg) } else { None };
    let border_w = if st.expanded { 1.0 } else { 0.0 };
    let card = container(widget::column::with_children(row_col).spacing(0).width(Length::Fill))
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: bg_opt.map(Background::Color),
            border: Border {
                radius: colors.radius(ROW_RADIUS).into(),
                width: border_w,
                color: colors.outline,
            },
            ..Default::default()
        })));

    let key_enter = g.key.clone();
    let key_exit = g.key.clone();
    mouse_area(card)
        .on_enter(Msg::RowHoverEnter(key_enter))
        .on_exit(Msg::RowHoverExit(key_exit))
        .into()
}

#[allow(clippy::too_many_arguments)]
fn expanded_drawer<'a>(
    g: &'a Group,
    group_gone: bool,
    wins: &[&Window],
    snap: &'a Snapshot,
    tab: Tab,
    smoother: &'a Smoother,
    entry: &'a RowEntry,
    armed_key: Option<&'a str>,
    hovered_proc: Option<&'a str>,
    hovered_end: Option<&'a str>,
    proc_rows: &'a [ProcEntry],
    win_row: bool,
    colors: Colors,
) -> Element<'a, Msg> {
    let mut drawer_items: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
    // the chips' translucent outline lies on the inset here
    let colors = if colors.nevoa { colors } else { Colors { outline: colors.overlay(colors.inset_bg, 0.14), ..colors } };

    // 1. Metadata chips (`AppRow.qml` lines 440-492).
    let mut chips: Vec<Element<'a, Msg>> = Vec::with_capacity(7);
    if g.root_pid > 0 {
        chips.push(chip("tag", format!("PID {}", g.root_pid), colors.fg, colors.card, colors));
    }
    if !g.root_name.is_empty() {
        chips.push(chip("terminal", format!("via {}", g.root_name), colors.fg, colors.card, colors));
    }
    chips.push(chip(
        "deployed_code",
        format!(
            "{} · {}",
            fmt::plural(u64::from(g.count), "process", "processes"),
            fmt::plural(u64::from(g.threads), "thread", "threads")
        ),
        colors.fg,
        colors.card,
        colors,
    ));
    chips.push(chip(
        "speed",
        format!("CPU {}", fmt::pct(smoother.cpu_of(entry))),
        colors.fg,
        colors.card,
        colors,
    ));
    chips.push(chip("memory_alt", format!("RAM {}", fmt::bytes(g.ram)), colors.fg, colors.card, colors));
    if g.swap >= MIB {
        chips.push(chip("swap_horiz", format!("Swap {}", fmt::bytes(g.swap)), colors.fg, colors.card, colors));
    }
    let gpu_share = smoother.gpu_of(entry);
    if gpu_share >= 0.005 || g.gpu_mem >= MIB {
        let mut gpu_txt = format!("GPU {}", fmt::pct(gpu_share));
        if g.gpu_mem >= MIB {
            gpu_txt.push_str(" · ");
            gpu_txt.push_str(&fmt::bytes(g.gpu_mem));
        }
        chips.push(chip("developer_board", gpu_txt, colors.fg, colors.card, colors));
    }

    drawer_items.push(
        container(widget::flex_row(chips).row_spacing(6).column_spacing(6))
            .padding(Padding { top: 0.0, right: 10.0, bottom: 0.0, left: 46.0 })
            .width(Length::Fill)
            .into(),
    );

    // 2. "Show window" button (`AppRow.qml` lines 493-508).
    if win_row
        && let Some(first) = wins.first()
    {
        let label = if wins.len() > 1 {
            format!("Show window ({})", wins.len())
        } else {
            "Show window".to_string()
        };
        let btn = show_window_button(label, first.address.clone(), colors);
        drawer_items.push(
            container(btn)
                .padding(Padding { top: 0.0, right: 10.0, bottom: 0.0, left: 46.0 })
                .width(Length::Fill)
                .into(),
        );
    }

    // 3. Process list (`AppRow.qml` lines 509-539 + `ProcRow.qml`).
    if !proc_rows.is_empty() {
        let live_procs = proc_rows.iter().filter(|p| !p.gone).count();
        let heading = if (g.count as usize) > live_procs {
            "Heaviest processes"
        } else {
            "Processes"
        };

        let mut proc_col: Vec<Element<'a, Msg>> = Vec::with_capacity(proc_rows.len() + 1);
        proc_col.push(
            container(
                text(heading)
                    .size(11)
                    .line_height(line(11.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(colors.fg_faint)),
            )
            .padding(Padding { top: 0.0, right: 0.0, bottom: 2.0, left: 8.0 })
            .into(),
        );

        for p_entry in proc_rows {
            proc_col.push(proc_row(
                p_entry,
                g,
                group_gone,
                snap,
                tab,
                armed_key,
                hovered_proc,
                hovered_end,
                colors,
            ));
        }

        drawer_items.push(
            container(widget::column::with_children(proc_col).spacing(0).width(Length::Fill))
                .padding(Padding { top: 0.0, right: 6.0, bottom: 6.0, left: 44.0 })
                .width(Length::Fill)
                .into(),
        );
    } else {
        // Breathing room at bottom when there are no sub-processes listed.
        drawer_items.push(widget::Space::new().height(6).into());
    }

    widget::column::with_children(drawer_items)
        .spacing(8)
        .width(Length::Fill)
        .into()
}

/// Compact neutral PillButton for "Show window" (`AppRow.qml` lines 499-504, `PillButton.qml`).
fn show_window_button<'a>(label: String, address: String, colors: Colors) -> Element<'a, Msg> {
    if colors.nevoa {
        return button(label, colors.look)
            .icon(icons::control("open_in_new"))
            .size(button::Size::Small)
            .on_press(Msg::ShowWindow(address))
            .view();
    }
    let rest = colors.surface_higher;
    let hover = Colors::lighter(rest, if colors.dark { 1.15 } else { 0.94 });
    let press = colors.overlay(rest, 0.17);

    let make_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 14.0.into();
        s.text_color = Some(colors.fg);
        s.icon_color = Some(colors.fg);
        s
    };

    let content = widget::row::with_children(vec![
        icons::symbol("open_in_new", 14.0, colors.fg),
        text(label)
            .size(13)
            .line_height(line(13.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(colors.fg))
            .into(),
    ])
    .spacing(6)
    .align_y(Alignment::Center);

    widget::button::custom(container(content).padding([0, 12]).height(28).align_y(Vertical::Center))
        .padding(0)
        .height(28)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(rest)),
            disabled: Box::new(move |_| make_style(rest)),
            hovered: Box::new(move |_, _| make_style(hover)),
            pressed: Box::new(move |_, _| make_style(press)),
        })
        .on_press(Msg::ShowWindow(address))
        .into()
}

/// One process row inside an expanded app drawer (`ProcRow.qml`).
#[allow(clippy::too_many_arguments)]
fn proc_row<'a>(
    p_entry: &'a ProcEntry,
    group: &'a Group,
    group_gone: bool,
    snap: &'a Snapshot,
    tab: Tab,
    armed_key: Option<&'a str>,
    hovered_proc: Option<&'a str>,
    hovered_end: Option<&'a str>,
    colors: Colors,
) -> Element<'a, Msg> {
    let p = &p_entry.proc;
    let ended = p_entry.gone;
    let pkey = procmon::proc_key(p);
    let ending = snap.ending.get(&pkey);
    let can_end = can_end_proc(p, ended, group, group_gone);
    let step = snap.next_process_step(p);
    let armed = armed_key == Some(pkey.as_str());
    let hovered = hovered_proc == Some(pkey.as_str());

    let hover_bg = colors.process_hover();
    let row_bg = colors.process_ground(hovered);
    let subtle = colors.quiet(colors.fg_subtle, row_bg);

    let dim = |c: Color| if ended { colors.dim_over(row_bg, c) } else { c };
    let name_color = dim(if ending.is_some() { subtle } else { colors.fg });
    let faint = dim(colors.quiet(colors.fg_faint, row_bg));
    let cpu_color = dim(if tab == Tab::Memory { subtle } else { colors.fg });
    let mem_color = dim(if tab == Tab::Memory { colors.fg } else { subtle });

    let mut cells: Vec<Element<'a, Msg>> = Vec::with_capacity(6);
    if p.protected || !p.mine || !group.killable {
        cells.push(icons::symbol("lock", 14.0, faint));
    }
    cells.push(
        container(
            text(&p.name)
                .size(12)
                .line_height(line(12.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(name_color)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    );
    cells.push(
        text(format!("PID {}", p.pid))
            .size(11)
            .line_height(line(11.0))
            .font(medium())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(faint))
            .into(),
    );
    cells.push(
        container(
            text(if ended { String::new() } else { fmt::pct(p.cpu) })
                .size(12)
                .line_height(line(12.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(cpu_color)),
        )
        .width(44)
        .align_x(Horizontal::Right)
        .into(),
    );
    cells.push(
        container(
            text(if ended { "Ended".to_string() } else { fmt::bytes(p.mem) })
                .size(12)
                .line_height(line(12.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(mem_color)),
        )
        .width(58)
        .align_x(Horizontal::Right)
        .into(),
    );

    let show_end = can_end && (hovered || armed || ending.is_some());
    let end_slot: Element<'a, Msg> = if show_end {
        let on_click = if armed {
            Msg::ConfirmEndProcess { group_key: group.key.clone(), proc_key: pkey.clone() }
        } else {
            Msg::Arm(pkey.clone())
        };
        end_button(
            pkey.clone(),
            step,
            armed,
            ending.is_some_and(|e| e.stuck),
            true,
            hovered_end == Some(pkey.as_str()),
            on_click,
            row_bg,
            colors,
        )
    } else {
        widget::Space::new().width(26).height(26).into()
    };
    cells.push(end_slot);

    let inner = container(
        widget::row::with_children(cells)
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
    )
    .padding(Padding { top: 0.0, right: 2.0, bottom: 0.0, left: 8.0 })
    .height(28)
    .width(Length::Fill)
    .align_y(Vertical::Center)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: hovered.then_some(hover_bg.into()),
        border: Border { radius: colors.radius(CTL_RADIUS).into(), ..Default::default() },
        ..Default::default()
    })));

    let key_enter = pkey.clone();
    mouse_area(inner)
        .on_enter(Msg::ProcHoverEnter(key_enter))
        .on_exit(Msg::ProcHoverExit(pkey))
        .into()
}

/// 1 px inset divider between adjacent non-highlighted app rows (`AppRow.qml` lines 275-289).
pub fn row_divider<'a>(visible: bool, colors: Colors) -> Element<'a, Msg> {
    let color = if visible { Some(colors.row_divider) } else { None };
    container(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: color.map(Background::Color),
                ..Default::default()
            }))),
    )
    .padding([0, 8])
    .width(Length::Fill)
    .height(2)
    // the gap's first pixel, as Qt rounds it: centred it blurs over both
    .align_y(Vertical::Top)
    .into()
}

// ---------------------------------------------------------------------------
// Footer (ResourcesView.qml lines 651-695 + components/TextButton.qml)
// ---------------------------------------------------------------------------

pub fn footer<'a>(
    snap: &Snapshot,
    status: &'a str,
    status_bad: bool,
    colors: Colors,
) -> Element<'a, Msg> {
    let icon_name = if !status.is_empty() {
        if status_bad { "error_fill" } else { "check_circle_fill" }
    } else if snap.dry_run {
        "science_fill"
    } else {
        "monitor_heart_fill"
    };

    let status_text = if !status.is_empty() {
        status.to_string()
    } else if snap.ready {
        let mut s = format!(
            "{} · {}",
            fmt::plural(u64::from(snap.group_count), "app", "apps"),
            fmt::plural(u64::from(snap.proc_count), "process", "processes")
        );
        if snap.dry_run {
            s.push_str(" · dry run");
        }
        s
    } else {
        String::new()
    };

    let mut row_items: Vec<Element<'a, Msg>> = vec![
        container(icons::symbol(icon_name, 16.0, colors.fg_subtle))
            .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 4.0 })
            .into(),
        container(
            text(status_text)
                .size(11)
                .line_height(line(11.0))
                .font(medium())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(colors.fg_subtle)),
        )
        .width(Length::Fill)
        .clip(true)
        .into(),
    ];

    row_items.push(monitor_app_button(colors));

    let hairline = container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(colors.outline.into()),
            ..Default::default()
        })));

    widget::column::with_children(vec![
        hairline.into(),
        widget::row::with_children(row_items)
            .spacing(6)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into(),
    ])
    .spacing(9)
    .width(Length::Fill)
    .into()
}

/// Settings-styled footer button (`Comp.TextButton { settingsStyle: true }`, 24 px tall, radius 7).
fn monitor_app_button<'a>(colors: Colors) -> Element<'a, Msg> {
    if colors.nevoa {
        return button("Open Monitor", colors.look)
            .icon(icons::control("arrow_up_right_square"))
            .size(button::Size::Tiny)
            .on_press(Msg::OpenMonitorApp)
            .view();
    }
    let (rest, hover, press, border_c) = if colors.dark {
        let r = Colors::lighter(colors.surface_high, 1.40);
        let h = Colors::lighter(colors.surface_high, 1.70);
        let p = Colors::lighter(colors.surface_high, 1.12);
        // `services/Theme.qml`: `controlBorder` (dark: white 10 %).
        let b = palette::over(r, Color::WHITE, 0.10);
        (r, h, p, b)
    } else {
        // `TextButton.qml` lines 50-56: white plate on light mode with `CcEdge`.
        let r = Color::WHITE;
        let h = Color::from_rgb(0.96, 0.96, 0.965);
        let p = Color::from_rgb(0.92, 0.92, 0.925);
        let b = colors.cc_edge(r);
        (r, h, p, b)
    };

    let make_style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = CTL_RADIUS.into();
        s.border_width = 1.0;
        s.border_color = border_c;
        s.text_color = Some(colors.fg);
        s.icon_color = Some(colors.fg);
        s
    };

    let content = widget::row::with_children(vec![
        text("Open Monitor")
            .size(11)
            .line_height(line(11.0))
            .font(cosmic::font::semibold())
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(colors.fg))
            .into(),
        icons::symbol("arrow_up_right_square", 12.0, colors.fg),
    ])
    .spacing(4)
    .align_y(Alignment::Center);

    widget::button::custom(container(content).padding([0, 10]).height(24).align_y(Vertical::Center))
        .padding(0)
        .height(24)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make_style(rest)),
            disabled: Box::new(move |_| make_style(rest)),
            hovered: Box::new(move |_, _| make_style(hover)),
            pressed: Box::new(move |_, _| make_style(press)),
        })
        .on_press(Msg::OpenMonitorApp)
        .into()
}
