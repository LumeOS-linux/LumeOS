// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use super::{Controller, OperationSelection, ReplaceResult, copy_unique_path, fs_safe};
use crate::operation::{OperationError, SYNC_BATCH, sync_to_disk};
use anyhow::Context as AnyhowContext;
use compio::BufResult;
use compio::buf::{IntoInner, IoBuf};
use compio::driver::ToSharedFd;
use compio::driver::op::AsyncifyFd;
use compio::io::{AsyncReadAt, AsyncWriteAtExt};
use cosmic::iced::futures;
use futures::{FutureExt, StreamExt};
use std::cell::Cell;
use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::future::Future;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use walkdir::WalkDir;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn unique_staging_path(dest: &Path) -> PathBuf {
    let dir = dest.parent().unwrap_or(Path::new("."));
    let pid = std::process::id();
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let suffix = format!(".cosmic-tmp-{pid}-{seq}");
    let raw_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    // Stay safely below Linux NAME_MAX (255 bytes) even for long filenames.
    let max_prefix = 240usize.saturating_sub(suffix.len() + 1);
    let prefix = truncate_utf8_bytes(raw_name, max_prefix);
    if prefix.is_empty() {
        dir.join(format!(".file{suffix}"))
    } else {
        dir.join(format!(".{prefix}{suffix}"))
    }
}

fn record_preserved_ancestors(
    entry: &Path,
    stop_root: &Path,
    preserved: &mut HashSet<PathBuf>,
) {
    for anc in entry.ancestors().skip(1) {
        preserved.insert(anc.to_path_buf());
        if anc == stop_root {
            break;
        }
    }
}

fn rollback_move_links(links: &[(PathBuf, PathBuf)], created_dirs: &[PathBuf]) {
    for (from, to) in links.iter().rev() {
        if fs_safe::is_safe_duplicate_hard_link(from, to) {
            let _ = fs::remove_file(to);
        }
    }
    for dir in created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

struct ReplaceTarget {
    path: PathBuf,
    replace_existing: bool,
}

#[cfg(feature = "gvfs")]
use gio::prelude::FileExtManual;

#[derive(thiserror::Error, Debug)]
pub enum GioCopyError {
    #[error("controller state")]
    Controller(OperationError),
    #[cfg(feature = "gvfs")]
    #[error("gio copy failed")]
    GLib(#[from] glib::Error),
}

#[cfg(feature = "gvfs")]
fn is_gvfs_fuse_path(path: &std::path::Path) -> bool {
    dirs::runtime_dir().is_some_and(|dir| path.starts_with(dir.join("gvfs")))
}

pub enum Method {
    Copy,
    Move { cross_device_copy: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpFlow {
    Continue,
    Skip,
    Cancelled,
}

struct OpResult {
    flow: OpFlow,
    sync_file: Option<compio::fs::File>,
    created_move_link: bool,
    created_dir: bool,
}

impl OpResult {
    const fn continue_with(file: Option<compio::fs::File>) -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: file,
            created_move_link: false,
            created_dir: false,
        }
    }

    const fn continue_move_link() -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: None,
            created_move_link: true,
            created_dir: false,
        }
    }

    const fn continue_dir(created: bool) -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: None,
            created_move_link: false,
            created_dir: created,
        }
    }

    const fn skip() -> Self {
        Self {
            flow: OpFlow::Skip,
            sync_file: None,
            created_move_link: false,
            created_dir: false,
        }
    }

    const fn cancelled() -> Self {
        Self {
            flow: OpFlow::Cancelled,
            sync_file: None,
            created_move_link: false,
            created_dir: false,
        }
    }
}

pub struct Context {
    buf: Vec<u8>,
    controller: Controller,
    on_progress: Box<dyn OnProgress>,
    on_replace: Pin<Box<dyn OnReplace>>,
    pub(crate) op_sel: OperationSelection,
    replace_result_opt: Option<ReplaceResult>,
    remaining_conflicts: usize,
    created_dests: HashSet<PathBuf>,
}

pub trait OnProgress: Fn(&Op, &Progress) + 'static {}
impl<F> OnProgress for F where F: Fn(&Op, &Progress) + 'static {}

pub trait OnReplace:
    for<'a> Fn(&'a Op, usize) -> Pin<Box<dyn Future<Output = ReplaceResult> + 'a>> + 'static
{
}
impl<F> OnReplace for F where
    F: for<'a> Fn(&'a Op, usize) -> Pin<Box<dyn Future<Output = ReplaceResult> + 'a>> + 'static
{
}

