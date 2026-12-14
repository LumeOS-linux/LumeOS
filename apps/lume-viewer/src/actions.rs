// SPDX-License-Identifier: GPL-3.0-only
//! Actions on the current image: copy to the clipboard, set as wallpaper
//! (via the shell's `wallpaper.sh save`), move to the trash (with an Undo
//! toast), and the single-slot toast overlay.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use cosmic::app::Task;
use cosmic::iced::font::Weight;
use cosmic::iced::{Alignment, Background, Border, Shadow, Subscription, Vector, clipboard};
use cosmic::{Element, widget};
use lume_ui::symbol::{sym, symbol};
use image::{DynamicImage, ImageFormat};
use viewer_core::{ClipboardImage, image_mime_type};

use crate::App;
use crate::view::ViewerLook;

/// Auto-dismiss delay for plain toasts.
const TOAST_SHORT: Duration = Duration::from_secs(5);
/// Auto-dismiss delay for toasts that carry an Undo action.
const TOAST_UNDO: Duration = Duration::from_secs(8);

/// Where a trashed file lived in the current folder, so Undo puts it back.
#[derive(Clone, Debug)]
pub struct Trashed {
    path: PathBuf,
    dir: PathBuf,
    index: usize,
}

#[derive(Clone, Debug)]
pub enum Message {
    Copy,
    CopyReady(Result<Arc<ClipboardImage>, String>),
    SetWallpaper,
    WallpaperDone(Result<(), String>),
    Trash,
    Trashed { path: PathBuf, dir: PathBuf, result: Result<(), String> },
    Undo,
    Restored { trashed: Trashed, result: Result<(), String> },
    Dismiss,
    Expire(u64),
}

struct Toast {
    text: String,
    undo: Option<Trashed>,
}

#[derive(Default)]
pub struct State {
    toast: Option<Toast>,
    /// Bumped on every toast so an older timeout never clears a newer toast.
    generation: u64,
    /// Files currently being trashed, to ignore duplicate Delete presses.
    trashing: HashSet<PathBuf>,
}

impl State {
    fn show_toast(&mut self, text: String, undo: Option<Trashed>) -> Task<crate::Message> {
        let delay = if undo.is_some() { TOAST_UNDO } else { TOAST_SHORT };
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.toast = Some(Toast { text, undo });
        // One-shot sleep task: no periodic timer and zero idle wakeups.
        cosmic::task::future(async move {
            tokio::time::sleep(delay).await;
            crate::Message::Actions(Message::Expire(generation))
        })
    }
}

pub fn update(app: &mut App, msg: Message) -> Task<crate::Message> {
    match msg {
        Message::Copy => return copy(app),
        Message::CopyReady(Ok(clip)) => {
            let clip = Arc::try_unwrap(clip).unwrap_or_else(|c| (*c).clone());
            let write = clipboard::write_data(clip);
            let toast = app.actions.show_toast("Image copied".to_string(), None);
            return Task::batch([write, toast]);
        }
        Message::CopyReady(Err(err)) => {
            log::warn!("copy image: {err}");
            return app.actions.show_toast("Could not copy image".to_string(), None);
        }
        Message::SetWallpaper => return set_wallpaper(app),
        Message::WallpaperDone(Ok(())) => {
            return app.actions.show_toast("Wallpaper set".to_string(), None);
        }
        Message::WallpaperDone(Err(err)) => {
            log::warn!("set wallpaper: {err}");
            return app.actions.show_toast("Could not set the wallpaper".to_string(), None);
        }
        Message::Trash => return trash_current(app),
        Message::Trashed { path, dir, result } => {
            app.actions.trashing.remove(&path);
            match result {
                Ok(()) => return on_trashed(app, path, dir),
                Err(err) => {
                    log::warn!("move to trash {}: {err}", path.display());
                    let name = crate::file_name(&path);
                    return app.actions.show_toast(format!("Could not move “{name}” to trash"), None);
                }
            }
        }
        Message::Undo => return undo(app),
        Message::Restored { trashed, result } => match result {
            Ok(()) => {
                if app.nav.dir() == Some(trashed.dir.as_path()) {
                    let mut images = app.nav.images().to_vec();
                    if !images.contains(&trashed.path) {
                        let at = trashed.index.min(images.len());
                        images.insert(at, trashed.path.clone());
                    }
                    app.nav.set_images(trashed.dir, images, Some(trashed.path.as_path()));
                    return app.show_current();
                }
                return app.open(trashed.path);
            }
            Err(err) => {
                log::warn!("restore from trash {}: {err}", trashed.path.display());
                let name = crate::file_name(&trashed.path);
                return app.actions.show_toast(format!("Could not restore “{name}”"), None);
            }
        },
        Message::Dismiss => app.actions.toast = None,
        Message::Expire(generation) => {
            if app.actions.generation == generation {
                app.actions.toast = None;
            }
        }
    }
    Task::none()
}

