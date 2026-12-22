// SPDX-License-Identifier: GPL-3.0-only
//! The sidebar: the files around the current document and the recent ones, as
//! the Finder's and Xcode's. Shown or not is remembered; folders are read off
//! the UI thread, only while it shows, and only those that are open.
//!
//! Its plate is opaque, the one Files and Settings have at 100 % in Settings >
//! Window Decorations > Opacity.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use cosmic::app::Task;
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding};
use cosmic::{Element, widget};
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};

use crate::chrome::Slide;
use crate::recent;
use crate::view::Look;

pub const WIDTH: f32 = 224.0;
const PAD: f32 = 8.0;
const ROW_H: f32 = 28.0;
const ROW_PAD: f32 = 9.0;
const ROW_RADIUS: f32 = 8.0;
/// How much further in each folder's contents are.
const INDENT: f32 = 16.0;
/// Of a folder, at most (a folder of thousands is not for a sidebar).
const MOST: usize = 500;
const RECENT: usize = 6;
const KEY: &str = "sidebar";
/// What marks the top folder of a project.
const PROJECT: [&str; 7] =
    [".git", "Cargo.toml", "package.json", "pyproject.toml", "go.mod", "Makefile", "CMakeLists.txt"];

#[derive(Clone, Debug)]
pub enum Message {
    Toggle,
    /// Folders read, for the root they were asked for.
    Read(PathBuf, Vec<(PathBuf, Vec<Item>)>),
    Recent(Vec<recent::Entry>),
    /// A folder pressed: its contents, or away with them.
    Folder(PathBuf),
    Open(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    name: String,
    path: PathBuf,
    folder: bool,
}

pub struct Sidebar {
    open: bool,
    slide: Slide,
    /// The folder at the top.
    root: Option<PathBuf>,
    title: String,
    expanded: BTreeSet<PathBuf>,
    read: BTreeMap<PathBuf, Vec<Item>>,
    recent: Vec<recent::Entry>,
}

impl Sidebar {
    pub fn new(handler: Option<&cosmic_config::Config>) -> Self {
        let open = handler.is_some_and(|h| h.get::<bool>(KEY).unwrap_or(false));
        Self {
            open,
            slide: Slide::at(if open { WIDTH } else { 0.0 }),
            root: None,
            title: String::new(),
            expanded: BTreeSet::new(),
            read: BTreeMap::new(),
            recent: Vec::new(),
        }
    }

    /// How wide it is now.
    pub fn width(&self, now: Instant) -> f32 {
        self.slide.value(now)
    }

    pub fn moving(&self) -> bool {
        self.slide.running(Instant::now())
    }

    pub fn toggle(&mut self, handler: Option<&cosmic_config::Config>) {
        self.open = !self.open;
        self.slide.go(if self.open { WIDTH } else { 0.0 }, Instant::now());
        if let Some(handler) = handler
            && let Err(e) = handler.set(KEY, self.open)
        {
            log::warn!("failed to save {KEY}: {e}");
        }
    }

    /// The current document is `path` now (or was saved, or the sidebar just
    /// opened): its project, with the folders down to it open.
    pub fn follow(&mut self, path: Option<&Path>) -> Task<crate::Message> {
        if !self.open {
            return Task::none();
        }
        let recent = cosmic::task::future(async {
            let entries = tokio::task::spawn_blocking(recent::load_entries).await.unwrap_or_default();
            crate::Message::Sidebar(Message::Recent(entries))
        });
        if let Some(path) = path {
            let inside = self.root.as_deref().is_some_and(|root| path.starts_with(root));
            if !inside {
                let root = root_of(path);
                self.title = root
                    .file_name()
                    .map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
                self.root = Some(root);
                self.expanded.clear();
                self.read.clear();
            }
            if let Some(root) = &self.root {
                let folders = path.ancestors().skip(1).take_while(|p| p.starts_with(root));
                self.expanded.extend(folders.map(Path::to_path_buf));
            }
        }
        Task::batch([self.load(self.expanded.iter().cloned().collect()), recent])
    }

    fn load(&self, folders: Vec<PathBuf>) -> Task<crate::Message> {
        let Some(root) = self.root.clone() else { return Task::none() };
        cosmic::task::future(async move {
            let read = tokio::task::spawn_blocking(move || {
                folders.into_iter().map(|folder| (folder.clone(), items(&folder))).collect()
            })
            .await
            .unwrap_or_default();
            crate::Message::Sidebar(Message::Read(root, read))
        })
    }