impl Context {
    pub fn new(controller: Controller) -> Self {
        Self {
            // 128K is the optimal upper size of a buffer.
            buf: vec![0u8; 128 * 1024],
            controller,
            on_progress: Box::new(|_op, _progress| {}),
            on_replace: Box::pin(|_op, _count| Box::pin(async { ReplaceResult::Cancel })),
            op_sel: OperationSelection::default(),
            replace_result_opt: None,
            remaining_conflicts: 0,
            created_dests: HashSet::new(),
        }
    }

    /// Marks `path` as written by this operation so an earlier "Apply to all"
    /// conflict response will still prompt again if another item in the same
    /// batch collides with it.
    pub fn record_created_dest(&mut self, path: &Path) {
        self.created_dests.insert(fs_safe::normalize_path(path));
    }

    pub async fn recursive_copy_or_move(
        &mut self,
        from_to_pairs: impl IntoIterator<Item = (PathBuf, PathBuf)>,
        method: Method,
    ) -> Result<OpFlow, OperationError> {
        let mut ops = Vec::new();
        let mut cleanup_ops = Vec::new();
        let mut dirty_fds = Vec::new();
        let mut dirty_dirs = HashSet::new();
        let mut preserved_source_dirs = HashSet::new();
        let mut top_level_froms = HashSet::new();
        let is_move_batch = matches!(method, Method::Move { .. });
        for (from_parent, to_parent) in from_to_pairs {
            self.controller
                .check()
                .await
                .map_err(|s| OperationError::from_state(s, &self.controller))?;

            if from_parent == to_parent || fs_safe::same_inode(&from_parent, &to_parent) {
                // Skip matching source and destination (including across symlinks)
                continue;
            }

            if to_parent
                .parent()
                .is_some_and(|dst_dir| fs_safe::is_dir_into_self(&from_parent, dst_dir))
            {
                let verb = match method {
                    Method::Copy => "copy",
                    Method::Move { .. } => "move",
                };
                return Err(OperationError::from_err(
                    format!(
                        "Cannot {verb} folder {} into itself ({})",
                        from_parent.display(),
                        to_parent.display()
                    ),
                    &self.controller,
                ));
            }

            // When `cross_device_copy` is enabled and this top-level item crosses
            // filesystem boundaries, switch the entire item (files, symlinks, and
            // directories) to a non-destructive copy so nothing is deleted from source.
            let pair_cross_device = matches!(method, Method::Move { cross_device_copy: true })
                && fs_safe::same_device(&from_parent, &to_parent) == Some(false);
            let pair_method = if pair_cross_device {
                Method::Copy
            } else {
                match method {
                    Method::Copy => Method::Copy,
                    Method::Move { cross_device_copy } => Method::Move { cross_device_copy },
                }
            };

            for entry in WalkDir::new(&from_parent).follow_root_links(false) {
                self.controller
                    .check()
                    .await
                    .map_err(|s| OperationError::from_state(s, &self.controller))?;

                let entry = entry.map_err(|err| {
                    OperationError::from_err(
                        format!(
                            "failed to walk directory {}: {}",
                            from_parent.display(),
                            err
                        ),
                        &self.controller,
                    )
                })?;
                let file_type = entry.file_type();
                let from = entry.into_path();
                let to = if from == from_parent {
                    // When copying a file, from matches from_parent, and to_parent must be used
                    to_parent.clone()
                } else {
                    let relative = from.strip_prefix(&from_parent).map_err(|err| {
                        OperationError::from_err(
                            format!(
                                "failed to remove prefix {} from {}: {}",
                                from_parent.display(),
                                from.display(),
                                err
                            ),
                            &self.controller,
                        )
                    })?;
                    //TODO: ensure to is inside of to_parent?
                    to_parent.join(relative)
                };

                if from == to || fs_safe::same_inode(&from, &to) {
                    record_preserved_ancestors(&from, &from_parent, &mut preserved_source_dirs);
                    continue;
                }

                // Also handle nested mount points inside a directory tree when
                // `cross_device_copy` is set.
                let entry_cross_device =
                    matches!(pair_method, Method::Move { cross_device_copy: true })
                        && fs_safe::same_device(&from, &to) == Some(false);
                let entry_method = if entry_cross_device {
                    record_preserved_ancestors(&from, &from_parent, &mut preserved_source_dirs);
                    Method::Copy
                } else {
                    match pair_method {
                        Method::Copy => Method::Copy,
                        Method::Move { cross_device_copy } => Method::Move { cross_device_copy },
                    }
                };

                let kind = if file_type.is_dir() {
                    OpKind::Mkdir
                } else if file_type.is_file() {
                    match entry_method {
                        Method::Copy => OpKind::Copy,
                        Method::Move { cross_device_copy } => OpKind::Move { cross_device_copy },
                    }
                } else if file_type.is_symlink() {
                    let target = fs::read_link(&from).map_err(|err| {
                        OperationError::from_err(
                            format!("failed to read link {}: {}", from_parent.display(), err),
                            &self.controller,
                        )
                    })?;
                    OpKind::Symlink { target }
                } else {
                    //TODO: present dialog and allow continue
                    return Err(OperationError::from_err(
                        format!("{} is not a known file type", from.display()),
                        &self.controller,
                    ));
                };
                let op = Op {
                    kind,
                    from,
                    to,
                    skipped: Rc::new(Skip {
                        normal: Cell::new(false),
                        cleanup: Cell::new(false),
                    }),
                    is_cleanup: false,
                };
                if matches!(entry_method, Method::Move { .. })
                    && let Some(cleanup_op) = op.move_cleanup_op()
                {
                    cleanup_ops.push(cleanup_op);
                }
                if let Some(parent) = op.to.parent() {
                    dirty_dirs.insert(parent.to_path_buf());
                }
                ops.push(op);
            }

            top_level_froms.insert(from_parent.clone());
            self.op_sel.ignored.push(from_parent);
        }

        // Add cleanup ops after standard ops, in reverse
        cleanup_ops.reverse();
        ops.append(&mut cleanup_ops);

        // Count potential conflicts (existing entries including dangling symlinks,
        // plus intra-batch duplicate destinations).
        let mut seen_dests = HashSet::new();
        self.remaining_conflicts = ops
            .iter()
            .filter(|op| {
                matches!(
                    op.kind,
                    OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. }
                ) && (fs_safe::is_replaceable_entry(&op.to) || !seen_dests.insert(op.to.clone()))
            })
            .count();