/// Timers of the toast are one-shot tasks, so no subscription is needed.
pub fn subscription(_state: &State) -> Subscription<crate::Message> {
    Subscription::none()
}

/// The floating LumeOS pill toast over the stage, if any.
pub fn toast(state: &State, look: ViewerLook) -> Option<Element<'_, crate::Message>> {
    let toast = state.toast.as_ref()?;
    let mut row = widget::row::with_capacity(3)
        .push(
            widget::text(&toast.text)
                .size(lume_ui::text::px(13.0))
                .font(cosmic::font::Font { weight: Weight::Medium, ..cosmic::font::default() })
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .spacing(10)
        .align_y(Alignment::Center);
    if toast.undo.is_some() {
        let undo_bg = look.accent_fill();
        let undo = widget::button::custom(
            widget::text("Undo")
                .size(lume_ui::text::px(12.5))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.accent)),
        )
        .padding([4, 10])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(undo_bg));
                st.border_radius = 9.0.into();
                st
            }),
            disabled: Box::new(|_| widget::button::Style::new()),
            hovered: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(undo_bg));
                st.border_radius = 9.0.into();
                st
            }),
            pressed: Box::new(move |_, _| {
                let mut st = widget::button::Style::new();
                st.background = Some(Background::Color(look.pressed_bg));
                st.border_radius = 9.0.into();
                st
            }),
        })
        .on_press(crate::Message::Actions(Message::Undo));
        row = row.push(undo);
    }
    let dismiss = widget::button::custom(
        widget::container(symbol(sym::XMARK, 10.5, Weight::Semibold).class(cosmic::style::Text::Color(look.fg_subtle)))
            .width(24)
            .height(24)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(|_, _| widget::button::Style::new()),
        disabled: Box::new(|_| widget::button::Style::new()),
        hovered: Box::new(move |_, _| {
            let mut st = widget::button::Style::new();
            st.background = Some(Background::Color(look.hover_bg));
            st.border_radius = 12.0.into();
            st
        }),
        pressed: Box::new(move |_, _| {
            let mut st = widget::button::Style::new();
            st.background = Some(Background::Color(look.pressed_bg));
            st.border_radius = 12.0.into();
            st
        }),
    })
    .on_press(crate::Message::Actions(Message::Dismiss));
    row = row.push(dismiss);
    let card = widget::container(row)
        .padding([7.0, 8.0, 7.0, 14.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(look.card_bg)),
            border: Border { radius: 14.0.into(), width: 1.0, color: look.pill_edge },
            shadow: Shadow { color: look.shadow, offset: Vector::new(0.0, 6.0), blur_radius: 18.0 },
            ..Default::default()
        })));
    // Keep clicks on the toast card from reaching the stage underneath.
    Some(widget::mouse_area(card).on_press(crate::Message::Nop).into())
}

