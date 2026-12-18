// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS-style Launchpad folders:
//! - Closed 3×3 miniature frosted-glass folder tile on the main grid
//! - Open centered 4×3 frosted-glass modal with inline folder title editing,
//!   mini pagination when a folder holds > 12 apps, and drag-out eject.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Rectangle, Shadow, Vector, mouse};
use cosmic::widget::{self, container, image, mouse_area, svg};

use crate::backend::AppRow;
use crate::icons::{IconCache, bespoke_svg};
use crate::{Look, Message};

/// Number of apps shown per mini-page inside an open folder modal (4×3).
pub const FOLDER_PAGE_COLS: usize = 4;
pub const FOLDER_PAGE_ROWS: usize = 3;
pub const FOLDER_PAGE_CAP: usize = FOLDER_PAGE_COLS * FOLDER_PAGE_ROWS;

/// Dwell duration (ms) outside the open folder modal bounds before ejecting a
/// dragged app onto the main grid.
pub const FOLDER_EJECT_DWELL_MS: u64 = 240;

pub static FOLDER_TITLE_INPUT_ID: std::sync::LazyLock<widget::Id> =
    std::sync::LazyLock::new(widget::Id::unique);

/// Active state of the open centered folder modal.
#[derive(Debug, Clone)]
pub struct OpenFolder {
    pub folder_id: String,
    pub name: String,
    pub apps: Vec<String>,
    pub page: usize,
    pub editing_name: bool,
    pub name_draft: String,
    /// True for synthetic `Categories` view folders (disables rename/eject).
    pub read_only: bool,
    /// Hovered app index inside the active folder mini-page.
    pub hovered: Option<usize>,
}

impl OpenFolder {
    pub fn new(folder_id: String, name: String, apps: Vec<String>, read_only: bool) -> Self {
        Self {
            folder_id,
            name_draft: name.clone(),
            name,
            apps,
            page: 0,
            editing_name: false,
            read_only,
            hovered: None,
        }
    }

    pub fn page_count(&self) -> usize {
        self.apps.len().div_ceil(FOLDER_PAGE_CAP).max(1)
    }

    pub fn clamp_page(&mut self) {
        let max_p = self.page_count().saturating_sub(1);
        if self.page > max_p {
            self.page = max_p;
        }
    }

    pub fn visible_slice(&self) -> &[String] {
        let start = self.page * FOLDER_PAGE_CAP;
        if start >= self.apps.len() {
            return &[];
        }
        let end = (start + FOLDER_PAGE_CAP).min(self.apps.len());
        &self.apps[start..end]
    }
}

/// Computes the centered modal rectangle `(x, y, width, height)` for the open
/// folder given the current screen dimensions. Used for both rendering and
/// drag-out eject hit testing.
pub fn modal_bounds(screen_w: f32, screen_h: f32) -> Rectangle {
    let w = (screen_w * 0.46).clamp(480.0, 660.0).min(screen_w - 48.0);
    let h = (screen_h * 0.56).clamp(400.0, 520.0).min(screen_h - 96.0);
    Rectangle {
        x: ((screen_w - w) * 0.5).round(),
        y: ((screen_h - h) * 0.5).round(),
        width: w.round(),
        height: h.round(),
    }
}

/// Renders a miniature app icon (native bespoke SVG, decoded squircle PNG, or
/// crisp initial badge).
pub fn mini_app_icon<'a>(
    app: Option<&'a AppRow>,
    app_id: &'a str,
    size: f32,
    icons: &'a IconCache,
    look: Look,
) -> Element<'a, Message> {
    let (name, wm_class, icon_file) = match app {
        Some(a) => (a.name.as_str(), a.wm_class.as_str(), a.icon_file.as_deref()),
        None => (app_id, "", None),
    };
    if let Some(bytes) = bespoke_svg(app_id, wm_class, name) {
        return svg(svg::Handle::from_memory(bytes))
            .width(size)
            .height(size)
            .into();
    }
    if let Some(handle) = icon_file.and_then(|f| icons.get(f)) {
        return image(handle.clone())
            .width(size)
            .height(size)
            .into();
    }
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    let radius = (size * 0.24).round();
    let badge_bg = look.tile_fallback_bg;
    let fg = look.fg;
    container(
        lume_ui::text::caption(initial).class(cosmic::style::Text::Color(fg)),
    )
    .width(size)
    .height(size)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(badge_bg.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    })))
    .into()
}