        let mut created_move_links: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut created_dirs: Vec<PathBuf> = Vec::new();
        let mut cleanup_started = false;

        let total_ops = ops.len();
        for (current_ops, mut op) in ops.into_iter().enumerate() {
            if let Err(s) = self.controller.check().await {
                if !cleanup_started {
                    rollback_move_links(&created_move_links, &created_dirs);
                }
                return Err(OperationError::from_state(s, &self.controller));
            }

            let progress = Progress {
                current_ops,
                total_ops,
                current_bytes: 0,
                total_bytes: None,
            };
            (self.on_progress)(&op, &progress);
            if op.is_cleanup && !(dirty_fds.is_empty() && dirty_dirs.is_empty()) {
                if let Err(err) = self.sync(&mut dirty_fds, &mut dirty_dirs).await {
                    if !cleanup_started {
                        rollback_move_links(&created_move_links, &created_dirs);
                    }
                    return Err(err);
                }
            }
            if op.is_cleanup {
                cleanup_started = true;
            }
            if op.is_cleanup
                && matches!(op.kind, OpKind::Rmdir)
                && preserved_source_dirs.contains(&op.from)
            {
                continue;
            }
            let result = match op.run(self, progress).await {
                Ok(res) => res,
                Err(err) => {
                    if !cleanup_started {
                        rollback_move_links(&created_move_links, &created_dirs);
                    }
                    return Err(OperationError::from_err(
                        format!(
                            "failed to {:?} {} to {}: {}",
                            op.kind,
                            op.from.display(),
                            op.to.display(),
                            err
                        ),
                        &self.controller,
                    ));
                }
            };
            let OpResult {
                flow,
                sync_file,
                created_move_link,
                created_dir,
            } = result;

            if !op.is_cleanup
                && (flow == OpFlow::Skip
                    || (op.skipped.cleanup.get() && fs_safe::path_exists_no_follow(&op.from)))
            {
                // Preserve every ancestor source directory so cleanup `Rmdir`
                // does not fail with ENOTEMPTY on skipped or kept children.
                for anc in op.from.ancestors().skip(1) {
                    if !preserved_source_dirs.insert(anc.to_path_buf()) {
                        break;
                    }
                }
            }

            if let Some(file) = sync_file {
                dirty_fds.push((file, op.to.clone()));
                if dirty_fds.len() >= SYNC_BATCH {
                    if let Err(err) = self.flush(std::mem::take(&mut dirty_fds)).await {
                        if !cleanup_started {
                            rollback_move_links(&created_move_links, &created_dirs);
                        }
                        return Err(err);
                    }
                }
            }

            match flow {
                OpFlow::Continue => {
                    if !op.is_cleanup {
                        if created_move_link {
                            created_move_links.push((op.from.clone(), op.to.clone()));
                        }
                        if is_move_batch && created_dir {
                            created_dirs.push(op.to.clone());
                        }
                        if matches!(
                            op.kind,
                            OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. }
                        ) {
                            self.record_created_dest(&op.to);
                        }
                        if top_level_froms.contains(&op.from) {
                            self.op_sel.selected.push(op.to);
                        }
                    }
                }
                OpFlow::Skip => {}
                OpFlow::Cancelled => {
                    if !cleanup_started {
                        rollback_move_links(&created_move_links, &created_dirs);
                    }
                    return Ok(OpFlow::Cancelled);
                }
            }
        }

        self.sync(&mut dirty_fds, &mut dirty_dirs).await?;

        Ok(OpFlow::Continue)
    }

    async fn sync(
        &self,
        dirty_fds: &mut Vec<(compio::fs::File, PathBuf)>,
        dirty_dirs: &mut HashSet<PathBuf>,
    ) -> Result<(), OperationError> {
        self.flush(std::mem::take(dirty_fds)).await?;
        let dirs: Vec<_> = dirty_dirs.drain().collect();
        for chunk in dirs.chunks(SYNC_BATCH) {
            let mut fds = Vec::with_capacity(chunk.len());
            for path in chunk {
                let dir = compio::fs::OpenOptions::new()
                    .read(true)
                    .open(path)
                    .await
                    .map_err(|err| {
                        OperationError::from_err(
                            format!(
                                "failed to open parent directory to sync {}: {}",
                                path.display(),
                                err
                            ),
                            &self.controller,
                        )
                    })?;
                fds.push((dir, path.clone()));
            }
            self.flush(fds).await?;
        }
        Ok(())
    }

    async fn flush(&self, fds: Vec<(compio::fs::File, PathBuf)>) -> Result<(), OperationError> {
        sync_to_disk(fds)
            .await
            .map_err(|e| OperationError::from_err(e, &self.controller))
    }

    pub fn on_progress<F: OnProgress>(mut self, f: F) -> Self {
        self.on_progress = Box::new(f);
        self
    }

    pub fn on_replace(mut self, f: impl OnReplace + 'static) -> Self {
        self.on_replace = Box::pin(f);
        self
    }

    async fn replace(
        &mut self,
        op: &Op,
    ) -> Result<ControlFlow<OpResult, ReplaceTarget>, Box<dyn Error>> {
        // Never silently reuse an earlier "Apply to all" answer when the
        // target was created by this very same operation (intra-batch duplicate
        // basename), so the user is explicitly prompted before overwriting a
        // file from the same batch.
        let target_created_by_op = self
            .created_dests
            .contains(&fs_safe::normalize_path(&op.to));
        let replace_result = match self.replace_result_opt {
            Some(result) if !target_created_by_op => result,
            _ => (self.on_replace)(op, self.remaining_conflicts).await,
        };

        match replace_result {
            ReplaceResult::Replace(apply_to_all) => {
                if apply_to_all {
                    self.replace_result_opt = Some(replace_result);
                }
                // Do not delete `op.to` up front: copy/link into a sibling staging
                // path and atomically rename over `op.to` only once the transfer
                // succeeds, preserving the original destination on failure/cancel.
                Ok(ControlFlow::Continue(ReplaceTarget {
                    path: op.to.clone(),
                    replace_existing: true,
                }))
            }
            ReplaceResult::KeepBoth => match op.to.parent() {
                Some(to_parent) => Ok(ControlFlow::Continue(ReplaceTarget {
                    path: copy_unique_path(&op.from, to_parent),
                    replace_existing: false,
                })),
                None => Err(format!("failed to get parent of {}", op.to.display()).into()),
            },
            ReplaceResult::Skip(apply_to_all) => {
                if apply_to_all {
                    self.replace_result_opt = Some(replace_result);
                }
                op.skipped.normal.set(true);
                Ok(ControlFlow::Break(OpResult::skip()))
            }
            ReplaceResult::Cancel => Ok(ControlFlow::Break(OpResult::cancelled())),
        }
    }
}