fn copy(app: &App) -> Task<crate::Message> {
    if app.error.is_some() {
        return Task::none();
    }
    let Some(path) = app.current().cloned() else { return Task::none() };
    let mime = path.extension().and_then(|ext| ext.to_str()).and_then(image_mime_type);
    if let Some(mime) = mime {
        // Known image format: copy the original file bytes without re-encoding.
        return cosmic::task::future(async move {
            let result = tokio::task::spawn_blocking(move || {
                std::fs::read(&path)
                    .map(|data| Arc::new(ClipboardImage { data, mime: mime.to_string() }))
                    .map_err(|e| format!("{}: {e}", path.display()))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            crate::Message::Actions(Message::CopyReady(result))
        });
    }
    // Unknown extension: encode the decoded working image as PNG off the UI thread.
    let Some(image) = app.viewport.working_image().cloned() else { return Task::none() };
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || {
            encode_png(&image).map(|data| Arc::new(ClipboardImage { data, mime: "image/png".to_string() }))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        crate::Message::Actions(Message::CopyReady(result))
    })
}

fn encode_png(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    if image.write_to(&mut Cursor::new(&mut data), ImageFormat::Png).is_ok() {
        return Ok(data);
    }
    // Float formats (e.g. HDR) cannot be encoded directly as PNG.
    data.clear();
    DynamicImage::ImageRgba8(image.to_rgba8())
        .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(data)
}

fn set_wallpaper(app: &App) -> Task<crate::Message> {
    if app.error.is_some() {
        return Task::none();
    }
    let Some(path) = app.current().cloned() else { return Task::none() };
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || run_wallpaper_script(&path))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        crate::Message::Actions(Message::WallpaperDone(result))
    })
}

fn run_wallpaper_script(path: &Path) -> Result<(), String> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".to_string())?;
    let script = home.join(".config/hypr/scripts/wallpaper.sh");
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    // No mode argument: the script keeps the current wallpaper mode.
    let output = Command::new(&script)
        .arg("save")
        .arg(&abs)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", script.display()))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() { format!("exited with {}", output.status) } else { stderr })
    }
}

fn trash_current(app: &mut App) -> Task<crate::Message> {
    let Some(path) = app.current().cloned() else { return Task::none() };
    if !app.actions.trashing.insert(path.clone()) {
        return Task::none();
    }
    let dir = app
        .nav
        .dir()
        .map(Path::to_path_buf)
        .or_else(|| path.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    let target = path.clone();
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || trash::delete(&target).map_err(|e| e.to_string()))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        crate::Message::Actions(Message::Trashed { path, dir, result })
    })
}

fn on_trashed(app: &mut App, path: PathBuf, dir: PathBuf) -> Task<crate::Message> {
    app.cache.remove_full(&path);
    app.cache.clear_pending(&path);
    let was_current = app.current() == Some(&path);
    let keep = app.current().cloned();
    let mut images = app.nav.images().to_vec();
    let removed_at = images.iter().position(|p| p == &path);
    let show = if let Some(pos) = removed_at {
        images.remove(pos);
        // Show the next image, or the previous one if this was the last.
        let select = if was_current {
            if images.is_empty() {
                None
            } else if pos < images.len() {
                Some(images[pos].clone())
            } else {
                Some(images[images.len() - 1].clone())
            }
        } else {
            keep
        };
        let nav_dir = app.nav.dir().map(Path::to_path_buf).unwrap_or_else(|| dir.clone());
        app.nav.set_images(nav_dir, images, select.as_deref());
        if was_current {
            if select.is_none() {
                app.error = None;
                app.turns = 0;
                app.canvas_cache.clear();
            }
            app.show_current()
        } else {
            Task::none()
        }
    } else {
        Task::none()
    };
    let name = crate::file_name(&path);
    let trashed = Trashed { path, dir, index: removed_at.unwrap_or(0) };
    let toast = app.actions.show_toast(format!("“{name}” moved to trash"), Some(trashed));
    Task::batch([show, toast])
}

fn undo(app: &mut App) -> Task<crate::Message> {
    let Some(trashed) = app.actions.toast.take().and_then(|t| t.undo) else {
        return Task::none();
    };
    let target = trashed.path.clone();
    cosmic::task::future(async move {
        let result = tokio::task::spawn_blocking(move || restore_from_trash(&target))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        crate::Message::Actions(Message::Restored { trashed, result })
    })
}

fn restore_from_trash(path: &Path) -> Result<(), String> {
    // FreeDesktop trash records the canonical parent directory in `.trashinfo`.
    let canonical = path
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .and_then(|dir| path.file_name().map(|name| dir.join(name)));
    let item = trash::os_limited::list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|item| {
            let orig = item.original_path();
            orig == path || canonical.as_deref() == Some(orig.as_path())
        })
        .max_by_key(|item| item.time_deleted)
        .ok_or_else(|| "item is no longer in the trash".to_string())?;
    trash::os_limited::restore_all([item]).map_err(|e| e.to_string())
}
