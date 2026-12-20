//! Applications (ApplicationsPage.qml): the installed apps with a search,
//! a link to Default Apps, and per app a detail view (icon, name, Launch)
//! with the file types it declares and which of them it opens by default.

use std::collections::HashMap;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Border, Color, Length, Shadow, Subscription, Task, mouse};
use cosmic::widget;

use super::Ctx;
use crate::sections::Section;
use crate::icons::glyph;
use crate::widgets::{self, DARK_CARD_SURFACE, badge, card_pad, card_raw, fill, group, label, page, text, text_button};
use lume_settings_core::apps::{self, DesktopEntry};

pub struct Page {
    entries: Vec<DesktopEntry>,
    loaded: bool,
    icons: HashMap<String, widget::icon::Handle>,
    query: String,
    selected: Option<String>,
    /// The selected app's declared types and their default app ids.
    defaults: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(Vec<DesktopEntry>),
    Query(String),
    Open(String),
    Back,
    GotoDefaults,
    Launch,
    Defaults(HashMap<String, String>),
    SetDefault(String),
    Done,
}

fn read() -> Task<Msg> {
    Task::future(async { Msg::Read(tokio::task::spawn_blocking(apps::entries).await.unwrap_or_default()) })
}

fn unique_mimes(e: &DesktopEntry) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in &e.mime_types {
        if !out.contains(m) {
            out.push(m.clone());
        }
    }
    out
}

