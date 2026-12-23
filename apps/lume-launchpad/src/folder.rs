// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS-style Launchpad folders:
//! - Closed 3×3 miniature frosted-glass folder tile on the main grid
//! - Open centered 4×3 frosted-glass modal with inline folder title editing,
//!   mini pagination when a folder holds > 12 apps, and drag-out eject. It
//!   grows out of the tile and goes back into it ([`crate::stage::FolderStage`]).

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{column, row};
use cosmic::iced::{Alignment, Border, Color, Length, Padding, Rectangle, Shadow, Size, Vector, mouse};
use cosmic::widget::{self, container, image, mouse_area, svg};

use crate::backend::AppRow;
use crate::icons::{IconCache, bespoke_svg};
use crate::motion::FolderMotion;
use crate::stage::{FolderStage, Plate, StagePaint, StagePiece};
use crate::tile::{ICON_RADIUS, Role, Tile, TileGeometry};
use crate::{Look, Message, nevoa};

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
    /// Where the card is between the folder's tile and the center.
    pub motion: Rc<FolderMotion>,
}

impl OpenFolder {
    pub fn new(
        folder_id: String,
        name: String,
        apps: Vec<String>,
        read_only: bool,
        motion: Rc<FolderMotion>,
    ) -> Self {
        Self {
            folder_id,
            name_draft: name.clone(),
            name,
            apps,
            page: 0,
            editing_name: false,
            read_only,
            motion,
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

/// How a closed folder's tile lays out its 3×3 miniatures.
#[derive(Debug, Clone, Copy)]
struct MiniGrid {
    pad: f32,
    gap: f32,
    side: f32,
}

impl MiniGrid {
    fn of(icon_sz: f32) -> Self {
        let pad = (icon_sz * 0.11).round().max(5.0);
        let gap = (icon_sz * 0.055).round().max(3.0);
        let inner = (icon_sz - 2.0 * pad - 2.0 * gap).max(12.0);
        Self { pad, gap, side: (inner / 3.0).floor().max(8.0) }
    }
}

/// How many of a folder's apps its closed tile shows.
pub const MINI_CAP: usize = 9;

/// Where the `n`-th app of a folder is in its closed tile, drawn at `tile`
/// (`icon_sz` wide at rest). The ones past the ninth wait in the middle.
pub fn mini_slot(n: usize, icon_sz: f32, tile: Rectangle) -> Rectangle {
    let grid = MiniGrid::of(icon_sz);
    let k = tile.width / icon_sz.max(1.0);
    let (side, step) = (grid.side * k, (grid.side + grid.gap) * k);
    let (col, row) = if n < MINI_CAP { ((n % 3) as f32 - 1.0, (n / 3) as f32 - 1.0) } else { (0.0, 0.0) };
    Rectangle {
        x: tile.center_x() + col * step - side / 2.0,
        y: tile.center_y() + row * step - side / 2.0,
        width: side,
        height: side,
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
    if let Some(handle) = bespoke_svg(app_id, wm_class, name) {
        return svg(handle)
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
    by_id: &'a HashMap<String, AppRow>,
    icons: &'a IconCache,
    look: Look,
) -> Element<'a, Message> {
    let MiniGrid { pad, gap, side: mini } = MiniGrid::of(icon_sz);
    let radius = (icon_sz * ICON_RADIUS).round();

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

    let Plate { fill, edge, shadow } = closed_plate(look);

    container(rows_col)
        .width(icon_sz)
        .height(icon_sz)
        .padding(pad)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: radius.into(), width: 1.0, color: edge },
            shadow,
            ..Default::default()
        })))
        .into()
}

/// The closed tile's glass: what the open card starts as and ends as.
fn closed_plate(look: Look) -> Plate {
    let today = Plate {
        fill: look.folder_tile_bg,
        edge: look.folder_tile_edge,
        shadow: Shadow { color: look.icon_shadow, offset: Vector::new(0.0, 4.0), blur_radius: 10.0 },
    };
    if nevoa::is_on() { nevoa::folder_plate(today) } else { today }
}

/// The open card's corners.
pub fn card_radius() -> f32 {
    if nevoa::is_on() { lume_ui::tokens::now().sheet.radius } else { 30.0 }
}

