// SPDX-License-Identifier: GPL-3.0-only
//! File chooser mode (`lume-files --chooser`): LumeOS Finder Open / Save /
//! Pick Folder sheet backed by `lume-files` and driven by the XDG Desktop
//! Portal backend (`portal.rs`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use cosmic::Element;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Shadow, Vector};
use cosmic::widget;
use cosmic_files::item::Item;
use serde::{Deserialize, Serialize};

use crate::Message;
use crate::look::{self, Act};

/// What kind of XDG FileChooser portal request we are serving.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChooserKind {
    OpenFile,
    SaveFile,
    SaveFiles,
}

/// One pattern inside a portal file filter (`(u32, String)` in D-Bus).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "pattern", rename_all = "snake_case")]
pub enum FilterRule {
    /// Type 0: shell glob pattern (e.g. `"*.png"`).
    Glob(String),
    /// Type 1: MIME type (e.g. `"image/png"` or `"image/*"`).
    Mime(String),
}

/// A serialized portal file filter (`(sa(us))` in D-Bus).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFilter {
    pub name: String,
    pub rules: Vec<FilterRule>,
}

impl FileFilter {
    pub fn is_catch_all(&self) -> bool {
        self.rules.iter().any(|r| match r {
            FilterRule::Glob(g) => matches!(g.as_str(), "*" | "*.*"),
            FilterRule::Mime(m) => matches!(m.as_str(), "*/*" | "application/octet-stream"),
        })
    }

    pub fn matches_item(&self, item: &Item) -> bool {
        if item.metadata.is_dir() {
            return true;
        }
        if self.rules.is_empty() {
            return true;
        }
        let mime = item.mime.essence_str();
        self.rules.iter().any(|rule| match rule {
            FilterRule::Glob(pat) => glob_matches_ci(pat, &item.name),
            FilterRule::Mime(expected) => mime_matches(expected, mime),
        })
    }
}

/// A serialized portal choice widget (`(ssa(ss)s)` in D-Bus).
/// When `options` is empty, the XDG spec defines it as a boolean checkbox
/// whose value is `"true"` or `"false"`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortalChoice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub selected: String,
}

/// Request handed from `portal.rs` to `lume-files --chooser`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChooserRequest {
    pub kind: ChooserKind,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub accept_label: Option<String>,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default)]
    pub directory: bool,
    #[serde(default)]
    pub current_folder: Option<PathBuf>,
    #[serde(default)]
    pub current_name: Option<String>,
    #[serde(default)]
    pub current_file: Option<PathBuf>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub filters: Vec<FileFilter>,
    #[serde(default)]
    pub current_filter: Option<usize>,
    #[serde(default)]
    pub choices: Vec<PortalChoice>,
}

/// Response written by `lume-files --chooser` back to `portal.rs`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChooserResponse {
    /// 0 = success, 1 = user cancelled, 2 = closed/other.
    pub response: u32,
    #[serde(default)]
    pub uris: Vec<String>,
    #[serde(default)]
    pub current_filter: Option<FileFilter>,
    #[serde(default)]
    pub choices: Vec<(String, String)>,
    #[serde(default)]
    pub writable: Option<bool>,
}

impl ChooserResponse {
    pub fn cancelled() -> Self {
        Self {
            response: 1,
            uris: Vec::new(),
            current_filter: None,
            choices: Vec::new(),
            writable: None,
        }
    }
}

/// Events owned by the chooser footer and overwrite confirmation dialog.
#[derive(Clone, Debug)]
pub enum Event {
    SaveNameInput(String),
    Confirm,
    Cancel,
    OverwriteConfirm,
    OverwriteCancel,
    ToggleFilterMenu,
    SelectFilter(Option<usize>),
    ToggleChoiceBool(usize, bool),
    CycleChoice(usize),
}

/// Live UI state when `lume-files` runs as a file chooser dialog.
pub struct ChooserState {
    pub req: ChooserRequest,
    out_path: Option<PathBuf>,
    pub save_name: String,
    pub save_input_id: widget::Id,
    /// `Some(i)` selects `req.filters[i]`; `None` means "All Files".
    pub active_filter: Option<usize>,
    pub has_all_files_fallback: bool,
    pub filter_menu_open: bool,
    pub choices: Vec<PortalChoice>,
    pub overwrite_confirm: Option<PathBuf>,
    responded: bool,
}

