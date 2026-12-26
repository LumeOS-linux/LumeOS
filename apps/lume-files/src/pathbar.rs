// SPDX-License-Identifier: GPL-3.0-only
//! Typing a path: the title (or the breadcrumb) turns into a field with the
//! current path, and the subfolders matching the last segment are listed
//! under it, as in COSMIC Files.
//!
//! Matching follows the shell's launcher: case and accents folded (fzf's
//! table, `fold_table`), prefix matches before substring ones, dot folders
//! only when the segment starts with a dot. `~`, paths relative to the
//! folder on screen and pasted paths are understood. The folder being
//! completed is read once, off the UI thread (a slow mount does not freeze
//! the window), and filtered on every key.

use std::path::{Path, PathBuf};

use cosmic::iced::{Alignment, Length};
use cosmic::widget;
use cosmic::Element;

use crate::Message;
use crate::look;

/// The field's (and its suggestions') widest, px.
pub const MAX_W: f32 = 720.0;

/// How many suggestions are shown.
const MAX_SUGGESTIONS: usize = 10;

#[derive(Clone, Debug)]
pub struct Suggestion {
    pub name: String,
    pub path: PathBuf,
}

pub struct PathEdit {
    pub text: String,
    pub id: widget::Id,
    /// The typed path does not exist (Enter pressed): error border.
    pub error: bool,
    /// Suggestion picked with ↑/↓.
    pub selected: Option<usize>,
    /// Suggestion under the pointer: lit, and Enter does not go there.
    pub pointed: Option<usize>,
    pub suggestions: Vec<Suggestion>,
    /// The folder being completed and its subfolders' names.
    listing: Option<(PathBuf, Vec<String>)>,
    /// The folder asked for, and the request number its answer must carry.
    pending: Option<PathBuf>,
    listing_gen: u64,
}

/// A request for the subfolders of a folder: (request number, folder).
pub type ListRequest = (u64, PathBuf);

/// Lowercase, accents off (the launcher's folding).
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| {
            let code = c as u32;
            let c = if code < 0x80 {
                c
            } else {
                match crate::fold_table::NORMALIZED.binary_search_by_key(&code, |&(k, _)| k) {
                    Ok(i) => crate::fold_table::NORMALIZED[i].1 as char,
                    Err(_) => c,
                }
            };
            c.to_lowercase().next().unwrap_or(c)
        })
        .collect()
}

/// `~` and `~/…` to the home folder, relative paths against `cwd`.
pub fn resolve(text: &str, cwd: &Path) -> PathBuf {
    let text = text.trim();
    let home = cosmic_files::home_dir();
    if text == "~" {
        return home;
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return home.join(rest);
    }
    if let Ok(url) = url::Url::parse(text)
        && url.scheme() == "file"
        && let Ok(path) = url.to_file_path()
    {
        return path;
    }
    let path = PathBuf::from(text);
    if path.is_absolute() { path } else { cwd.join(path) }
}

/// The folder being completed and the segment typed into it.
fn split(text: &str, cwd: &Path) -> (PathBuf, String) {
    let text = text.trim_start();
    if text == "~" {
        return (cosmic_files::home_dir(), String::new());
    }
    match text.rfind('/') {
        Some(i) => {
            let head = &text[..=i];
            (resolve(head, cwd), text[i + 1..].to_string())
        }
        None => (cwd.to_path_buf(), text.to_string()),
    }
}

/// The subfolders of `dir` (symlinks to folders too), names only.
pub async fn list(listing_gen: u64, dir: PathBuf) -> (u64, PathBuf, Vec<String>) {
    let names = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || {
            let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
            entries
                .filter_map(Result::ok)
                .filter(|e| e.path().is_dir())
                .filter_map(|e| e.file_name().into_string().ok())
                .collect()
        })
        .await
        .unwrap_or_default()
    };
    (listing_gen, dir, names)
}

impl PathEdit {
    /// A field holding `text` (the current folder, `/`, `~/`…).
    pub fn new(text: String) -> Self {
        Self {
            text,
            id: widget::Id::unique(),
            error: false,
            selected: None,
            pointed: None,
            suggestions: Vec::new(),
            listing: None,
            pending: None,
            listing_gen: 0,
        }
    }

    /// The text changed (typed, pasted, completed): refilter, and ask for
    /// the folder's listing when the folder changed.
    pub fn input(&mut self, text: String, cwd: &Path) -> Option<ListRequest> {
        self.text = text;
        self.error = false;
        self.selected = None;
        self.pointed = None;
        let (dir, _) = split(&self.text, cwd);
        if self.listing.as_ref().is_some_and(|(d, _)| *d == dir) {
            self.refilter(cwd);
            return None;
        }
        if self.pending.as_ref() == Some(&dir) {
            return None;
        }
        self.suggestions.clear();
        self.listing_gen += 1;
        self.pending = Some(dir.clone());
        Some((self.listing_gen, dir))
    }

    pub fn listed(&mut self, listing_gen: u64, dir: PathBuf, names: Vec<String>, cwd: &Path) {
        if listing_gen != self.listing_gen {
            return;
        }
        self.pending = None;
        self.listing = Some((dir, names));
        self.refilter(cwd);
    }

