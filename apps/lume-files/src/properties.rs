// SPDX-License-Identifier: GPL-3.0-only
//! Modal Properties dialog for a file, a folder, Trash, or a multi-item
//! selection.
//!
//! Displays a 64 px icon (or thumbnail when available), the name, and
//! label/value rows (dim label left, selectable value right): MIME type
//! description, size (recursively summed off the UI thread for folders and
//! multi-selections, showing "Calculating…" until done and cancellable on
//! close), `~`-abbreviated parent location, free space for folders, full
//! Modified/Accessed/Created dates (`crate::dates::full`), Owner/Group, and
//! Unix permissions (`rwxr-xr-x` + octal).
//!
//! The dialog keeps an internal [`Section`] so future milestones (P6: editable
//! permissions and default "Open With" application) can add tabs/sections
//! without restructuring the modal.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, ContentFit, Length};
use cosmic::widget;
use cosmic::{Element, theme};
use cosmic_files::item::{Item, ItemMetadata, ItemThumbnail};
use cosmic_files::mime_app::Mime;

use crate::{Message, dates, ops, view};

/// Modal width (px), matching the other dialogs in `ops.rs`.
pub const DIALOG_WIDTH: f32 = 420.0;
/// Large icon / thumbnail size in the dialog header (px).
const HEADER_ICON_PX: u16 = 64;
/// Fixed left column width for dim row labels (px).
const LABEL_W: f32 = 108.0;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Active section of the Properties dialog (prepared for P6 tabs such as
/// editable Permissions and "Open With").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
}

/// Async events delivered back to the open Properties dialog.
#[derive(Clone, Debug)]
pub enum Event {
    SizeReady { id: u64, items: u64, bytes: u64 },
}

#[derive(Clone, Debug)]
enum HeaderIcon {
    Thumbnail(ItemThumbnail),
    Handle(widget::icon::Handle),
}

#[derive(Clone, Debug)]
enum SizeState {
    /// Already known without walking (single regular file or non-local item).
    Fixed(String),
    /// Background recursive walk is in progress.
    Calculating,
    /// Finished recursive walk for a single folder: `"N items, X"`.
    Folder { items: u64, bytes: u64 },
    /// Finished total for multiple selected items: `"X"`.
    Multi { bytes: u64 },
}

/// State of the modal Properties dialog.
#[derive(Debug)]
pub struct Properties {
    id: u64,
    section: Section,
    icon: HeaderIcon,
    title: String,
    mime_type: Option<String>,
    size: SizeState,
    is_multi: bool,
    location: Option<String>,
    original_location: Option<String>,
    symlink_target: Option<String>,
    free_space: Option<String>,
    modified: Option<String>,
    accessed: Option<String>,
    created: Option<String>,
    deleted: Option<String>,
    owner: Option<String>,
    group: Option<String>,
    permissions: Option<String>,
    /// Shared cancellation flag for any in-flight recursive size calculation.
    cancel: Arc<AtomicBool>,
}

