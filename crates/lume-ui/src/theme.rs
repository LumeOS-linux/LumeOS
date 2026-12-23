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
//! - the accent: settings.json `accent`, else the token's;
//! - the shell opacity knob: settings.json `shell_opacity`;
//! - the popups' material (F70): settings.json `popup_transparency`, with
//!   `blur_enabled` (without blur lume-comp has no glass for it), and only
//!   when the running lume-comp has it (`tone::material_confirmed`);
//! - the tokens tried out live: `[tokens]` of tuning.toml ([`crate::tokens`]).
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
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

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
    /// How opaque a popup's card is while the popups' material is on (Settings > Appearance >
    /// Popup transparency, and Blur on); None: off.
    pub popup_opacity: Option<f32>,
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

/// The accent the user chose (settings.json `accent`), or the token's.
pub fn accent(chosen: Option<&str>, dark: bool) -> Color {
    crate::tokens::color(lume_tokens::accent(chosen, dark))
}

/// settings.json, parsed (None if missing or broken).
pub fn settings() -> Option<serde_json::Value> {
    std::fs::read_to_string(settings_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok())
}

/// The inputs now.
pub fn read() -> Inputs {
    crate::tokens::start();
    // So that `strings` on any program says which tokens it was built with.
    std::hint::black_box(lume_tokens::values::STAMP);
    let settings = settings();
    let dark = is_dark();
    let accent = accent(settings.as_ref().and_then(|v| v.get("accent")?.as_str()), dark);
    let shell_opacity =
        settings.as_ref().and_then(|v| v.get("shell_opacity")?.as_f64()).map_or(crate::tokens::shell::OPACITY, |o| o.clamp(0.5, 1.0) as f32);
    let blur_enabled = settings.as_ref().and_then(|v| v.get("blur_enabled")?.as_bool()).unwrap_or(false);
    // Only where lume-comp says it has the material (B3 of R-F70): an older
    // one would take the clear card for a shadow and leave it without glass.
    let popup_opacity =
        crate::tone::popup_opacity(settings.as_ref().and_then(|s| s.get(crate::palette::POPUP_TRANSPARENCY_KEY)), blur_enabled);
    Inputs { dark, accent, shell_opacity, blur_enabled, popup_opacity }
}

/// The palette now.
pub fn current() -> Palette {
    let i = read();
    Palette::new_with_blur(i.dark, i.accent, i.shell_opacity, i.blur_enabled).with_popup_material(i.popup_opacity)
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
    stream_watching(mode_dir(), settings_path())
}