/// The open card of the popups' material: its frame, and its two contact
/// shadows (`PopupGlass::contact`).
#[derive(Debug, Clone, Copy)]
pub struct CardGlass {
    pub frame: lume_ui::palette::FrameColors,
    pub contact: [Shadow; 2],
}

/// Renders the centered open 4×3 frosted-glass folder modal overlay at
/// `bounds` ([`modal_bounds`], where it rests). `tile_icon` is the size of the
/// folder's icon on the grid. With `glass` its
/// card is of the popups' material (`look` is then its look), and the
/// stage's veil is not drawn over `holes`; the app `held` stays lit.
#[allow(clippy::too_many_arguments)]
pub fn open_folder_modal<'a>(
    folder: &'a OpenFolder,
    bounds: Rectangle,
    tile_icon: f32,
    animate: bool,
    by_id: &'a HashMap<String, AppRow>,
    icons: &'a IconCache,
    look: Look,
    palette: lume_ui::palette::Palette,
    glass: Option<CardGlass>,
    holes: Vec<crate::stage::PartCard>,
    held: Option<&str>,
) -> Element<'a, Message> {
    let modal_w = bounds.width;
    let modal_h = bounds.height;
    let new = nevoa::is_on();

    // ── Title bar (inline rename on click in Custom mode) ───────────────────
    let title_el: Element<'a, Message> = if folder.editing_name && !folder.read_only {
        let input = widget::text_input::inline_input("Folder Name", folder.name_draft.as_str())
            .id(FOLDER_TITLE_INPUT_ID.clone())
            .on_input(Message::FolderNameInput)
            .on_submit(|_| Message::CommitFolderRename)
            .size(lume_ui::text::px(22.0))
            .width(Length::Fixed((modal_w - 96.0).max(200.0)));
        let pill_bg = look.search_bg;
        let pill_edge = look.accent;
        if new { nevoa::name_field(input, modal_w - 96.0, palette) } else { container(input)
            .padding([6.0, 14.0])
            .align_x(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(pill_bg.into()),
                border: Border { radius: 12.0.into(), width: 1.5, color: pill_edge },
                ..Default::default()
            })))
            .into() }
    } else {
        let title = lume_ui::text::Style::Title1;
        let mut font = title.font_emphasized();
        if new {
            font.weight = lume_ui::text::Style::Title3.emphasized_weight();
        }
        let heading = lume_ui::text::styled(folder.name.as_str(), title, true)
            .font(font)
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

    let (tile_radius, line) = if nevoa::is_on() { (nevoa::tile_radius(), Some(nevoa::label_line())) } else { (16.0, None) };
    let mut rows_col = column![].spacing(4.0).align_x(Alignment::Center);
    for r in 0..FOLDER_PAGE_ROWS {
        let mut r_row = row![].spacing(0.0).align_y(Alignment::Start);
        for c in 0..FOLDER_PAGE_COLS {
            let slot_idx = r * FOLDER_PAGE_COLS + c;
            if let Some(app_id) = visible.get(slot_idx) {
                let app = by_id.get(app_id);
                let label_text = app.map(|a| a.name.as_str()).unwrap_or(app_id.as_str());
                let icon = mini_app_icon(app, app_id, icon_sz, icons, look);
                let label = lume_ui::text::callout(label_text)
                    .class(cosmic::style::Text::Color(look.fg))
                    .align_x(Horizontal::Center)
                    .wrapping(Wrapping::WordOrGlyph)
                    .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                    .width(Length::Fixed((cell_w - if new { 14.0 } else { 10.0 }).max(40.0)));
                let in_folder = (!folder.read_only).then(|| folder.folder_id.clone());
                let tile = Tile::new(
                    icon,
                    label,
                    TileGeometry { cell: Size::new(cell_w, cell_h), inset: 0.0, radius: tile_radius, gap: 7.0, line },
                    look.tile_paint(true),
                    Message::FolderTilePress { folder_id: folder.folder_id.clone(), app_id: app_id.clone() },
                    Message::OpenAppContextMenu { app_id: app_id.clone(), in_folder },
                )
                .animate(animate)
                .held(held == Some(app_id.as_str()))
                .role(Role::Inside {
                    motion: Rc::clone(&folder.motion),
                    index: folder.page * FOLDER_PAGE_CAP + slot_idx,
                    tile_icon,
                });

                r_row = r_row.push(tile);
            } else {
                r_row = r_row.push(widget::Space::new().width(cell_w).height(cell_h));
            }
        }
        rows_col = rows_col.push(r_row);
    }

    // ── Mini page dots when folder holds > 12 apps ──────────────────────────
    let pages = folder.page_count();
    let dots: Element<'a, Message> = if pages > 1 {
        let (dot, long, apart) = if new { (6.0, 22.0, 10.0) } else { (7.0, 18.0, 6.0) };
        let mut dot_row = row![].spacing(if new { apart - 6.0 } else { apart }).align_y(Alignment::Center);
        for p in 0..pages {
            let active = p == folder.page;
            let fill = if active {
                look.fg
            } else if new {
                palette.control.ink_3
            } else {
                Color { a: 0.30, ..look.fg }
            };
            let w = if active { long } else { dot };
            let spot = mouse_area(
                container(
                    container(widget::Space::new())
                        .width(w)
                        .height(dot)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(fill.into()),
                            border: Border { radius: (dot / 2.0).into(), ..Default::default() },
                            ..Default::default()
                        }))),
                )
                .padding([6.0, 3.0]),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Message::FolderSetPage(p));
            dot_row = dot_row.push(spot);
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

    // The title and the dots keep their size and fade in with the card; the
    // glass itself and the veil are the stage's.
    let piece = |content: Element<'a, Message>| StagePiece::new(content, Rc::clone(&folder.motion));
    let title = container(piece(title_el)).width(Length::Fill).align_x(Alignment::Center);
    let title = if new {
        // The apps begin 70 under the card's edge, whatever the name's box takes.
        container(title.height(58.0).align_y(Alignment::Center)).padding(Padding { top: 8.0, bottom: 4.0, ..Padding::ZERO })
    } else {
        title.padding(Padding { top: 20.0, right: 20.0, bottom: 8.0, left: 20.0 })
    };
    let content = container(
        column![
            title,
            container(rows_col)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding([0.0, pad_x])
                .align_x(Alignment::Center)
                .align_y(if new { Alignment::Start } else { Alignment::Center }),
            piece(dots),
            widget::Space::new().height(10.0),
        ]
        .align_x(Alignment::Center),
    )
    .width(modal_w)
    .height(modal_h);

    let paint = StagePaint {
        veil: if new {
            palette.sheet.scrim
        } else if look.dark {
            Color::from_rgba(0.0, 0.0, 0.0, 0.36)
        } else {
            Color::from_rgba(0.04, 0.06, 0.10, 0.22)
        },
        tile: closed_plate(look),
        card: Plate {
            fill: look.folder_modal_bg,
            edge: look.folder_modal_edge,
            shadow: match glass {
                Some(g) => g.contact[0],
                None => Shadow { color: look.modal_shadow, offset: Vector::new(0.0, 22.0), blur_radius: 48.0 },
            },
        },
        card_radius: card_radius(),
        glass: glass.map(|g| (g.frame, g.contact[1])),
    };
    FolderStage::new(content, Rc::clone(&folder.motion), bounds, paint).holes(holes).into()
}

/// Helper returning the dwell duration for folder drag-out ejection.
pub const fn eject_dwell() -> Duration {
    Duration::from_millis(FOLDER_EJECT_DWELL_MS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_miniatures_sit_where_the_tile_draws_them() {
        let tile = Rectangle { x: 200.0, y: 100.0, width: 85.0, height: 85.0 };
        let grid = MiniGrid::of(85.0);
        let start = (85.0 - 3.0 * grid.side - 2.0 * grid.gap) / 2.0;
        let first = mini_slot(0, 85.0, tile);
        assert!((first.x - (200.0 + start)).abs() < 1e-3 && (first.y - (100.0 + start)).abs() < 1e-3);
        assert_eq!(first.width, grid.side);
        let last = mini_slot(8, 85.0, tile);
        assert!((last.x + last.width + start - 285.0).abs() < 1e-3);
        assert_eq!(mini_slot(4, 85.0, tile), mini_slot(11, 85.0, tile), "the hidden ones wait in the middle");
        // A hovered (bigger) tile holds them bigger.
        let lit = Rectangle { x: 198.5, y: 98.5, width: 88.0, height: 88.0 };
        assert!(mini_slot(0, 85.0, lit).width > grid.side);
    }
}