impl Properties {
    /// Opens Properties for a single filesystem folder (e.g. the current folder
    /// from the header "⋯" menu or empty-space context menu).
    pub fn for_folder(path: PathBuf) -> (Self, Task<Message>) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));

        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let icon = HeaderIcon::Handle(cosmic_files::item::folder_icon(&path, HEADER_ICON_PX));
        let sym_meta = fs::symlink_metadata(&path).ok();
        let meta = fs::metadata(&path).ok().or_else(|| sym_meta.clone());
        let symlink_target = sym_meta
            .as_ref()
            .filter(|m| m.file_type().is_symlink())
            .and_then(|_| fs::read_link(&path).ok())
            .map(|t| t.display().to_string());
        let mime_type = Some(if symlink_target.is_some() {
            "Link to Folder".into()
        } else {
            "Folder".into()
        });
        let location = path.parent().map(abbreviate_home);
        let free_space = view::free_space(&path).map(cosmic_files::format_size);
        let (modified, accessed, created, owner, group, permissions) = extract_meta(meta.as_ref());

        let props = Self {
            id,
            section: Section::General,
            icon,
            title,
            mime_type,
            size: SizeState::Calculating,
            is_multi: false,
            location,
            original_location: None,
            symlink_target,
            free_space,
            modified,
            accessed,
            created,
            deleted: None,
            owner,
            group,
            permissions,
            cancel: Arc::clone(&cancel),
        };
        let task = spawn_dir_size(id, vec![path], false, cancel);
        (props, task)
    }

    /// Opens Properties for the Trash location.
    pub fn for_trash(item_count: usize) -> (Self, Task<Message>) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let icon_name = if item_count == 0 { "user-trash" } else { "user-trash-full" };
        let icon = HeaderIcon::Handle(
            widget::icon::from_name(icon_name).prefer_svg(true).size(HEADER_ICON_PX).handle(),
        );
        let trash_files = dirs::data_local_dir().map(|d| d.join("Trash/files"));
        let existing_dir = trash_files.filter(|p| p.is_dir());

        let (size, free_space, meta, task) = if let Some(dir) = existing_dir {
            let free = view::free_space(&dir).map(cosmic_files::format_size);
            let meta = fs::metadata(&dir).ok();
            let task = spawn_dir_size(id, vec![dir], false, Arc::clone(&cancel));
            (SizeState::Calculating, free, meta, task)
        } else {
            let free = dirs::data_local_dir()
                .and_then(|d| view::free_space(&d))
                .map(cosmic_files::format_size);
            (SizeState::Folder { items: 0, bytes: 0 }, free, None, Task::none())
        };

        let (modified, accessed, created, owner, group, permissions) = extract_meta(meta.as_ref());
        let props = Self {
            id,
            section: Section::General,
            icon,
            title: "Trash".into(),
            mime_type: Some("Folder".into()),
            size,
            is_multi: false,
            location: Some("trash:///".into()),
            original_location: None,
            symlink_target: None,
            free_space,
            modified,
            accessed,
            created,
            deleted: None,
            owner,
            group,
            permissions,
            cancel,
        };
        (props, task)
    }

    /// Opens Properties for one or more selected items.
    pub fn for_items(items: &[&Item]) -> Option<(Self, Task<Message>)> {
        match items {
            [] => None,
            [item] => Some(Self::for_single_item(item)),
            many => Some(Self::for_multi_items(many)),
        }
    }

    fn for_single_item(item: &Item) -> (Self, Task<Message>) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        let path_opt = item.path_opt().cloned();

        let icon = header_icon_for_item(item);
        let title = item.name.clone();

        let (trash_orig, deleted) = match &item.metadata {
            ItemMetadata::Trash { entry, .. } => (
                entry.original_path.parent().map(abbreviate_home),
                entry.time_deleted.map(dates::full),
            ),
            _ => (None, None),
        };
        let is_trash_item = matches!(item.metadata, ItemMetadata::Trash { .. });

        let sym_meta = path_opt.as_deref().and_then(|p| fs::symlink_metadata(p).ok());
        let follow_meta = path_opt.as_deref().and_then(|p| fs::metadata(p).ok());
        let is_symlink = sym_meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        let broken_link = is_symlink && follow_meta.is_none();
        let symlink_target = if is_symlink {
            path_opt
                .as_deref()
                .and_then(|p| fs::read_link(p).ok())
                .map(|t| t.display().to_string())
        } else {
            None
        };

        let meta = follow_meta.as_ref().or(sym_meta.as_ref());
        let is_dir = meta.map_or_else(|| item.metadata.is_dir(), fs::Metadata::is_dir);

        let mime_type = Some(if broken_link {
            "Broken link".into()
        } else if is_symlink {
            let desc = if is_dir { "Folder".into() } else { mime_description(&item.mime) };
            format!("Link to {desc}")
        } else if is_dir {
            "Folder".into()
        } else {
            mime_description(&item.mime)
        });

        let (size, task) = if is_dir && !is_symlink {
            if let Some(path) = path_opt.clone() {
                (SizeState::Calculating, spawn_dir_size(id, vec![path], false, Arc::clone(&cancel)))
            } else if let Some(&count) = item.metadata.children_count() {
                (SizeState::Fixed(format_item_count(count as u64)), Task::none())
            } else {
                (SizeState::Fixed("Unknown".into()), Task::none())
            }
        } else if let Some(m) = sym_meta.as_ref().filter(|_| is_symlink).or(meta) {
            (SizeState::Fixed(format_file_size(m.len())), Task::none())
        } else if let Some(bytes) = item.metadata.file_size() {
            (SizeState::Fixed(format_file_size(bytes)), Task::none())
        } else {
            (SizeState::Fixed("Unknown".into()), Task::none())
        };

        let location = if is_trash_item {
            Some("Trash".into())
        } else {
            path_opt.as_deref().and_then(Path::parent).map(abbreviate_home)
        };
        let free_space = if is_dir && !broken_link {
            path_opt.as_deref().and_then(view::free_space).map(cosmic_files::format_size)
        } else {
            None
        };

        let (mut modified, accessed, created, owner, group, permissions) = extract_meta(meta);
        if modified.is_none() {
            modified = item.metadata.modified().map(dates::full);
        }

        let props = Self {
            id,
            section: Section::General,
            icon,
            title,
            mime_type,
            size,
            is_multi: false,
            location,
            original_location: trash_orig,
            symlink_target,
            free_space,
            modified,
            accessed,
            created,
            deleted,
            owner,
            group,
            permissions,
            cancel,
        };
        (props, task)
    }

    fn for_multi_items(items: &[&Item]) -> (Self, Task<Message>) {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));

        let all_dirs = items.iter().all(|i| i.metadata.is_dir());
        let icon_name = if all_dirs { "folder" } else { "text-x-generic" };
        let icon = HeaderIcon::Handle(
            widget::icon::from_name(icon_name).prefer_svg(true).size(HEADER_ICON_PX).handle(),
        );
        let title = format!("{} items", items.len());

        let first_desc = items.first().map(|i| {
            if i.metadata.is_dir() { "Folder".into() } else { mime_description(&i.mime) }
        });
        let same_type = first_desc.as_ref().is_some_and(|first| {
            items.iter().skip(1).all(|i| {
                let d = if i.metadata.is_dir() { "Folder".into() } else { mime_description(&i.mime) };
                d == *first
            })
        });
        let mime_type = if same_type { first_desc } else { Some("Multiple types".into()) };

        let parents: Vec<Option<&Path>> =
            items.iter().map(|i| i.path_opt().and_then(|p| p.parent())).collect();
        let location = match parents.first().copied().flatten() {
            Some(first) if parents.iter().all(|p| *p == Some(first)) => Some(abbreviate_home(first)),
            _ => Some("Multiple locations".into()),
        };

        let has_dir_path = items.iter().any(|i| i.metadata.is_dir() && i.path_opt().is_some());
        let paths: Vec<PathBuf> = items.iter().filter_map(|i| i.path_opt().cloned()).collect();

        let (size, task) = if has_dir_path {
            (SizeState::Calculating, spawn_dir_size(id, paths, true, Arc::clone(&cancel)))
        } else {
            let total: u64 = items.iter().filter_map(|i| i.metadata.file_size()).sum();
            (SizeState::Multi { bytes: total }, Task::none())
        };

        let props = Self {
            id,
            section: Section::General,
            icon,
            title,
            mime_type,
            size,
            is_multi: true,
            location,
            original_location: None,
            symlink_target: None,
            free_space: None,
            modified: None,
            accessed: None,
            created: None,
            deleted: None,
            owner: None,
            group: None,
            permissions: None,
            cancel,
        };
        (props, task)
    }

    /// Cancels any running recursive folder-size calculation.
    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Applies an async update if it belongs to this dialog instance.
    pub fn update(&mut self, event: Event) {
        match event {
            Event::SizeReady { id, items, bytes } if id == self.id => {
                self.size = if self.is_multi {
                    SizeState::Multi { bytes }
                } else {
                    SizeState::Folder { items, bytes }
                };
            }
            Event::SizeReady { .. } => {}
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        let space = theme::spacing();
        let mut col = widget::column::with_capacity(5)
            .push(self.header_view())
            .push(rule())
            .spacing(space.space_s);

        match self.section {
            Section::General => {
                col = col.push(self.general_view());
            }
        }

        col = col.push(self.footer_view());
        col.into()
    }

    fn header_view(&self) -> Element<'_, Message> {
        let px = f32::from(HEADER_ICON_PX);
        let radius = lume_ui::tokens::RADIUS_CTL;
        let icon: Element<'_, Message> = match &self.icon {
            HeaderIcon::Thumbnail(ItemThumbnail::Image(handle, _)) => widget::image(handle.clone())
                .width(Length::Fixed(px))
                .height(Length::Fixed(px))
                .content_fit(ContentFit::Contain)
                .filter_method(widget::image::FilterMethod::Linear)
                .border_radius(radius)
                .into(),
            HeaderIcon::Thumbnail(ItemThumbnail::Svg(handle)) => widget::svg(handle.clone())
                .width(Length::Fixed(px))
                .height(Length::Fixed(px))
                .content_fit(ContentFit::Contain)
                .into(),
            HeaderIcon::Handle(handle) => widget::icon::icon(handle.clone())
                .size(HEADER_ICON_PX)
                .content_fit(ContentFit::Contain)
                .into(),
            HeaderIcon::Thumbnail(_) => widget::icon::from_name("text-x-generic")
                .size(HEADER_ICON_PX)
                .into(),
        };

        let title = widget::selectable_text(self.title.as_str())
            .size(lume_ui::text::Style::Headline.size())
            .font(lume_ui::text::Style::Headline.font())
            .wrapping(Wrapping::WordOrGlyph)
            .width(Length::Fill);

        widget::row::with_capacity(2)
            .push(icon)
            .push(title)
            .spacing(14)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }

    fn general_view(&self) -> Element<'_, Message> {
        let mut groups: Vec<Vec<(&'static str, String)>> = Vec::with_capacity(3);

        // Basic identity, size, location, free space.
        let mut basic = Vec::with_capacity(6);
        if let Some(ty) = &self.mime_type {
            basic.push(("Type", ty.clone()));
        }
        basic.push(("Size", self.size_display()));
        if let Some(loc) = &self.location {
            basic.push(("Location", loc.clone()));
        }
        if let Some(orig) = &self.original_location {
            basic.push(("Original", orig.clone()));
        }
        if let Some(target) = &self.symlink_target {
            basic.push(("Target", target.clone()));
        }
        if let Some(free) = &self.free_space {
            basic.push(("Free space", free.clone()));
        }
        if !basic.is_empty() {
            groups.push(basic);
        }

        // Timestamps.
        let mut times = Vec::with_capacity(4);
        if let Some(m) = &self.modified {
            times.push(("Modified", m.clone()));
        }
        if let Some(a) = &self.accessed {
            times.push(("Accessed", a.clone()));
        }
        if let Some(c) = &self.created {
            times.push(("Created", c.clone()));
        }
        if let Some(d) = &self.deleted {
            times.push(("Deleted", d.clone()));
        }
        if !times.is_empty() {
            groups.push(times);
        }

        // Ownership & permissions (prepared for P6 editing).
        let mut perms = Vec::with_capacity(3);
        if let Some(owner) = &self.owner {
            perms.push(("Owner", owner.clone()));
        }
        if let Some(group) = &self.group {
            perms.push(("Group", group.clone()));
        }
        if let Some(p) = &self.permissions {
            perms.push(("Permissions", p.clone()));
        }
        if !perms.is_empty() {
            groups.push(perms);
        }

        let mut col = widget::column::with_capacity(groups.len() * 2).spacing(10);
        for (idx, group) in groups.into_iter().enumerate() {
            if idx > 0 {
                col = col.push(rule());
            }
            let mut section = widget::column::with_capacity(group.len()).spacing(6);
            for (label, value) in group {
                section = section.push(prop_row(label, value));
            }
            col = col.push(section);
        }
        col.width(Length::Fill).into()
    }

    fn footer_view(&self) -> Element<'_, Message> {
        widget::row::with_capacity(2)
            .push(widget::space::horizontal())
            .push(
                widget::button::standard("Close")
                    .on_press(Message::Op(ops::Event::DialogCancel)),
            )
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .into()
    }

    fn size_display(&self) -> String {
        match &self.size {
            SizeState::Fixed(text) => text.clone(),
            SizeState::Calculating => "Calculating…".into(),
            SizeState::Folder { items, bytes } => {
                format!("{}, {}", format_item_count(*items), crate::units::size(*bytes))
            }
            SizeState::Multi { bytes } => format_file_size(*bytes),
        }
    }
}

