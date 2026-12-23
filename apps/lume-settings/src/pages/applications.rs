//! Applications (ApplicationsPage.qml): the installed apps with a search,
//! a link to Default Apps, and per app a detail view (icon, name, Launch)
//! with the file types it declares and which of them it opens by default.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Subscription, Task, mouse};
use cosmic::widget;
use lume_ui::text::Style;
use lume_ui::virtual_list;

use super::{Ctx, PageScroll};
use crate::look::Look;
use crate::sections::Section;
use crate::icons::glyph;
use crate::widgets::{self, DARK_CARD_SURFACE, badge, card_pad, card_raw, fill, group, label, page, text, text_button};
use lume_settings_core::apps::{self, DesktopEntry};

/// Uniform row height inside the Installed card: 1 px divider (blank above row 0) + 44 px button.
const APP_ROW_H: f32 = 45.0;

/// The same in the look there is: in the new one a row of any card, its rule on it.
fn app_row_h() -> f32 {
    if widgets::nevoa() { lume_ui::tokens::now().group.row_min_h } else { APP_ROW_H }
}

pub struct Page {
    entries: Vec<DesktopEntry>,
    /// Indices into `entries` matching `query`, cached so scrolling never re-filters strings.
    filtered: Vec<usize>,
    loaded: bool,
    icons: HashMap<String, widget::icon::Handle>,
    query: String,
    selected: Option<String>,
    /// The selected app's declared types and their default app ids.
    defaults: HashMap<String, String>,
    list_state: virtual_list::State,
    /// Logical y-offset of the `VirtualList` inside `PAGE_SCROLL`.
    list_top: Rc<Cell<f32>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    #[cfg_attr(not(test), allow(dead_code))]
    Read(Vec<DesktopEntry>),
    ReadResolved(Vec<DesktopEntry>, HashMap<String, Option<PathBuf>>),
    Query(String),
    ListRange(virtual_list::Update),
    Open(String),
    Back,
    GotoDefaults,
    Launch,
    Defaults(HashMap<String, String>),
    SetDefault(String),
    Done,
}