impl Drop for ChooserState {
    fn drop(&mut self) {
        if !self.responded {
            self.write_response(&ChooserResponse::cancelled());
        }
    }
}

impl ChooserState {
    pub fn new(req: ChooserRequest, out_path: Option<PathBuf>) -> Self {
        let save_name = req
            .current_name
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                req.current_file
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let active_filter = if req.filters.is_empty() {
            None
        } else {
            Some(req.current_filter.filter(|&i| i < req.filters.len()).unwrap_or(0))
        };
        let has_all_files_fallback =
            !req.filters.is_empty() && !req.filters.iter().any(FileFilter::is_catch_all);
        let choices = req.choices.clone();
        Self {
            req,
            out_path,
            save_name,
            save_input_id: widget::Id::unique(),
            active_filter,
            has_all_files_fallback,
            filter_menu_open: false,
            choices,
            overwrite_confirm: None,
            responded: false,
        }
    }

    pub fn is_directory_mode(&self) -> bool {
        self.req.kind == ChooserKind::SaveFiles
            || (self.req.kind == ChooserKind::OpenFile && self.req.directory)
    }

    pub fn is_save_file(&self) -> bool {
        self.req.kind == ChooserKind::SaveFile
    }

    pub fn allow_multiple(&self) -> bool {
        self.req.kind == ChooserKind::OpenFile && self.req.multiple
    }

    pub fn show_new_folder_button(&self) -> bool {
        self.is_save_file() || self.is_directory_mode()
    }

    /// Initial folder to navigate into when the chooser opens.
    pub fn initial_dir(&self) -> PathBuf {
        if let Some(dir) = &self.req.current_folder
            && dir.is_dir()
        {
            return dir.clone();
        }
        if let Some(file) = &self.req.current_file {
            if file.is_dir() {
                return file.clone();
            }
            if let Some(parent) = file.parent()
                && parent.is_dir()
            {
                return parent.to_path_buf();
            }
        }
        cosmic_files::home_dir()
    }

    /// Initial file to highlight if `current_file` points to an existing file.
    pub fn initial_selected_file(&self) -> Option<PathBuf> {
        self.req.current_file.as_ref().filter(|p| p.is_file()).cloned()
    }

    /// Human-readable title for the dialog window.
    pub fn title(&self) -> String {
        let trimmed = self.req.title.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
        match self.req.kind {
            ChooserKind::OpenFile if self.req.directory && self.req.multiple => "Select Folders".into(),
            ChooserKind::OpenFile if self.req.directory => "Select Folder".into(),
            ChooserKind::OpenFile if self.req.multiple => "Open Files".into(),
            ChooserKind::OpenFile => "Open File".into(),
            ChooserKind::SaveFile => "Save As".into(),
            ChooserKind::SaveFiles => "Save Files".into(),
        }
    }