/// A 1 px line across the whole content width: the same inner margin as
/// the labels, the icon, the values and Close (libcosmic's light divider
/// insets itself 8 px more on each side, so the values seemed to overrun it).
fn rule<'a>() -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let mut c: cosmic::iced::Color = t.cosmic().on_bg_color().into();
            c.a = 0.10;
            cosmic::iced::widget::container::Style {
                background: Some(cosmic::iced::Background::Color(c)),
                ..Default::default()
            }
        })))
        .into()
}

fn prop_row<'a>(label: &'static str, value: String) -> Element<'a, Message> {
    widget::row::with_capacity(2)
        .push(
            lume_ui::text::body(label)
                .class(cosmic::style::Text::Custom(lume_ui::dim))
                .width(Length::Fixed(LABEL_W)),
        )
        .push(
            widget::selectable_text(value)
                .size(lume_ui::text::Style::Body.size())
                .font(lume_ui::text::Style::Body.font())
                .wrapping(Wrapping::WordOrGlyph)
                .width(Length::Fill),
        )
        .spacing(12)
        .align_y(Alignment::Start)
        .width(Length::Fill)
        .into()
}

fn header_icon_for_item(item: &Item) -> HeaderIcon {
    match &item.thumbnail_opt {
        Some(thumb @ (ItemThumbnail::Image(_, _) | ItemThumbnail::Svg(_))) => {
            HeaderIcon::Thumbnail(thumb.clone())
        }
        _ => {
            if item.metadata.is_dir() {
                if let Some(path) = item.path_opt() {
                    return HeaderIcon::Handle(cosmic_files::item::folder_icon(path, HEADER_ICON_PX));
                }
                return HeaderIcon::Handle(
                    widget::icon::from_name("folder").prefer_svg(true).size(HEADER_ICON_PX).handle(),
                );
            }
            if item.mime == "application/x-desktop" {
                return HeaderIcon::Handle(item.icon_handle_grid.clone());
            }
            HeaderIcon::Handle(cosmic_files::mime_icon::mime_icon(item.mime.clone(), HEADER_ICON_PX))
        }
    }
}

