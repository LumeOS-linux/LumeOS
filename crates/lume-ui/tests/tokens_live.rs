//! `[tokens]` of tuning.toml, saved with the programs open: the palette and
//! the texts follow, a mistake leaves everything as it was, and the screens
//! are told once. Alone in its process: the set in use is one for all.

use std::path::Path;
use std::time::{Duration, Instant};

use cosmic::iced::Color;
use cosmic::iced::futures::{FutureExt, Stream, StreamExt};
use lume_ui::palette::{ControlColors, Palette, PopupSurface};
use lume_ui::text::Style;
use lume_ui::theme::stream_watching;
use lume_ui::tokens;

/// The stream's next palette within `limit`.
fn next(s: &mut (impl Stream<Item = Palette> + Unpin), limit: Duration) -> Option<Palette> {
    let start = Instant::now();
    loop {
        if let Some(p) = s.next().now_or_never() {
            return p;
        }
        if start.elapsed() > limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// As an editor saves: another file, renamed over.
fn save(file: &Path, text: &str) {
    let other = file.with_extension("new");
    std::fs::write(&other, text).unwrap();
    std::fs::rename(other, file).unwrap();
}

const SOON: Duration = Duration::from_secs(5);
const QUIET: Duration = Duration::from_millis(400);

#[test]
fn a_saved_token_reaches_the_screens() {
    let dir = std::env::temp_dir().join(format!("lume-tokens-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lumeos")).unwrap();
    // Never the real files: the stream reads settings.json by this.
    // SAFETY: the only test of this process, before any thread of its own.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
    let tuning = dir.join("lumeos/tuning.toml");
    let mut s = Box::pin(stream_watching(dir.join("mode"), dir.join("lumeos/settings.json")));

    let first = next(&mut s, SOON).expect("the palette at start");
    let built = lume_tokens::set::FACTORY.clone();
    assert_eq!(*tokens::now(), built);
    let accent = Color::from_rgb8(0x00, 0x6E, 0xCE);
    let popup = PopupSurface::new(true, 0.9, true);
    // The watch is on a thread: wait for its folder and a breath more.
    std::thread::sleep(QUIET);

    // A colour.
    save(&tuning, "[tokens.palette.danger]\ndark = \"#112233\"\nlight = \"#112233\"\n");
    let p = next(&mut s, SOON).expect("told of a new colour");
    assert_eq!(p.danger, Color::from_rgb8(0x11, 0x22, 0x33));
    assert_ne!(p.tokens, first.tokens);
    // What is written on its button is `danger` too, in the set `hoje`.
    let written = if lume_tokens::values::VISUAL == "hoje" { p.danger } else { first.control.on_danger_solid };
    assert_eq!(p.control.on_danger_solid, written);
    let control = ControlColors { on_danger_solid: first.control.on_danger_solid, ..p.control };
    assert_eq!(Palette { danger: first.danger, control, tokens: first.tokens, ..p }, first, "nothing else changed");
    assert_eq!(PopupSurface::new(true, 0.9, true), popup);

    // The same values again, and another surface's numbers: silence.
    save(&tuning, "# saved again\n[tokens.palette.danger]\ndark = \"#112233\"\nlight = \"#112233\"\n[island]\nstretch = 2\n");
    assert_eq!(next(&mut s, QUIET), None);

    // Half written, or wrong: the last good ones stay.
    let held = tokens::now();
    for bad in [
        "[tokens.palette.danger\ndark",
        "[tokens.palette]\ndangr = { dark = \"#445566\" }\n",
        "[tokens.menu]\nrow_h = 30\n",
        // Each of these used to bring down whoever drew a text next.
        "[tokens.text.style.body]\nline = 0.0\n",
        "[tokens.text.style.body]\nline = 0.4\n",
        "[tokens.text.style.body]\nsize = -13.0\n",
        "[tokens.text.style.body]\nline = 1e300\n",
        "[tokens.text.style.body]\nline = nan\n",
    ] {
        save(&tuning, bad);
        assert_eq!(next(&mut s, QUIET), None, "{bad}");
        assert!(std::ptr::eq(held, tokens::now()), "{bad}");
    }

    // The least line there is, at the least text size of Settings, is drawn.
    save(&tuning, "[tokens.text.style.body]\nsize = 4.0\nline = 4.0\n");
    next(&mut s, SOON).expect("told of the least text");
    for scale in [0.5, 0.51, 1.0, 3.0] {
        lume_ui::text::set_scale(scale);
        assert!(Style::Body.line_height() >= 1.0, "at {scale}: {}", Style::Body.line_height());
        assert!(lume_ui::text::width("a", Style::Body.font(), Style::Body.size()) > 0.0);
    }
    lume_ui::text::set_scale(1.0);

    // A text's size, which no colour shows: the screens are told all the same.
    let before = built.text.style.body.size;
    save(&tuning, "[tokens.text.style.body]\nsize = 20.0\nline = 26.0\nweight = \"bold\"\nemphasized = \"bold\"\n");
    let p = next(&mut s, SOON).expect("told of a new text");
    assert_eq!((Style::Body.size(), Style::Body.line_height()), (20.0, 26.0));
    assert_eq!(p.danger, first.danger, "the colour is the one built in again");
    // A view that began before keeps the set it took.
    assert_ne!(held.palette.danger, tokens::now().palette.danger);
    assert_eq!(held.palette.danger.dark, held.palette.danger.light);

    // The file gone, by another name: everything as built.
    std::fs::rename(&tuning, tuning.with_extension("bak")).unwrap();
    let p = next(&mut s, SOON).expect("told that the file is gone");
    assert_eq!(*tokens::now(), built);
    assert_eq!(Style::Body.size(), before);
    assert_eq!(Palette { tokens: first.tokens, ..p }, first);
    assert_eq!(Palette::of(&built, true, accent, 0.9, true), Palette { tokens: 0, ..Palette::new_with_blur(true, accent, 0.9, true) });

    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `cargo test --release -p lume-ui --test tokens_live -- --ignored --nocapture`
#[test]
#[ignore = "a measure, in release"]
fn what_now_costs() {
    use std::hint::black_box;
    fn ns<T>(n: u32, mut f: impl FnMut() -> T) -> f64 {
        (0..7)
            .map(|_| {
                let start = Instant::now();
                for _ in 0..n {
                    black_box(f());
                }
                start.elapsed().as_nanos() as f64 / f64::from(n)
            })
            .fold(f64::MAX, f64::min)
    }
    let accent = Color::from_rgb8(0x00, 0x6E, 0xCE);
    println!("a constant:                 {:.2} ns", ns(20_000_000, || tokens::menu::ROW_H));
    println!("tokens::now().menu.row_h:   {:.2} ns", ns(20_000_000, || tokens::now().menu.row_h));
    println!("a text's size:              {:.2} ns", ns(20_000_000, || black_box(Style::Body).size()));
    println!("a palette (only on change): {:.0} ns", ns(200_000, || Palette::new_with_blur(true, black_box(accent), 0.9, true)));
    println!("[tokens] read:              {:.0} us", ns(200, || lume_tokens::live::tried("[tokens.menu]\nrow_h = 30.0\n").unwrap()) / 1000.0);
    println!("the set:                    {} bytes", std::mem::size_of::<tokens::Set>());
}
