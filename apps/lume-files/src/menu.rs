// SPDX-License-Identifier: GPL-3.0-only
//! The Files' menus: an item's, the view background's, the path pill's ⋯
//! and the view options, as the Finder of macOS Tahoe has them (the owner's
//! pick for the suite, 2026-12-11): the Finder's labels and order, the
//! lume's own entries in a section of their own before the end, shortcuts as
//! Mac glyphs, submenus in cascade. Drawn by `menu_ui`.
//!
//! The item and background menus open at the click point
//! (`Position::Point`); the folder and view menus hang under their buttons.

use crate::groups::GroupBy;
use std::path::PathBuf;

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::{Alignment, Length, Point};
use cosmic::widget;

use crate::Message;
use crate::layout::{Layout, View};
use crate::look;
use crate::menu_ui::{self, Hover, Row, Sub};
use crate::starred::Starred;
use crate::tab::Tab;
use crate::viewprefs::{Place, SortBy, ViewPrefs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Item,
    Empty,
    Folder,
    View,
}

#[derive(Clone, Copy, Debug)]
pub struct ContextMenu {
    pub kind: Kind,
    pub point: Point,
    /// The row under the pointer.
    pub hover: Option<u8>,
    /// The submenu opened by clicking its row, and the row under the pointer in it.
    pub sub: Option<Sub>,
    pub sub_hover: Option<u8>,
}

impl ContextMenu {
    pub fn new(kind: Kind, point: Point) -> Self {
        Self { kind, point, hover: None, sub: None, sub_hover: None }
    }

    /// The pointer moved over the menu (`sub`: over its submenu).
    /// Hover only updates row highlight — submenus open/close on click.
    pub fn hover(&mut self, sub: bool, hover: Hover) {
        match (sub, hover) {
            (false, Hover::Enter(row, _)) => self.hover = Some(row),
            (false, Hover::Exit) => self.hover = None,
            (true, Hover::Enter(row, _)) => self.sub_hover = Some(row),
            (true, Hover::Exit) => self.sub_hover = None,
        }
    }

    /// Toggles `sub` open or closed when its row is clicked.
    pub fn toggle_sub(&mut self, sub: Sub) {
        self.sub = if self.sub == Some(sub) { None } else { Some(sub) };
        self.sub_hover = None;
    }
}

/// Which card of a menu the pointer is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Main,
    Sub,
}

impl Pane {
    /// What its scroll is called.
    pub fn scroll_id(self) -> widget::Id {
        widget::Id::new(match self {
            Pane::Main => "menu-rows",
            Pane::Sub => "submenu-rows",
        })
    }
}

/// One template file discovered in `dirs::template_dir()`.
#[derive(Clone, Debug)]
pub struct Template {
    /// Display name without file extension.
    pub name: String,
    pub path: PathBuf,
    pub icon: widget::icon::Handle,
}

/// Reads regular template files from `dirs::template_dir()` (off the UI thread).
/// Hidden files (starting with `.`) and backup files (`~`) are skipped.
pub fn load_templates() -> Vec<Template> {
    let Some(dir) = dirs::template_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut templates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if file_name.starts_with('.') || file_name.ends_with('~') {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(file_name)
            .to_string();
        let mime = cosmic_files::mime_icon::mime_for_path(&path, Some(&meta), false);
        let icon = cosmic_files::mime_icon::mime_icon(mime, 16);
        templates.push(Template { name, path, icon });
    }
    templates.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    templates
}


/// The Files' shortcuts as they are on the keys (`App::on_key`).
mod accel {
    pub const OPEN: &str = "Enter";
    pub const TRASH: &str = "Delete";
    pub const INFO: &str = "Alt+Enter";
    pub const RENAME: &str = "F2";
    pub const COPY: &str = "Ctrl+C";
    pub const PASTE: &str = "Ctrl+V";
    pub const QUICK_LOOK: &str = "Space";
    pub const MOVE_HERE: &str = "Ctrl+Alt+V";
    pub const NEW_WINDOW: &str = "Ctrl+N";
    pub const NEW_FOLDER: &str = "Ctrl+Shift+N";
    pub const PHONE: &str = "Ctrl+Shift+P";
    pub const HIDDEN: &str = "Ctrl+H";
    pub const SIDEBAR: &str = "Ctrl+D";
}

/// The lume's own entries, in their section before the menu ends.
fn extras<'a>(rows: &mut Vec<Row<'a>>, extra: Vec<Row<'a>>) {
    if !extra.is_empty() {
        rows.push(Row::Separator);
        rows.extend(extra);
    }
}