    fn refilter(&mut self, cwd: &Path) {
        let (dir, segment) = split(&self.text, cwd);
        let Some((listed, names)) = &self.listing else { return };
        if *listed != dir {
            return;
        }
        let want = fold(&segment);
        let hidden = segment.starts_with('.');
        let mut hits: Vec<(u8, String, &String)> = names
            .iter()
            .filter(|name| hidden || !name.starts_with('.'))
            .filter_map(|name| {
                let folded = fold(name);
                let rank = if folded.starts_with(&want) {
                    0
                } else if folded.contains(&want) {
                    1
                } else {
                    return None;
                };
                Some((rank, folded, name))
            })
            .collect();
        hits.sort();
        self.suggestions = hits
            .into_iter()
            .take(MAX_SUGGESTIONS)
            .map(|(_, _, name)| Suggestion { name: name.clone(), path: dir.join(name) })
            .collect();
        // An exact, lone match of what is typed adds nothing.
        if self.suggestions.len() == 1 && self.suggestions[0].name == segment {
            self.suggestions.clear();
        }
    }

    /// ↑/↓ through the suggestions (wrapping).
    pub fn step(&mut self, down: bool) {
        let n = self.suggestions.len();
        if n == 0 {
            return;
        }
        self.pointed = None;
        self.selected = Some(match (self.selected, down) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
    }

    /// Tab: the picked (or first) suggestion, written the way the user
    /// writes the path (`~/`, relative, absolute), ending in `/` to go on.
    pub fn complete(&mut self, cwd: &Path) -> Option<ListRequest> {
        let pick = self.suggestions.get(self.selected.unwrap_or(0))?.name.clone();
        let head = match self.text.rfind('/') {
            Some(i) => self.text[..=i].to_string(),
            None if self.text.trim() == "~" => "~/".to_string(),
            None => String::new(),
        };
        self.input(format!("{head}{pick}/"), cwd)
    }

    /// The line lit: what Enter opens, or what is under the pointer while
    /// Enter goes where the text says.
    fn lit(&self) -> Option<usize> {
        self.selected.or(self.pointed)
    }

    /// Where Enter goes: the picked suggestion, or the typed path.
    pub fn target(&self, cwd: &Path) -> PathBuf {
        match self.selected.and_then(|i| self.suggestions.get(i)) {
            Some(s) => s.path.clone(),
            None => resolve(&self.text, cwd),
        }
    }

    /// The field, for the header's center.
    pub fn field(&self) -> Element<'_, Message> {
        let input = widget::text_input("Type a path", self.text.as_str())
            .id(self.id.clone())
            .on_input(Message::PathInput)
            .on_submit(|_| Message::PathSubmit)
            .on_tab(Message::PathComplete)
            .width(Length::Fill);
        let mut input = look::field_on_bar(input, self.error);
        if self.error {
            // Style only: no text under the field (the header is 40 px).
            input = input.error("");
        }
        widget::container(widget::container(input).max_width(MAX_W))
            .center(Length::Fill)
            .into()
    }

    /// The suggestions under the field, or nothing.
    pub fn list_view(&self) -> Option<Element<'_, Message>> {
        if self.suggestions.is_empty() {
            return None;
        }
        if look::nevoa() {
            use lume_ui::shell::menu;
            let line = |(i, s): (usize, &Suggestion)| -> menu::Line<'_, Message> {
                let icon = widget::icon::from_name("folder-symbolic").size(16);
                menu::item(s.name.clone(), Message::PathPick(i)).icon(icon).into()
            };
            // Over the folder, in the window: nothing shows through it.
            let lines = self.suggestions.iter().enumerate().map(line).collect();
            let list = menu::menu(lines, look::palette()).tall().width(Length::Fill).lit(self.lit());
            let list = list.on_pointer(|line| Message::PathPoint(Some(line))).view();
            // The pointer goes away: nothing is lit for it.
            return Some(widget::mouse_area(list).on_exit(Message::PathPoint(None)).into());
        }
        let rows = self
            .suggestions
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let row = widget::row::with_capacity(2)
                    .push(widget::icon::from_name("folder-symbolic").size(16))
                    .push(lume_ui::text::body(s.name.as_str()).width(Length::Fill))
                    .spacing(10)
                    .align_y(Alignment::Center);
                widget::button::custom(row)
                    .width(Length::Fill)
                    .padding([7, 10])
                    .class(lume_ui::flat_class(
                        if self.selected == Some(i) { 0.10 } else { 0.0 },
                        lume_ui::tokens::RADIUS_POPOVER - 6.0,
                    ))
                    .on_press(Message::PathPick(i))
                    .into()
            })
            .collect::<Vec<Element<'_, Message>>>();
        let card = lume_ui::popover_card(widget::column::with_children(rows)).width(Length::Fill);
        // A press on its edge is not of the folder under it.
        Some(widget::mouse_area(card).only_covers().on_press(Message::None).on_right_press(Message::None).on_middle_press(Message::None).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enter goes where the text says, or to what the arrows picked: a
    /// pointer that rests on the list only lights a line.
    #[test]
    fn the_pointer_on_a_suggestion_does_not_change_where_enter_goes() {
        let cwd = Path::new("/srv");
        let mut edit = PathEdit::new(String::new());
        let (request, dir) = edit.input("/srv/a".into(), cwd).expect("the folder is asked for");
        edit.listed(request, dir, vec!["alpha".into(), "area".into()], cwd);
        edit.pointed = Some(1);
        assert_eq!((edit.target(cwd), edit.lit()), (PathBuf::from("/srv/a"), Some(1)), "typed, pointed at the second");
        edit.step(true);
        assert_eq!((edit.target(cwd), edit.pointed), (PathBuf::from("/srv/alpha"), None), "picked with the arrow");
        edit.pointed = Some(1);
        assert_eq!((edit.target(cwd), edit.lit()), (PathBuf::from("/srv/alpha"), Some(0)), "picked, then pointed at the other");
    }
}
