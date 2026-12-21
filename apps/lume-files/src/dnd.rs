// SPDX-License-Identifier: GPL-3.0-only
//! Files dragged out of the folder pane and dropped into it, over Wayland's
//! `wl_data_device` (libcosmic's clipboard), as COSMIC Files' tab does it.
//!
//! Out: the drag offers what COSMIC Files offers (`text/uri-list`,
//! `x-special/gnome-copied-files`, `text/plain`) and, first, our own
//! `application/x-lume-files-drag`: the same URIs under a line with the
//! source's Ctrl and Shift *at the moment the drop asks for the data*. On
//! Wayland the keyboard stays with the window the drag started in, so a
//! lume-files window that receives the drop learns the modifiers from the
//! one that sent it (another tab, another window).
//!
//! In: Copy copies; Move moves on the same disk and copies across disks
//! (COSMIC Files' `cross_device_copy`); Ctrl copies, Shift moves even across
//! disks, Ctrl+Shift links (Nautilus). The Trash as the target trashes.
//!
//! Nothing here runs per frame: the payload is built once when the drag
//! starts and the drop is decided once when its data arrives.

use std::borrow::Cow;
use std::error::Error;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::clipboard::mime::{AllowedMimeTypes, AsMimeTypes};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Rectangle, Shadow, Vector};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::widget;
use cosmic::Element;
use cosmic_files::clipboard::{ClipboardCopy, ClipboardKind};
use cosmic_files::item::Item;
use cosmic_files::operation::Operation;
use url::Url;

/// Our own format: `lume-files 1 <ctrl><shift>` then the URIs.
pub const LUME_MIME: &str = "application/x-lume-files-drag";
const GNOME_COPIED: &str = "x-special/gnome-copied-files";
const URI_LIST: &str = "text/uri-list";

/// The pointer travel (logical px) after which a press on an item drags it.
/// One more than the marquee's: a shaky second click of a double click
/// still opens.
pub const THRESHOLD: f32 = 6.0;

/// The modifiers of the focused lume-files window (`Message::Modifiers`),
/// read by a drag's data when the drop asks for it.
static MODS: AtomicU8 = AtomicU8::new(0);
const CTRL: u8 = 1;
const SHIFT: u8 = 2;

pub fn set_modifiers(ctrl: bool, shift: bool) {
    MODS.store(u8::from(ctrl) * CTRL | u8::from(shift) * SHIFT, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
}

impl Mods {
    fn now() -> Self {
        let bits = MODS.load(Ordering::Relaxed);
        Self { ctrl: bits & CTRL != 0, shift: bits & SHIFT != 0 }
    }
}

/// What a drag out of lume-files carries.
#[derive(Clone, Debug)]
pub struct DragOut {
    copy: ClipboardCopy,
}

impl DragOut {
    pub fn new(paths: &[PathBuf]) -> Self {
        Self { copy: ClipboardCopy::new(ClipboardKind::Copy, paths) }
    }

    fn lume_bytes(&self, mods: Mods) -> Vec<u8> {
        let mut out = format!("lume-files 1 {}{}\n", u8::from(mods.ctrl), u8::from(mods.shift)).into_bytes();
        out.extend_from_slice(&self.copy.text_uri_list);
        out
    }
}

impl AsMimeTypes for DragOut {
    fn available(&self) -> Cow<'static, [String]> {
        let mut all = Vec::with_capacity(self.copy.available.len() + 1);
        all.push(LUME_MIME.to_string());
        all.extend(self.copy.available.iter().cloned());
        Cow::Owned(all)
    }

    fn as_bytes(&self, mime_type: &str) -> Option<Cow<'static, [u8]>> {
        if mime_type == LUME_MIME {
            Some(Cow::Owned(self.lume_bytes(Mods::now())))
        } else {
            self.copy.as_bytes(mime_type)
        }
    }
}

/// What a drop into lume-files brought.
#[derive(Clone, Debug)]
pub struct Dropped {
    pub paths: Vec<PathBuf>,
    /// Set by a lume-files source: its Ctrl and Shift at the drop.
    pub mods: Option<Mods>,
}

