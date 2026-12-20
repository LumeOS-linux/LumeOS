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
        let inject_dst_inplace_edit = rng.chance(1, 10);
        let inject_src_inplace_edit = is_move && !cross_device_copy && cross_dev && rng.chance(1, 5);
        let inject_mid_cancel = rng.chance(1, 5) || (inject_dst_inplace_edit && rng.chance(2, 3));
        let cancel_on_step = if inject_dst_inplace_edit {
            2 + rng.gen_range(5)
        } else {
            1 + rng.gen_range(6)
        };
        let inject_cleanup_err = !is_root
            && is_move
            && !cross_device_copy
            && !inject_dst_inplace_edit
            && !inject_src_inplace_edit
            && rng.chance(1, 20);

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
        let src_tokens_before = collect_tokens(&[&src_before]);
        let injected_edits: Arc<std::sync::Mutex<Vec<Vec<u8>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let overwritten_orig_tokens: Arc<std::sync::Mutex<BTreeSet<Vec<u8>>>> =
            Arc::new(std::sync::Mutex::new(BTreeSet::new()));
        let dst_edited_inplace = Arc::new(AtomicBool::new(false));
        let src_edited_inplace = Arc::new(AtomicBool::new(false));
        let delivered_files: Arc<std::sync::Mutex<Vec<(PathBuf, PathBuf)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));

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
        // CopyContext when testing mid-op progress cancel / cleanup error / in-place edits.
        let op_res = if inject_mid_cancel
            || inject_cleanup_err
            || inject_dst_inplace_edit
            || inject_src_inplace_edit
        {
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
            let src_tok_cb = src_tokens_before.clone();
            let edits_cb = injected_edits.clone();
            let orig_overwritten_cb = overwritten_orig_tokens.clone();
            let dst_edit_flag = dst_edited_inplace.clone();
            let src_edit_flag = src_edited_inplace.clone();
            let deliv_cb = delivered_files.clone();
            // Count how many source files map to each destination path so we only
            // inject in-place dst edits on targets without a later intra-batch overwrite.
            fn count_dest_files(
                cur: &Path,
                fp: &Path,
                tp: &Path,
                counts: &mut std::collections::HashMap<PathBuf, usize>,
            ) {
                let Ok(meta) = fs::symlink_metadata(cur) else { return };
                if meta.is_file() {
                    let rel = cur.strip_prefix(fp).unwrap();
                    let dst_p = if rel.as_os_str().is_empty() {
                        tp.to_path_buf()
                    } else {
                        tp.join(rel)
                    };
                    *counts.entry(dst_p).or_insert(0) += 1;
                } else if meta.is_dir() {
                    if let Ok(rd) = fs::read_dir(cur) {
                        for ent in rd.flatten() {
                            count_dest_files(&ent.path(), fp, tp, counts);
                        }
                    }
                }
            }
            let mut dest_multiplicity: std::collections::HashMap<PathBuf, usize> =
                std::collections::HashMap::new();
            for (fp, tp) in &pairs {
                count_dest_files(fp, fp, tp, &mut dest_multiplicity);
            }
            compio_rt.block_on(async move {
                let mut ctx = CopyContext::new(ctrl_run);
                ctx = ctx
                    .on_progress(move |op, _prog| {
                        // Look at previously processed ops that have already landed at `to`.
                        let prev_pairs: Vec<(PathBuf, PathBuf)> =
                            deliv_cb.lock().unwrap().clone();
                        if inject_dst_inplace_edit && !dst_edit_flag.load(Ordering::SeqCst) {
                            for (_src_p, dst_p) in &prev_pairs {
                                if dest_multiplicity.get(dst_p).copied().unwrap_or(0) == 1
                                    && fs::symlink_metadata(dst_p).is_ok_and(|m| m.is_file())
                                    && let Ok(old_bytes) = fs::read(dst_p)
                                    && src_tok_cb.contains(&old_bytes)
                                {
                                    let marker = format!("INPLACE-DST-EDIT-r{round}").into_bytes();
                                    if let Ok(mut f) = fs::OpenOptions::new()
                                        .write(true)
                                        .truncate(true)
                                        .open(dst_p)
                                    {
                                        use std::io::Write;
                                        if f.write_all(&marker).is_ok() {
                                            orig_overwritten_cb.lock().unwrap().insert(old_bytes);
                                            edits_cb.lock().unwrap().push(marker);
                                            dst_edit_flag.store(true, Ordering::SeqCst);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if inject_src_inplace_edit
                            && !src_edit_flag.load(Ordering::SeqCst)
                        {
                            for (src_p, dst_p) in &prev_pairs {
                                if fs::symlink_metadata(src_p).is_ok_and(|m| m.is_file())
                                    && fs::symlink_metadata(dst_p).is_ok_and(|m| m.is_file())
                                    && let Ok(old_bytes) = fs::read(src_p)
                                    && src_tok_cb.contains(&old_bytes)
                                    && fs::read(dst_p)
                                        .ok()
                                        .is_some_and(|b| b == old_bytes)
                                {
                                    let marker = format!("INPLACE-SRC-EDIT-r{round}").into_bytes();
                                    if let Ok(mut f) = fs::OpenOptions::new()
                                        .write(true)
                                        .truncate(true)
                                        .open(src_p)
                                    {
                                        use std::io::Write;
                                        if f.write_all(&marker).is_ok() {
                                            orig_overwritten_cb.lock().unwrap().insert(old_bytes);
                                            edits_cb.lock().unwrap().push(marker);
                                            src_edit_flag.store(true, Ordering::SeqCst);
                                            break;
                                        }
                                    }
                                }
                            }
                        }

                        if op.is_cleanup {
                            cleanup_seen_flag.store(true, Ordering::SeqCst);
                            if inject_cleanup_err && !lock_flag.swap(true, Ordering::SeqCst) {
                                let _ = fs::set_permissions(
                                    &lock_dir_cb,
                                    fs::Permissions::from_mode(0o555),
                                );
                            }
                        } else {
                            if fs::symlink_metadata(&op.from).is_ok_and(|m| m.is_file()) {
                                deliv_cb.lock().unwrap().push((op.from.clone(), op.to.clone()));
                            }
                            if inject_mid_cancel {
                                let s = step_cb.fetch_add(1, Ordering::SeqCst) + 1;
                                if s == cancel_on_step {
                                    mid_cancel_flag.store(true, Ordering::SeqCst);
                                    ctrl_cb.cancel();
                                }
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
        let did_dst_edit = dst_edited_inplace.load(Ordering::SeqCst);
        let did_src_edit = src_edited_inplace.load(Ordering::SeqCst);
        if !did_dst_edit {
            assert_no_temp_leftovers(&dst_after, round, "after-op");
        } else {
            for rel in dst_after.keys() {
                let name = rel.file_name().unwrap().to_string_lossy();
                assert!(
                    !name.contains(".cosmic-tmp-"),
                    "round {round} (after-op): stray .cosmic-tmp- {rel:?}"
                );
            }
        }

        // Invariant 2: cancelling (or failing) before the point of no return
        // must leave the destination identical to before the operation — OR,
        // if an external in-place edit happened to a delivered file, rollback
        // MUST preserve that edit and return Err (never silent Ok).
        let cancelled_before_cleanup = (dialog_cancelled.load(Ordering::SeqCst)
            || mid_cancelled_before_cleanup.load(Ordering::SeqCst))
            && !cleanup_seen.load(Ordering::SeqCst);
        let stopped_before_cleanup =
            cancelled_before_cleanup || (op_res.is_err() && !cleanup_seen.load(Ordering::SeqCst));
        if stopped_before_cleanup {
            if did_dst_edit {
                assert!(
                    op_res.is_err(),
                    "round {round}: rollback over in-place dst edit returned Ok instead of Err!"
                );
            } else {
                assert_eq!(
                    dst_after, dst_before,
                    "round {round}: destination changed after pre-cleanup stop (is_move={is_move}, cross_dev={cross_dev}, res={op_res:?})"
                );
            }
        }
        if did_src_edit && cleanup_seen.load(Ordering::SeqCst) {
            assert!(
                op_res.is_err(),
                "round {round}: cleanup over in-place src edit returned Ok instead of Err!"
            );
        }

        // Invariant 1 (plus in-place edit invariant): no unique content AND NO
        // external in-place edit may ever vanish!
        let tokens_after = collect_tokens(&[&src_after, &dst_after]);
        for edit_tok in injected_edits.lock().unwrap().iter() {
            assert!(
                tokens_after.contains(edit_tok),
                "round {round}: IN-PLACE EDIT LOST! token={:?} (is_move={is_move}, cross_dev={cross_dev}, dst_edit={did_dst_edit}, src_edit={did_src_edit}, res={op_res:?})",
                String::from_utf8_lossy(edit_tok)
            );
        }
        let explicitly_replaced = replaced_tokens.lock().unwrap();
        let allow_pre = allow_replace_preexisting.load(Ordering::SeqCst);
        let allow_intra = allow_replace_intrabatch.load(Ordering::SeqCst);
        let overwritten_orig = overwritten_orig_tokens.lock().unwrap();
        for tok in &all_tokens_before {
            if tokens_after.contains(tok) {
                continue;
            }
            // If an external editor intentionally overwrote this exact token in place
            // during this test round, its replacement token is verified above.
            let overwritten_by_injected_edit = overwritten_orig.contains(tok);
            let authorized = overwritten_by_injected_edit
                || (!stopped_before_cleanup
                    && (explicitly_replaced.contains(tok)
                        || (allow_pre && dst_tokens_before.contains(tok))
                        || (allow_intra && !dst_tokens_before.contains(tok))));
            assert!(
                authorized,
                "round {round}: unauthorized content loss! token={:?} (is_move={is_move}, cross_dev={cross_dev}, allow_pre={allow_pre}, allow_intra={allow_intra}, res={op_res:?})",
                String::from_utf8_lossy(tok)
            );
        }

        // Invariant 3: retrying a stopped non-cross_device_copy Move with
        // Replace(true) must completely empty the remaining source paths
        // (unless a legitimate file-vs-dir collision exists).
        if is_move
            && !cross_device_copy
            && !did_dst_edit
            && (cancelled_before_cleanup || op_res.is_err())
        {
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

fn run_compio<F: std::future::Future>(fut: F) -> F::Output {
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = tokio_rt.enter();
    let compio_rt = compio::runtime::RuntimeBuilder::new()
        .build()
        .expect("compio runtime");
    compio_rt.block_on(fut)
}

#[cfg(unix)]
fn replace_file_with_new_inode_same_metadata(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).unwrap();
    let old_ino = meta.ino();
    let bytes = fs::read(path).unwrap();
    let mtime = meta.modified().unwrap();
    let tmp = path.parent().unwrap().join(format!(
        ".evict-sim-{}-{}",
        std::process::id(),
        old_ino
    ));
    let mut f = fs::File::create(&tmp).unwrap();
    std::io::Write::write_all(&mut f, &bytes).unwrap();
    let times = fs::FileTimes::new().set_modified(mtime);
    f.set_times(times).unwrap();
    drop(f);
    fs::rename(&tmp, path).unwrap();
    let new_ino = fs::symlink_metadata(path).unwrap().ino();
    assert_ne!(old_ino, new_ino, "expected inode to change for eviction simulation");
}

#[test]
fn round3_defect1_flush_error_at_64th_file_rolls_back_all_64_items() {
    let root_dir = TempDir::new("r3-d1-flush64");
    let root = root_dir.path();
    let src_pack = root.join("src/pack");
    let dst_pack = root.join("dst/pack");
    fs::create_dir_all(&src_pack).unwrap();
    fs::create_dir_all(&dst_pack).unwrap();

    for i in 0..80 {
        let name = format!("f{i:03}.txt");
        fs::write(src_pack.join(&name), format!("new-{i:03}\n")).unwrap();
        fs::write(dst_pack.join(&name), format!("old-{i:03}\n")).unwrap();
    }

    let ctrl = Controller::default();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl)
            .fail_flush_on_batch(0)
            .on_replace(|_, _| Box::pin(async { ReplaceResult::Replace(true) }));
        ctx.recursive_copy_or_move(vec![(src_pack.clone(), dst_pack.clone())], CopyMethod::Copy)
            .await
    });
    assert!(res.is_err(), "expected injected flush failure on 64th file");

    // ALL 80 files in dst/pack — including the 64th file that triggered SYNC_BATCH flush —
    // must be rolled back to their original old content, with zero .cosmic-bak-* left.
    for i in 0..80 {
        let name = format!("f{i:03}.txt");
        let got = fs::read_to_string(dst_pack.join(&name)).unwrap();
        assert_eq!(got, format!("old-{i:03}\n"), "file {name} was not rolled back after 64-file flush error");
    }
    let leftovers: Vec<_> = fs::read_dir(&dst_pack)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let s = e.file_name().to_string_lossy().into_owned();
            s.contains(".cosmic-bak-") || s.contains(".cosmic-tmp-")
        })
        .collect();
    assert!(leftovers.is_empty(), "stray temp/backup files left after flush rollback: {leftovers:?}");
}

#[cfg(unix)]
#[test]
fn round3_defect2_vfat_unstable_inodes_clean_backups_but_strict_on_new_dest() {
    use cosmic_files::operation::fs_safe;
    use cosmic_files::operation::recursive::OpFlow;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    // 1. Magic detection & own-backup filename matching.
    assert!(fs_safe::is_unstable_inode_magic(fs_safe::MSDOS_SUPER_MAGIC));
    assert!(fs_safe::is_unstable_inode_magic(fs_safe::EXFAT_SUPER_MAGIC));
    assert!(!fs_safe::is_unstable_inode_magic(0xef53)); // ext4
    assert!(!fs_safe::is_unstable_inode_magic(0x9123_683e)); // btrfs
    assert!(!fs_safe::is_unstable_inode_magic(0x0102_1994)); // tmpfs

    let pid = std::process::id();
    assert!(fs_safe::is_own_backup_name(OsStr::new(&format!("photo.jpg.cosmic-bak-{pid}-12"))));
    let mut non_utf8_bak = b"relat\xff.cosmic-bak-".to_vec();
    non_utf8_bak.extend_from_slice(format!("{pid}-9").as_bytes());
    assert!(fs_safe::is_own_backup_name(OsStr::from_bytes(&non_utf8_bak)));
    assert!(!fs_safe::is_own_backup_name(OsStr::new("photo.jpg")));
    assert!(!fs_safe::is_own_backup_name(OsStr::new(&format!(
        "photo.jpg.cosmic-bak-{}-12",
        pid.wrapping_add(1)
    ))));

    // 2. Success on vfat/exfat with evicted backup inodes: delete_replace_backups
    //    must cleanly remove every `.cosmic-bak-<pid>-<seq>` matching type/size/mtime.
    let root_dir = TempDir::new("r3-d2-vfat");
    let root = root_dir.path();
    let src_ok = root.join("ok/src");
    let dst_ok = root.join("ok/dst");
    fs::create_dir_all(&src_ok).unwrap();
    fs::create_dir_all(&dst_ok).unwrap();
    let pairs_ok: Vec<_> = (0..4)
        .map(|i| {
            let name = format!("f{i}.txt");
            fs::write(src_ok.join(&name), format!("new-{i}\n")).unwrap();
            fs::write(dst_ok.join(&name), format!("old-{i}\n")).unwrap();
            (src_ok.join(&name), dst_ok.join(&name))
        })
        .collect();
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_cb = seen.clone();
    let dst_ok_cb = dst_ok.clone();
    let res_ok = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_replace(move |_, _| {
                let n = seen_cb.fetch_add(1, Ordering::SeqCst);
                if n == 3 {
                    // Evict inodes of all 3 backups created so far while keeping type/size/mtime.
                    for ent in fs::read_dir(&dst_ok_cb).unwrap().flatten() {
                        if ent.file_name().to_string_lossy().contains(".cosmic-bak-") {
                            replace_file_with_new_inode_same_metadata(&ent.path());
                        }
                    }
                }
                Box::pin(async { ReplaceResult::Replace(false) })
            });
        ctx.recursive_copy_or_move(pairs_ok, CopyMethod::Copy).await
    });
    assert!(res_ok.is_ok(), "copy should succeed");
    let bak_left: Vec<_> = fs::read_dir(&dst_ok)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".cosmic-bak-"))
        .collect();
    assert!(bak_left.is_empty(), "vfat/exfat backup fallback should clean all own backups: {bak_left:?}");

    // 3. Cancel on vfat/exfat with evicted backup inodes (dest inodes unchanged):
    //    rollback must restore every old file from its `.cosmic-bak-<pid>-<seq>`.
    let src_can = root.join("can/src");
    let dst_can = root.join("can/dst");
    fs::create_dir_all(&src_can).unwrap();
    fs::create_dir_all(&dst_can).unwrap();
    let pairs_can: Vec<_> = (0..4)
        .map(|i| {
            let name = format!("f{i}.txt");
            fs::write(src_can.join(&name), format!("new-{i}\n")).unwrap();
            fs::write(dst_can.join(&name), format!("old-{i}\n")).unwrap();
            (src_can.join(&name), dst_can.join(&name))
        })
        .collect();
    let seen2 = Arc::new(AtomicUsize::new(0));
    let seen2_cb = seen2.clone();
    let dst_can_cb = dst_can.clone();
    let res_can = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_replace(move |_, _| {
                let n = seen2_cb.fetch_add(1, Ordering::SeqCst);
                let ans = if n == 3 {
                    for ent in fs::read_dir(&dst_can_cb).unwrap().flatten() {
                        if ent.file_name().to_string_lossy().contains(".cosmic-bak-") {
                            replace_file_with_new_inode_same_metadata(&ent.path());
                        }
                    }
                    ReplaceResult::Cancel
                } else {
                    ReplaceResult::Replace(false)
                };
                Box::pin(async move { ans })
            });
        ctx.recursive_copy_or_move(pairs_can, CopyMethod::Copy).await
    });
    assert!(matches!(res_can, Ok(OpFlow::Cancelled)), "expected clean cancelled rollback");
    for i in 0..4 {
        assert_eq!(fs::read_to_string(dst_can.join(format!("f{i}.txt"))).unwrap(), format!("old-{i}\n"));
    }
    let bak_left2: Vec<_> = fs::read_dir(&dst_can)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".cosmic-bak-"))
        .collect();
    assert!(bak_left2.is_empty(), "vfat/exfat rollback should restore all backups cleanly: {bak_left2:?}");

    // 4. Strictness on NEW destination file `to`: even on vfat/exfat with identical
    //    size and mtime, if `to`'s inode changed, rollback MUST NOT delete `to` and
    //    MUST return Err naming both `to` and its `.cosmic-bak-*`.
    let src_strict = root.join("strict/src");
    let dst_strict = root.join("strict/dst");
    fs::create_dir_all(&src_strict).unwrap();
    fs::create_dir_all(&dst_strict).unwrap();
    let pairs_strict: Vec<_> = (0..2)
        .map(|i| {
            let name = format!("f{i}.txt");
            fs::write(src_strict.join(&name), format!("new-{i}\n")).unwrap();
            fs::write(dst_strict.join(&name), format!("old-{i}\n")).unwrap();
            (src_strict.join(&name), dst_strict.join(&name))
        })
        .collect();
    let seen3 = Arc::new(AtomicUsize::new(0));
    let seen3_cb = seen3.clone();
    let dst_strict_cb = dst_strict.clone();
    let res_strict = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_replace(move |_, _| {
                let n = seen3_cb.fetch_add(1, Ordering::SeqCst);
                let ans = if n == 1 {
                    // Swap destination f0.txt with a new inode of identical size & mtime,
                    // simulating either FAT eviction or a concurrent writer.
                    let target = dst_strict_cb.join("f0.txt");
                    let mtime = fs::symlink_metadata(&target).unwrap().modified().unwrap();
                    let tmp = dst_strict_cb.join(".other-writer");
                    let mut f = fs::File::create(&tmp).unwrap();
                    std::io::Write::write_all(&mut f, b"ALT-0\n").unwrap(); // exact same 6 bytes!
                    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                    drop(f);
                    fs::rename(&tmp, &target).unwrap();
                    ReplaceResult::Cancel
                } else {
                    ReplaceResult::Replace(false)
                };
                Box::pin(async move { ans })
            });
        ctx.recursive_copy_or_move(pairs_strict, CopyMethod::Copy).await
    });
    let Err(err) = res_strict else {
        panic!("expected Err when destination file inode mismatched on rollback");
    };
    let msg = err.to_string();
    assert!(msg.contains("f0.txt") && msg.contains(".cosmic-bak-"), "error must name destination and backup: {msg}");
    // Strict rule: new/ambiguous file at `to` MUST NOT be deleted!
    assert_eq!(fs::read_to_string(dst_strict.join("f0.txt")).unwrap(), "ALT-0\n");
    let bak_count = fs::read_dir(&dst_strict)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".cosmic-bak-"))
        .count();
    assert_eq!(bak_count, 1, "original backup must remain intact on disk");
}