#[derive(Debug)]
pub struct Progress {
    pub current_ops: usize,
    pub total_ops: usize,
    pub current_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug)]
pub enum OpKind {
    Copy,
    Move { cross_device_copy: bool },
    Mkdir,
    Remove,
    Rmdir,
    Symlink { target: PathBuf },
}

#[derive(Debug)]
pub struct Skip {
    /// Normal operation should be skipped
    pub normal: Cell<bool>,
    /// Cleanup operation should be skipped
    pub cleanup: Cell<bool>,
}

#[derive(Debug)]
pub struct Op {
    pub kind: OpKind,
    pub from: PathBuf,
    pub to: PathBuf,
    pub skipped: Rc<Skip>,
    pub is_cleanup: bool,
}

impl Op {
    fn move_cleanup_op(&self) -> Option<Self> {
        let kind = match self.kind {
            OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. } => OpKind::Remove,
            OpKind::Mkdir => OpKind::Rmdir,
            OpKind::Remove | OpKind::Rmdir => return None,
        };
        Some(Self {
            kind,
            from: self.from.clone(),
            //TODO: it is strange to have `to` here
            to: self.to.clone(),
            skipped: self.skipped.clone(),
            is_cleanup: true,
        })
    }

    async fn run(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
    ) -> Result<OpResult, Box<dyn Error>> {
        if self.skipped.normal.get() || (self.is_cleanup && self.skipped.cleanup.get()) {
            return Ok(OpResult::skip());
        }

        let result = self.run_inner(ctx, progress).await;
        if result.is_err() {
            self.skipped.cleanup.set(true);
        }

        result
    }

    async fn run_inner(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
    ) -> Result<OpResult, Box<dyn Error>> {
        match self.kind {
            OpKind::Copy => return self.run_inner_copy(ctx, progress, None).await,
            OpKind::Move { cross_device_copy } => {
                if self.from == self.to || fs_safe::same_inode(&self.from, &self.to) {
                    self.skipped.cleanup.set(true);
                    return Ok(OpResult::skip());
                }
                let mut replace_existing = false;
                if fs_safe::is_replaceable_entry(&self.to) {
                    match ctx.replace(self).await? {
                        ControlFlow::Continue(target) => {
                            self.to = target.path;
                            replace_existing = target.replace_existing;
                        }
                        ControlFlow::Break(flow) => return Ok(flow),
                    }
                }
                // Link to a sibling staging path when replacing an existing file so
                // `self.to` is never deleted before the replacement succeeds.
                let link_target = if replace_existing {
                    unique_staging_path(&self.to)
                } else {
                    self.to.clone()
                };
                match compio::fs::hard_link(&self.from, &link_target).await {
                    Ok(()) => {
                        if replace_existing {
                            if let Err(err) = compio::fs::rename(&link_target, &self.to).await {
                                _ = compio::fs::remove_file(&link_target).await;
                                return Err(err.into());
                            }
                            // If `from` and `to` were already hard links to the same inode,
                            // POSIX rename is a no-op and leaves the staging link behind.
                            if fs_safe::path_exists_no_follow(&link_target) {
                                _ = compio::fs::remove_file(&link_target).await;
                            }
                        }
                        return Ok(OpResult::continue_move_link());
                    }
                    Err(err) => {
                        // https://docs.rs/windows-sys/latest/windows_sys/Win32/Foundation/constant.ERROR_NOT_SAME_DEVICE.html
                        #[cfg(windows)]
                        const EXDEV: i32 = 17;
                        #[cfg(unix)]
                        const EXDEV: i32 = libc::EXDEV as _;

                        if err.raw_os_error() == Some(EXDEV) {
                            if cross_device_copy {
                                // Do not clean up if cross_device_copy is set
                                self.skipped.cleanup.set(true);
                            }

                            // Try standard copy if hard link fails with cross device error
                            return self
                                .run_inner_copy(ctx, progress, Some(replace_existing))
                                .await;
                        }

                        // Filesystems without hard-link support (e.g. FAT32/exFAT,
                        // GVFS FUSE, SMB) reject `hard_link` with EPERM/EOPNOTSUPP/
                        // ENOSYS/EMLINK even on the same device.
                        #[cfg(unix)]
                        if matches!(
                            err.raw_os_error(),
                            Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EMLINK)
                        ) {
                            if fs_safe::same_device(&self.from, &self.to) == Some(true) {
                                let rename_res = if replace_existing {
                                    compio::fs::rename(&self.from, &self.to).await
                                } else {
                                    let from_c = self.from.clone();
                                    let to_c = self.to.clone();
                                    compio::runtime::spawn_blocking(move || {
                                        fs_safe::rename_noreplace(&from_c, &to_c)
                                    })
                                    .await
                                    .map_err(|e| std::io::Error::other(format!("{e:?}")))?
                                };
                                match rename_res {
                                    Ok(()) => {
                                        self.skipped.cleanup.set(true);
                                        return Ok(OpResult::continue_with(None));
                                    }
                                    Err(rerr) if rerr.raw_os_error() == Some(EXDEV) => {
                                        if cross_device_copy {
                                            self.skipped.cleanup.set(true);
                                        }
                                        return self
                                            .run_inner_copy(ctx, progress, Some(replace_existing))
                                            .await;
                                    }
                                    Err(rerr) => return Err(rerr.into()),
                                }
                            } else {
                                if cross_device_copy {
                                    self.skipped.cleanup.set(true);
                                }
                                return self
                                    .run_inner_copy(ctx, progress, Some(replace_existing))
                                    .await;
                            }
                        }
                        return Err(err.into());
                    }
                }
            }
            OpKind::Mkdir => {
                let existed = fs_safe::path_exists_no_follow(&self.to);
                compio::fs::create_dir_all(&self.to).await?;
                return Ok(OpResult::continue_dir(!existed));
            }
            OpKind::Remove => {
                compio::fs::remove_file(&self.from).await?;
            }
            OpKind::Rmdir => {
                compio::fs::remove_dir(&self.from).await?;
            }
            OpKind::Symlink { ref target } => {
                if self.from == self.to || fs_safe::same_inode(&self.from, &self.to) {
                    self.skipped.cleanup.set(true);
                    return Ok(OpResult::skip());
                }
                let mut replace_existing = false;
                if fs_safe::is_replaceable_entry(&self.to) {
                    match ctx.replace(self).await? {
                        ControlFlow::Continue(rep) => {
                            self.to = rep.path;
                            replace_existing = rep.replace_existing;
                        }
                        ControlFlow::Break(flow) => return Ok(flow),
                    }
                }
                let link_path = if replace_existing {
                    unique_staging_path(&self.to)
                } else {
                    self.to.clone()
                };
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(target, &link_path)?;
                }
                #[cfg(windows)]
                {
                    if target.is_dir() {
                        std::os::windows::fs::symlink_dir(target, &link_path)?;
                    } else {
                        std::os::windows::fs::symlink_file(target, &link_path)?;
                    }
                }
                if replace_existing
                    && let Err(err) = compio::fs::rename(&link_path, &self.to).await
                {
                    _ = compio::fs::remove_file(&link_path).await;
                    return Err(err.into());
                }
            }
        }
        Ok(OpResult::continue_with(None))
    }

    async fn run_inner_copy(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
        resolved_replace: Option<bool>,
    ) -> Result<OpResult, Box<dyn Error>> {
        let tracked = self.to.clone();
        crate::operation::actively_writing_add(tracked.clone());
        let result = self.copy(ctx, progress, resolved_replace).await;
        crate::operation::actively_writing_remove(&tracked);
        result
    }

    async fn copy(
        &mut self,
        ctx: &mut Context,
        mut progress: Progress,
        resolved_replace: Option<bool>,
    ) -> Result<OpResult, Box<dyn Error>> {
        if self.from == self.to || fs_safe::same_inode(&self.from, &self.to) {
            return Ok(OpResult::skip());
        }

        let replace_existing = match resolved_replace {
            Some(r) => r,
            None if fs_safe::is_replaceable_entry(&self.to) => match ctx.replace(self).await? {
                ControlFlow::Continue(target) => {
                    self.to = target.path;
                    target.replace_existing
                }
                ControlFlow::Break(flow) => return Ok(flow),
            },
            None => false,
        };

        // Always write into a sibling temporary file first and atomically move
        // it to `self.to` only once the transfer completes, so interrupting or
        // killing the process mid-copy never leaves a partial file under the
        // final filename, and non-replace copies never silently overwrite.
        let write_path = unique_staging_path(&self.to);

        let (from_file_open_result, metadata, to_file_open_result) = cosmic::iced::futures::join!(
            async {
                compio::fs::OpenOptions::new()
                    .read(true)
                    .open(&self.from)
                    .await
                    .with_context(|| format!("failed to open {} for reading", self.from.display(),))
            },
            async { compio::fs::metadata(&self.from).await.ok() },
            // This is atomic and ensures `write_path` is not created by any other process
            async {
                compio::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&write_path)
                    .await
            }
        );

        let from_file = match from_file_open_result {
            Ok(file) => file,
            Err(why) => {
                if let Ok(to_file) = to_file_open_result {
                    _ = to_file.close().await;
                    _ = compio::fs::remove_file(&write_path).await;
                }
                return Err(why.into());
            }
        };

        let mut to_file = match to_file_open_result {
            Ok(file) => file,
            Err(why) => {
                _ = from_file.close().await;
                #[cfg(feature = "gvfs")]
                if is_gvfs_fuse_path(&self.to)
                    || matches!(why.kind(), std::io::ErrorKind::Unsupported)
                {
                    return self
                        .gio_file_copy(ctx, progress, replace_existing)
                        .await
                        .map(|()| OpResult::continue_with(None))
                        .map_err(Into::into);
                }
                return Err(why)
                    .with_context(|| format!("failed to open {} for writing", write_path.display()))
                    .map_err(Into::into);
            }
        };
        progress.total_bytes = metadata.as_ref().map(|m| m.len());
        (ctx.on_progress)(self, &progress);

        if let Some(metadata) = metadata.as_ref()
            && let Err(why) = to_file.set_permissions(metadata.permissions()).await
        {
            // This error is not propagated upwards as some filesystems do not support setting permissions
            if !matches!(why.kind(), std::io::ErrorKind::Unsupported) {
                tracing::warn!(?why, "failed to set permissions for {}", self.to.display(),);
            }
        }

        // Prevent spamming the progress callbacks.
        let mut last_progress_update = Instant::now();
        // io_uring/IOCP requires transferring ownership of the buffer to the kernel.
        let mut buf_in = std::mem::take(&mut ctx.buf);
        // Track where the current read/write position is at.
        let mut pos = 0;

        loop {
            let BufResult(result, buf_out) = from_file.read_at(buf_in, pos).await;

            let count = match result {
                Ok(0) => {
                    buf_in = buf_out;
                    break;
                }
                Ok(count) => count,
                Err(why) => {
                    ctx.buf = buf_out;
                    _ = futures::future::join(from_file.close(), to_file.close()).await;
                    _ = compio::fs::remove_file(&write_path).await;

                    #[cfg(feature = "gvfs")]
                    if is_gvfs_fuse_path(&self.from) {
                        tracing::warn!(
                            ?why,
                            "read failed on gvfs FUSE path {}, falling back to gio copy",
                            self.from.display()
                        );
                        return self
                            .gio_file_copy(ctx, progress, replace_existing)
                            .await
                            .map(|()| OpResult::continue_with(None))
                            .map_err(Into::into);
                    }

                    tracing::error!("failed to read: {:?}", why);
                    return Err(why).context("failed to read")?;
                }
            };

            let BufResult(result, buf_out_slice) =
                to_file.write_all_at(buf_out.slice(..count), pos).await;
            let buf_out = buf_out_slice.into_inner();

            if let Err(why) = result {
                #[cfg(feature = "gvfs")]
                if let std::io::ErrorKind::Unsupported = why.kind() {
                    ctx.buf = buf_out;
                    _ = futures::future::join(from_file.close(), to_file.close()).await;
                    _ = compio::fs::remove_file(&write_path).await;
                    // XXX: Needs updating for flushing data to disk.
                    return self
                        .gio_file_copy(ctx, progress, replace_existing)
                        .await
                        .map(|_| OpResult::continue_with(None))
                        .map_err(Into::into);
                }

                tracing::error!("failed to write: {:?}", why);
                ctx.buf = buf_out;
                _ = futures::future::join(from_file.close(), to_file.close()).await;
                _ = compio::fs::remove_file(&write_path).await;
                return Err(why).context("failed to write")?;
            }

            progress.current_bytes += count as u64;
            pos += count as u64;

            // Avoid spamming progress messages too early.
            let current = Instant::now();
            if current.duration_since(last_progress_update).as_millis() > 49 {
                last_progress_update = current;
                (ctx.on_progress)(self, &progress);

                // Also check if the progress was cancelled.
                if let Err(state) = ctx.controller.check().await {
                    ctx.buf = buf_out;
                    tracing::warn!(
                        "operation to copy from {:?} to {:?} cancelled",
                        self.from,
                        self.to
                    );
                    _ = futures::future::join(from_file.close(), to_file.close()).await;
                    _ = compio::fs::remove_file(&write_path).await;
                    return Err(OperationError::from_state(state, &ctx.controller).into());
                }
            }

            buf_in = buf_out;
        }

        ctx.buf = buf_in;

        if let Some(metadata) = metadata.as_ref() {
            let mut times = fs::FileTimes::new();
            if let Ok(time) = metadata.modified() {
                times = times.set_modified(time);
            }
            if let Ok(time) = metadata.accessed() {
                times = times.set_accessed(time);
            }
            //TODO: upstream set_times implementation to compio?
            let op = AsyncifyFd::new(to_file.to_shared_fd(), move |file: &std::fs::File| {
                BufResult(file.set_times(times).map(|_| 0), ())
            });
            match compio::runtime::submit(op).await.0.map(|_| ()) {
                Ok(()) => {
                    tracing::info!("set times for {} to {:?}", self.to.display(), times);
                }
                Err(why) => {
                    if !matches!(why.kind(), std::io::ErrorKind::Unsupported) {
                        tracing::error!(?why, "failed to set times for {}", self.to.display());
                    }
                }
            }
        }

        let publish_res = if replace_existing {
            compio::fs::rename(&write_path, &self.to).await
        } else {
            let src = write_path.clone();
            let dst = self.to.clone();
            compio::runtime::spawn_blocking(move || fs_safe::rename_noreplace(&src, &dst))
                .await
                .map_err(|e| std::io::Error::other(format!("{e:?}")))?
        };
        if let Err(why) = publish_res {
            _ = to_file.close().await;
            _ = compio::fs::remove_file(&write_path).await;
            return Err(why)
                .with_context(|| {
                    format!(
                        "failed to move staged copy {} into place at {}",
                        write_path.display(),
                        self.to.display()
                    )
                })
                .map_err(Into::into);
        }

        Ok(OpResult::continue_with(Some(to_file)))
    }

    /// Fallback mechanism in the event that unsupported I/O error errors occur.
    /// Fixes unsupported errors when copying large files over MTP.
    /// TODO: Find what Gio.File does to work around this.
    #[cfg(feature = "gvfs")]
    async fn gio_file_copy(
        &self,
        ctx: &mut Context,
        mut progress: Progress,
        replace_existing: bool,
    ) -> Result<(), GioCopyError> {
        let from = gio::File::for_path(&self.from);
        let to = gio::File::for_path(&self.to);
        let copy_flags = if replace_existing {
            gio::FileCopyFlags::OVERWRITE | gio::FileCopyFlags::ALL_METADATA
        } else {
            gio::FileCopyFlags::ALL_METADATA
        };
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (pause_tx, mut pause_rx) = tokio::sync::watch::channel(false);

        let task = compio::runtime::spawn_blocking(move || {
            let glib_context = glib::MainContext::new();
            let glib_loop = glib::MainLoop::new(Some(&glib_context), false);
            glib_context.with_thread_default(move || {
                let glib_loop2 = glib_loop.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    // Create a future for copying the file with `gio::File`. This also creates a progress stream.
                    let (gio_copy_fut, mut progress_stream) = from.copy_future(
                        &to,
                        copy_flags,
                        glib::Priority::LOW,
                    );

                    let mut copy_fut = gio_copy_fut
                        .map(|result| result.map_err(GioCopyError::GLib))
                        .fuse();

                    let progress_fut = std::pin::pin!(async {
                        while let Some((current_bytes, _)) = progress_stream.next().await {
                            _ = progress_tx.send(current_bytes);
                        }

                        drop(progress_tx);
                        futures::future::pending::<()>().await;
                    });

                    let mut progress_fut = progress_fut.fuse();
                    let mut pause_rx2 = pause_rx.clone();

                    loop {
                        let until_paused = std::pin::pin!(pause_rx.wait_for(|paused| *paused));
                        futures::select! {
                            _ = &mut progress_fut => {},

                            result = &mut copy_fut => {
                                _ = tx.send(result.map(|_| ()));
                                glib_loop2.quit();
                                return;
                            }

                            _ = until_paused.fuse() => {
                                _ = pause_rx2.wait_for(|paused| !*paused).await;
                            }
                        }
                    }
                });

                glib_loop.run();
            })
        });

        let mut last_progress_update = Instant::now();
        let mut task = task.fuse();
        let mut rx = rx.fuse();

        loop {
            let until_paused = std::pin::pin!(ctx.controller.until_paused());
            futures::select! {
                value = progress_rx.recv().fuse() => {
                    if let Some(current_bytes) = value {
                        progress.current_bytes = current_bytes as u64;
                        let current = Instant::now();
                        if current.duration_since(last_progress_update).as_millis() > 49 {
                            last_progress_update = current;
                            (ctx.on_progress)(self, &progress);
                            // Also check if the progress was cancelled.
                            if let Err(state) = ctx.controller.check().await {
                                tracing::warn!(
                                    "operation to copy from {:?} to {:?} cancelled",
                                    self.from,
                                    self.to
                                );
                                return Err::<(), GioCopyError>(GioCopyError::Controller(
                                    OperationError::from_state(state, &ctx.controller),
                                ));
                            }
                        }
                    }
                }

                result = rx => return result.unwrap(),

                _ = task => (),

                _ = until_paused.fuse() => {
                    // Pauses an active copy while the controller state is paused.
                    _ = pause_tx.send(true);
                    ctx.controller.until_unpaused().await;
                    _ = pause_tx.send(false);
                }
            }
        }
    }
}