    /// Label for the primary confirmation button (mnemonics stripped).
    pub fn accept_label(&self) -> String {
        if let Some(label) = &self.req.accept_label {
            let cleaned = strip_mnemonic(label);
            let trimmed = cleaned.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        match self.req.kind {
            ChooserKind::OpenFile if self.req.directory => "Select".into(),
            ChooserKind::OpenFile => "Open".into(),
            ChooserKind::SaveFile | ChooserKind::SaveFiles => "Save".into(),
        }
    }

    pub fn active_filter_label(&self) -> Option<&str> {
        if self.req.filters.is_empty() {
            return None;
        }
        match self.active_filter.and_then(|i| self.req.filters.get(i)) {
            Some(f) => Some(f.name.as_str()),
            None => Some("All Files"),
        }
    }

    /// Builds the `ChooserResponse` for a confirmed list of paths and writes it.
    pub fn finish_accept(&mut self, paths: Vec<PathBuf>) {
        let uris: Vec<String> = paths
            .into_iter()
            .filter_map(|p| {
                let abs = std::path::absolute(&p).unwrap_or(p);
                url::Url::from_file_path(&abs).ok().map(|u| u.to_string())
            })
            .collect();
        let current_filter = self.active_filter.and_then(|i| self.req.filters.get(i).cloned());
        let choices = self.choices.iter().map(|c| (c.id.clone(), c.selected.clone())).collect();
        let writable = (self.req.kind == ChooserKind::OpenFile).then_some(true);
        let resp = ChooserResponse {
            response: 0,
            uris,
            current_filter,
            choices,
            writable,
        };
        self.write_response(&resp);
    }

    pub fn finish_cancel(&mut self) {
        if !self.responded {
            self.write_response(&ChooserResponse::cancelled());
        }
    }

    fn write_response(&mut self, resp: &ChooserResponse) {
        self.responded = true;
        let json = match serde_json::to_vec(resp) {
            Ok(bytes) => bytes,
            Err(err) => {
                log::warn!("failed to serialize chooser response: {err}");
                return;
            }
        };
        if let Some(path) = &self.out_path {
            if let Err(err) = std::fs::write(path, &json) {
                log::warn!("failed to write chooser response to {}: {err}", path.display());
            }
        } else {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(&json);
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        }
    }

    /// Resolves `SaveFiles` target paths inside `dir`, making colliding names
    /// unique so existing files are not silently clobbered.
    pub fn resolve_save_files_paths(&self, dir: &Path) -> Vec<PathBuf> {
        let mut used: Vec<PathBuf> = Vec::with_capacity(self.req.files.len());
        for raw in &self.req.files {
            let clean = Path::new(raw)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "file".to_string());
            let mut candidate = dir.join(&clean);
            if candidate.exists() || used.contains(&candidate) {
                candidate = unique_file_path(dir, &clean, &used);
            }
            used.push(candidate);
        }
        used
    }

