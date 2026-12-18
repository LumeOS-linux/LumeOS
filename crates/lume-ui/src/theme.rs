//! The shell's live look, one way for every lume app: `current()` reads it
//! now, `subscription()` hands a new `Palette` each time it changes. Never
//! build the palette once at start: light/dark flips while apps run.
//!
//! What it follows:
//! - light or dark: libcosmic's own rule, so the palette and libcosmic's
//!   theme (header bar, widgets) never split: the desktop portal's
//!   color-scheme (`org.freedesktop.appearance`) when it has a preference
//!   and the app is built with libcosmic's portal (lume-ui's `xdg-portal`
//!   feature), else COSMIC's mode, `com.system76.CosmicTheme.Mode/v1/is_dark`
//!   (toggle-theme writes it on every flip);
//! - the accent: settings.json `accent` (Theme.accent = Settings.accent),
//!   else the COSMIC theme's;
//! - the shell opacity knob: settings.json `shell_opacity`.
//!
//! Live by inotify on the two folders (a write replaces the file), on a
//! thread asleep at rest: no polling.
//!
//! ```ignore
//! // state: look: Palette = lume_ui::theme::current();
//! // subscription: lume_ui::theme::subscription().map(Message::Look)
//! // update: Message::Look(p) => self.look = p,
//! ```

use std::ffi::OsString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

use cosmic::iced::futures::{SinkExt, StreamExt, channel::mpsc};
use cosmic::iced::{Color, Subscription};

use crate::palette::Palette;

/// What the palette is built from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inputs {
    pub dark: bool,
    pub accent: Color,
    pub shell_opacity: f32,
    pub blur_enabled: bool,
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"))
}

fn mode_dir() -> PathBuf {
    config_home().join("cosmic/com.system76.CosmicTheme.Mode/v1")
}

fn settings_path() -> PathBuf {
    config_home().join("lumeos/settings.json")
}

/// The portal's color-scheme as last heard: 0 none (or no portal), 1 light,
/// 2 dark.
static PORTAL: AtomicU8 = AtomicU8::new(0);

/// libcosmic's rule (`Core::system_is_dark`): the portal's preference, else
/// COSMIC's mode file (RON `true`/`false`), else the active theme's.
pub fn is_dark() -> bool {
    match PORTAL.load(Ordering::Relaxed) {
        1 => return false,
        2 => return true,
        _ => {}
    }
    match std::fs::read_to_string(mode_dir().join("is_dark")).map(|s| s.trim().to_string()) {
        Ok(s) if s == "true" => true,
        Ok(s) if s == "false" => false,
        _ => cosmic::theme::active().cosmic().is_dark,
    }
}

/// `#rrggbb` (or `#rgb`) to a colour.
fn parse_hex(s: &str) -> Option<Color> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let v = |i: usize, n: usize| u8::from_str_radix(h.get(i..i + n)?, 16).ok();
    match h.len() {
        6 => Some(Color::from_rgb8(v(0, 2)?, v(2, 2)?, v(4, 2)?)),
        3 => Some(Color::from_rgb8(v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17)),
        _ => None,
    }
}

/// settings.json, parsed (None if missing or broken).
pub(crate) fn settings() -> Option<serde_json::Value> {
    std::fs::read_to_string(settings_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok())
}

/// The inputs now.
pub fn read() -> Inputs {
    let settings = settings();
    let accent = settings
        .as_ref()
        .and_then(|v| parse_hex(v.get("accent")?.as_str()?))
        .unwrap_or_else(|| cosmic::theme::active().cosmic().accent_color().into());
    let shell_opacity =
        settings.as_ref().and_then(|v| v.get("shell_opacity")?.as_f64()).map_or(1.0, |o| o.clamp(0.5, 1.0) as f32);
    let blur_enabled = settings.as_ref().and_then(|v| v.get("blur_enabled")?.as_bool()).unwrap_or(false);
    Inputs { dark: is_dark(), accent, shell_opacity, blur_enabled }
}

/// The palette now.
pub fn current() -> Palette {
    let i = read();
    Palette::new_with_blur(i.dark, i.accent, i.shell_opacity, i.blur_enabled)
}

/// The palette at start and on every change of mode, portal color-scheme,
/// accent or opacity.
pub fn subscription() -> Subscription<Palette> {
    Subscription::batch([
        Subscription::run(stream),
        #[cfg(feature = "xdg-portal")]
        cosmic::theme::portal::desktop_settings().filter_map(portal_changed),
    ])
}