fn read_defaults(mimes: Vec<String>) -> Task<Msg> {
    Task::future(async move {
        let map = tokio::task::spawn_blocking(move || mimes.into_iter().map(|m| (apps::default_for(&m), m)).map(|(d, m)| (m, d)).collect())
            .await
            .unwrap_or_default();
        Msg::Defaults(map)
    })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        let page = Page {
            entries: Vec::new(),
            loaded: false,
            icons: HashMap::new(),
            query: String::new(),
            selected: crate::profile::demo_app(),
            defaults: HashMap::new(),
        };
        (page, read())
    }

    /// Apps may have been installed or removed meanwhile.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    fn selected_entry(&self) -> Option<&DesktopEntry> {
        let id = self.selected.as_deref()?;
        self.entries.iter().find(|e| e.id == id)
    }

    fn icon(&self, name: &str) -> widget::icon::Handle {
        self.icons.get(name).cloned().unwrap_or_else(|| crate::icons::app_icon(name))
    }

    pub fn update(&mut self, msg: Msg, ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(entries) => {
                for e in &entries {
                    if !self.icons.contains_key(&e.icon) {
                        self.icons.insert(e.icon.clone(), crate::icons::app_icon(&e.icon));
                    }
                }
                self.entries = entries;
                self.loaded = true;
                if let Some(e) = self.selected_entry() {
                    return read_defaults(unique_mimes(e));
                }
            }
            Msg::Query(q) => self.query = q,
            Msg::Open(id) => {
                self.selected = Some(id);
                self.defaults.clear();
                if let Some(e) = self.selected_entry() {
                    return read_defaults(unique_mimes(e));
                }
            }
            Msg::Back => self.selected = None,
            Msg::GotoDefaults => ctx.goto = Some(Section::Defaults),
            Msg::Launch => {
                if let Some(e) = self.selected_entry().cloned() {
                    std::thread::spawn(move || {
                        if let Err(err) = apps::launch(&e) {
                            log::warn!("launch {}: {err}", e.id);
                        }
                    });
                }
            }
            Msg::Defaults(map) => self.defaults = map,
            Msg::SetDefault(mime) => {
                let Some(id) = self.selected.clone() else { return Task::none() };
                self.defaults.insert(mime.clone(), id.clone());
                return Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = apps::set_default(&mime, &id) {
                            log::warn!("default for {mime}: {e}");
                        }
                    })
                    .await;
                    Msg::Done
                });
            }
            Msg::Done => {}
        }
        Task::none()
    }

    pub fn view<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        match self.selected_entry() {
            Some(e) => self.detail(e, ctx),
            None => self.list(ctx),
        }
    }

    fn list<'a>(&'a self, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let q = self.query.trim().to_lowercase();
        let shown: Vec<&DesktopEntry> = self
            .entries
            .iter()
            .filter(|e| {
                q.is_empty()
                    || e.name.to_lowercase().contains(&q)
                    || e.id.to_lowercase().contains(&q)
                    || e.generic_name.to_lowercase().contains(&q)
                    || e.comment.to_lowercase().contains(&q)
            })
            .collect();

        let search = widgets::search_field("Search applications", &self.query, Msg::Query, look);

        let chevron = || glyph::<Msg>("chevron_right", 16.0, look.fg_subtle);
        let about_defaults = widget::column::with_children(vec![
            label("Default Apps", 13.0, look.fg),
            label("Choose which apps open links, files and media", 11.0, look.fg_subtle),
        ])
        .spacing(1);
        let defaults_link = widget::mouse_area(card_raw(
            widget::row::with_children(vec![
                widget::container(about_defaults).width(Length::Fill).clip(true).into(),
                chevron(),
            ])
            .spacing(10)
            .align_y(Alignment::Center)
            // 1 px low: the QML's 31 px of text overflow its 28 px slot downwards.
            .padding([2, 0, 0, 0])
            .height(54),
            look,
        ))
        .interaction(mouse::Interaction::Pointer)
        .on_press(Msg::GotoDefaults);

        let title = if shown.is_empty() { "Installed".to_string() } else { format!("Installed · {}", shown.len()) };
        let list: Element<'a, Msg> = if shown.is_empty() {
            let t = if !self.loaded { "Loading…" } else { "No applications match the search" };
            widget::container(label(t, 12.0, look.fg_subtle)).center_x(Length::Fill).padding([12, 0]).into()
        } else {
            let hover = look.control_hover;
            let fg = look.fg;
            let row_style = move |bg: Option<Color>| {
                widgets::flat_button_style(
                    bg,
                    fg,
                    Border { radius: 9.0.into(), ..Default::default() }, // Theme.radiusRow
                    Shadow::default(),
                )
            };
            let mut col = widget::column::with_capacity(shown.len() * 2);
            for (i, e) in shown.into_iter().enumerate() {
                let sub = if e.generic_name.is_empty() { e.comment.as_str() } else { e.generic_name.as_str() };
                let mut names = widget::column::with_capacity(2).push(label(e.name.as_str(), 13.0, look.fg));
                if !sub.is_empty() {
                    names = names.push(label(sub, 11.0, look.fg_subtle));
                }
                let row = widget::row::with_children(vec![
                    widget::icon::icon(self.icon(&e.icon)).size(24).into(),
                    widget::container(names).width(Length::Fill).clip(true).into(),
                    chevron(),
                ])
                .spacing(10)
                .padding([0, 6])
                .align_y(Alignment::Center);
                // 45 px a row: the divider's pixel (blank above the first) and 44 px.
                col = col.push(fill(if i == 0 { Color::TRANSPARENT } else { look.row_divider }, Length::Fill, 1)).push(
                    widgets::flat_button(widget::container(row).center_y(44).width(Length::Fill))
                        .width(Length::Fill)
                        .on_press(Msg::Open(e.id.clone()))
                        .class(widgets::flat_button_class(move |status| match status {
                            cosmic::iced::widget::button::Status::Active | cosmic::iced::widget::button::Status::Disabled => {
                                row_style(None)
                            }
                            cosmic::iced::widget::button::Status::Hovered | cosmic::iced::widget::button::Status::Pressed => {
                                row_style(Some(hover))
                            }
                        })),
                );
            }
            col.into()
        };

        page(vec![
            search,
            defaults_link.into(),
            widget::column::with_children(vec![
                widgets::group_title_owned(title, look),
                card_pad(list, 14.0, look),
            ])
            .spacing(10)
            .padding([0, 0, 8, 0])
            .into(),
        ])
    }

    fn detail<'a>(&'a self, e: &'a DesktopEntry, ctx: &'a Ctx) -> Element<'a, Msg> {
        let look = &ctx.look;
        let back = widget::mouse_area(
            widget::row::with_children(vec![
                glyph("chevron_left", 14.0, look.fg_subtle),
                label("Applications", 13.0, look.fg_subtle),
            ])
            .spacing(4)
            .height(24)
            .align_y(Alignment::Center),
        )
        .interaction(mouse::Interaction::Pointer)
        .on_press(Msg::Back);

        let generic = if e.generic_name.is_empty() { e.comment.as_str() } else { e.generic_name.as_str() };
        // The desktop file's name, as the QML's ids are.
        let file = format!("{}.desktop", e.id);
        let sub = if generic.is_empty() { file } else { format!("{generic} · {file}") };
        let head = card_raw(
            widget::container(
                widget::row::with_children(vec![
                    widget::icon::icon(self.icon(&e.icon)).size(48).into(),
                    widget::column::with_children(vec![
                        text::<Msg>(e.name.as_str(), 18.0, look.fg, Weight::Semibold).wrapping(Wrapping::None).into(),
                        text::<Msg>(sub, 11.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None).into(),
                    ])
                    .spacing(2)
                    .width(Length::Fill)
                    .into(),
                    text_button("Launch").surface(DARK_CARD_SURFACE).view(Some(Msg::Launch), look),
                ])
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding([13, 0]),
            look,
        );

        let mimes = unique_mimes(e);
        let types: Element<'a, Msg> = if mimes.is_empty() {
            widget::container(label("This app doesn't declare any file types", 12.0, look.fg_subtle))
                .center_x(Length::Fill)
                .padding([8, 0])
                .into()
        } else {
            let mut col = widget::column::with_capacity(mimes.len() * 2);
            for (i, m) in mimes.into_iter().enumerate() {
                if i > 0 {
                    col = col.push(fill(look.row_divider, Length::Fill, 1));
                }
                let is_default = self.defaults.get(&m).is_some_and(|d| *d == e.id);
                let suffix: Element<'a, Msg> = if is_default {
                    badge("Default", 7.0, 20.0, 1.0, look)
                } else {
                    text_button("Set as default").surface(DARK_CARD_SURFACE).view(Some(Msg::SetDefault(m.clone())), look)
                };
                col = col.push(
                    widget::row::with_children(vec![
                        widget::container(label(m, 13.0, look.fg)).width(Length::Fill).clip(true).into(),
                        suffix,
                    ])
                    .spacing(10)
                    .height(44)
                    .align_y(Alignment::Center),
                );
            }
            col.into()
        };

        page(vec![
            widget::container(back).padding([6, 0, 0, 0]).into(),
            head,
            widget::container(group("Opens these file types", card_pad(types, 14.0, look), look)).padding([0, 0, 8, 0]).into(),
        ])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