/// Spawns a cancellable recursive size walk on a blocking worker thread.
///
/// When `include_roots` is false (single folder), counts only entries inside
/// the folder; when true (multi-selection), counts files directly in `paths`
/// plus the recursive contents of any directories in `paths`.
fn spawn_dir_size(
    id: u64,
    paths: Vec<PathBuf>,
    include_roots: bool,
    cancel: Arc<AtomicBool>,
) -> Task<Message> {
    cosmic::task::future(async move {
        let cancel_bg = Arc::clone(&cancel);
        let result = tokio::task::spawn_blocking(move || {
            sum_paths(&paths, include_roots, &cancel_bg)
        })
        .await
        .ok()
        .flatten();
        match result {
            Some((items, bytes)) if !cancel.load(Ordering::Relaxed) => {
                Message::PropertiesEvent(Event::SizeReady { id, items, bytes })
            }
            _ => Message::None,
        }
    })
}

fn sum_paths(paths: &[PathBuf], include_roots: bool, cancel: &AtomicBool) -> Option<(u64, u64)> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let mut stack: Vec<PathBuf> = Vec::new();
    let mut items: u64 = 0;
    let mut bytes: u64 = 0;
    let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();

    let mut account_file = |meta: &fs::Metadata| {
        #[cfg(unix)]
        {
            if meta.nlink() > 1 && !seen_inodes.insert((meta.dev(), meta.ino())) {
                return;
            }
        }
        bytes = bytes.saturating_add(meta.len());
    };

    for root in paths {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if meta.file_type().is_dir() {
            stack.push(root.clone());
        } else if include_roots {
            items = items.saturating_add(1);
            account_file(&meta);
        }
    }

    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            items = items.saturating_add(1);
            if ft.is_dir() {
                stack.push(entry.path());
            } else if let Ok(meta) = entry.metadata() {
                account_file(&meta);
            }
        }
    }

    Some((items, bytes))
}

