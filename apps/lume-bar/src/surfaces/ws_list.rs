// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Workspace Window List popover (`docs/topbar-tahoe.html` `.ws-preview-pop`):
//! opened by clicking the active workspace inside `.ws-strip`, listing every
//! window on that desktop as crisp bordered LumeOS rows (`[icon] Title` +
//! `"Click to focus window"` + chevron) that focus/restore on click.

use std::collections::HashMap;
use std::path::PathBuf;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row};
use cosmic::iced::font::{Font, Weight};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, mouse};
use cosmic::widget::{container, image, mouse_area, svg, text};
use lume_shell_core::{desks, hypr, icons};
use lume_switcher::skin::{card_fill, card_shadows};
use lume_ui::relief::{Relief, relief};
use lume_ui::text::Style;
use lume_ui::tokens;

use super::{Cx, Placement, Screen, Shared, Surface, kit, run};
use crate::Look;
use crate::topbar::AppIcon;

const WIDTH: f32 = 284.0;
const MAX_HEIGHT: f32 = 420.0;
const RADIUS: f32 = 22.0;
const ROW_RADIUS: f32 = 12.0;

#[derive(Debug, Clone)]
pub enum Msg {
    /// The pointer came over a window's row (`true`), or left it.
    Hover(usize, bool),
    FocusWindow { address: String, workspace: String, ws_id: i32, minimized: bool },
}

/// How the list looks: the one place here that knows there are two looks.
struct Skin {
    /// The heading, the count, a window's title and what a click does.
    letters: [(Style, Option<f32>, Font); 4],
    row: Color,
    row_hover: Color,
    line: Option<Color>,
    radius: f32,
    /// What a row casts.
    under: Option<Relief>,
}

impl Skin {
    fn of(look: &Look) -> Skin {
        let set = tokens::now();
        if kit::nevoa() {
            let bold = Font { weight: Weight::Bold, ..Style::Callout.font() };
            let small = (Style::Subheadline, None, Style::Subheadline.font());
            return Skin {
                letters: [(Style::Callout, None, bold), small, (Style::Callout, None, Style::Callout.font_emphasized()), small],
                row: card_fill(look),
                row_hover: look.control.fill_2,
                line: None,
                radius: set.sheet.card_radius,
                under: Some(card_shadows(look)),
            };
        }
        let (row, line) = if look.dark {
            (Color { a: 0.055, ..Color::WHITE }, Color { a: 0.09, ..Color::WHITE })
        } else {
            (Color { a: 0.72, ..Color::WHITE }, Color::from_rgba(0.059, 0.090, 0.165, 0.10))
        };
        let plain = cosmic::font::default();
        Skin {
            letters: [
                (Style::Body, Some(13.0), cosmic::font::bold()),
                (Style::Compact, Some(11.5), plain),
                (Style::Control, Some(12.5), cosmic::font::semibold()),
                (Style::Subheadline, Some(11.0), plain),
            ],
            row,
            row_hover: row,
            line: Some(line),
            radius: ROW_RADIUS,
            under: None,
        }
    }

    /// Text `i` of `letters`; today's keep the font's own line.
    fn say<'a>(&self, i: usize, s: String, ink: Color) -> lume_ui::text::Text<'a> {
        let (style, today, font) = self.letters[i];
        let t = match today {
            Some(size) => text(s).size(lume_ui::text::px(size)),
            None => lume_ui::text::text(s, style),
        };
        t.font(font).wrapping(Wrapping::None).class(cosmic::style::Text::Color(ink))
    }
}

#[derive(Default)]
pub struct WsList {
    ws_id: i32,
    hovered: Option<usize>,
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
        self.hovered = None;
        self.sync_icons(shared);
        Task::none()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Hover(i, true) => self.hovered = Some(i),
            Msg::Hover(i, false) => {
                if self.hovered == Some(i) {
                    self.hovered = None;
                }
            }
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
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look.on_sheet();
        let skin = Skin::of(look);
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
            // A long one ends in an ellipsis: the count beside it stays.
            skin.say(0, format!("Workspace {ws} · {lead_app}"), look.fg)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .width(Length::Fill)
                .into(),
        );
        let count_txt = if count == 1 { "1 window".to_string() } else { format!("{count} windows") };
        let header = row![
            row(head_left).spacing(7).align_y(Alignment::Center).width(Length::Fill),
            skin.say(1, count_txt, look.fg_subtle),
        ]
        .align_y(Alignment::Center)
        .padding([2, 4]);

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
            for (i, (c, minimized)) in windows.into_iter().enumerate() {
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
                        skin.say(2, title, look.fg),
                        skin.say(3, sub.into(), look.fg_subtle),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    kit::icon("chevron_right", 11.0, look.fg_subtle),
                ]
                .spacing(10)
                .align_y(Alignment::Center);

                let fill = if self.hovered == Some(i) { skin.row_hover } else { skin.row };
                let (line, radius) = (skin.line, skin.radius);
                let card = container(item_row)
                    .padding(Padding { top: 9.0, bottom: 9.0, left: 10.0, right: 10.0 })
                    .width(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(fill.into()),
                        border: Border { radius: radius.into(), width: f32::from(u8::from(line.is_some())), color: line.unwrap_or(Color::TRANSPARENT) },
                        ..Default::default()
                    })));

                let card: Element<'a, Msg> = match skin.under {
                    Some(under) => relief(card, under, radius).into(),
                    None => card.into(),
                };

                list.push(
                    mouse_area(card)
                        .interaction(mouse::Interaction::Pointer)
                        .on_enter(Msg::Hover(i, true))
                        .on_exit(Msg::Hover(i, false))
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