/// An item's menu (the Finder's: Open, Move to Trash | Get Info, Rename |
/// Copy), the selection's.
/// An app that opens the selection, for Open With (the default first).
#[derive(Clone, Debug)]
pub struct AppChoice {
    pub id: String,
    pub name: String,
    pub default: bool,
}

pub fn item_rows<'a>(
    tab: &Tab,
    starred: &Starred,
    open_with: &[AppChoice],
    sub: Option<Sub>,
    allow_new_window: bool,
) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    if !tab.is_starred() && tab.location.is_trash() {
        return vec![
            Row::action_icon("Put Back", sym::ARROW_UTURN_LEFT, "", Message::Restore),
            Row::action_icon("Delete Immediately…", sym::TRASH_SLASH, accel::TRASH, Message::DeleteTrash),
            Row::Separator,
            Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesSelected),
        ];
    }
    let all_dirs = !tab.selected.is_empty() && tab.selected_items().all(|item| item.metadata.is_dir());
    let single_dir = if tab.selected.len() == 1 {
        tab.selected_items().next().filter(|item| item.metadata.is_dir()).and_then(|item| item.path_opt().cloned())
    } else {
        None
    };
    let paths = tab.selected_paths();
    // The Finder's folder menu starts at Open in New Tab (a folder opens by
    // a double-click); a file's at Open and Open With.
    let mut rows = Vec::new();
    if all_dirs {
        rows.push(Row::action_icon("Open in New Tab", sym::ARROW_UP_RIGHT_SQUARE, "", Message::OpenInNewTab));
        if allow_new_window {
            rows.push(Row::action_icon("Open in New Window", sym::ARROW_UP_RIGHT_SQUARE, "", Message::OpenInNewWindow));
        }
    } else {
        rows.push(Row::action_icon("Open", sym::ARROW_UP_RIGHT_SQUARE, accel::OPEN, Message::Open));
        if !open_with.is_empty() {
            rows.push(Row::sub_icon("Open With", sym::SQUARE_GRID_2X2, Sub::OpenWith, sub == Some(Sub::OpenWith)));
        }
    }
    rows.push(Row::action_icon("Move to Trash", sym::TRASH, accel::TRASH, Message::Delete));
    rows.push(Row::Separator);
    rows.push(Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesSelected));
    if tab.selected.len() == 1 {
        rows.push(Row::action_icon("Rename", sym::PENCIL, accel::RENAME, Message::RenameStart));
    }
    // The Finder names what it compresses: one item by name, or a count.
    let compress = match tab.selected_items().collect::<Vec<_>>().as_slice() {
        [one] => format!("Compress \u{201c}{}\u{201d}", one.display_name),
        many => format!("Compress {} Items", many.len()),
    };
    rows.push(Row::Action {
        label: Cow::Owned(compress),
        icon: Some(sym::ARCHIVEBOX),
        accel: "",
        message: Some(Message::Compress),
        check: None,
    });
    rows.push(Row::action_icon("Duplicate", sym::PLUS_SQUARE_ON_SQUARE, "", Message::Duplicate));
    rows.push(Row::action_icon("Make Alias", sym::ARROWSHAPE_TURN_UP_RIGHT, "", Message::MakeAlias));
    rows.push(Row::action_icon("Quick Look", sym::EYE, accel::QUICK_LOOK, Message::QuickLook));
    rows.push(Row::Separator);
    rows.push(Row::action_icon("Copy", sym::DOC_ON_DOC, accel::COPY, Message::Copy));
    // The Finder's Share…: here, where the selection can go.
    if !all_dirs {
        rows.push(Row::sub_icon("Share", sym::SQUARE_AND_ARROW_UP, Sub::Share, sub == Some(Sub::Share)));
    }
    let mut extra = Vec::new();
    if !paths.is_empty() {
        let all_starred = paths.iter().all(|p| starred.contains(p));
        let (label, icon) = if all_starred { ("Unstar", sym::STAR_FILL) } else { ("Star", sym::STAR) };
        extra.push(Row::action_icon(label, icon, "", Message::StarToggleSelected));
    }
    extra.push(Row::action_icon("Copy Path", sym::LINK, "", Message::CopyPath));
    // The Finder's services at the end: one image sets the desktop
    // picture, one folder opens a terminal.
    if let [one] = paths.as_slice()
        && one.file_name().is_some_and(|n| lume_settings_core::wallpapers::is_image_file(&n.to_string_lossy()))
    {
        extra.push(Row::action_icon("Set Desktop Picture", sym::PHOTO, "", Message::SetDesktopPicture(one.clone())));
    }
    if let Some(dir) = single_dir {
        extra.push(Row::action_icon("New Terminal at Folder", sym::GREATERTHAN_SQUARE, "", Message::OpenInTerminal(dir)));
    }
    extras(&mut rows, extra);
    rows
}

