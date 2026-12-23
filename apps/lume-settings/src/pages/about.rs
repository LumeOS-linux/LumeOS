//! About (AboutPage.qml): the system and the hardware, and a button that
//! copies them as text. Read once per visit, off the UI thread.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{self, group, page, text, value_row};
use lume_settings_core::sysinfo::SysInfo;

pub struct Page {
    info: Option<SysInfo>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Box<SysInfo>),
    Copy,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let info = tokio::task::spawn_blocking(SysInfo::read).await.unwrap_or_default();
        Msg::Read(Box::new(info))
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page { info: None }, read())
    }

    /// The uptime moves: read again on every visit.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(info) => self.info = Some(*info),
            Msg::Copy => {
                if let Some(info) = &self.info {
                    return cosmic::iced::clipboard::write(info.as_text());
                }
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        static EMPTY: std::sync::LazyLock<SysInfo> = std::sync::LazyLock::new(SysInfo::default);
        let i = self.info.as_ref().unwrap_or(&EMPTY);
        let dash = |s: &'a str| if s.is_empty() { "—" } else { s };

        // In the new look the signs are seen in any accent.
        let sign = if widgets::nevoa() { widgets::chosen_ink(look) } else { look.accent };
        let heading = |icon: &'static str, title: &'a str, caption: &'a str| -> Element<'a, Msg> {
            let row = widget::row::with_children(vec![
                crate::icons::glyph(icon, 26.0, sign),
                widget::column::with_children(vec![
                    text::<Msg>(title, 15.0, look.fg, Weight::Semibold).into(),
                    text::<Msg>(caption, 11.0, look.fg_subtle, Weight::Normal).into(),
                ])
                .spacing(1)
                .into(),
            ])
            .spacing(12)
            .align_y(Alignment::Center);
            // In the new look its line grows with the letter.
            if widgets::nevoa() { row.into() } else { row.height(33).into() }
        };
        // The heading and the facts under it: lines of their own heights in the new look.
        let card = |rows: Vec<Element<'a, Msg>>, look: &Look| {
            if !widgets::nevoa() {
                return widgets::card_ruled(rows, 14.0, 10.0, look);
            }
            // The facts are read, not pressed: each as tall as its words and their room.
            let least = lume_ui::tokens::now().group.row_min_h;
            let line = |(i, row): (usize, Element<'a, Msg>)| widgets::line_least(widgets::words(row), if i == 0 { least } else { 0.0 });
            widgets::card_lines(rows.into_iter().enumerate().map(line).collect(), look)
        };

        // AboutPage: both cards are padded 14 with explicit hairlines between
        // rows 10 px apart (not the auto-divided SettingsCard rows).
        let system = card(
            vec![
                heading("computer", dash(&i.os_name), "Operating System"),
                value_row("Kernel", dash(&i.kernel), look),
                value_row("Window Manager", dash(&i.wm_version), look),
                value_row("Uptime", dash(&i.uptime), look),
            ],
            look,
        );

        let mut hw = vec![
            heading("memory", dash(&i.cpu_model), "Processor"),
            value_row("Cores", i.cores_text(), look),
            value_row("Memory", dash(&i.memory_total), look),
            value_row("Graphics", i.gpu_text(), look),
        ];
        let vram = i.vram_text();
        if !vram.is_empty() {
            hw.push(value_row("Video memory", vram, look));
        }
        if i.gpu_tflops() > 0.0 {
            hw.push(value_row("GPU compute", format!("{:.2} TFLOPS (FP32)", i.gpu_tflops()), look));
        }
        if let Some((s, m)) = i.cpu_bench() {
            hw.push(value_row("Geekbench 6", format!("{s} single-core · {m} multi-core"), look));
        }

        page(vec![
            crate::widgets::group_flush("System", system, look),
            group("Hardware", card(hw, look), look),
            crate::widgets::wide_accent_button("Copy system info", "doc_on_doc", self.info.as_ref().map(|_| Msg::Copy), look),
            widget::Space::new().height(Length::Fixed(8.0)).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