type MetaFields = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn extract_meta(meta: Option<&fs::Metadata>) -> MetaFields {
    let Some(meta) = meta else {
        return (None, None, None, None, None, None);
    };
    let modified = meta.modified().ok().map(dates::full);
    let accessed = meta.accessed().ok().map(dates::full);
    let created = meta.created().ok().map(dates::full);

    #[cfg(unix)]
    let (owner, group, permissions) = {
        use std::os::unix::fs::MetadataExt;
        let owner = lookup_user(meta.uid());
        let group = lookup_group(meta.gid());
        let perms = format_permissions(meta.mode());
        (Some(owner), Some(group), Some(perms))
    };
    #[cfg(not(unix))]
    let (owner, group, permissions) = (None, None, None);

    (modified, accessed, created, owner, group, permissions)
}

/// Abbreviates the user's home directory prefix as `~`.
pub fn abbreviate_home(path: &Path) -> String {
    let home = cosmic_files::home_dir();
    if let Ok(rel) = path.strip_prefix(&home) {
        let s = rel.to_string_lossy();
        if s.is_empty() {
            return "~".into();
        }
        return format!("~/{s}");
    }
    path.display().to_string()
}

fn format_item_count(count: u64) -> String {
    if count == 1 { "1 item".into() } else { format!("{count} items") }
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1000 {
        crate::units::size(bytes)
    } else {
        format!("{} ({} bytes)", crate::units::size(bytes), format_thousands(bytes))
    }
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        let rem = s.len() - i;
        if i > 0 && rem.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats Unix permission bits as `rwxr-xr-x (755)` (or 4-digit octal when
/// setuid/setgid/sticky bits are set).
fn format_permissions(mode: u32) -> String {
    let rwx = |r: u32, w: u32, x: u32, special: u32, s_lo: char, s_hi: char| -> [char; 3] {
        [
            if mode & r != 0 { 'r' } else { '-' },
            if mode & w != 0 { 'w' } else { '-' },
            match (mode & x != 0, mode & special != 0) {
                (true, false) => 'x',
                (false, false) => '-',
                (true, true) => s_lo,
                (false, true) => s_hi,
            },
        ]
    };
    let u = rwx(0o400, 0o200, 0o100, 0o4000, 's', 'S');
    let g = rwx(0o040, 0o020, 0o010, 0o2000, 's', 'S');
    let o = rwx(0o004, 0o002, 0o001, 0o1000, 't', 'T');
    let sym: String = u.into_iter().chain(g).chain(o).collect();
    let oct = mode & 0o7777;
    if oct > 0o777 {
        format!("{sym} ({oct:04o})")
    } else {
        format!("{sym} ({oct:03o})")
    }
}

#[cfg(unix)]
fn lookup_user(uid: u32) -> String {
    lookup_passwd_name("/etc/passwd", uid).unwrap_or_else(|| uid.to_string())
}

#[cfg(unix)]
fn lookup_group(gid: u32) -> String {
    lookup_passwd_name("/etc/group", gid).unwrap_or_else(|| gid.to_string())
}

#[cfg(unix)]
fn lookup_passwd_name(file: &str, id: u32) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    for line in text.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _pw = parts.next()?;
        let num = parts.next()?.parse::<u32>().ok()?;
        if num == id {
            return Some(name.to_string());
        }
    }
    None
}

