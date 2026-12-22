//! The mark of a secret on the screen: while the bar shows something of the
//! person's own that a picture of the screen must not carry (the island's
//! Recent Clipboard, pieces of what was copied: a short password fits), a
//! layer surface of its own is mapped, `lume_secret_shown`, 1×1 px,
//! transparent, with no keyboard, no input and no exclusive zone. Lume Dive
//! takes no picture while lume-comp lists it.
//!
//! It is mapped before the secret is drawn and gone only after it is: what
//! may show it draws it only once the mark drew its first frame (the bar's
//! surfaces share one Wayland connection, so lume-comp maps the mark before
//! it gets that frame), and the mark goes only after the window that showed
//! it drew two frames without it, or [`GRACE`] after the first one or after
//! that window was parked, its exit over (a parked one draws nothing more,
//! or once, invisible). A window leaving still shows it: its exit counts as
//! shown however long it takes. One mark for the whole bar: it goes after the
//! last secret.
//!
//! Nothing of it while nothing shows a secret: no layer, no frame.
//!
//! A mark lost on the way (lume-comp closed its layer, or its output went:
//! a screen unplugged, or gone in a sleep) hides the secret at once, as if
//! it had never drawn, and a new one is made: the secret is drawn again only
//! once the new one drew. A mark lost [`LOSSES`] times in a row before it
//! could draw is not made again while the secret stays wanted: it stays blank,
//! until the island opens again or a screen comes ([`try_anew`]).
//!
//! That this bar has the mark at all is said by [`SIGNAL`] under
//! `$XDG_RUNTIME_DIR`: the bar's PID, written as it starts. Without it (an
//! older bar), Dive takes lume_island for one that may show a secret.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The mark's layer namespace, agreed with Lume Dive (D4): never change it alone.
pub const NAMESPACE: &str = "lume_secret_shown";

/// Under `$XDG_RUNTIME_DIR`: the PID of a bar that has the mark.
pub const SIGNAL: &str = "lumeos/bar-secret-mark";

/// How long after the last frame with the secret (or its window's close)
/// the mark stays, when no second frame without it comes.
pub const GRACE: Duration = Duration::from_millis(150);

/// Marks lost in a row, none of them drawn, after which no new one is made
/// until the window that wants the secret stops wanting it.
pub const LOSSES: u8 = 3;

/// Whether the island would draw the clipboard's pieces now (its view says,
/// every time it is built).
static ISLAND_WANTS: AtomicBool = AtomicBool::new(false);
/// Whether the mark drew its first frame: a secret may be drawn.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// The island opened, or a screen came, since the last frame: a mark lost
/// [`LOSSES`] times may be tried again.
static ANEW: AtomicBool = AtomicBool::new(false);

/// The island opened, or a screen came: marks lost before may be tried again.
pub fn try_anew() {
    ANEW.store(true, Ordering::Relaxed);
}

/// From the island's view: whether it would draw the clipboard's pieces.
/// Returns whether it may (the mark is there): if not, it draws them blank.
pub fn island_wants(wants: bool) -> bool {
    ISLAND_WANTS.store(wants, Ordering::Relaxed);
    wants && SHOWN.load(Ordering::Relaxed)
}

pub fn island_wanted() -> bool {
    ISLAND_WANTS.load(Ordering::Relaxed)
}

/// What the bar has to do for the mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Nothing,
    /// Make the mark's layer surface.
    Create,
    /// The mark drew its first frame: redraw what waits for it.
    Shown,
    /// Destroy the mark's layer surface.
    Destroy,
}

/// The mark's state, apart from Wayland: what the bar's windows drew decides.
#[derive(Debug, Default)]
pub struct Mark {
    /// Made, its layer not destroyed yet.
    made: bool,
    /// It drew its first frame.
    shown: bool,
    /// Frames drawn without the secret by the window that showed it, since
    /// it stopped, and when the first one (or the close) was seen.
    clear: u8,
    clear_since: Option<Instant>,
    /// Marks lost in a row before any of them drew.
    losses: u8,
}

impl Mark {
    pub fn made(&self) -> bool {
        self.made
    }

    /// The mark's own frame was drawn.
    pub fn mark_drawn(&mut self) -> Step {
        if self.made && !self.shown {
            self.shown = true;
            self.losses = 0;
            SHOWN.store(true, Ordering::Relaxed);
            return Step::Shown;
        }
        Step::Nothing
    }

