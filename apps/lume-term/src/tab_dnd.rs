// SPDX-License-Identifier: GPL-3.0-only
//! The tabs of a window put in another order by dragging them, over Wayland
//! DND (`libcosmic`'s `DndSource` + `DndDestination`).
//!
//! What runs in a tab is of the process of its window, and can't go to
//! another: only this window takes its tabs. Let go anywhere else (another
//! window, another pane, the desktop) a tab stays where it was.

use std::borrow::Cow;
use std::error::Error;
use std::sync::LazyLock;

use cosmic::Element;
use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::clipboard::mime::{AllowedMimeTypes, AsMimeTypes};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget::{self, DndDestination, DndSource, pane_grid, segmented_button};
use serde::{Deserialize, Serialize};

use crate::Message;

/// A tab of this process. Another lume-term is not offered it, nor an older
/// one, which closes a tab as soon as another window takes it.
static TAB_MIME: LazyLock<String> = LazyLock::new(|| format!("application/x-lume-term-tab-{}", std::process::id()));

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabTransfer {
    pub tab_idx: usize,
}

impl AsMimeTypes for TabTransfer {
    fn available(&self) -> Cow<'static, [String]> {
        Cow::Owned(vec![TAB_MIME.clone()])
    }

    fn as_bytes(&self, mime_type: &str) -> Option<Cow<'static, [u8]>> {
        if mime_type == *TAB_MIME {
            serde_json::to_vec(self).ok().map(Cow::Owned)
        } else {
            None
        }
    }
}

impl AllowedMimeTypes for TabTransfer {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec![TAB_MIME.clone()])
    }
}

impl TryFrom<(Vec<u8>, String)> for TabTransfer {
    type Error = Box<dyn Error>;

    fn try_from((data, mime): (Vec<u8>, String)) -> Result<Self, Self::Error> {
        if mime != *TAB_MIME {
            return Err(format!("unexpected mime type: {mime}").into());
        }
        Ok(serde_json::from_slice(&data)?)
    }
}

/// The tab dragged takes the place of the one it was let go on. Whether it is
/// one of `tabs`.
pub fn take_place(
    tabs: &mut segmented_button::Model<segmented_button::SingleSelect>,
    entity: segmented_button::Entity,
    place: usize,
) -> bool {
    let last = tabs.iter().count().saturating_sub(1);
    let moved = tabs.position_set(entity, place.min(last) as u16).is_some();
    if moved {
        tabs.activate(entity);
    }
    moved
}

/// How what is dragged is drawn: on a dark or a light terminal, or in the set
/// `nevoa`.
#[derive(Clone, Copy, Debug)]
pub enum Look {
    Of(bool),
    Nevoa(lume_ui::palette::Palette),
}

/// Wraps a tab pill or sidebar row in a Wayland `DndSource` with a floating
/// macOS-style translucent drag ghost pill.
pub fn drag_source<'a>(
    child: Element<'a, Message>,
    pane: pane_grid::Pane,
    entity: segmented_button::Entity,
    tab_idx: usize,
    title: String,
    look: Look,
) -> Element<'a, Message> {
    let source_id = widget::Id::from(format!("lume-term-tab-src-{pane:?}-{entity:?}"));
    let transfer = TabTransfer { tab_idx };
    let icon_title = if title.is_empty() { "Terminal".to_string() } else { title };
    DndSource::with_id(child, source_id)
        .action(DndAction::Move)
        .drag_threshold(8.0)
        .drag_content(move || transfer.clone())
        .drag_icon(move |offset| {
            let pill = match look {
                Look::Of(dark) => drag_ghost_pill(icon_title.clone(), dark),
                Look::Nevoa(palette) => crate::nevoa::ghost(icon_title.clone(), palette),
            };
            (pill, cosmic::iced::advanced::widget::tree::State::None, -offset)
        })
        .on_start(Some(Message::TabDragStart(pane, entity)))
        .on_cancel(Some(Message::TabDragEnd))
        .on_finish(Some(Message::TabDragEnd))
        .into()
}

