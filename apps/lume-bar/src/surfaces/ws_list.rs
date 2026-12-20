// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Workspace Window List popover (`docs/topbar-tahoe.html` `.ws-preview-pop`):
//! opened by clicking the active workspace inside `.ws-strip`, listing every
//! window on that desktop as crisp bordered LumeOS rows (`[icon] Title` +
//! `"Click to focus window"` + chevron) that focus/restore on click.

use std::collections::HashMap;
use std::path::PathBuf;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, mouse};
use cosmic::widget::{self, container, image, mouse_area, svg, text};
use lume_shell_core::{desks, hypr, icons};

use super::{Cx, Placement, Screen, Shared, Surface, kit, run};
use crate::topbar::AppIcon;

const WIDTH: f32 = 284.0;
const MAX_HEIGHT: f32 = 420.0;
const RADIUS: f32 = 22.0;

#[derive(Debug, Clone)]
pub enum Msg {
    FocusWindow { address: String, workspace: String, ws_id: i32, minimized: bool },
}

#[derive(Default)]
pub struct WsList {
    ws_id: i32,
    icon_cache: HashMap<String, Option<AppIcon>>,
}

impl WsList {
    fn sync_icons(&mut self, shared: &Shared<'_>) {
        self.icon_cache.retain(|class, _| shared.hypr.clients.iter().any(|c| c.class == *class));
        for c in &shared.hypr.clients {
            if self.icon_cache.contains_key(&c.class) {
                continue;
            }
            let icon = icons::for_class(&c.class).map(|p: PathBuf| {
                if p.extension().is_some_and(|e| e == "svg") {
                    AppIcon::Svg(svg::Handle::from_path(p))
                } else {
                    AppIcon::Raster(image::Handle::from_path(p))
                }
            });
            self.icon_cache.insert(c.class.clone(), icon);
        }
    }

    fn render_icon<'a>(&'a self, class: &str, size: f32, fallback_ink: Color) -> Element<'a, Msg> {
        match self.icon_cache.get(class).cloned().flatten() {
            Some(AppIcon::Svg(h)) => svg(h).width(size).height(size).into(),
            Some(AppIcon::Raster(h)) => image(h).width(size).height(size).into(),
            None => {
                let letter = class.chars().next().unwrap_or('?').to_uppercase().to_string();
                container(text(letter).size((size * 0.55).round()).font(cosmic::font::bold()).class(cosmic::style::Text::Color(fallback_ink)))
                    .width(size)
                    .height(size)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.08).into()),
                        border: Border { radius: (size * 0.28).into(), ..Default::default() },
                        ..Default::default()
                    })))
                    .into()
            }
        }
    }
}

impl Surface for WsList {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_ws_list";
    const WIDTH: f32 = WIDTH;
    const MAX_HEIGHT: f32 = MAX_HEIGHT;
    const PLACEMENT: Placement = Placement::UnderPill;
    const SERVICES: &'static [&'static str] = &["hypr"];
    const RADIUS: f32 = RADIUS;

    fn on_open(&mut self, shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.ws_id = shared.hypr.active;
        self.sync_icons(shared);
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::FocusWindow { address, workspace, ws_id, minimized } => {
                cx.close();
                return run(async move {
                    if minimized {
                        desks::restore(&address, ws_id).await;
                    } else {
                        hypr::raise_window(&address, &workspace).await;
                    }
                });
            }
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let ws = if self.ws_id > 0 { self.ws_id } else { shared.hypr.active };
        let windows = shared.hypr.windows_of(ws);
        let count = windows.len();

        let lead_class = windows.first().map(|(c, _)| c.class.as_str()).unwrap_or("");
        let lead_app = if !lead_class.is_empty() {
            super::island::pretty_app_name(lead_class)
        } else {
            "LumeOS".to_string()
        };

        let mut head_left: Vec<Element<'a, Msg>> = Vec::with_capacity(2);
        if !lead_class.is_empty() {
            head_left.push(self.render_icon(lead_class, 16.0, look.fg));
        }
        head_left.push(
            text(format!("Workspace {ws} · {lead_app}"))
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::bold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
        );
        let count_txt = if count == 1 { "1 window".to_string() } else { format!("{count} windows") };
        let header = row![
            row(head_left).spacing(7).align_y(Alignment::Center),
            widget::Space::new().width(Length::Fill),
            text(count_txt)
                .size(lume_ui::text::px(11.5))
                .class(cosmic::style::Text::Color(look.fg_subtle)),
        ]
        .align_y(Alignment::Center)
        .padding([2, 4]);

        let card_bg = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.055)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.72)
        };
        let card_edge = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.10)
        };

        let mut list: Vec<Element<'a, Msg>> = Vec::with_capacity(count.max(1));
        if windows.is_empty() {
            list.push(
                container(
                    text("No open windows on this workspace")
                        .size(lume_ui::text::px(12.0))
                        .class(cosmic::style::Text::Color(look.fg_subtle)),
                )
                .padding([12, 8])
                .center_x(Length::Fill)
                .into(),
            );
        } else {
            for (c, minimized) in windows {
                let raw_title = if c.title.trim().is_empty() {
                    super::island::pretty_app_name(&c.class)
                } else {
                    c.title.trim().to_string()
                };
                let title = super::island::truncate_chars(&raw_title, 28);
                let sub = if minimized {
                    "Minimized · click to restore"
                } else {
                    "Click to focus window"
                };
                let item_row = row![
                    self.render_icon(&c.class, 28.0, look.fg),
                    column![
                        text(title)
                            .size(lume_ui::text::px(12.5))
                            .font(cosmic::font::semibold())
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(look.fg)),
                        text(sub)
                            .size(lume_ui::text::px(11.0))
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(look.fg_subtle)),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    kit::icon("chevron_right", 11.0, look.fg_subtle),
                ]
                .spacing(10)
                .align_y(Alignment::Center);

                let card = container(item_row)
                    .padding(Padding { top: 9.0, bottom: 9.0, left: 10.0, right: 10.0 })
                    .width(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(card_bg.into()),
                        border: Border { radius: 12.0.into(), width: 1.0, color: card_edge },
                        ..Default::default()
                    })));

                list.push(
                    mouse_area(card)
                        .interaction(mouse::Interaction::Pointer)
                        .on_press(Msg::FocusWindow {
                            address: c.address.clone(),
                            workspace: c.workspace.name.clone(),
                            ws_id: ws,
                            minimized,
                        })
                        .into(),
                );
            }
        }

        container(column![header, column(list).spacing(6).width(Length::Fill)].spacing(8))
            .padding(10)
            .width(Length::Fill)
            .into()
    }
}