/// Renders the closed 3×3 miniature frosted-glass folder tile shown on the main
/// Launchpad grid.
pub fn closed_folder_icon<'a>(
    apps: &'a [String],
    icon_sz: f32,
    merge_highlight: bool,
    by_id: &'a HashMap<String, AppRow>,
    icons: &'a IconCache,
    look: Look,
) -> Element<'a, Message> {
    let pad = (icon_sz * 0.11).round().max(5.0);
    let gap = (icon_sz * 0.055).round().max(3.0);
    let inner = (icon_sz - 2.0 * pad - 2.0 * gap).max(12.0);
    let mini = (inner / 3.0).floor().max(8.0);
    let radius = (icon_sz * 0.235).round();

    let mut rows_col = column![].spacing(gap).align_x(Alignment::Center);
    for r in 0..3 {
        let mut r_row = row![].spacing(gap).align_y(Alignment::Center);
        for c in 0..3 {
            let idx = r * 3 + c;
            if let Some(app_id) = apps.get(idx) {
                let app = by_id.get(app_id);
                r_row = r_row.push(mini_app_icon(app, app_id, mini, icons, look));
            } else {
                r_row = r_row.push(widget::Space::new().width(mini).height(mini));
            }
        }
        rows_col = rows_col.push(r_row);
    }

    let bg = if merge_highlight {
        Color { a: (look.folder_tile_bg.a + 0.16).min(0.95), ..look.accent }
    } else {
        look.folder_tile_bg
    };
    let border_col = if merge_highlight {
        Color { a: 0.90, ..Color::WHITE }
    } else {
        look.folder_tile_edge
    };
    let border_w = if merge_highlight { 2.0 } else { 1.0 };
    let sh = look.icon_shadow;

    container(rows_col)
        .width(icon_sz)
        .height(icon_sz)
        .padding(pad)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(bg.into()),
            border: Border {
                radius: radius.into(),
                width: border_w,
                color: border_col,
            },
            shadow: Shadow {
                color: sh,
                offset: Vector::new(0.0, 5.0),
                blur_radius: 14.0,
            },
            ..Default::default()
        })))
        .into()
}

