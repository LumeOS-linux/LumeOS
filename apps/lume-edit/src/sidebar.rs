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
use lume_ui::palette::Palette;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};

use crate::chrome::Slide;
use crate::disk;
use crate::nevoa::{self, Entry};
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
    /// The project of a document of another one, with the folders down to it.
    Project { path: PathBuf, root: PathBuf, read: Vec<(PathBuf, Vec<Item>)> },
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
    /// The document last followed.
    following: Option<PathBuf>,
    /// What was read is to be read again.
    stale: bool,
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
            following: None,
            stale: true,
            expanded: BTreeSet::new(),
            read: BTreeMap::new(),
            recent: Vec::new(),
        }
    }

    /// How wide it is now.
    pub fn width(&self, now: Instant) -> f32 {
        self.slide.value(now)
    }

    pub fn moving(&self, now: Instant) -> bool {
        self.slide.running(now)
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

    /// What was read may be old: all of it again, the next [`Self::follow`].
    pub fn again(&mut self) {
        self.stale = true;
    }

    /// The current document is `path` now (or was saved, or the sidebar just
    /// opened): its project, with the folders down to it open. Going from one
    /// tab to another of the same project reads nothing.
    pub fn follow(&mut self, path: Option<&Path>) -> Task<crate::Message> {
        if !self.open {
            return Task::none();
        }
        let stale = std::mem::take(&mut self.stale);
        self.following = path.map(Path::to_path_buf);
        let recent = path.is_some_and(|path| self.recent.iter().all(|entry| entry.path != path));
        let recent = if stale || recent {
            cosmic::task::future(async {
                let entries = disk::away(recent::load_entries).await.unwrap_or_default();
                crate::Message::Sidebar(Message::Recent(entries))
            })
        } else {
            Task::none()
        };
        let Some(path) = path else {
            self.stale = stale;
            return recent;
        };
        let Some(root) = self.root.clone().filter(|root| path.starts_with(root)) else {
            let path = path.to_path_buf();
            let project = cosmic::task::future(async move {
                let project = disk::away(move || {
                    let root = root_of(&path);
                    let read = down_to(&path, &root).map(|f| (f.to_path_buf(), items(f))).collect();
                    Message::Project { path, root, read }
                });
                project.await.map_or(crate::Message::Nop, crate::Message::Sidebar)
            });
            return Task::batch([project, recent]);
        };
        self.expanded.extend(down_to(path, &root).map(Path::to_path_buf));
        // A file just saved is in a folder read before it was there.
        let new = path.parent().filter(|folder| {
            self.read.get(*folder).is_none_or(|items| items.iter().all(|item| item.path != path))
        });
        let wanted = self.expanded.iter().filter(|folder| {
            stale || Some(folder.as_path()) == new || !self.read.contains_key(*folder)
        });
        Task::batch([self.load(wanted.cloned().collect()), recent])
    }

    fn load(&self, folders: Vec<PathBuf>) -> Task<crate::Message> {
        let Some(root) = self.root.clone().filter(|_| !folders.is_empty()) else { return Task::none() };
        cosmic::task::future(async move {
            let read = disk::away(move || {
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
            Message::Project { path, root, read } => {
                // Not if another document came to the front meanwhile.
                if self.following.as_ref() == Some(&path) {
                    self.title = root
                        .file_name()
                        .map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
                    self.expanded = down_to(&path, &root).map(Path::to_path_buf).collect();
                    self.root = Some(root);
                    self.read = read.into_iter().collect();
                }
            }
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

    /// The room to leave for it: coming in, all it is to have, and going out,
    /// what it still takes.
    pub fn wanted(&self, now: Instant) -> f32 {
        if self.open { WIDTH } else { self.width(now) }
    }

    /// `most`: as much as there is for it, in the set `nevoa`.
    pub fn view(&self, current: Option<&Path>, look: &Look, now: Instant, most: f32) -> Element<'_, crate::Message> {
        let width = self.width(now);
        if width <= 0.0 {
            return widget::Space::new().into();
        }
        if let Some(p) = &look.nevoa {
            return self.nevoa(width, current, look, p, most);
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

    /// The first of its titles.
    fn first(&self) -> Option<&str> {
        if self.root.is_some() { Some(&self.title) } else { (!self.recent.is_empty()).then_some("Recent") }
    }

    /// In the set `nevoa` the first title is on the window's bar.
    pub fn head(&self, focused: bool, p: &Palette, most: f32) -> Element<'_, crate::Message> {
        let p = lume_ui::sidebar::over_glass(p, lume_ui::sidebar::sheet(p, focused));
        let title = self.first().map(|title| nevoa::heading(title, &p));
        // As wide as it is when open: it slides with the list.
        widget::container(widget::row::with_capacity(1).push_maybe(title)).padding([0.0, PAD + nevoa::TITLE_IN]).width(Length::Fixed(WIDTH.min(most))).into()
    }

    /// In the set `nevoa`, where the window's bar is over it, with its first
    /// title ([`Self::head`]).
    fn nevoa(&self, width: f32, current: Option<&Path>, look: &Look, p: &Palette, most: f32) -> Element<'_, crate::Message> {
        let mut entries = Vec::new();
        if let Some(root) = &self.root {
            self.places(root, 0, current, &mut entries);
        }
        if !self.recent.is_empty() {
            if self.root.is_some() {
                entries.push(Entry::Title("Recent"));
            }
            entries.extend(self.recent.iter().map(|entry| {
                let on = self.root.is_none() && current == Some(entry.path.as_path());
                Entry::Place { label: &entry.name, folder: None, depth: 0, on, press: Message::Open(entry.path.clone()) }
            }));
        }
        let list = widget::container(nevoa::side_list(entries, look.focused, p))
            .padding([0.0, PAD, PAD, PAD])
            .width(Length::Fixed(WIDTH.min(most)));
        let ground = lume_ui::sidebar::sheet(p, look.focused);
        widget::container(lume_ui::scroll::thin(list).height(Length::Fill))
            .width(width.min(most))
            .height(Length::Fill)
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
                background: Some(Background::Color(ground)),
                // On whole pixels, as the bar over it ends.
                snap: true,
                ..Default::default()
            })))
            .into()
    }

    fn places<'a>(&'a self, folder: &Path, depth: usize, current: Option<&Path>, entries: &mut Vec<Entry<'a>>) {
        for item in self.read.get(folder).into_iter().flatten() {
            let open = item.folder.then(|| self.expanded.contains(&item.path));
            let press =
                if item.folder { Message::Folder(item.path.clone()) } else { Message::Open(item.path.clone()) };
            let on = current == Some(item.path.as_path());
            entries.push(Entry::Place { label: &item.name, folder: open, depth, on, press });
            if open == Some(true) {
                self.places(&item.path, depth + 1, current, entries);
            }
        }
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
    let place = widget::button::custom(content.height(Length::Fill))
        .width(Length::Fill)
        .height(ROW_H)
        .padding(Padding { top: 0.0, right: ROW_PAD, bottom: 0.0, left })
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(if on { rest } else { 0.05 })),
            pressed: Box::new(move |_, _| style(rest + 0.05)),
        })
        .on_press(crate::Message::Sidebar(press));
    lume_ui::told::chosen(on, place)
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

