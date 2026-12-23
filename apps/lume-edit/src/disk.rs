// SPDX-License-Identifier: GPL-3.0-only
//! What may wait for a disk, away from the window.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::iced::futures::future::{join, join_all};
use cosmic_edit::write::target;

/// Runs `work` on a thread of its own. The runtime waits for the threads of
/// its pool (`spawn_blocking`) when the app quits, and a disk that hangs would
/// hold the window until then; nobody waits for this one.
/// None if it panicked.
pub async fn away<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tell, told) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tell.send(work());
    });
    told.await.ok()
}

/// How long another disk may take to say which file it has.
const ANSWERS_IN: Duration = Duration::from_secs(2);

/// Whether `path` is one of `files`, by whatever name: through a link, or
/// another of the file's own. Each is asked on its own, and one on a disk that
/// does not answer is told by its name only: it holds nothing up.
pub async fn is_one_of(path: &Path, files: Vec<PathBuf>) -> bool {
    if files.iter().any(|file| file == path) {
        return true;
    }
    let ask = |path: PathBuf| async move {
        let real = away(move || {
            let of = std::fs::metadata(&path).ok().map(|of| (of.dev(), of.ino()));
            (target(&path).ok(), of)
        });
        tokio::time::timeout(ANSWERS_IN, real).await.ok().flatten().unwrap_or_default()
    };
    let (this, files) = join(ask(path.to_path_buf()), join_all(files.into_iter().map(ask))).await;
    files.iter().any(|(name, file)| name.is_some() && *name == this.0 || file.is_some() && *file == this.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn quitting_does_not_wait_for_the_disk() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        assert_eq!(runtime.block_on(away(|| 1)), Some(1));
        let since = Instant::now();
        let hangs = away(|| std::thread::sleep(Duration::from_secs(20)));
        runtime.block_on(async { tokio::time::timeout(Duration::from_millis(50), hangs).await.unwrap_err() });
        drop(runtime);
        assert!(since.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_file_is_known_by_any_of_its_names() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let dir = std::env::temp_dir().join(format!("lume-edit-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(dir).unwrap();
        let round = |name: &str| dir.join("..").join(dir.file_name().unwrap()).join(name);
        let a = dir.join("a");
        std::fs::write(&a, "").unwrap();
        std::fs::write(dir.join("b"), "").unwrap();
        std::fs::hard_link(&a, dir.join("hard")).unwrap();
        std::os::unix::fs::symlink("a", dir.join("link")).unwrap();
        let is = |path: PathBuf, files: Vec<PathBuf>| runtime.block_on(is_one_of(&path, files));
        for name in [a.clone(), dir.join("hard"), dir.join("link"), round("a")] {
            assert!(is(name.clone(), vec![dir.join("b"), a.clone()]), "{name:?}");
        }
        assert!(!is(dir.join("b"), vec![a.clone()]) && !is(a, vec![]));
        // One that is not there yet, too.
        assert!(is(round("new"), vec![dir.join("new")]) && !is(dir.join("new"), vec![dir.join("other")]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