static MIME_DESC_CACHE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Resolves the human-readable freedesktop shared-mime-info description for
/// `mime` (e.g. `"Folder"`, `"PNG image"`), caching lookups per MIME string.
pub fn mime_description(mime: &Mime) -> String {
    let canonical = cosmic_files::mime_icon::MIME_ICON_CACHE
        .lock()
        .ok()
        .and_then(|cache| cache.shared_mime_info.unalias_mime_type(mime))
        .unwrap_or_else(|| mime.clone());
    let key = canonical.to_string();
    if key == "inode/directory" {
        return "Folder".into();
    }
    if let Ok(cache) = MIME_DESC_CACHE.lock()
        && let Some(desc) = cache.get(&key)
    {
        return desc.clone();
    }
    let desc = read_shared_mime_comment(canonical.type_().as_str(), canonical.subtype().as_str())
        .unwrap_or_else(|| key.clone());
    if let Ok(mut cache) = MIME_DESC_CACHE.lock() {
        cache.insert(key, desc.clone());
    }
    desc
}

fn read_shared_mime_comment(ty: &str, sub: &str) -> Option<String> {
    let rel = format!("mime/{ty}/{sub}.xml");
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(local) = dirs::data_local_dir() {
        bases.push(local);
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for dir in data_dirs.split(':').filter(|s| !s.is_empty()) {
        bases.push(PathBuf::from(dir));
    }
    for base in bases {
        let path = base.join(&rel);
        let Ok(xml) = fs::read_to_string(&path) else {
            continue;
        };
        if let Some(comment) = extract_default_xml_comment(&xml) {
            return Some(comment);
        }
    }
    None
}

/// Extracts the untranslated `<comment>...</comment>` element from a
/// freedesktop shared-mime-info XML file.
fn extract_default_xml_comment(xml: &str) -> Option<String> {
    let start = xml.find("<comment>")?;
    let rest = &xml[start + "<comment>".len()..];
    let end = rest.find("</comment>")?;
    let raw = rest[..end].trim();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_formatting() {
        assert_eq!(format_permissions(0o100755), "rwxr-xr-x (755)");
        assert_eq!(format_permissions(0o100644), "rw-r--r-- (644)");
        assert_eq!(format_permissions(0o100600), "rw------- (600)");
        assert_eq!(format_permissions(0o104755), "rwsr-xr-x (4755)");
        assert_eq!(format_permissions(0o041777), "rwxrwxrwt (1777)");
        assert_eq!(format_permissions(0o102640), "rw-r-S--- (2640)");
    }

    #[test]
    fn thousands_formatting() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1000), "1,000");
        assert_eq!(format_thousands(1_423_104), "1,423,104");
    }

    #[test]
    fn xml_comment_extraction() {
        let xml = r#"<mime-type type="image/png">
  <comment>PNG image</comment>
  <comment xml:lang="pt">imagem PNG</comment>
</mime-type>"#;
        assert_eq!(extract_default_xml_comment(xml).as_deref(), Some("PNG image"));
    }
}