    /// Renders the LumeOS macOS-Tahoe chooser action footer at the bottom of
    /// the main pane.
    pub fn footer_view<'a>(
        &'a self,
        current_dir: Option<&'a Path>,
        selected_count: usize,
        can_confirm: bool,
    ) -> Element<'a, Message> {
        let theme = cosmic::theme::active();
        let dark = theme.cosmic().is_dark;
        let fg: Color = theme.cosmic().on_bg_color().into();
        let accent: Color = theme.cosmic().accent_color().into();
        let dim = if look::nevoa() { look::palette().fg_subtle } else { Color { a: if dark { 0.58 } else { 0.54 }, ..fg } };
        let divider = Color { a: if dark { 0.11 } else { 0.09 }, ..fg };
        let bg = if dark {
            Color::from_rgb8(0x1E, 0x20, 0x28)
        } else {
            Color::from_rgb8(0xF3, 0xF5, 0xF9)
        };

        let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(3);

        // Save As filename row.
        if self.is_save_file() {
            let label = lume_ui::text::emphasized("Save As:", lume_ui::text::Style::Subheadline)
                .class(cosmic::style::Text::Color(dim));
            let input = widget::text_input("Filename", &self.save_name)
                .id(self.save_input_id.clone())
                .on_input(|s| Message::Chooser(Event::SaveNameInput(s)))
                .on_submit(|_| Message::Chooser(Event::Confirm))
                .width(Length::Fill);
            let input = look::field(input);
            rows.push(
                widget::row::with_capacity(2)
                    .push(label)
                    .push(input)
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .width(Length::Fill)
                    .into(),
            );
        } else if self.req.kind == ChooserKind::SaveFiles {
            let folder_name = current_dir
                .and_then(|d| d.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    current_dir.map(|d| d.display().to_string()).unwrap_or_else(|| "folder".into())
                });
            let count = self.req.files.len();
            let noun = if count == 1 { "file" } else { "files" };
            rows.push(
                lume_ui::text::subheadline(format!("Saving {count} {noun} to \"{folder_name}\""))
                    .class(cosmic::style::Text::Color(dim))
                    .into(),
            );
        }

        // Optional portal choices (checkboxes / combo cyclers).
        if !self.choices.is_empty() {
            let mut choice_row = widget::row::with_capacity(self.choices.len())
                .spacing(14)
                .align_y(Alignment::Center);
            for (idx, choice) in self.choices.iter().enumerate() {
                if choice.options.is_empty() {
                    let checked = choice.selected.eq_ignore_ascii_case("true");
                    choice_row = choice_row.push(look::tick(checked, choice.label.as_str(), move |on| {
                        Message::Chooser(Event::ToggleChoiceBool(idx, on))
                    }));
                } else {
                    let current_opt_label = choice
                        .options
                        .iter()
                        .find(|(id, _)| *id == choice.selected)
                        .map(|(_, label)| label.as_str())
                        .or_else(|| choice.options.first().map(|(_, label)| label.as_str()))
                        .unwrap_or("");
                    let text = if choice.label.is_empty() {
                        current_opt_label.to_string()
                    } else {
                        format!("{}: {current_opt_label}", choice.label)
                    };
                    choice_row = choice_row.push(secondary_pill(
                        text,
                        Some(Message::Chooser(Event::CycleChoice(idx))),
                        fg,
                        dark,
                        true,
                    ));
                }
            }
            rows.push(choice_row.into());
        }

        // Bottom action bar: [New Folder] [Filter] ... [selection hint] ... [Cancel] [Accept]
        let mut left = widget::row::with_capacity(3).spacing(8).align_y(Alignment::Center);
        if self.show_new_folder_button() {
            let enabled = current_dir.is_some();
            left = left.push(secondary_pill(
                "New Folder".to_string(),
                enabled.then_some(Message::NewFolderOpen),
                fg,
                dark,
                false,
            ));
        }
        if let Some(filter_label) = self.active_filter_label() {
            left = left.push(secondary_pill(
                filter_label.to_string(),
                Some(Message::Chooser(Event::ToggleFilterMenu)),
                fg,
                dark,
                true,
            ));
        }

        let summary_text = if !self.is_save_file() && selected_count > 1 {
            format!("{selected_count} selected")
        } else {
            String::new()
        };

        let mut action_row = widget::row::with_capacity(5)
            .push(left)
            .push(widget::space::horizontal());
        if !summary_text.is_empty() {
            action_row = action_row.push(
                lume_ui::text::caption(summary_text)
                    .class(cosmic::style::Text::Color(dim)),
            );
        }
        action_row = action_row
            .push(secondary_pill(
                "Cancel".to_string(),
                Some(Message::Chooser(Event::Cancel)),
                fg,
                dark,
                false,
            ))
            .push(primary_pill(
                self.accept_label(),
                can_confirm.then_some(Message::Chooser(Event::Confirm)),
                accent,
                Act::Main,
            ))
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Length::Fill);

        rows.push(action_row.into());

        let content = widget::column::with_children(rows)
            .spacing(10)
            .width(Length::Fill);

        if look::nevoa() {
            let bar = widget::container(content).padding([11.0, 16.0]).width(Length::Fill);
            return widget::column::with_capacity(2).push(look::rule()).push(bar).width(Length::Fill).into();
        }

        let bar = widget::container(content)
            .padding(Padding::from([11.0, 16.0]))
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    ..Default::default()
                }
            })));

        let hairline = widget::container(widget::Space::new().width(Length::Fill).height(1.0))
            .width(Length::Fill)
            .height(1.0)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(divider)),
                    ..Default::default()
                }
            })));

        widget::column::with_capacity(2)
            .push(hairline)
            .push(bar)
            .width(Length::Fill)
            .into()
    }

    /// The keyboard back to the name being saved, which the menu of the types
    /// took it from.
    pub fn after_filter_menu(&self) -> cosmic::app::Task<Message> {
        if look::nevoa() && self.is_save_file() {
            widget::text_input::focus(self.save_input_id.clone())
        } else {
            cosmic::app::Task::none()
        }
    }

    /// Floating LumeOS menu card for selecting the active file filter.
    pub fn filter_menu_view(&self) -> Option<Element<'_, Message>> {
        if !self.filter_menu_open || self.req.filters.is_empty() {
            return None;
        }
        if look::nevoa() {
            use lume_ui::shell::menu;
            let row = |label: &str, chosen: bool, target| -> menu::Line<'_, Message> {
                menu::item(label.to_string(), Message::Chooser(Event::SelectFilter(target))).checked(chosen).into()
            };
            let named = self.req.filters.iter().enumerate();
            let mut lines: Vec<_> = named.map(|(i, f)| row(&f.name, self.active_filter == Some(i), Some(i))).collect();
            if self.has_all_files_fallback {
                lines.push(row("All Files", self.active_filter.is_none(), None));
            }
            return Some(menu::menu(lines, look::palette()).marks_left().width(240.0).keys().view());
        }
        let theme = cosmic::theme::active();
        let dark = theme.cosmic().is_dark;
        let fg: Color = theme.cosmic().on_bg_color().into();
        let accent: Color = theme.cosmic().accent_color().into();
        let bg = if dark {
            Color::from_rgb8(0x26, 0x29, 0x33)
        } else {
            Color::from_rgb8(0xFC, 0xFD, 0xFF)
        };
        let edge = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.16)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.14)
        };
        let hover_bg = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.10)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.08)
        };

        let mut items: Vec<Element<'_, Message>> =
            Vec::with_capacity(self.req.filters.len() + usize::from(self.has_all_files_fallback));

        let make_row = |label: String, selected: bool, target: Option<usize>| -> Element<'_, Message> {
            let check = if selected {
                lume_ui::symbol::symbol(lume_ui::symbol::sym::CHECKMARK, 11.0, Weight::Bold)
                    .class(cosmic::style::Text::Color(accent))
                    .into()
            } else {
                Element::from(widget::Space::new().width(12.0).height(12.0))
            };
            let row = widget::row::with_capacity(2)
                .push(widget::container(check).width(14).align_x(Alignment::Center))
                .push(
                    lume_ui::text::subheadline(label)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(fg)),
                )
                .spacing(6)
                .align_y(Alignment::Center)
                .width(Length::Fill);
            widget::button::custom(widget::container(row).padding([5.0, 10.0]).width(Length::Fill))
                .padding(0)
                .width(Length::Fill)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(|_, _| widget::button::Style::new()),
                    disabled: Box::new(|_| widget::button::Style::new()),
                    hovered: Box::new(move |_, _| {
                        let mut st = widget::button::Style::new();
                        st.background = Some(Background::Color(hover_bg));
                        st.border_radius = 6.0.into();
                        st
                    }),
                    pressed: Box::new(move |_, _| {
                        let mut st = widget::button::Style::new();
                        st.background = Some(Background::Color(hover_bg));
                        st.border_radius = 6.0.into();
                        st
                    }),
                })
                .on_press(Message::Chooser(Event::SelectFilter(target)))
                .into()
        };

        for (i, filter) in self.req.filters.iter().enumerate() {
            let it_is = self.active_filter == Some(i);
            items.push(lume_ui::told::ticked(it_is, make_row(filter.name.clone(), it_is, Some(i))));
        }
        if self.has_all_files_fallback {
            let it_is = self.active_filter.is_none();
            items.push(lume_ui::told::ticked(it_is, make_row("All Files".to_string(), it_is, None)));
        }

        let card = widget::container(widget::column::with_children(items).spacing(2))
            .padding(5)
            .width(Length::Fixed(240.0))
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border { radius: 10.0.into(), width: 1.0, color: edge },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.45 } else { 0.16 }),
                        offset: Vector::new(0.0, 6.0),
                        blur_radius: 18.0,
                    },
                    ..Default::default()
                }
            })));

        Some(card.into())
    }

    /// Overwrite confirmation dialog card for `SaveFile`.
    pub fn overwrite_dialog_view(&self) -> Option<Element<'_, Message>> {
        let target = self.overwrite_confirm.as_ref()?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.display().to_string());
        let folder = target
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "this folder".into());

        let body = format!(
            "A file named \"{name}\" already exists in \"{folder}\". Replacing it will overwrite its current contents."
        );
        if look::nevoa() {
            return Some(
                look::ask("Replace existing file?", 420.0)
                    .part(look::said(body))
                    .action("Cancel", Act::Plain, Some(Message::Chooser(Event::OverwriteCancel)))
                    .action("Replace", Act::Overwrite, Some(Message::Chooser(Event::OverwriteConfirm)))
                    .view(),
            );
        }
        let theme = cosmic::theme::active();
        let dark = theme.cosmic().is_dark;
        let fg: Color = theme.cosmic().on_bg_color().into();
        let destructive = Color::from_rgb8(0xE5, 0x48, 0x4D);

        let actions = widget::row::with_capacity(3)
            .push(widget::space::horizontal())
            .push(secondary_pill(
                "Cancel".to_string(),
                Some(Message::Chooser(Event::OverwriteCancel)),
                fg,
                dark,
                false,
            ))
            .push(primary_pill(
                "Replace".to_string(),
                Some(Message::Chooser(Event::OverwriteConfirm)),
                destructive,
                Act::Overwrite,
            ))
            .spacing(10)
            .align_y(Alignment::Center);

        let content = widget::column::with_capacity(3)
            .push(lume_ui::text::headline("Replace existing file?"))
            .push(lume_ui::text::body(body).class(cosmic::style::Text::Custom(crate::look::dim)))
            .push(actions)
            .spacing(14);

        Some(crate::ops::dialog_card_public(content.into(), 420.0))
    }
}