    /// Everything but [`Message::Toggle`] and [`Message::Open`], the app's.
    pub fn update(&mut self, message: Message) -> Task<crate::Message> {
        match message {
            Message::Toggle | Message::Open(_) => {}
            Message::Read(root, read) => {
                // Another project's, by the time it was read.
                if self.root.as_ref() == Some(&root) {
                    self.read.extend(read);
                }
            }
            Message::Recent(mut entries) => {
                entries.truncate(RECENT);
                self.recent = entries;
            }
            Message::Folder(folder) => {
                if !self.expanded.remove(&folder) {
                    self.expanded.insert(folder.clone());
                    return self.load(vec![folder]);
                }
            }
        }
        Task::none()
    }

    pub fn view(&self, current: Option<&Path>, look: &Look, now: Instant) -> Element<'_, crate::Message> {
        let width = self.width(now);
        if width <= 0.0 {
            return widget::Space::new().into();
        }
        let mut rows: Vec<Element<'_, crate::Message>> = Vec::new();
        if let Some(root) = &self.root {
            rows.push(title(&self.title, look));
            self.folder(root, 0, current, look, &mut rows);
        }
        if !self.recent.is_empty() {
            if !rows.is_empty() {
                rows.push(widget::Space::new().height(18.0 - 5.0).into());
            }
            rows.push(title("Recent", look));
            for entry in &self.recent {
                let on = self.root.is_none() && current == Some(entry.path.as_path());
                rows.push(row(&entry.name, None, 0, on, Message::Open(entry.path.clone()), look));
            }
        }
        let list = widget::column::with_children(rows).padding([0.0, PAD, PAD, PAD]).width(Length::Fixed(WIDTH));
        // The strip over the list, where the window's lights are, moves the
        // window as the toolbar does.
        let strip = lume_ui::unified::strip(
            widget::Space::new().width(WIDTH).height(lume_ui::unified::STRIP_H + PAD),
            crate::Message::Drag,
            crate::Message::ToggleMaximize,
        );
        let column = widget::column::with_children(vec![strip, lume_ui::scroll::thin(list).height(Length::Fill).into()])
            .width(Length::Fixed(WIDTH));
        let (plate, edge) = (plate(look), look.ink(0.10));
        let column = widget::container(column).width(width).height(Length::Fill).clip(true).class(
            cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(plate)),
                ..Default::default()
            })),
        );
        let line = widget::container(widget::Space::new().width(1).height(Length::Fill)).class(
            cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(edge)),
                ..Default::default()
            })),
        );
        widget::row::with_children(vec![column.into(), line.into()]).into()
    }

    fn folder<'a>(
        &'a self,
        folder: &Path,
        depth: usize,
        current: Option<&Path>,
        look: &Look,
        rows: &mut Vec<Element<'a, crate::Message>>,
    ) {
        for item in self.read.get(folder).into_iter().flatten() {
            let expanded = item.folder.then(|| self.expanded.contains(&item.path));
            let press =
                if item.folder { Message::Folder(item.path.clone()) } else { Message::Open(item.path.clone()) };
            rows.push(row(&item.name, expanded, depth, current == Some(item.path.as_path()), press, look));
            if expanded == Some(true) {
                self.folder(&item.path, depth + 1, current, look, rows);
            }
        }
    }
}

/// The colour of Files' sidebar.
fn plate(look: &Look) -> Color {
    if look.dark { Color::from_rgb8(0x1E, 0x20, 0x28) } else { Color::from_rgb8(0xEB, 0xF0, 0xF7) }
}

fn title<'a>(label: &'a str, look: &Look) -> Element<'a, crate::Message> {
    widget::container(line(label, Style::Subheadline, true, look.subtle))
        .padding(Padding { top: 0.0, right: ROW_PAD, bottom: 5.0, left: ROW_PAD })
        .into()
}

fn line<'a>(label: &'a str, style: Style, bold: bool, color: Color) -> text::Text<'a> {
    let t = if bold { text::emphasized(label, style) } else { text::text(label, style) };
    t.wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(color))
}