impl AllowedMimeTypes for Dropped {
    fn allowed() -> Cow<'static, [String]> {
        Cow::Owned(vec![LUME_MIME.to_string(), GNOME_COPIED.to_string(), URI_LIST.to_string()])
    }
}

/// The local files of a `text/uri-list` (RFC 2483): comments, blank lines
/// and URIs that are not `file:` are skipped rather than failing the list.
fn uri_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| Url::parse(l).ok())
        .filter(|u| u.scheme() == "file")
        .filter_map(|u| u.to_file_path().ok())
        .collect()
}

impl TryFrom<(Vec<u8>, String)> for Dropped {
    type Error = Box<dyn Error>;

    fn try_from((data, mime): (Vec<u8>, String)) -> Result<Self, Self::Error> {
        let text = std::str::from_utf8(&data)?;
        let (paths, mods) = match mime.as_str() {
            LUME_MIME => {
                let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
                let bits = head.strip_prefix("lume-files 1 ").ok_or("unknown lume-files drag")?;
                let bits = bits.trim().as_bytes();
                let mods = Mods {
                    ctrl: bits.first() == Some(&b'1'),
                    shift: bits.get(1) == Some(&b'1'),
                };
                (uri_paths(rest), Some(mods))
            }
            // The first line is copy or cut; a drag's action decides.
            GNOME_COPIED => (uri_paths(text.split_once('\n').map_or("", |(_, rest)| rest)), None),
            URI_LIST => (uri_paths(text), None),
            _ => return Err(format!("unsupported mime type {mime:?}").into()),
        };
        if paths.is_empty() {
            return Err("no local files in the drop".into());
        }
        Ok(Self { paths, mods })
    }
}

/// Where a drop lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropTo {
    Folder(PathBuf),
    Trash,
}

/// What a drop does.
#[derive(Debug)]
pub enum Plan {
    Op(Operation),
    /// Ctrl+Shift: a link to each item, in the folder.
    Link { paths: Vec<PathBuf>, to: PathBuf },
}

/// Decides a drop: what is dropped, where, with the action the compositor
/// chose (`Copy`/`Move`/`Ask`). None when it would do nothing (an item onto
/// itself, into its own subfolder, or moved to the folder it is in).
pub fn plan(to: &DropTo, dropped: Dropped, action: DndAction) -> Option<Plan> {
    let mods = dropped.mods.unwrap_or_default();
    let mut paths = dropped.paths;
    let to = match to {
        DropTo::Trash => {
            paths.retain(|p| p.is_absolute());
            return (!paths.is_empty()).then_some(Plan::Op(Operation::Delete { paths }));
        }
        DropTo::Folder(to) => to.clone(),
    };
    paths.retain(|p| !to.starts_with(p));
    if paths.is_empty() {
        return None;
    }
    let in_place = paths.iter().all(|p| p.parent() == Some(to.as_path()));
    match (mods.ctrl, mods.shift) {
        (true, true) => return Some(Plan::Link { paths, to }),
        (true, false) => return Some(Plan::Op(Operation::Copy { paths, to })),
        (false, true) if in_place => return None,
        (false, true) => return Some(Plan::Op(Operation::Move { paths, to, cross_device_copy: false })),
        (false, false) => {}
    }
    if action.contains(DndAction::Copy) && !action.contains(DndAction::Move) {
        Some(Plan::Op(Operation::Copy { paths, to }))
    } else if in_place {
        None
    } else {
        Some(Plan::Op(Operation::Move { paths, to, cross_device_copy: true }))
    }
}

/// A drag's payload: the paths, the icon under the pointer and where it sits
/// from the pointer, the positions dragged.
pub struct Payload {
    pub paths: Vec<PathBuf>,
    pub positions: Vec<usize>,
    pub icon: Element<'static, ()>,
    pub offset: Vector,
}

/// The icon's nominal size in a drag.
const ICON: u16 = 64;
/// Each item behind the first in the pile, up and right.
const PILE: f32 = 7.0;
/// The count badge.
const BADGE_H: f32 = 22.0;
/// The name under a single item.
const NAME_W: f32 = 168.0;