/// Reads a `ChooserRequest` from `in_path`, or from stdin if `None`.
pub fn load_request(in_path: Option<&Path>) -> Result<ChooserRequest, String> {
    let bytes = match in_path {
        Some(path) => std::fs::read(path)
            .map_err(|e| format!("failed to read chooser request {}: {e}", path.display()))?,
        None => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("failed to read chooser request from stdin: {e}"))?;
            buf
        }
    };
    serde_json::from_slice(&bytes).map_err(|e| format!("invalid chooser request JSON: {e}"))
}

/// Strips GTK/portal mnemonic underscores (`"_Open"` -> `"Open"`, `"foo__bar"` -> `"foo_bar"`).
pub fn strip_mnemonic(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Case-insensitive shell glob matcher supporting `*`, `?`, and `[...]` classes.
pub fn glob_matches_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star_pi = Some(pi);
                    pi += 1;
                    star_ti = ti;
                    continue;
                }
                '?' => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next_pi)) = match_char_class(&p[pi + 1..], t[ti]) {
                        if matched {
                            pi += 1 + next_pi;
                            ti += 1;
                            continue;
                        }
                    } else if p[pi] == t[ti] {
                        pi += 1;
                        ti += 1;
                        continue;
                    }
                }
                c if c == t[ti] => {
                    pi += 1;
                    ti += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn match_char_class(rest: &[char], ch: char) -> Option<(bool, usize)> {
    let mut i = 0;
    let negate = rest.first().is_some_and(|&c| c == '!' || c == '^');
    if negate {
        i += 1;
    }
    let start = i;
    let mut matched = false;
    while i < rest.len() {
        if rest[i] == ']' && i > start {
            return Some((if negate { !matched } else { matched }, i + 1));
        }
        if i + 2 < rest.len() && rest[i + 1] == '-' && rest[i + 2] != ']' {
            if ch >= rest[i] && ch <= rest[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if ch == rest[i] {
                matched = true;
            }
            i += 1;
        }
    }
    None
}

pub fn mime_matches(expected: &str, actual: &str) -> bool {
    let e = expected.trim().to_ascii_lowercase();
    let a = actual.trim().to_ascii_lowercase();
    if e == "*/*" || e == a {
        return true;
    }
    if let Some(prefix) = e.strip_suffix("/*") {
        return a.starts_with(prefix) && a.as_bytes().get(prefix.len()) == Some(&b'/');
    }
    false
}

fn unique_file_path(dir: &Path, name: &str, used: &[PathBuf]) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (name, None),
    };
    for n in 2u64..10_000 {
        let next = match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let p = dir.join(next);
        if !p.exists() && !used.contains(&p) {
            return p;
        }
    }
    dir.join(name)
}