/// A tab at `place` that another one can be dropped on.
pub fn drop_zone<'a>(child: Element<'a, Message>, drag_id: u64, place: usize) -> Element<'a, Message> {
    let id = widget::Id::from(format!("lume-term-tab-dst-{drag_id}"));
    DndDestination::for_data::<TabTransfer>(child, move |data, _| Message::TabDrop(place, data))
        .id(id)
        .drag_id(drag_id)
        .action(DndAction::Move)
        .on_enter(move |_, _, _| Message::TabDropHover(place, true))
        .on_leave(move || Message::TabDropHover(place, false))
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

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::Size;
    use cosmic::iced::advanced::clipboard::{Clipboard, DndSource as From, DynIconSurface, IconSurface};
    use cosmic::iced::advanced::layout::Limits;
    use cosmic::iced::advanced::widget::Tree;
    use cosmic::iced::core::renderer::Headless;
    use cosmic::iced::core::{clipboard, mouse};
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
    use cosmic::iced::{Event, Point};

    /// The icon of the drag that starts.
    #[derive(Default)]
    struct Board(Option<IconSurface<Element<'static, ()>>>);

    impl Clipboard for Board {
        fn read(&self, _: clipboard::Kind) -> Option<String> {
            None
        }

        fn write(&mut self, _: clipboard::Kind, _: String) {}

        fn start_dnd(
            &mut self,
            _: bool,
            _: Option<From>,
            icon: Option<DynIconSurface>,
            _: Box<dyn AsMimeTypes + Send + 'static>,
            _: DndAction,
        ) {
            self.0 = icon.map(|icon| icon.downcast::<cosmic::Theme, cosmic::Renderer>());
        }
    }

    /// Another window's tab, of this version or an older one, is not ours, nor
    /// ours theirs: whoever takes one, it closes in the window it came from.
    #[test]
    fn a_tab_is_only_of_its_window() {
        let ours = TabTransfer { tab_idx: 2 };
        let mime = ours.available()[0].clone();
        assert_eq!(TabTransfer::allowed(), ours.available());
        let data = ours.as_bytes(&mime).unwrap().into_owned();
        assert_eq!(TabTransfer::try_from((data.clone(), mime.clone())).unwrap(), ours);
        for theirs in ["application/x-lume-term-tab".to_string(), format!("{mime}0")] {
            assert!(!TabTransfer::allowed().contains(&theirs));
            assert!(ours.as_bytes(&theirs).is_none());
            assert!(TabTransfer::try_from((data.clone(), theirs)).is_err());
        }
    }

    #[test]
    fn a_tab_takes_the_place_it_is_dropped_on() {
        let mut tabs = segmented_button::Model::<segmented_button::SingleSelect>::default();
        let [a, b, c] = [(); 3].map(|()| tabs.insert().id());
        let order = |tabs: &segmented_button::Model<segmented_button::SingleSelect>| tabs.iter().collect::<Vec<_>>();
        assert!(take_place(&mut tabs, c, 0));
        assert_eq!((order(&tabs), tabs.active()), (vec![c, a, b], c));
        assert!(take_place(&mut tabs, c, 9));
        assert_eq!((order(&tabs), tabs.active()), (vec![a, b, c], c));
        // Closed meanwhile: the others stay as they are.
        tabs.remove(a);
        assert!(!take_place(&mut tabs, a, 0));
        assert_eq!(order(&tabs), [b, c]);
    }

    /// A tab dragged has its ghost: the app went down as it was laid out.
    #[test]
    fn a_tab_is_dragged_with_its_ghost() {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let (_, pane) = pane_grid::State::new(());
        let entity = segmented_button::Model::<segmented_button::SingleSelect>::default().insert().id();
        let looks = [Look::Of(true), Look::Nevoa(lume_ui::palette::Palette::current())];
        let titles = ["Terminal", "", "gabriel@lumeos: a title that is much longer than the pill is wide"];
        for (title, look) in titles.iter().flat_map(|title| looks.map(|look| (*title, look))) {
            let tab = widget::Space::new().width(180.0).height(28.0).into();
            let tab = drag_source(tab, pane, entity, 1, title.to_string(), look);
            let size = Size::new(400.0, 100.0);
            let mut ui = UserInterface::build(tab, size, Cache::default(), &mut renderer);
            let mut board = Board::default();
            let mut messages = Vec::new();
            for (x, event) in [
                (20.0, mouse::Event::CursorMoved { position: Point::new(20.0, 10.0) }),
                (20.0, mouse::Event::ButtonPressed(mouse::Button::Left)),
                (40.0, mouse::Event::CursorMoved { position: Point::new(40.0, 10.0) }),
                (60.0, mouse::Event::CursorMoved { position: Point::new(60.0, 10.0) }),
            ] {
                let cursor = mouse::Cursor::Available(Point::new(x, 10.0));
                let _ = ui.update(&[Event::Mouse(event)], cursor, &mut renderer, &mut board, &mut messages);
            }
            // As iced_winit draws it.
            let mut icon = board.0.expect("a drag");
            let mut tree = Tree {
                id: icon.element.as_widget().id(),
                tag: icon.element.as_widget().tag(),
                state: icon.state,
                children: icon.element.as_widget().children(),
            };
            let limits = Limits::new(Size::new(1.0, 1.0), Size::new(800.0, 600.0));
            let laid = icon.element.as_widget_mut().layout(&mut tree, &renderer, &limits).size();
            icon.element.as_widget_mut().diff(&mut tree);
            assert!(laid.width > 0.0 && laid.height > 0.0, "{title:?}: {laid:?}");
        }
    }
}