/// The view's rows the Finder ends its ⋯ and background menus with: Use
/// Groups (and, grouped, Group By), Sort By, Show View Options.
fn view_tail<'a>(tab: &Tab, sub: Option<Sub>) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    let grouped = tab.group != GroupBy::None;
    let mut rows = vec![Row::Action {
        label: Cow::Borrowed("Use Groups"),
        icon: Some(sym::RECTANGLE_GRID_1X2),
        accel: "",
        message: (!tab.is_other_locations()).then_some(Message::UseGroups(!grouped)),
        check: Some(grouped),
    }];
    if grouped {
        rows.push(Row::sub_icon("Group By", sym::RECTANGLE_STACK, Sub::GroupBy, sub == Some(Sub::GroupBy)));
    }
    rows.push(Row::sub_icon("Sort By", sym::ARROW_UP_ARROW_DOWN, Sub::SortBy, sub == Some(Sub::SortBy)));
    rows.push(Row::action_icon("Show View Options", sym::GEARSHAPE, "", Message::ViewMenuToggle));
    rows
}

/// The Finder's Group By: None, then what to group by, each a check.
fn group_rows<'a>(tab: &Tab) -> Vec<Row<'a>> {
    let check = |by: GroupBy| Row::Action {
        label: Cow::Borrowed(by.label()),
        icon: None,
        accel: "",
        message: Some(Message::GroupBy(by)),
        check: Some(tab.group == by),
    };
    let mut rows = vec![check(GroupBy::None), Row::Separator];
    rows.extend(GroupBy::MENU[1..].iter().map(|&by| check(by)));
    rows
}

/// The view background's menu (the Finder's: New Folder | Get Info |
/// Paste | Sort By, Show View Options). With Alt held, Paste is the
/// Finder's Move Item Here.
pub fn empty_rows<'a>(tab: &Tab, sub: Option<Sub>, alt: bool) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    let tail = || view_tail(tab, sub);
    if !tab.is_starred() && !tab.showing_search() && tab.location.is_trash() {
        return vec![
            Row::Action {
                label: Cow::Borrowed("Empty Trash…"),
                icon: Some(sym::TRASH),
                accel: "",
                message: (!tab.items.is_empty()).then_some(Message::EmptyTrashPrompt),
                check: None,
            },
            Row::Separator,
            Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesFolder),
            Row::Separator,
        ]
        .into_iter()
        .chain(tail())
        .collect();
    }
    let real_dir = if !tab.is_starred() && !tab.is_other_locations() && !tab.showing_search() {
        tab.location.path_opt().cloned()
    } else {
        None
    };
    let Some(dir) = real_dir else {
        return tail();
    };
    // The new look's is of a line, as the ones beside it.
    let paste = if look::nevoa() { sym::CLIPBOARD } else { sym::DOC_ON_CLIPBOARD };
    let mut rows = vec![
        Row::action_icon("New Folder", sym::FOLDER_BADGE_PLUS, accel::NEW_FOLDER, Message::NewFolderOpen),
        Row::Separator,
        Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesFolder),
        Row::Separator,
        if alt {
            Row::action_icon("Move Item Here", paste, accel::MOVE_HERE, Message::PasteMove)
        } else {
            Row::action_icon("Paste", paste, accel::PASTE, Message::Paste)
        },
        Row::Separator,
    ];
    rows.extend(tail());
    extras(
        &mut rows,
        vec![
            Row::sub_icon("New Document", sym::DOC_APPEND, Sub::NewDocument, sub == Some(Sub::NewDocument)),
            Row::action_icon("New Terminal at Folder", sym::GREATERTHAN_SQUARE, "", Message::OpenInTerminal(dir)),
        ],
    );
    rows
}