    /// A frame of the window that may show the secret was drawn: whether it
    /// wanted to show it.
    pub fn holder_drawn(&mut self, wanted: bool, now: Instant) -> Step {
        if ANEW.swap(false, Ordering::Relaxed) {
            self.losses = 0;
        }
        if wanted {
            self.clear = 0;
            self.clear_since = None;
            if !self.made && self.losses < LOSSES {
                self.made = true;
                return Step::Create;
            }
            return Step::Nothing;
        }
        if !self.made {
            self.losses = 0;
            return Step::Nothing;
        }
        self.clear = self.clear.saturating_add(1);
        self.clear_since.get_or_insert(now);
        if self.clear >= 2 { self.destroy() } else { Step::Nothing }
    }

    /// Now and then while it is made: `open` whether the window that may
    /// show the secret is still on the screen (its exit too), `wanted`
    /// whether it wants to.
    pub fn tick(&mut self, open: bool, wanted: bool, now: Instant) -> Step {
        if !self.made {
            return Step::Nothing;
        }
        if open && wanted {
            return Step::Nothing;
        }
        let since = *self.clear_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= GRACE { self.destroy() } else { Step::Nothing }
    }

    /// The mark's layer is gone without the bar asking (lume-comp closed it,
    /// or its output went): the secret is hidden now, and the next frame that
    /// wants it makes a new mark. Returns whether there was one: then the
    /// window that may show the secret must draw again, blank.
    pub fn lost(&mut self) -> bool {
        // First, as in `destroy`: from now on nothing draws the secret.
        SHOWN.store(false, Ordering::Relaxed);
        if !self.made {
            return false;
        }
        let losses = if self.shown { 0 } else { self.losses.saturating_add(1) };
        *self = Mark { losses, ..Mark::default() };
        true
    }

    fn destroy(&mut self) -> Step {
        // First: from now on nothing draws the secret, before the mark goes.
        SHOWN.store(false, Ordering::Relaxed);
        *self = Mark::default();
        Step::Destroy
    }
}

/// Writes [`SIGNAL`]: this bar's PID, mode 600, swapped in whole.
pub fn announce() {
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) else {
        log::warn!("secret mark: no XDG_RUNTIME_DIR, its signal is not written");
        return;
    };
    if let Err(err) = announce_in(std::path::Path::new(&runtime), std::process::id()) {
        log::warn!("secret mark: its signal is not written: {err}");
    }
}