/// The folders `path` is in, from its own up to `root`.
fn down_to<'a>(path: &'a Path, root: &'a Path) -> impl Iterator<Item = &'a Path> {
    path.ancestors().skip(1).take_while(move |folder| folder.starts_with(root))
}

/// What is in `folder`: folders first, by name, nothing hidden, [`MOST`] of
/// them. Links that lead nowhere, or back to a folder this one is in, are not.
fn items(folder: &Path) -> Vec<Item> {
    let Ok(read) = std::fs::read_dir(folder) else { return Vec::new() };
    let real = std::cell::LazyCell::new(|| std::fs::canonicalize(folder).ok());
    let named = read.flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            return None;
        }
        let path = entry.path();
        let mut kind = entry.file_type().ok()?;
        if kind.is_symlink() {
            kind = std::fs::metadata(&path).ok()?.file_type();
            if kind.is_dir() && real.as_ref()?.starts_with(std::fs::canonicalize(&path).ok()?) {
                return None;
            }
        }
        Some(((!kind.is_dir(), name.to_lowercase()), Item { folder: kind.is_dir(), name, path }))
    });
    // The first ones so far, and no more than twice as many are ever held.
    let mut items = Vec::new();
    for item in named {
        items.push(item);
        if items.len() == 2 * MOST {
            items.select_nth_unstable_by(MOST, |a, b| a.0.cmp(&b.0));
            items.truncate(MOST);
        }
    }
    items.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    items.truncate(MOST);
    items.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it stands on is not given to another before it is gone.
    #[test]
    fn its_room_is_kept_until_it_is_out() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
        let mut s = Sidebar::new(None);
        assert_eq!(s.wanted(t0), 0.0);
        (s.open, s.slide) = (true, Slide::going(0.0, WIDTH, t0));
        assert_eq!([0, 20, 1000].map(|ms| s.wanted(at(ms))), [WIDTH; 3], "coming in");
        (s.open, s.slide) = (false, Slide::going(WIDTH, 0.0, t0));
        assert_eq!(s.wanted(t0), WIDTH, "told to close");
        for ms in [20, 60, 120, 180] {
            assert!(s.wanted(at(ms)) > 0.0 && s.wanted(at(ms)) == s.width(at(ms)), "{ms} ms out");
        }
        assert_eq!(s.wanted(at(1000)), 0.0, "out");
    }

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

        // What a worker thread reads for a document of another project.
        let project = |path: PathBuf| {
            let root = root_of(&path);
            let read = down_to(&path, &root).map(|f| (f.to_path_buf(), items(f))).collect();
            Message::Project { path, root, read }
        };
        let (main, alone) = (proj.join("src/main.rs"), top.join("alone.txt"));
        let mut s = Sidebar::new(None);
        let _ = s.follow(Some(&main));
        assert!(s.following.is_none(), "nothing is read while it does not show");
        s.toggle(None);
        let _ = s.follow(Some(&main));
        let _ = s.update(project(main.clone()));
        assert_eq!(s.title, "proj");
        assert!(s.expanded.contains(&proj) && s.expanded.contains(&proj.join("src")));
        assert_eq!(s.read.len(), 2);
        // A document of another project, but the first one is back by the
        // time its own was read.
        let _ = s.follow(Some(&alone));
        let _ = s.follow(Some(&main));
        let _ = s.update(project(alone.clone()));
        assert_eq!(s.title, "proj");
        let _ = s.follow(Some(&alone));
        let _ = s.update(project(alone.clone()));
        assert_eq!((s.root.as_deref(), s.expanded.len()), (Some(top.as_path()), 1));
        // Read for a project left meanwhile: not this one's.
        let _ = s.update(Message::Read(proj.clone(), vec![(proj.clone(), Vec::new())]));
        assert!(!s.read.contains_key(&proj));

        // Links: to a folder, back up, and to nothing.
        #[cfg(unix)]
        {
            let link = |to: &Path, at: &str| std::os::unix::fs::symlink(to, proj.join("src/Deep").join(at)).unwrap();
            std::fs::create_dir(top.join("other")).unwrap();
            link(&top.join("other"), "away");
            link(Path::new("."), "loop");
            link(&proj, "up");
            link(Path::new("nowhere"), "lost");
            assert_eq!(names(&proj.join("src/Deep")), ["away"]);
        }
        let many = top.join("many");
        std::fs::create_dir(&many).unwrap();
        for i in 0..3 * MOST {
            std::fs::write(many.join(format!("{i:04}")), "").unwrap();
        }
        std::fs::create_dir(many.join("zz")).unwrap();
        let first = names(&many);
        assert_eq!((first.len(), first[0].as_str(), first[1].as_str()), (MOST, "zz", "0000"));
        assert_eq!(first[MOST - 1], format!("{:04}", MOST - 2));
        std::fs::remove_dir_all(top).unwrap();
    }
}