/// The toolbar's ⋯: the folder shown (the Finder's: New Folder, Open in
/// New Tab | Get Info | Sort By, Show View Options).
pub fn folder_rows<'a>(
    tab: &Tab,
    bookmarks: &[(PathBuf, String)],
    sub: Option<Sub>,
    allow_new_window: bool,
) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    let tail = || view_tail(tab, sub);
    if tab.is_starred() || tab.is_other_locations() || tab.showing_search() {
        return tail();
    }
    if tab.location.is_trash() {
        return vec![
            Row::Action {
                label: Cow::Borrowed("Empty Trash…"),
                icon: Some(sym::TRASH),
                accel: "",
                message: (!tab.items.is_empty()).then_some(Message::EmptyTrashPrompt),
                check: None,
            },
            Row::Separator,
            Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesFolder),
            Row::Separator,
        ]
        .into_iter()
        .chain(tail())
        .collect();
    }
    let Some(dir) = tab.location.path_opt().cloned() else {
        return tail();
    };
    let in_sidebar = bookmarks.iter().any(|(p, _)| crate::ops::same_dir(p, &dir));
    let mut rows = vec![
        Row::action_icon("New Folder", sym::FOLDER_BADGE_PLUS, accel::NEW_FOLDER, Message::NewFolderOpen),
        Row::action_icon("Open in New Tab", sym::ARROW_UP_RIGHT_SQUARE, "", Message::TabNew),
    ];
    if allow_new_window {
        rows.push(Row::action_icon("Open in New Window", sym::ARROW_UP_RIGHT_SQUARE, accel::NEW_WINDOW, Message::NewWindow));
    }
    rows.extend([
        Row::Separator,
        Row::action_icon("Get Info", sym::INFO_CIRCLE, accel::INFO, Message::PropertiesFolder),
        Row::Action {
            label: Cow::Owned(format!("Quick Look \u{201c}{}\u{201d}", tab.title)),
            icon: Some(sym::EYE),
            accel: "",
            message: Some(Message::QuickLookPath(dir.clone())),
            check: None,
        },
        Row::Separator,
    ]);
    rows.extend(tail());
    extras(
        &mut rows,
        vec![
            Row::action_icon(
                if in_sidebar { "Remove from Sidebar" } else { "Add to Sidebar" },
                sym::SIDEBAR_LEFT,
                accel::SIDEBAR,
                Message::ToggleBookmark,
            ),
            Row::sub_icon("New Document", sym::DOC_APPEND, Sub::NewDocument, sub == Some(Sub::NewDocument)),
            Row::action_icon("New Terminal at Folder", sym::GREATERTHAN_SQUARE, "", Message::OpenInTerminal(dir)),
            Row::action_icon("Copy Path", sym::LINK, "", Message::CopyLocation),
        ],
    );
    rows
}

/// The views, over the folder's rows where the bar has no room for them.
pub fn views_rows<'a>(tab: &Tab) -> Vec<Row<'a>> {
    let view = |label, view| Row::check(label, "", tab.view == view, Message::SetView(view));
    vec![Row::Section("View"), view("As List", View::List), view("As Icons", View::Grid), Row::Separator]
}

/// The sorts a place offers, each a check that leaves the menu open.
fn sort_rows<'a>(tab: &Tab) -> Vec<Row<'a>> {
    let sort = tab.sort;
    let check = |label: &'static str, by: SortBy, ascending: bool| Row::Action {
        label: Cow::Borrowed(label),
        icon: None,
        accel: "",
        message: Some(Message::MenuStay(Box::new(Message::SortBy(by, ascending)))),
        check: Some(sort.by == by && sort.ascending == ascending),
    };
    let mut rows = vec![
        check("A-Z", SortBy::Name, true),
        check("Z-A", SortBy::Name, false),
        check("Last Modified", SortBy::Modified, false),
        check("First Modified", SortBy::Modified, true),
        check("Size", SortBy::Size, false),
        check("Type", SortBy::Type, true),
    ];
    match crate::view::place_of(tab) {
        Place::Trash => rows.push(check("Last Trashed", SortBy::TrashedOn, false)),
        Place::Recent => rows.push(check("Recency", SortBy::Recency, false)),
        Place::Folder | Place::Search => {}
    }
    rows
}

/// The view options: Icon Size, the sorts, Show Hidden Files, and Visible
/// Columns… in the list (the trash adds Last Trashed and Recent, Recency).
pub fn view_rows<'a>(tab: &Tab, prefs: &ViewPrefs) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    let view = tab.view;
    let level = prefs.zoom(view);
    let mut rows = vec![Row::Widget(icon_size(level > 0, level < Layout::max_zoom(view)), menu_ui::metrics::ROW_H + 8.0)];
    rows.push(Row::Separator);
    rows.push(Row::Section("Sort By"));
    rows.extend(sort_rows(tab));
    rows.push(Row::Separator);
    rows.push(Row::check(
        "Show Hidden Files",
        accel::HIDDEN,
        tab.show_hidden,
        Message::MenuStay(Box::new(Message::ToggleHidden)),
    ));
    if view == View::List {
        rows.push(Row::Separator);
        rows.push(Row::action_icon("Visible Columns…", sym::SLIDER_HORIZONTAL_3, "", Message::ColumnsDialog(true)));
    }
    rows
}