#[cfg(unix)]
#[test]
fn round3_defect3_rollback_failures_return_error_with_paths_never_ok() {
    use std::os::unix::fs::PermissionsExt;

    let root_dir = TempDir::new("r3-d3-rollback-err");
    let root = root_dir.path();

    // Case 3a: Another program overwrites the first replaced file before Cancel ->
    // alien file stays, old stays in `.cosmic-bak-*`, and operation returns Err naming both!
    let src_a = root.join("a/src/pack");
    let dst_a = root.join("a/dst/pack");
    fs::create_dir_all(&src_a).unwrap();
    fs::create_dir_all(&dst_a).unwrap();
    for i in 0..3 {
        fs::write(src_a.join(format!("f{i}.txt")), format!("new-{i}\n")).unwrap();
        fs::write(dst_a.join(format!("f{i}.txt")), format!("old-{i}\n")).unwrap();
    }
    let idx_a = Arc::new(AtomicUsize::new(0));
    let idx_a_cb = idx_a.clone();
    let first_to_a = Arc::new(std::sync::Mutex::new(None::<PathBuf>));
    let first_to_a_cb = first_to_a.clone();
    let dst_a_cb = dst_a.clone();
    let (res_a, _) = run_operation(
        Operation::Move {
            paths: vec![src_a.clone()],
            to: root.join("a/dst"),
            cross_device_copy: false,
        },
        move |_, to, _| {
            let n = idx_a_cb.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                *first_to_a_cb.lock().unwrap() = Some(to);
                ReplaceResult::Replace(false)
            } else {
                let victim = first_to_a_cb.lock().unwrap().clone().unwrap();
                let tmp = dst_a_cb.join(".alien");
                fs::write(&tmp, "ALIEN-SAVED\n").unwrap();
                fs::rename(&tmp, &victim).unwrap();
                ReplaceResult::Cancel
            }
        },
    );
    let victim_a = first_to_a.lock().unwrap().clone().unwrap();
    let victim_a_name = victim_a.file_name().unwrap().to_string_lossy().into_owned();
    let Err(err_a) = res_a else {
        panic!("Case 3a: expected Err on incomplete rollback, never Ok/Moved");
    };
    let msg_a = err_a.to_string();
    assert!(
        msg_a.contains(&victim_a_name) && msg_a.contains(".cosmic-bak-"),
        "Case 3a err missing paths ({victim_a_name}): {msg_a}"
    );
    assert_eq!(fs::read_to_string(&victim_a).unwrap(), "ALIEN-SAVED\n");

    // Case 3b: Source vanishes before Cancel -> destination holds the only copy of
    // new, old stays in `.cosmic-bak-*`, and operation returns Err naming both!
    let src_b = root.join("b/src/pack");
    let dst_b = root.join("b/dst/pack");
    fs::create_dir_all(&src_b).unwrap();
    fs::create_dir_all(&dst_b).unwrap();
    for i in 0..3 {
        fs::write(src_b.join(format!("f{i}.txt")), format!("new-{i}\n")).unwrap();
        fs::write(dst_b.join(format!("f{i}.txt")), format!("old-{i}\n")).unwrap();
    }
    let idx_b = Arc::new(AtomicUsize::new(0));
    let idx_b_cb = idx_b.clone();
    let first_pair_b = Arc::new(std::sync::Mutex::new(None::<(PathBuf, PathBuf)>));
    let first_pair_b_cb = first_pair_b.clone();
    let (res_b, _) = run_operation(
        Operation::Move {
            paths: vec![src_b.clone()],
            to: root.join("b/dst"),
            cross_device_copy: false,
        },
        move |from, to, _| {
            let n = idx_b_cb.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                *first_pair_b_cb.lock().unwrap() = Some((from, to));
                ReplaceResult::Replace(false)
            } else {
                let (src_victim, _) = first_pair_b_cb.lock().unwrap().clone().unwrap();
                fs::remove_file(&src_victim).unwrap();
                ReplaceResult::Cancel
            }
        },
    );
    let (_, dst_victim_b) = first_pair_b.lock().unwrap().clone().unwrap();
    let dst_victim_b_name = dst_victim_b.file_name().unwrap().to_string_lossy().into_owned();
    let Err(err_b) = res_b else {
        panic!("Case 3b: expected Err when source vanished before rollback, never Ok/Moved");
    };
    let msg_b = err_b.to_string();
    assert!(
        msg_b.contains(&dst_victim_b_name) && msg_b.contains(".cosmic-bak-"),
        "Case 3b err missing paths ({dst_victim_b_name}): {msg_b}"
    );
    assert!(fs::read_to_string(&dst_victim_b).unwrap().starts_with("new-"));

    // Case 3c: Destination folder becomes read-only before Cancel (non-root) ->
    // rollback cannot restore and MUST return Err listing un-reverted paths.
    if !running_as_root() {
        let src_c = root.join("c/src/pack");
        let dst_c = root.join("c/dst/pack");
        fs::create_dir_all(&src_c).unwrap();
        fs::create_dir_all(&dst_c).unwrap();
        for i in 0..4 {
            fs::write(src_c.join(format!("f{i}.txt")), format!("new-{i}\n")).unwrap();
            fs::write(dst_c.join(format!("f{i}.txt")), format!("old-{i}\n")).unwrap();
        }
        let idx_c = Arc::new(AtomicUsize::new(0));
        let idx_c_cb = idx_c.clone();
        let dst_c_cb = dst_c.clone();
        let (res_c, _) = run_operation(
            Operation::Move {
                paths: vec![src_c.clone()],
                to: root.join("c/dst"),
                cross_device_copy: false,
            },
            move |_, _, _| {
                let n = idx_c_cb.fetch_add(1, Ordering::SeqCst);
                if n == 3 {
                    fs::set_permissions(&dst_c_cb, fs::Permissions::from_mode(0o555)).unwrap();
                    ReplaceResult::Cancel
                } else {
                    ReplaceResult::Replace(false)
                }
            },
        );
        let _ = fs::set_permissions(&dst_c, fs::Permissions::from_mode(0o755));
        let Err(err_c) = res_c else {
            panic!("Case 3c: expected Err when destination dir became read-only during rollback");
        };
        let msg_c = err_c.to_string();
        assert!(msg_c.contains(".cosmic-bak-"), "Case 3c err must point to saved backups: {msg_c}");
    }
}

#[cfg(unix)]
#[test]
fn round3_defect4_pre_rename_entry_id_never_deletes_concurrent_writer_file() {
    use std::sync::atomic::AtomicBool;

    let root_dir = TempDir::new("r3-d4-concurrent-writer");
    let root = root_dir.path();
    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // Run 300 tight Copy+Replace+Cancel rounds where a background thread spins
    // on `lstat(dst/f0.txt)` and immediately renames a pre-staged `"ALIEN-{iter}"`
    // file onto `dst/f0.txt` the microsecond its inode changes. On 48744cb this
    // hits the post-rename `entry_id(to)` window and deletes the alien file;
    // capturing `entry_id(staged)` BEFORE `rename_noreplace` closes it completely.
    let mut alien_hits = 0usize;
    for iter in 0..300usize {
        let f0_src = src_dir.join("f0.txt");
        let f1_src = src_dir.join("f1.txt");
        let f0_dst = dst_dir.join("f0.txt");
        let f1_dst = dst_dir.join("f1.txt");
        fs::write(&f0_src, format!("new0-{iter}\n")).unwrap();
        fs::write(&f1_src, format!("new1-{iter}\n")).unwrap();
        fs::write(&f0_dst, format!("old0-{iter}\n")).unwrap();
        fs::write(&f1_dst, format!("old1-{iter}\n")).unwrap();
        let old_ino = fs::symlink_metadata(&f0_dst).unwrap().ino();
        let alien_tmp = dst_dir.join(format!(".alien-ready-{iter}"));
        fs::write(&alien_tmp, format!("ALIEN-{iter}\n")).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let alien_wrote = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        let exited_t = exited.clone();
        let wrote_t = alien_wrote.clone();
        let f0_dst_t = f0_dst.clone();
        let alien_tmp_t = alien_tmp.clone();
        let handle = std::thread::spawn(move || {
            while !stop_t.load(Ordering::Relaxed) {
                if let Ok(m) = fs::symlink_metadata(&f0_dst_t)
                    && m.ino() != old_ino
                {
                    if fs::rename(&alien_tmp_t, &f0_dst_t).is_ok() {
                        wrote_t.store(true, Ordering::SeqCst);
                    }
                    break;
                }
            }
            exited_t.store(true, Ordering::Release);
        });

        let stop_cb = stop.clone();
        let exited_cb = exited.clone();
        let idx = Arc::new(AtomicUsize::new(0));
        let idx_cb = idx.clone();
        let res = run_compio(async {
            let mut ctx = CopyContext::new(Controller::default()).on_replace(move |_, _| {
                let n = idx_cb.fetch_add(1, Ordering::SeqCst);
                let ans = if n == 1 {
                    std::thread::sleep(std::time::Duration::from_micros(50));
                    // Ensure the concurrent writer has completely stopped BEFORE
                    // rollback_journal runs, isolating the publish rename->entry_id
                    // window (Defect 4) from the kernel statx->unlinkat window.
                    stop_cb.store(true, Ordering::SeqCst);
                    while !exited_cb.load(Ordering::Acquire) {
                        std::thread::yield_now();
                    }
                    ReplaceResult::Cancel
                } else {
                    ReplaceResult::Replace(false)
                };
                Box::pin(async move { ans })
            });
            ctx.recursive_copy_or_move(
                vec![(f0_src.clone(), f0_dst.clone()), (f1_src.clone(), f1_dst.clone())],
                CopyMethod::Copy,
            )
            .await
        });
        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap();

        if alien_wrote.load(Ordering::SeqCst) {
            alien_hits += 1;
            let content = fs::read_to_string(&f0_dst).unwrap_or_default();
            assert_eq!(
                content,
                format!("ALIEN-{iter}\n"),
                "iter {iter}: rollback deleted or overwrote concurrent writer's alien file! got={content:?}, res_err={}",
                res.is_err()
            );
            assert!(
                res.is_err(),
                "iter {iter}: expected Err reporting un-reverted f0 + backup when alien overwrote f0"
            );
        }
        for ent in fs::read_dir(&dst_dir).unwrap().flatten() {
            let _ = fs::remove_file(ent.path());
        }
    }
    assert!(alien_hits > 0, "concurrent writer should have raced at least once");
}

