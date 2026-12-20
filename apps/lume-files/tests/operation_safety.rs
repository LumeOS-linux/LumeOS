#![cfg(unix)]

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use cosmic::iced::futures::{StreamExt, channel::mpsc as futures_mpsc, future};
use cosmic_files::app::{DialogPage, Message as BackendMessage};
use cosmic_files::operation::recursive::{Context as CopyContext, Method as CopyMethod};
use cosmic_files::operation::{
    Controller, Operation, OperationError, OperationSelection, ReplaceResult,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        Self::in_root(&std::env::temp_dir(), prefix)
    }

    fn in_root(root: &Path, prefix: &str) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("lume-op-safety-{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Finds two writable temp directories located on different filesystems (`st_dev`).
fn two_device_tempdirs(prefix: &str) -> (TempDir, TempDir) {
    let mut candidates: Vec<PathBuf> = vec![
        std::env::temp_dir(),
        PathBuf::from("/dev/shm"),
        PathBuf::from("/var/tmp"),
    ];
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target"));
    }

    let mut usable: Vec<(u64, PathBuf)> = Vec::new();
    for root in candidates {
        if !root.is_dir() {
            continue;
        }
        let probe = root.join(format!(
            ".lume-dev-probe-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        if fs::create_dir(&probe).is_ok() {
            if let Ok(meta) = fs::metadata(&probe) {
                let dev = meta.dev();
                if !usable.iter().any(|(d, _)| *d == dev) {
                    usable.push((dev, root));
                }
            }
            let _ = fs::remove_dir(&probe);
        }
        if usable.len() >= 2 {
            break;
        }
    }

    assert!(
        usable.len() >= 2,
        "need two writable directories on different devices (found {usable:?})"
    );
    (
        TempDir::in_root(&usable[0].1, &format!("{prefix}-dev0")),
        TempDir::in_root(&usable[1].1, &format!("{prefix}-dev1")),
    )
}

fn run_operation(
    op: Operation,
    mut on_replace: impl FnMut(PathBuf, PathBuf, usize) -> ReplaceResult,
) -> (Result<OperationSelection, OperationError>, usize) {
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = tokio_rt.enter();
    let compio_rt = compio::runtime::RuntimeBuilder::new()
        .build()
        .expect("compio runtime");

    let prompts = Arc::new(AtomicUsize::new(0));
    let prompts_c = prompts.clone();

    let result = compio_rt.block_on(async move {
        let (tx, mut rx) = futures_mpsc::channel::<BackendMessage>(8);
        let msg_tx = Arc::new(tokio::sync::Mutex::new(tx));
        let controller = Controller::default();

        let op_fut = async move {
            let res = op.perform(&msg_tx, controller).await;
            drop(msg_tx);
            res
        };

        let msg_fut = async move {
            while let Some(msg) = rx.next().await {
                if let BackendMessage::DialogPush(
                    DialogPage::Replace {
                        from,
                        to,
                        conflict_count,
                        tx,
                        ..
                    },
                    _,
                ) = msg
                {
                    prompts_c.fetch_add(1, Ordering::SeqCst);
                    let from_path = from.path_opt().cloned().unwrap_or_default();
                    let to_path = to.path_opt().cloned().unwrap_or_default();
                    let answer = on_replace(from_path, to_path, conflict_count);
                    let _ = tx.send(answer).await;
                }
            }
        };

        future::join(msg_fut, op_fut).await.1
    });

    (result, prompts.load(Ordering::SeqCst))
}

/// Minimal stored-method ZIP writer supporting regular files and Unix symlinks
/// so extract safety tests need no extra dev-dependency in `lume-files`.
fn write_test_zip(path: &Path, entries: &[(&str, &[u8], bool)]) {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data, is_symlink) in entries {
        let offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&0u16.to_le_bytes()); // date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header (version made by = Unix = 3)
        let ext_attr: u32 = if is_symlink {
            0o120_777u32 << 16
        } else {
            0o100_644u32 << 16
        };
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20u16).to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&ext_attr.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    fs::write(path, out).expect("write zip");
}

/// Item 1: Moving two files with the same name from different folders in one
/// batch must prompt on conflict and never silently overwrite the first file.
#[test]
fn item1_move_same_name_batch_prompts_and_preserves_both() {
    let root = TempDir::new("item1-batch");
    let a = root.path().join("a");
    let b = root.path().join("b");
    let dest = root.path().join("dest");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::create_dir_all(&dest).unwrap();

    let fa = a.join("README.md");
    let fb = b.join("README.md");
    fs::write(&fa, "content-from-a").unwrap();
    fs::write(&fb, "content-from-b").unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![fa, fb],
            to: dest.clone(),
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::KeepBoth,
    );
    res.expect("move with KeepBoth should succeed");

    assert!(
        prompts >= 1,
        "expected at least one conflict prompt for duplicate filenames in batch, got {prompts}"
    );
    let mut contents: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        vec!["content-from-a".to_string(), "content-from-b".to_string()],
        "both files' contents must survive in destination"
    );
}

/// Item 1b: Moving onto a dangling symlink must not silently overwrite it;
/// `renameat2(RENAME_NOREPLACE)` / `symlink_metadata` must treat it as an
/// existing entry and raise a conflict prompt.
#[test]
fn item1_move_onto_broken_symlink_prompts_instead_of_overwriting() {
    let root = TempDir::new("item1-broken-symlink");
    let src = root.path().join("src");
    let dest = root.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();

    let from = src.join("note.txt");
    fs::write(&from, "incoming").unwrap();
    let dangling = dest.join("note.txt");
    symlink("/nonexistent/lume-dangling-target", &dangling).unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![from.clone()],
            to: dest,
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::Cancel,
    );
    res.expect("cancelled move returns Ok");

    assert_eq!(prompts, 1, "broken symlink at destination must prompt");
    assert!(
        fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink(),
        "dangling symlink must not be overwritten when cancelled"
    );
    assert_eq!(fs::read_to_string(&from).unwrap(), "incoming");
}

/// Item 6: Moving a file to the same directory accessed via a symlinked path
/// must NEVER delete the file even if a Replace handler would say Replace.
#[test]
fn item6_move_same_file_via_symlinked_dir_never_deletes() {
    let root = TempDir::new("item6-same-file");
    let real_dir = root.path().join("real");
    let link_dir = root.path().join("link");
    fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &link_dir).unwrap();

    let real_file = real_dir.join("precious.txt");
    fs::write(&real_file, "only-copy").unwrap();
    let link_file = link_dir.join("precious.txt");

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![link_file],
            to: real_dir.clone(),
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::Replace(false),
    );
    res.expect("moving file onto itself must not error");

    assert_eq!(prompts, 0, "same-inode move should be a no-op without Replace prompt");
    assert!(real_file.exists(), "the only copy of the file was deleted!");
    assert_eq!(fs::read_to_string(&real_file).unwrap(), "only-copy");
}

/// Item 6b: Copying a file to the same directory accessed via a symlinked path
/// should duplicate it cleanly instead of colliding with itself.
#[test]
fn item6_copy_same_file_via_symlinked_dir_duplicates_cleanly() {
    let root = TempDir::new("item6-copy-same-dir");
    let real_dir = root.path().join("real");
    let link_dir = root.path().join("link");
    fs::create_dir_all(&real_dir).unwrap();
    symlink(&real_dir, &link_dir).unwrap();

    let real_file = real_dir.join("doc.txt");
    fs::write(&real_file, "original").unwrap();

    let (res, prompts) = run_operation(
        Operation::Copy {
            paths: vec![link_dir.join("doc.txt")],
            to: real_dir.clone(),
        },
        |_from, _to, _count| ReplaceResult::Cancel,
    );
    res.expect("copy into same dir via symlink should succeed");

    assert_eq!(prompts, 0, "same-dir copy via symlink must duplicate without prompt");
    let entries: Vec<_> = fs::read_dir(&real_dir).unwrap().collect();
    assert_eq!(entries.len(), 2, "expected original and duplicated copy");
    assert_eq!(fs::read_to_string(&real_file).unwrap(), "original");
}