/// A submenu's rows.
pub fn sub_rows<'a>(sub: Sub, tab: &Tab, templates: &[Template], open_with: &[AppChoice]) -> Vec<Row<'a>> {
    use lume_ui::symbol::sym;
    match sub {
        // The Finder's: the default app named "(default)", a line, the rest.
        Sub::OpenWith => {
            let mut rows = Vec::with_capacity(open_with.len() + 1);
            for (i, app) in open_with.iter().enumerate() {
                if i == 1 && open_with[0].default {
                    rows.push(Row::Separator);
                }
                let label = if app.default { format!("{} (default)", app.name) } else { app.name.clone() };
                rows.push(Row::Action {
                    label: Cow::Owned(label),
                    icon: None,
                    accel: "",
                    message: Some(Message::OpenWith(app.id.clone())),
                    check: None,
                });
            }
            rows
        }
        Sub::SortBy => sort_rows(tab),
        Sub::GroupBy => group_rows(tab),
        // The Finder's share sheet, as a submenu: what Linux can share to.
        Sub::Share => vec![
            Row::action_icon("Mail", sym::ENVELOPE, "", Message::ShareMail),
            Row::action_icon("Send to Phone", sym::IPHONE, accel::PHONE, Message::SendToPhone),
        ],
        Sub::NewDocument if templates.is_empty() => vec![Row::disabled("No Templates", "")],
        Sub::NewDocument => templates
            .iter()
            .map(|t| Row::Action {
                label: Cow::Owned(t.name.clone()),
                icon: Some(sym::DOC_TEXT),
                accel: "",
                message: Some(Message::NewFromTemplate(t.path.clone())),
                check: None,
            })
            .collect(),
    }
}

/// macOS Tahoe segmented stepper (`− | +`) matching `lume-settings`'s borderless
/// 24 px neutral grey controls, using crisp SF Symbols `minus` and `plus`.
fn icon_size<'a>(can_out: bool, can_in: bool) -> Element<'a, Message> {
    use cosmic::iced::{Background, Border, Color};
    use lume_ui::symbol::{sym, symbol};

    if look::nevoa() {
        let step = |name: &'static str, s, on: bool, message| {
            lume_ui::told::called(name, look::glyph_button(look::glyph(s, 12.0), 26.0, on.then_some(message)))
        };
        let steps = widget::row::with_capacity(2)
            .push(step("Smaller icons", sym::MINUS, can_out, Message::ZoomOut))
            .push(step("Larger icons", sym::PLUS, can_in, Message::ZoomIn))
            .spacing(2);
        let row = widget::row::with_capacity(2)
            .push(lume_ui::text::text("Icon Size", lume_ui::text::Style::Row).width(Length::Fill))
            .push(lume_ui::shell::sheet::inset(steps, look::popup_palette()))
            .align_y(Alignment::Center);
        return widget::container(row)
            .center_y(Length::Fill)
            .padding([0.0, menu_ui::metrics::TEXT_PAD_R, 0.0, menu_ui::metrics::TEXT_PAD_L])
            .into();
    }

    let step_btn = |s: lume_ui::symbol::Symbol, enabled: bool, msg: Option<Message>, radius: [f32; 4]| {
        let glyph = widget::container(symbol(s, 11.5, cosmic::iced::font::Weight::Semibold))
            .width(28)
            .height(24)
            .center_x(28)
            .center_y(24);
        widget::button::custom(glyph)
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, t| {
                    let fg: Color = t.cosmic().on_bg_color().into();
                    let mut st = widget::button::Style::new();
                    st.border_radius = radius.into();
                    st.text_color = Some(Color { a: if enabled { 0.85 } else { 0.28 }, ..fg });
                    st
                }),
                disabled: Box::new(move |t| {
                    let fg: Color = t.cosmic().on_bg_color().into();
                    let mut st = widget::button::Style::new();
                    st.border_radius = radius.into();
                    st.text_color = Some(Color { a: 0.28, ..fg });
                    st
                }),
                hovered: Box::new(move |_, t| {
                    let dark = t.cosmic().is_dark;
                    let fg: Color = t.cosmic().on_bg_color().into();
                    let mut st = widget::button::Style::new();
                    st.border_radius = radius.into();
                    st.background = Some(Background::Color(if dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
                    } else {
                        Color::from_rgba(0.0, 0.0, 0.0, 0.06)
                    }));
                    st.text_color = Some(fg);
                    st
                }),
                pressed: Box::new(move |_, t| {
                    let dark = t.cosmic().is_dark;
                    let fg: Color = t.cosmic().on_bg_color().into();
                    let mut st = widget::button::Style::new();
                    st.border_radius = radius.into();
                    st.background = Some(Background::Color(if dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                    } else {
                        Color::from_rgba(0.0, 0.0, 0.0, 0.11)
                    }));
                    st.text_color = Some(fg);
                    st
                }),
            })
            .on_press_maybe(msg)
    };

    let divider = widget::container(widget::Space::new().width(1).height(12))
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let fg: Color = t.cosmic().on_bg_color().into();
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(Color { a: 0.14, ..fg })),
                ..Default::default()
            }
        })));

    let stepper = widget::container(
        widget::row::with_children(vec![
            lume_ui::told::called("Smaller icons", step_btn(sym::MINUS, can_out, can_out.then_some(Message::ZoomOut), [7.0, 0.0, 0.0, 7.0])),
            divider.into(),
            lume_ui::told::called("Larger icons", step_btn(sym::PLUS, can_in, can_in.then_some(Message::ZoomIn), [0.0, 7.0, 7.0, 0.0])),
        ])
        .align_y(Alignment::Center),
    )
    .height(24)
    .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
        let dark = t.cosmic().is_dark;
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.07)
            })),
            border: Border { radius: 7.0.into(), ..Default::default() },
            ..Default::default()
        }
    })));

    let row = widget::row::with_children(vec![
        lume_ui::text::body("Icon Size").width(Length::Fill).into(),
        stepper.into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);
    widget::container(row)
        .height(Length::Fill)
        .align_y(Alignment::Center)
        .padding([0.0, menu_ui::metrics::TEXT_PAD_R, 0.0, menu_ui::metrics::TEXT_PAD_L])
        .into()
}