#[test]
fn round3_defect5_rollback_removes_created_subdirs_before_returning_quick_moved_dir() {
    let root_dir = TempDir::new("r3-d5-empty-dirs");
    let root = root_dir.path();
    let p_x = root.join("p/x");
    let q_x = root.join("q/x");
    let dst = root.join("dst");
    fs::create_dir_all(&p_x).unwrap();
    fs::create_dir_all(q_x.join("sub/nested")).unwrap();
    fs::create_dir_all(&dst).unwrap();

    fs::write(p_x.join("a.txt"), "from-p\n").unwrap();
    fs::write(q_x.join("sub/nested/b.txt"), "from-q-nested\n").unwrap();
    fs::write(q_x.join("a.txt"), "from-q-conflict\n").unwrap();

    // `p/x` quick-moves to `dst/x`; then `q/x` merges into `dst/x`, creating
    // `dst/x/sub` and `dst/x/sub/nested`, and hits conflict on `dst/x/a.txt` -> Cancel.
    // Rollback must delete `dst/x/sub/nested` and `dst/x/sub` BEFORE moving `dst/x`
    // back to `p/x`, leaving zero stray empty folders inside `p/x`.
    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![p_x.clone(), q_x.clone()],
            to: dst.clone(),
            cross_device_copy: false,
        },
        |_, _, _| ReplaceResult::Cancel,
    );
    assert!(res.is_ok(), "clean cancel should not fail: {res:?}");
    assert_eq!(prompts, 1);
    assert!(!dst.join("x").exists(), "dst/x should be completely rolled back");
    assert_eq!(fs::read_to_string(p_x.join("a.txt")).unwrap(), "from-p\n");
    assert!(
        !p_x.join("sub").exists(),
        "Defect 5: stray empty folder `sub` was carried back into p/x!"
    );
    assert!(q_x.join("sub/nested/b.txt").exists());
}

#[cfg(unix)]
#[test]
fn round3_defect7_and_8_non_utf8_filename_prompts_replace_and_preserves_backup_name() {
    use cosmic_files::operation::fs_safe;
    use cosmic_files::operation::recursive::unique_backup_path;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root_dir = TempDir::new("r3-d7-d8-nonutf8");
    let root = root_dir.path();
    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // Defect 8: `unique_backup_path` preserves non-UTF-8 bytes instead of falling back to "file",
    // and stays <= 240 bytes even for a 250-byte non-UTF-8 filename.
    let raw_name = OsStr::from_bytes(b"relat\xe9rio-\xff.pdf");
    let bak = unique_backup_path(&dst_dir.join(raw_name));
    let bak_name = bak.file_name().unwrap();
    assert!(
        bak_name.as_bytes().starts_with(b"relat\xe9rio-\xff.cosmic-bak-")
            && bak_name.as_bytes().ends_with(b".pdf"),
        "expected recognizable non-UTF-8 prefix and preserved .pdf extension, got {:?}",
        bak_name
    );
    assert!(fs_safe::is_own_backup_name(bak_name));

    let mut long_bytes = vec![b'x'; 245];
    long_bytes[10] = 0xff;
    long_bytes[200] = 0xfe;
    let long_bak = unique_backup_path(&dst_dir.join(OsStr::from_bytes(&long_bytes)));
    let long_bak_name = long_bak.file_name().unwrap();
    assert!(
        long_bak_name.as_bytes().len() <= 240,
        "backup filename exceeded 240 bytes: {}",
        long_bak_name.as_bytes().len()
    );
    assert!(long_bak_name.as_bytes().starts_with(&long_bytes[..20]));
    assert!(fs_safe::is_own_backup_name(long_bak_name));

    // Defect 7: Conflict on a non-UTF-8 filename must invoke Replace dialog (not silently cancel).
    let src_file = src_dir.join(raw_name);
    let dst_file = dst_dir.join(raw_name);
    fs::write(&src_file, "new-nonutf8\n").unwrap();
    fs::write(&dst_file, "old-nonutf8\n").unwrap();

    let (res, prompts) = run_operation(
        Operation::Move {
            paths: vec![src_file.clone()],
            to: dst_dir.clone(),
            cross_device_copy: false,
        },
        |_, _, _| ReplaceResult::Replace(false),
    );
    assert!(res.is_ok(), "Move with non-UTF-8 conflict failed: {res:?}");
    assert_eq!(prompts, 1, "Defect 7: non-UTF-8 conflict must raise Replace prompt instead of cancelling");
    assert_eq!(fs::read_to_string(&dst_file).unwrap(), "new-nonutf8\n");
    assert!(!src_file.exists());
}

#[test]
fn round3_finishing_state_ignores_cancel_and_pause_and_shows_finishing_text() {
    use cosmic_files::operation::ControllerState;

    let ctrl = Controller::default();
    ctrl.set_finishing();
    assert!(ctrl.is_finishing());
    assert_eq!(ctrl.state(), ControllerState::Finishing);

    ctrl.cancel();
    assert!(ctrl.is_finishing());
    assert!(!ctrl.is_cancelled());

    ctrl.pause();
    assert!(ctrl.is_finishing());
    assert!(!ctrl.is_paused());

    let op = Operation::Move {
        paths: vec![PathBuf::from("/tmp/src/a")],
        to: PathBuf::from("/tmp/dst"),
        cross_device_copy: false,
    };
    assert_eq!(op.pending_text(0.55, ctrl.state()), "Finishing…");
    assert_eq!(op.pending_text_for(0.55, &ctrl), "Finishing…");
}

#[test]
fn round3_controller_activity_advances_in_sync_rollback_cleanup_and_permanent_delete() {
    use cosmic_files::operation::ControllerPhase;

    let root_dir = TempDir::new("r3-activity");
    let root = root_dir.path();

    // 1. Slow phases report `is_slow_phase()` for the 60 s stall ceiling,
    //    while keeping honest labels (`Syncing` -> normal text with percentage,
    //    `RollingBack` -> `"Restoring files…"`, `Finishing` -> `"Finishing…"`).
    let op = Operation::Copy {
        paths: vec![root.join("a")],
        to: root.join("b"),
    };
    let ctrl_p = Controller::default();
    assert!(!ctrl_p.is_slow_phase());
    ctrl_p.set_phase(ControllerPhase::Syncing);
    assert!(ctrl_p.is_slow_phase());
    assert_eq!(
        op.pending_text_for(0.40, &ctrl_p),
        op.pending_text(0.40, ctrl_p.state())
    );
    ctrl_p.set_phase(ControllerPhase::RollingBack);
    assert!(ctrl_p.is_slow_phase());
    assert_eq!(op.pending_text_for(0.40, &ctrl_p), "Restoring files…");
    ctrl_p.set_finishing();
    assert!(ctrl_p.is_slow_phase());
    assert_eq!(op.pending_text_for(0.99, &ctrl_p), "Finishing…");

    // 2. Rollback bumps activity on every reverted item and enters RollingBack phase.
    let src_rb = root.join("rb/src");
    let dst_rb = root.join("rb/dst");
    fs::create_dir_all(&src_rb).unwrap();
    fs::create_dir_all(&dst_rb).unwrap();
    let pairs_rb: Vec<_> = (0..12)
        .map(|i| {
            let n = format!("f{i:02}.txt");
            fs::write(src_rb.join(&n), format!("new-{i}\n")).unwrap();
            fs::write(dst_rb.join(&n), format!("old-{i}\n")).unwrap();
            (src_rb.join(&n), dst_rb.join(&n))
        })
        .collect();
    let ctrl_rb = Controller::default();
    let ctrl_rb_cb = ctrl_rb.clone();
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_cb = seen.clone();
    let act_before_cancel = Arc::new(AtomicU64::new(0));
    let act_before_cb = act_before_cancel.clone();
    let res_rb = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_rb.clone()).on_replace(move |_, _| {
            let n = seen_cb.fetch_add(1, Ordering::SeqCst);
            let ans = if n == 10 {
                act_before_cb.store(ctrl_rb_cb.activity(), Ordering::SeqCst);
                ReplaceResult::Cancel
            } else {
                ReplaceResult::Replace(false)
            };
            Box::pin(async move { ans })
        });
        ctx.recursive_copy_or_move(pairs_rb, CopyMethod::Copy).await
    });
    assert!(res_rb.is_ok());
    assert_eq!(ctrl_rb.phase(), ControllerPhase::RollingBack);
    assert!(
        ctrl_rb.activity() >= act_before_cancel.load(Ordering::SeqCst) + 10,
        "rollback must bump controller activity on every reverted item"
    );

    // 3. PermanentlyDelete of a single directory with 25 files bumps activity per entry.
    let del_dir = root.join("huge_del");
    fs::create_dir_all(del_dir.join("nested")).unwrap();
    for i in 0..25 {
        fs::write(del_dir.join("nested").join(format!("x{i:02}.txt")), b"data").unwrap();
    }
    let ctrl_del = Controller::default();
    let ctrl_del_run = ctrl_del.clone();
    let del_res = run_compio(async move {
        let (tx, _rx) = futures_mpsc::channel::<BackendMessage>(4);
        let msg_tx = Arc::new(tokio::sync::Mutex::new(tx));
        Operation::PermanentlyDelete {
            paths: Box::new([del_dir.clone()]),
        }
        .perform(&msg_tx, ctrl_del_run)
        .await
    });
    assert!(del_res.is_ok(), "PermanentlyDelete failed: {del_res:?}");
    assert!(
        ctrl_del.activity() >= 27,
        "PermanentlyDelete of 25 files + 2 dirs should bump activity >= 27, got {}",
        ctrl_del.activity()
    );
}

#[cfg(unix)]
#[test]
fn round4_defect1_six_cases_plus_hardlink_ctime_and_quick_moves() {
    use std::io::Write;

    let (dev_a, dev_b) = two_device_tempdirs("r4-d1-inplace");

    fn edit_in_place(path: &Path, content: &[u8]) {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .expect("open for in-place edit");
        f.write_all(content).unwrap();
        f.flush().unwrap();
    }

    // Helper for Cases 1–7: delivers `f0.txt` (with or without Replace), edits
    // `dst/f0.txt` IN PLACE (same inode) when the second file `f1.txt` triggers
    // Cancel, and verifies the edit is preserved and Err is returned.
    let run_case = |label: &'static str,
                    src_root: &Path,
                    dst_root: &Path,
                    method: CopyMethod,
                    with_replace: bool,
                    preserve_size_and_mtime: bool| {
        let s = src_root.join(format!("{label}_src"));
        let d = dst_root.join(format!("{label}_dst"));
        fs::create_dir_all(&s).unwrap();
        fs::create_dir_all(&d).unwrap();

        fs::write(s.join("f0.txt"), b"AAAA-new-0\n").unwrap();
        fs::write(s.join("f1.txt"), b"BBBB-new-1\n").unwrap();
        // Always pre-populate f1.txt in dst so on_replace fires cleanly right
        // after f0.txt has already been delivered to dst/f0.txt.
        fs::write(d.join("f1.txt"), b"OLD-1\n").unwrap();
        if with_replace {
            fs::write(d.join("f0.txt"), b"OLD-0\n").unwrap();
        }

        let pairs = vec![
            (s.join("f0.txt"), d.join("f0.txt")),
            (s.join("f1.txt"), d.join("f1.txt")),
        ];
        let edited_bytes: Vec<u8> = if preserve_size_and_mtime {
            b"ZZZZ-new-0\n".to_vec() // exact same 11-byte length as "AAAA-new-0\n"
        } else {
            b"USER-INPLACE-EDIT-MUST-SURVIVE!\n".to_vec()
        };
        let d_cb = d.clone();
        let edit_cb = edited_bytes.clone();
        let res = run_compio(async {
            let mut ctx = CopyContext::new(Controller::default()).on_replace(move |op, _| {
                let to_name = op.to.file_name().unwrap().to_string_lossy().into_owned();
                let ans = if to_name == "f0.txt" {
                    ReplaceResult::Replace(false)
                } else {
                    let target = d_cb.join("f0.txt");
                    assert!(
                        target.exists(),
                        "{label}: f0.txt should already be delivered before f1.txt conflict"
                    );
                    let orig_mtime = fs::metadata(&target).unwrap().modified().unwrap();
                    let orig_ino = fs::symlink_metadata(&target).unwrap().ino();
                    if preserve_size_and_mtime {
                        // Advance past Linux's coarse filesystem timestamp tick (~4 ms)
                        // so `write` + `set_times` produces a distinct `st_ctime`.
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    edit_in_place(&target, &edit_cb);
                    if preserve_size_and_mtime {
                        // Restore exact nanosecond mtime so ONLY `ctime` differs!
                        let f = fs::OpenOptions::new().write(true).open(&target).unwrap();
                        f.set_times(fs::FileTimes::new().set_modified(orig_mtime))
                            .unwrap();
                    }
                    assert_eq!(
                        fs::symlink_metadata(&target).unwrap().ino(),
                        orig_ino,
                        "{label}: test must edit the exact same inode in place"
                    );
                    ReplaceResult::Cancel
                };
                Box::pin(async move { ans })
            });
            ctx.recursive_copy_or_move(pairs, method).await
        });

        let Err(err) = res else {
            panic!("{label}: cancelling after in-place edit MUST return Err (never silent Ok)");
        };
        let msg = err.to_string();
        assert!(
            msg.contains("f0.txt"),
            "{label}: error must mention f0.txt, got: {msg}"
        );
        assert_eq!(
            fs::read(d.join("f0.txt")).expect("edited dst/f0.txt was deleted!"),
            edited_bytes,
            "{label}: in-place edit to delivered dst/f0.txt was lost!"
        );
        if with_replace {
            assert!(
                msg.contains(".cosmic-bak-"),
                "{label}: Replace error must cite saved .cosmic-bak- path, got: {msg}"
            );
            let baks: Vec<_> = fs::read_dir(&d)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().contains(".cosmic-bak-"))
                .collect();
            assert_eq!(baks.len(), 1, "{label}: old file backup must be preserved");
            assert_eq!(fs::read(baks[0].path()).unwrap(), b"OLD-0\n");
        }
        assert_eq!(fs::read(d.join("f1.txt")).unwrap(), b"OLD-1\n");
    };

    // Reviewer's 6 cases:
    run_case("c1_same_copy_norep", dev_a.path(), dev_a.path(), CopyMethod::Copy, false, false);
    run_case("c2_same_copy_rep", dev_a.path(), dev_a.path(), CopyMethod::Copy, true, false);
    run_case("c3_xdev_copy_norep", dev_a.path(), dev_b.path(), CopyMethod::Copy, false, false);
    run_case("c4_xdev_copy_rep", dev_a.path(), dev_b.path(), CopyMethod::Copy, true, false);
    run_case("c5_xdev_move_norep", dev_a.path(), dev_b.path(), CopyMethod::Move { cross_device_copy: false }, false, false);
    run_case("c6_xdev_move_rep", dev_a.path(), dev_b.path(), CopyMethod::Move { cross_device_copy: false }, true, false);

    // Case 7: Same-disk Move with Replace (hard link) + in-place edit + Cancel:
    run_case("c7_same_move_rep", dev_a.path(), dev_a.path(), CopyMethod::Move { cross_device_copy: false }, true, false);

    // Case 8: Same byte size AND exact nanosecond-preserved mtime on copied file -> caught via ctime!
    run_case("c8_copy_same_size_same_mtime_ctime", dev_a.path(), dev_b.path(), CopyMethod::Copy, true, true);

    // Case 9: `quick_moves` of a directory: editing a file INSIDE the moved
    // folder before Cancel returns the entire folder to origin WITH the edit intact.
    let qd_src = dev_a.path().join("c9_qd_src");
    let qd_dst = dev_a.path().join("c9_qd_dst");
    fs::create_dir_all(qd_src.join("folder")).unwrap();
    fs::create_dir_all(&qd_dst).unwrap();
    fs::write(qd_src.join("folder/note.txt"), b"orig-note\n").unwrap();
    fs::write(qd_src.join("conflict.txt"), b"new-conflict\n").unwrap();
    fs::write(qd_dst.join("conflict.txt"), b"old-conflict\n").unwrap();
    let qd_dst_cb = qd_dst.clone();
    let (res_qd, _) = run_operation(
        Operation::Move {
            paths: vec![qd_src.join("folder"), qd_src.join("conflict.txt")],
            to: qd_dst.clone(),
            cross_device_copy: false,
        },
        move |_, _, _| {
            edit_in_place(&qd_dst_cb.join("folder/note.txt"), b"EDITED-INSIDE-MOVED-DIR\n");
            ReplaceResult::Cancel
        },
    );
    assert!(res_qd.is_ok(), "quick-moved folder should return cleanly with its edits: {res_qd:?}");
    assert!(!qd_dst.join("folder").exists());
    assert_eq!(
        fs::read(qd_src.join("folder/note.txt")).unwrap(),
        b"EDITED-INSIDE-MOVED-DIR\n",
        "edit made inside quick-moved folder must survive rollback intact"
    );

    // Case 10: `quick_moves` of a single file edited in-place before Cancel:
    // rollback refuses to yank the edited file away and returns Err.
    let qf_src = dev_a.path().join("c10_qf_src");
    let qf_dst = dev_a.path().join("c10_qf_dst");
    fs::create_dir_all(&qf_src).unwrap();
    fs::create_dir_all(&qf_dst).unwrap();
    fs::write(qf_src.join("solo.txt"), b"orig-solo\n").unwrap();
    fs::write(qf_src.join("conflict.txt"), b"new-c\n").unwrap();
    fs::write(qf_dst.join("conflict.txt"), b"old-c\n").unwrap();
    let qf_dst_cb = qf_dst.clone();
    let (res_qf, _) = run_operation(
        Operation::Move {
            paths: vec![qf_src.join("solo.txt"), qf_src.join("conflict.txt")],
            to: qf_dst.clone(),
            cross_device_copy: false,
        },
        move |_, _, _| {
            edit_in_place(&qf_dst_cb.join("solo.txt"), b"EDITED-QUICK-MOVED-FILE\n");
            ReplaceResult::Cancel
        },
    );
    assert!(
        res_qf.is_err(),
        "cancelling after editing a quick-moved single file in place must return Err"
    );
    assert_eq!(
        fs::read(qf_dst.join("solo.txt")).unwrap(),
        b"EDITED-QUICK-MOVED-FILE\n",
        "edited quick-moved single file must be preserved"
    );
}

