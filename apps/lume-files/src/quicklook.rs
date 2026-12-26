// SPDX-License-Identifier: GPL-3.0-only
//! The Finder's Quick Look: Space (or the menus' Quick Look) shows the
//! item under the keyboard cursor large, over the window; ↑/↓/←/→ move
//! the cursor and the preview follows; Space or Escape closes it.
//!
//! The preview is COSMIC Files' own (`ItemThumbnail::new` at 1024 px, the
//! freedesktop xx-large size, cached as every thumbnail is): images and
//! SVGs drawn, text files' first lines, and whatever the installed
//! thumbnailers make (PDFs, videos, fonts…). Anything else, and folders,
//! show their icon with what Get Info's first lines say.
//!
//! The card's look is PROVISIONAL (the Gemini session's to give): a plain
//! dialog card, `SIZE` of the window.

use std::path::PathBuf;

use cosmic::iced::{Alignment, ContentFit, Length, Size};
use cosmic::{Element, widget};
use cosmic_files::item::{Item, ItemThumbnail};

use crate::Message;
use crate::look;

/// PROVISIONAL: the card's share of the window, each way.
pub const SIZE: f32 = 0.72;

/// When, ms after a preview is made, a frame is asked for so that the
/// renderer answers its image's allocation (it does in a frame, and with
/// the window at rest none comes). A handful, then nothing: no polling.
pub const FRAME_NUDGES: [u64; 5] = [16, 60, 150, 400, 1000];

/// The preview's size, px (freedesktop's xx-large).
const PREVIEW_PX: u32 = 1024;

/// How much of a text file the preview shows, characters.
const TEXT_MAX: usize = 16 * 1024;

/// What the preview shows.
#[derive(Clone)]
pub enum Preview {
    Loading,
    Image(widget::image::Handle),
    Svg(widget::svg::Handle),
    Text(String),
    /// No preview: the item's icon.
    Icon,
}

impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Loading => "Loading",
            Self::Image(_) => "Image",
            Self::Svg(_) => "Svg",
            Self::Text(_) => "Text",
            Self::Icon => "Icon",
        })
    }
}

impl Preview {
    fn from(thumbnail: ItemThumbnail) -> Self {
        match thumbnail {
            ItemThumbnail::Image(handle, _) => Self::Image(handle),
            ItemThumbnail::Svg(handle) => Self::Svg(handle),
            ItemThumbnail::Text(content) => {
                let mut text = content.text();
                if let Some((cut, _)) = text.char_indices().nth(TEXT_MAX) {
                    text.truncate(cut);
                }
                Self::Text(text)
            }
            ItemThumbnail::NotImage => Self::Icon,
        }
    }
}

/// The item looked at.
pub struct QuickLook {
    pub item: Item,
    pub preview: Preview,
    /// The preview's image held on the GPU: iced 0.14 decodes and uploads
    /// images on its own threads, and an image first drawn from a handle
    /// showed only when something else asked for a frame (the card stayed
    /// empty). Allocated first, it is drawn in the next frame, and the
    /// allocation's answer is the message that asks for it.
    pub allocation: Option<cosmic::iced::runtime::image::Allocation>,
    /// Its default app's name, for "Open with …".
    pub app: Option<String>,
}

impl QuickLook {
    pub fn new(item: Item, app: Option<String>) -> Self {
        Self { item, preview: Preview::Loading, allocation: None, app }
    }

    pub fn path(&self) -> Option<&PathBuf> {
        self.item.path_opt()
    }

    /// The preview made off the UI thread.
    pub fn load(&self) -> cosmic::app::Task<Message> {
        let Some(path) = self.path().cloned() else {
            return cosmic::app::Task::none();
        };
        if self.item.metadata.is_dir() {
            return cosmic::task::message(Message::QuickLookReady(path, Preview::Icon));
        }
        let (metadata, mime) = (self.item.metadata.clone(), self.item.mime.clone());
        cosmic::task::future(async move {
            let p = path.clone();
            let preview = tokio::task::spawn_blocking(move || {
                // The thumbnails' own budget, for one job.
                let cfg = cosmic_files::config::ThumbCfg::default();
                let (mem, size) = (u64::from(cfg.max_mem_mb.get()), u64::from(cfg.max_size_mb.get()));
                Preview::from(ItemThumbnail::new(&p, metadata, mime, PREVIEW_PX, mem, 1, size))
            })
            .await
            .unwrap_or(Preview::Icon);
            Message::QuickLookReady(path, preview)
        })
    }