/// macOS's drag image: the item's thumbnail or icon with its name on an
/// accent pill; for several, a pile of up to three with a red count badge.
/// `items`: the one pressed first.
pub fn icon(items: &[&Item], count: usize, scale: f32) -> (Element<'static, ()>, Vector) {
    let side = f32::from(ICON) + 2.0 * crate::icons::MARGIN;
    let px = f32::from(ICON);
    let one = |item: &Item| -> Element<'static, ()> {
        crate::icons::item(item, ICON, px, scale, &item.icon_handle_grid, true)
    };
    let dark = cosmic::theme::is_dark();
    if count <= 1 {
        let Some(item) = items.first() else {
            return (widget::Space::new().width(1.0).height(1.0).into(), Vector::ZERO);
        };
        let name = lume_ui::text::emphasized(item.display_name.clone(), lume_ui::text::Style::Callout)
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::Middle(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(Color::WHITE));
        let pill = widget::container(name)
            .padding([2.0, 8.0])
            .max_width(NAME_W)
            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(t.cosmic().accent_color().into())),
                    border: Border { radius: 6.0.into(), ..Default::default() },
                    ..Default::default()
                }
            })));
        let column = widget::column::with_capacity(2)
            .push(widget::container(one(item)).center_x(NAME_W).height(side))
            .push(widget::container(pill).center_x(NAME_W))
            .spacing(3.0)
            .width(NAME_W);
        let h = side + 3.0 + 22.0;
        let element = widget::container(column).width(NAME_W).height(h).into();
        return (element, Vector::new(-NAME_W / 2.0, -side / 2.0));
    }
    let shown = items.len().min(3);
    let behind = shown.saturating_sub(1) as f32 * PILE;
    let w = side + behind + BADGE_H / 2.0;
    let h = side + behind + BADGE_H / 2.0;
    // Back to front: the first item in front, at the bottom left.
    let mut layers: Vec<Element<'static, ()>> = Vec::with_capacity(shown + 1);
    for (k, item) in items.iter().take(shown).enumerate().rev() {
        let up = k as f32 * PILE;
        layers.push(
            widget::container(one(item))
                .width(w)
                .height(h)
                .padding([BADGE_H / 2.0 + behind - up, 0.0, 0.0, up])
                .into(),
        );
    }
    let red = if dark { Color::from_rgb8(0xFF, 0x45, 0x3A) } else { Color::from_rgb8(0xFF, 0x3B, 0x30) };
    let label = lume_ui::text::emphasized(count_label(count), lume_ui::text::Style::Subheadline)
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(Color::WHITE));
    let badge = widget::container(label)
        .padding([0.0, 6.0])
        .height(BADGE_H)
        .width(Length::Shrink)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_: &cosmic::Theme| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(red)),
                border: Border { radius: (BADGE_H / 2.0).into(), width: 1.5, color: Color::WHITE },
                shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.25), offset: Vector::new(0.0, 1.0), blur_radius: 3.0 },
                ..Default::default()
            }
        })));
    let badge_min = widget::container(badge).width(Length::Shrink).height(BADGE_H);
    layers.push(widget::container(badge_min).width(w).height(h).align_x(Alignment::End).into());
    let stack = cosmic::iced::widget::Stack::with_children(layers).width(w).height(h);
    let element = widget::container(stack).width(w).height(h).into();
    // The pointer at the front icon's middle.
    (element, Vector::new(-side / 2.0, -(BADGE_H / 2.0 + behind + side / 2.0)))
}

fn count_label(count: usize) -> String {
    if count > 9999 { "9999+".into() } else { count.to_string() }
}