/// The portal's settings: a color-scheme updates the palette. libcosmic
/// listens to the same signal and takes the same branch.
#[cfg(feature = "xdg-portal")]
fn portal_changed(event: cosmic::theme::portal::Desktop) -> Option<Palette> {
    use ashpd::desktop::settings::ColorScheme;
    let cosmic::theme::portal::Desktop::ColorScheme(scheme) = event else { return None };
    let value = match scheme {
        ColorScheme::NoPreference => 0,
        ColorScheme::PreferLight => 1,
        ColorScheme::PreferDark => 2,
    };
    PORTAL.store(value, Ordering::Relaxed);
    Some(current())
}

fn stream() -> impl cosmic::iced::futures::Stream<Item = Palette> {
    cosmic::iced::stream::channel(4, async |mut out| {
        let mut last = current();
        let mut last_scale = crate::saved_text_scale();
        if let Some(s) = last_scale {
            crate::text::set_scale(s);
            cosmic::font::set_text_scale(s * 13.0 / 14.0);
        }
        if out.send(last).await.is_err() {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let spawned = std::thread::Builder::new().name("lume-theme-watch".into()).spawn(move || {
            if let Err(e) = watch(&tx) {
                log::warn!("lume-ui theme: not watched ({e}); the palette stays as read");
            }
        });
        if spawned.is_err() {
            return;
        }
        while rx.next().await.is_some() {
            // A burst (write, rename) comes as one change.
            while rx.try_recv().is_ok() {}
            let scale_now = crate::saved_text_scale();
            let scale_changed = scale_now != last_scale;
            if scale_changed {
                last_scale = scale_now;
                let s = scale_now.unwrap_or(1.0);
                crate::text::set_scale(s);
                cosmic::font::set_text_scale(s * 13.0 / 14.0);
            }
            let now = current();
            if now != last || scale_changed {
                last = now;
                if out.send(now).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// Blocks on inotify over the mode folder and the settings folder; sends a
/// tick when one of the two files changes. Returns when the receiver is gone.
fn watch(tx: &mpsc::UnboundedSender<()>) -> std::io::Result<()> {
    use rustix::fs::inotify;
    let mode = mode_dir();
    let settings = settings_path();
    let settings_dir = settings.parent().map(PathBuf::from).unwrap_or_default();
    let wanted: [(PathBuf, OsString); 2] = [
        (mode.clone(), OsString::from("is_dark")),
        (settings_dir.clone(), settings.file_name().map(|n| n.to_os_string()).unwrap_or_default()),
    ];
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC)?;
    let mut wds = Vec::new();
    for (dir, name) in &wanted {
        std::fs::create_dir_all(dir)?;
        let wd = inotify::add_watch(
            &fd,
            dir.as_path(),
            inotify::WatchFlags::CLOSE_WRITE
                | inotify::WatchFlags::MOVED_TO
                | inotify::WatchFlags::CREATE
                | inotify::WatchFlags::DELETE,
        )?;
        wds.push((wd, name.clone()));
    }
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        let mut reader = inotify::Reader::new(&fd, &mut buf);
        let mut hit = false;
        loop {
            match reader.next() {
                Ok(event) => {
                    let wd = event.wd();
                    if let Some(name) = event.file_name()
                        && wds.iter().any(|(w, n)| *w == wd && name.to_bytes() == n.as_bytes())
                    {
                        hit = true;
                    }
                    if reader.is_buffer_empty() {
                        break;
                    }
                }
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        if hit && tx.unbounded_send(()).is_err() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex() {
        assert_eq!(parse_hex("#3E86BE"), Some(Color::from_rgb8(0x3E, 0x86, 0xBE)));
        assert_eq!(parse_hex("#fff"), Some(Color::WHITE));
        assert_eq!(parse_hex("3E86BE"), None);
        assert_eq!(parse_hex("#3E86B"), None);
        // Multi-byte UTF-8 strings with byte length 3 or 6 must return None without panicking.
        assert_eq!(parse_hex("#ééé"), None);
        assert_eq!(parse_hex("#😀ab"), None);
        assert_eq!(parse_hex("#éa"), None);
        assert_eq!(parse_hex("#🚀"), None);
    }
}
