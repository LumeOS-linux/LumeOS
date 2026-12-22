//! This test is a program of its own, with a mark in it that nothing uses. `cargo test --release` builds it stripped,
//! as what is delivered.

use std::path::{Path, PathBuf};

use lume_wm::part::can;

lume_wm::mark_part!(b"first second-thing");

#[test]
fn a_program_is_read_without_running_it() {
    for me in [std::env::current_exe().unwrap(), PathBuf::from("/proc/self/exe")] {
        assert!(can(&me, "first") && can(&me, "second-thing"), "{}", me.display());
        for not in ["second", "firs", "first second-thing", "", "third"] {
            assert!(!can(&me, not), "{not:?}");
        }
    }
}

#[test]
fn what_says_nothing_or_cannot_be_read_cannot_do_it() {
    let dir = std::env::temp_dir().join(format!("lume-part-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let me = std::fs::read(std::env::current_exe().unwrap()).unwrap();
    for (name, bytes) in [("text", b"#!/bin/sh\n".to_vec()), ("empty", vec![]), ("cut", me[..100].to_vec()), ("wrong", [b"\x7fELF\x02\x01".to_vec(), vec![0xff; 200]].concat())] {
        std::fs::write(dir.join(name), bytes).unwrap();
        assert!(!can(&dir.join(name), "first"), "{name}");
    }
    for other in [Path::new("/bin/sh"), &dir, &dir.join("none")] {
        assert!(!can(other, "first"), "{}", other.display());
    }
    // the file is gone, and the program that runs is still the one it was
    let copy = dir.join("copy");
    std::fs::write(&copy, &me).unwrap();
    std::fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let mut runs = std::process::Command::new(&copy).args(["--ignored", "--exact", "it_waits"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    std::fs::remove_file(&copy).unwrap();
    let running = PathBuf::from(format!("/proc/{}/exe", runs.id()));
    let said = can(&running, "first");
    let _ = (runs.kill(), runs.wait(), std::fs::remove_dir_all(&dir));
    assert!(said);
}

#[test]
#[ignore = "only for the test above, which ends it"]
fn it_waits() {
    std::thread::sleep(std::time::Duration::from_secs(20));
}