#[cfg(unix)]
#[test]
fn round4_defect1_source_edited_after_copy_or_replaced_before_cleanup() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    let (dev_a, dev_b) = two_device_tempdirs("r4-d1-src-cleanup");

    // 1. Cross-disk Move: source files edited in-place AFTER copy and BEFORE
    //    cleanup (both size/mtime change AND same-size + exact preserved mtime)
    //    MUST NOT be deleted during cleanup; unmodified file IS removed; Err reported.
    let src = dev_a.path().join("xdev_src/pack");
    let dst = dev_b.path().join("xdev_dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();
    fs::write(src.join("a_edit_size.txt"), b"v1-size\n").unwrap();
    fs::write(src.join("b_same_mtime.txt"), b"v1-same-len\n").unwrap();
    fs::write(src.join("c_clean.txt"), b"v1-clean\n").unwrap();

    let edited_once = Arc::new(AtomicBool::new(false));
    let edited_cb = edited_once.clone();
    let src_cb = src.clone();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default()).on_progress(move |op, _| {
            if op.is_cleanup && !edited_cb.swap(true, Ordering::SeqCst) {
                // Edit `a_edit_size.txt` in-place (changes size + mtime).
                let p_a = src_cb.join("a_edit_size.txt");
                let mut fa = fs::OpenOptions::new().write(true).truncate(true).open(&p_a).unwrap();
                fa.write_all(b"v2-SOURCE-EDIT-LONGER!\n").unwrap();
                fa.flush().unwrap();

                // Edit `b_same_mtime.txt` in-place keeping EXACT size & nanosecond mtime (tests ctime!).
                std::thread::sleep(std::time::Duration::from_millis(15));
                let p_b = src_cb.join("b_same_mtime.txt");
                let orig_mtime = fs::metadata(&p_b).unwrap().modified().unwrap();
                let mut fb = fs::OpenOptions::new().write(true).truncate(true).open(&p_b).unwrap();
                fb.write_all(b"v2-same-len\n").unwrap();
                fb.flush().unwrap();
                fb.set_times(fs::FileTimes::new().set_modified(orig_mtime)).unwrap();
            }
        });
        ctx.recursive_copy_or_move(
            vec![(src.clone(), dst.join("pack"))],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    let Err(err) = res else {
        panic!("cleanup over modified source files MUST return Err");
    };
    let msg = err.to_string();
    assert!(
        msg.contains("failed to remove 2 source item(s)"),
        "expected 2 kept source items in error, got: {msg}"
    );
    assert_eq!(fs::read(src.join("a_edit_size.txt")).unwrap(), b"v2-SOURCE-EDIT-LONGER!\n");
    assert_eq!(fs::read(src.join("b_same_mtime.txt")).unwrap(), b"v2-same-len\n");
    assert!(!src.join("c_clean.txt").exists(), "unmodified source file should still be cleaned up");
    assert_eq!(fs::read(dst.join("pack/c_clean.txt")).unwrap(), b"v1-clean\n");

    // 2. Same-disk Move where `src/a.txt` is replaced with a NEW inode before
    //    cleanup (so `same_inode` becomes false) and a symlink `src/link` is
    //    replaced with a real file before cleanup: NEITHER may be deleted!
    let s2 = dev_a.path().join("same_src/pack");
    let d2 = dev_a.path().join("same_dst");
    fs::create_dir_all(&s2).unwrap();
    fs::create_dir_all(&d2).unwrap();
    fs::write(s2.join("a.txt"), b"orig-a\n").unwrap();
    symlink("target-1", s2.join("link")).unwrap();
    let swapped = Arc::new(AtomicBool::new(false));
    let swapped_cb = swapped.clone();
    let s2_cb = s2.clone();
    let res2 = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default()).on_progress(move |op, _| {
            if op.is_cleanup && !swapped_cb.swap(true, Ordering::SeqCst) {
                // Atomically replace `s2/a.txt` with a brand-new inode.
                let tmp_a = s2_cb.join(".new_a");
                fs::write(&tmp_a, b"BRAND-NEW-SRC-A\n").unwrap();
                fs::rename(&tmp_a, s2_cb.join("a.txt")).unwrap();
                // Replace symlink `s2/link` with a regular file.
                let tmp_l = s2_cb.join(".new_l");
                fs::write(&tmp_l, b"PRECIOUS-FILE-OVER-LINK\n").unwrap();
                fs::rename(&tmp_l, s2_cb.join("link")).unwrap();
            }
        });
        ctx.recursive_copy_or_move(
            vec![(s2.clone(), d2.join("pack"))],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    assert!(res2.is_err(), "cleanup over replaced source file/symlink must return Err");
    assert_eq!(fs::read(s2.join("a.txt")).unwrap(), b"BRAND-NEW-SRC-A\n");
    assert_eq!(fs::read(s2.join("link")).unwrap(), b"PRECIOUS-FILE-OVER-LINK\n");
}

#[cfg(unix)]
#[test]
fn round4_defect2_quick_moves_rollback_error_is_bounded() {
    let root = TempDir::new("r4-d2-qmoves");
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    // 600 files on same disk so `copy_or_move` processes them in its `quick_moves` loop.
    let paths: Vec<PathBuf> = (0..600)
        .map(|i| {
            let p = src.join(format!("photo_{i:04}.jpg"));
            fs::write(&p, format!("pic-{i}")).unwrap();
            p
        })
        .collect();

    let ctrl = Controller::default();
    let ctrl_watch = ctrl.clone();
    let src_watch = src.clone();
    let dst_watch = dst.clone();

    // Pause once >= 120 quick moves landed in `dst`, recreate their names in `src`
    // to block rollback of all 120+ moved items, then cancel while still in `quick_moves`.
    let watcher = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let count = fs::read_dir(&dst_watch).map(|rd| rd.count()).unwrap_or(0);
            if count >= 120 {
                ctrl_watch.pause();
                std::thread::sleep(std::time::Duration::from_millis(40));
                if let Ok(rd) = fs::read_dir(&dst_watch) {
                    for ent in rd.flatten() {
                        let _ = fs::write(src_watch.join(ent.file_name()), b"blocker");
                    }
                }
                ctrl_watch.cancel();
                break;
            }
            if std::time::Instant::now() >= deadline {
                ctrl_watch.cancel();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });

    let res = run_compio(async {
        let (tx, _rx) = futures_mpsc::channel::<BackendMessage>(8);
        let msg_tx = Arc::new(tokio::sync::Mutex::new(tx));
        Operation::Move {
            paths,
            to: dst.clone(),
            cross_device_copy: false,
        }
        .perform(&msg_tx, ctrl.clone())
        .await
    });
    watcher.join().unwrap();

    let err = res.expect_err("blocked quick_moves rollback must return Err");
    let msg = err.to_string();
    assert!(
        msg.contains("Operation cancelled, but some items could not be restored ("),
        "Defect 2: quick_moves rollback must use format_rollback_failures, got: {msg}"
    );
    assert!(
        msg.contains("(+") && msg.contains(" more)"),
        "Defect 2: quick_moves rollback must summarize excess items with (+N more), got: {msg}"
    );
    assert!(
        msg.len() < 1500,
        "Defect 2: quick_moves rollback error was unbounded ({} bytes)",
        msg.len()
    );
}

#[cfg(unix)]
#[test]
fn round4_defect4_cancel_during_final_sync_rolls_back_before_finishing() {
    let root = TempDir::new("r4-d4-sync-cancel");
    let src = root.path().join("src");
    let dst = root.path().join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    let pairs: Vec<_> = (0..5)
        .map(|i| {
            let n = format!("v{i}.bin");
            fs::write(src.join(&n), format!("new-video-{i}\n")).unwrap();
            fs::write(dst.join(&n), format!("old-video-{i}\n")).unwrap();
            (src.join(&n), dst.join(&n))
        })
        .collect();

    // 1. Copy + Replace cancelled inside final `sync` (batch 0): must roll back
    //    all 5 files to old content and return Cancelled (never Ok / Finishing).
    let ctrl_copy = Controller::default();
    let res_copy = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_copy.clone())
            .cancel_on_flush_batch(0)
            .on_replace(|_, _| Box::pin(async { ReplaceResult::Replace(true) }));
        ctx.recursive_copy_or_move(pairs.clone(), CopyMethod::Copy)
            .await
    });
    assert!(
        res_copy.is_err() && ctrl_copy.is_cancelled(),
        "Defect 4 (Copy): cancel during final sync must roll back and return Cancelled, is_err={} state={:?}",
        res_copy.is_err(),
        ctrl_copy.state()
    );
    for i in 0..5 {
        assert_eq!(
            fs::read_to_string(dst.join(format!("v{i}.bin"))).unwrap(),
            format!("old-video-{i}\n")
        );
    }
    assert!(
        fs::read_dir(&dst)
            .unwrap()
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().contains(".cosmic-bak-")),
        "zero .cosmic-bak- leftovers after cancel during final sync"
    );

    // 2. Cross-device Move + Replace cancelled inside final `sync` (before cleanup):
    //    must roll back destination and leave source intact (never enter Finishing).
    let (dev_a, dev_b) = two_device_tempdirs("r4-d4-move-sync");
    let ms = dev_a.path().join("s");
    let md = dev_b.path().join("d");
    fs::create_dir_all(&ms).unwrap();
    fs::create_dir_all(&md).unwrap();
    fs::write(ms.join("movie.mp4"), b"new-movie\n").unwrap();
    fs::write(md.join("movie.mp4"), b"old-movie\n").unwrap();
    let ctrl_move = Controller::default();
    let res_move = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_move.clone())
            .cancel_on_flush_batch(0)
            .on_replace(|_, _| Box::pin(async { ReplaceResult::Replace(false) }));
        ctx.recursive_copy_or_move(
            vec![(ms.join("movie.mp4"), md.join("movie.mp4"))],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    assert!(
        res_move.is_err() && ctrl_move.is_cancelled(),
        "Defect 4 (Move): cancel during final sync must roll back before cleanup, is_err={} state={:?}",
        res_move.is_err(),
        ctrl_move.state()
    );
    assert_eq!(fs::read(ms.join("movie.mp4")).unwrap(), b"new-movie\n");
    assert_eq!(fs::read(md.join("movie.mp4")).unwrap(), b"old-movie\n");
}

#[cfg(unix)]
#[test]
fn round4_defect5_backup_name_preserves_extension_and_own_name_check() {
    use cosmic_files::operation::fs_safe;
    use cosmic_files::operation::recursive::unique_backup_path;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = Path::new("/tmp/bak-ext-test");
    let pid = std::process::id();

    // Standard extension: IMG_0228.jpg -> IMG_0228.cosmic-bak-<pid>-<seq>.jpg
    let jpg = unique_backup_path(&dir.join("IMG_0228.jpg"));
    let jpg_name = jpg.file_name().unwrap();
    let jpg_s = jpg_name.to_str().unwrap();
    assert!(
        jpg_s.starts_with(&format!("IMG_0228.cosmic-bak-{pid}-")) && jpg_s.ends_with(".jpg"),
        "expected marker before .jpg, got {jpg_s}"
    );
    assert!(fs_safe::is_own_backup_name(jpg_name));

    // No extension: README -> README.cosmic-bak-<pid>-<seq>
    let no_ext = unique_backup_path(&dir.join("README"));
    let no_ext_name = no_ext.file_name().unwrap();
    assert!(
        no_ext_name
            .to_str()
            .unwrap()
            .starts_with(&format!("README.cosmic-bak-{pid}-"))
    );
    assert!(fs_safe::is_own_backup_name(no_ext_name));

    // Dotfile without extension: .bashrc -> .bashrc.cosmic-bak-<pid>-<seq>
    let dot = unique_backup_path(&dir.join(".bashrc"));
    let dot_name = dot.file_name().unwrap();
    assert!(
        dot_name
            .to_str()
            .unwrap()
            .starts_with(&format!(".bashrc.cosmic-bak-{pid}-"))
    );
    assert!(fs_safe::is_own_backup_name(dot_name));

    // Long filename with extension stays <= 240 bytes AND preserves `.jpg`.
    let long_jpg = format!("{}.jpg", "a".repeat(250));
    let long_bak = unique_backup_path(&dir.join(&long_jpg));
    let long_name = long_bak.file_name().unwrap();
    assert!(long_name.as_bytes().len() <= 240);
    assert!(long_name.to_str().unwrap().ends_with(".jpg"));
    assert!(fs_safe::is_own_backup_name(long_name));

    // Reject foreign PID and arbitrary trailing segments.
    assert!(!fs_safe::is_own_backup_name(OsStr::new(&format!(
        "IMG_0228.cosmic-bak-{}-0.jpg",
        pid.wrapping_add(1)
    ))));
    assert!(!fs_safe::is_own_backup_name(OsStr::new(&format!(
        "IMG_0228.cosmic-bak-{pid}-0.jpg.extra"
    ))));
    assert!(!fs_safe::is_own_backup_name(OsStr::new(&format!(
        "IMG_0228.cosmic-bak-{pid}-abc.jpg"
    ))));
}