/// Maximum height of a standalone Wayland `xdg_popup` card before scrolling.
const POPUP_MAX_H: f32 = 520.0;

/// Layout geometry for a native Wayland `xdg_popup` menu card.
pub struct PopupCard<'a> {
    pub element: Element<'a, Message>,
    pub width: f32,
    pub height: f32,
    /// When `menu.sub` is open, the vertical offset (logical px from the main
    /// card's top) of the triggering row so the nested submenu `xdg_popup`
    /// anchors directly beside it.
    pub sub_row_y: Option<f32>,
}

/// The rows of `menu`'s own card.
#[allow(clippy::too_many_arguments)]
pub fn main_rows<'a>(
    menu: &ContextMenu,
    tab: &Tab,
    starred: &Starred,
    bookmarks: &[(PathBuf, String)],
    open_with: &[AppChoice],
    prefs: &ViewPrefs,
    alt: bool,
    allow_new_window: bool,
    with_views: bool,
) -> Vec<Row<'a>> {
    let mut rows = match menu.kind {
        Kind::Item => item_rows(tab, starred, open_with, menu.sub, allow_new_window),
        Kind::Empty => empty_rows(tab, menu.sub, alt),
        Kind::Folder => folder_rows(tab, bookmarks, menu.sub, allow_new_window),
        Kind::View => view_rows(tab, prefs),
    };
    if with_views && menu.kind == Kind::Folder {
        rows.splice(0..0, views_rows(tab));
    }
    rows
}