fn read() -> Task<Msg> {
    Task::future(async {
        let (entries, icon_paths) = tokio::task::spawn_blocking(|| {
            let entries = apps::entries();
            let mut paths: HashMap<String, Option<PathBuf>> = HashMap::new();
            for e in &entries {
                if !paths.contains_key(&e.icon) {
                    paths.insert(e.icon.clone(), crate::icons::resolve_app_icon_path(&e.icon));
                }
            }
            (entries, paths)
        })
        .await
        .unwrap_or_default();
        Msg::ReadResolved(entries, icon_paths)
    })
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
            filtered: Vec::new(),
            loaded: false,
            icons: HashMap::new(),
            query: String::new(),
            selected: crate::profile::demo_app(),
            defaults: HashMap::new(),
            list_state: virtual_list::State::new(16),
            list_top: Rc::new(Cell::new(0.0)),
        };
        (page, read())
    }

    /// Apps may have been installed or removed meanwhile.
    pub fn shown(&mut self, ctx: &Ctx) -> Task<Msg> {
        self.sync_scroll(&ctx.page_scroll);
        read()
    }

    fn rebuild_filtered(&mut self) {
        let q = self.query.trim().to_lowercase();
        self.filtered.clear();
        self.filtered.extend(self.entries.iter().enumerate().filter_map(|(idx, e)| {
            let hit = q.is_empty()
                || e.name.to_lowercase().contains(&q)
                || e.id.to_lowercase().contains(&q)
                || e.generic_name.to_lowercase().contains(&q)
                || e.comment.to_lowercase().contains(&q);
            hit.then_some(idx)
        }));
    }

    fn sync_scroll(&mut self, scroll: &PageScroll) {
        let (_, vh) = scroll.get();
        if vh <= 0.0 {
            self.list_state.reset();
            return;
        }
        let count = self.filtered.len();
        let visible_y = scroll.past(self.list_top.get());
        let range = virtual_list::compute_range(count, app_row_h(), 0.0, 0.0, self.list_state.slack(), visible_y, vh);
        let pool_len = virtual_list::compute_pool_len(self.list_state.pool_len(), range.len(), self.list_state.slack());
        self.list_state.apply(virtual_list::Update { range, pool_len });
    }

    #[cfg(test)]
    pub(crate) fn visible_range(&self) -> virtual_list::Range {
        self.list_state.range(self.filtered.len())
    }

    #[cfg(test)]
    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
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
                self.rebuild_filtered();
                if let Some(e) = self.selected_entry() {
                    return read_defaults(unique_mimes(e));
                }
            }
            Msg::ReadResolved(entries, icon_paths) => {
                for (name, path) in icon_paths {
                    self.icons.entry(name).or_insert_with(|| crate::icons::handle_from_path(path));
                }
                self.entries = entries;
                self.loaded = true;
                self.rebuild_filtered();
                if let Some(e) = self.selected_entry() {
                    return read_defaults(unique_mimes(e));
                }
            }
            Msg::Query(q) => {
                self.query = q;
                self.rebuild_filtered();
                self.list_state.reset();
                self.sync_scroll(&ctx.page_scroll);
            }
            Msg::ListRange(update) => {
                self.list_state.apply(update);
            }
            Msg::Open(id) => {
                self.selected = Some(id);
                self.defaults.clear();
                if let Some(e) = self.selected_entry() {
                    return read_defaults(unique_mimes(e));
                }
            }
            Msg::Back => {
                self.selected = None;
                self.sync_scroll(&ctx.page_scroll);
            }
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

        let search = widgets::search_field("Search applications", &self.query, Msg::Query, look);
        if widgets::nevoa() {
            return self.new_list(search, look);
        }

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

        let count = self.filtered.len();
        let title = if count == 0 { "Installed".to_string() } else { format!("Installed · {count}") };
        let list: Element<'a, Msg> = if count == 0 {
            let t = if !self.loaded { "Loading…" } else { "No applications match the search" };
            widget::container(label(t, 12.0, look.fg_subtle)).center_x(Length::Fill).padding([12, 0]).into()
        } else {
            let hover = look.control_hover;
            let row_style = move |bg: Option<Color>| {
                let mut s = widget::button::Style::new();
                s.background = bg.map(Background::Color);
                s.border_radius = 9.0.into(); // Theme.radiusRow
                s
            };
            let vlist = virtual_list::virtual_list(&self.list_state, count, APP_ROW_H, Msg::ListRange, |i| {
                let e = &self.entries[self.filtered[i]];
                let sub = Self::about(e);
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
                let top: Element<'a, Msg> = if i == 0 {
                    widget::Space::new().width(Length::Fill).height(1).into()
                } else {
                    fill(look.row_divider, Length::Fill, 1)
                };
                // 45 px a row: the divider's pixel (blank above the first) and 44 px.
                let btn = widget::button::custom(widget::container(row).center_y(44).width(Length::Fill))
                    .padding(0)
                    .width(Length::Fill)
                    .on_press(Msg::Open(e.id.clone()))
                    .class(cosmic::style::Button::Custom {
                        active: Box::new(move |_, _| row_style(None)),
                        disabled: Box::new(move |_| row_style(None)),
                        hovered: Box::new(move |_, _| row_style(Some(hover))),
                        pressed: Box::new(move |_, _| row_style(Some(hover))),
                    });
                widget::column::with_children(vec![top, btn.into()])
                    .width(Length::Fill)
                    .height(APP_ROW_H)
                    .into()
            });
            widgets::bounds_y_spy(vlist.into(), self.list_top.clone())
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

    /// What is under an app's name.
    fn about(e: &DesktopEntry) -> &str {
        if e.generic_name.is_empty() { e.comment.as_str() } else { e.generic_name.as_str() }
    }

    fn new_list<'a>(&'a self, search: Element<'a, Msg>, look: &Look) -> Element<'a, Msg> {
        let chevron = || glyph::<Msg>("chevron_right", 11.0, look.fg_subtle);
        let row_h = app_row_h();
        let sub = "Choose which apps open links, files and media";
        let link = widgets::row("Default Apps", Some(sub.into()), chevron(), look);
        // By the pointer alone, as today: Tab goes from the search to the apps.
        let link = widgets::hover_bg(widgets::line_least(link, row_h), look.palette.control.fill, lume_ui::tokens::now().group.radius);
        let link = widget::mouse_area(link).interaction(mouse::Interaction::Pointer).on_press(Msg::GotoDefaults);

        let count = self.filtered.len();
        let title = if count == 0 { "Installed".to_string() } else { format!("Installed · {count}") };
        let list = if count == 0 {
            widgets::empty_line(if self.loaded { "No applications match the search" } else { "Loading…" }, look)
        } else {
            let inset = lume_ui::tokens::now().group.row_pad[1];
            let rows = virtual_list::virtual_list(&self.list_state, count, row_h, Msg::ListRange, |i| {
                let e = &self.entries[self.filtered[i]];
                let icon = widget::icon::icon(self.icon(&e.icon)).size(24);
                let row = widgets::lead_row(icon, e.name.as_str(), Some(Self::about(e).into()), chevron(), look);
                let row = widgets::line_button(widgets::line(row, row_h), widgets::line_corners(i, count), Some(Msg::Open(e.id.clone())), look);
                if i == 0 { row } else { widgets::top_divider(row, inset, inset, look.row_divider) }
            });
            widgets::bounds_y_spy(rows.into(), self.list_top.clone())
        };
        let installed = widget::column::with_children(vec![widgets::group_title_owned(title, look), widgets::card_flush(list, look)])
            .spacing(lume_ui::tokens::now().group.title_gap)
            .padding([0, 0, 8, 0]);
        page(vec![search, widgets::card_flush(link, look), installed.into()])
    }

    /// One app, in the new look.
    fn new_detail<'a>(&'a self, back: Element<'a, Msg>, e: &'a DesktopEntry, sub: String, look: &Look) -> Element<'a, Msg> {
        let t = lume_ui::tokens::now();
        let name = text::<Msg>(e.name.as_str(), Style::Title2.token(t).size, look.fg, widgets::WEIGHT_TITLE).wrapping(Wrapping::None);
        let words = widget::column::with_children(vec![
            name.into(),
            widgets::styled::<Msg>(sub, Style::Subheadline, false, look.fg_subtle).wrapping(Wrapping::None).into(),
        ])
        .spacing(2);
        let head = widget::row::with_children(vec![
            widget::icon::icon(self.icon(&e.icon)).size(48).into(),
            widget::container(words).width(Length::Fill).clip(true).into(),
            text_button("Launch").view(Some(Msg::Launch), look),
        ])
        .spacing(t.group.row_gap)
        .align_y(Alignment::Center);

        let mimes = unique_mimes(e);
        let types = if mimes.is_empty() {
            widgets::card_lines(vec![widgets::empty_line("This app doesn't declare any file types", look)], look)
        } else {
            let rows = mimes.into_iter().map(|m| {
                let end: Element<'a, Msg> = if self.defaults.get(&m).is_some_and(|d| *d == e.id) {
                    badge("Default", 7.0, 20.0, 1.0, look)
                } else {
                    text_button("Set as default").view(Some(Msg::SetDefault(m.clone())), look)
                };
                widgets::row(m, None, end, look)
            });
            widgets::card(rows.collect(), look)
        };
        page(vec![
            back,
            widgets::card_lines(vec![widgets::line_least(head, 76.0)], look),
            widget::container(group("Opens these file types", types, look)).padding([0, 0, 8, 0]).into(),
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

        let generic = Self::about(e);
        // The desktop file's name, as the QML's ids are.
        let file = format!("{}.desktop", e.id);
        let sub = if generic.is_empty() { file } else { format!("{generic} · {file}") };
        if widgets::nevoa() {
            return self.new_detail(back.into(), e, sub, look);
        }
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