fn leftover_temp_or_backup(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".cosmic-tmp-") || n.contains(".cosmic-bak-"))
        .collect()
}

/// Copying a large file in chunks must:
/// 1. Advance `Controller::activity()` on every flushed chunk (preventing false
///    "No progress" / `Close Anyway` stalls on slow drives);
/// 2. Emit monotonically non-decreasing progress that reflects real chunk
///    flushing (never jumping to 100% before syncing);
/// 3. Copy byte-identically and cleanly remove any Replace backup on completion.
#[test]
fn chunked_copy_syncs_in_parts_bumps_activity_and_reports_honest_progress() {
    use std::sync::Mutex;

    let root_dir = TempDir::new("chunked-copy-ok");
    let root = root_dir.path();
    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // 4 MiB deterministic payload with 256 KiB test chunks -> 16 chunks.
    let chunk: u64 = 256 * 1024;
    let total: usize = 4 * 1024 * 1024;
    let payload: Vec<u8> = (0..total).map(|i| ((i.wrapping_mul(31) ^ (i >> 9)) & 0xff) as u8).collect();
    let src_file = src_dir.join("movie.bin");
    let dst_file = dst_dir.join("movie.bin");
    fs::write(&src_file, &payload).unwrap();
    fs::write(&dst_file, b"old-destination-file").unwrap();

    let ctrl = Controller::default();
    let ctrl_cb = ctrl.clone();
    let samples: Arc<Mutex<Vec<(u64, Option<u64>, u64)>>> = Arc::new(Mutex::new(Vec::new()));
    let samples_cb = samples.clone();

    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone())
            .chunk_sync_bytes_for_test(chunk)
            .on_progress(move |_op, progress| {
                samples_cb.lock().unwrap().push((
                    progress.current_bytes,
                    progress.total_bytes,
                    ctrl_cb.activity(),
                ));
            })
            .on_replace(|_op, _| Box::pin(async { ReplaceResult::Replace(false) }));
        ctx.recursive_copy_or_move(vec![(src_file.clone(), dst_file.clone())], CopyMethod::Copy)
            .await
    });
    assert!(res.is_ok(), "chunked copy failed: {:?}", res.err());

    assert_eq!(fs::read(&dst_file).unwrap(), payload);
    let leftovers = leftover_temp_or_backup(&dst_dir);
    assert!(
        leftovers.is_empty(),
        "leftover staging/backup after chunked copy: {leftovers:?}"
    );

    let trace = samples.lock().unwrap();
    let byte_samples: Vec<(u64, u64)> = trace
        .iter()
        .filter(|(_, tot, _)| *tot == Some(total as u64))
        .map(|(cur, _, act)| (*cur, *act))
        .collect();
    assert!(
        !byte_samples.is_empty(),
        "expected progress callbacks for the large file"
    );
    for w in byte_samples.windows(2) {
        assert!(
            w[1].0 >= w[0].0,
            "progress moved backwards: {} -> {}",
            w[0].0,
            w[1].0
        );
        assert!(
            w[1].1 >= w[0].1,
            "activity moved backwards: {} -> {}",
            w[0].1,
            w[1].1
        );
    }
    assert_eq!(
        byte_samples.last().unwrap().0,
        total as u64,
        "final chunked progress must reach total_bytes"
    );

    // On a non-reflink filesystem (ext4/tmpfs), all 16 chunks run `wait_chunk_sync`,
    // bumping activity >= 16 times. On a CoW reflink filesystem (btrfs/xfs),
    // `FICLONE` completes in O(1) with a single instant activity bump and full bytes.
    let total_activity = ctrl.activity();
    if byte_samples.len() > 2 {
        assert!(
            total_activity >= 16,
            "expected at least 16 chunk activity bumps for 16 chunks, got {total_activity}"
        );
        // Intermediate progress callbacks must exist strictly between 0 and total.
        let mid_count = byte_samples
            .iter()
            .filter(|(b, _)| *b > 0 && *b < total as u64)
            .count();
        assert!(
            mid_count >= 8,
            "expected honest intermediate progress across chunks, got {mid_count} samples"
        );
    } else {
        assert!(
            total_activity >= 1,
            "reflink fast path must still bump controller activity"
        );
    }
}

/// Cancelling mid-way through a chunked copy must abort promptly between chunks,
/// remove the `.cosmic-tmp-*` staging file, and leave any replaced destination
/// untouched with zero leftover `.cosmic-bak-*` artifacts.
#[test]
fn chunked_copy_cancel_mid_transfer_restores_backup_and_cleans_staging() {
    use cosmic_files::operation::recursive::OpFlow;

    let root_dir = TempDir::new("chunked-copy-cancel");
    let root = root_dir.path();
    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let chunk: u64 = 256 * 1024;
    let total: usize = 6 * 1024 * 1024;
    let src_file = src_dir.join("big.bin");
    let dst_file = dst_dir.join("big.bin");
    fs::write(&src_file, vec![0xA5u8; total]).unwrap();
    fs::write(&dst_file, b"precious-original-data").unwrap();

    let ctrl = Controller::default();
    let ctrl_cb = ctrl.clone();
    let max_bytes = Arc::new(AtomicU64::new(0));
    let max_cb = max_bytes.clone();

    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone())
            .chunk_sync_bytes_for_test(chunk)
            .on_progress(move |_op, progress| {
                max_cb.fetch_max(progress.current_bytes, Ordering::SeqCst);
                if progress.current_bytes >= 2 * chunk && progress.total_bytes == Some(total as u64) {
                    ctrl_cb.cancel();
                }
            })
            .on_replace(|_op, _| Box::pin(async { ReplaceResult::Replace(false) }));
        ctx.recursive_copy_or_move(vec![(src_file.clone(), dst_file.clone())], CopyMethod::Copy)
            .await
    });

    assert!(
        res.is_err() || matches!(res, Ok(OpFlow::Cancelled)),
        "expected cancellation error/flow"
    );
    assert!(
        ctrl.is_cancelled(),
        "mid-copy cancel must preserve ControllerState::Cancelled (not overwrite with Failed, which would block Cancel & Close)"
    );
    assert_eq!(
        fs::read(&dst_file).unwrap(),
        b"precious-original-data",
        "original destination must remain intact after mid-copy cancellation"
    );
    let leftovers = leftover_temp_or_backup(&dst_dir);
    assert!(
        leftovers.is_empty(),
        "leftover staging/backup after mid-copy cancel: {leftovers:?}"
    );
    assert_eq!(fs::metadata(&src_file).unwrap().len(), total as u64);
}

/// Edge-case file sizes around `chunk_sync_bytes` (`0`, `chunk - 1`, `chunk`,
/// `chunk + 1`, `2 * chunk`, `2 * chunk + 13`) must copy byte-identically and
/// preserve permissions & timestamps without off-by-one tail bugs.
#[test]
fn chunked_copy_zero_and_exact_chunk_boundaries() {
    use std::os::unix::fs::PermissionsExt;

    let root_dir = TempDir::new("chunked-copy-edges");
    let root = root_dir.path();
    let src_dir = root.join("src");
    let dst_dir = root.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    let chunk: usize = 256 * 1024;
    let sizes = [0, 1, chunk - 1, chunk, chunk + 1, 2 * chunk, 2 * chunk + 13];
    let mut pairs = Vec::new();
    let mut expected = Vec::new();
    for (idx, &sz) in sizes.iter().enumerate() {
        let name = format!("case_{idx}_{sz}.bin");
        let data: Vec<u8> = (0..sz).map(|i| ((i.wrapping_mul(17) + idx * 7) & 0xff) as u8).collect();
        let src = src_dir.join(&name);
        let dst = dst_dir.join(&name);
        fs::write(&src, &data).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o640)).unwrap();
        pairs.push((src, dst));
        expected.push(data);
    }

    let ctrl = Controller::default();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone()).chunk_sync_bytes_for_test(chunk as u64);
        ctx.recursive_copy_or_move(pairs.clone(), CopyMethod::Copy).await
    });
    assert!(res.is_ok(), "edge-size chunked copies failed: {:?}", res.err());

    for ((src, dst), want) in pairs.iter().zip(expected.iter()) {
        assert_eq!(fs::read(dst).unwrap(), *want, "mismatch for {}", dst.display());
        let src_meta = fs::metadata(src).unwrap();
        let dst_meta = fs::metadata(dst).unwrap();
        assert_eq!(dst_meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(dst_meta.modified().unwrap(), src_meta.modified().unwrap());
    }
    let leftovers = leftover_temp_or_backup(&dst_dir);
    assert!(
        leftovers.is_empty(),
        "leftover staging/backup: {leftovers:?}"
    );
}

/// Unit tests for the slow/removable-drive classifier (`fs_safe`) that gates
/// chunked writeback so fast NVMe `btrfs`/`ext4` stays within <= 3% while
/// removable USB/MMC drives, FAT/exFAT/NTFS/FUSE/network FS, and slow local
/// drives always sync in 32 MiB chunks.
#[test]
fn chunk_sync_device_policy_classifies_removable_slow_and_fast_targets() {
    use cosmic_files::operation::fs_safe;
    use std::time::Duration;

    // Removable / slow filesystem magics always chunk.
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::MSDOS_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::EXFAT_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::NTFS3_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::FUSE_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::CIFS_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::SMB2_SUPER_MAGIC));
    assert!(fs_safe::is_always_chunk_fs_magic(fs_safe::NFS_SUPER_MAGIC));
    // Local fast filesystems (ext4 = 0xef53, btrfs = 0x9123683e, xfs = 0x58465342) probe.
    assert!(!fs_safe::is_always_chunk_fs_magic(0xef53));
    assert!(!fs_safe::is_always_chunk_fs_magic(0x9123_683e));
    assert!(!fs_safe::is_always_chunk_fs_magic(0x5846_5342));

    // Throughput probe threshold (150 MiB/s for a 16 MiB chunk ≈ 106.7 ms).
    let chunk = 16 * 1024 * 1024u64;
    assert!(fs_safe::is_fast_chunk_sync(chunk, Duration::from_millis(32))); // ~500 MiB/s NVMe
    assert!(fs_safe::is_fast_chunk_sync(chunk, Duration::from_millis(100))); // ~160 MiB/s SSD
    assert!(!fs_safe::is_fast_chunk_sync(chunk, Duration::from_millis(160))); // ~100 MiB/s HDD
    assert!(!fs_safe::is_fast_chunk_sync(chunk, Duration::from_millis(1600))); // ~10 MiB/s USB/throttled

    // Sysfs USB / MMC path detection (catches USB enclosures even with removable == 0).
    assert!(fs_safe::is_removable_sysfs_realpath(Path::new(
        "/sys/devices/pci0000:00/0000:00:14.0/usb2/2-3/host4/block/sdb/sdb1"
    )));
    assert!(fs_safe::is_removable_sysfs_realpath(Path::new(
        "/sys/devices/pci0000:00/mmc_host/mmc0/mmc0:aaaa/block/mmcblk0/mmcblk0p1"
    )));
    assert!(!fs_safe::is_removable_sysfs_realpath(Path::new(
        "/sys/devices/pci0000:00/0000:00:02.1/0000:01:00.0/nvme/nvme1/nvme1n1/nvme1n1p2"
    )));
    assert!(!fs_safe::is_removable_sysfs_realpath(Path::new(
        "/sys/devices/virtual/block/loop0"
    )));

    // `/proc/self/mountinfo` resolution for anonymous btrfs superblock `0:37`.
    let sample_mountinfo = "\
43 1 0:37 /@ / rw,noatime shared:1 - btrfs /dev/nvme1n1p2 rw,compress=zstd:1
55 43 0:51 / /run/media/u/USB rw,relatime shared:2 - btrfs /dev/sdb1 rw,space_cache=v2
";
    assert_eq!(
        fs_safe::parse_mountinfo_device_for_dev(sample_mountinfo, 0, 37).as_deref(),
        Some("/dev/nvme1n1p2")
    );
    assert_eq!(
        fs_safe::parse_mountinfo_device_for_dev(sample_mountinfo, 0, 51).as_deref(),
        Some("/dev/sdb1")
    );
    assert_eq!(
        fs_safe::parse_mountinfo_device_for_dev(sample_mountinfo, 0, 99),
        None
    );

    #[cfg(target_os = "linux")]
    {
        // Linux makedev(259, 3) = (259 << 8) | 3 = 0x10303
        assert_eq!(fs_safe::dev_major(0x10303), 259);
        assert_eq!(fs_safe::dev_minor(0x10303), 3);
        // Extended minor > 255: makedev(8, 257) = (8 << 8) | 1 | (1 << 20)
        let dev = (8u64 << 8) | 1u64 | (1u64 << 20);
        assert_eq!(fs_safe::dev_major(dev), 8);
        assert_eq!(fs_safe::dev_minor(dev), 257);
    }
}

/// Regression test (fails on `7feb14c`): moving 40 files out of an unstable-inode
/// filesystem (`vfat`/`exfat`) when synthetic inodes change between copy and
/// source cleanup must still remove every unchanged source file, while keeping
/// any source file whose content/size/mtime changed AND still rejecting swapped
/// inodes on stable-inode filesystems (`ext4`/`tmpfs`).
#[test]
fn vfat_source_cleanup_removes_unchanged_source_after_inode_change_but_keeps_edited_source() {
    use cosmic_files::operation::fs_safe;
    use std::sync::atomic::AtomicBool;

    let (src_dev, dst_dev) = two_device_tempdirs("vfat-src-cleanup");
    let src_dir = src_dev.path().join("card");
    let dst_dir = dst_dev.path().join("disk");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // Create 40 source files on device A.
    let mut pairs = Vec::new();
    let mut src_files = Vec::new();
    for i in 0..40usize {
        let name = format!("photo_{i:02}.jpg");
        let s = src_dir.join(&name);
        let d = dst_dir.join(&name);
        fs::write(&s, format!("photo-bytes-{i:02}\n")).unwrap();
        src_files.push(s.clone());
        pairs.push((s, d));
    }

    // Simulate kernel icache eviction changing all 40 inodes on vfat/exfat right
    // after the last copy finishes and BEFORE cleanup starts: replace each source
    // file with a fresh inode having identical bytes and identical mtime.
    // On file #0..39 we preserve exact bytes + mtime; on file #39 we keep it
    // untouched in this first run so all 40 must be cleanly removed!
    let swapped = Arc::new(AtomicBool::new(false));
    let swapped_cb = swapped.clone();
    let src_files_cb = src_files.clone();
    let ctrl = Controller::default();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone())
            .assume_unstable_inodes_for_test(true)
            .on_progress(move |op, _p| {
                if op.is_cleanup && !swapped_cb.swap(true, Ordering::SeqCst) {
                    for s in &src_files_cb {
                        let bytes = fs::read(s).unwrap();
                        let meta = fs::metadata(s).unwrap();
                        let mtime = meta.modified().unwrap();
                        let tmp = s.with_extension("reino");
                        fs::write(&tmp, &bytes).unwrap();
                        let f = fs::OpenOptions::new().write(true).open(&tmp).unwrap();
                        f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                        drop(f);
                        let old_ino = meta.ino();
                        fs::rename(&tmp, s).unwrap();
                        assert_ne!(
                            fs::metadata(s).unwrap().ino(),
                            old_ino,
                            "expected fresh inode to simulate FAT/exFAT eviction"
                        );
                    }
                }
            });
        ctx.recursive_copy_or_move(
            pairs.clone(),
            CopyMethod::Move {
                cross_device_copy: false,
            },
        )
        .await
    });
    assert!(
        res.is_ok(),
        "vfat/exfat move with evicted inodes must clean all 40 unchanged sources: {:?}",
        res.err()
    );
    for (s, d) in &pairs {
        assert!(!s.exists(), "unchanged source {} was left behind", s.display());
        assert!(d.exists(), "destination {} missing", d.display());
    }

    // Now test that an edited source on vfat/exfat (different size/content) is
    // STILL kept safe, and that on a stable-inode filesystem (`assume_unstable = false`)
    // an inode-swapped file with identical size+mtime is STILL NOT removed.
    let src_edit = src_dev.path().join("card_edit");
    let dst_edit = dst_dev.path().join("disk_edit");
    fs::create_dir_all(&src_edit).unwrap();
    fs::create_dir_all(&dst_edit).unwrap();
    let s_keep = src_edit.join("edited.txt");
    let d_keep = dst_edit.join("edited.txt");
    fs::write(&s_keep, b"original-10").unwrap();
    let s_keep_cb = s_keep.clone();
    let did_edit = Arc::new(AtomicBool::new(false));
    let did_edit_cb = did_edit.clone();
    let ctrl_edit = Controller::default();
    let res_edit = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_edit.clone())
            .assume_unstable_inodes_for_test(true)
            .on_progress(move |op, _p| {
                if op.is_cleanup && !did_edit_cb.swap(true, Ordering::SeqCst) {
                    fs::write(&s_keep_cb, b"edited-after-copy-longer").unwrap();
                }
            });
        ctx.recursive_copy_or_move(
            vec![(s_keep.clone(), d_keep.clone())],
            CopyMethod::Move {
                cross_device_copy: false,
            },
        )
        .await
    });
    assert!(
        res_edit.is_err(),
        "edited source on vfat/exfat must still fail cleanup and stay intact"
    );
    assert!(
        res_edit.err().unwrap().is_incomplete(),
        "incomplete source cleanup must carry typed OperationErrorType::Incomplete"
    );
    assert_eq!(fs::read(&s_keep).unwrap(), b"edited-after-copy-longer");
    assert_eq!(fs::read(&d_keep).unwrap(), b"original-10");

    // Stable-inode control (`unstable_inode_fs = false`): inode swap with same
    // metadata signature must NOT match.
    let s_stable = src_edit.join("stable.txt");
    fs::write(&s_stable, b"same-bytes").unwrap();
    let expected = fs_safe::entry_id(&s_stable).unwrap();
    let mtime = fs::metadata(&s_stable).unwrap().modified().unwrap();
    let tmp = src_edit.join("stable.new");
    fs::write(&tmp, b"same-bytes").unwrap();
    let f = fs::OpenOptions::new().write(true).open(&tmp).unwrap();
    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
    drop(f);
    fs::rename(&tmp, &s_stable).unwrap();
    assert!(
        !fs_safe::unlink_source_if_matches(&s_stable, fs_safe::SourceCheck::from_id(expected), false),
        "stable-inode filesystem must reject inode-swapped source file"
    );
    assert!(s_stable.exists());
}

