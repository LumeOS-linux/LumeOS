// SPDX-License-Identifier: GPL-3.0-only
//! CPU cost of the text box's work on a big file, without a window: opening,
//! scrolling, going to the end, typing, resizing, finding. Each line is what
//! one frame (or one key) does on the UI thread, drawing left out.
//!
//!   edit_bench FILE

use std::path::PathBuf;
use std::time::Instant;

use cosmic::iced::advanced::graphics::text::font_system;
use cosmic_edit::Config;
use cosmic_edit::tab::{EditorTab, editor_text};
use cosmic_text::{Action, Cursor, Edit, Selection};

/// The pane of a maximized window on 4K at 1.6, logical.
const WIDTH: f32 = 2340.0;
const HEIGHT: f32 = 1190.0;
/// As tall, and a whole number of lines.
const WHOLE: f32 = 1200.0;

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn report(what: &str, mut times: Vec<f64>) {
    times.sort_by(f64::total_cmp);
    let at = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
    println!("{what:<44} n={:<4} median {:>9.3} p95 {:>9.3} max {:>9.3} ms", times.len(), at(0.5), at(0.95), at(1.0));
}

/// What `TextBox::layout` and `draw` do before any primitive.
fn frame(tab: &EditorTab) {
    let mut editor = tab.editor.lock().unwrap();
    let mut fonts = font_system().write().unwrap();
    editor.shape_as_needed(fonts.raw(), true);
    let rows: usize =
        editor.with_buffer(|b| b.lines.iter().filter_map(|l| l.layout_opt().map(|l| l.len())).sum());
    std::hint::black_box(rows);
    editor.shape_as_needed(fonts.raw(), true);
    editor.set_redraw(false);
}

fn act(tab: &EditorTab, action: Action) {
    let mut editor = tab.editor.lock().unwrap();
    let mut fonts = font_system().write().unwrap();
    editor.borrow_with(fonts.raw()).action(action);
}

fn open(config: &Config, path: &PathBuf) -> EditorTab {
    let mut tab = EditorTab::new(config);
    tab.open(path.clone());
    tab
}

fn size(tab: &EditorTab, height: f32) {
    tab.editor.lock().unwrap().with_buffer_mut(|b| b.set_size(Some(WIDTH), Some(height)));
}

/// How many lines are highlighted.
fn done(tab: &EditorTab) -> usize {
    tab.editor.lock().unwrap().with_buffer(|b| b.lines.iter().filter(|l| l.metadata().is_some()).count())
}

fn go(tab: &EditorTab, cursor: Cursor) {
    let mut editor = tab.editor.lock().unwrap();
    editor.set_selection(Selection::None);
    editor.set_cursor(cursor);
}

/// `n` times `step`, each followed by a frame.
fn each(tab: &EditorTab, what: &str, n: usize, mut step: impl FnMut(usize)) {
    let times = (0..n)
        .map(|i| {
            let t = Instant::now();
            step(i);
            frame(tab);
            ms(t)
        })
        .collect();
    report(what, times);
}