/// For the tests: the palettes that these two files, and the tuning.toml
/// beside the second, make.
#[doc(hidden)]
pub fn stream_watching(mode: PathBuf, settings: PathBuf) -> impl cosmic::iced::futures::Stream<Item = Palette> {
    let tuning = settings.with_file_name("tuning.toml");
    cosmic::iced::stream::channel(4, async move |mut out| {
        let mut last = current();
        let mut last_scale = crate::saved_text_scale();
        if let Some(s) = last_scale {
            crate::text::set_scale(s);
            cosmic::font::set_text_scale(s * 13.0 / 14.0);
        }
        if out.send(last).await.is_err() {
            return;
        }
        let (wake_tx, wake_rx) = match UnixStream::pair() {
            Ok(pair) => pair,
            Err(e) => {
                log::warn!("lume-ui theme: wake socket failed ({e}); the palette stays as read");
                return;
            }
        };
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let spawned = std::thread::Builder::new().name("lume-theme-watch".into()).spawn(move || {
            if let Err(e) = watch(&mode, &settings, &tx, wake_rx) {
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
            // A new set makes another palette, even with the same colours.
            crate::tokens::refresh(&tuning);
            crate::tone::ask_anew();
            // The app's sidebar follows it too, without a watch of its own.
            let sidebar_changed = crate::sidebar::is_outdated();
            let now = current();
            if now != last || scale_changed || sidebar_changed {
                last = now;
                if out.send(now).await.is_err() {
                    return;
                }
            }
        }
        // Keep wake_tx alive across the loop so dropping the stream closes the
        // peer and wakes poll() immediately.
        drop(wake_tx);
    })
}

/// lume-comp reads settings.json by itself, maybe after this program: what it
/// says of its glass is asked once more when it has had the time to.
const LUME_COMP_READS: Duration = Duration::from_secs(1);

/// Made by a link, symbolic or not: nobody is writing it.
fn is_link(file: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(file).is_ok_and(|m| m.is_symlink() || m.nlink() > 1)
}

/// Blocks on inotify over the mode folder and the settings folder; sends a
/// tick when one of the two files changes, and one more [`LUME_COMP_READS`]
/// after the last of them. Returns as soon as the stream drops (`wake` closes)
/// or the receiver is gone.
fn watch(mode: &Path, settings: &Path, tx: &mpsc::UnboundedSender<()>, wake: UnixStream) -> std::io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify;
    let settings_dir = settings.parent().map(PathBuf::from).unwrap_or_default();
    let wanted: [(PathBuf, OsString); 3] = [
        (mode.to_path_buf(), OsString::from("is_dark")),
        (settings_dir.clone(), OsString::from("tuning.toml")),
        (settings_dir, settings.file_name().map(|n| n.to_os_string()).unwrap_or_default()),
    ];
    let fd = inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
    let mut wds = Vec::new();
    for (dir, name) in &wanted {
        std::fs::create_dir_all(dir)?;
        let wd = inotify::add_watch(
            &fd,
            dir.as_path(),
            inotify::WatchFlags::CLOSE_WRITE
                | inotify::WatchFlags::MOVED_TO
                | inotify::WatchFlags::MOVED_FROM
                | inotify::WatchFlags::CREATE
                | inotify::WatchFlags::DELETE,
        )?;
        wds.push((wd, dir.join(name)));
    }
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mut again: Option<Instant> = None;
    loop {
        if tx.is_closed() {
            return Ok(());
        }
        let (ino_revents, wake_revents) = {
            let mut fds = [
                PollFd::new(&fd, PollFlags::IN),
                PollFd::new(&wake, PollFlags::IN),
            ];
            let left = again.map(|at| at.saturating_duration_since(Instant::now()));
            // A second at most: it fits.
            let left = left.map(|left| Timespec { tv_sec: left.as_secs() as _, tv_nsec: left.subsec_nanos() as _ });
            match poll(&mut fds, left.as_ref()) {
                Ok(_) => (fds[0].revents(), fds[1].revents()),
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        if !wake_revents.is_empty() || tx.is_closed() {
            return Ok(());
        }
        if ino_revents.intersects(PollFlags::ERR | PollFlags::NVAL) {
            return Ok(());
        }
        if again.is_some_and(|at| at <= Instant::now()) {
            again = None;
            if tx.unbounded_send(()).is_err() {
                return Ok(());
            }
        }
        if !ino_revents.contains(PollFlags::IN) {
            continue;
        }
        let mut reader = inotify::Reader::new(&fd, &mut buf);
        let mut hit = false;
        loop {
            match reader.next() {
                Ok(event) => {
                    if event.events().contains(inotify::ReadFlags::QUEUE_OVERFLOW) {
                        hit = true;
                        continue;
                    }
                    let wd = event.wd();
                    if let Some(name) = event.file_name()
                        && let Some((_, file)) = wds.iter().find(|(w, f)| *w == wd && f.file_name().is_some_and(|n| n.as_bytes() == name.to_bytes()))
                    {
                        // A new file is still empty: it is read once its
                        // writer closes it. A link comes whole.
                        hit |= !event.events().contains(inotify::ReadFlags::CREATE) || is_link(file);
                    }
                }
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => return Err(e.into()),
            }
        }
        if hit {
            again = Some(Instant::now() + LUME_COMP_READS);
            if tx.unbounded_send(()).is_err() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<F: std::future::Future>(fut: F, limit: std::time::Duration) -> Option<F::Output> {
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct ThreadWake(std::thread::Thread);
        impl Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut fut = std::pin::pin!(fut);
        let start = std::time::Instant::now();
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return Some(out),
                Poll::Pending => {
                    let rem = limit.checked_sub(start.elapsed())?;
                    std::thread::park_timeout(rem);
                }
            }
        }
    }

    fn count_theme_watch_threads() -> usize {
        let Ok(dir) = std::fs::read_dir("/proc/self/task") else { return 0 };
        dir.flatten()
            .filter(|e| {
                std::fs::read_to_string(e.path().join("comm"))
                    .is_ok_and(|c| c.trim() == "lume-theme-watc")
            })
            .count()
    }

    fn count_inotify_fds() -> usize {
        let Ok(dir) = std::fs::read_dir("/proc/self/fd") else { return 0 };
        dir.flatten()
            .filter(|e| {
                std::fs::read_link(e.path())
                    .is_ok_and(|t| t.to_string_lossy() == "anon_inode:inotify")
            })
            .count()
    }

    static WATCH_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn dropping_theme_stream_stops_watcher_thread_and_closes_inotify() {
        use std::time::{Duration, Instant};

        let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("lume-theme-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mode = dir.join("mode");
        let settings = dir.join("lumeos/settings.json");

        let base_threads = count_theme_watch_threads();
        let base_inotify = count_inotify_fds();

        let mut s = Box::pin(stream_watching(mode, settings));
        assert!(matches!(block_on(s.next(), Duration::from_secs(2)), Some(Some(_))));

        let start = Instant::now();
        while (count_theme_watch_threads() <= base_threads || count_inotify_fds() <= base_inotify)
            && start.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(count_theme_watch_threads(), base_threads + 1, "watcher thread should be running");
        assert_eq!(count_inotify_fds(), base_inotify + 1, "inotify fd should be open");

        std::thread::sleep(Duration::from_millis(50));
        drop(s);

        let start = Instant::now();
        while (count_theme_watch_threads() > base_threads || count_inotify_fds() > base_inotify)
            && start.elapsed() < Duration::from_secs(2)
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(count_theme_watch_threads(), base_threads, "watcher thread must exit on stream drop");
        assert_eq!(count_inotify_fds(), base_inotify, "inotify fd must close on stream drop");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_reports_file_writes_and_exits_on_wake_drop() {
        use std::time::Duration;

        let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("lume-theme-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mode = dir.join("mode");
        let settings = dir.join("lumeos/settings.json");

        let (wake_tx, wake_rx) = UnixStream::pair().unwrap();
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let (m, s) = (mode.clone(), settings.clone());
        let handle = std::thread::spawn(move || watch(&m, &s, &tx, wake_rx));

        let start = std::time::Instant::now();
        while !settings.parent().unwrap().exists() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(&settings, "{}").unwrap();
        assert_eq!(block_on(rx.next(), Duration::from_secs(2)), Some(Some(())));

        drop(wake_tx);
        drop(rx);
        handle.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_file_is_told_once_it_is_whole_and_one_taken_away_too() {
        use std::io::Write;
        use std::time::Duration;

        let _guard = WATCH_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("lume-theme-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lumeos")).unwrap();
        let (tuning, settings) = (dir.join("lumeos/tuning.toml"), dir.join("lumeos/settings.json"));
        let (wake_tx, wake_rx) = UnixStream::pair().unwrap();
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let (m, s) = (dir.join("mode"), settings.clone());
        let handle = std::thread::spawn(move || watch(&m, &s, &tx, wake_rx));
        let start = std::time::Instant::now();
        while !dir.join("mode").exists() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        let (soon, quiet) = (Duration::from_secs(2), Duration::from_millis(300));

        let mut f = std::fs::File::create(&tuning).unwrap();
        f.write_all(b"[tokens.palette").unwrap();
        assert_eq!(block_on(rx.next(), quiet), None, "half written: nothing to read yet");
        f.write_all(b"]\n").unwrap();
        drop(f);
        assert_eq!(block_on(rx.next(), soon), Some(Some(())), "whole");

        std::fs::rename(&tuning, dir.join("lumeos/tuning.toml.bak")).unwrap();
        assert_eq!(block_on(rx.next(), soon), Some(Some(())), "taken away");
        std::os::unix::fs::symlink(dir.join("lumeos/tuning.toml.bak"), &tuning).unwrap();
        assert_eq!(block_on(rx.next(), soon), Some(Some(())), "a link");

        drop(wake_tx);
        drop(rx);
        handle.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