fn announce_in(runtime: &std::path::Path, pid: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    let path = runtime.join(SIGNAL);
    let dir = path.parent().expect("SIGNAL is in a folder");
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let tmp = dir.join(format!(".bar-secret-mark.{pid}"));
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    file.write_all(pid.to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The state the island reads is the process's: one test at a time, from nothing.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        SHOWN.store(false, Ordering::Relaxed);
        ISLAND_WANTS.store(false, Ordering::Relaxed);
        ANEW.store(false, Ordering::Relaxed);
        guard
    }

    /// Lume Dive looks for these: a test that falls if one changes alone.
    #[test]
    fn the_names_agreed_with_dive() {
        assert_eq!(NAMESPACE, "lume_secret_shown");
        assert_eq!(SIGNAL, "lumeos/bar-secret-mark");
    }

    /// The order: the mark is made, draws, and only then the secret may be
    /// drawn; it goes only after two frames without the secret.
    #[test]
    fn the_secret_is_drawn_only_while_the_mark_is_there() {
        let _alone = alone();
        let now = Instant::now();
        let mut mark = Mark::default();
        // Nothing wanted: nothing made, nothing costs.
        assert_eq!(mark.holder_drawn(false, now), Step::Nothing);
        assert_eq!(mark.tick(true, false, now + GRACE * 4), Step::Nothing);
        assert!(!mark.made());
        // Wanted: made, but the secret is still blank until the mark draws.
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert!(!island_wants(true));
        assert_eq!(mark.holder_drawn(true, now), Step::Nothing);
        assert!(!island_wants(true));
        assert_eq!(mark.mark_drawn(), Step::Shown);
        assert!(island_wants(true));
        assert_eq!(mark.mark_drawn(), Step::Nothing);
        // A frame without it: the mark stays.
        assert!(!island_wants(false));
        assert_eq!(mark.holder_drawn(false, now), Step::Nothing);
        assert_eq!(mark.tick(true, false, now + GRACE / 2), Step::Nothing);
        // Wanted again before it went: it stays, and counts from nothing.
        assert_eq!(mark.holder_drawn(true, now), Step::Nothing);
        assert!(island_wants(true));
        assert_eq!(mark.holder_drawn(false, now), Step::Nothing);
        // The second frame without it: gone, and nothing draws it any more.
        assert_eq!(mark.holder_drawn(false, now), Step::Destroy);
        assert!(!mark.made());
        assert!(!island_wants(true));
    }

    /// A window that closes draws nothing more: the mark goes [`GRACE`] after.
    #[test]
    fn a_closed_window_takes_the_mark_with_it_after_a_while() {
        let _alone = alone();
        let now = Instant::now();
        let mut mark = Mark::default();
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert_eq!(mark.mark_drawn(), Step::Shown);
        // Still open and wanting: it stays however long.
        assert_eq!(mark.tick(true, true, now + GRACE * 10), Step::Nothing);
        // Closed: not at once, then gone.
        assert_eq!(mark.tick(false, true, now), Step::Nothing);
        assert_eq!(mark.tick(false, true, now + GRACE / 2), Step::Nothing);
        assert_eq!(mark.tick(false, true, now + GRACE), Step::Destroy);
        assert!(!island_wants(true));
    }

    /// The mark lost while the secret shows (its screen unplugged, or gone in a
    /// sleep): the secret is blank at once, a new mark is made, and the secret
    /// shows again only once that one drew.
    #[test]
    fn a_lost_mark_hides_the_secret_until_a_new_one_draws() {
        let _alone = alone();
        let now = Instant::now();
        let mut mark = Mark::default();
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert_eq!(mark.mark_drawn(), Step::Shown);
        assert!(island_wants(true));
        assert!(mark.lost());
        assert!(!island_wants(true), "the secret is hidden as the mark goes");
        assert!(!mark.made());
        // The island draws again, blank, still wanting it: a new mark.
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert!(!island_wants(true));
        assert_eq!(mark.mark_drawn(), Step::Shown);
        assert!(island_wants(true));
        // Lost again, then the island no longer wants it: no mark, nothing.
        assert!(mark.lost());
        assert_eq!(mark.holder_drawn(false, now), Step::Nothing);
        assert_eq!(mark.tick(false, false, now + GRACE * 4), Step::Nothing);
        assert!(!mark.made());
        // Lost with none made (a stale close): nothing to redraw.
        assert!(!mark.lost());
    }

    /// A mark that never gets to draw (its layer closed every time) is not
    /// made again and again: the secret stays blank.
    #[test]
    fn a_mark_that_cannot_stay_is_not_made_again_and_again() {
        let _alone = alone();
        let now = Instant::now();
        let mut mark = Mark::default();
        for _ in 0..LOSSES {
            assert_eq!(mark.holder_drawn(true, now), Step::Create);
            assert!(mark.lost());
        }
        assert_eq!(mark.holder_drawn(true, now), Step::Nothing);
        assert!(!island_wants(true));
        // The island opened again, or a screen came: tried again.
        try_anew();
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert!(mark.lost());
        assert!(mark.lost() == false, "lost twice, counted once");
        for _ in 1..LOSSES {
            assert_eq!(mark.holder_drawn(true, now), Step::Create);
            assert!(mark.lost());
        }
        assert_eq!(mark.holder_drawn(true, now), Step::Nothing);
        // Once the secret is no longer wanted it may be tried again later.
        assert_eq!(mark.holder_drawn(false, now), Step::Nothing);
        assert_eq!(mark.holder_drawn(true, now), Step::Create);
        assert_eq!(mark.mark_drawn(), Step::Shown);
        assert!(island_wants(true));
    }

    /// The mark's frame before it is made (a stale one) shows nothing.
    #[test]
    fn a_frame_of_no_mark_shows_nothing() {
        let _alone = alone();
        let mut mark = Mark::default();
        assert_eq!(mark.mark_drawn(), Step::Nothing);
        assert!(!island_wants(true));
    }

    #[test]
    fn the_signal_is_the_pid_mode_600_written_whole() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("lume-secret-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        announce_in(&dir, 4242).unwrap();
        announce_in(&dir, 4343).unwrap();
        let path = dir.join(SIGNAL);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "4343");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().collect();
        assert_eq!(left.len(), 1, "only the signal stays");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