/// Regression test for `restored_inodes` ctime tracking: if a file created in
/// the current batch is edited in place with the exact same byte size AND
/// restored `mtime`, then replaced by another twin file in the same batch, and
/// the user cancels, rollback must detect the ctime mismatch and PRESERVE the
/// edited file instead of silently deleting it with `Ok`. Meanwhile an unedited
/// intra-batch Replace still rolls back cleanly with `Ok`.
#[test]
fn restored_inodes_preserves_same_size_same_mtime_edit_in_intra_batch_replace() {
    let root_dir = TempDir::new("restored-inodes-ctime");
    let root = root_dir.path();
    let src1 = root.join("src1");
    let src2 = root.join("src2");
    let dst = root.join("dst");
    fs::create_dir_all(&src1).unwrap();
    fs::create_dir_all(&src2).unwrap();
    fs::create_dir_all(&dst).unwrap();

    fs::write(src1.join("twin.txt"), b"first--10!").unwrap();
    fs::write(src2.join("twin.txt"), b"second-10!").unwrap();
    fs::write(src2.join("stop.txt"), b"trigger-cancel").unwrap();
    fs::write(dst.join("stop.txt"), b"existing-stop").unwrap();

    // 1. Edited case: edit dst/twin.txt (same 10 bytes, same mtime) right before
    //    src2/twin.txt replaces it, then cancel on dst/stop.txt.
    let dst_twin = dst.join("twin.txt");
    let dst_twin_cb = dst_twin.clone();
    let ctrl_edit = Controller::default();
    let res_edit = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_edit.clone()).on_replace(move |op, _| {
            let name = op.to.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ans = if name == "twin.txt" {
                std::thread::sleep(std::time::Duration::from_millis(15));
                let orig_mtime = fs::metadata(&dst_twin_cb).unwrap().modified().unwrap();
                {
                    use std::io::Write;
                    let mut f = fs::OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(&dst_twin_cb)
                        .unwrap();
                    f.write_all(b"EDITED-10!").unwrap();
                    f.set_times(fs::FileTimes::new().set_modified(orig_mtime))
                        .unwrap();
                }
                ReplaceResult::Replace(false)
            } else {
                ReplaceResult::Cancel
            };
            Box::pin(async move { ans })
        });
        ctx.recursive_copy_or_move(
            vec![
                (src1.join("twin.txt"), dst.join("twin.txt")),
                (src2.join("twin.txt"), dst.join("twin.txt")),
                (src2.join("stop.txt"), dst.join("stop.txt")),
            ],
            CopyMethod::Copy,
        )
        .await
    });
    assert!(
        res_edit.is_err(),
        "rollback must report failure instead of silently deleting edited twin.txt"
    );
    assert!(
        res_edit.err().unwrap().is_incomplete(),
        "incomplete rollback must carry typed OperationErrorType::Incomplete"
    );
    assert_eq!(
        fs::read(&dst_twin).unwrap(),
        b"EDITED-10!",
        "in-place same-size + restored-mtime edit before intra-batch Replace must survive rollback"
    );

    // 2. Unedited control: identical intra-batch Replace + cancel with NO edit
    //    must still roll back cleanly with Ok and zero leftovers.
    let dst_clean = root.join("dst_clean");
    fs::create_dir_all(&dst_clean).unwrap();
    fs::write(dst_clean.join("stop.txt"), b"existing-stop").unwrap();
    let ctrl_ok = Controller::default();
    let res_ok = run_compio(async {
        let mut ctx = CopyContext::new(ctrl_ok.clone()).on_replace(|op, _| {
            let name = op.to.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ans = if name == "twin.txt" {
                ReplaceResult::Replace(false)
            } else {
                ReplaceResult::Cancel
            };
            Box::pin(async move { ans })
        });
        ctx.recursive_copy_or_move(
            vec![
                (src1.join("twin.txt"), dst_clean.join("twin.txt")),
                (src2.join("twin.txt"), dst_clean.join("twin.txt")),
                (src2.join("stop.txt"), dst_clean.join("stop.txt")),
            ],
            CopyMethod::Copy,
        )
        .await
    });
    assert!(
        res_ok.is_ok(),
        "unedited intra-batch Replace must roll back cleanly: {:?}",
        res_ok.err()
    );
    assert!(!dst_clean.join("twin.txt").exists());
    assert!(leftover_temp_or_backup(&dst_clean).is_empty());
}

/// Regression test for Defect 1 (vfat 2-second mtime window data loss):
/// - same inode with changed `ctime` MUST be preserved even on vfat/exfat;
/// - swapped inode within 2 s of copy end with same size+mtime but edited bytes
///   MUST be preserved (detected via copy-time SHA-256);
/// - swapped inode within 2 s with UNEDITED bytes MUST be removed cleanly EVEN
///   when another twin file in the same batch already replaced the destination
///   (proving comparison uses the copy-time digest, not the destination file);
/// - swapped inode within 2 s that cannot be read MUST be preserved with warning.
#[test]
fn vfat_move_preserves_same_size_2s_window_edits_same_and_swapped_inode() {
    use cosmic_files::operation::fs_safe;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    // 0. Pure predicate checks: same inode with different ctime MUST fail even
    //    when unstable_inode_fs = true; the 2 s content check applies ONLY on
    //    vfat, with or without an inode change.
    let base = fs_safe::EntryId {
        dev: 1,
        ino: 42,
        file_type: 0o100_000, // S_IFREG
        size: 10,
        mtime_sec: 1_700_000_000,
        mtime_nsec: 0,
        ctime: Some((1_700_000_000, 100)),
    };
    let same_ino_new_ctime = fs_safe::EntryId {
        ctime: Some((1_700_000_000, 999)),
        ..base
    };
    assert!(
        !fs_safe::entry_matches_source(same_ino_new_ctime, base, true),
        "same inode with different ctime must NEVER match on vfat/exfat"
    );
    let swapped_ino = fs_safe::EntryId {
        ino: 99,
        ctime: Some((1_700_000_000, 999)),
        ..base
    };
    assert!(fs_safe::entry_matches_source(swapped_ino, base, true));
    assert!(!fs_safe::entry_matches_source(swapped_ino, base, false));
    // The window is anchored at the instant reading started: any later edit
    // has mtime >= read_started - 2 s. It applies with the SAME inode too,
    // because on Linux vfat `ctime` is the truncated mtime (kernel 7.3.9: an
    // in-place rewrite inside the window keeps ino, mtime and ctime).
    assert!(fs_safe::vfat_needs_content_check(swapped_ino, Some(1_700_000_002), true));
    assert!(fs_safe::vfat_needs_content_check(swapped_ino, Some(1_699_999_990), true));
    assert!(!fs_safe::vfat_needs_content_check(swapped_ino, Some(1_700_000_003), true));
    assert!(!fs_safe::vfat_needs_content_check(swapped_ino, Some(1_700_000_000), false));
    assert!(fs_safe::vfat_needs_content_check(base, Some(1_700_000_000), true));
    assert!(fs_safe::vfat_needs_content_check(base, Some(1_700_000_002), true));
    assert!(!fs_safe::vfat_needs_content_check(base, Some(1_700_000_003), true));
    assert!(fs_safe::vfat_needs_content_check(base, None, true));

    // 0b. Real-vfat metadata, simulated: same inode, same size, mtime AND
    //     ctime unchanged after an in-place edit inside the window. Metadata
    //     alone matches, so only the copy-time digest can keep the edit.
    {
        use sha2::Digest as _;
        let dir = TempDir::new("vfat-same-ino-ctime");
        let f = dir.path().join("photo.jpg");
        fs::write(&f, b"ORIGINAL-BYTES-16").unwrap();
        let orig_digest: [u8; 32] = sha2::Sha256::digest(b"ORIGINAL-BYTES-16").into();
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let mtime = fs::metadata(&f).unwrap().modified().unwrap();
        {
            use std::io::{Seek, Write};
            let mut h = fs::OpenOptions::new().write(true).open(&f).unwrap();
            h.seek(std::io::SeekFrom::Start(0)).unwrap();
            h.write_all(b"EDITED!!-BYTES-16").unwrap();
            h.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
        }
        // What vfat reports after the edit is what it reported before it.
        let seen = fs_safe::entry_id(&f).unwrap();
        let check = fs_safe::SourceCheck {
            id: seen,
            content_sha256: Some(orig_digest),
            read_started_sec: Some(started),
        };
        assert!(fs_safe::entry_matches_source(seen, seen, true));
        assert!(
            !fs_safe::unlink_source_if_matches(&f, check, true),
            "same-inode, same-ctime vfat edit inside the window must be kept"
        );
        assert_eq!(fs::read(&f).unwrap(), b"EDITED!!-BYTES-16");
        // Digest of what is on disk now: unchanged since the copy, removed.
        let check_now = fs_safe::SourceCheck {
            content_sha256: Some(sha2::Sha256::digest(b"EDITED!!-BYTES-16").into()),
            ..check
        };
        assert!(fs_safe::unlink_source_if_matches(&f, check_now, true));
        assert!(!f.exists());
    }

    let (src_dev, dst_dev) = two_device_tempdirs("vfat-2s-edit");

    // A. In-place edit on SAME inode with exact same size and restored mtime
    //    (simulates FAT's 2 s mtime quantization without cache eviction).
    let src_a = src_dev.path().join("case_a");
    let dst_a = dst_dev.path().join("case_a");
    fs::create_dir_all(&src_a).unwrap();
    fs::create_dir_all(&dst_a).unwrap();
    let fa = src_a.join("note.txt");
    let da = dst_a.join("note.txt");
    fs::write(&fa, b"ORIG--10B!").unwrap();
    let fa_cb = fa.clone();
    let edited_a = Arc::new(AtomicBool::new(false));
    let edited_a_cb = edited_a.clone();
    let res_a = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_progress(move |op, _| {
                if op.is_cleanup && !edited_a_cb.swap(true, Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    let mtime = fs::metadata(&fa_cb).unwrap().modified().unwrap();
                    let mut f = fs::OpenOptions::new().write(true).open(&fa_cb).unwrap();
                    f.write_all(b"EDIT--10B!").unwrap();
                    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                }
            });
        ctx.recursive_copy_or_move(
            vec![(fa.clone(), da.clone())],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    assert!(
        res_a.is_err() && res_a.as_ref().err().unwrap().is_incomplete(),
        "same-inode 2 s window edit on vfat must be kept with Incomplete error, err={:?}",
        res_a.as_ref().err()
    );
    assert_eq!(fs::read(&fa).unwrap(), b"EDIT--10B!");
    assert_eq!(fs::read(&da).unwrap(), b"ORIG--10B!");

    // B. Atomic-replace edit (SWAPPED inode) within 2 s, exact same size and
    //    exact same mtime, different bytes -> caught by copy-time SHA-256!
    let src_b = src_dev.path().join("case_b");
    let dst_b = dst_dev.path().join("case_b");
    fs::create_dir_all(&src_b).unwrap();
    fs::create_dir_all(&dst_b).unwrap();
    let fb = src_b.join("swap.txt");
    let db = dst_b.join("swap.txt");
    fs::write(&fb, b"BEFORE-10!").unwrap();
    let fb_cb = fb.clone();
    let edited_b = Arc::new(AtomicBool::new(false));
    let edited_b_cb = edited_b.clone();
    let res_b = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_progress(move |op, _| {
                if op.is_cleanup && !edited_b_cb.swap(true, Ordering::SeqCst) {
                    let meta = fs::metadata(&fb_cb).unwrap();
                    let mtime = meta.modified().unwrap();
                    let old_ino = meta.ino();
                    let tmp = fb_cb.with_extension("new");
                    fs::write(&tmp, b"AFTER--10!").unwrap();
                    let f = fs::OpenOptions::new().write(true).open(&tmp).unwrap();
                    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                    drop(f);
                    fs::rename(&tmp, &fb_cb).unwrap();
                    assert_ne!(fs::metadata(&fb_cb).unwrap().ino(), old_ino);
                }
            });
        ctx.recursive_copy_or_move(
            vec![(fb.clone(), db.clone())],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    assert!(
        res_b.is_err() && res_b.as_ref().err().unwrap().is_incomplete(),
        "swapped-inode 2 s window edit on vfat must be kept with Incomplete error, err={:?}",
        res_b.as_ref().err()
    );
    assert_eq!(fs::read(&fb).unwrap(), b"AFTER--10!");
    assert_eq!(fs::read(&db).unwrap(), b"BEFORE-10!");

    // C. Swapped inode within 2 s, UNEDITED, while a twin file in the SAME batch
    //    replaced the destination: comparing against the copy-time SHA-256 (NOT
    //    the destination) still removes both untouched sources with Ok!
    let src_c1 = src_dev.path().join("case_c1");
    let src_c2 = src_dev.path().join("case_c2");
    let dst_c = dst_dev.path().join("case_c");
    fs::create_dir_all(&src_c1).unwrap();
    fs::create_dir_all(&src_c2).unwrap();
    fs::create_dir_all(&dst_c).unwrap();
    let fc1 = src_c1.join("twin.txt");
    let fc2 = src_c2.join("twin.txt");
    let dc = dst_c.join("twin.txt");
    fs::write(&fc1, b"FIRST--10!").unwrap();
    fs::write(&fc2, b"SECOND-10!").unwrap();
    let fc1_cb = fc1.clone();
    let swapped_c = Arc::new(AtomicBool::new(false));
    let swapped_c_cb = swapped_c.clone();
    let res_c = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .assume_unstable_inodes_for_test(true)
            .on_replace(|_, _| Box::pin(async { ReplaceResult::Replace(true) }))
            .on_progress(move |op, _| {
                if op.is_cleanup && !swapped_c_cb.swap(true, Ordering::SeqCst) {
                    replace_file_with_new_inode_same_metadata(&fc1_cb);
                }
            });
        ctx.recursive_copy_or_move(
            vec![(fc1.clone(), dc.clone()), (fc2.clone(), dc.clone())],
            CopyMethod::Move { cross_device_copy: false },
        )
        .await
    });
    assert!(
        res_c.is_ok(),
        "unedited twin with swapped inode must clean via copy-time SHA-256, err={:?}",
        res_c.as_ref().err()
    );
    assert!(!fc1.exists(), "first untouched source must be removed");
    assert!(!fc2.exists(), "second untouched source must be removed");
    assert_eq!(fs::read(&dc).unwrap(), b"SECOND-10!");

    // D. Swapped inode within 2 s that becomes unreadable before cleanup MUST
    //    be preserved with an Incomplete warning (non-root only).
    if !running_as_root() {
        let src_d = src_dev.path().join("case_d");
        let dst_d = dst_dev.path().join("case_d");
        fs::create_dir_all(&src_d).unwrap();
        fs::create_dir_all(&dst_d).unwrap();
        let fd_path = src_d.join("unreadable.txt");
        let dd_path = dst_d.join("unreadable.txt");
        fs::write(&fd_path, b"SECRET-10!").unwrap();
        let fd_cb = fd_path.clone();
        let locked_d = Arc::new(AtomicBool::new(false));
        let locked_d_cb = locked_d.clone();
        let res_d = run_compio(async {
            let mut ctx = CopyContext::new(Controller::default())
                .assume_unstable_inodes_for_test(true)
                .on_progress(move |op, _| {
                    if op.is_cleanup && !locked_d_cb.swap(true, Ordering::SeqCst) {
                        replace_file_with_new_inode_same_metadata(&fd_cb);
                        fs::set_permissions(&fd_cb, fs::Permissions::from_mode(0o000)).unwrap();
                    }
                });
            ctx.recursive_copy_or_move(
                vec![(fd_path.clone(), dd_path.clone())],
                CopyMethod::Move { cross_device_copy: false },
            )
            .await
        });
        fs::set_permissions(&fd_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            res_d.is_err() && res_d.as_ref().err().unwrap().is_incomplete(),
            "unreadable inode-swapped vfat source must be kept with warning, err={:?}",
            res_d.as_ref().err()
        );
        assert_eq!(fs::read(&fd_path).unwrap(), b"SECRET-10!");
    }
}

