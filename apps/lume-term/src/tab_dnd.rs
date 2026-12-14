// SPDX-License-Identifier: GPL-3.0-only
//! Cross-window & intra-window tab drag-and-drop for `lume-term` using native
//! Wayland DND (`libcosmic`'s `DndSource` + `DndDestination`).

use std::borrow::Cow;
use std::error::Error;
use std::path::PathBuf;

use cosmic::Element;
use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::clipboard::mime::{AllowedMimeTypes, AsMimeTypes};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget::{self, DndDestination, DndSource, pane_grid, segmented_button};
use serde::{Deserialize, Serialize};

use crate::Message;

pub const TAB_MIME: &str = "application/x-lume-term-tab";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabTransfer {
    pub source_pid: u32,
    pub tab_idx: usize,
    pub title: String,
    pub cwd: Option<PathBuf>,
}

impl AsMimeTypes for TabTransfer {
    fn available(&self) -> Cow<'static, [String]> {
        Cow::Owned(vec![TAB_MIME.to_string()])
    }

    fn as_bytes(&self, mime_type: &str) -> Option<Cow<'static, [u8]>> {
        if mime_type == TAB_MIME {
            serde_json::to_vec(self).ok().map(Cow::Owned)
        } else {
            None
        }
    }
}

impl AllowedMimeTypes for TabTransfer {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec![TAB_MIME.to_string()])
    }
}

impl TryFrom<(Vec<u8>, String)> for TabTransfer {
    type Error = Box<dyn Error>;

    fn try_from((data, mime): (Vec<u8>, String)) -> Result<Self, Self::Error> {
        if mime != TAB_MIME {
            return Err(format!("unexpected mime type: {mime}").into());
        }
        Ok(serde_json::from_slice(&data)?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropTarget {
    /// Specific tab slot in the active pane (for reordering or inserting at index).
    TabSlot(usize),
    /// Anywhere on the header bar (append to active pane).
    Header,
    /// Specific terminal pane canvas (append to that pane).
    Pane(pane_grid::Pane),
}

/// Wraps a tab pill or sidebar row in a Wayland `DndSource` with a floating
/// macOS-style translucent drag ghost pill.
pub fn drag_source<'a>(
    child: Element<'a, Message>,
    pane: pane_grid::Pane,
    entity: segmented_button::Entity,
    tab_idx: usize,
    title: String,
    cwd: Option<PathBuf>,
    is_dark: bool,
) -> Element<'a, Message> {
    let source_id = widget::Id::from(format!("lume-term-tab-src-{pane:?}-{entity:?}"));
    let transfer = TabTransfer {
        source_pid: std::process::id(),
        tab_idx,
        title: title.clone(),
        cwd,
    };
    let icon_title = if title.is_empty() { "Terminal".to_string() } else { title };
    DndSource::with_id(child, source_id)
        .action(DndAction::Move)
        .drag_threshold(8.0)
        .drag_content(move || transfer.clone())
        .drag_icon(move |offset| {
            let pill = drag_ghost_pill(icon_title.clone(), is_dark);
            (pill, cosmic::iced::advanced::widget::tree::State::None, -offset)
        })
        .on_start(Some(Message::TabDragStart(pane, entity)))
        .on_cancel(Some(Message::TabDragCancel))
        .on_finish(Some(Message::TabDragFinish(pane, entity)))
        .into()
}

/// Wraps a drop region (tab slot, header bar, or terminal pane) in a Wayland
/// `DndDestination` accepting `TabTransfer`.
pub fn drop_zone<'a>(
    child: Element<'a, Message>,
    drag_id: u64,
    target: DropTarget,
) -> Element<'a, Message> {
    let id = widget::Id::from(format!("lume-term-tab-dst-{drag_id}"));
    DndDestination::for_data::<TabTransfer>(child, move |data, action| {
        Message::TabDrop(target, data, action)
    })
    .id(id)
    .drag_id(drag_id)
    .action(DndAction::Move)
    .on_enter(move |_, _, _| Message::TabDropHover(Some(target)))
    .on_leave(move || Message::TabDropHover(None))
    .into()
}

fn drag_ghost_pill(title: String, is_dark: bool) -> Element<'static, ()> {
    let (bg, edge, fg) = if is_dark {
        (
            Color::from_rgba(0.14, 0.16, 0.21, 0.92),
            Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            Color::from_rgba(1.0, 1.0, 1.0, 0.94),
        )
    } else {
        (
            Color::from_rgba(0.99, 0.99, 1.0, 0.94),
            Color::from_rgba(0.059, 0.090, 0.165, 0.16),
            Color::from_rgba(0.059, 0.090, 0.165, 0.92),
        )
    };
    let label = lume_ui::text::emphasized(title, lume_ui::text::Style::Subheadline)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(fg));
    widget::container(label)
        .padding([5.0, 14.0])
        .max_width(200.0)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(bg)),
                border: Border { radius: 999.0.into(), width: 1.0, color: edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if is_dark { 0.45 } else { 0.20 }),
                    offset: Vector::new(0.0, 8.0),
                    blur_radius: 18.0,
                },
                ..Default::default()
            }
        })))
        .width(Length::Shrink)
        .height(Length::Fixed(28.0))
        .into()
}