/// How tall a card of `rows` is, where they scroll in it.
pub fn cap_of(rows: &[Row<'_>]) -> Option<f32> {
    let all = menu_ui::row_top(rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    (all > POPUP_MAX_H).then_some(POPUP_MAX_H)
}

/// Builds the main menu card for a standalone Wayland `xdg_popup` surface
/// (no in-window shadow bleed: the surface bounds match the rounded card).
#[allow(clippy::too_many_arguments)]
pub fn popup_main<'a>(
    menu: &ContextMenu,
    tab: &Tab,
    starred: &Starred,
    bookmarks: &[(PathBuf, String)],
    open_with: &[AppChoice],
    prefs: &ViewPrefs,
    alt: bool,
    allow_new_window: bool,
    with_views: bool,
) -> PopupCard<'a> {
    let rows = main_rows(menu, tab, starred, bookmarks, open_with, prefs, alt, allow_new_window, with_views);
    let width = menu_ui::natural_width(&rows);
    let natural_h = menu_ui::row_top(&rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    let cap = cap_of(&rows);
    let height = cap.unwrap_or(natural_h);
    let sub_row_y = menu.sub.and_then(|sub| {
        rows.iter()
            .position(|r| matches!(r, Row::Sub { sub: s, .. } if *s == sub))
            .map(|i| (menu_ui::row_top(&rows, i) - menu_ui::metrics::CARD_PAD).max(0.0))
    });
    let element = menu_ui::card_capped(rows, width, menu.hover, cap, Some(Pane::Main.scroll_id()), |h| Message::MenuHover(Pane::Main, h));
    PopupCard { element, width, height, sub_row_y }
}

/// Builds the nested cascade submenu card for its own child Wayland `xdg_popup`.
pub fn popup_sub<'a>(
    sub: Sub,
    sub_hover: Option<u8>,
    tab: &Tab,
    templates: &[Template],
    open_with: &[AppChoice],
) -> (Element<'a, Message>, f32, f32) {
    let rows = sub_rows(sub, tab, templates, open_with);
    let width = menu_ui::natural_width(&rows);
    let natural_h = menu_ui::row_top(&rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    let cap = cap_of(&rows);
    let height = cap.unwrap_or(natural_h);
    let element = menu_ui::card_capped(rows, width, sub_hover, cap, Some(Pane::Sub.scroll_id()), |h| Message::MenuHover(Pane::Sub, h));
    (element, width, height)
}

/// A menu laid out: its cards side by side, and how wide they are.
#[allow(dead_code)]
pub struct Built<'a> {
    pub element: Element<'a, Message>,
    /// The main card's width and height.
    pub width: f32,
    pub height: f32,
    /// Both cards' width, and how far left of the main card the whole starts
    /// (a submenu with no room on the right opens on the left).
    pub total_w: f32,
    pub shift_x: f32,
}