/// Randomized 400-round vfat source-edit stress test with fixed seed:
/// mixes same-inode edits (same size & mtime), swapped-inode edits (same size
/// & mtime), untouched inode-evicted files, old mtimes, and intra-batch twin
/// filename replacements. Invariants:
/// - ZERO edits are ever lost (every edited file remains on source and cleanup
///   returns a typed Incomplete error);
/// - ZERO untouched files are falsely left behind on clean rounds (even when
///   another twin replaced the destination).
#[test]
fn vfat_randomized_400_rounds_same_size_2s_window_edits_zero_loss() {
    use std::io::Write;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, SystemTime};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn range(&mut self, n: usize) -> usize {
            (self.next() as usize) % n
        }
    }

    let (src_dev, dst_dev) = two_device_tempdirs("vfat-fuzz-400");
    let mut rng = Rng(0x2026_1220_FA70_5AFEu64);
    let tokio_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = tokio_rt.enter();
    let compio_rt = compio::runtime::RuntimeBuilder::new().build().unwrap();

    for round in 0..400usize {
        let s_root = src_dev.path().join(format!("r{round}_s"));
        let d_root = dst_dev.path().join(format!("r{round}_d"));
        fs::create_dir_all(&s_root).unwrap();
        fs::create_dir_all(&d_root).unwrap();

        let count = 2 + rng.range(4);
        let use_twin = rng.range(3) == 0;
        let mut pairs = Vec::with_capacity(count);
        let mut actions = Vec::with_capacity(count);

        // Action per file:
        // 0 = untouched, 1 = untouched + inode swap (recent),
        // 2 = untouched + inode swap (old mtime > 10 s),
        // 3 = in-place same-size + same-mtime edit (same inode),
        // 4 = atomic-rename same-size + same-mtime edit (swapped inode).
        let any_edit_round = rng.range(2) == 0;
        for idx in 0..count {
            let sub = s_root.join(format!("g{idx}"));
            fs::create_dir_all(&sub).unwrap();
            let fname = if use_twin && idx < 2 {
                "twin.txt".to_string()
            } else {
                format!("f{idx}.txt")
            };
            let s = sub.join(&fname);
            let d = d_root.join(&fname);
            let orig = format!("R{round:03}-I{idx:02}-ORIG!");
            fs::write(&s, orig.as_bytes()).unwrap();
            let act = if any_edit_round && idx == 0 {
                3 + rng.range(2)
            } else {
                rng.range(3)
            };
            if act == 2 {
                let old = SystemTime::now() - Duration::from_secs(30);
                let f = fs::OpenOptions::new().write(true).open(&s).unwrap();
                f.set_times(fs::FileTimes::new().set_modified(old)).unwrap();
            }
            pairs.push((s.clone(), d));
            actions.push((s, act, orig));
        }

        let actions_cb = actions.clone();
        let triggered = Arc::new(AtomicBool::new(false));
        let triggered_cb = triggered.clone();
        let res = compio_rt.block_on(async {
            let mut ctx = CopyContext::new(Controller::default())
                .assume_unstable_inodes_for_test(true)
                .on_replace(|_, _| Box::pin(async { ReplaceResult::Replace(true) }))
                .on_progress(move |op, _| {
                    if op.is_cleanup && !triggered_cb.swap(true, Ordering::SeqCst) {
                        let needs_sleep = actions_cb.iter().any(|(_, a, _)| *a == 3);
                        if needs_sleep {
                            std::thread::sleep(Duration::from_millis(12));
                        }
                        for (s, act, orig) in &actions_cb {
                            match *act {
                                0 => {}
                                1 | 2 => replace_file_with_new_inode_same_metadata(s),
                                3 => {
                                    let edited = orig.replace("ORIG!", "EDIT!");
                                    assert_eq!(edited.len(), orig.len());
                                    let mtime = fs::metadata(s).unwrap().modified().unwrap();
                                    let mut f = fs::OpenOptions::new().write(true).open(s).unwrap();
                                    f.write_all(edited.as_bytes()).unwrap();
                                    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                                }
                                4 => {
                                    let edited = orig.replace("ORIG!", "SWAP!");
                                    assert_eq!(edited.len(), orig.len());
                                    let mtime = fs::metadata(s).unwrap().modified().unwrap();
                                    let tmp = s.with_extension("swap");
                                    fs::write(&tmp, edited.as_bytes()).unwrap();
                                    let f = fs::OpenOptions::new().write(true).open(&tmp).unwrap();
                                    f.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                                    drop(f);
                                    fs::rename(&tmp, s).unwrap();
                                }
                                _ => unreachable!(),
                            }
                        }
                    }
                });
            ctx.recursive_copy_or_move(
                pairs.clone(),
                CopyMethod::Move { cross_device_copy: false },
            )
            .await
        });

        let expected_edits = actions.iter().any(|(_, a, _)| *a == 3 || *a == 4);
        if expected_edits {
            assert!(
                res.is_err() && res.as_ref().err().unwrap().is_incomplete(),
                "round {round}: edited vfat source must return Incomplete error, err={:?}",
                res.as_ref().err()
            );
        } else {
            assert!(
                res.is_ok(),
                "round {round}: clean vfat move (use_twin={use_twin}) must succeed, err={:?}",
                res.as_ref().err()
            );
        }
        for (s, act, orig) in &actions {
            match *act {
                0 | 1 | 2 => assert!(
                    !s.exists(),
                    "round {round}: untouched vfat file (act={act}) left behind at {}",
                    s.display()
                ),
                3 => assert_eq!(
                    fs::read(s).unwrap(),
                    orig.replace("ORIG!", "EDIT!").as_bytes(),
                    "round {round}: same-inode vfat edit LOST!"
                ),
                4 => assert_eq!(
                    fs::read(s).unwrap(),
                    orig.replace("ORIG!", "SWAP!").as_bytes(),
                    "round {round}: swapped-inode vfat edit LOST!"
                ),
                _ => unreachable!(),
            }
        }

        let _ = fs::remove_dir_all(&s_root);
        let _ = fs::remove_dir_all(&d_root);
    }
}

/// Regression test for Defect 3 (`restored_inodes` with `nlink > 1`):
/// two hard links to the same inode moved individually in one batch, both
/// subsequently replaced by twin files in the same batch, then cancelled.
/// Unwinding the second hard link updates the shared inode's `ctime`;
/// `restored_inodes` must not record `ctime` when `nlink > 1` so unwinding
/// the first hard link succeeds cleanly with zero leftovers (even across a
/// coarse clock tick on kernel 6.8 and multigrain ctime on kernel 7.3.9).
#[test]
fn cancel_after_replacing_two_moved_hard_links_restores_both_cleanly() {
    let root_dir = TempDir::new("hardlink-restore-cancel");
    let root = root_dir.path();
    let src_a = root.join("src_a");
    let src_b = root.join("src_b");
    let dst = root.join("dst");
    fs::create_dir_all(&src_a).unwrap();
    fs::create_dir_all(&src_b).unwrap();
    fs::create_dir_all(&dst).unwrap();

    let h1 = src_a.join("link1.txt");
    let h2 = src_a.join("link2.txt");
    fs::write(&h1, b"shared-hardlink-content").unwrap();
    fs::hard_link(&h1, &h2).unwrap();

    // Padding files between the moved hard links and the intra-batch replaces
    // ensure rollback spends enough time between restoring the backups and
    // moving `link2` back to cross even a 4 ms coarse ctime tick on kernel 6.8.
    let mut paths = vec![h1.clone(), h2.clone()];
    for i in 0..80usize {
        let p = src_a.join(format!("pad_{i:02}.txt"));
        fs::write(&p, format!("pad-{i}")).unwrap();
        paths.push(p);
    }

    let b1 = src_b.join("link1.txt");
    let b2 = src_b.join("link2.txt");
    let b_stop = src_b.join("stop.txt");
    fs::write(&b1, b"replacement-1").unwrap();
    fs::write(&b2, b"replacement-2").unwrap();
    fs::write(&b_stop, b"trigger-cancel").unwrap();
    fs::write(dst.join("stop.txt"), b"existing-stop").unwrap();
    paths.push(b1.clone());
    paths.push(b2.clone());
    paths.push(b_stop.clone());

    let (res, _) = run_operation(
        Operation::Move {
            paths,
            to: dst.clone(),
            cross_device_copy: false,
        },
        |_from, to, _count| {
            let name = to.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "stop.txt" {
                ReplaceResult::Cancel
            } else {
                ReplaceResult::Replace(false)
            }
        },
    );
    assert!(
        res.is_ok(),
        "cancelling after replacing two moved hard links must restore cleanly, got {:?}",
        res.as_ref().err()
    );
    assert_eq!(fs::read(&h1).unwrap(), b"shared-hardlink-content");
    assert_eq!(fs::read(&h2).unwrap(), b"shared-hardlink-content");
    assert_eq!(fs::metadata(&h1).unwrap().ino(), fs::metadata(&h2).unwrap().ino());
    assert_eq!(fs::read(&b1).unwrap(), b"replacement-1");
    assert_eq!(fs::read(&b2).unwrap(), b"replacement-2");
    assert!(!dst.join("link1.txt").exists(), "link1 must not remain in dst after cancel");
    assert!(!dst.join("link2.txt").exists(), "link2 must not remain in dst after cancel");
    assert!(leftover_temp_or_backup(&dst).is_empty());
}

/// Regression test for Item 6: if the destination folder becomes read-only
/// while a copy is in progress and the user cancels, failing to remove the
/// leftover `.cosmic-tmp-*` staging file must return a typed `Incomplete`
/// error naming that leftover file instead of silent cancellation.
#[test]
fn cancel_copy_in_locked_dest_reports_leftover_tmp_file_as_incomplete() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicBool;

    if running_as_root() {
        return;
    }

    let root_dir = TempDir::new("locked-tmp-cancel");
    let root = root_dir.path();
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    // 4 MiB file with 512 KiB chunks ensures mid-transfer cancellation runs
    // while `write_path` (`.cosmic-tmp-*`) is already created in `dst`.
    let src_file = src.join("big.bin");
    let dst_file = dst.join("big.bin");
    fs::write(&src_file, vec![0xABu8; 4 * 1024 * 1024]).unwrap();

    let ctrl = Controller::default();
    let ctrl_cb = ctrl.clone();
    let dst_cb = dst.clone();
    let triggered = Arc::new(AtomicBool::new(false));
    let triggered_cb = triggered.clone();

    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone())
            .chunk_sync_bytes_for_test(512 * 1024)
            .on_progress(move |_op, p| {
                if p.current_bytes >= 512 * 1024 && !triggered_cb.swap(true, Ordering::SeqCst) {
                    fs::set_permissions(&dst_cb, fs::Permissions::from_mode(0o555)).unwrap();
                    ctrl_cb.cancel();
                }
            });
        ctx.recursive_copy_or_move(vec![(src_file.clone(), dst_file.clone())], CopyMethod::Copy)
            .await
    });

    let leftovers = leftover_temp_or_backup(&dst);
    fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(triggered.load(Ordering::SeqCst), "cancellation hook must fire mid-copy");
    assert!(
        !leftovers.is_empty(),
        "expected leftover .cosmic-tmp-* in locked destination"
    );
    let err = res
        .err()
        .expect("cancelling with locked dest leaving .cosmic-tmp-* must return Err");
    assert!(
        err.is_incomplete(),
        "leftover .cosmic-tmp-* on cancel must return typed Incomplete error, got: {err}"
    );
    assert!(
        err.to_string().contains(".cosmic-tmp-"),
        "error message must name the leftover .cosmic-tmp-* path, got: {err}"
    );
    assert!(!dst_file.exists(), "final destination name must not exist");
}