/// Item 5: Moving a directory with regular files, symlinks, and empty subdirs
/// across devices with `cross_device_copy: true` must copy everything cleanly
/// and leave the ENTIRE source tree intact without error.
#[test]
fn item5_cross_device_move_copy_mode_leaves_source_intact() {
    let (dev_a, dev_b) = two_device_tempdirs("item5-copy");
    let proj = dev_a.path().join("proj");
    fs::create_dir_all(proj.join("empty_sub")).unwrap();
    fs::create_dir_all(proj.join("nested")).unwrap();
    fs::write(proj.join("file.txt"), "hello").unwrap();
    fs::write(proj.join("nested/inner.txt"), "world").unwrap();
    symlink("file.txt", proj.join("link.txt")).unwrap();
    let solo_link = dev_a.path().join("solo_link");
    symlink("proj/file.txt", &solo_link).unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![proj.clone(), solo_link.clone()],
            to: dev_b.path().to_path_buf(),
            cross_device_copy: true,
        },
        |_from, _to, _count| ReplaceResult::Cancel,
    );
    res.expect("cross-device move with cross_device_copy=true must succeed");
    assert_eq!(prompts, 0);

    // Destination has full copy
    let dst_proj = dev_b.path().join("proj");
    assert_eq!(fs::read_to_string(dst_proj.join("file.txt")).unwrap(), "hello");
    assert_eq!(fs::read_to_string(dst_proj.join("nested/inner.txt")).unwrap(), "world");
    assert!(dst_proj.join("empty_sub").is_dir());
    assert!(
        fs::symlink_metadata(dst_proj.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(dev_b.path().join("solo_link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Source is completely untouched (including symlinks and empty subdirs!)
    assert_eq!(fs::read_to_string(proj.join("file.txt")).unwrap(), "hello");
    assert_eq!(fs::read_to_string(proj.join("nested/inner.txt")).unwrap(), "world");
    assert!(proj.join("empty_sub").is_dir(), "empty_sub was removed from source!");
    assert!(
        fs::symlink_metadata(proj.join("link.txt"))
            .is_ok_and(|m| m.file_type().is_symlink()),
        "symlink inside folder was removed from source!"
    );
    assert!(
        fs::symlink_metadata(&solo_link)
            .is_ok_and(|m| m.file_type().is_symlink()),
        "standalone symlink was removed from source!"
    );
}

/// Item 5b: Cross-device move with `cross_device_copy: false` (Cut+Paste) when
/// a child is skipped must NOT fail trying to `rmdir` the non-empty source dir.
#[test]
fn item5_cross_device_cut_paste_with_skip_does_not_fail_rmdir() {
    let (dev_a, dev_b) = two_device_tempdirs("item5-skip");
    let src_dir = dev_a.path().join("folder");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("a.txt"), "from-a").unwrap();
    fs::write(src_dir.join("b.txt"), "from-b").unwrap();

    let dst_dir = dev_b.path().join("folder");
    fs::create_dir_all(&dst_dir).unwrap();
    fs::write(dst_dir.join("b.txt"), "existing-b").unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![src_dir.clone()],
            to: dev_b.path().to_path_buf(),
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::Skip(false),
    );
    res.expect("cross-device move with a skipped child must not fail on rmdir");
    assert_eq!(prompts, 1);

    assert_eq!(fs::read_to_string(dst_dir.join("a.txt")).unwrap(), "from-a");
    assert_eq!(fs::read_to_string(dst_dir.join("b.txt")).unwrap(), "existing-b");
    assert!(!src_dir.join("a.txt").exists(), "moved child should be removed from source");
    assert_eq!(
        fs::read_to_string(src_dir.join("b.txt")).unwrap(),
        "from-b",
        "skipped child must stay in source"
    );
}

/// Item 9: While a copy is in progress, the destination MUST be written to a
/// sibling temporary file, never exposed under the final filename until complete.
#[test]
fn item9_copy_never_exposes_partial_file_at_final_name() {
    let root = TempDir::new("item9-partial");
    let src = root.path().join("big.bin");
    let dst = root.path().join("dst.bin");
    // 8 MiB ensures multiple 128 KiB copy chunks and at least one progress tick.
    let payload = vec![0x5Au8; 8 * 1024 * 1024];
    fs::write(&src, &payload).unwrap();

    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = tokio_rt.enter();
    let compio_rt = compio::runtime::RuntimeBuilder::new().build().unwrap();

    let saw_mid_copy = Arc::new(AtomicUsize::new(0));
    let exposed_early = Arc::new(AtomicUsize::new(0));
    let saw_c = saw_mid_copy.clone();
    let exposed_c = exposed_early.clone();
    let dst_c = dst.clone();

    let controller = Controller::default();
    let ctrl_c = controller.clone();

    let dst_for_op = dst.clone();
    let res = compio_rt.block_on(async move {
        let mut ctx = CopyContext::new(controller);
        ctx = ctx.on_progress(move |_op, progress| {
            // Fires immediately after opening the destination file (current_bytes == 0,
            // total_bytes == Some(len)) and during the transfer loop.
            if progress.total_bytes.is_some() {
                saw_c.fetch_add(1, Ordering::SeqCst);
                if dst_c.symlink_metadata().is_ok() {
                    exposed_c.fetch_add(1, Ordering::SeqCst);
                }
                if progress.current_bytes > 0 {
                    ctrl_c.cancel();
                }
            }
        });
        ctx.recursive_copy_or_move(vec![(src, dst_for_op)], CopyMethod::Copy)
            .await
    });

    assert!(
        saw_mid_copy.load(Ordering::SeqCst) >= 1,
        "expected progress callback during copy"
    );
    assert_eq!(
        exposed_early.load(Ordering::SeqCst),
        0,
        "final filename must not exist on disk while copy is still in progress"
    );
    if res.is_err() {
        assert!(
            dst.symlink_metadata().is_err(),
            "final filename must not exist after cancelled copy"
        );
    }
}

/// Other path (Rename): `Operation::Rename` must refuse to overwrite an existing
/// file instead of silently clobbering it.
#[test]
fn other_rename_refuses_to_overwrite_existing_file() {
    let root = TempDir::new("other-rename");
    let from = root.path().join("a.txt");
    let to = root.path().join("b.txt");
    fs::write(&from, "from-a").unwrap();
    fs::write(&to, "precious-b").unwrap();

    let (res, _) = run_operation(
        Operation::Rename {
            from: from.clone(),
            to: to.clone(),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res.is_err(), "Operation::Rename must fail when destination exists");
    assert_eq!(fs::read_to_string(&to).unwrap(), "precious-b");
    assert_eq!(fs::read_to_string(&from).unwrap(), "from-a");
}

/// Other path (Copy + GVFS fallback): Copying onto a broken symlink must prompt
/// and MUST NOT fall through `create_new(EEXIST)` into `gio_file_copy(OVERWRITE)`.
#[test]
fn other_copy_onto_broken_symlink_must_not_silently_overwrite() {
    let root = TempDir::new("other-copy-dangling");
    let src = root.path().join("src");
    let dest = root.path().join("dest");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dest).unwrap();

    let from = src.join("item.txt");
    fs::write(&from, "new-data").unwrap();
    let dangling = dest.join("item.txt");
    symlink("/nonexistent/copy-dangling-target", &dangling).unwrap();

    let (res, prompts) = run_operation(
        Operation::Copy {
            paths: vec![from],
            to: dest,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("cancelled copy returns Ok");
    assert_eq!(prompts, 1, "copying onto broken symlink must show conflict prompt");
    assert!(
        fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink(),
        "broken symlink was silently overwritten!"
    );
}

/// Other path (Move/Copy directory into itself, directly or via symlink): must
/// be refused without falling back to recursive copy/move and corrupting the folder.
#[test]
fn other_move_or_copy_dir_into_itself_is_refused() {
    let root = TempDir::new("other-dir-into-self");
    let dir = root.path().join("dir");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("keep.txt"), "safe").unwrap();
    let link = root.path().join("link_dir");
    symlink(&dir, &link).unwrap();

    // Direct move into descendant
    let (res1, _) = run_operation(
        Operation::Move {
            paths: vec![dir.clone()],
            to: sub.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res1.is_err(), "moving dir into its own subdirectory must fail");
    assert!(!sub.join("dir").exists(), "nested copy must not be created");
    assert_eq!(fs::read_to_string(sub.join("keep.txt")).unwrap(), "safe");

    // Move into descendant via symlink
    let (res2, _) = run_operation(
        Operation::Move {
            paths: vec![dir.clone()],
            to: link.join("sub"),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res2.is_err(), "moving dir into itself via symlink must fail");
    assert!(!sub.join("dir").exists(), "nested copy via symlink must not be created");
    assert_eq!(fs::read_to_string(sub.join("keep.txt")).unwrap(), "safe");

    // Copy into descendant via symlink
    let (res3, _) = run_operation(
        Operation::Copy {
            paths: vec![dir],
            to: link.join("sub"),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res3.is_err(), "copying dir into itself via symlink must fail");
    assert!(!sub.join("dir").exists(), "copied dir into itself must not be created");
}

/// Other path (NewFile): `Operation::NewFile` must use `create_new` and never
/// truncate an existing file.
#[test]
fn other_new_file_refuses_to_truncate_existing() {
    let root = TempDir::new("other-newfile");
    let file = root.path().join("existing.txt");
    fs::write(&file, "do-not-wipe").unwrap();

    let (res, _) = run_operation(Operation::NewFile { path: file.clone() }, |_f, _t, _c| {
        ReplaceResult::Cancel
    });
    assert!(res.is_err(), "NewFile must fail when path already exists");
    assert_eq!(fs::read_to_string(&file).unwrap(), "do-not-wipe");
}

/// Other path (Extract): extracting a zip must not overwrite through a symlink
/// pointing outside the extraction directory, nor collide with a broken symlink
/// at the target folder name.
#[test]
fn other_extract_blocks_zip_symlink_escape_and_dangling_collision() {
    let root = TempDir::new("other-extract");
    let outside = root.path().join("outside");
    let dest = root.path().join("dest");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&dest).unwrap();

    // Part A: broken symlink occupying `dest/escape`
    let dangling = dest.join("escape");
    symlink("/nonexistent/extract-target", &dangling).unwrap();

    let ok_zip = root.path().join("escape.zip");
    write_test_zip(&ok_zip, &[("hello.txt", b"hi", false)]);

    let (res_a, _) = run_operation(
        Operation::Extract {
            paths: Box::new([ok_zip]),
            to: dest.clone(),
            password: None,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res_a.expect("extract should pick unique directory when dangling symlink exists");
    assert!(
        fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink(),
        "dangling symlink at default extract dir name must not be clobbered"
    );

    // Part B: zip symlink pointing outside followed by file written through it
    let evil_zip = root.path().join("evil.zip");
    let outside_str = outside.to_str().unwrap().as_bytes();
    write_test_zip(
        &evil_zip,
        &[("out", outside_str, true), ("out/pwned.txt", b"bad", false)],
    );
    let (res_b, _) = run_operation(
        Operation::Extract {
            paths: Box::new([evil_zip]),
            to: dest,
            password: None,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res_b.is_err(), "zip writing through symlink outside target must fail");
    assert!(
        !outside.join("pwned.txt").exists(),
        "zip extraction escaped target directory through symlink!"
    );
}

/// Direct tests for `rename_noreplace` (Linux `renameat2(RENAME_NOREPLACE)`)
/// and its fallback (`lstat` + `linkat`/`unlink` + `rename`) on regular files,
/// dangling symlinks, and directories.
#[test]
fn item1_rename_noreplace_and_fallback_never_overwrite() {
    use cosmic_files::operation::fs_safe::{rename_noreplace, rename_noreplace_fallback};

    for (label, use_fallback) in [("renameat2", false), ("fallback", true)] {
        let root = TempDir::new(&format!("noreplace-{label}"));
        let run = |a: &Path, b: &Path| {
            if use_fallback {
                rename_noreplace_fallback(a, b)
            } else {
                rename_noreplace(a, b)
            }
        };

        // 1. Existing regular file must return AlreadyExists and keep both intact.
        let src = root.path().join("src.txt");
        let dst = root.path().join("dst.txt");
        fs::write(&src, "src").unwrap();
        fs::write(&dst, "dst").unwrap();
        let err = run(&src, &dst).expect_err("must refuse overwriting regular file");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{label}");
        assert_eq!(fs::read_to_string(&src).unwrap(), "src");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "dst");

        // 2. Existing dangling symlink must return AlreadyExists and stay intact.
        let dangling = root.path().join("dangling");
        symlink("/nonexistent/target", &dangling).unwrap();
        let err = run(&src, &dangling).expect_err("must refuse overwriting dangling symlink");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{label}");
        assert!(fs::symlink_metadata(&dangling).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&src).unwrap(), "src");

        // 3. Free destination moves regular file cleanly.
        let free = root.path().join("free.txt");
        run(&src, &free).expect("moving to free destination must succeed");
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(&free).unwrap(), "src");

        // 4. Free destination moves directory cleanly, occupied destination fails.
        let d_src = root.path().join("d_src");
        let d_occ = root.path().join("d_occ");
        let d_free = root.path().join("d_free");
        fs::create_dir_all(&d_src).unwrap();
        fs::create_dir_all(&d_occ).unwrap();
        fs::write(d_src.join("inside.txt"), "ok").unwrap();
        let err = run(&d_src, &d_occ).expect_err("must refuse overwriting existing dir");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{label}");
        run(&d_src, &d_free).expect("moving dir to free path must succeed");
        assert!(!d_src.exists());
        assert_eq!(fs::read_to_string(d_free.join("inside.txt")).unwrap(), "ok");
    }
}

/// Item 1c: Moving same-name batch with `Skip` preserves the second file in its
/// original folder; copying same-name batch also prompts and preserves both.
#[test]
fn item1_same_name_batch_skip_and_copy_preserve_both() {
    let root = TempDir::new("item1-skip-copy");
    let a = root.path().join("a");
    let b = root.path().join("b");
    let dest = root.path().join("dest");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    fs::create_dir_all(&dest).unwrap();

    let fa = a.join("README.md");
    let fb = b.join("README.md");
    fs::write(&fa, "alpha").unwrap();
    fs::write(&fb, "beta").unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![fa.clone(), fb.clone()],
            to: dest.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Skip(false),
    );
    res.expect("move with Skip should succeed");
    assert_eq!(prompts, 1);
    assert!(!fa.exists());
    assert_eq!(fs::read_to_string(dest.join("README.md")).unwrap(), "alpha");
    assert_eq!(fs::read_to_string(&fb).unwrap(), "beta");

    // Copy same-name batch into fresh dest with KeepBoth
    let dest2 = root.path().join("dest2");
    fs::create_dir_all(&dest2).unwrap();
    fs::write(&fa, "alpha2").unwrap();
    let (res2, prompts2) = run_operation(
        Operation::Copy {
            paths: vec![fa, fb],
            to: dest2.clone(),
        },
        |_f, _t, _c| ReplaceResult::KeepBoth,
    );
    res2.expect("copy with KeepBoth should succeed");
    assert_eq!(prompts2, 1);
    let mut vals: Vec<String> = fs::read_dir(&dest2)
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    vals.sort();
    assert_eq!(vals, vec!["alpha2".to_string(), "beta".to_string()]);
}

/// Item 6c: Hard-linked files sharing an inode on the same mount must never
/// lose content: Skip/Cancel keeps both links intact, and Replace moves the
/// source link out while preserving the destination entry and data.
#[test]
fn item6_move_hard_linked_same_inode_never_deletes() {
    let root = TempDir::new("item6-hardlink");
    let d1 = root.path().join("d1");
    let d2 = root.path().join("d2");
    fs::create_dir_all(&d1).unwrap();
    fs::create_dir_all(&d2).unwrap();
    let f1 = d1.join("shared.txt");
    let f2 = d2.join("shared.txt");
    fs::write(&f1, "shared-data").unwrap();
    fs::hard_link(&f1, &f2).unwrap();

    // Skip / Cancel keeps both hard links untouched.
    let (res_skip, prompts_skip) = run_operation(
        Operation::Move {
            paths: vec![f1.clone()],
            to: d2.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Skip(false),
    );
    res_skip.expect("skipping hard-link move should succeed");
    assert_eq!(prompts_skip, 1);
    assert_eq!(fs::read_to_string(&f1).unwrap(), "shared-data");
    assert_eq!(fs::read_to_string(&f2).unwrap(), "shared-data");

    // Replace removes the duplicate source link while preserving the file's data at `f2`.
    let (res_rep, prompts_rep) = run_operation(
        Operation::Move {
            paths: vec![f1.clone()],
            to: d2.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Replace(false),
    );
    res_rep.expect("replacing duplicate hard-link on same mount should succeed");
    assert_eq!(prompts_rep, 1);
    assert!(!f1.exists(), "source duplicate link should be removed after Replace");
    assert_eq!(fs::read_to_string(&f2).unwrap(), "shared-data");
}

/// Item 5c: Cross-device Cut+Paste (`cross_device_copy: false`) copies the
/// entire folder cleanly and removes the source only after everything succeeds.
#[test]
fn item5_cross_device_cut_paste_moves_cleanly_after_full_copy() {
    let (dev_a, dev_b) = two_device_tempdirs("item5-cut");
    let src_dir = dev_a.path().join("pack");
    fs::create_dir_all(src_dir.join("empty")).unwrap();
    fs::write(src_dir.join("one.txt"), "111").unwrap();
    symlink("one.txt", src_dir.join("sym.txt")).unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![src_dir.clone()],
            to: dev_b.path().to_path_buf(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("cross-device cut+paste should succeed");
    assert_eq!(prompts, 0);

    let dst_dir = dev_b.path().join("pack");
    assert_eq!(fs::read_to_string(dst_dir.join("one.txt")).unwrap(), "111");
    assert!(dst_dir.join("empty").is_dir());
    assert!(
        fs::symlink_metadata(dst_dir.join("sym.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(&src_dir).is_err(),
        "source folder should be removed only after full copy succeeds"
    );
}

/// Item 9b: Completed staged copy leaves exact contents at final name and zero
/// leftover `.cosmic-tmp-*` staging files.
#[test]
fn item9_completed_copy_cleans_up_staging_file() {
    let root = TempDir::new("item9-complete");
    let src_dir = root.path().join("src");
    let dst_dir = root.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    let src = src_dir.join("data.bin");
    let payload: Vec<u8> = (0u8..=255).cycle().take(512 * 1024).collect();
    fs::write(&src, &payload).unwrap();

    let (res, prompts) = run_operation(
        Operation::Copy {
            paths: vec![src],
            to: dst_dir.clone(),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("copy must succeed");
    assert_eq!(prompts, 0);
    assert_eq!(fs::read(dst_dir.join("data.bin")).unwrap(), payload);
    let entries: Vec<_> = fs::read_dir(&dst_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1, "no temporary staging files may remain: {entries:?}");
}

/// Other path (Compress): compressing into an already-existing archive path
/// must refuse to truncate it and leave no stray temp file behind.
#[test]
fn other_compress_refuses_to_truncate_existing_archive() {
    let root = TempDir::new("other-compress");
    let file = root.path().join("hello.txt");
    let existing = root.path().join("out.zip");
    fs::write(&file, "payload").unwrap();
    fs::write(&existing, "keep-existing-archive").unwrap();

    let (res, _) = run_operation(
        Operation::Compress {
            paths: vec![file],
            to: existing.clone(),
            archive_type: cosmic_files::app::ArchiveType::Zip,
            password: None,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    assert!(res.is_err(), "Compress must refuse to overwrite existing destination");
    assert_eq!(fs::read_to_string(&existing).unwrap(), "keep-existing-archive");
    let entries: Vec<_> = fs::read_dir(root.path()).unwrap().collect();
    assert_eq!(entries.len(), 2, "staging temp file must be cleaned up on error");
}

/// Item 5d: Cross-device Cut+Paste (`cross_device_copy: false`) cancelled on a
/// conflict mid-folder must leave the entire source directory intact.
#[test]
fn item5_cross_device_cut_paste_cancel_preserves_entire_source() {
    let (dev_a, dev_b) = two_device_tempdirs("item5-cancel");
    let src_dir = dev_a.path().join("folder");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(src_dir.join("a.txt"), "from-a").unwrap();
    fs::write(src_dir.join("b.txt"), "from-b").unwrap();

    let dst_dir = dev_b.path().join("folder");
    fs::create_dir_all(&dst_dir).unwrap();
    fs::write(dst_dir.join("b.txt"), "existing-b").unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![src_dir.clone()],
            to: dev_b.path().to_path_buf(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("cancelled move returns Ok");
    assert_eq!(prompts, 1);
    assert_eq!(fs::read_to_string(src_dir.join("a.txt")).unwrap(), "from-a");
    assert_eq!(fs::read_to_string(src_dir.join("b.txt")).unwrap(), "from-b");
    assert_eq!(fs::read_to_string(dst_dir.join("b.txt")).unwrap(), "existing-b");
}

/// Item 9c: Staging path stays under NAME_MAX even for very long UTF-8 filenames.
#[test]
fn item9_long_utf8_filename_copies_cleanly_via_staging() {
    let root = TempDir::new("item9-long-name");
    let src_dir = root.path().join("src");
    let dst_dir = root.path().join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // 244 bytes of multi-byte UTF-8 ("é" is 2 bytes, 120 * 2 + 4 = 244 bytes < 255).
    let long_name = format!("{}.txt", "é".repeat(120));
    let src = src_dir.join(&long_name);
    fs::write(&src, "long-name-content").unwrap();

    let (res, prompts) = run_operation(
        Operation::Copy {
            paths: vec![src],
            to: dst_dir.clone(),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("copying 244-byte UTF-8 filename must not hit ENAMETOOLONG on staging");
    assert_eq!(prompts, 0);
    assert_eq!(
        fs::read_to_string(dst_dir.join(&long_name)).unwrap(),
        "long-name-content"
    );
}

/// Other path (Extract): valid zip with regular files and an internal relative
/// symlink still extracts cleanly with our symlink-escape guard active.
#[test]
fn other_extract_valid_zip_with_relative_symlink_succeeds() {
    let root = TempDir::new("other-extract-valid");
    let dest = root.path().join("dest");
    fs::create_dir_all(&dest).unwrap();

    let zip_path = root.path().join("valid.zip");
    write_test_zip(
        &zip_path,
        &[
            ("sub/file.txt", b"hello", false),
            ("link.txt", b"sub/file.txt", true),
        ],
    );

    let (res, _) = run_operation(
        Operation::Extract {
            paths: Box::new([zip_path]),
            to: dest.clone(),
            password: None,
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res.expect("extracting valid zip with internal symlink must succeed");
    let extracted = dest.join("valid");
    assert_eq!(fs::read_to_string(extracted.join("sub/file.txt")).unwrap(), "hello");
    assert!(
        fs::symlink_metadata(extracted.join("link.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_link(extracted.join("link.txt")).unwrap(),
        Path::new("sub/file.txt")
    );
}

/// Other path (Rename): renaming to a free path and no-op self-rename succeed.
#[test]
fn other_rename_free_target_and_self_succeed() {
    let root = TempDir::new("other-rename-ok");
    let a = root.path().join("a.txt");
    let b = root.path().join("b.txt");
    fs::write(&a, "data").unwrap();

    let (res_self, _) = run_operation(
        Operation::Rename {
            from: a.clone(),
            to: a.clone(),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res_self.expect("self-rename is a no-op");
    assert_eq!(fs::read_to_string(&a).unwrap(), "data");

    let (res_move, _) = run_operation(
        Operation::Rename {
            from: a.clone(),
            to: b.clone(),
        },
        |_f, _t, _c| ReplaceResult::Cancel,
    );
    res_move.expect("rename to free path must succeed");
    assert!(!a.exists());
    assert_eq!(fs::read_to_string(&b).unwrap(), "data");
}

/// Review defect 2: `rename_noreplace_fallback` must never delete `to` when
/// `from` disappears between `linkat` and `unlink`, while still rolling back
/// `to` when `from` remains on disk (e.g. read-only source directory).
#[test]
fn review_defect2_fallback_never_deletes_sole_copy_and_rolls_back_readonly() {
    use cosmic_files::operation::fs_safe;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    let root = TempDir::new("rev-defect2");

    // 1. Concurrent unlink of `from` triggered right after `to` appears via linkat.
    for i in 0..120 {
        let from = root.path().join(format!("from_{i}.txt"));
        let to = root.path().join(format!("to_{i}.txt"));
        let payload = format!("precious-{i}");
        fs::write(&from, &payload).unwrap();

        let done = Arc::new(AtomicBool::new(false));
        let done_t = done.clone();
        let from_t = from.clone();
        let to_t = to.clone();
        let handle = std::thread::spawn(move || {
            while !done_t.load(Ordering::Acquire) {
                if fs::symlink_metadata(&to_t).is_ok() {
                    let _ = fs::remove_file(&from_t);
                    break;
                }
                std::hint::spin_loop();
            }
        });

        let _ = fs_safe::rename_noreplace_fallback(&from, &to);
        done.store(true, Ordering::Release);
        handle.join().unwrap();

        // Since the helper only removes `from` after `to` exists, `to` must
        // ALWAYS survive with the original content intact.
        assert!(
            fs_safe::path_exists_no_follow(&to),
            "iteration {i}: fallback deleted destination after concurrent unlink of source"
        );
        assert_eq!(fs::read_to_string(&to).unwrap(), payload);
    }

    // 2. Read-only source directory: `from` still exists with same inode, so
    // rollback must remove `to` and preserve `from`. (Skip when running as
    // root, which bypasses POSIX mode 0o555 via CAP_DAC_OVERRIDE.)
    let ro_dir = root.path().join("ro");
    let dst_dir = root.path().join("dst");
    fs::create_dir_all(&ro_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    let ro_from = ro_dir.join("locked.txt");
    let ro_to = dst_dir.join("locked.txt");
    fs::write(&ro_from, "stay-here").unwrap();
    if !running_as_root() {
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let res = fs_safe::rename_noreplace_fallback(&ro_from, &ro_to);
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(res.is_err(), "unlink in read-only source dir must fail");
        assert_eq!(fs::read_to_string(&ro_from).unwrap(), "stay-here");
        assert!(
            !fs_safe::path_exists_no_follow(&ro_to),
            "rollback must remove `to` when `from` still exists with the same inode"
        );
    }

    // 3. Distinct inodes or missing source never qualify as a removable duplicate link.
    let other = dst_dir.join("other.txt");
    fs::write(&other, "different-inode").unwrap();
    assert!(!fs_safe::is_safe_duplicate_hard_link(&ro_from, &other));
    assert!(!fs_safe::is_safe_duplicate_hard_link(&ro_from, &ro_from));
}

/// Review defect 3: "Apply to all" on an earlier pre-existing conflict must
/// still prompt again when a later item collides with a destination created by
/// this very same operation (both Move and Copy).
#[test]
fn review_defect3_apply_to_all_still_prompts_on_intra_batch_target() {
    let root = TempDir::new("rev-defect3");

    // Move case: [a/README.md, c/foo, b/README.md] -> dest (which already has foo).
    let a = root.path().join("a");
    let b = root.path().join("b");
    let c = root.path().join("c");
    let dest = root.path().join("dest");
    for d in [&a, &b, &c, &dest] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(a.join("README.md"), "readme-a").unwrap();
    fs::write(b.join("README.md"), "readme-b").unwrap();
    fs::write(c.join("foo"), "new-foo").unwrap();
    fs::write(dest.join("foo"), "old-foo").unwrap();

    let mut prompted_names = Vec::new();
    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![a.join("README.md"), c.join("foo"), b.join("README.md")],
            to: dest.clone(),
            cross_device_copy: false,
        },
        |_from, to, _count| {
            let name = to.file_name().unwrap().to_string_lossy().into_owned();
            prompted_names.push(name.clone());
            if name == "foo" {
                ReplaceResult::Replace(true)
            } else {
                ReplaceResult::KeepBoth
            }
        },
    );
    res.expect("move should succeed");
    assert_eq!(prompts, 2, "must prompt again for intra-batch README.md collision: {prompted_names:?}");
    assert_eq!(prompted_names, vec!["foo".to_string(), "README.md".to_string()]);
    assert_eq!(fs::read_to_string(dest.join("foo")).unwrap(), "new-foo");
    let mut readmes: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("README"))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    readmes.sort();
    assert_eq!(readmes, vec!["readme-a".to_string(), "readme-b".to_string()]);

    // Copy case: same batch into a fresh destination with pre-existing `foo`.
    let dest2 = root.path().join("dest2");
    fs::create_dir_all(&dest2).unwrap();
    fs::write(a.join("README.md"), "copy-a").unwrap();
    fs::write(b.join("README.md"), "copy-b").unwrap();
    fs::write(c.join("foo"), "copy-foo").unwrap();
    fs::write(dest2.join("foo"), "old-foo").unwrap();

    let mut prompted2 = Vec::new();
    let (res2, prompts2) = run_operation(
        Operation::Copy {
            paths: vec![a.join("README.md"), c.join("foo"), b.join("README.md")],
            to: dest2.clone(),
        },
        |_from, to, _count| {
            let name = to.file_name().unwrap().to_string_lossy().into_owned();
            prompted2.push(name.clone());
            if name == "foo" {
                ReplaceResult::Replace(true)
            } else {
                ReplaceResult::KeepBoth
            }
        },
    );
    res2.expect("copy should succeed");
    assert_eq!(prompts2, 2, "copy must also re-prompt on intra-batch target: {prompted2:?}");
    assert_eq!(prompted2, vec!["foo".to_string(), "README.md".to_string()]);
    let mut readmes2: Vec<String> = fs::read_dir(&dest2)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("README"))
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    readmes2.sort();
    assert_eq!(readmes2, vec!["copy-a".to_string(), "copy-b".to_string()]);
}

/// Review defect 4 (side 1): Cancelling a folder move on the 3rd conflict rolls
/// back hard links created during the cancelled attempt, so repeating the move
/// with Replace moves every file and leaves 0 files behind in the source.
#[test]
fn review_defect4_retry_after_cancelled_move_clears_source_completely() {
    let root = TempDir::new("rev-defect4-retry");
    let src_parent = root.path().join("src_parent");
    let dst_parent = root.path().join("dst_parent");
    let src_pack = src_parent.join("pack");
    let dst_pack = dst_parent.join("pack");
    fs::create_dir_all(src_pack.join("nested")).unwrap();
    fs::create_dir_all(&dst_pack).unwrap();

    for i in 1..=40 {
        fs::write(src_pack.join(format!("f{i:02}.txt")), format!("src-{i:02}")).unwrap();
    }
    fs::write(src_pack.join("nested/n.txt"), "src-nested").unwrap();
    for conflict in [1, 20, 40] {
        fs::write(
            dst_pack.join(format!("f{conflict:02}.txt")),
            format!("dst-old-{conflict:02}"),
        )
        .unwrap();
    }

    // Attempt 1: Replace on first two conflicts, Cancel on third.
    let mut seen = 0usize;
    let (res1, prompts1) = run_operation(
        Operation::Move {
            paths: vec![src_pack.clone()],
            to: dst_parent.clone(),
            cross_device_copy: false,
        },
        |_from, _to, _count| {
            seen += 1;
            if seen < 3 {
                ReplaceResult::Replace(false)
            } else {
                ReplaceResult::Cancel
            }
        },
    );
    res1.expect("cancelled move returns Ok");
    assert_eq!(prompts1, 3);

    // Every source file must still be intact, and freshly created links/dirs rolled back.
    for i in 1..=40 {
        assert_eq!(
            fs::read_to_string(src_pack.join(format!("f{i:02}.txt"))).unwrap(),
            format!("src-{i:02}")
        );
    }
    assert_eq!(fs::read_to_string(src_pack.join("nested/n.txt")).unwrap(), "src-nested");
    assert!(
        !dst_pack.join("nested").exists(),
        "empty subfolder created during cancelled move should be cleaned up"
    );

    // Attempt 2: repeat the move with Replace(apply_to_all = true).
    let (res2, _prompts2) = run_operation(
        Operation::Move {
            paths: vec![src_pack.clone()],
            to: dst_parent.clone(),
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::Replace(true),
    );
    res2.expect("retried move must succeed");
    assert!(
        !src_pack.exists(),
        "source folder must be completely gone after retried move"
    );
    for i in 1..=40 {
        assert_eq!(
            fs::read_to_string(dst_pack.join(format!("f{i:02}.txt"))).unwrap(),
            format!("src-{i:02}")
        );
    }
    assert_eq!(fs::read_to_string(dst_pack.join("nested/n.txt")).unwrap(), "src-nested");
}

/// Review defect 4 (side 2): Moving onto the same entry via a symlinked folder
/// (even when the file also has another hard link so `nlink >= 2`) or onto a
/// pre-existing hard link must never delete the sole directory entry.
#[test]
fn review_defect4_never_deletes_sole_entry_via_symlink_or_preexisting_hardlink() {
    use cosmic_files::operation::fs_safe;

    let root = TempDir::new("rev-defect4-safe");
    let real = root.path().join("real");
    let pack = real.join("pack");
    let extra = root.path().join("extra");
    let link = root.path().join("link");
    fs::create_dir_all(&pack).unwrap();
    fs::create_dir_all(&extra).unwrap();
    symlink(&real, &link).unwrap();

    let f_real = pack.join("only.txt");
    let f_link = link.join("pack/only.txt");
    fs::write(&f_real, "keep-me").unwrap();
    // Give `only.txt` a second hard link elsewhere (`nlink == 2`) to prove
    // symlinked-folder / bind-mount detection does not rely solely on `nlink == 1`.
    fs::hard_link(&f_real, extra.join("backup.txt")).unwrap();

    assert!(
        !fs_safe::is_safe_duplicate_hard_link(&f_link, &f_real),
        "same entry seen through a symlinked directory must never be treated as removable duplicate"
    );

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![link.join("pack")],
            to: real.clone(),
            cross_device_copy: false,
        },
        |_from, _to, _count| ReplaceResult::Replace(true),
    );
    res.expect("symlinked same-folder move must be a safe no-op");
    assert_eq!(prompts, 0);
    assert_eq!(fs::read_to_string(&f_real).unwrap(), "keep-me");
}

/// Review defect 5: Returned selection after Move with Keep Both, Skip, and
/// Replace must contain only newly placed destination paths (never the old
/// untouched target, and never duplicated by the cleanup op).
#[test]
fn review_defect5_selection_accurate_after_keep_both_skip_and_replace() {
    let root = TempDir::new("rev-defect5");

    // 1. Keep Both: must select ONLY `x (Copy 1).txt`, never the old `x.txt`.
    let s1 = root.path().join("s1");
    let d1 = root.path().join("d1");
    fs::create_dir_all(&s1).unwrap();
    fs::create_dir_all(&d1).unwrap();
    fs::write(s1.join("x.txt"), "new-kb").unwrap();
    fs::write(d1.join("x.txt"), "old-kb").unwrap();
    let (res1, _) = run_operation(
        Operation::Move {
            paths: vec![s1.join("x.txt")],
            to: d1.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::KeepBoth,
    );
    let sel1 = res1.expect("KeepBoth move must succeed");
    assert_eq!(
        sel1.selected,
        vec![d1.join("x (Copy 1).txt")],
        "KeepBoth selection must not include pre-existing x.txt"
    );

    // 2. Skip: must select NOTHING (old `x.txt` was untouched).
    let s2 = root.path().join("s2");
    let d2 = root.path().join("d2");
    fs::create_dir_all(&s2).unwrap();
    fs::create_dir_all(&d2).unwrap();
    fs::write(s2.join("x.txt"), "new-skip").unwrap();
    fs::write(d2.join("x.txt"), "old-skip").unwrap();
    let (res2, _) = run_operation(
        Operation::Move {
            paths: vec![s2.join("x.txt")],
            to: d2.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Skip(false),
    );
    let sel2 = res2.expect("Skip move must succeed");
    assert!(
        sel2.selected.is_empty(),
        "Skip selection must be empty, got {:?}",
        sel2.selected
    );

    // 3. Replace: must select `x.txt` exactly once (not duplicated by cleanup op).
    let s3 = root.path().join("s3");
    let d3 = root.path().join("d3");
    fs::create_dir_all(&s3).unwrap();
    fs::create_dir_all(&d3).unwrap();
    fs::write(s3.join("x.txt"), "new-rep").unwrap();
    fs::write(d3.join("x.txt"), "old-rep").unwrap();
    let (res3, _) = run_operation(
        Operation::Move {
            paths: vec![s3.join("x.txt")],
            to: d3.clone(),
            cross_device_copy: false,
        },
        |_f, _t, _c| ReplaceResult::Replace(false),
    );
    let sel3 = res3.expect("Replace move must succeed");
    assert_eq!(sel3.selected, vec![d3.join("x.txt")]);
}

/// Round-2 defect 1: Accepting Replace on several files and then cancelling
/// must restore EVERY replaced destination file back to its original name and
/// old content (for both Move and Copy), leaving zero missing names and zero
/// stray `.cosmic-bak-*` files, while keeping a visible recognizable backup
/// on disk while the operation is still in flight (so SIGKILL preserves it).
#[test]
fn round2_defect1_replace_then_cancel_restores_old_destination_for_move_and_copy() {
    for is_move in [true, false] {
        let label = if is_move { "move" } else { "copy" };
        let root = TempDir::new(&format!("r2-d1-{label}"));
        let src_parent = root.path().join("src");
        let dst_parent = root.path().join("dst");
        let src_pack = src_parent.join("pack");
        let dst_pack = dst_parent.join("pack");
        fs::create_dir_all(&src_pack).unwrap();
        fs::create_dir_all(&dst_pack).unwrap();

        for i in 0..6 {
            fs::write(src_pack.join(format!("f{i}.txt")), format!("new-{i}")).unwrap();
            fs::write(dst_pack.join(format!("f{i}.txt")), format!("old-{i}")).unwrap();
        }

        let op = if is_move {
            Operation::Move {
                paths: vec![src_pack.clone()],
                to: dst_parent.clone(),
                cross_device_copy: false,
            }
        } else {
            Operation::Copy {
                paths: vec![src_pack.clone()],
                to: dst_parent.clone(),
            }
        };

        let mut seen = 0usize;
        let mut saw_visible_backup = false;
        let dst_pack_check = dst_pack.clone();
        let (res, prompts) = run_operation(op, |_from, _to, _count| {
            seen += 1;
            if seen == 2 {
                // After the 1st Replace, verify an adjacent visible (non-dot)
                // backup with the original filename prefix exists on disk.
                let backups: Vec<String> = fs::read_dir(&dst_pack_check)
                    .unwrap()
                    .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.') && n.contains(".cosmic-bak-"))
                    .collect();
                if backups.len() == 1 && backups[0].starts_with('f') {
                    let content = fs::read_to_string(dst_pack_check.join(&backups[0])).unwrap();
                    if content.starts_with("old-") {
                        saw_visible_backup = true;
                    }
                }
            }
            if seen <= 3 {
                ReplaceResult::Replace(false)
            } else {
                ReplaceResult::Cancel
            }
        });
        res.expect("cancelled op returns Ok");
        assert_eq!(prompts, 4, "{label}: expected 4 prompts");
        assert!(
            saw_visible_backup,
            "{label}: expected a visible recognizable .cosmic-bak-* file on disk mid-operation"
        );

        // Destination must have all 6 original names with their OLD contents and no stray backups.
        let mut dst_names: Vec<String> = fs::read_dir(&dst_pack)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        dst_names.sort();
        assert_eq!(
            dst_names,
            vec!["f0.txt", "f1.txt", "f2.txt", "f3.txt", "f4.txt", "f5.txt"],
            "{label}: destination names must match pre-operation state after Replace+Cancel"
        );
        for i in 0..6 {
            assert_eq!(
                fs::read_to_string(dst_pack.join(format!("f{i}.txt"))).unwrap(),
                format!("old-{i}"),
                "{label}: f{i}.txt must be restored to old content"
            );
            assert_eq!(
                fs::read_to_string(src_pack.join(format!("f{i}.txt"))).unwrap(),
                format!("new-{i}"),
                "{label}: source f{i}.txt must remain intact"
            );
        }
    }
}

/// Round-2 defects 2 & 4:
/// - Moving twin folders `[a/pack, c/foo, b/pack]` onto a dest containing `foo`
///   with Replace+Apply-to-all on `foo` must still prompt before overwriting
///   files inside `a/pack` (checking ancestor dirs in `created_dests`).
/// - Moving 30 same-name `README.md` files (+ pre-existing `foo`) with
///   Replace+Apply-to-all asks at most 2 times (once for `foo`, once for the
///   intra-batch `README.md` collision), never 29 times.
/// - Skip+Apply-to-all applies to both pre-existing and intra-batch targets (1 prompt).
#[test]
fn round2_defect2_and_4_apply_to_all_twin_folders_and_30_same_name_files() {
    // 1. Twin folders [a/pack, c/foo, b/pack] with pre-existing dest/foo.
    {
        let root = TempDir::new("r2-d2-twin");
        let a_pack = root.path().join("a/pack");
        let b_pack = root.path().join("b/pack");
        let c = root.path().join("c");
        let dest = root.path().join("dest");
        for d in [&a_pack, &b_pack, &c, &dest] {
            fs::create_dir_all(d).unwrap();
        }
        for i in 0..5 {
            fs::write(a_pack.join(format!("f{i}.txt")), format!("a-{i}")).unwrap();
            fs::write(b_pack.join(format!("f{i}.txt")), format!("b-{i}")).unwrap();
        }
        fs::write(c.join("foo"), "new-foo").unwrap();
        fs::write(dest.join("foo"), "old-foo").unwrap();

        let mut prompted = Vec::new();
        let (res, prompts) = run_operation(
            Operation::Move {
                paths: vec![a_pack.clone(), c.join("foo"), b_pack.clone()],
                to: dest.clone(),
                cross_device_copy: false,
            },
            |_from, to, _count| {
                let name = to.file_name().unwrap().to_string_lossy().into_owned();
                prompted.push(name.clone());
                if name == "foo" {
                    ReplaceResult::Replace(true)
                } else {
                    ReplaceResult::Skip(true)
                }
            },
        );
        res.expect("twin folder move must succeed");
        assert_eq!(prompts, 2, "must re-prompt once for twin folder files: {prompted:?}");
        assert_eq!(fs::read_to_string(dest.join("foo")).unwrap(), "new-foo");
        for i in 0..5 {
            assert_eq!(
                fs::read_to_string(dest.join(format!("pack/f{i}.txt"))).unwrap(),
                format!("a-{i}"),
                "a/pack file must not be silently overwritten by b/pack"
            );
            assert_eq!(
                fs::read_to_string(b_pack.join(format!("f{i}.txt"))).unwrap(),
                format!("b-{i}"),
                "skipped b/pack file must remain intact in source"
            );
        }
    }

    // 2. 30 README.md files + pre-existing `foo`, Replace(apply_to_all = true) -> 2 prompts max.
    {
        let root = TempDir::new("r2-d4-replace30");
        let dest = root.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("foo"), "old-foo").unwrap();

        let mut paths = Vec::new();
        let d0 = root.path().join("d00");
        fs::create_dir_all(&d0).unwrap();
        fs::write(d0.join("README.md"), "readme-00").unwrap();
        paths.push(d0.join("README.md"));

        let c = root.path().join("c");
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("foo"), "new-foo").unwrap();
        paths.push(c.join("foo"));

        for i in 1..30 {
            let d = root.path().join(format!("d{i:02}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("README.md"), format!("readme-{i:02}")).unwrap();
            paths.push(d.join("README.md"));
        }

        let (res, prompts) = run_operation(
            Operation::Move {
                paths,
                to: dest.clone(),
                cross_device_copy: false,
            },
            |_from, _to, _count| ReplaceResult::Replace(true),
        );
        res.expect("30 README move with Replace(all) must succeed");
        assert_eq!(
            prompts, 2,
            "expected exactly 2 prompts (1 for foo, 1 for intra-batch README.md), got {prompts}"
        );
        assert_eq!(fs::read_to_string(dest.join("foo")).unwrap(), "new-foo");
        assert_eq!(fs::read_to_string(dest.join("README.md")).unwrap(), "readme-29");
    }

    // 3. 30 README.md files + pre-existing `foo`, Skip(apply_to_all = true) -> 1 prompt total.
    {
        let root = TempDir::new("r2-d4-skip30");
        let dest = root.path().join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("foo"), "old-foo").unwrap();

        let mut paths = Vec::new();
        let d0 = root.path().join("d00");
        fs::create_dir_all(&d0).unwrap();
        fs::write(d0.join("README.md"), "readme-00").unwrap();
        paths.push(d0.join("README.md"));

        let c = root.path().join("c");
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("foo"), "new-foo").unwrap();
        paths.push(c.join("foo"));

        for i in 1..30 {
            let d = root.path().join(format!("d{i:02}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("README.md"), format!("readme-{i:02}")).unwrap();
            paths.push(d.join("README.md"));
        }

        let (res, prompts) = run_operation(
            Operation::Move {
                paths,
                to: dest.clone(),
                cross_device_copy: false,
            },
            |_from, _to, _count| ReplaceResult::Skip(true),
        );
        res.expect("30 README move with Skip(all) must succeed");
        assert_eq!(prompts, 1, "Skip(all) must apply everywhere with 1 prompt");
        assert_eq!(fs::read_to_string(dest.join("foo")).unwrap(), "old-foo");
        assert_eq!(fs::read_to_string(dest.join("README.md")).unwrap(), "readme-00");
        for i in 1..30 {
            assert_eq!(
                fs::read_to_string(root.path().join(format!("d{i:02}/README.md"))).unwrap(),
                format!("readme-{i:02}")
            );
        }
    }
}

/// Round-2 defect 3:
/// - Once cleanup starts, cancellation is ignored so all source links finish
///   cleaning up instead of being stranded behind.
/// - If cleanup encounters an error on some items, it still cleans the rest
///   and returns an error stating how many items remained; retrying empties
///   the source completely.
#[test]
fn round2_defect3_cleanup_ignores_cancel_continues_on_error_and_retry_empties_source() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    // Part A: Cancelling once cleanup begins must still complete cleanup and empty source.
    {
        let root = TempDir::new("r2-d3-cancel-cleanup");
        let src_pack = root.path().join("src/pack");
        let dst_pack = root.path().join("dst/pack");
        fs::create_dir_all(&src_pack).unwrap();
        fs::create_dir_all(&dst_pack).unwrap();
        for i in 0..120 {
            fs::write(src_pack.join(format!("f{i:03}.txt")), format!("v-{i:03}")).unwrap();
        }
        fs::write(dst_pack.join("f000.txt"), "old-000").unwrap();

        let tokio_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = tokio_rt.enter();
        let compio_rt = compio::runtime::RuntimeBuilder::new().build().unwrap();

        let controller = Controller::default();
        let ctrl_cb = controller.clone();
        let cancelled_once = Arc::new(AtomicBool::new(false));
        let cancelled_cb = cancelled_once.clone();

        let res = compio_rt.block_on(async move {
            let mut ctx = CopyContext::new(controller);
            ctx = ctx
                .on_progress(move |op, _prog| {
                    if op.is_cleanup && !cancelled_cb.swap(true, Ordering::SeqCst) {
                        ctrl_cb.cancel();
                    }
                })
                .on_replace(|_op, _count| Box::pin(async { ReplaceResult::Replace(true) }));
            ctx.recursive_copy_or_move(
                vec![(src_pack.clone(), dst_pack.clone())],
                CopyMethod::Move {
                    cross_device_copy: false,
                },
            )
            .await
        });
        assert!(cancelled_once.load(Ordering::SeqCst), "must have triggered cancel during cleanup");
        res.expect("cleanup must finish even when cancelled after point of no return");
        assert!(
            !root.path().join("src/pack").exists(),
            "source folder must be completely removed when cancel arrives during cleanup"
        );
        for i in 0..120 {
            assert_eq!(
                fs::read_to_string(root.path().join(format!("dst/pack/f{i:03}.txt"))).unwrap(),
                format!("v-{i:03}")
            );
        }
    }

    // Part B: Error on some items during cleanup must continue cleaning the rest,
    // return Err mentioning the failure count, and retrying after fixing permissions
    // must empty the source completely.
    if !running_as_root() {
        let root = TempDir::new("r2-d3-err-cleanup");
        let src_pack = root.path().join("src/pack");
        let dst_pack = root.path().join("dst/pack");
        let ok_dir = src_pack.join("ok");
        let locked_dir = src_pack.join("locked");
        fs::create_dir_all(&ok_dir).unwrap();
        fs::create_dir_all(&locked_dir).unwrap();
        fs::create_dir_all(&dst_pack).unwrap();

        for i in 0..20 {
            fs::write(ok_dir.join(format!("o{i:02}.txt")), format!("ok-{i:02}")).unwrap();
        }
        for i in 0..5 {
            fs::write(locked_dir.join(format!("l{i:02}.txt")), format!("lk-{i:02}")).unwrap();
        }

        let tokio_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = tokio_rt.enter();
        let compio_rt = compio::runtime::RuntimeBuilder::new().build().unwrap();

        let locked_cb = locked_dir.clone();
        let locked_once = Arc::new(AtomicBool::new(false));
        let locked_flag = locked_once.clone();
        let src_move = src_pack.clone();
        let dst_move = dst_pack.clone();

        let res1 = compio_rt.block_on(async move {
            let mut ctx = CopyContext::new(Controller::default());
            ctx = ctx
                .on_progress(move |op, _prog| {
                    if op.is_cleanup && !locked_flag.swap(true, Ordering::SeqCst) {
                        let _ = fs::set_permissions(&locked_cb, fs::Permissions::from_mode(0o555));
                    }
                })
                .on_replace(|_op, _count| Box::pin(async { ReplaceResult::Replace(true) }));
            ctx.recursive_copy_or_move(
                vec![(src_move, dst_move)],
                CopyMethod::Move {
                    cross_device_copy: false,
                },
            )
            .await
        });
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let Err(err) = res1 else {
            panic!("cleanup error must return Err instead of silent success");
        };
        let msg = err.to_string();
        assert!(
            msg.contains("5 source item(s)"),
            "error should report how many source items remained, got: {msg}"
        );
        assert!(
            !ok_dir.exists(),
            "unrelated `ok/` files must still have been cleaned up despite `locked/` errors"
        );
        for i in 0..20 {
            assert_eq!(
                fs::read_to_string(dst_pack.join(format!("ok/o{i:02}.txt"))).unwrap(),
                format!("ok-{i:02}")
            );
        }
        for i in 0..5 {
            assert_eq!(
                fs::read_to_string(dst_pack.join(format!("locked/l{i:02}.txt"))).unwrap(),
                format!("lk-{i:02}")
            );
        }

        // Retry after fixing permissions must empty the source completely.
        let (res2, _prompts2) = run_operation(
            Operation::Move {
                paths: vec![src_pack.clone()],
                to: root.path().join("dst"),
                cross_device_copy: false,
            },
            |_f, _t, _c| ReplaceResult::Replace(true),
        );
        res2.expect("retrying after cleanup error must succeed");
        assert!(
            !src_pack.exists(),
            "retrying move after cleanup error must completely empty source"
        );
        for i in 0..5 {
            assert_eq!(
                fs::read_to_string(dst_pack.join(format!("locked/l{i:02}.txt"))).unwrap(),
                format!("lk-{i:02}")
            );
        }
    }
}

/// Deterministic fixed-seed randomized stress suite (6,000 rounds) mirroring
/// the reviewer's fuzz harness: mixes files, nested folders, valid & broken
/// symlinks, same-device & cross-device moves/copies, intra-batch duplicate
/// names & twin folders, all Replace/KeepBoth/Skip/Cancel answers (with and
/// without Apply to all), mid-operation cancellation & read-only errors, and
/// retrying after stop.
///
/// Asserted invariants on every single round:
/// 1. Zero content loss: no unique content vanishes without a Replace given
///    for that conflict (and not rolled back).
/// 2. Exact rollback on pre-cleanup cancel: cancelling before the point of no
///    return leaves the destination tree byte-for-byte identical to before the
///    operation (same paths, same types, same contents/symlink targets, zero
///    stray `.cosmic-bak-*` / `.cosmic-tmp-*`).
/// 3. Retry empties source: after a stopped same-device or cut+paste move,
///    retrying with Replace(all) leaves the source completely empty (except
///    incompatible file-vs-dir collisions which legitimately error).
#[test]
fn round2_randomized_6000_rounds_zero_loss_exact_cancel_and_retry_empties_source() {
    use std::collections::{BTreeMap, BTreeSet};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    #[derive(Clone)]
    struct Rng(u64);
    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn gen_range(&mut self, n: usize) -> usize {
            (self.next_u64() as usize) % n
        }
        fn chance(&mut self, num: usize, den: usize) -> bool {
            self.gen_range(den) < num
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum EntrySnap {
        Dir,
        File(Vec<u8>),
        Symlink(PathBuf),
    }

    fn walk_snap(root: &Path, cur: &Path, map: &mut BTreeMap<PathBuf, EntrySnap>) {
        let Ok(rd) = fs::read_dir(cur) else { return };
        for entry in rd.flatten() {
            let p = entry.path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            let Ok(meta) = fs::symlink_metadata(&p) else { continue };
            let ft = meta.file_type();
            if ft.is_symlink() {
                if let Ok(t) = fs::read_link(&p) {
                    map.insert(rel, EntrySnap::Symlink(t));
                }
            } else if ft.is_dir() {
                map.insert(rel, EntrySnap::Dir);
                walk_snap(root, &p, map);
            } else if ft.is_file() {
                if let Ok(bytes) = fs::read(&p) {
                    map.insert(rel, EntrySnap::File(bytes));
                }
            }
        }
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, EntrySnap> {
        let mut map = BTreeMap::new();
        if root.exists() {
            walk_snap(root, root, &mut map);
        }
        map
    }

    fn collect_tokens(trees: &[&BTreeMap<PathBuf, EntrySnap>]) -> BTreeSet<Vec<u8>> {
        let mut out = BTreeSet::new();
        for t in trees {
            for v in t.values() {
                match v {
                    EntrySnap::File(b) => {
                        out.insert(b.clone());
                    }
                    EntrySnap::Symlink(p) => {
                        out.insert(p.as_os_str().as_encoded_bytes().to_vec());
                    }
                    EntrySnap::Dir => {}
                }
            }
        }
        out
    }

    fn assert_no_temp_leftovers(tree: &BTreeMap<PathBuf, EntrySnap>, round: usize, stage: &str) {
        for rel in tree.keys() {
            let name = rel.file_name().unwrap().to_string_lossy();
            assert!(
                !name.contains(".cosmic-tmp-") && !name.contains(".cosmic-bak-"),
                "round {round} ({stage}): stray temp/backup entry {rel:?}"
            );
        }
    }

    let (dev_a, dev_b) = two_device_tempdirs("r2-fuzz6000");
    let is_root = running_as_root();

    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = tokio_rt.enter();
    let compio_rt = compio::runtime::RuntimeBuilder::new().build().unwrap();

    let mut rng = Rng(0x2026_1220_CAFE_BABEu64);
    let names = ["a.txt", "b.txt", "c.txt", "README.md", "link"];
    let folder_names = ["pack", "sub"];
    const ROUNDS: usize = 6_000;

    for round in 0..ROUNDS {
        let cross_dev = rng.chance(1, 3);
        let src_root = dev_a.path().join(format!("r{round}_s"));
        let dst_root = if cross_dev {
            dev_b.path().join(format!("r{round}_d"))
        } else {
            dev_a.path().join(format!("r{round}_d"))
        };
        fs::create_dir_all(&src_root).unwrap();
        fs::create_dir_all(&dst_root).unwrap();

        // Populate destination with pre-existing files, folders, and broken symlinks.
        let mut token_seq = 0u32;
        let mut next_token = |prefix: &str| {
            token_seq += 1;
            format!("{prefix}-r{round}-t{token_seq}")
        };

        let dst_count = rng.gen_range(4);
        for _ in 0..dst_count {
            if rng.chance(1, 3) {
                let fn_ = folder_names[rng.gen_range(folder_names.len())];
                let d = dst_root.join(fn_);
                let _ = fs::create_dir_all(&d);
                for _ in 0..rng.gen_range(3) {
                    let n = names[rng.gen_range(names.len())];
                    let p = d.join(n);
                    if !fs_safe_exists(&p) {
                        if n == "link" && rng.chance(1, 2) {
                            let target = next_token("broken-dst");
                            let _ = symlink(&target, &p);
                        } else {
                            let _ = fs::write(&p, next_token("dst").into_bytes());
                        }
                    }
                }
            } else {
                let n = names[rng.gen_range(names.len())];
                let p = dst_root.join(n);
                if !fs_safe_exists(&p) {
                    if n == "link" && rng.chance(1, 2) {
                        let target = next_token("broken-dst-root");
                        let _ = symlink(&target, &p);
                    } else {
                        let _ = fs::write(&p, next_token("dst").into_bytes());
                    }
                }
            }
        }

        // Populate 1..=3 source batches (enabling duplicate basenames and twin folders).
        let mut op_paths = Vec::new();
        let mut ro_dirs_to_restore: Vec<PathBuf> = Vec::new();
        let batch_cnt = 1 + rng.gen_range(3);
        for b in 0..batch_cnt {
            let holder = src_root.join(format!("b{b}"));
            fs::create_dir_all(&holder).unwrap();
            let make_dir = rng.chance(1, 2);
            if make_dir {
                let fn_ = folder_names[rng.gen_range(folder_names.len())];
                let d = holder.join(fn_);
                fs::create_dir_all(&d).unwrap();
                let items = 1 + rng.gen_range(4);
                for _ in 0..items {
                    let n = names[rng.gen_range(names.len())];
                    let p = d.join(n);
                    if !fs_safe_exists(&p) {
                        if n == "link" {
                            let target = next_token("sym-src");
                            let _ = symlink(&target, &p);
                        } else {
                            let _ = fs::write(&p, next_token("src").into_bytes());
                        }
                    }
                }
                // Optionally add a nested empty subfolder.
                if rng.chance(1, 4) {
                    let _ = fs::create_dir_all(d.join("empty"));
                }
                op_paths.push(d);
            } else {
                let n = names[rng.gen_range(names.len())];
                let p = holder.join(n);
                if n == "link" {
                    let target = next_token("sym-file");
                    let _ = symlink(&target, &p);
                } else {
                    let _ = fs::write(&p, next_token("src").into_bytes());
                }
                op_paths.push(p);
            }
        }

        let is_move = rng.chance(2, 3);
        let cross_device_copy = is_move && rng.chance(1, 3);
        let inject_mid_cancel = rng.chance(1, 5);
        let cancel_on_step = 1 + rng.gen_range(6);
        let inject_cleanup_err = !is_root && is_move && !cross_device_copy && rng.chance(1, 20);

        // Pre-choose a deterministic answer schedule for prompts in this round.
        let mut answers = Vec::with_capacity(16);
        for _ in 0..16 {
            let ans = match rng.gen_range(6) {
                0 => ReplaceResult::Replace(false),
                1 => ReplaceResult::Replace(true),
                2 => ReplaceResult::KeepBoth,
                3 => ReplaceResult::Skip(false),
                4 => ReplaceResult::Skip(true),
                _ => ReplaceResult::Cancel,
            };
            answers.push(ans);
        }

        let src_before = snapshot_tree(&src_root);
        let dst_before = snapshot_tree(&dst_root);
        let all_tokens_before = collect_tokens(&[&src_before, &dst_before]);
        let dst_tokens_before = collect_tokens(&[&dst_before]);

        // Run round 1, tracking exactly which tokens were explicitly authorized
        // for replacement (pre-existing vs intra-batch).
        let replaced_tokens: Arc<std::sync::Mutex<BTreeSet<Vec<u8>>>> =
            Arc::new(std::sync::Mutex::new(BTreeSet::new()));
        let allow_replace_preexisting = Arc::new(AtomicBool::new(false));
        let allow_replace_intrabatch = Arc::new(AtomicBool::new(false));
        let dialog_cancelled = Arc::new(AtomicBool::new(false));
        let dialog_cancelled_flag = dialog_cancelled.clone();
        let cleanup_seen = Arc::new(AtomicBool::new(false));
        let cleanup_seen_flag = cleanup_seen.clone();
        let mid_cancelled_before_cleanup = Arc::new(AtomicBool::new(false));
        let mid_cancel_flag = mid_cancelled_before_cleanup.clone();
        let locked_target = op_paths.first().cloned().unwrap();
        let locked_parent = locked_target.parent().unwrap().to_path_buf();
        let lock_applied = Arc::new(AtomicBool::new(false));
        let lock_flag = lock_applied.clone();
        let controller = Controller::default();

        let record_replace = |to: &Path,
                              apply_all: bool,
                              dst_tokens: &BTreeSet<Vec<u8>>,
                              rep_set: &Arc<std::sync::Mutex<BTreeSet<Vec<u8>>>>,
                              allow_pre: &Arc<AtomicBool>,
                              allow_intra: &Arc<AtomicBool>| {
            let tok = if fs::symlink_metadata(to).is_ok_and(|m| m.file_type().is_symlink()) {
                fs::read_link(to)
                    .ok()
                    .map(|p| p.as_os_str().as_encoded_bytes().to_vec())
            } else {
                fs::read(to).ok()
            };
            let is_preexisting = tok.as_ref().is_some_and(|t| dst_tokens.contains(t));
            if let Some(t) = tok {
                rep_set.lock().unwrap().insert(t);
            }
            if apply_all {
                if is_preexisting {
                    allow_pre.store(true, Ordering::SeqCst);
                } else {
                    allow_intra.store(true, Ordering::SeqCst);
                }
            }
        };

        // Use Operation::perform for standard Move/Copy paths, or direct
        // CopyContext when testing mid-op progress cancel / cleanup error.
        let op_res = if inject_mid_cancel || inject_cleanup_err {
            let ctrl_cb = controller.clone();
            let ctrl_run = controller.clone();
            let step_counter = Arc::new(AtomicUsize::new(0));
            let step_cb = step_counter.clone();
            let lock_dir_cb = locked_parent.clone();
            let pairs: Vec<(PathBuf, PathBuf)> = op_paths
                .iter()
                .map(|p| (p.clone(), dst_root.join(p.file_name().unwrap())))
                .collect();
            let method = if is_move {
                CopyMethod::Move { cross_device_copy }
            } else {
                CopyMethod::Copy
            };
            let ans_idx = AtomicUsize::new(0);
            let rep_set_cb = replaced_tokens.clone();
            let allow_pre_cb = allow_replace_preexisting.clone();
            let allow_intra_cb = allow_replace_intrabatch.clone();
            let dst_tok_cb = dst_tokens_before.clone();
            compio_rt.block_on(async move {
                let mut ctx = CopyContext::new(ctrl_run);
                ctx = ctx
                    .on_progress(move |op, _prog| {
                        if op.is_cleanup {
                            cleanup_seen_flag.store(true, Ordering::SeqCst);
                            if inject_cleanup_err && !lock_flag.swap(true, Ordering::SeqCst) {
                                let _ = fs::set_permissions(
                                    &lock_dir_cb,
                                    fs::Permissions::from_mode(0o555),
                                );
                            }
                        } else if inject_mid_cancel {
                            let s = step_cb.fetch_add(1, Ordering::SeqCst) + 1;
                            if s == cancel_on_step {
                                mid_cancel_flag.store(true, Ordering::SeqCst);
                                ctrl_cb.cancel();
                            }
                        }
                    })
                    .on_replace(move |op, _count| {
                        let idx = ans_idx.fetch_add(1, Ordering::SeqCst);
                        let a = answers[idx % answers.len()];
                        if let ReplaceResult::Replace(all) = a {
                            record_replace(
                                &op.to,
                                all,
                                &dst_tok_cb,
                                &rep_set_cb,
                                &allow_pre_cb,
                                &allow_intra_cb,
                            );
                        }
                        if matches!(a, ReplaceResult::Cancel) {
                            dialog_cancelled_flag.store(true, Ordering::SeqCst);
                        }
                        Box::pin(async move { a })
                    });
                ctx.recursive_copy_or_move(pairs, method).await.map(|_| ())
            })
        } else {
            let op = if is_move {
                Operation::Move {
                    paths: op_paths.clone(),
                    to: dst_root.clone(),
                    cross_device_copy,
                }
            } else {
                Operation::Copy {
                    paths: op_paths.clone(),
                    to: dst_root.clone(),
                }
            };
            let mut ans_idx = 0usize;
            let rep_set_cb = replaced_tokens.clone();
            let allow_pre_cb = allow_replace_preexisting.clone();
            let allow_intra_cb = allow_replace_intrabatch.clone();
            let (res, _prompts) = run_operation(op, |_f, to, _c| {
                let a = answers[ans_idx % answers.len()];
                ans_idx += 1;
                if let ReplaceResult::Replace(all) = a {
                    record_replace(
                        &to,
                        all,
                        &dst_tokens_before,
                        &rep_set_cb,
                        &allow_pre_cb,
                        &allow_intra_cb,
                    );
                }
                if matches!(a, ReplaceResult::Cancel) {
                    dialog_cancelled_flag.store(true, Ordering::SeqCst);
                }
                a
            });
            res.map(|_| ())
        };

        if lock_applied.load(Ordering::SeqCst) {
            ro_dirs_to_restore.push(locked_parent.clone());
            let _ = fs::set_permissions(&locked_parent, fs::Permissions::from_mode(0o755));
        }

        let src_after = snapshot_tree(&src_root);
        let dst_after = snapshot_tree(&dst_root);
        assert_no_temp_leftovers(&dst_after, round, "after-op");

        // Invariant 2: cancelling (or failing) before the point of no return
        // must leave the destination identical to before the operation.
        let cancelled_before_cleanup = (dialog_cancelled.load(Ordering::SeqCst)
            || mid_cancelled_before_cleanup.load(Ordering::SeqCst))
            && !cleanup_seen.load(Ordering::SeqCst);
        let stopped_before_cleanup =
            cancelled_before_cleanup || (op_res.is_err() && !cleanup_seen.load(Ordering::SeqCst));
        if stopped_before_cleanup {
            assert_eq!(
                dst_after, dst_before,
                "round {round}: destination changed after pre-cleanup stop (is_move={is_move}, cross_dev={cross_dev}, res={op_res:?})"
            );
        }

        // Invariant 1: no unique content may vanish unless a Replace was
        // explicitly given for that exact target (or for its category via
        // Apply-to-all, and never when rolled back before cleanup).
        let tokens_after = collect_tokens(&[&src_after, &dst_after]);
        let explicitly_replaced = replaced_tokens.lock().unwrap();
        let allow_pre = allow_replace_preexisting.load(Ordering::SeqCst);
        let allow_intra = allow_replace_intrabatch.load(Ordering::SeqCst);
        for tok in &all_tokens_before {
            if tokens_after.contains(tok) {
                continue;
            }
            let authorized = !stopped_before_cleanup
                && (explicitly_replaced.contains(tok)
                    || (allow_pre && dst_tokens_before.contains(tok))
                    || (allow_intra && !dst_tokens_before.contains(tok)));
            assert!(
                authorized,
                "round {round}: unauthorized content loss! token={:?} (is_move={is_move}, cross_dev={cross_dev}, allow_pre={allow_pre}, allow_intra={allow_intra}, res={op_res:?})",
                String::from_utf8_lossy(tok)
            );
        }

        // Invariant 3: retrying a stopped non-cross_device_copy Move with
        // Replace(true) must completely empty the remaining source paths
        // (unless a legitimate file-vs-dir collision exists).
        if is_move && !cross_device_copy && (cancelled_before_cleanup || op_res.is_err()) {
            let remaining_paths: Vec<PathBuf> = op_paths
                .iter()
                .filter(|p| fs_safe_exists(p))
                .cloned()
                .collect();
            if !remaining_paths.is_empty() {
                let (retry_res, _) = run_operation(
                    Operation::Move {
                        paths: remaining_paths.clone(),
                        to: dst_root.clone(),
                        cross_device_copy: false,
                    },
                    |_f, _t, _c| ReplaceResult::Replace(true),
                );
                let dst_after_retry = snapshot_tree(&dst_root);
                assert_no_temp_leftovers(&dst_after_retry, round, "after-retry");
                if retry_res.is_ok() {
                    let still_in_src: Vec<PathBuf> = remaining_paths
                        .into_iter()
                        .filter(|p| fs_safe_exists(p))
                        .collect();
                    assert!(
                        still_in_src.is_empty(),
                        "round {round}: retrying Move with Replace(true) returned Ok but left {still_in_src:?} in source"
                    );
                }
            }
        }

        for d in ro_dirs_to_restore {
            let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o755));
        }
        let _ = fs::remove_dir_all(&src_root);
        let _ = fs::remove_dir_all(&dst_root);
    }
}

fn fs_safe_exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

fn running_as_root() -> bool {
    fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}