/// A file (`expanded` none) or a folder, open or not.
fn row<'a>(
    label: &'a str,
    expanded: Option<bool>,
    depth: usize,
    on: bool,
    press: Message,
    look: &Look,
) -> Element<'a, crate::Message> {
    let look = *look;
    let ink = if on { look.accent } else { look.subtle };
    let glyph = |icon: Symbol, size: f32, weight: Weight, width: f32| {
        widget::container(symbol(icon, size, weight).class(cosmic::style::Text::Color(ink))).center_x(width)
    };
    let mut content = widget::row::with_capacity(3).spacing(7).align_y(Alignment::Center);
    let mut left = ROW_PAD + INDENT * depth as f32;
    if let Some(open) = expanded {
        let chevron = if open { sym::CHEVRON_DOWN } else { sym::CHEVRON_RIGHT };
        content = content.push(glyph(chevron, 8.0, Weight::Bold, 9.0)).push(glyph(sym::FOLDER, 14.0, Weight::Medium, 18.0));
        left -= 3.0;
    } else {
        content = content.push(glyph(sym::DOC_TEXT, 14.0, Weight::Medium, 18.0));
    }
    let fg = if on { look.accent } else { look.fg };
    content = content.push(line(label, Style::Body, on, fg).width(Length::Fill));
    let style = move |a: f32| {
        let mut s = widget::button::Style::new();
        s.background = (a > 0.0).then(|| Background::Color(Color { a, ..look.fg }));
        s.border_radius = ROW_RADIUS.into();
        s.text_color = Some(fg);
        s
    };
    let rest = if on { 0.10 } else { 0.0 };
    widget::button::custom(content.height(Length::Fill))
        .width(Length::Fill)
        .height(ROW_H)
        .padding(Padding { top: 0.0, right: ROW_PAD, bottom: 0.0, left })
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(if on { rest } else { 0.05 })),
            pressed: Box::new(move |_, _| style(rest + 0.05)),
        })
        .on_press(crate::Message::Sidebar(press))
        .into()
}

/// The top folder of the project `path` is in, or its own folder. The home
/// folder and what is above it are never a project.
fn root_of(path: &Path) -> PathBuf {
    let home = dirs::home_dir();
    let folder = path.parent().unwrap_or(path);
    folder
        .ancestors()
        .take_while(|dir| home.as_deref().is_none_or(|home| *dir != home && !home.starts_with(dir)))
        .find(|dir| PROJECT.iter().any(|mark| dir.join(mark).exists()))
        .unwrap_or(folder)
        .to_path_buf()
}

/// What is in `folder`: folders first, by name, nothing hidden.
fn items(folder: &Path) -> Vec<Item> {
    let Ok(read) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut items: Vec<_> = read
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            (!name.starts_with('.')).then(|| Item { folder: path.is_dir(), name, path })
        })
        .collect();
    items.sort_by_cached_key(|item| (!item.folder, item.name.to_lowercase()));
    items.truncate(MOST);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_shown_from_its_top_and_folders_come_first() {
        let top = std::env::temp_dir().join(format!("lume-edit-sidebar-{}", std::process::id()));
        std::fs::create_dir_all(top.join("proj/src/Deep")).unwrap();
        for f in ["proj/Cargo.toml", "proj/README.md", "proj/src/main.rs", "proj/src/.hidden", "alone.txt"] {
            std::fs::write(top.join(f), "").unwrap();
        }
        let proj = top.join("proj");
        assert_eq!(root_of(&proj.join("src/main.rs")), proj);
        assert_eq!(root_of(&proj.join("README.md")), proj);
        assert_eq!(root_of(&top.join("alone.txt")), top);
        let names = |dir: &Path| items(dir).into_iter().map(|i| i.name).collect::<Vec<_>>();
        assert_eq!(names(&proj), ["src", "Cargo.toml", "README.md"]);
        assert_eq!(names(&proj.join("src")), ["Deep", "main.rs"]);

        let mut s = Sidebar::new(None);
        let _ = s.follow(Some(&proj.join("src/main.rs")));
        assert!(s.root.is_none(), "nothing is read while it does not show");
        s.toggle(None);
        let _ = s.follow(Some(&proj.join("src/main.rs")));
        assert_eq!(s.title, "proj");
        assert!(s.expanded.contains(&proj) && s.expanded.contains(&proj.join("src")));
        let _ = s.follow(Some(&top.join("alone.txt")));
        assert_eq!((s.root.as_deref(), s.expanded.len()), (Some(top.as_path()), 1));
        // Read for a project left meanwhile: not this one's.
        let _ = s.update(Message::Read(proj.clone(), vec![(proj, Vec::new())]));
        assert!(s.read.is_empty());
        std::fs::remove_dir_all(top).unwrap();
    }
}
