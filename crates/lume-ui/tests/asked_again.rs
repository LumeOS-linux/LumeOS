//! A program that does not follow lume-comp's events and is told of
//! settings.json as soon as it is written: lume-comp may read it a little
//! later, and what it said before then is not the last word. Alone in its
//! process, with the environment of it.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use cosmic::iced::futures::{StreamExt, executor::block_on};
use lume_ui::theme;

#[test]
fn lume_comp_is_asked_again_once_it_has_read_the_settings() {
    let dir = std::env::temp_dir().join(format!("lume-asked-again-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lumeos")).unwrap();
    // A lume-comp of these values, that blurs or not.
    let blurs = Arc::new(AtomicBool::new(false));
    let listener = UnixListener::bind(dir.join("comp.sock")).unwrap();
    let says = blurs.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = BufReader::new(&stream).read_line(&mut String::new());
            let _ = writeln!(
                stream,
                r#"{{"ok":true,"popup_default":0.55,"popup_glass":"{}","blurring":{},"tones":[]}}"#,
                lume_tokens::values::popup_glass::STAMP,
                says.load(Ordering::SeqCst)
            );
        }
    });
    // SAFETY: the only test of this process, and no other thread reads it yet.
    unsafe {
        std::env::set_var("XDG_CONFIG_HOME", &dir);
        std::env::set_var("LUME_COMP_SOCK", dir.join("comp.sock"));
    }
    let file = dir.join("lumeos/settings.json");
    std::fs::write(&file, r#"{"blur_enabled":true}"#).unwrap();

    let (tx, rx) = mpsc::channel();
    let watched = (dir.join("cosmic/com.system76.CosmicTheme.Mode/v1"), file.clone());
    std::thread::spawn(move || {
        let mut palettes = Box::pin(theme::stream_watching(watched.0, watched.1));
        while let Some(p) = block_on(palettes.next()) {
            if tx.send(p.popup_opacity).is_err() {
                return;
            }
        }
    });
    let next = |within: Duration| rx.recv_timeout(within);
    let long = Duration::from_secs(4);
    assert_eq!(next(long), Ok(None), "it blurs nothing: solid");
    // Long enough for the two folders to be watched.
    std::thread::sleep(Duration::from_millis(400));

    // Written, and lume-comp reads it only after the program has asked.
    for (turn, (now, want)) in [(true, Some(0.55)), (false, None), (true, Some(0.55))].into_iter().enumerate() {
        std::fs::write(&file, format!(r#"{{"blur_enabled":true,"turn":{turn}}}"#)).unwrap();
        assert!(next(Duration::from_millis(300)).is_err(), "turn {turn}: it still says what it did");
        blurs.store(now, Ordering::SeqCst);
        assert_eq!(next(long), Ok(want), "turn {turn}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
