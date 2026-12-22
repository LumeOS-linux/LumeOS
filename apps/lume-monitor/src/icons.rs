//! The apps' icons, looked for off the interface's thread: a theme's folders
//! are many, and a first opening asks for some fifty at once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use cosmic::iced::font::Weight;
use cosmic::iced::{Color, Length};
use cosmic::widget::{container, image, svg};
use cosmic::{Element, iced};
use lume_shell_core::procmon::GroupKind;
use lume_shell_core::proctable::{Link, Sample};
use lume_ui::symbol::{Symbol, sym};

use crate::table::Mark;
use crate::text;

#[derive(Debug, Clone)]
enum Icon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

/// None: looked for, and there is none (or not yet).
#[derive(Debug, Default)]
pub struct Icons(HashMap<Arc<str>, Option<Icon>>);

pub type Found = Vec<(Arc<str>, Option<PathBuf>)>;

impl Icons {
    /// The apps of a reading not looked for yet. They count as looked for
    /// from now on.
    pub fn missing(&mut self, sample: &Sample) -> Vec<Arc<str>> {
        let mut out = Vec::new();
        for app in sample.groups.iter().filter_map(|g| g.icon.as_ref()) {
            if !self.0.contains_key(app) {
                self.0.insert(app.clone(), None);
                out.push(app.clone());
            }
        }
        out
    }

    pub fn put(&mut self, found: Found) {
        for (app, path) in found {
            let icon = path.map(|p| {
                if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
                    Icon::Svg(svg::Handle::from_path(p))
                } else {
                    Icon::Raster(image::Handle::from_path(p))
                }
            });
            self.0.insert(app, icon);
        }
    }

    /// The mark before a name, in a `size` square.
    pub fn view<'a, M: 'a>(&self, mark: &Mark, size: f32, color: Color) -> Element<'a, M> {
        let glyph = match mark {
            Mark::None => return cosmic::widget::Space::new().width(size).height(size).into(),
            Mark::App(app, kind) => match app.as_ref().and_then(|a| self.0.get(a)) {
                Some(Some(Icon::Svg(h))) => return svg(h.clone()).width(size).height(size).into(),
                Some(Some(Icon::Raster(h))) => return image(h.clone()).width(size).height(size).into(),
                _ => glyph_of(*kind),
            },
            Mark::Link(Link::Wifi) => sym::WIFI,
            Mark::Link(_) => sym::NETWORK,
        };
        container(text::glyph(glyph, size * 0.72, Weight::Medium, color))
            .center_x(Length::Fixed(size))
            .center_y(Length::Fixed(size))
            .class(iced_clear())
            .into()
    }
}

fn iced_clear() -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(|_| iced::widget::container::Style::default()))
}

/// The files, from the theme. Blocks: for a thread of its own.
pub fn find(apps: Vec<Arc<str>>) -> Found {
    apps.into_iter()
        .map(|app| {
            // The theme's any-program icon says less than the kind's glyph.
            let path = lume_shell_core::icons::for_class(&app)
                .filter(|p| p.file_stem().is_none_or(|s| s != "application-x-executable"));
            (app, path)
        })
        .collect()
}

fn glyph_of(kind: GroupKind) -> Symbol {
    match kind {
        GroupKind::Terminal | GroupKind::Job => sym::GREATERTHAN_SQUARE,
        GroupKind::Service => sym::GEARSHAPE,
        GroupKind::Kernel => sym::CPU,
        GroupKind::Session | GroupKind::Shell => sym::DESKTOPCOMPUTER,
        GroupKind::App | GroupKind::Other => sym::APP,
    }
}
