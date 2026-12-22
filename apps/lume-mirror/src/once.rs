//! One window for each phone: a second `lume-mirror` for it brings the first
//! one's window forward and ends.

use std::fs::{File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use lume_wm::WmAction;
use lume_wm::lume_comp::{send_action_blocking, snapshot_blocking};

use crate::phone::{Wanted, meant};

/// Where the first one keeps its window's title, and is known to be there.
fn path(wanted: &Wanted) -> Option<PathBuf> {
    let mut hasher = DefaultHasher::new();
    // The same phone, whether it was named or not.
    meant(wanted).hash(&mut hasher);
    let dir = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(dir.join(format!("lume-mirror-{:016x}", hasher.finish())))
}

/// The lock of the first one, as long as it is kept. `None`: there is one,
/// and it was brought forward.
pub fn first(wanted: &Wanted) -> Option<Option<File>> {
    let Some(path) = path(wanted) else { return Some(None) };
    let file = match OpenOptions::new().create(true).truncate(false).write(true).open(&path) {
        Ok(file) => file,
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            return Some(None);
        }
    };
    if file.try_lock().is_ok() {
        return Some(Some(file));
    }
    let title = std::fs::read_to_string(&path).unwrap_or_default();
    if let Err(e) = bring_forward(&title) {
        log::warn!("it is open, and could not be brought forward: {e}");
    }
    None
}

/// Its window is called `title` from here on.
pub fn note(wanted: &Wanted, title: &str) {
    // The lock is the file's, not of what is in it.
    if let Some(path) = path(wanted)
        && let Err(e) = std::fs::write(&path, title)
    {
        log::warn!("{}: {e}", path.display());
    }
}

fn bring_forward(title: &str) -> Result<(), String> {
    let state = snapshot_blocking().map_err(|e| e.to_string())?;
    let ours = || state.windows.iter().filter(|w| w.app_id == crate::APP_ID);
    let window = ours().find(|w| w.title == title).or_else(|| ours().next()).ok_or("it has no window yet")?;
    send_action_blocking(WmAction::FocusWindow { id: window.id.clone() }).map_err(|e| e.to_string())
}