fn main() {
    let path = PathBuf::from(std::env::args().nth(1).expect("edit_bench FILE"));
    let t = Instant::now();
    cosmic_edit::init();
    report("init (syntaxes and themes)", vec![ms(t)]);
    let mut config = Config::default();
    config.word_wrap = true;
    config.tab_width = 8;
    config.font_size = 15;
    config.line_height_mul_100 = 160;

    // The fonts are loaded and warm before anything is timed.
    let warm = open(&config, &path);
    size(&warm, HEIGHT);
    frame(&warm);
    drop(warm);

    let t = Instant::now();
    let tab = open(&config, &path);
    report("open", vec![ms(t)]);
    let lines = tab.editor.lock().unwrap().with_buffer(|b| b.lines.len());
    println!("lines {lines}");
    // As the app: the first layout comes before the first size (in draw).
    each(&tab, "first layout, no size yet", 1, |_| {});
    println!("highlighted {}", done(&tab));
    each(&tab, "first frame with a size", 1, |_| size(&tab, HEIGHT));
    println!("highlighted {}", done(&tab));
    let whole = open(&config, &path);
    each(&whole, "first frame, a whole number of lines", 1, |_| size(&whole, WHOLE));
    println!("highlighted {}", done(&whole));
    drop(whole);
    each(&tab, "frame, nothing changed (top)", 200, |_| {});
    each(&tab, "wheel, 72 px a frame (top)", 300, |_| act(&tab, Action::Scroll { pixels: 72.0 }));
    each(&tab, "  back up over the same lines", 300, |_| act(&tab, Action::Scroll { pixels: -72.0 }));
    each(&tab, "type a letter (line 200)", 1, |_| go(&tab, Cursor::new(200, 0)));
    each(&tab, "  the next letters", 100, |_| act(&tab, Action::Insert('x')));

    // The scrollbar dragged to the end, then the same with a cursor there.
    let cold = open(&config, &path);
    size(&cold, HEIGHT);
    frame(&cold);
    println!("highlighted {}", done(&cold));
    each(&cold, "scrollbar to the end, first time", 1, |_| {
        cold.editor.lock().unwrap().with_buffer_mut(|b| {
            let mut scroll = b.scroll();
            scroll.line = lines - 60;
            b.set_scroll(scroll);
        });
    });
    let cold = open(&config, &path);
    size(&cold, HEIGHT);
    frame(&cold);
    println!("highlighted {}", done(&cold));
    each(&cold, "Ctrl+End, first time", 1, |_| go(&cold, Cursor::new(lines - 1, 0)));
    let t = Instant::now();
    let mut frames = Vec::new();
    // As the text box does, thread and all.
    while cold.editor.lock().unwrap().highlight_on_thread(2_500) {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let t = Instant::now();
        frame(&cold);
        frames.push(ms(t));
    }
    if !frames.is_empty() {
        report("  each frame until highlighted to there", frames);
        report("  all of them", vec![ms(t)]);
    }
    each(&cold, "frame, nothing changed (end)", 200, |_| {});
    each(&cold, "wheel, 72 px a frame (end, up)", 300, |_| act(&cold, Action::Scroll { pixels: -72.0 }));
    each(&cold, "Ctrl+Home, then Ctrl+End again", 2, |i| {
        go(&cold, Cursor::new(if i == 0 { 0 } else { lines - 1 }, 0));
    });

    let mid = lines / 2;
    each(&cold, "jump to the middle", 1, |_| go(&cold, Cursor::new(mid, 0)));
    each(&cold, "type a letter (middle)", 100, |_| act(&cold, Action::Insert('x')));
    each(&cold, "Enter (middle)", 50, |_| act(&cold, Action::Enter));
    each(&cold, "wheel, 72 px a frame (middle)", 300, |_| act(&cold, Action::Scroll { pixels: 72.0 }));
    each(&cold, "resize, wrapping (middle)", 60, |i| {
        cold.editor.lock().unwrap().with_buffer_mut(|b| b.set_size(Some(WIDTH - 8.0 * i as f32), Some(HEIGHT)));
    });
    // A big paste, then the frames after it.
    let clip = cold.editor.lock().unwrap().with_buffer(|b| {
        b.lines[1000..3000].iter().map(|l| l.text().to_string()).collect::<Vec<_>>().join("\n")
    });
    let lines_before = done(&cold);
    each(&cold, "paste 2000 lines (middle)", 1, |_| {
        cold.editor.lock().unwrap().insert_string(&clip, None);
    });
    each(&cold, "  frame after it, nothing changed", 60, |_| {});
    println!("highlighted {} then {}", lines_before, done(&cold));
    // A comment opened at the top while the cursor is at the end.
    let comment = |tab: &EditorTab, at: Cursor, text: &str| {
        let mut editor = tab.editor.lock().unwrap();
        editor.insert_at(at, text, None);
        editor.set_cursor(Cursor::new(lines - 1, 0));
    };
    each(&cold, "/* on line 1, cursor at the end", 1, |_| comment(&cold, Cursor::new(0, 0), "/*"));

    let regex = regex::Regex::new("(?i)self").unwrap();
    let mut matches = Vec::new();
    let times = (0..20)
        .map(|_| {
            let t = Instant::now();
            matches.clear();
            let mut total = 0usize;
            cold.editor.lock().unwrap().with_buffer(|b| {
                for (i, line) in b.lines.iter().enumerate() {
                    for m in regex.find_iter(line.text()) {
                        total += 1;
                        if matches.len() < 10_000 {
                            matches.push((Cursor::new(i, m.start()), Cursor::new(i, m.end())));
                        }
                    }
                }
            });
            std::hint::black_box(total);
            ms(t)
        })
        .collect();
    report("find: recount (each key)", times);
    let times = (0..100)
        .map(|_| {
            let t = Instant::now();
            let mut hits = 0usize;
            cold.editor.lock().unwrap().with_buffer(|b| {
                for run in b.layout_runs() {
                    for &(start, end) in &matches {
                        hits += usize::from(run.line_i >= start.line && run.line_i <= end.line);
                    }
                }
            });
            std::hint::black_box(hits);
            ms(t)
        })
        .collect();
    println!("matches kept {}", matches.len());
    report("find: painting's search, each frame", times);
    let times = (0..10)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(editor_text(&cold.editor.lock().unwrap(), cold.last_ending).len());
            ms(t)
        })
        .collect();
    report("draft: the whole text", times);

    // The per-line parse states after a line goes in above a comment.
    let states = std::env::temp_dir().join("edit_bench_states.rs");
    std::fs::write(&states, "fn a() {}\nfn b() {}\n/* one\ntwo\nthree */\nfn c() {}\nfn d() {}\n").unwrap();
    let tab = open(&config, &states);
    size(&tab, HEIGHT);
    frame(&tab);
    let color = |line: usize| {
        tab.editor.lock().unwrap().with_buffer(|b| b.lines[line].attrs_list().get_span(0).color_opt)
    };
    let before = color(5);
    go(&tab, Cursor::new(0, 0));
    act(&tab, Action::Enter);
    frame(&tab);
    go(&tab, Cursor::new(6, 0));
    act(&tab, Action::Insert(' '));
    act(&tab, Action::Backspace);
    frame(&tab);
    println!("line after a comment keeps its colour: {}", before == color(6));
    let _ = std::fs::remove_file(states);
}