/// `menu` laid out, its submenu in cascade beside its row; `room_right` is
/// the window's width right of the main card's left edge, and `max_h` is the
/// vertical budget below the main card's top so opening a submenu never pushes
/// the main menu upward.
#[allow(clippy::too_many_arguments, dead_code)]
pub fn view<'a>(
    menu: &ContextMenu,
    tab: &Tab,
    starred: &Starred,
    bookmarks: &[(PathBuf, String)],
    templates: &[Template],
    open_with: &[AppChoice],
    prefs: &ViewPrefs,
    alt: bool,
    room_right: f32,
    max_h: f32,
) -> Built<'a> {
    let rows = match menu.kind {
        Kind::Item => item_rows(tab, starred, open_with, menu.sub, true),
        Kind::Empty => empty_rows(tab, menu.sub, alt),
        Kind::Folder => folder_rows(tab, bookmarks, menu.sub, true),
        Kind::View => view_rows(tab, prefs),
    };
    let width = menu_ui::natural_width(&rows);
    let height = menu_ui::row_top(&rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    let sub_at = menu.sub.and_then(|sub| {
        rows.iter().position(|r| matches!(r, Row::Sub { sub: s, .. } if *s == sub)).map(|i| (sub, i))
    });
    let top = sub_at.map(|(_, i)| menu_ui::row_top(&rows, i) - menu_ui::metrics::CARD_PAD);
    let main = crate::float::menu_shadow(
        menu_ui::card(rows, width, menu.hover, |h| Message::MenuHover(Pane::Main, h)),
        menu_ui::metrics::CARD_RADIUS,
    );
    let Some(((sub, _), top)) = sub_at.zip(top) else {
        return Built { element: main, width, height, total_w: width, shift_x: 0.0 };
    };
    let rows = sub_rows(sub, tab, templates, open_with);
    let sub_w = menu_ui::natural_width(&rows);
    let sub_h = menu_ui::row_top(&rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    // Keep the submenu inside the main card's vertical span (or `max_h` when
    // taller) so the combined popover never grows downward and forces libcosmic
    // to shove the main menu upward over the toolbar.
    let sub_cap = (sub_h > max_h).then_some(max_h);
    let eff_sub_h = sub_cap.unwrap_or(sub_h);
    let sub_top = top.min((height - eff_sub_h).max(0.0)).max(0.0);
    let card = crate::float::menu_shadow(
        menu_ui::card_capped(rows, sub_w, menu.sub_hover, sub_cap, None, |h| Message::MenuHover(Pane::Sub, h)),
        menu_ui::metrics::CARD_RADIUS,
    );
    let card: Element<'a, Message> = widget::container(card).padding([sub_top, 0.0, 0.0, 0.0]).into();
    let left = width + sub_w > room_right;
    let cards = if left { vec![card, main] } else { vec![main, card] };
    Built {
        element: widget::row::with_children(cards).align_y(Alignment::Start).into(),
        width,
        height,
        total_w: width + sub_w,
        shift_x: if left { sub_w } else { 0.0 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenus_open_on_click_not_hover() {
        let mut menu = ContextMenu::new(Kind::Empty, Point::ORIGIN);
        // Hovering a submenu row only highlights it; submenu stays closed.
        menu.hover(false, Hover::Enter(4, Some(Sub::SortBy)));
        assert_eq!(menu.hover, Some(4));
        assert_eq!(menu.sub, None);
        // Clicking opens it; hovering another row keeps it open.
        menu.toggle_sub(Sub::SortBy);
        assert_eq!(menu.sub, Some(Sub::SortBy));
        menu.hover(false, Hover::Enter(5, None));
        assert_eq!(menu.sub, Some(Sub::SortBy));
        // Clicking another submenu switches directly to it.
        menu.toggle_sub(Sub::NewDocument);
        assert_eq!(menu.sub, Some(Sub::NewDocument));
        // Clicking the same submenu again closes it.
        menu.toggle_sub(Sub::NewDocument);
        assert_eq!(menu.sub, None);
    }

    #[test]
    fn folder_menus_place_open_in_new_window_right_below_new_tab() {
        use cosmic_files::item::{DirSize, Item, ItemMetadata, ItemState};
        use cosmic_files::location::Location;
        use lume_ui::symbol::sym;

        let dir = std::env::temp_dir();
        let mut tab = Tab::new(1, Location::Path(dir.clone()), View::List);
        let icon = widget::icon::from_name("folder").handle();
        let folder = Item {
            name: "sub".into(),
            is_mount_point: false,
            display_name: "sub".into(),
            metadata: ItemMetadata::Path {
                metadata: std::fs::metadata(&dir).unwrap(),
                children_opt: None,
            },
            hidden: false,
            location_opt: Some(Location::Path(dir.clone())),
            mime: "inode/directory".parse().unwrap(),
            image_dimensions: None,
            icon_handle_grid: icon.clone(),
            icon_handle_list: icon.clone(),
            icon_handle_list_condensed: icon,
            thumbnail_opt: None,
            dir_size: DirSize::NotDirectory,
            state: ItemState::default(),
        };
        tab.scanned(
            crate::tab::Scan {
                tab: 1,
                scan_gen: tab.scan_gen,
                items: vec![folder],
                modified: vec![String::new()],
                modified_full: vec![String::new()],
                free: None,
            },
            crate::viewprefs::Columns::default(),
        );
        tab.click(0, false, false);

        let starred = Starred::new();
        let rows = item_rows(&tab, &starred, &[], None, true);
        let tab_pos = rows
            .iter()
            .position(|r| matches!(r, Row::Action { label, .. } if label == "Open in New Tab"))
            .expect("Open in New Tab present");
        match &rows[tab_pos + 1] {
            Row::Action { label, icon, message, .. } => {
                assert_eq!(label, "Open in New Window");
                assert_eq!(*icon, Some(sym::ARROW_UP_RIGHT_SQUARE));
                assert!(matches!(message, Some(Message::OpenInNewWindow)));
            }
            _ => panic!("expected Open in New Window action right below Open in New Tab"),
        }

        let frows = folder_rows(&tab, &[], None, true);
        let ftab_pos = frows
            .iter()
            .position(|r| matches!(r, Row::Action { label, .. } if label == "Open in New Tab"))
            .expect("Open in New Tab present in folder_rows");
        match &frows[ftab_pos + 1] {
            Row::Action { label, icon, accel, message, .. } => {
                assert_eq!(label, "Open in New Window");
                assert_eq!(*icon, Some(sym::ARROW_UP_RIGHT_SQUARE));
                assert_eq!(*accel, accel::NEW_WINDOW);
                assert!(matches!(message, Some(Message::NewWindow)));
            }
            _ => panic!("expected Open in New Window action right below Open in New Tab"),
        }

        // Portal chooser mode (`allow_new_window = false`) hides Open in New Window.
        let chooser_item = item_rows(&tab, &starred, &[], None, false);
        assert!(
            !chooser_item.iter().any(|r| matches!(r, Row::Action { label, .. } if label == "Open in New Window")),
            "item menu must hide Open in New Window in chooser mode"
        );
        let chooser_folder = folder_rows(&tab, &[], None, false);
        assert!(
            !chooser_folder.iter().any(|r| matches!(r, Row::Action { label, .. } if label == "Open in New Window")),
            "folder menu must hide Open in New Window in chooser mode"
        );
    }
}