/// The rectangle of `inner` in screen coordinates, from its content
/// coordinates in a pane at `bounds` scrolled by `scroll_y`.
pub fn on_screen(content: Rectangle, bounds: Rectangle, scroll_y: f32) -> Rectangle {
    Rectangle { x: bounds.x + content.x, y: bounds.y + content.y - scroll_y, ..content }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn our_drag_carries_the_modifiers_of_the_drop_moment() {
        let out = DragOut::new(&[p("/home/u/a b.txt"), p("/home/u/c")]);
        assert_eq!(out.available()[0], LUME_MIME);
        assert!(out.available().iter().any(|m| m == "text/uri-list"));
        assert!(out.available().iter().any(|m| m == "x-special/gnome-copied-files"));
        set_modifiers(true, false);
        let bytes = out.as_bytes(LUME_MIME).unwrap().into_owned();
        set_modifiers(false, false);
        let got = Dropped::try_from((bytes, LUME_MIME.to_string())).unwrap();
        assert_eq!(got.paths, [p("/home/u/a b.txt"), p("/home/u/c")]);
        assert_eq!(got.mods, Some(Mods { ctrl: true, shift: false }));
        let uris = out.as_bytes("text/uri-list").unwrap();
        assert_eq!(std::str::from_utf8(&uris).unwrap(), "file:///home/u/a%20b.txt\r\nfile:///home/u/c\r\n");
    }

    #[test]
    fn a_uri_list_keeps_its_local_files() {
        let list = "# comment\r\nfile:///tmp/x\r\n\r\nhttps://example.com/y.png\nfile:///tmp/%C3%A9\n";
        let got = Dropped::try_from((list.as_bytes().to_vec(), URI_LIST.to_string())).unwrap();
        assert_eq!(got.paths, [p("/tmp/x"), p("/tmp/é")]);
        assert_eq!(got.mods, None);
        assert!(Dropped::try_from((b"https://a/b\n".to_vec(), URI_LIST.to_string())).is_err());
        let gnome = "cut\nfile:///tmp/z";
        let got = Dropped::try_from((gnome.as_bytes().to_vec(), GNOME_COPIED.to_string())).unwrap();
        assert_eq!(got.paths, [p("/tmp/z")]);
    }

    fn drop(paths: &[&str], mods: Option<Mods>) -> Dropped {
        Dropped { paths: paths.iter().map(|s| p(s)).collect(), mods }
    }

    fn kind(plan: Option<Plan>) -> &'static str {
        match plan {
            None => "none",
            Some(Plan::Link { .. }) => "link",
            Some(Plan::Op(Operation::Copy { .. })) => "copy",
            Some(Plan::Op(Operation::Move { cross_device_copy: true, .. })) => "auto",
            Some(Plan::Op(Operation::Move { cross_device_copy: false, .. })) => "move",
            Some(Plan::Op(Operation::Delete { .. })) => "trash",
            Some(Plan::Op(_)) => "other",
        }
    }

    #[test]
    fn the_action_and_the_modifiers_decide() {
        let to = DropTo::Folder(p("/d"));
        let both = DndAction::Copy | DndAction::Move;
        // From another app: what the compositor chose.
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Move)), "auto");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Copy)), "copy");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Ask)), "auto");
        // From lume-files: its keys.
        let m = |ctrl, shift| Some(Mods { ctrl, shift });
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(false, false)), both)), "auto");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(true, false)), DndAction::Move)), "copy");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(false, true)), DndAction::Copy)), "move");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(true, true)), DndAction::Move)), "link");
        assert_eq!(kind(plan(&DropTo::Trash, drop(&["/s/a"], m(true, false)), both)), "trash");
    }

    #[test]
    fn a_drop_that_would_do_nothing_does_nothing() {
        let to = DropTo::Folder(p("/d"));
        // Moved to where it is.
        assert_eq!(kind(plan(&to, drop(&["/d/a"], None), DndAction::Move)), "none");
        assert_eq!(kind(plan(&to, drop(&["/d/a"], Some(Mods { ctrl: false, shift: true })), DndAction::Move)), "none");
        // Copied where it is: a duplicate, as the Finder's Option-drag.
        assert_eq!(kind(plan(&to, drop(&["/d/a"], Some(Mods { ctrl: true, shift: false })), DndAction::Move)), "copy");
        // Onto itself or into its own subfolder.
        assert_eq!(kind(plan(&to, drop(&["/d"], None), DndAction::Move)), "none");
        assert_eq!(kind(plan(&DropTo::Folder(p("/d/e/f")), drop(&["/d"], None), DndAction::Move)), "none");
        // Only the ones that can go.
        match plan(&DropTo::Folder(p("/d/e")), drop(&["/d", "/x/y"], None), DndAction::Move) {
            Some(Plan::Op(Operation::Move { paths, .. })) => assert_eq!(paths, [p("/x/y")]),
            other => panic!("{other:?}"),
        }
    }
}