fn secondary_pill<'a>(
    label: String,
    msg: Option<Message>,
    fg: Color,
    dark: bool,
    with_chevron: bool,
) -> Element<'a, Message> {
    if look::nevoa() {
        return if with_chevron { look::chooser_button(label, msg) } else { look::new_button(label, Act::Plain, msg) };
    }
    let base = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.11)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.08)
    };
    let hover = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.18)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.14)
    };
    let pressed = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.24)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.19)
    };
    let disabled_bg = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.05)
    } else {
        Color::from_rgba(0.059, 0.090, 0.165, 0.04)
    };
    let text_col = if msg.is_some() { fg } else { Color { a: 0.38, ..fg } };
    let make = move |bg: Color, tc: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 999.0.into();
        s.text_color = Some(tc);
        s
    };

    let mut content = widget::row::with_capacity(2)
        .push(
            lume_ui::text::body(label)
                .font(lume_ui::text::Style::Caption.font_emphasized())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(text_col)),
        )
        .spacing(6)
        .align_y(Alignment::Center);

    if with_chevron {
        content = content.push(
            lume_ui::symbol::symbol(lume_ui::symbol::sym::CHEVRON_DOWN, 9.5, Weight::Semibold)
                .class(cosmic::style::Text::Color(Color { a: 0.72, ..text_col })),
        );
    }

    widget::button::custom(
        widget::container(content)
            .padding([0.0, 14.0])
            .height(30)
            .center(Length::Shrink),
    )
    .padding(0)
    .height(30)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(base, text_col)),
        disabled: Box::new(move |_| make(disabled_bg, Color { a: 0.38, ..fg })),
        hovered: Box::new(move |_, _| make(hover, text_col)),
        pressed: Box::new(move |_, _| make(pressed, text_col)),
    })
    .on_press_maybe(msg)
    .into()
}