/// Renders the centered open 4×3 frosted-glass folder modal overlay.
pub fn open_folder_modal<'a>(
    folder: &'a OpenFolder,
    screen_w: f32,
    screen_h: f32,
    by_id: &'a HashMap<String, AppRow>,
    icons: &'a IconCache,
    look: Look,
) -> Element<'a, Message> {
    let bounds = modal_bounds(screen_w, screen_h);
    let modal_w = bounds.width;
    let modal_h = bounds.height;

    // ── Title bar (inline rename on click in Custom mode) ───────────────────
    let title_el: Element<'a, Message> = if folder.editing_name && !folder.read_only {
        let input = widget::text_input::inline_input("Folder Name", folder.name_draft.as_str())
            .id(FOLDER_TITLE_INPUT_ID.clone())
            .always_active()
            .on_input(Message::FolderNameInput)
            .on_submit(|_| Message::CommitFolderRename)
            .size(lume_ui::text::px(22.0))
            .width(Length::Fixed((modal_w - 96.0).max(200.0)));
        let pill_bg = look.search_bg;
        let pill_edge = look.accent;
        container(input)
            .padding([6.0, 14.0])
            .align_x(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(pill_bg.into()),
                border: Border { radius: 12.0.into(), width: 1.5, color: pill_edge },
                ..Default::default()
            })))
            .into()
    } else {
        let heading = lume_ui::text::styled(folder.name.as_str(), lume_ui::text::Style::Title1, true)
            .class(cosmic::style::Text::Color(look.fg))
            .align_x(Horizontal::Center);
        if folder.read_only {
            container(heading)
                .padding([6.0, 14.0])
                .align_x(Alignment::Center)
                .into()
        } else {
            mouse_area(
                container(heading)
                    .padding([6.0, 14.0])
                    .align_x(Alignment::Center),
            )
            .interaction(mouse::Interaction::Text)
            .on_press(Message::StartFolderRename)
            .into()
        }
    };

    // ── 4×3 App grid inside modal ───────────────────────────────────────────
    let visible = folder.visible_slice();
    let pad_x = 28.0;
    let grid_w = (modal_w - 2.0 * pad_x).max(240.0);
    let grid_h = (modal_h - 128.0).max(200.0);
    let cell_w = (grid_w / FOLDER_PAGE_COLS as f32).floor();
    let cell_h = (grid_h / FOLDER_PAGE_ROWS as f32).floor();
    let icon_sz = (cell_w.min(cell_h) * 0.56).clamp(48.0, 74.0).round();

    let mut rows_col = column![].spacing(4.0).align_x(Alignment::Center);
    for r in 0..FOLDER_PAGE_ROWS {
        let mut r_row = row![].spacing(0.0).align_y(Alignment::Start);
        for c in 0..FOLDER_PAGE_COLS {
            let slot_idx = r * FOLDER_PAGE_COLS + c;
            if let Some(app_id) = visible.get(slot_idx) {
                let app = by_id.get(app_id);
                let label_text = app.map(|a| a.name.as_str()).unwrap_or(app_id.as_str());
                let hovered = folder.hovered == Some(slot_idx);
                let hover_bg = if hovered { Some(look.tile_hover) } else { None };

                let icon = mini_app_icon(app, app_id, icon_sz, icons, look);
                let label = lume_ui::text::callout(label_text)
                    .class(cosmic::style::Text::Color(look.fg))
                    .align_x(Horizontal::Center)
                    .wrapping(Wrapping::WordOrGlyph)
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                    .width(Length::Fixed((cell_w - 10.0).max(40.0)));

                let tile = container(
                    column![icon, label]
                        .spacing(7.0)
                        .align_x(Alignment::Center),
                )
                .width(cell_w)
                .height(cell_h)
                .padding([8.0, 4.0])
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: hover_bg.map(Into::into),
                    border: Border { radius: 16.0.into(), ..Default::default() },
                    ..Default::default()
                })));

                let id_for_press = app_id.clone();
                let id_for_right = app_id.clone();
                let folder_id_for_right = folder.folder_id.clone();
                let read_only = folder.read_only;

                let interactive = mouse_area(tile)
                    .interaction(mouse::Interaction::Pointer)
                    .on_enter(Message::FolderHover(Some(slot_idx)))
                    .on_exit(Message::FolderHover(None))
                    .on_press(Message::FolderTilePress {
                        folder_id: folder.folder_id.clone(),
                        app_id: id_for_press,
                    })
                    .on_right_press(Message::OpenAppContextMenu {
                        app_id: id_for_right,
                        in_folder: if read_only { None } else { Some(folder_id_for_right) },
                    });

                r_row = r_row.push(interactive);
            } else {
                r_row = r_row.push(widget::Space::new().width(cell_w).height(cell_h));
            }
        }
        rows_col = rows_col.push(r_row);
    }

    // ── Mini page dots when folder holds > 12 apps ──────────────────────────
    let pages = folder.page_count();
    let dots: Element<'a, Message> = if pages > 1 {
        let mut dot_row = row![].spacing(6.0).align_y(Alignment::Center);
        for p in 0..pages {
            let active = p == folder.page;
            let fill = if active {
                look.fg
            } else {
                Color { a: 0.30, ..look.fg }
            };
            let w = if active { 18.0 } else { 7.0 };
            let dot = mouse_area(
                container(
                    container(widget::Space::new())
                        .width(w)
                        .height(7.0)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(fill.into()),
                            border: Border { radius: 3.5.into(), ..Default::default() },
                            ..Default::default()
                        }))),
                )
                .padding([6.0, 3.0]),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::FolderSetPage(p));
            dot_row = dot_row.push(dot);
        }
        container(dot_row)
            .width(Length::Fill)
            .height(26.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    } else {
        widget::Space::new().height(12.0).into()
    };

    let card_bg = look.folder_modal_bg;
    let card_edge = look.folder_modal_edge;
    let card_shadow = look.modal_shadow;

    let card = mouse_area(
        container(
            column![
                container(title_el)
                    .width(Length::Fill)
                    .padding(Padding { top: 20.0, right: 20.0, bottom: 8.0, left: 20.0 })
                    .align_x(Alignment::Center),
                container(rows_col)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding([0.0, pad_x])
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
                dots,
                widget::Space::new().height(10.0),
            ]
            .align_x(Alignment::Center),
        )
        .width(modal_w)
        .height(modal_h)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(card_bg.into()),
            border: Border { radius: 30.0.into(), width: 1.0, color: card_edge },
            shadow: Shadow { color: card_shadow, offset: Vector::new(0.0, 22.0), blur_radius: 48.0 },
            ..Default::default()
        }))),
    )
    .on_press(Message::Nop)
    .on_scroll(Message::FolderScroll);

    let backdrop_color = if look.dark {
        Color::from_rgba(0.0, 0.0, 0.0, 0.36)
    } else {
        Color::from_rgba(0.04, 0.06, 0.10, 0.22)
    };

    let backdrop = mouse_area(
        container(widget::Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(backdrop_color.into()),
                ..Default::default()
            }))),
    )
    .on_press(Message::CloseFolder);

    let centered = container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![backdrop, centered]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Helper returning the dwell duration for folder drag-out ejection.
pub const fn eject_dwell() -> Duration {
    Duration::from_millis(FOLDER_EJECT_DWELL_MS)
}
