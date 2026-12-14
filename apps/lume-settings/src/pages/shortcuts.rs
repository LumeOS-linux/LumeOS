//! Shortcuts (ShortcutsPage.qml): read-only list of Hyprland keybinds parsed
//! from `~/.config/hypr/config/keybinds.lua`, grouped by section with live
//! search and an action to open the file in the default editor.

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::{LineHeight, Wrapping};
use cosmic::iced::{Alignment, Font, Length, Subscription, Task};
use cosmic::widget;

use super::Ctx;
use crate::look::Look;
use crate::widgets::{self, group, page, text};
use lume_settings_core::keybinds::{self, Bind, BindGroup};

pub struct Page {
    groups: Vec<BindGroup>,
    query: String,
    loaded: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Vec<BindGroup>),
    Query(String),
    OpenEditor,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let groups = tokio::task::spawn_blocking(keybinds::read).await.unwrap_or_default();
        Msg::Read(groups)
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page { groups: Vec::new(), query: String::new(), loaded: false }, read())
    }

    /// Re-read on return in case the user edited keybinds.lua.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(groups) => {
                self.groups = groups;
                self.loaded = true;
            }
            Msg::Query(q) => self.query = q,
            Msg::OpenEditor => {
                std::thread::spawn(|| {
                    if let Err(err) = keybinds::open_in_editor() {
                        log::warn!("open keybinds.lua: {err}");
                    }
                });
            }
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let filtered = keybinds::filter(&self.groups, &self.query);

        // The page's "large" field and the button beside it: 28 px.
        let search = widgets::search_field_sized(
            "Search shortcuts",
            &self.query,
            Msg::Query,
            Some(Msg::Query(String::new())),
            28.0,
            look,
        );
        let open = widgets::text_button("Open keybinds.lua")
            .glyph("arrow_up_right_square")
            .filled()
            .height(28.0)
            .view(Some(Msg::OpenEditor), look);
        let toolbar = widget::row::with_children(vec![search, open])
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        let mut blocks: Vec<Element<'a, Msg>> = Vec::with_capacity(filtered.len() + 3);
        blocks.push(toolbar.into());

        for (title, binds) in &filtered {
            // Each row 7 px above and below its line, 2 px in; a divider
            // on top of all but the first, the card 14 px in.
            let mut col = widget::column::with_capacity(binds.len() * 2);
            for (i, b) in binds.iter().enumerate() {
                if i > 0 {
                    col = col.push(widgets::fill(look.row_divider, Length::Fill, 1));
                }
                col = col.push(bind_row(b, look));
            }
            blocks.push(group(title, widgets::card_pad(col.width(Length::Fill), 14.0, look), look));
        }

        if self.loaded && self.groups.is_empty() {
            blocks.push(empty_message("No keybinds found", look));
        } else if !self.query.is_empty() && filtered.is_empty() && !self.groups.is_empty() {
            blocks.push(empty_message("No results", look));
        }

        blocks.push(widget::Space::new().height(Length::Fixed(8.0)).into());
        page(blocks)
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}

fn bind_row<'a>(bind: &'a Bind, look: &Look) -> Element<'a, Msg> {
    let line = widgets::line_px(13.0);
    let keys = widget::container(
        widget::text(bind.keys.as_str())
            .size(13.0)
            .line_height(LineHeight::Absolute(line.into()))
            .font(Font::MONOSPACE)
            .class(cosmic::style::Text::Color(look.fg))
            .wrapping(Wrapping::None),
    )
    .width(Length::Fill)
    .clip(true);

    let mut right = widget::row::with_capacity(2).spacing(6).align_y(Alignment::Center);
    if bind.repeating {
        right = right.push(crate::icons::glyph("repeat", 12.0, look.fg_subtle));
    }
    right = right.push(text::<Msg>(format!("→  {}", bind.action), 13.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None));

    widget::row::with_children(vec![keys.into(), right.into()])
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .padding([7, 2])
        .into()
}

fn empty_message<'a>(msg: &'static str, look: &Look) -> Element<'a, Msg> {
    widget::container(text::<Msg>(msg, 13.0, look.fg_subtle, Weight::Normal))
        .center_x(Length::Fill)
        .padding([12, 0, 0, 0])
        .into()
}
