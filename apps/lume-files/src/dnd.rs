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
//! In: Move moves on the same disk and copies across disks (COSMIC Files'
//! `cross_device_copy`); Copy copies, and so does anything less clear (no
//! action, Ask): a doubt never removes a file. Ctrl copies, Shift moves even
//! across disks, Ctrl+Shift links (Nautilus). The Trash as the target
//! trashes.
//!
//! Nothing here runs per frame: the payload is built once when the drag
//! starts and the drop is decided once when its data arrives.

use std::borrow::Cow;
use std::error::Error;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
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
/// read by a drag's data when the drop asks for it. Cleared when the window
/// loses the keyboard with no drag of its own going on (or when that drag
/// ends): a key released elsewhere is never told here, and a Shift held
/// over would move the next drag across disks.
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

/// Tests that touch `MODS` take turns.
#[cfg(test)]
pub static MODS_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Mods {
    pub(crate) fn now() -> Self {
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
/// and URIs that are not `file:` are skipped rather than failing the list,
/// and so is what names no file here: another host, a query or a fragment
/// (a file's `?` and `#` come escaped), a NUL byte (`%00`: no path has one,
/// and the Trash panics on it).
fn uri_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| Url::parse(l).ok())
        .filter(|u| u.scheme() == "file" && u.query().is_none() && u.fragment().is_none())
        .filter_map(|u| u.to_file_path().ok())
        .filter(|p| p.is_absolute() && !p.as_os_str().as_bytes().contains(&0))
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
#[derive(Clone, Debug)]
pub enum Plan {
    Op(Operation),
    /// Ctrl+Shift: a link to each item, in the folder.
    Link { paths: Vec<PathBuf>, to: PathBuf },
}

/// Decides a drop: what is dropped, where, with the action the compositor
/// chose. None when it would do nothing: an item onto itself, into its own
/// subfolder, moved to the folder it is in, or nothing of it still there.
/// Touches the disk (it resolves the paths): not on the UI's thread.
pub fn plan(to: &DropTo, dropped: Dropped, action: DndAction) -> Option<Plan> {
    // The folder may have gone, or be a file by now: nothing goes there.
    plan_in(to, dropped, action, real_path, |p| std::fs::canonicalize(p).ok().filter(|p| p.is_dir()))
}

/// Where `p` really is: its folder resolved (symlinks, `..`), its own name
/// kept (a link is moved or copied as a link, not as what it points to).
/// None when it is not there.
pub fn real_path(p: &Path) -> Option<PathBuf> {
    let name = p.file_name()?;
    let real = std::fs::canonicalize(p.parent()?).ok()?.join(name);
    real.symlink_metadata().is_ok().then_some(real)
}

/// `plan`, with how a dropped path (`real`) and the target folder (`folder`)
/// are found on disk.
fn plan_in(
    to: &DropTo,
    dropped: Dropped,
    action: DndAction,
    real: impl Fn(&Path) -> Option<PathBuf>,
    folder: impl Fn(&Path) -> Option<PathBuf>,
) -> Option<Plan> {
    let mods = dropped.mods.unwrap_or_default();
    // What is still there, with where it really is.
    let mut items: Vec<(PathBuf, PathBuf)> = dropped
        .paths
        .into_iter()
        .filter(|p| p.is_absolute())
        .filter_map(|p| real(&p).map(|r| (p, r)))
        .collect();
    let to = match to {
        DropTo::Trash => {
            let paths: Vec<PathBuf> = items.into_iter().map(|(p, _)| p).collect();
            return (!paths.is_empty()).then_some(Plan::Op(Operation::Delete { paths }));
        }
        DropTo::Folder(to) => to.clone(),
    };
    let real_to = folder(&to)?;
    // Not into itself, by any way there; the rest of the batch still goes.
    items.retain(|(_, r)| !real_to.starts_with(r));
    if items.is_empty() {
        return None;
    }
    let in_place = items.iter().all(|(_, r)| r.parent() == Some(real_to.as_path()));
    let paths: Vec<PathBuf> = items.into_iter().map(|(p, _)| p).collect();
    match (mods.ctrl, mods.shift) {
        (true, true) => return Some(Plan::Link { paths, to }),
        (true, false) => return Some(Plan::Op(Operation::Copy { paths, to })),
        (false, true) if in_place => return None,
        (false, true) => return Some(Plan::Op(Operation::Move { paths, to, cross_device_copy: false })),
        (false, false) => {}
    }
    if action == DndAction::Move {
        (!in_place).then_some(Plan::Op(Operation::Move { paths, to, cross_device_copy: true }))
    } else if action.contains(DndAction::Copy) {
        Some(Plan::Op(Operation::Copy { paths, to }))
    } else if in_place {
        // Nothing chosen (no action, Ask): not even a duplicate.
        None
    } else {
        Some(Plan::Op(Operation::Copy { paths, to }))
    }
}

/// A drag's payload: the paths, the icon under the pointer and where it sits
/// from the pointer.
pub struct Payload {
    pub paths: Vec<PathBuf>,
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
            .class(cosmic::style::Text::Color(if crate::look::nevoa() { crate::look::palette().control.on_accent } else { Color::WHITE }));
        let pill = widget::container(name)
            .padding([2.0, 8.0])
            .max_width(NAME_W)
            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(t.cosmic().accent_color().into())),
                    border: Border {
                        radius: if crate::look::nevoa() { lume_ui::tokens::now().control.radius_tiny } else { 6.0 }.into(),
                        ..Default::default()
                    },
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
    let badge: Element<'static, ()> = if crate::look::nevoa() {
        use lume_ui::shell::label;
        label::label(count_label(count), label::Kind::Solid, crate::look::palette()).view()
    } else {
        badge.into()
    };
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
        let _turn = MODS_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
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

    #[test]
    fn a_uri_list_names_only_files_here() {
        let only = |list: &str| Dropped::try_from((list.as_bytes().to_vec(), URI_LIST.to_string())).map(|d| d.paths);
        // A NUL byte, a query, a fragment, another host: none is a file here.
        assert!(only("file:///tmp/a%00b\n").is_err());
        assert!(only("file:///tmp/a?x=1\n").is_err());
        assert!(only("file:///tmp/a#y\n").is_err());
        assert!(only("file://otherhost/tmp/a\n").is_err());
        // The same characters escaped are a file's name; localhost is here.
        assert_eq!(only("file:///tmp/a%3Fx%23y\n").unwrap(), [p("/tmp/a?x#y")]);
        assert_eq!(only("file://localhost/tmp/a\n").unwrap(), [p("/tmp/a")]);
        // The rest of a list still goes.
        assert_eq!(only("file:///tmp/a%00b\nfile:///tmp/c\n").unwrap(), [p("/tmp/c")]);
        // Dots are resolved by the URL itself.
        assert_eq!(only("file:///d/sub/../a.txt\n").unwrap(), [p("/d/a.txt")]);
    }

    fn drop(paths: &[&str], mods: Option<Mods>) -> Dropped {
        Dropped { paths: paths.iter().map(|s| p(s)).collect(), mods }
    }

    /// `plan` over paths that are all there, as they are written.
    fn plan(to: &DropTo, dropped: Dropped, action: DndAction) -> Option<Plan> {
        plan_in(to, dropped, action, |p| Some(p.to_path_buf()), |p| Some(p.to_path_buf()))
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
        // From another app: what the compositor chose; in doubt, a copy.
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Move)), "auto");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Copy)), "copy");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::Ask)), "copy");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), DndAction::empty())), "copy");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], None), both)), "copy");
        assert_eq!(kind(plan(&to, drop(&["/d/a"], None), DndAction::Ask)), "none");
        // From lume-files: its keys.
        let m = |ctrl, shift| Some(Mods { ctrl, shift });
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(false, false)), DndAction::Move)), "auto");
        assert_eq!(kind(plan(&to, drop(&["/s/a"], m(false, false)), both)), "copy");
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

    /// A scratch folder of its own, gone when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lume-files-dnd-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_folder_is_not_dropped_into_itself_by_way_of_a_link() {
        let t = Scratch::new("self");
        let d = &t.0;
        std::fs::create_dir_all(d.join("real/sub")).unwrap();
        std::fs::create_dir_all(d.join("x")).unwrap();
        std::fs::write(d.join("x/y"), b"y").unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
        let to = DropTo::Folder(d.join("link/sub"));
        let dropped = Dropped { paths: vec![d.join("real"), d.join("x/y"), d.join("gone")], mods: None };
        // The folder itself stays out, and what is gone; the rest goes.
        match super::plan(&to, dropped, DndAction::Move) {
            Some(Plan::Op(Operation::Move { paths, to: dest, cross_device_copy: true })) => {
                assert_eq!(paths, [d.join("x/y")]);
                assert_eq!(dest, d.join("link/sub"));
            }
            other => panic!("{other:?}"),
        }
        // Moved to where it is, by way of `..` and a link: nothing.
        let here = Dropped { paths: vec![d.join("real/sub/../sub")], mods: None };
        assert!(super::plan(&DropTo::Folder(d.join("link")), here, DndAction::Move).is_none());
        // A link is taken as a link, not as what it points to.
        assert_eq!(real_path(&d.join("link")), Some(std::fs::canonicalize(d).unwrap().join("link")));
        assert_eq!(real_path(&d.join("gone")), None);
    }
}