fn primary_pill<'a>(label: String, msg: Option<Message>, accent: Color, act: Act) -> Element<'a, Message> {
    if look::nevoa() {
        return look::new_button(label, act, msg);
    }
    let hover = Color {
        r: (accent.r * 0.90).clamp(0.0, 1.0),
        g: (accent.g * 0.90).clamp(0.0, 1.0),
        b: (accent.b * 0.90).clamp(0.0, 1.0),
        a: 1.0,
    };
    let pressed = Color {
        r: (accent.r * 0.80).clamp(0.0, 1.0),
        g: (accent.g * 0.80).clamp(0.0, 1.0),
        b: (accent.b * 0.80).clamp(0.0, 1.0),
        a: 1.0,
    };
    let disabled_bg = Color { a: 0.35, ..accent };
    let text_col = if msg.is_some() {
        Color::WHITE
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.60)
    };
    let make = move |bg: Color, tc: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = 999.0.into();
        s.text_color = Some(tc);
        s
    };
    widget::button::custom(
        widget::container(
            lume_ui::text::emphasized(label, lume_ui::text::Style::Body)
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(text_col)),
        )
        .padding([0.0, 20.0])
        .height(30)
        .center(Length::Shrink),
    )
    .padding(0)
    .height(30)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(accent, text_col)),
        disabled: Box::new(move |_| make(disabled_bg, Color::from_rgba(1.0, 1.0, 1.0, 0.55))),
        hovered: Box::new(move |_, _| make(hover, text_col)),
        pressed: Box::new(move |_, _| make(pressed, text_col)),
    })
    .on_press_maybe(msg)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mnemonic_stripping() {
        assert_eq!(strip_mnemonic("_Open"), "Open");
        assert_eq!(strip_mnemonic("_Save As"), "Save As");
        assert_eq!(strip_mnemonic("foo__bar"), "foo_bar");
        assert_eq!(strip_mnemonic("Select"), "Select");
    }

    #[test]
    fn glob_matching_is_case_insensitive_and_supports_wildcards() {
        assert!(glob_matches_ci("*.png", "Photo.PNG"));
        assert!(glob_matches_ci("*.png", "photo.png"));
        assert!(!glob_matches_ci("*.png", "photo.jpg"));
        assert!(glob_matches_ci("img_?.jp*g", "IMG_1.jpeg"));
        assert!(glob_matches_ci("*.[pP][dD][fF]", "doc.pdf"));
        assert!(glob_matches_ci("*", "anything.bin"));
        assert!(!glob_matches_ci("*.tar.gz", "archive.tar"));
    }

    #[test]
    fn mime_matching_supports_exact_and_wildcards() {
        assert!(mime_matches("image/png", "image/png"));
        assert!(mime_matches("image/*", "image/jpeg"));
        assert!(!mime_matches("image/*", "video/mp4"));
        assert!(mime_matches("*/*", "application/pdf"));
    }
}