/// Regression tests for Defects 2, 4, and 5 (`FICLONE` reflink):
/// - Defect 2: `try_reflink` enters `ControllerPhase::Syncing` while running
///   so slow dirty-page flushes during `FICLONE` use the 60 s slow-phase stall
///   threshold instead of triggering a false 6 s stall alarm at 0%;
/// - Defect 4: only `EIO`, `ENOMEM`, `ENOSPC`, and `EDQUOT` are fatal;
///   transient errors (`EINTR`, `EAGAIN`, `EBUSY`, `EROFS`, `ETIMEDOUT`,
///   `ESTALE`, etc.) fall back to regular streaming copy without blacklisting
///   the device pair;
/// - Defect 5: files below the minimum size (`reflink_min_bytes_for_test`;
///   `REFLINK_MIN_BYTES` is 1 byte, as measured) skip `FICLONE` completely.
#[cfg(target_os = "linux")]
#[test]
fn reflink_syncing_phase_errno_classification_and_small_file_cutoff() {
    use cosmic_files::operation::ControllerPhase;
    use cosmic_files::operation::recursive::{
        REFLINK_MIN_BYTES, ReflinkErrorClass, classify_reflink_errno,
    };
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    // Defect 4: errno classification table.
    // Linux errno numbers (x86_64/aarch64): EOPNOTSUPP=95, EXDEV=18, ENOTTY=25, ENOSYS=38
    for e in [95, 18, 25, 38] {
        assert_eq!(
            classify_reflink_errno(Some(e)),
            ReflinkErrorClass::UnsupportedFs,
            "errno {e} should classify as UnsupportedFs"
        );
    }
    // Fatal only: EIO=5, ENOMEM=12, ENOSPC=28, EDQUOT=122.
    for e in [5, 12, 28, 122] {
        assert_eq!(
            classify_reflink_errno(Some(e)),
            ReflinkErrorClass::Fatal,
            "errno {e} should classify as Fatal"
        );
    }
    // Transient / per-file errors must fall back to regular copy (never abort):
    // EINTR=4, EAGAIN=11, EBUSY=16, EROFS=30, ETIMEDOUT=110, ESTALE=116, EINVAL=22, EPERM=1, EACCES=13
    for e in [4, 11, 16, 30, 110, 116, 22, 1, 13] {
        assert_eq!(
            classify_reflink_errno(Some(e)),
            ReflinkErrorClass::Fallback,
            "transient/per-file errno {e} must fall back to streaming copy, not abort"
        );
    }
    assert_eq!(classify_reflink_errno(None), ReflinkErrorClass::Fallback);

    let root_dir = TempDir::new("reflink-phase-and-cutoff");
    let root = root_dir.path();
    let src = root.join("src");
    let dst = root.join("dst");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&dst).unwrap();

    // Defect 2: a file eligible for reflink enters `ControllerPhase::Syncing`
    // while `try_reflink` is in flight, then restores `Transfer` afterwards.
    let big_src = src.join("big.bin");
    let big_dst = dst.join("big.bin");
    let big_src2 = src.join("big2.bin");
    let big_dst2 = dst.join("big2.bin");
    const BIG: usize = 256 * 1024;
    assert!(REFLINK_MIN_BYTES <= BIG as u64);
    fs::write(&big_src, vec![0x5Au8; BIG]).unwrap();
    fs::write(&big_src2, vec![0x5Bu8; BIG]).unwrap();

    let ctrl = Controller::default();
    let ctrl_obs = ctrl.clone();
    let done = Arc::new(AtomicBool::new(false));
    let done_obs = done.clone();
    let saw_syncing = Arc::new(AtomicBool::new(false));
    let saw_syncing_obs = saw_syncing.clone();

    let obs = std::thread::spawn(move || {
        while !done_obs.load(Ordering::Relaxed) {
            if ctrl_obs.phase() == ControllerPhase::Syncing {
                saw_syncing_obs.store(true, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    });

    let saw_transfer_after_reflink = Arc::new(AtomicBool::new(false));
    let saw_transfer_cb = saw_transfer_after_reflink.clone();
    let ctrl_cb = ctrl.clone();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(ctrl.clone())
            .reflink_delay_for_test(Duration::from_millis(80))
            .on_progress(move |op, _p| {
                if op.from.file_name().and_then(|n| n.to_str()) == Some("big2.bin")
                    && ctrl_cb.phase() == ControllerPhase::Transfer
                {
                    saw_transfer_cb.store(true, Ordering::SeqCst);
                }
            });
        ctx.recursive_copy_or_move(
            vec![
                (big_src.clone(), big_dst.clone()),
                (big_src2.clone(), big_dst2.clone()),
            ],
            CopyMethod::Copy,
        )
        .await
    });
    done.store(true, Ordering::SeqCst);
    obs.join().unwrap();

    assert!(res.is_ok(), "copy must succeed: {:?}", res.as_ref().err());
    assert!(
        saw_syncing.load(Ordering::SeqCst),
        "try_reflink must set ControllerPhase::Syncing while in flight (Defect 2)"
    );
    assert!(
        saw_transfer_after_reflink.load(Ordering::SeqCst),
        "phase must return to Transfer after try_reflink finishes"
    );
    assert_eq!(fs::read(&big_dst).unwrap().len(), BIG);
    assert_eq!(fs::read(&big_dst2).unwrap().len(), BIG);

    // Defect 5: a file below the minimum skips try_reflink completely
    // (finishes in a few ms despite an 80 ms reflink delay), whereas setting
    // `reflink_min_bytes_for_test(0)` enters try_reflink and pays the 80 ms delay.
    let small_src = src.join("small.txt");
    let small_dst = dst.join("small.txt");
    fs::write(&small_src, vec![0x33u8; 4096]).unwrap();

    let t0 = Instant::now();
    let res_s = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .reflink_min_bytes_for_test(8 * 1024)
            .reflink_delay_for_test(Duration::from_millis(80));
        ctx.recursive_copy_or_move(
            vec![(small_src.clone(), small_dst.clone())],
            CopyMethod::Copy,
        )
        .await
    });
    let elapsed_s = t0.elapsed();
    assert!(res_s.is_ok(), "small file copy failed: {:?}", res_s.as_ref().err());
    assert!(
        elapsed_s < Duration::from_millis(60),
        "4 KiB file below an 8 KiB minimum must skip try_reflink (elapsed={elapsed_s:?})"
    );
    assert_eq!(fs::read(&small_dst).unwrap(), vec![0x33u8; 4096]);

    // Control: with threshold lowered to 0, the exact same 4 KiB file enters try_reflink.
    let small_dst2 = dst.join("small2.txt");
    let t1 = Instant::now();
    let res_s2 = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default())
            .reflink_min_bytes_for_test(0)
            .reflink_delay_for_test(Duration::from_millis(80));
        ctx.recursive_copy_or_move(
            vec![(small_src.clone(), small_dst2.clone())],
            CopyMethod::Copy,
        )
        .await
    });
    let elapsed_s2 = t1.elapsed();
    assert!(res_s2.is_ok(), "control copy failed: {:?}", res_s2.as_ref().err());
    assert!(
        elapsed_s2 >= Duration::from_millis(75),
        "control with min=0 must enter try_reflink (elapsed={elapsed_s2:?})"
    );
}

/// Manual benchmark harness (run on VM3 over real btrfs via `LUME_BTRFS_BENCH_DIR`)
/// comparing `CopyContext` copy times for small and medium file batches across
/// `REFLINK_MIN_BYTES` candidates (`u64::MAX` = baseline no-reflink, `0` = c3af713,
/// and `REFLINK_MIN_BYTES`).
#[cfg(target_os = "linux")]
#[test]
#[ignore]
fn bench_btrfs_copy_context_reflink_cutoff() {
    use std::time::Instant;

    let base_dir = PathBuf::from(
        std::env::var("LUME_BTRFS_BENCH_DIR").expect("set LUME_BTRFS_BENCH_DIR to a btrfs mount"),
    );
    let mode = std::env::var("LUME_BTRFS_BENCH_MODE").unwrap_or_else(|_| "default".into());
    let min_bytes: u64 = match mode.as_str() {
        "none" => u64::MAX,
        "all" => 0,
        "default" => cosmic_files::operation::recursive::REFLINK_MIN_BYTES,
        other => other.parse().expect("invalid LUME_BTRFS_BENCH_MODE"),
    };
    let src_dir = base_dir.join("src");
    let dst_dir = base_dir.join("dst");
    let _ = fs::remove_dir_all(&dst_dir);
    fs::create_dir_all(&dst_dir).unwrap();

    let mut pairs: Vec<(PathBuf, PathBuf)> = fs::read_dir(&src_dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_os_string();
            (p, dst_dir.join(name))
        })
        .collect();
    pairs.sort();

    let t0 = Instant::now();
    let res = run_compio(async {
        let mut ctx = CopyContext::new(Controller::default()).reflink_min_bytes_for_test(min_bytes);
        ctx.recursive_copy_or_move(pairs, CopyMethod::Copy).await
    });
    let elapsed = t0.elapsed();
    assert!(res.is_ok(), "bench copy failed: {:?}", res.as_ref().err());
    println!("BENCH mode={mode} min={min_bytes} secs={:.3}", elapsed.as_secs_f64());
}

/// Manual randomized harness for a REAL `vfat` source (run on the test VM with
/// `LUME_FAT_SRC` on a vfat mount and `LUME_FAT_DST` on another filesystem):
/// files are saved right before each move, so their mtime sits in FAT's 2 s
/// window, and then edited with the same size at cleanup time (in place, by
/// atomic replace, in place with the old mtime put back) or in the middle of
/// the copy. With `LUME_FAT_DROP=1` some rounds drop the inode cache before
/// cleanup so vfat renumbers inodes. Prints one `FATROUND` summary line; an
/// edit or an untouched file found nowhere is a loss.
#[cfg(target_os = "linux")]
#[test]
#[ignore]
fn fat_real_random_edit_rounds() {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::{Seek, Write};
    use std::rc::Rc;

    let src_root = PathBuf::from(std::env::var("LUME_FAT_SRC").expect("LUME_FAT_SRC"));
    let dst_root = PathBuf::from(std::env::var("LUME_FAT_DST").expect("LUME_FAT_DST"));
    let rounds: u64 = std::env::var("LUME_FAT_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
    let mut seed: u64 = std::env::var("LUME_FAT_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
    let drop_caches = std::env::var("LUME_FAT_DROP").is_ok_and(|v| v == "1");
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Act {
        None,
        InPlace,
        Replace,
        InPlaceOldMtime,
        MidCopy,
    }
    const SIZES: [usize; 4] = [4 * 1024, 64 * 1024, 1024 * 1024, 6 * 1024 * 1024];

    let mut losses: HashMap<(Act, bool), u64> = HashMap::new();
    let mut edits: HashMap<(Act, bool), u64> = HashMap::new();
    let (mut false_keeps, mut errs, mut mid_fired, mut files_total) = (0u64, 0u64, 0u64, 0u64);

    for round in 0..rounds {
        let src = src_root.join(format!("r{round}"));
        let dst = dst_root.join(format!("r{round}"));
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        let k = 1 + (next() % 5) as usize;
        // (path, original bytes, action, old file?)
        let mut plan = Vec::new();
        for i in 0..k {
            let size = SIZES[(next() % SIZES.len() as u64) as usize];
            let fill = (next() & 0xff) as u8;
            let bytes: Vec<u8> = (0..size).map(|j| fill.wrapping_add((j % 251) as u8)).collect();
            let p = src.join(format!("f{i}.bin"));
            fs::write(&p, &bytes).unwrap();
            let old = next() % 5 == 0;
            if old {
                let t = std::time::SystemTime::now() - std::time::Duration::from_secs(20);
                fs::File::options()
                    .write(true)
                    .open(&p)
                    .unwrap()
                    .set_times(fs::FileTimes::new().set_modified(t))
                    .unwrap();
            }
            let act = match next() % 6 {
                0 | 1 => Act::None,
                2 => Act::InPlace,
                3 => Act::Replace,
                4 => Act::InPlaceOldMtime,
                _ => Act::MidCopy,
            };
            plan.push((p, bytes, act, old));
        }
        files_total += plan.len() as u64;
        let edited: Rc<RefCell<HashMap<PathBuf, Vec<u8>>>> = Rc::default();
        let dropped = Rc::new(std::cell::Cell::new(!(drop_caches && next() % 3 == 0)));
        let plan_cb = plan.clone();
        let edited_cb = edited.clone();
        let mid_cb = Rc::new(std::cell::Cell::new(0u64));
        let mid_out = mid_cb.clone();
        let edit = move |path: &Path, orig: &[u8], act: Act, edited: &RefCell<HashMap<PathBuf, Vec<u8>>>| {
            let mut new = orig.to_vec();
            let off = new.len() / 3;
            for b in &mut new[off..off + 16] {
                *b = !*b;
            }
            let mtime = fs::metadata(path).unwrap().modified().unwrap();
            match act {
                Act::Replace => {
                    let tmp = path.with_extension("swp");
                    fs::write(&tmp, &new).unwrap();
                    fs::rename(&tmp, path).unwrap();
                }
                _ => {
                    let mut h = fs::OpenOptions::new().write(true).open(path).unwrap();
                    h.seek(std::io::SeekFrom::Start(off as u64)).unwrap();
                    h.write_all(&new[off..off + 16]).unwrap();
                    if act == Act::InPlaceOldMtime {
                        h.set_times(fs::FileTimes::new().set_modified(mtime)).unwrap();
                    }
                }
            }
            edited.borrow_mut().insert(path.to_path_buf(), new);
        };
        let pairs: Vec<(PathBuf, PathBuf)> = plan
            .iter()
            .map(|(p, ..)| (p.clone(), dst.join(p.file_name().unwrap())))
            .collect();
        let res = run_compio(async {
            let mut ctx = CopyContext::new(Controller::default()).on_progress(move |op, p| {
                let Some((path, orig, act, _)) = plan_cb.iter().find(|(f, ..)| *f == op.from) else {
                    return;
                };
                if edited_cb.borrow().contains_key(path) {
                    return;
                }
                if op.is_cleanup {
                    if !dropped.replace(true) {
                        let _ = std::process::Command::new("sudo")
                            .args(["-n", "sh", "-c", "echo 2 > /proc/sys/vm/drop_caches"])
                            .status();
                    }
                    if *act != Act::None && *act != Act::MidCopy {
                        edit(path, orig, *act, &edited_cb);
                    } else if *act == Act::MidCopy {
                        // Never fired mid-copy: edit in place at cleanup instead.
                        edit(path, orig, Act::InPlace, &edited_cb);
                    }
                } else if *act == Act::MidCopy
                    && p.current_bytes > 0
                    && p.total_bytes.is_some_and(|t| p.current_bytes < t)
                {
                    mid_cb.set(mid_cb.get() + 1);
                    edit(path, orig, Act::InPlace, &edited_cb);
                }
            });
            ctx.recursive_copy_or_move(pairs, CopyMethod::Move { cross_device_copy: false })
                .await
        });
        mid_fired += mid_out.get();
        if res.is_err() {
            errs += 1;
        }
        let edited = edited.borrow();
        for (p, orig, act, old) in &plan {
            let d = dst.join(p.file_name().unwrap());
            let want = edited.get(p).unwrap_or(orig);
            let on_src = fs::read(p).ok();
            let on_dst = fs::read(&d).ok();
            let found = on_src.as_deref() == Some(want.as_slice()) || on_dst.as_deref() == Some(want.as_slice());
            if edited.contains_key(p) {
                *edits.entry((*act, *old)).or_default() += 1;
            }
            if !found {
                *losses.entry((*act, *old)).or_default() += 1;
            } else if !edited.contains_key(p) && on_src.is_some() {
                false_keeps += 1;
            }
        }
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&dst);
    }
    let mut keys: Vec<_> = edits.keys().chain(losses.keys()).copied().collect();
    keys.sort_by_key(|k| format!("{k:?}"));
    keys.dedup();
    let detail: Vec<String> = keys
        .iter()
        .map(|k| {
            format!(
                "{:?}{}:{}/{}",
                k.0,
                if k.1 { "-old" } else { "" },
                losses.get(k).copied().unwrap_or(0),
                edits.get(k).copied().unwrap_or(0)
            )
        })
        .collect();
    let lost: u64 = losses.values().sum();
    println!(
        "FATROUND rounds={rounds} files={files_total} lost={lost} false_keeps={false_keeps} errs={errs} mid_copy_edits={mid_fired} lost/edited={}",
        detail.join(",")
    );
}