    /// The card, for a window `window` big.
    pub fn view(&self, window: Size, scale: f32) -> Element<'_, Message> {
        let (w, h) = ((window.width * SIZE).max(320.0), (window.height * SIZE).max(240.0));
        let item = &self.item;
        let title = lume_ui::text::headline(item.display_name.as_str())
            .wrapping(cosmic::iced::advanced::text::Wrapping::None)
            .width(Length::Fill);
        // The new look closes at the right, as its windows do.
        let new = look::nevoa();
        let mut head = widget::row::with_capacity(3).spacing(10).align_y(Alignment::Center);
        head = if new {
            head.push(widget::container(title).padding([0.0, 0.0, 0.0, HEAD_PAD]))
        } else {
            head.push(apple_close_button(Message::QuickLook)).push(title)
        };
        if !item.metadata.is_dir()
            && let Some(app) = &self.app
        {
            head = head.push(look::button(format!("Open with {app}"), look::Act::Plain, Some(Message::QuickLookOpen)));
        }
        if new {
            head = head.push(look::close_button(Message::QuickLook));
        }
        let body: Element<'_, Message> = match &self.preview {
            // Drawn once on the GPU (see `allocation`): until then the
            // icon, so that its arrival changes what is drawn.
            Preview::Image(handle) if self.allocation.is_some() => widget::image(handle.clone())
                .content_fit(ContentFit::Contain)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            Preview::Svg(handle) => widget::svg(handle.clone())
                .content_fit(ContentFit::Contain)
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
            Preview::Text(text) => lume_ui::scroll::thin(
                widget::container(lume_ui::text::mono(text.as_str(), lume_ui::text::Style::Callout))
                    .width(Length::Fill)
                    .padding([4.0, 8.0]),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            Preview::Loading | Preview::Icon | Preview::Image(_) => {
                let icon = crate::icons::item(item, 128, 128.0, scale, &item.icon_handle_grid, true);
                widget::container(icon).center(Length::Fill).into()
            }
        };
        let foot = lume_ui::text::subheadline(info(item))
            .wrapping(cosmic::iced::advanced::text::Wrapping::None)
            .class(cosmic::style::Text::Custom(crate::look::dim));
        let foot = widget::container(foot).padding([0.0, 0.0, 0.0, if new { HEAD_PAD } else { 0.0 }]);
        let content = widget::column::with_capacity(3)
            .push(head)
            .push(body)
            .push(foot)
            .spacing(10)
            .padding(14)
            .height(h);
        crate::ops::dialog_card_bare(content.into(), w)
    }
}

/// The title's and the foot's inset, in the new look.
const HEAD_PAD: f32 = 4.0;

/// macOS Apple red traffic-light close button (`#F4726A`, 14 px circle,
/// bold `#4A1210` `×` revealed on hover), matching `lume_ui::lights` and `hyprbars.lua`.
fn apple_close_button<'a>(on_press: Message) -> Element<'a, Message> {
    use cosmic::iced::{Background, Color};
    let fill = Color::from_rgb8(0xF4, 0x72, 0x6A);
    let fill_pressed = Color::from_rgb8(0xD9, 0x58, 0x50);
    let glyph_c = Color::from_rgb8(0x4A, 0x12, 0x10);
    let rim = Color { a: lume_ui::tokens::lights::EDGE, ..Color::BLACK };
    let size = lume_ui::tokens::lights::SIZE;
    let glyph = widget::container(lume_ui::symbol::symbol(
        lume_ui::symbol::sym::XMARK,
        lume_ui::tokens::lights::GLYPH,
        cosmic::iced::font::Weight::Bold,
    ))
    .width(size)
    .height(size)
    .center_x(size)
    .center_y(size);
    let button = widget::button::custom(glyph)
        .width(size)
        .height(size)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(fill));
                s.border_radius = (size / 2.0).into();
                s.border_width = lume_ui::tokens::lights::EDGE_W;
                s.border_color = rim;
                s.text_color = Some(Color::TRANSPARENT);
                s
            }),
            disabled: Box::new(move |_| widget::button::Style::new()),
            hovered: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(fill));
                s.border_radius = (size / 2.0).into();
                s.border_width = lume_ui::tokens::lights::EDGE_W;
                s.border_color = rim;
                s.text_color = Some(glyph_c);
                s
            }),
            pressed: Box::new(move |_, _| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(fill_pressed));
                s.border_radius = (size / 2.0).into();
                s.border_width = lume_ui::tokens::lights::EDGE_W;
                s.border_color = rim;
                s.text_color = Some(glyph_c);
                s
            }),
        })
        .on_press(on_press);
    lume_ui::told::called("Close", button)
}

/// Kind, size and date, as Get Info's first lines.
fn info(item: &Item) -> String {
    let mut parts = vec![crate::tab::item_type_label(item).into_owned()];
    if !item.metadata.is_dir() {
        parts.push(crate::units::size(crate::tab::item_size_key(item)));
    }
    if let Some(modified) = item.metadata.modified() {
        parts.push(format!("Modified {}", crate::dates::full(modified)));
    }
    parts.join(" · ")
}
