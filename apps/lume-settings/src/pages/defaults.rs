//! Default Apps (DefaultAppsPage.qml): which app opens each type. The
//! choices are gio's recommended apps for the type (not every .desktop:
//! that offered avahi-discover to open a photo), shown by name and icon.

use std::collections::HashMap;

use cosmic::Element;
use cosmic::iced::{Alignment, Length, Subscription, Task};
use cosmic::widget::{self, icon};


use super::Ctx;
use crate::widgets::{label, page};
use lume_settings_core::apps::{self, DesktopEntry, MIME_TYPES};

/// One type's row: its candidates by id, and their names and icons for the
/// dropdown.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    pub ids: Vec<String>,
    pub names: Vec<String>,
    pub icons: Vec<String>,
    pub current: Option<usize>,
}

pub struct Page {
    /// By mime; empty until read.
    choices: HashMap<&'static str, Choice>,
    icon_handles: HashMap<&'static str, Vec<icon::Handle>>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Read(HashMap<&'static str, Choice>),
    Set(&'static str, usize),
    Done,
}

fn read_all() -> HashMap<&'static str, Choice> {
    let entries = apps::entries();
    let by_id: HashMap<&str, &DesktopEntry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();
    MIME_TYPES
        .iter()
        .map(|&(mime, _, _)| {
            let ids = apps::candidates_for(mime, apps::recommended_for(mime), &entries);
            let default = apps::default_for(mime);
            let names = ids.iter().map(|id| by_id.get(id.as_str()).map_or(id.clone(), |e| e.name.clone())).collect();
            let icons = ids.iter().map(|id| by_id.get(id.as_str()).map_or(String::new(), |e| e.icon.clone())).collect();
            let current = ids.iter().position(|id| *id == default);
            (mime, Choice { ids, names, icons, current })
        })
        .collect()
}

fn read() -> Task<Msg> {
    Task::future(async { Msg::Read(tokio::task::spawn_blocking(read_all).await.unwrap_or_default()) })
}

impl Page {
    pub fn new(_ctx: &Ctx) -> (Page, Task<Msg>) {
        (Page { choices: HashMap::new(), icon_handles: HashMap::new() }, read())
    }

    /// Another app may have changed a default meanwhile.
    pub fn shown(&mut self, _ctx: &Ctx) -> Task<Msg> {
        read()
    }

    pub fn update(&mut self, msg: Msg, _ctx: &mut Ctx) -> Task<Msg> {
        match msg {
            Msg::Read(choices) => {
                self.icon_handles =
                    choices.iter().map(|(&m, c)| (m, c.icons.iter().map(|i| crate::icons::app_icon(i)).collect())).collect();
                self.choices = choices;
            }
            Msg::Set(mime, i) => {
                let Some(c) = self.choices.get_mut(mime) else { return Task::none() };
                let Some(id) = c.ids.get(i).cloned() else { return Task::none() };
                c.current = Some(i);
                return Task::future(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(e) = apps::set_default(mime, &id) {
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
        let look = &ctx.look;
        let rows = MIME_TYPES
            .iter()
            .map(|&(mime, title, glyph)| {
                let select: Element<'a, Msg> = match self.choices.get(mime) {
                    Some(c) if !c.ids.is_empty() => {
                        let select = crate::widgets::select_with_icons(
                            c.names.as_slice(),
                            self.icon_handles.get(mime).map(|h| h.as_slice()),
                            c.current,
                            move |i| Msg::Set(mime, i),
                            look,
                        );
                        if crate::profile::demo_open() { crate::widgets::demo_open(select) } else { select }
                    }
                    _ => label("—", 13.0, look.fg_subtle),
                };
                widget::row::with_children(vec![
                    crate::icons::glyph(glyph, 18.0, look.fg),
                    widget::container(label(title, 13.0, look.fg)).width(Length::Fill).into(),
                    select,
                ])
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
            })
            .collect();
        page(vec![crate::widgets::group_flush("DEFAULT APPLICATIONS", crate::widgets::card_ruled(rows, 14.0, 10.0, look), look), widget::Space::new().height(8).into()])
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        Subscription::none()
    }
}
