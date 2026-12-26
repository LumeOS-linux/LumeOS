// SPDX-License-Identifier: GPL-3.0-or-later
//! Off-screen rendering and interaction harness for `lume-settings`.
//!
//! Runs the real `App::view_window` + `UserInterface` through iced's software
//! (`tiny-skia`) renderer so we can:
//! - count the exact raw and post-merge GPU layers (`iced_graphics::layer::Stack::merge`
//!   with `iced_wgpu`'s sublayer ordering) for any section;
//! - inspect every layer's bounds and primitive counts;
//! - send wheel/pointer events and verify how many `Message`s (window rebuilds)
//!   a scroll emits.

use std::path::PathBuf;
use std::sync::Once;
use std::time::{Duration, Instant};

use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::core::{clipboard, window::RedrawRequest};
use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};
use cosmic::iced::{Event, Point, Rectangle, Size, mouse, window};
use lume_settings_core::apps::DesktopEntry;
use lume_settings_core::keybinds;
use lume_settings_core::wallpapers::WallpaperStatus;

use super::*;

/// Tests that write the sandbox's `lume-connect/universal.json` take turns.
pub(crate) static UNIVERSAL_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The size of the letters is one for the whole process: who measures with it
/// holds it as it is, and who changes it is alone meanwhile.
static LETTERS: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// How this thread holds [`LETTERS`]: once, however many ask in it.
enum Held {
    AsItIs(#[allow(dead_code)] std::sync::RwLockReadGuard<'static, ()>),
    Alone(#[allow(dead_code)] std::sync::RwLockWriteGuard<'static, ()>),
}

thread_local! {
    static HELD: std::cell::RefCell<(usize, Option<Held>)> = const { std::cell::RefCell::new((0, None)) };
}

/// Until it is dropped, nobody changes the size of the letters. Of one thread.
pub(crate) struct Letters(std::marker::PhantomData<*const ()>);

pub(crate) fn letters() -> Letters {
    HELD.with_borrow_mut(|(times, held)| {
        *times += 1;
        held.get_or_insert_with(|| Held::AsItIs(LETTERS.read().unwrap_or_else(std::sync::PoisonError::into_inner)));
    });
    Letters(std::marker::PhantomData)
}

impl Drop for Letters {
    fn drop(&mut self) {
        HELD.with_borrow_mut(|(times, held)| {
            *times -= 1;
            if *times == 0 {
                *held = None;
            }
        });
    }
}

/// Alone with the size of the letters, which goes back to what it was: to be
/// asked for before anything that measures.
struct OwnLetters {
    was: f32,
    _held: Letters,
}

fn own_letters() -> OwnLetters {
    HELD.with_borrow_mut(|(times, held)| {
        assert_eq!(*times, 0, "asked for after something that measures");
        *times = 1;
        *held = Some(Held::Alone(LETTERS.write().unwrap_or_else(std::sync::PoisonError::into_inner)));
    });
    OwnLetters { was: lume_ui::text::scale(), _held: Letters(std::marker::PhantomData) }
}

impl Drop for OwnLetters {
    fn drop(&mut self) {
        lume_ui::text::set_scale(self.was);
    }
}

pub(crate) fn sandbox() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("lume-settings-test-{}", std::process::id()));
    ONCE.call_once(|| {
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: tests invoke sandbox() before reading env or spawning threads.
        unsafe {
            std::env::set_var("HOME", &dir);
            std::env::set_var("XDG_CONFIG_HOME", &dir);
            std::env::set_var("XDG_RUNTIME_DIR", &dir);
        }
    });
    dir
}

/// Mirror of `iced_wgpu::Layer` primitive counts used to compute exact
/// post-`Stack::merge()` GPU layers on `iced_wgpu`.
#[derive(Debug, Clone)]
struct SimLayer {
    bounds: Rectangle,
    quads: usize,
    primitives: usize,
    images: usize,
    text: usize,
}

impl SimLayer {
    fn is_empty(&self) -> bool {
        self.quads == 0 && self.primitives == 0 && self.images == 0 && self.text == 0
    }

    /// Exact `iced_wgpu::Layer::start` sublayer ranks (triangles are unused in settings).
    fn start(&self) -> usize {
        if self.quads > 0 {
            return 1;
        }
        if self.primitives > 0 {
            return 3;
        }
        if self.images > 0 {
            return 4;
        }
        if self.text > 0 {
            return 5;
        }
        usize::MAX
    }

    /// Exact `iced_wgpu::Layer::end` sublayer ranks.
    fn end(&self) -> usize {
        if self.text > 0 {
            return 5;
        }
        if self.images > 0 {
            return 4;
        }
        if self.primitives > 0 {
            return 3;
        }
        if self.quads > 0 {
            return 1;
        }
        0
    }

    fn merge_from(&mut self, other: &mut Self) {
        self.quads += other.quads;
        self.primitives += other.primitives;
        self.images += other.images;
        self.text += other.text;
        other.quads = 0;
        other.primitives = 0;
        other.images = 0;
        other.text = 0;
    }
}

/// Exact copy of `iced_graphics::layer::Stack::merge` (third_party/libcosmic/iced/graphics/src/layer.rs:150-205).
fn iced_merge(layers: &mut [SimLayer]) {
    let mut left = layers.len();
    while left > 1 {
        let mut current = left - 1;
        let mut target_bounds = layers[current].bounds;
        let mut target_start = layers[current].start();
        let mut target_index = current;

        while current > 0 {
            let candidate = &layers[current - 1];
            let start = candidate.start();
            let end = candidate.end();
            if end == 0 {
                current -= 1;
                continue;
            }
            if end > target_start || candidate.bounds != target_bounds {
                break;
            }
            target_bounds = candidate.bounds;
            target_start = start;
            target_index = current;
            current -= 1;
        }

        let (head, tail) = layers.split_at_mut(target_index + 1);
        let layer = &mut head[target_index];
        for middle in &mut tail[0..left - target_index - 1] {
            layer.merge_from(middle);
        }

        left = current;
    }
}

#[derive(Debug, Clone)]
struct LayerStats {
    raw_slots: usize,
    raw_non_empty: usize,
    merged_visible: usize,
    quad_layers: usize,
    image_layers: usize,
    text_layers: usize,
    layers: Vec<SimLayer>,
}

struct Bench {
    app: App,
    dark: bool,
    size: Size,
    scale: f32,
    renderer: cosmic::Renderer,
    cache: Cache,
    now: Instant,
    cursor: mouse::Cursor,
    _letters: Letters,
}

impl Bench {
    fn new(section: Section) -> Self {
        Self::with_look(section, true)
    }

    fn with_look(section: Section, dark: bool) -> Self {
        let letters = letters();
        let dir = sandbox();
        let mut store = Store::open(dir.join("settings.json"));
        store.allow_create();
        let look = Look::new(dark, Color::from_rgb8(0x25, 0x63, 0xEB));
        let mut core = Core::default();
        core.window.content_container = false;
        core.window.show_headerbar = false;

        let mut app = App {
            core,
            win: Some(window::Id::unique()),
            select_popup: None,
            select_flush: 0,
            shortcut_recording: None,
            ctx: Ctx { store, look, goto: None, page_scroll: pages::PageScroll::default() },
            pages: Pages::default(),
            section,
            back: section.parent().into_iter().collect(),
            forward: Vec::new(),
            query: String::new(),
            demo_scroll: None,
            account: ("Gabriel".into(), "G".into()),
            lights: lume_ui::lights::State::default(),
            maximized: false,
            title: private_title::Title::default(),
        };
        let _ = app.pages.show(section, &app.ctx);

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
        Self {
            app,
            dark,
            size: WINDOW_SIZE,
            scale: 1.5,
            renderer,
            cache: Cache::default(),
            now: Instant::now(),
            cursor: mouse::Cursor::Unavailable,
            _letters: letters,
        }
    }

    fn theme(&self) -> cosmic::Theme {
        if self.dark { cosmic::theme::system_dark() } else { cosmic::theme::system_light() }
    }

    fn draw(&mut self) -> LayerStats {
        let id = self.app.win.expect("window id");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let ink = self.app.ctx.look.fg;
        let style = Style { icon_color: ink, text_color: ink, scale_factor: self.scale as f64 };
        let theme = self.theme();
        ui.draw(&mut self.renderer, &theme, &style, self.cursor);
        self.cache = ui.into_cache();

        let cosmic::Renderer::Secondary(ts) = &mut self.renderer else {
            panic!("expected tiny-skia secondary renderer");
        };
        let raw = ts.layers();
        let raw_slots = raw.len();
        let mut sim: Vec<SimLayer> = raw
            .iter()
            .map(|l| SimLayer {
                bounds: l.bounds,
                quads: l.quads.len(),
                primitives: l.primitives.len(),
                images: l.images.len(),
                text: l.text.len(),
            })
            .collect();
        let raw_non_empty = sim.iter().filter(|l| !l.is_empty()).count();
        iced_merge(&mut sim);

        let physical = Rectangle::new(
            Point::ORIGIN,
            Size::new(self.size.width * self.scale, self.size.height * self.scale),
        );
        let visible: Vec<SimLayer> = sim
            .into_iter()
            .filter(|l| {
                !l.is_empty()
                    && physical
                        .intersection(&(l.bounds * self.scale))
                        .and_then(Rectangle::snap)
                        .is_some()
            })
            .collect();

        let quad_layers = visible.iter().filter(|l| l.quads > 0).count();
        let image_layers = visible.iter().filter(|l| l.images > 0).count();
        let text_layers = visible.iter().filter(|l| l.text > 0).count();

        LayerStats {
            raw_slots,
            raw_non_empty,
            merged_visible: visible.len(),
            quad_layers,
            image_layers,
            text_layers,
            layers: visible,
        }
    }

    fn screenshot(&mut self) -> Vec<u8> {
        self.scale = 1.0;
        let _ = self.draw();
        self.renderer.screenshot(
            Size::new(self.size.width as u32, self.size.height as u32),
            1.0,
            Color::TRANSPARENT,
        )
    }

    /// One of [`SHEETS`], open.
    fn stage(&mut self, section: Section, which: &str) {
        self.app.pages.stage(section, which);
        if which == "cor" {
            let open = match section {
                Section::Appearance => PageMsg::Appearance(pages::appearance::Msg::OpenPicker),
                _ => PageMsg::Decorations(pages::decorations::Msg::BorderPick(0)),
            };
            let _ = self.app.update(Message::Page(open));
        }
    }

    fn focus_next(&mut self) {
        use cosmic::iced::core::widget::operation::focusable::focus_next;
        self.operate(focus_next::<()>());
    }

    /// Runs `op` on the window as it is, to its end.
    fn operate<T: 'static>(&mut self, op: impl cosmic::iced::core::widget::Operation<T> + 'static) -> Option<T> {
        use cosmic::iced::core::widget::operation::{Operation, Outcome};
        let id = self.app.win.expect("window id");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let mut op: Box<dyn Operation<T>> = Box::new(op);
        let out = loop {
            // The user interface is asked with no answer in it: this one is
            // read at the end.
            ui.operate(&self.renderer, &mut cosmic::iced::core::widget::operation::black_box(op.as_mut()));
            match op.finish() {
                Outcome::Chain(next) => op = next,
                Outcome::None => break None,
                Outcome::Some(said) => break Some(said),
            }
        };
        self.cache = ui.into_cache();
        out
    }

    fn send(&mut self, event: Event) -> (Vec<Message>, RedrawRequest) {
        let mut messages = Vec::new();
        let id = self.app.win.expect("window id");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let (state, _) = ui.update(&[event], self.cursor, &mut self.renderer, &mut clipboard::Null, &mut messages);
        self.cache = ui.into_cache();
        for msg in &messages {
            let _ = self.app.update(msg.clone());
        }
        let redraw = match state {
            State::Updated { redraw_request, .. } => redraw_request,
            State::Outdated => RedrawRequest::NextFrame,
        };
        (messages, redraw)
    }

    /// A step of the wheel, `y` lines, at the time the frames have: with the
    /// real one, a slow machine starts the glide after the frames drawn.
    fn wheel(&mut self, y: f32) -> Vec<Message> {
        cosmic::iced::widget::scroll_motion::set_test_clock(Some(self.now));
        let (messages, _) = self.send(Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y } }));
        cosmic::iced::widget::scroll_motion::set_test_clock(None);
        messages
    }

    fn frame(&mut self, ms: u64) -> (Vec<Message>, bool) {
        self.now += Duration::from_millis(ms);
        let (msgs, redraw) = self.send(Event::Window(window::Event::RedrawRequested(self.now)));
        self.draw();
        (msgs, redraw != RedrawRequest::Wait)
    }
}

fn sample_apps(n: usize) -> Vec<DesktopEntry> {
    (0..n)
        .map(|i| DesktopEntry {
            id: format!("org.example.app{i}"),
            name: format!("Application {i:02}"),
            generic_name: "Utility".into(),
            icon: "application-x-executable".into(),
            exec: format!("app-{i}"),
            comment: format!("Sample application number {i}"),
            categories: vec!["Utility".into()],
            mime_types: vec!["text/plain".into()],
            ..Default::default()
        })
        .collect()
}

fn populate_wallpapers(bench: &mut Bench, n: usize) {
    let paths: Vec<PathBuf> = (0..n).map(|i| PathBuf::from(format!("/tmp/wall-{i:02}.png"))).collect();
    let status = WallpaperStatus {
        current: paths[0].to_string_lossy().into_owned(),
        ..Default::default()
    };
    let _ = bench.app.update(Message::Page(PageMsg::Wallpapers(pages::wallpapers::Msg::Init {
        status,
        waypaper_folder: Some("/tmp".into()),
        clock: ("12:34".into(), "Saturday, December 19".into()),
        face: None,
    })));
    // Feed paths at generation 1 (default page starts at 0 and Init bumps? Let's send for gen 0 & 1 & 2).
    let rgba = vec![80u8; 32 * 18 * 4];
    for g in 0..=3 {
        let _ = bench.app.update(Message::Page(PageMsg::Wallpapers(
            pages::wallpapers::Msg::WallpapersListed(g, paths.clone()),
        )));
        for p in &paths {
            let handle = widget::image::Handle::from_rgba(32, 18, rgba.clone());
            let _ = bench.app.update(Message::Page(PageMsg::Wallpapers(
                pages::wallpapers::Msg::ThumbLoaded(g, p.clone(), Some(handle)),
            )));
        }
    }
}

#[test]
fn report_layers_and_sidebar_scroll() {
    // 1. Shortcuts with real lume_comp_defaults (~64 shortcuts)
    let mut shortcuts = Bench::new(Section::Shortcuts);
    let defaults = keybinds::lume_comp_defaults();
    let total_binds: usize = defaults.iter().map(|g| g.binds.len()).sum();
    let _ = shortcuts.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(defaults))));
    let sc = shortcuts.draw();
    eprintln!(
        "SECTION Shortcuts ({total_binds} binds): raw_slots={} raw_non_empty={} merged_visible={} (quad={} img={} text={})",
        sc.raw_slots, sc.raw_non_empty, sc.merged_visible, sc.quad_layers, sc.image_layers, sc.text_layers
    );
    for (i, l) in sc.layers.iter().enumerate() {
        eprintln!(
            "  sc[{i:02}] bounds=({:.1},{:.1} {:.1}x{:.1}) q={} p={} img={} txt={}",
            l.bounds.x, l.bounds.y, l.bounds.width, l.bounds.height, l.quads, l.primitives, l.images, l.text
        );
    }

    // 2. Applications with 60 entries
    let mut apps = Bench::new(Section::Applications);
    let _ = apps.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(sample_apps(60)))));
    let ap = apps.draw();
    eprintln!(
        "SECTION Applications (60 apps): raw_slots={} raw_non_empty={} merged_visible={} (quad={} img={} text={})",
        ap.raw_slots, ap.raw_non_empty, ap.merged_visible, ap.quad_layers, ap.image_layers, ap.text_layers
    );
    for (i, l) in ap.layers.iter().enumerate() {
        eprintln!(
            "  ap[{i:02}] bounds=({:.1},{:.1} {:.1}x{:.1}) q={} p={} img={} txt={}",
            l.bounds.x, l.bounds.y, l.bounds.width, l.bounds.height, l.quads, l.primitives, l.images, l.text
        );
    }

    // 3. Appearance
    let mut appearance = Bench::new(Section::Appearance);
    let ar = appearance.draw();
    eprintln!(
        "SECTION Appearance: raw_slots={} raw_non_empty={} merged_visible={} (quad={} img={} text={})",
        ar.raw_slots, ar.raw_non_empty, ar.merged_visible, ar.quad_layers, ar.image_layers, ar.text_layers
    );
    for (i, l) in ar.layers.iter().enumerate() {
        eprintln!(
            "  ar[{i:02}] bounds=({:.1},{:.1} {:.1}x{:.1}) q={} p={} img={} txt={}",
            l.bounds.x, l.bounds.y, l.bounds.width, l.bounds.height, l.quads, l.primitives, l.images, l.text
        );
    }

    // 4. Wallpapers (16 thumbnails)
    let mut wallpapers = Bench::new(Section::Wallpapers);
    populate_wallpapers(&mut wallpapers, 16);
    let wp = wallpapers.draw();
    eprintln!(
        "SECTION Wallpapers (16 tiles): raw_slots={} raw_non_empty={} merged_visible={} (quad={} img={} text={})",
        wp.raw_slots, wp.raw_non_empty, wp.merged_visible, wp.quad_layers, wp.image_layers, wp.text_layers
    );
    for (i, l) in wp.layers.iter().enumerate() {
        eprintln!(
            "  wp[{i:02}] bounds=({:.1},{:.1} {:.1}x{:.1}) q={} p={} img={} txt={}",
            l.bounds.x, l.bounds.y, l.bounds.width, l.bounds.height, l.quads, l.primitives, l.images, l.text
        );
    }

    // 5. Other sections quick summary
    for section in [
        Section::Audio,
        Section::Displays,
        Section::Power,
        Section::Motion,
        Section::Switcher,
        Section::Island,
        Section::Wifi,
        Section::Bluetooth,
        Section::Devices,
        Section::Keyboard,
        Section::Mouse,
    ] {
        let mut b = Bench::new(section);
        let st = b.draw();
        eprintln!(
            "SECTION {:?}: raw_slots={} raw_non_empty={} merged_visible={} (quad={} img={} text={})",
            section, st.raw_slots, st.raw_non_empty, st.merged_visible, st.quad_layers, st.image_layers, st.text_layers
        );
    }

    // 6. Sidebar scroll test: count emitted messages across 5 wheel ticks + 20 animation frames
    let mut sb = Bench::new(Section::Applications);
    let _ = sb.draw();
    sb.cursor = mouse::Cursor::Available(Point::new(120.0, 420.0));
    let mut total_msgs = 0usize;
    for _ in 0..5 {
        total_msgs += sb.wheel(-1.0).len();
        for _ in 0..4 {
            let (fm, _) = sb.frame(16);
            total_msgs += fm.len();
        }
    }
    eprintln!("SIDEBAR_SCROLL messages emitted over 5 wheel ticks + 20 frames: {total_msgs}");
}

#[test]
fn sidebar_scroll_emits_no_messages_and_draws_edge_fade() {
    use cosmic::iced::{Background, Gradient};

    let mut sb = Bench::new(Section::Applications);
    let _ = sb.draw();

    // Helper: inspect the gradient quads drawn on the sidebar strip (x == 0, w == SIDEBAR_W, h == 20).
    let sidebar_fade_quads = |renderer: &mut cosmic::Renderer| -> Vec<(f32, f32, f32)> {
        let cosmic::Renderer::Secondary(ts) = renderer else {
            panic!("expected tiny-skia");
        };
        let mut out = Vec::new();
        for layer in ts.layers() {
            for (quad, bg) in &layer.quads {
                if quad.bounds.x == 0.0
                    && (quad.bounds.width - SIDEBAR_W).abs() < 0.5
                    && (quad.bounds.height - 20.0).abs() < 0.5
                {
                    if let Background::Gradient(Gradient::Linear(g)) = bg {
                        let a0 = g.stops[0].map_or(0.0, |s| s.color.a);
                        let a1 = g.stops[1].map_or(0.0, |s| s.color.a);
                        out.push((quad.bounds.y, a0, a1));
                    }
                }
            }
        }
        out
    };

    // At rest (top of overflowing sidebar): only the bottom edge fade is drawn (clear -> solid).
    let top_quads = sidebar_fade_quads(&mut sb.renderer);
    assert_eq!(top_quads.len(), 1, "expected only bottom fade at offset 0, got {top_quads:?}");
    assert!(top_quads[0].0 > 650.0, "expected bottom fade near bottom of 720px window, got y={}", top_quads[0].0);
    assert_eq!(top_quads[0].1, 0.0);
    assert!((top_quads[0].2 - 1.0).abs() < 0.01);

    // A machine this slow, the whole time of the frames below, changes nothing.
    std::thread::sleep(Duration::from_millis(250));

    // Wheel down over the sidebar: zero Messages emitted, both top and bottom fades appear mid-scroll.
    sb.cursor = mouse::Cursor::Available(Point::new(120.0, 420.0));
    let mut total_msgs = 0usize;
    for _ in 0..3 {
        total_msgs += sb.wheel(-0.5).len();
        for _ in 0..4 {
            let (fm, _) = sb.frame(16);
            total_msgs += fm.len();
        }
    }
    assert_eq!(total_msgs, 0, "sidebar wheel scroll must not rebuild the window");
    let mid_quads = sidebar_fade_quads(&mut sb.renderer);
    assert_eq!(mid_quads.len(), 2, "expected both top and bottom fades mid-scroll, got {mid_quads:?}");
    assert!(mid_quads[0].1 > 0.0 && mid_quads[0].2 == 0.0, "top fade should be solid -> clear");
    assert!(mid_quads[1].1 == 0.0 && mid_quads[1].2 > 0.0, "bottom fade should be clear -> solid");

    // Scroll all the way to the bottom: still zero messages, only top fade remains.
    for _ in 0..12 {
        total_msgs += sb.wheel(-3.0).len();
        for _ in 0..4 {
            let (fm, _) = sb.frame(16);
            total_msgs += fm.len();
        }
    }
    // Let FastWheel's exponential glide settle past its real-clock `anim.start`.
    sb.now = Instant::now() + Duration::from_secs(2);
    let (fm, _) = sb.frame(16);
    total_msgs += fm.len();
    assert_eq!(total_msgs, 0, "scrolling to bottom must emit zero messages");
    let bot_quads = sidebar_fade_quads(&mut sb.renderer);
    assert_eq!(bot_quads.len(), 1, "expected only top fade at bottom, got {bot_quads:?}");
    assert!(bot_quads[0].0 < 200.0, "expected top fade at top of sidebar list, got y={}", bot_quads[0].0);
    assert!((bot_quads[0].1 - 1.0).abs() < 0.01);
    assert_eq!(bot_quads[0].2, 0.0);

    // Narrow search so everything fits: zero edge fade quads drawn.
    let _ = sb.app.update(Message::Query("about".into()));
    let _ = sb.draw();
    let fit_quads = sidebar_fade_quads(&mut sb.renderer);
    assert!(fit_quads.is_empty(), "expected no fade quads when list fits, got {fit_quads:?}");
}

#[test]
fn pages_stay_within_layer_budget_and_constant_with_list_size() {
    // Shortcuts with all 63 default binds: must not create per-row layers.
    let mut shortcuts = Bench::new(Section::Shortcuts);
    let defaults = keybinds::lume_comp_defaults();
    let _ = shortcuts.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(defaults))));
    let sc = shortcuts.draw();
    assert_eq!(sc.raw_slots, sc.merged_visible, "no unmerged/wasted layers on Shortcuts");
    assert!(sc.merged_visible <= 7, "Shortcuts exceeded layer budget: {}", sc.merged_visible);

    // Taller window showing ~25 rows at once must not grow layer count with visible rows.
    shortcuts.size = Size::new(1100.0, 1400.0);
    let sc_tall = shortcuts.draw();
    assert!(
        sc_tall.merged_visible <= sc.merged_visible,
        "Shortcuts layer count must not grow with visible row count: {} > {}",
        sc_tall.merged_visible,
        sc.merged_visible
    );

    // Applications with 60 rows.
    let mut apps = Bench::new(Section::Applications);
    let _ = apps.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(sample_apps(60)))));
    let ap = apps.draw();
    assert!(ap.merged_visible <= 7, "Applications exceeded layer budget: {}", ap.merged_visible);

    // Wallpapers with 16 tiles: unselected tiles must not create layers, and
    // hovering a tile must emit zero Messages.
    let mut wp = Bench::new(Section::Wallpapers);
    populate_wallpapers(&mut wp, 16);
    let wp_idle = wp.draw();
    assert!(wp_idle.merged_visible <= 9, "Wallpapers exceeded layer budget: {}", wp_idle.merged_visible);
    // Move pointer over tile 1 (next to active tile 0) and verify 0 messages emitted.
    wp.cursor = mouse::Cursor::Available(Point::new(620.0, 550.0));
    let (hover_msgs, _) = wp.send(Event::Mouse(mouse::Event::CursorMoved { position: Point::new(620.0, 550.0) }));
    assert!(hover_msgs.is_empty(), "hovering a wallpaper tile must not rebuild the window");

    // Representative control-heavy pages.
    for (section, max_layers) in [
        (Section::Appearance, 7),
        (Section::Audio, 6),
        (Section::Displays, 6),
        (Section::Power, 6),
        (Section::Motion, 7),
        // The switcher's card is a shell card: its opaque frame is drawn over
        // what it holds, in a layer of its own (`lume_ui::frame`).
        (Section::Switcher, 8),
        (Section::Island, 7),
        (Section::Wifi, 6),
        (Section::Bluetooth, 6),
        (Section::Devices, 7),
    ] {
        let mut b = Bench::new(section);
        // As it is seen: the switcher's card come in.
        populate_for_pixel_check(&mut b, section);
        let st = b.draw();
        assert!(
            st.merged_visible <= max_layers,
            "{section:?} exceeded layer budget: {} > {max_layers}",
            st.merged_visible
        );
    }
}

fn draw_element_layers(element: Element<'_, ()>, size: Size) -> Vec<SimLayer> {
    let _letters = letters();
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let mut ui = UserInterface::build(element, size, Cache::default(), &mut renderer);
    let style = Style { icon_color: Color::WHITE, text_color: Color::WHITE, scale_factor: 1.0 };
    ui.draw(&mut renderer, &cosmic::theme::system_dark(), &style, mouse::Cursor::Unavailable);
    let cosmic::Renderer::Secondary(ts) = &mut renderer else {
        panic!("expected tiny-skia");
    };
    ts.layers()
        .iter()
        .map(|l| SimLayer {
            bounds: l.bounds,
            quads: l.quads.len(),
            primitives: l.primitives.len(),
            images: l.images.len(),
            text: l.text.len(),
        })
        .collect()
}

#[test]
fn libcosmic_button_layers_for_borderless_bordered_and_full_image() {
    let size = Size::new(200.0, 120.0);
    let mk_class = |border_w: f32, border_col: Color| {
        let make = move || {
            let mut s = widget::button::Style::new();
            s.background = Some(Background::Color(Color::from_rgb(0.2, 0.2, 0.25)));
            s.border_radius = 8.0.into();
            s.border_width = border_w;
            s.border_color = border_col;
            s
        };
        cosmic::style::Button::Custom {
            active: Box::new(move |_, _| make()),
            disabled: Box::new(move |_| make()),
            hovered: Box::new(move |_, _| make()),
            pressed: Box::new(move |_, _| make()),
        }
    };

    // 1. Borderless button: 1 root layer (0 extra), 1 background quad.
    let borderless: Element<'_, ()> = widget::button::custom(widget::text("Action"))
        .padding([6, 12])
        .class(mk_class(0.0, Color::WHITE))
        .on_press(())
        .into();
    let l1 = draw_element_layers(borderless, size);
    assert_eq!(l1.len(), 1, "borderless button must not open a layer: {l1:?}");
    assert_eq!(l1[0].quads, 1);

    // 2. Transparent border: 1 root layer (0 extra), 1 background quad.
    let clear_border: Element<'_, ()> = widget::button::custom(widget::text("Action"))
        .padding([6, 12])
        .class(mk_class(2.0, Color::TRANSPARENT))
        .on_press(())
        .into();
    let l2 = draw_element_layers(clear_border, size);
    assert_eq!(l2.len(), 1, "transparent-border button must not open a layer: {l2:?}");
    assert_eq!(l2[0].quads, 1);

    // 3. Bordered button with padded content clearing the border: 1 root layer (0 extra), 2 quads (bg + border).
    let bordered_padded: Element<'_, ()> = widget::button::custom(
        widget::container(widget::text("Super + Q")).height(26.0).center_y(26.0).padding([0, 10]),
    )
    .padding(0)
    .class(mk_class(1.0, Color::from_rgba(1.0, 1.0, 1.0, 0.2)))
    .on_press(())
    .into();
    let l3 = draw_element_layers(bordered_padded, size);
    assert_eq!(l3.len(), 1, "padded bordered button must draw border in same layer: {l3:?}");
    assert_eq!(l3[0].quads, 2, "expected background quad + same-layer border quad");

    // 4. Bordered button with full-bleed image touching the border: keeps 2nd layer above image.
    let rgba = vec![120u8; 64 * 48 * 4];
    let handle = widget::image::Handle::from_rgba(64, 48, rgba);
    let full_img_custom: Element<'_, ()> = widget::button::custom(
        widget::image(handle.clone()).width(64).height(48),
    )
    .padding(0)
    .class(mk_class(2.0, Color::WHITE))
    .on_press(())
    .into();
    let l4 = draw_element_layers(full_img_custom, size);
    assert_eq!(l4.len(), 2, "full-bleed image button must keep border layer on top: {l4:?}");
    assert_eq!(l4[0].images, 1);
    assert_eq!(l4[1].quads, 1);

    // 5. Variant::Image (`custom_image_button`) with visible border: keeps border layer on top.
    let img_variant: Element<'_, ()> = widget::button::custom_image_button(
        widget::image(handle).width(64).height(48),
        None,
    )
    .padding(4)
    .class(mk_class(2.0, Color::WHITE))
    .on_press(())
    .into();
    let l5 = draw_element_layers(img_variant, size);
    assert_eq!(l5.len(), 2, "Variant::Image button with border must keep border layer: {l5:?}");
    assert_eq!(l5[1].quads, 1);
}

#[test]
fn tab_and_enter_activates_button_in_settings() {
    let mut b = Bench::new(Section::Shortcuts);
    let defaults = keybinds::lume_comp_defaults();
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(defaults))));
    let _ = b.draw();
    assert!(!b.app.pages.has_modal(Section::Shortcuts));

    // Focusable order on Shortcuts:
    //   1. sidebar search input
    //   2. shortcuts page search input
    //   3. `+ New Shortcut` toolbar button
    //   4. `Edit Lua` toolbar button
    //   5..10. category pills (`All`, `Windows`, ...)
    // Tab 3 times to land directly on `+ New Shortcut` (without hitting Enter
    // on the sidebar search field, which triggers `Message::SearchSubmit`).
    for _ in 0..3 {
        b.focus_next();
    }
    let enter = || {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    };
    let (msgs, _) = b.send(enter());
    assert!(
        msgs.iter().any(|m| matches!(m, Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::OpenNewModal)))),
        "Tab x3 + Enter must activate `+ New Shortcut`, got {msgs:?}"
    );
    assert!(b.app.pages.has_modal(Section::Shortcuts), "`+ New Shortcut` modal should be open");

    // Close modal and also verify Tab + Enter activates a bordered `category_pill` (`Windows`).
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::CloseNewModal)));
    // Until it has faded away the sheet keeps the keyboard.
    std::thread::sleep(Duration::from_millis(200));
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::ModalTick)));
    assert!(!b.app.pages.has_modal(Section::Shortcuts));
    let _ = b.draw();
    // From `+ New Shortcut` (3): Edit Lua (4), All (5), Windows (6).
    b.focus_next();
    b.focus_next();
    b.focus_next();
    let (msgs2, _) = b.send(enter());
    assert!(
        msgs2.iter().any(|m| matches!(
            m,
            Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::SelectCategory(
                pages::shortcuts::Category::Windows
            )))
        )),
        "Tab + Enter must activate bordered `Windows` category pill, got {msgs2:?}"
    );
}

fn populate_for_pixel_check(bench: &mut Bench, section: Section) {
    match section {
        Section::Shortcuts => {
            let _ = bench.app.update(Message::Page(PageMsg::Shortcuts(
                pages::shortcuts::Msg::Read(keybinds::lume_comp_defaults()),
            )));
        }
        Section::Applications => {
            let _ = bench.app.update(Message::Page(PageMsg::Applications(
                pages::applications::Msg::Read(sample_apps(60)),
            )));
        }
        Section::Wallpapers => {
            populate_wallpapers(bench, 16);
        }
        Section::Switcher => {
            // The card's entrance plays inside its widget, a frame per
            // refresh: let it reach its end.
            let _ = bench.draw();
            for _ in 0..120 {
                if !bench.frame(16).1 {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn hash_rgba_128(pixels: &[u8], w: usize, skip_sb_bottom_fade: bool) -> (u64, u64) {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for (px_idx, px) in pixels.chunks_exact(4).enumerate() {
        if skip_sb_bottom_fade {
            let x = px_idx % w;
            let y = px_idx / w;
            if x < SIDEBAR_W as usize && y >= 700 {
                continue;
            }
        }
        let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]) as u64;
        h1 = (h1 ^ v).wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(v ^ (px_idx as u64));
    }
    (h1, h2)
}

/// The live demonstrations (the switcher's card coming in, the Motion stage
/// and its plots) ask for a frame per refresh while they play, inside their
/// widgets, and for none once they end: nothing runs at rest.
#[test]
fn demonstrations_ask_for_frames_only_while_they_play() {
    for section in [Section::Switcher, Section::Motion] {
        let mut b = Bench::new(section);
        let _ = b.draw();
        assert!(b.frame(16).1, "{section:?}: the demonstration plays when the page opens");
        let mut frames = 1;
        while b.frame(16).1 {
            frames += 1;
            assert!(frames < 240, "{section:?}: the demonstration never comes to rest");
        }
        assert!(frames > 3, "{section:?}: it played over {frames} frames only");
        for _ in 0..5 {
            let (msgs, more) = b.frame(16);
            assert!(!more && msgs.is_empty(), "{section:?}: frames asked for at rest ({msgs:?})");
        }
    }
}

#[test]
fn pixel_parity_all_pages_light_and_dark() {
    let px_dir = std::env::var("LUME_SETTINGS_PX_DIR").ok();
    let mode = std::env::var("LUME_SETTINGS_PX_MODE").unwrap_or_default();
    if let Some(ref dir) = px_dir {
        let _ = std::fs::create_dir_all(dir);
    }

    let mut total_mismatches = 0usize;
    let w = WINDOW_SIZE.width as usize;

    for dark in [true, false] {
        let theme_tag = if dark { "dark" } else { "light" };
        for info in sections::ALL {
            let mut b = Bench::with_look(info.section, dark);
            populate_for_pixel_check(&mut b, info.section);
            let pixels = b.screenshot();
            assert_eq!(pixels.len(), w * WINDOW_SIZE.height as usize * 4);
            let (c1, c2) = hash_rgba_128(&pixels, w, true);
            let (f1, f2) = hash_rgba_128(&pixels, w, false);
            eprintln!("PX_HASH {:<16} content={c1:016x}{c2:016x} full={f1:016x}{f2:016x}", format!("{}-{theme_tag}", info.id));

            if let Some(ref dir) = px_dir {
                let path = PathBuf::from(dir).join(format!("{}-{theme_tag}.rgba", info.id));
                if mode == "save" {
                    std::fs::write(&path, &pixels).expect("write baseline rgba");
                } else if mode == "compare" {
                    let before = std::fs::read(&path).expect("read baseline rgba");
                    assert_eq!(before.len(), pixels.len());
                    let mut diff_outside_sb_fade = 0usize;
                    let mut diff_inside_sb_fade = 0usize;
                    let mut max_delta = 0u8;
                    let mut box_min = (usize::MAX, usize::MAX);
                    let mut box_max = (0usize, 0usize);
                    for (px_idx, (a, c)) in before.chunks_exact(4).zip(pixels.chunks_exact(4)).enumerate() {
                        if a != c {
                            let x = px_idx % w;
                            let y = px_idx / w;
                            if x < SIDEBAR_W as usize && y >= 700 {
                                diff_inside_sb_fade += 1;
                            } else {
                                diff_outside_sb_fade += 1;
                                for k in 0..4 {
                                    max_delta = max_delta.max(a[k].abs_diff(c[k]));
                                }
                                box_min.0 = box_min.0.min(x);
                                box_min.1 = box_min.1.min(y);
                                box_max.0 = box_max.0.max(x);
                                box_max.1 = box_max.1.max(y);
                            }
                        }
                    }
                    if diff_outside_sb_fade > 0 {
                        eprintln!(
                            "PX_DIFF {}-{theme_tag}: outside_sb_fade={} max_delta={} bbox=({},{})..({},{}) inside_sb_fade={}",
                            info.id, diff_outside_sb_fade, max_delta, box_min.0, box_min.1, box_max.0, box_max.1, diff_inside_sb_fade
                        );
                        total_mismatches += diff_outside_sb_fade;
                    }
                }
            }
        }

        // Also hash/compare mid-scrolled sidebar (both top and bottom edge fades active -> 0 diff across entire 1100x720!).
        let mut sb = Bench::with_look(Section::Applications, dark);
        populate_for_pixel_check(&mut sb, Section::Applications);
        sb.scale = 1.0;
        let _ = sb.draw();
        sb.cursor = mouse::Cursor::Available(Point::new(120.0, 420.0));
        let _ = sb.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        }));
        sb.now = Instant::now() + Duration::from_secs(2);
        let _ = sb.frame(16);
        let pixels = sb.screenshot();
        let (f1, f2) = hash_rgba_128(&pixels, w, false);
        eprintln!("PX_HASH {:<16} full={f1:016x}{f2:016x}", format!("_scrolled-{theme_tag}"));

        if let Some(ref dir) = px_dir {
            let path = PathBuf::from(dir).join(format!("_scrolled-sidebar-{theme_tag}.rgba"));
            if mode == "save" {
                std::fs::write(&path, &pixels).expect("write scrolled sidebar rgba");
            } else if mode == "compare" {
                let before = std::fs::read(&path).expect("read scrolled sidebar rgba");
                let mut diff = 0usize;
                let mut max_delta = 0u8;
                let mut box_min = (usize::MAX, usize::MAX);
                let mut box_max = (0usize, 0usize);
                for (px_idx, (a, c)) in before.chunks_exact(4).zip(pixels.chunks_exact(4)).enumerate() {
                    if a != c {
                        let x = px_idx % w;
                        let y = px_idx / w;
                        diff += 1;
                        for k in 0..4 {
                            max_delta = max_delta.max(a[k].abs_diff(c[k]));
                        }
                        box_min.0 = box_min.0.min(x);
                        box_min.1 = box_min.1.min(y);
                        box_max.0 = box_max.0.max(x);
                        box_max.1 = box_max.1.max(y);
                    }
                }
                if diff > 0 {
                    eprintln!(
                        "PX_DIFF _scrolled-sidebar-{theme_tag}: diff={} max_delta={} bbox=({},{})..({},{})",
                        diff, max_delta, box_min.0, box_min.1, box_max.0, box_max.1
                    );
                    total_mismatches += diff;
                }
            }
        }
    }

    if mode == "compare" {
        assert_eq!(total_mismatches, 0, "pixel parity failed with {total_mismatches} differing pixels");
    }
}

/// In the new look what opens a page takes the focus, from the top down, and
/// Enter opens it. Today only the pointer does.
#[test]
fn generals_rows_open_with_the_keyboard() {
    use crate::sections::Section::{About, Applications, DateTime, Defaults, Storage};
    if !widgets::nevoa() {
        return;
    }
    let enter = || {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    };
    for (i, row) in [About, Storage, DateTime, Applications, Defaults].into_iter().enumerate() {
        // Enter leaves General: each row is reached from a window of its own.
        let mut b = Bench::new(Section::General);
        let _ = b.draw();
        // The sidebar's search, then the rows down to this one.
        for _ in 0..i + 2 {
            b.focus_next();
        }
        let (msgs, _) = b.send(enter());
        assert!(
            msgs.iter().any(|m| matches!(m, Message::Page(PageMsg::General(pages::general::Msg::Open(s))) if *s == row)),
            "{row:?}: {msgs:?}"
        );
    }
}

/// From an app's own view Enter goes back too, in the new look: it is the first
/// of the page to take the focus.
#[test]
fn an_apps_view_is_left_with_the_keyboard() {
    if !widgets::nevoa() {
        return;
    }
    let mut b = Bench::new(Section::Applications);
    let apps = sample_apps(3);
    let id = apps[0].id.clone();
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(apps))));
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Open(id))));
    let _ = b.draw();
    // The sidebar's search, then the way back.
    b.focus_next();
    b.focus_next();
    let (msgs, _) = b.send(Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Enter),
        modified_key: Key::Named(Named::Enter),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
    }));
    assert!(
        msgs.iter().any(|m| matches!(m, Message::Page(PageMsg::Applications(pages::applications::Msg::Back)))),
        "{msgs:?}"
    );
}

#[test]
fn applications_virtual_list_scroll_search_tab_enter_and_return() {
    let mut b = Bench::new(Section::Applications);
    let apps = sample_apps(200);
    let first_id = apps[0].id.clone();
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(apps))));
    let stats = b.draw();
    assert!(stats.merged_visible <= 7, "Applications must stay <= 7 layers, got {}", stats.merged_visible);

    // 1. Only the visible slice + overscan is built (nowhere near 200).
    let r0 = b.app.pages.applications().unwrap().visible_range();
    assert_eq!(r0.start, 0);
    assert!(r0.len() <= 24, "expected bounded virtual window for 200 apps, got {r0:?}");

    // 2. Tab + Enter reaches and activates the first virtualized application row.
    // Focus order: 1. sidebar search, 2. page search, in the new look the link to
    // Default Apps, then the first app button.
    for _ in 0..3 + usize::from(widgets::nevoa()) {
        b.focus_next();
    }
    let enter = Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Enter),
        modified_key: Key::Named(Named::Enter),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
    });
    let (msgs, _) = b.send(enter);
    assert!(
        msgs.iter().any(|m| matches!(m, Message::Page(PageMsg::Applications(pages::applications::Msg::Open(id))) if *id == first_id)),
        "Tab x3 + Enter must open first application row ({first_id}), got {msgs:?}"
    );
    assert_eq!(b.app.pages.applications().unwrap().selected_id(), Some(first_id.as_str()));

    // Return from detail back to list cleanly.
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Back)));
    let _ = b.draw();
    assert_eq!(b.app.pages.applications().unwrap().selected_id(), None);

    // 3. Scroll far down: visible window advances cleanly while staying bounded.
    b.cursor = mouse::Cursor::Available(Point::new(600.0, 420.0));
    // Notches 200 ms apart: the wheel's acceleration stays at 1x (3 lines = 120 px each).
    let t0 = Instant::now();
    for k in 0..8 {
        cosmic::iced::widget::scroll_motion::set_test_clock(Some(t0 + Duration::from_millis(200 * k)));
        let _ = b.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 },
        }));
    }
    cosmic::iced::widget::scroll_motion::set_test_clock(None);
    // Well after the last notch's glide, on the notches' clock.
    b.now = t0 + Duration::from_secs(4);
    let _ = b.frame(16);
    let _ = b.frame(16);
    let (offset_scrolled, _) = b.app.ctx.page_scroll.get();
    let r_scrolled = b.app.pages.applications().unwrap().visible_range();
    assert!(offset_scrolled > 400.0, "expected Applications to scroll past 400 px, got {offset_scrolled}");
    assert!(r_scrolled.start >= 5, "expected virtual window to advance with scroll, got {r_scrolled:?}");
    assert!(r_scrolled.len() <= 24, "expected bounded virtual window after scroll, got {r_scrolled:?}");

    // 4. Switch to another tall page (Shortcuts) and back: scroll position & visible range stay preserved.
    let _ = b.app.update(Message::Select(Section::Shortcuts));
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(keybinds::lume_comp_defaults()))));
    let _ = b.draw();
    let _ = b.app.update(Message::Select(Section::Applications));
    let r_returned = b.app.pages.applications().unwrap().visible_range();
    let (offset_returned, _) = b.app.ctx.page_scroll.get();
    assert!(
        (offset_returned - offset_scrolled).abs() < 1.0,
        "scroll position must survive visiting Shortcuts and returning: before={offset_scrolled} after={offset_returned}"
    );
    assert_eq!(
        r_returned.start, r_scrolled.start,
        "virtual range must stay synced immediately on return: before={r_scrolled:?} after={r_returned:?}"
    );

    // 5. Switch to a short page (About -> FastWheel clamps scroll to 0) and back:
    // virtual range must immediately re-sync to row 0 (no blank top).
    let _ = b.app.update(Message::Select(Section::About));
    let _ = b.frame(16);
    let _ = b.app.update(Message::Select(Section::Applications));
    let r_after_short = b.app.pages.applications().unwrap().visible_range();
    assert_eq!(r_after_short.start, 0, "returning after short page must sync virtual range to top, got {r_after_short:?}");

    // 6. Search filters cleanly and clearing restores full list.
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Query("Application 199".into()))));
    let _ = b.draw();
    assert_eq!(b.app.pages.applications().unwrap().visible_range(), lume_ui::virtual_list::Range { start: 0, end: 1 });
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Query(String::new()))));
    let _ = b.draw();
    assert!(b.app.pages.applications().unwrap().visible_range().len() >= 10);
}

#[test]
fn shortcuts_virtual_list_scroll_search_tab_enter_and_return() {
    let mut b = Bench::new(Section::Shortcuts);
    let defaults = keybinds::lume_comp_defaults();
    let total_binds: usize = defaults.iter().map(|g| g.binds.len()).sum();
    assert!(total_binds >= 50, "expected >= 50 default binds, got {total_binds}");
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(defaults))));
    let stats = b.draw();
    assert!(stats.merged_visible <= 7, "Shortcuts must stay <= 7 layers, got {}", stats.merged_visible);

    // 1. Only visible group(s) and visible rows are built (far fewer than all 63 binds).
    let built0 = b.app.pages.shortcuts().unwrap().built_row_count();
    let grp0 = b.app.pages.shortcuts().unwrap().active_group_range();
    assert!(built0 > 0 && built0 <= 24, "expected bounded built rows on Shortcuts, got {built0} (of {total_binds})");
    assert!(grp0.0 == 0 && grp0.1 < 5, "off-screen groups must not be mounted at y=0, got {grp0:?}");

    // 2. Tab + Enter reaches and activates a virtualized shortcut row's key recorder button.
    // Focusable order:
    //   1: sidebar search, 2: shortcuts search, 3: + New Shortcut, 4: Reset All (disabled, skipped) / Edit Lua?
    //   Wait: walk Tab until Enter emits Msg::StartRecord!
    let enter = || {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    };
    // Skip sidebar search (1), page search (2), + New Shortcut (3), Reset All (4),
    // and the 6 category pills (5..10) -> focus 11 lands on the first shortcut row pill!
    for _ in 0..11 {
        b.focus_next();
    }
    let (msgs, _) = b.send(enter());
    assert!(
        msgs.iter().any(|m| matches!(m, Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::StartRecord(_))))),
        "Tab x11 + Enter must trigger StartRecord on first virtualized shortcut row, got {msgs:?}"
    );
    assert!(b.app.pages.shortcuts().unwrap().recording_id().is_some());
    // Cancel recording with Escape.
    let _ = b.send(Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Named(Named::Escape),
        modified_key: Key::Named(Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: Modifiers::empty(),
        text: None,
        repeat: false,
    }));

    // 3. Scroll deep down into later groups: earlier groups unmount, later groups mount, row count stays bounded.
    b.cursor = mouse::Cursor::Available(Point::new(600.0, 420.0));
    // Notches 200 ms apart: the wheel's acceleration stays at 1x (3 lines = 120 px each).
    let t0 = Instant::now();
    for k in 0..12 {
        cosmic::iced::widget::scroll_motion::set_test_clock(Some(t0 + Duration::from_millis(200 * k)));
        let _ = b.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 },
        }));
    }
    cosmic::iced::widget::scroll_motion::set_test_clock(None);
    // Well after the last notch's glide, on the notches' clock.
    b.now = t0 + Duration::from_secs(4);
    let _ = b.frame(16);
    let _ = b.frame(16);
    let (offset_scrolled, _) = b.app.ctx.page_scroll.get();
    let grp_scrolled = b.app.pages.shortcuts().unwrap().active_group_range();
    let built_scrolled = b.app.pages.shortcuts().unwrap().built_row_count();
    assert!(offset_scrolled > 800.0, "expected Shortcuts to scroll past 800 px, got {offset_scrolled}");
    assert!(grp_scrolled.0 >= 1, "expected group 0 to unmount after scrolling deep, got {grp_scrolled:?}");
    assert!(built_scrolled > 0 && built_scrolled <= 36, "expected bounded built rows when scrolled, got {built_scrolled}");

    // 4. Switch to Applications (tall) and return: scroll offset & active groups stay preserved on frame 0.
    let _ = b.app.update(Message::Select(Section::Applications));
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(sample_apps(80)))));
    let _ = b.draw();
    let _ = b.app.update(Message::Select(Section::Shortcuts));
    let grp_returned = b.app.pages.shortcuts().unwrap().active_group_range();
    let (offset_returned, _) = b.app.ctx.page_scroll.get();
    assert!(
        (offset_returned - offset_scrolled).abs() < 1.0,
        "scroll position must survive visiting Applications and returning: before={offset_scrolled} after={offset_returned}"
    );
    assert_eq!(grp_returned, grp_scrolled, "active groups must stay synced immediately on return");

    // 5. Switch to short page (About) and return: re-syncs to group 0 cleanly.
    let _ = b.app.update(Message::Select(Section::About));
    let _ = b.frame(16);
    let _ = b.app.update(Message::Select(Section::Shortcuts));
    assert_eq!(b.app.pages.shortcuts().unwrap().active_group_range().0, 0);

    // 6. Category filter and search filter work cleanly.
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::SelectCategory(pages::shortcuts::Category::Workspaces))));
    let _ = b.draw();
    let ws_built = b.app.pages.shortcuts().unwrap().built_row_count();
    assert!(ws_built > 0 && ws_built <= 24, "expected Workspaces rows built, got {ws_built}");

    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::SelectCategory(pages::shortcuts::Category::All))));
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Query("Close".into()))));
    let _ = b.draw();
    let search_built = b.app.pages.shortcuts().unwrap().built_row_count();
    assert!(search_built >= 1 && search_built <= 10, "expected matching search rows for 'Close', got {search_built}");
}

fn make_bind_group(title: &str, tag: &str, count: usize) -> keybinds::BindGroup {
    keybinds::BindGroup {
        title: title.to_string(),
        binds: (0..count)
            .map(|i| keybinds::Bind {
                keys: format!("Super + Alt + {tag}{i}"),
                action: format!("{title} ({tag}) action {i:02}"),
                flags: String::new(),
                repeating: false,
            })
            .collect(),
    }
}

#[test]
fn shortcuts_duplicate_non_adjacent_groups_settle_and_keep_all_rows() {
    let is_group_range = |m: &Message| {
        matches!(m, Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::GroupRange(..))))
    };

    // 1. Three sections A(20), B(1), A(22) scrolled so the first A is partially
    //    above the viewport top while all three sections remain visible at once:
    //    the two A lists want different ranges and must settle with zero endless GroupRange msgs.
    let tall = vec![
        make_bind_group("Section A", "A1", 20),
        make_bind_group("Section B", "B", 1),
        make_bind_group("Section A", "A2", 22),
    ];
    let mut b = Bench::new(Section::Shortcuts);
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(tall))));
    let _ = b.draw();
    b.cursor = mouse::Cursor::Available(Point::new(600.0, 420.0));
    // Notches 50 ms apart (20 a second): the wheel's acceleration makes them 2x, ~760 px.
    let t0 = Instant::now();
    for k in 0..10 {
        cosmic::iced::widget::scroll_motion::set_test_clock(Some(t0 + Duration::from_millis(50 * k)));
        let _ = b.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        }));
    }
    cosmic::iced::widget::scroll_motion::set_test_clock(None);
    // Well after the last notch's glide, on the notches' clock.
    b.now = t0 + Duration::from_secs(4);
    // Allow layout + virtual lists to settle after the scroll stops.
    let _ = b.frame(16);
    let _ = b.frame(16);
    let (offset_scrolled, _) = b.app.ctx.page_scroll.get();
    let active = b.app.pages.shortcuts().unwrap().active_group_range();
    assert!(
        offset_scrolled > 500.0 && offset_scrolled < 950.0,
        "expected mid-scroll with A1, B, A2 all visible, got offset={offset_scrolled} active={active:?}"
    );
    assert_eq!(active, (0, 3), "all three sections A, B, A must be visible at once (offset={offset_scrolled})");

    let mut settled_group_range_msgs = 0usize;
    let mut row_counts = Vec::new();
    for _ in 0..8 {
        let (msgs, _) = b.frame(16);
        settled_group_range_msgs += msgs.iter().filter(|m| is_group_range(m)).count();
        row_counts.push(b.app.pages.shortcuts().unwrap().built_row_count());
    }
    assert_eq!(
        settled_group_range_msgs, 0,
        "duplicate non-adjacent group titles must settle without endless GroupRange messages (built_row_counts={row_counts:?})"
    );
    assert!(
        row_counts.iter().all(|&c| c == row_counts[0] && c >= 18),
        "built row count must remain stable with both A sections intact, got {row_counts:?}"
    );

    // 2. Three sections A(6), B(1), A(2) all visible at y = 0:
    //    both A sections must keep their own range and never drop rows on first draw.
    let small = vec![
        make_bind_group("Section A", "A1", 6),
        make_bind_group("Section B", "B", 1),
        make_bind_group("Section A", "A2", 2),
    ];
    let mut b0 = Bench::new(Section::Shortcuts);
    let _ = b0.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Read(small))));
    let _ = b0.draw();
    assert_eq!(b0.app.pages.shortcuts().unwrap().active_group_range(), (0, 3));
    assert_eq!(
        b0.app.pages.shortcuts().unwrap().built_row_count(),
        9,
        "all 9 rows across A(6), B(1), A(2) must be built on initial draw"
    );

    // 3. Returning from another tall page preserves scroll offset & active groups without churning.
    let _ = b.app.update(Message::Select(Section::Applications));
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(sample_apps(80)))));
    let _ = b.draw();
    let _ = b.app.update(Message::Select(Section::Shortcuts));
    let _ = b.draw();
    assert_eq!(b.app.pages.shortcuts().unwrap().active_group_range(), (0, 3));
    let (offset_returned, _) = b.app.ctx.page_scroll.get();
    assert!(
        (offset_returned - offset_scrolled).abs() < 1.0,
        "scroll offset must survive page round-trip: before={offset_scrolled} after={offset_returned}"
    );
    let _ = b.frame(16);
    let mut after_return_msgs = 0usize;
    for _ in 0..4 {
        let (msgs, _) = b.frame(16);
        after_return_msgs += msgs.iter().filter(|m| is_group_range(m)).count();
    }
    assert_eq!(after_return_msgs, 0, "returning to Shortcuts must not emit GroupRange churn");

    // 4. Filtering and clearing preserves independent states across duplicate titles.
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Query("action 00".into()))));
    let _ = b.frame(16);
    let _ = b.frame(16);
    assert_eq!(b.app.pages.shortcuts().unwrap().active_group_range(), (0, 3));
    assert_eq!(b.app.pages.shortcuts().unwrap().built_row_count(), 3);
    let _ = b.app.update(Message::Page(PageMsg::Shortcuts(pages::shortcuts::Msg::Query(String::new()))));
    let _ = b.frame(16);
    let _ = b.frame(16);
    let mut after_clear_msgs = 0usize;
    for _ in 0..4 {
        let (msgs, _) = b.frame(16);
        after_clear_msgs += msgs.iter().filter(|m| is_group_range(m)).count();
    }
    assert_eq!(after_clear_msgs, 0, "clearing filter must settle cleanly");
}


/// A tile in hand keeps being that device while a scan changes the tiles
/// (one more device ahead of it, or the device gone): the drop places the
/// device that was taken, or nothing, and never panics.
#[test]
fn a_tile_in_hand_survives_a_scan() {
    use pages::displays::universal::{Msg as U, Peer, Usb};
    let _turn = UNIVERSAL_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = sandbox();
    let _ = std::fs::create_dir_all(dir.join("lume-connect"));
    let only_tab = || {
        std::fs::write(
            dir.join("lume-connect/universal.json"),
            r#"{"devices":[{"serial":"RX2W4026KVH","name":"Tab-S7-Lite","output":"HDMI-A-1","edge":"right","end":60}]}"#,
        )
        .unwrap()
    };
    only_tab();
    let mon = |name: &str, x, y, width, height, scale| lume_shell_core::hypr::Monitor {
        name: name.into(),
        x,
        y,
        width,
        height,
        scale,
        ..Default::default()
    };
    let gr08 = vec![
        mon("eDP-1", 0, 40, 1920, 1200, 1.0),
        mon("HDMI-A-1", 1920, 0, 3840, 2160, 1.5),
        mon("DP-2", 1920, 1440, 1920, 1080, 1.0),
    ];
    let usb = |serial: &str, model: &str, name: &str| Usb { serial: serial.into(), model: model.into(), name: name.into(), panel: None };
    let tab = usb("RX2W4026KVH", "SM T225", "Tab-S7-Lite");
    let s22 = usb("R5CT20ABCDE", "SM S908E", "Galaxy S22 Ultra");
    let other = usb("AAAA0000", "Pixel 8", "Pixel 8");
    let peers = || vec![Peer { id: "tab".into(), name: "Tab-S7-Lite".into(), tablet: true }];
    let d = |m: pages::displays::Msg| Message::Page(PageMsg::Displays(m));
    let found = |usb: Vec<Usb>| d(pages::displays::Msg::Universal(U::Found(usb, peers())));
    // The phone tile in the tray, and the bottom of HDMI-A-1 past DP-2.
    let (from, to) = (Point::new(408.0, 605.0), Point::new(838.0, 400.0));
    let drag = |b: &mut Bench, between: Message| {
        b.cursor = mouse::Cursor::Available(from);
        let _ = b.send(Event::Mouse(mouse::Event::CursorMoved { position: from }));
        let _ = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        let _ = b.app.update(between);
        b.cursor = mouse::Cursor::Available(to);
        let _ = b.send(Event::Mouse(mouse::Event::CursorMoved { position: to }));
        let (msgs, _) = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        format!("{msgs:?}")
    };
    let mut b = Bench::with_look(Section::Displays, true);
    let _ = b.app.update(d(pages::displays::Msg::Read(Vec::new(), Some(gr08))));
    let _ = b.app.update(d(pages::displays::Msg::SelectTab(pages::displays::DisplaysTab::Android)));
    let _ = b.app.update(found(vec![tab.clone(), s22.clone()]));
    // Another device shows up ahead of the phone while it is in hand.
    let got = drag(&mut b, found(vec![tab.clone(), other.clone(), s22.clone()]));
    assert!(got.contains("Place") && got.contains("R5CT20ABCDE") && !got.contains("AAAA0000"), "{got}");
    // The phone goes away while it is in hand (back in the tray first).
    only_tab();
    let _ = b.app.update(d(pages::displays::Msg::Universal(U::Rescan)));
    let _ = b.app.update(found(vec![tab.clone(), s22.clone()]));
    let got = drag(&mut b, found(vec![tab, other]));
    assert!(!got.contains("Place"), "{got}");
}

/// F66: both Displays tabs drawn off screen as the F66 preview has them
/// (the gr08 layout, the tablet and the phone with two areas each, a paired
/// phone in the tray), light and dark, at 1×, 1.125× and 1.5×. Raw RGBA in
/// `/tmp/lume-settings-snap/<tab>-<look>-<scale>-<w>x<h>.rgba`; the
/// wallpaper is `/tmp/lume-settings-snap/wall.png` when it is there.
#[test]
#[ignore = "writes images for a person to look at"]
fn displays_f66_snapshot() {
    use lume_shell_core::monitors::Monitor;
    use pages::displays::universal::{Msg as U, Peer, Usb};
    // cargo-comp forwards no environment: fixed places on the build machine.
    let _turn = UNIVERSAL_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let out = "/tmp/lume-settings-snap";
    let _ = std::fs::create_dir_all(out);
    let dir = sandbox();
    let _ = std::fs::create_dir_all(dir.join("lume-connect"));
    std::fs::write(
        dir.join("lume-connect/universal.json"),
        r#"{"devices":[
            {"serial":"RX2W4026KVH","name":"Tab-S7-Lite","peer":"tab","links":[
                {"output":"eDP-1","edge":"bottom","start":30,"end":80},{"output":"DP-2","edge":"left","start":8,"end":62}]},
            {"serial":"RXCT3003TPA","name":"Galaxy S22 Ultra","peer":"s22","links":[
                {"output":"DP-2","edge":"right","start":10,"end":60},{"output":"HDMI-A-1","edge":"bottom","start":86,"end":100}]}]}"#,
    )
    .unwrap();
    let hmon = |name: &str, make: &str, model: &str, x, y, width, height, scale| lume_shell_core::hypr::Monitor {
        name: name.into(),
        make: make.into(),
        model: model.into(),
        x,
        y,
        width,
        height,
        scale,
        ..Default::default()
    };
    let gr08 = vec![
        hmon("eDP-1", "Lenovo Group Limited", "0x403D", 0, 0, 1920, 1200, 1.125),
        hmon("HDMI-A-1", "LG Electronics", "LG ULTRAFINE", 1707, 0, 3840, 2160, 1.5),
        hmon("DP-2", "Realtek Semiconductor Corp.", "Unknown", 2133, 1440, 1920, 1200, 1.125),
    ];
    let mons: Vec<Monitor> = gr08
        .iter()
        .map(|h| Monitor {
            name: h.name.clone(),
            make: h.make.clone(),
            model: h.model.clone(),
            x: h.x,
            y: h.y,
            width: h.width as u32,
            height: h.height as u32,
            scale: h.scale,
            refresh: 60.0,
            mode: format!("{}x{}@60.00Hz", h.width, h.height),
            modes: vec![format!("{}x{}@60.00Hz", h.width, h.height)],
            ..Default::default()
        })
        .collect();
    let wall = lume_settings_core::wallpapers::decode_fitted(std::path::Path::new(&format!("{out}/wall.png")), 960, 960).map(|t| pages::displays::art::Wall::new(t.width, t.height, t.rgba));
    let d = |m: pages::displays::Msg| Message::Page(PageMsg::Displays(m));
    // Portuguese as the preview; then English (the gr08's) once, at 1×.
    let runs = [(false, 1.0f32, 1), (false, 1.125, 1), (false, 1.5, 1), (true, 1.0, 1), (true, 1.125, 1), (true, 1.5, 1), (false, 1.0, 2), (true, 1.0, 2)];
    for (dark, scale, lang) in runs {
        crate::lang::FORCE.store(lang, std::sync::atomic::Ordering::Relaxed);
        {
            let mut b = Bench::with_look(Section::Displays, dark);
            b.size = Size::new(1100.0, 1120.0);
            let _ = b.app.ctx.store.set("primary_display", serde_json::json!("HDMI-A-1"));
            let _ = b.app.update(d(pages::displays::Msg::Read(mons.clone(), Some(gr08.clone()))));
            let _ = b.app.update(d(pages::displays::Msg::Wall("wall.png".into(), wall.clone())));
            let tag = format!("{}{}-{scale}", if dark { "escuro" } else { "claro" }, if lang == 2 { "_en" } else { "" });
            let shot = |b: &mut Bench, tab: &str| {
                b.scale = scale;
                let _ = b.draw();
                let (w, h) = ((b.size.width * scale).round() as u32, (b.size.height * scale).round() as u32);
                let px = b.renderer.screenshot(Size::new(w, h), scale, Color::TRANSPARENT);
                std::fs::write(format!("{out}/{tab}-{tag}-{w}x{h}.rgba"), &px).unwrap();
            };
            shot(&mut b, "monitores");
            let _ = b.app.update(d(pages::displays::Msg::SelectTab(pages::displays::DisplaysTab::Android)));
            let _ = b.app.update(d(pages::displays::Msg::Universal(U::Found(
                vec![
                    Usb { serial: "RX2W4026KVH".into(), model: "SM T735".into(), name: "Tab-S7-Lite".into(), panel: Some((1600, 2560)) },
                    Usb { serial: "RXCT3003TPA".into(), model: "SM S908E".into(), name: "Galaxy S22 Ultra".into(), panel: Some((1440, 3088)) },
                ],
                vec![
                    Peer { id: "tab".into(), name: "Tab-S7-Lite".into(), tablet: true },
                    Peer { id: "s22".into(), name: "Galaxy S22 Ultra".into(), tablet: false },
                    Peer { id: "px".into(), name: "Pixel 8".into(), tablet: false },
                ],
            ))));
            shot(&mut b, "universal");
            // The preview's `?demo=` states.
            let pick = |b: &Bench, dev: Option<&str>, link: Option<(&str, usize)>, adding: Option<&str>| {
                b.app.pages.displays().expect("displays page").universal().pick(dev, link, adding)
            };
            pick(&b, Some("RX2W4026KVH"), Some(("RX2W4026KVH", 1)), None);
            shot(&mut b, "uni_sel");
            pick(&b, Some("RXCT3003TPA"), None, Some("RXCT3003TPA"));
            shot(&mut b, "uni_add");
            pick(&b, None, None, None);
            let state = lume_shell_core::universal::state_path();
            let _ = std::fs::create_dir_all(state.parent().unwrap());
            let json = format!(
                r#"{{"v":1,"pid":{},"devices":[{{"serial":"RX2W4026KVH","state":"paused_sidecar","link":"usb","detail":"extend over usb"}}]}}"#,
                std::process::id()
            );
            std::fs::write(&state, json).unwrap();
            let _ = b.app.update(d(pages::displays::Msg::Universal(U::Tick)));
            shot(&mut b, "uni_sidecar");
            let _ = std::fs::remove_file(&state);
            let _ = b.app.update(d(pages::displays::Msg::Universal(U::Tick)));
            // A mirrored screen, selected, on the Monitors tab.
            let mut mirrored = mons.clone();
            mirrored[2].mirror = Some("eDP-1".into());
            let _ = b.app.update(d(pages::displays::Msg::Read(mirrored, Some(gr08.clone()))));
            let _ = b.app.update(d(pages::displays::Msg::SelectTab(pages::displays::DisplaysTab::Monitors)));
            let _ = b.app.update(d(pages::displays::Msg::Press(2)));
            let _ = b.app.update(d(pages::displays::Msg::Release));
            shot(&mut b, "mon_espelho");
        }
    }
    crate::lang::FORCE.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// The title the window has or is about to have, whether its secret is drawn, and the picture.
fn seen(b: &mut Bench) -> (String, bool, Vec<u8>) {
    let id = b.app.win.expect("a window");
    let drawn = b.app.pages.wifi().is_some_and(|p| p.draws_secret())
        || b.app.pages.devices().is_some_and(|p| p.draws_secret());
    (cosmic::ApplicationExt::title(&b.app, id).to_string(), drawn, b.screenshot())
}

/// A secret comes on the screen after the private title and leaves before it, however it leaves.
#[test]
fn a_secret_is_only_drawn_under_the_private_title() {
    use pages::{devices, wifi};
    use private_title::{PLAIN, PRIVATE};
    let mut b = Bench::new(Section::Wifi);
    let id = b.app.win.expect("a window");
    let tell = |b: &mut Bench, m: Message| {
        let _ = b.app.update(m);
    };
    let w = |m| Message::Page(PageMsg::Wifi(m));
    let d = |m| Message::Page(PageMsg::Devices(m));
    tell(&mut b, Message::Titled(id));

    let password = |b: &mut Bench| {
        tell(b, w(wifi::Msg::ShowPassword("Home".into())));
        tell(b, w(wifi::Msg::PasswordLoaded("Home".into(), Some("hunter2-f98".into()))));
        std::thread::sleep(Duration::from_millis(260));
    };
    // The network asks for its password, and one is typed.
    let typed = |b: &mut Bench| {
        tell(b, w(wifi::Msg::ConnectDone { generation: 0, ssid: "Home".into(), used_password: false, ended: Err(None) }));
        tell(b, w(wifi::Msg::PasswordInput("hunter2-f98".into())));
        std::thread::sleep(Duration::from_millis(260));
    };
    // (its name, the page, what shows it, what takes it away)
    type Way = (&'static str, Section, Vec<Message>, Message);
    let ways: Vec<Way> = vec![
        ("the button", Section::Wifi, vec![w(wifi::Msg::ToggleRevealPassword)], w(wifi::Msg::ToggleRevealPassword)),
        ("another page", Section::Wifi, vec![w(wifi::Msg::ToggleRevealPassword)], Message::Select(Section::About)),
        ("a typed one", Section::Wifi, vec![w(wifi::Msg::ToggleConnectReveal)], w(wifi::Msg::ToggleConnectReveal)),
        ("the pairing", Section::Devices, vec![d(devices::Msg::OpenPairModal)], Message::Select(Section::About)),
    ];
    for (name, section, show, away) in ways {
        tell(&mut b, Message::Select(section));
        if name == "a typed one" {
            typed(&mut b);
        } else if section == Section::Wifi {
            password(&mut b);
        }
        let (_, drawn, page) = seen(&mut b);
        assert!(!drawn, "{name}");
        for m in show {
            tell(&mut b, m);
        }
        std::thread::sleep(Duration::from_millis(300));
        // The title goes; the secret waits for it, and for a frame.
        let (title, drawn, hidden) = seen(&mut b);
        assert_eq!((title.as_str(), drawn), (PRIVATE, false), "{name}");
        tell(&mut b, Message::Titled(id));
        let (title, drawn, still) = seen(&mut b);
        assert_eq!((title.as_str(), drawn), (PRIVATE, false), "{name}");
        assert!(hidden == still, "{name}: something of it is drawn before its time");
        tell(&mut b, Message::Drawn(id));
        let (title, drawn, shown) = seen(&mut b);
        assert_eq!((title.as_str(), drawn), (PRIVATE, true), "{name}");
        if name == "the pairing" && widgets::nevoa() {
            // Its sheet has no secret to show: neither the token nor a code made from it.
            assert!(shown == hidden, "{name}: something is drawn of a secret");
            assert!(b.app.pages.has_modal(section) && shown != page, "{name}: the sheet is not open");
        } else {
            assert!(shown != hidden, "{name}: the picture does not change with it");
        }

        // It goes at once; the title two frames later.
        tell(&mut b, away);
        for frame in 0..2 {
            let (title, drawn, picture) = seen(&mut b);
            assert_eq!((title.as_str(), drawn), (PRIVATE, false), "{name}, frame {frame}");
            assert!(picture != shown, "{name}");
            // Of another window (a menu's): it says nothing of this one.
            tell(&mut b, Message::Drawn(window::Id::unique()));
            tell(&mut b, Message::Drawn(id));
        }
        assert_eq!(seen(&mut b).0, PLAIN, "{name}");
        tell(&mut b, Message::Titled(id));
        tell(&mut b, Message::Select(Section::Wifi));
        tell(&mut b, w(wifi::Msg::CloseDetails));
    }

    // The window closed with a password shown, and opened again.
    tell(&mut b, Message::Select(Section::Wifi));
    password(&mut b);
    for m in [w(wifi::Msg::ToggleRevealPassword), Message::Titled(id), Message::Drawn(id)] {
        tell(&mut b, m);
    }
    assert!(seen(&mut b).1);
    tell(&mut b, Message::CloseRequested(id));
    assert!(b.app.win.is_none() && !b.app.pages.wifi().unwrap().draws_secret());
    let _ = b.app.show(None);
    let (title, drawn, _) = seen(&mut b);
    assert_eq!((title.as_str(), drawn), (PLAIN, false));
    password(&mut b);
    tell(&mut b, w(wifi::Msg::ToggleRevealPassword));
    // Its first title has not come yet: nothing is shown until both have.
    assert!(!seen(&mut b).1);
    let id = b.app.win.unwrap();
    for (event, drawn) in [(Message::Titled(id), false), (Message::Titled(id), false), (Message::Drawn(id), true)] {
        tell(&mut b, event);
        assert_eq!(seen(&mut b).1, drawn);
    }
    assert_eq!(seen(&mut b).0, PRIVATE);
}

/// A list opens as its field is pressed, and near the screen's end it may do so
/// under the pointer: neither that click's release nor the second click of a
/// double one is a choice.
#[test]
fn the_click_that_opens_a_list_picks_nothing_from_it() {
    let button = |event: fn(mouse::Button) -> mouse::Event| Event::Mouse(event(mouse::Button::Left));
    let mut b = Bench::new(Section::Multitasking);
    let id = b.app.win.expect("window id");
    let labels: Vec<String> = ["Left", "Center", "Right"].map(String::from).into();
    let req = select::OpenRequest { select_id: u64::MAX, trigger: Rectangle::default(), labels, selected: Some(1) };
    let size = select::popup_settings(id, id, &req).positioner.size.expect("the popup's size");
    b.size = Size::new(size.0 as f32, size.1 as f32);
    b.app.select_popup = Some(select::PopupState::new(id, req));
    let [row, edge] = select::PopupState::first_row_and_edge();
    b.cursor = mouse::Cursor::Available(row);
    let chosen = |messages: &[Message]| messages.iter().any(|m| matches!(m, Message::SelectClick(0)));

    let (messages, _) = b.send(button(mouse::Event::ButtonReleased));
    assert!(!chosen(&messages), "the release of the press that opened it: {messages:?}");

    b.send(button(mouse::Event::ButtonPressed));
    let (messages, _) = b.send(button(mouse::Event::ButtonReleased));
    if widgets::nevoa() {
        assert!(chosen(&messages), "a click on a row: {messages:?}");
        assert!(b.app.select_popup.is_some(), "too soon to be a choice");
        b.cursor = mouse::Cursor::Available(edge);
        let (messages, _) = b.send(button(mouse::Event::ButtonPressed));
        assert!(!messages.iter().any(|m| matches!(m, Message::SelectClose)), "the menu's edge is the menu's: {messages:?}");
        b.cursor = mouse::Cursor::Available(Point::new(2.0, 2.0));
        let (messages, _) = b.send(button(mouse::Event::ButtonPressed));
        assert!(messages.iter().any(|m| matches!(m, Message::SelectClose)), "a click on the shadow closes it: {messages:?}");
    }
}

/// The value in use is in sight in the first frame of a long list: it is told
/// to go there as it is about to be drawn, once.
#[test]
fn a_list_goes_to_its_chosen_row_before_it_is_drawn() {
    let mut b = Bench::new(Section::DateTime);
    let popup = b.app.win.expect("window id");
    let labels: Vec<String> = (0..60).map(|i| format!("Zone {i}")).collect();
    let req = select::OpenRequest { select_id: u64::MAX, trigger: Rectangle::default(), labels, selected: Some(40) };
    let size = select::popup_settings(popup, popup, &req).positioner.size.expect("the popup's size");
    b.size = Size::new(size.0 as f32, size.1 as f32);
    let state = select::PopupState::new(popup, req);
    assert!(state.scroll_offset_for(40) > 0.0, "the 40th is past the first ones");
    b.app.select_popup = Some(state);
    let shown = |messages: &[Message]| messages.iter().filter(|m| matches!(m, Message::SelectShown(id) if *id == popup)).count();
    let (messages, _) = b.frame(16);
    assert_eq!(shown(&messages), 1, "the first frame: {messages:?}");
    let (messages, _) = b.frame(16);
    assert_eq!(shown(&messages), 0, "the second: {messages:?}");
    assert_eq!(b.app.update(Message::SelectShown(window::Id::unique())).units(), 0, "another window");
    assert_eq!(b.app.update(Message::SelectShown(popup)).units(), 1, "the list's");
}

/// A name too long for its row gives way to the marks after it, which stay
/// whole; one that fits has them right after it.
#[test]
fn a_long_name_leaves_its_marks_whole() {
    use cosmic::iced::advanced::{layout::Limits, widget::Tree};
    let _letters = letters();
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let lay = |head: f32| {
        let head = cosmic::widget::Space::new().width(head).height(16);
        let tail = cosmic::widget::Space::new().width(12).height(12);
        let mut row: cosmic::Element<'_, ()> = crate::widgets::head_and_tail(head, tail, 6.0);
        let mut tree = Tree::new(&row);
        row.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(200.0, 40.0)))
    };
    let (short, long) = (lay(50.0), lay(500.0));
    assert_eq!(short.children()[1].bounds(), Rectangle { x: 56.0, y: 2.0, width: 12.0, height: 12.0 });
    assert_eq!(long.children()[0].bounds().width, 182.0);
    assert_eq!(long.children()[1].bounds(), Rectangle { x: 188.0, y: 2.0, width: 12.0, height: 12.0 });
}

/// In the new look a card is as tall as its rows, the lines between them
/// counted: each at the least one, unless its words, clear by the row's
/// padding, or its control, clear by its own, need more. Today a row is as tall
/// as what is in it.
#[test]
fn the_rows_of_a_card_are_as_tall_as_the_tokens_say_in_the_new_look() {
    use cosmic::iced::advanced::{layout::Limits, widget::Tree};
    let _letters = letters();
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let look = Look::new(false, Color::from_rgb8(0x25, 0x63, 0xEB));
    let lay = |n: usize, under: Option<&'static str>, control: f32| {
        let row = |_| crate::widgets::row("Title", under.map(Into::into), cosmic::widget::Space::new().width(40).height(control), &look);
        let rows = (0..n).map(row).collect();
        let mut card: cosmic::Element<'_, ()> = crate::widgets::card(rows, &look);
        let mut tree = Tree::new(&card);
        card.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(650.0, 900.0))).size().height
    };
    if crate::widgets::nevoa() {
        let t = &lume_ui::tokens::now().group;
        let least = t.row_min_h;
        assert_eq!([lay(1, None, 0.0), lay(3, None, 0.0), lay(7, None, 0.0)], [1.0, 3.0, 7.0].map(|n| n * least));
        // A button does not make its row taller, and one too tall does.
        assert_eq!([lay(1, None, 26.0), lay(1, None, least - 2.0 * t.control_pad)], [least; 2]);
        assert_eq!(lay(1, None, least), least + 2.0 * t.control_pad);
        let two = lay(1, Some("What it does"), 0.0);
        assert!(two >= least && lay(1, Some("What it does"), 30.0) == two, "{two}");
        assert_eq!(lay(3, Some("What it does"), 0.0), 3.0 * two);
    } else {
        assert!(lay(1, Some("What it does"), 0.0) > 46.0);
    }
}

/// Cards side by side are all as tall as the tallest, wherever it is.
#[test]
fn the_cards_of_an_even_row_are_as_tall_as_each_other() {
    use cosmic::iced::advanced::{layout::Limits, widget::Tree};
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let look = Look::new(false, Color::from_rgb8(0x25, 0x63, 0xEB));
    for heights in [[30.0, 20.0, 20.0], [20.0, 20.0, 30.0], [20.0, 30.0, 25.0]] {
        let card = |h: f32| {
            let inside = cosmic::widget::container(cosmic::widget::Space::new().width(10.0).height(h)).width(cosmic::iced::Length::Fill);
            let button = cosmic::widget::button::custom(inside).padding(0).width(cosmic::iced::Length::Fill);
            // As the page has them: with the keyboard's ring round each.
            lume_ui::shell::focus::ring(button, 6.0, &look.palette).into()
        };
        let mut row: cosmic::Element<'_, ()> = crate::even_row::even_row(heights.map(card).into(), 8.0);
        let mut tree = Tree::new(&row);
        let whole = row.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(316.0, 900.0)));
        let cards: Vec<_> = whole.children().iter().map(|card| card.bounds()).collect();
        let at = |x: f32| Rectangle { x, y: 0.0, width: 100.0, height: 30.0 };
        assert_eq!(cards, [at(0.0), at(108.0), at(216.0)], "{heights:?}");
        assert_eq!(whole.size(), Size::new(316.0, 30.0));
    }
}

/// Without Lume Connect here the page does not offer to restart it, and says
/// why; stopped, it does.
#[test]
fn restart_is_offered_only_when_there_is_something_to_start() {
    use cosmic::iced::core::widget::{Id, Operation, operation::Outcome};
    if !widgets::nevoa() {
        return;
    }
    struct Words(Vec<String>);
    impl Operation<Vec<String>> for Words {
        fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Vec<String>>)) {
            on(self);
        }
        fn text(&mut self, _: Option<&Id>, _: Rectangle, text: &str) {
            self.0.push(text.to_string());
        }
        fn finish(&self) -> Outcome<Vec<String>> {
            Outcome::Some(self.0.clone())
        }
    }
    for (which, restart, says) in [
        ("ausente", false, "Not installed on this computer"),
        ("parado", true, "Not running · Press Restart to connect your devices"),
    ] {
        let mut b = Bench::new(Section::Devices);
        b.app.pages.stage(Section::Devices, which);
        let _ = b.draw();
        let words = b.operate(Words(Vec::new())).expect("the words of the window");
        let has = |of: &str| words.iter().any(|w| w == of);
        assert!(has(says) && has("Refresh"), "{which}: {words:?}");
        assert_eq!(has("Restart"), restart, "{which}");
    }
}

/// The number of a slider has its room whatever it says, so that a card's
/// sliders end together, and one that does not fit is still on one line.
#[test]
fn the_number_of_a_slider_keeps_its_room() {
    use cosmic::iced::advanced::{layout::Limits, widget::Tree};
    if !widgets::nevoa() {
        return;
    }
    let _letters = letters();
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let lay = |says: &str| {
        let mut number: cosmic::Element<'_, ()> = crate::widgets::slider_number(says.into(), Color::BLACK, 60.0);
        let mut tree = Tree::new(&number);
        number.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(650.0, 900.0))).size()
    };
    let (short, wide) = (lay("0"), lay("1000000000 px/s"));
    assert_eq!([short.width, lay("9%").width, lay("10%").width], [60.0; 3]);
    assert!(wide.width > 60.0 && wide.height == short.height, "{wide:?}, and {short:?}");
}

/// Where what is in a card begins, from the card's side: what is asked for,
/// today, less than the card's own room too, as the lists ask; in the new look
/// never less than the rows'.
#[test]
fn what_is_in_a_card_begins_where_it_asks() {
    use cosmic::iced::advanced::{layout::Limits, widget::Tree};
    let _letters = letters();
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
    let look = Look::new(false, Color::from_rgb8(0x25, 0x63, 0xEB));
    let sides = |pad: f32| {
        let inside = cosmic::widget::Space::new().width(cosmic::iced::Length::Fill).height(20.0);
        let mut card: cosmic::Element<'_, ()> = crate::widgets::card_pad(inside, pad, &look);
        let mut tree = Tree::new(&card);
        let whole = card.as_widget_mut().layout(&mut tree, &renderer, &Limits::new(Size::ZERO, Size::new(650.0, 900.0)));
        let (mut node, mut x) = (&whole, whole.bounds().x);
        while let Some(child) = node.children().first() {
            node = child;
            x += node.bounds().x;
        }
        (x, whole.bounds().width - x - node.bounds().width)
    };
    for pad in [2.0_f32, 14.0, 20.0] {
        let room = if crate::widgets::nevoa() { pad.max(crate::widgets::card_pad_h()) } else { pad };
        let (left, right) = sides(pad);
        assert!((left - room).abs() < 0.1 && (right - room).abs() < 0.1, "{pad}: {left} and {right}, not {room}");
    }
}

/// The ring around what is chosen is seen on the page and on a card, in both
/// themes, whatever the accent is: the page's own list, the drawing's two and
/// the one the user has.
#[test]
fn the_ring_of_the_chosen_is_seen_in_every_accent() {
    if !crate::widgets::nevoa() {
        return;
    }
    let accents = pages::appearance::SWATCHES.into_iter().chain(["#006ECE", "#4149BE", "#ABB1FF", "#FFFFFF", "#000000"]);
    for hex in accents {
        let accent = crate::look::parse_hex(hex).expect("a colour");
        for dark in [false, true] {
            let look = Look::new(dark, accent);
            let ring = crate::widgets::chosen_ink(&look);
            for under in [look.card_bg, look.content_bg] {
                let seen = lume_ui::palette::contrast(ring, under);
                assert!(seen >= 3.0, "{hex}, dark {dark}: {seen:.2} on {under:?}");
            }
        }
    }
}

/// The two handles of the edge two screens share, dragged: the Dock's page in
/// the new look has two canvases one over the other, and only one hears it.
#[test]
fn the_edges_handles_are_dragged_once() {
    use pages::displays::{DisplaysTab, Msg};
    if !crate::widgets::nevoa() {
        return;
    }
    let screen = |name: &str, x, y, width, height, scale| lume_shell_core::hypr::Monitor { name: name.into(), x, y, width, height, scale, ..Default::default() };
    let mut b = Bench::new(Section::Displays);
    let d = |m: Msg| Message::Page(PageMsg::Displays(m));
    let _ = b.app.update(d(Msg::Read(Vec::new(), Some(vec![screen("A", 0, 0, 2560, 1440, 1.0), screen("B", 380, 1440, 2880, 1800, 1.6)]))));
    let _ = b.app.update(d(Msg::SelectTab(DisplaysTab::DockAndEdges)));
    let _ = b.draw();
    // Where the handles are, seen in an image of this page at this size; the
    // edge is 243 wide, so 24 are 10 in a hundred.
    for (which, x, to, wants) in [(0, 529.0, -24.0, 20.0), (1, 627.0, 24.0, 80.0)] {
        let at = |dx: f32| Point::new(x + dx, 335.0);
        b.cursor = mouse::Cursor::Available(at(0.0));
        let drags = |msgs: &[Message]| -> Vec<(u8, f32)> {
            msgs.iter()
                .filter_map(|m| match m {
                    Message::Page(PageMsg::Displays(Msg::DockEdgeDrag(which, pct))) => Some((*which, *pct)),
                    _ => None,
                })
                .collect()
        };
        let (msgs, _) = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        assert_eq!(drags(&msgs).iter().map(|d| d.0).collect::<Vec<_>>(), [which], "taken once");
        b.cursor = mouse::Cursor::Available(at(to));
        let (msgs, _) = b.send(Event::Mouse(mouse::Event::CursorMoved { position: at(to) }));
        let got = drags(&msgs);
        assert!(got.len() == 1 && got[0].0 == which && (got[0].1 - wants).abs() < 3.0, "{got:?}, wanted {wants}");
        let (msgs, _) = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        let done = msgs.iter().filter(|m| matches!(m, Message::Page(PageMsg::Displays(Msg::DockEdgeDragDone)))).count();
        assert_eq!(done, 1, "left once");
        let (msgs, _) = b.send(Event::Mouse(mouse::Event::CursorMoved { position: at(0.0) }));
        assert!(drags(&msgs).is_empty(), "nothing is held any more");
    }
    let kept = lume_shell_core::dock::DockConfig::from_store(&b.app.ctx.store);
    assert!((kept.edge_handle_a - 20.0).abs() < 3.0 && (kept.edge_handle_b - 80.0).abs() < 3.0, "{} {}", kept.edge_handle_a, kept.edge_handle_b);
}

/// With a sheet up Tab goes round in it and nothing is typed at the page under
/// it; once it closed, the keyboard is again on the button that opened it.
#[test]
fn a_sheet_has_the_keyboard_to_itself_and_gives_it_back() {
    use cosmic::iced::core::widget::operation::focusable::count;
    if !widgets::nevoa() {
        return;
    }
    let s = |m| Message::Page(PageMsg::Shortcuts(m));
    use pages::shortcuts::Msg;
    let mut b = Bench::new(Section::Shortcuts);
    let _ = b.app.update(s(Msg::Read(keybinds::lume_comp_defaults())));
    let _ = b.draw();
    let page = b.operate(count()).unwrap().total;
    // One of the page's own, wherever the frame's end.
    let _ = b.operate::<()>(sheet_focus::Nth { at: page - 1, seen: 0 });
    let was = b.operate(count()).unwrap().focused;
    assert!(was.is_some());

    let _ = b.app.update(s(Msg::OpenNewModal));
    let _ = b.draw();
    let open = b.operate(count()).unwrap();
    assert!(open.focused.is_none() && open.total > 2 && open.total < page, "only the sheet's: {} of {page}", open.total);
    let mut went = Vec::new();
    for _ in 0..open.total * 2 {
        b.focus_next();
        went.push(b.operate(count()).unwrap().focused.expect("it is somewhere of the sheet"));
    }
    let round: Vec<usize> = (0..open.total).collect();
    assert_eq!(went, [round.clone(), round].concat());

    let _ = b.operate::<()>(cosmic::iced::core::widget::operation::focusable::focus_previous());
    assert_eq!(b.operate(count()).unwrap().focused, Some(open.total - 2), "back, from the last");

    // The search field under the sheet is asked for by its name: not now.
    let _ = b.operate::<()>(cosmic::iced::core::widget::operation::focusable::focus(SEARCH_ID.clone().into()));
    assert_eq!(b.operate(count()).unwrap().total, open.total);

    let _ = b.app.update(s(Msg::CloseNewModal));
    std::thread::sleep(Duration::from_millis(200));
    let _ = b.app.update(s(Msg::ModalTick));
    assert!(!b.app.pages.has_modal(Section::Shortcuts));
    let _ = b.draw();
    assert_eq!(b.operate(count()).unwrap().focused, was);

    // Out of the page with the sheet up: the place was of another page.
    let _ = b.app.update(s(Msg::OpenNewModal));
    let _ = b.operate(count());
    let _ = b.app.update(Message::Select(Section::About));
    let _ = b.draw();
    assert_eq!(b.operate(count()).unwrap().focused, None);
}

/// A sheet with no field comes up with the keyboard on the button that changes
/// nothing, one with a field leaves it to that; Enter and Space press what is
/// under the sheet no more.
#[test]
fn a_sheet_starts_on_the_button_that_changes_nothing() {
    use cosmic::iced::core::widget::operation::focusable::{count, focus_next};
    use cosmic::iced::keyboard;
    if !widgets::nevoa() {
        return;
    }
    let key = |key: Key, code| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Code(code),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::default(),
            text: None,
            repeat: false,
        })
    };
    let enter = || key(Key::Named(Named::Enter), keyboard::key::Code::Enter);
    let space = || key(Key::Character(" ".into()), keyboard::key::Code::Space);
    // How many buttons the sheet ends with, and what the first of them says.
    for (section, which, foot, cancels) in [
        (Section::Updates, "reiniciar", 2, "CancelRestart"),
        (Section::Bluetooth, "esquecer", 2, "CancelForget"),
        (Section::Bluetooth, "parear-mostra", 1, "PromptDismiss"),
        (Section::Displays, "telas", 2, "Revert"),
        (Section::Wifi, "rede", 2, "CloseDetails"),
        (Section::Wifi, "rede-aberta", 1, "CloseDetails"),
        (Section::Devices, "parear", 1, "CloseModal"),
        (Section::Devices, "parear-parado", 1, "CloseModal"),
        (Section::Devices, "parear-lendo", 1, "CloseModal"),
        (Section::Devices, "parear-ausente", 1, "CloseModal"),
        (Section::Devices, "chave-comeco", 2, "Leave"),
        (Section::Devices, "chave-comparar", 3, "Leave"),
        (Section::Devices, "chave-quase", 2, "Leave"),
    ] {
        let mut b = Bench::new(section);
        let _ = b.draw();
        // Something of the page has the keyboard.
        for _ in 0..3 {
            let _ = b.operate::<()>(focus_next());
        }
        b.app.pages.stage(section, which);
        let _ = b.draw();
        let _ = b.operate(count());
        for pressed in [enter(), space()] {
            let (msgs, _) = b.send(pressed);
            assert!(msgs.is_empty(), "{which}: the page heard {msgs:?}");
            b.app.pages.stage(section, which);
        }
        let _ = b.operate::<()>(sheet_focus::first());
        let all = b.operate(count()).unwrap();
        assert_eq!(all.focused, Some(all.total - foot), "{which}");
        let (msgs, _) = b.send(enter());
        assert!(format!("{msgs:?}").contains(cancels), "{which}: {msgs:?}");
    }
    // What is read meanwhile brings buttons above: it stays where it was.
    let mut b = Bench::new(Section::Devices);
    b.app.pages.stage(Section::Devices, "parear-lendo");
    let _ = b.draw();
    let _ = b.operate::<()>(sheet_focus::first());
    let before = b.operate(count()).unwrap();
    b.app.pages.stage(Section::Devices, "parear");
    let _ = b.draw();
    let after = b.operate(count()).unwrap();
    assert!(after.total > before.total, "{after:?}");
    assert_eq!(after.focused, Some(after.total - 1));
    // The field has it.
    let mut b = Bench::new(Section::Wifi);
    b.app.pages.stage(Section::Wifi, "senha");
    let _ = b.draw();
    let _ = b.operate::<()>(sheet_focus::first());
    assert_eq!(b.operate(count()).unwrap().focused, None);
}

/// What a page can ask in a sheet over itself, and the rows of note.
const SHEETS: &[(Section, &str)] = &[
    (Section::Displays, "telas"),
    (Section::Shortcuts, "novo"),
    (Section::Shortcuts, "gravando"),
    (Section::Shortcuts, "conflito"),
    (Section::Wifi, "senha"),
    (Section::Wifi, "senha-erro"),
    (Section::Wifi, "senha-permissao"),
    (Section::Wifi, "senha-falha"),
    (Section::Wifi, "senha-longa"),
    (Section::Wifi, "linha-permissao"),
    (Section::Wifi, "linha-falha"),
    (Section::Wifi, "rede"),
    (Section::Wifi, "rede-aberta"),
    (Section::Bluetooth, "esquecer"),
    (Section::Bluetooth, "parear-pin"),
    (Section::Bluetooth, "parear-mostra"),
    (Section::Bluetooth, "parear-confirma"),
    (Section::Updates, "reiniciar"),
    (Section::Devices, "parear"),
    (Section::Devices, "parear-lendo"),
    (Section::Devices, "parear-copiado"),
    (Section::Devices, "parear-sem-relay"),
    (Section::Devices, "parear-sem-token"),
    (Section::Devices, "parear-parado"),
    (Section::Devices, "parear-reiniciando"),
    (Section::Devices, "parear-falhou"),
    (Section::Devices, "parear-ausente"),
    (Section::Devices, "chave-comeco"),
    (Section::Devices, "chave-preparando"),
    (Section::Devices, "chave-comparar"),
    (Section::Devices, "chave-comparar-fim"),
    (Section::Devices, "chave-falta"),
    (Section::Devices, "chave-gravando"),
    (Section::Devices, "chave-pronto"),
    (Section::Devices, "chave-diferentes"),
    (Section::Devices, "chave-desconhecida"),
    (Section::Devices, "chave-quase"),
    (Section::Devices, "chave-sem-cabo"),
    (Section::Devices, "chave-espera"),
    (Section::Devices, "chave-tablet-comparar"),
    (Section::Devices, "linha-antigo"),
    (Section::Devices, "linha-fechado"),
    (Section::Devices, "linha-falta-pc"),
    (Section::Devices, "linha-com-chave"),
    (Section::Devices, "pasta"),
    (Section::Appearance, "cor"),
    (Section::Decorations, "cor"),
];

/// Every sheet drawn off screen, light, dark and with large letters. Raw RGBA
/// in `/tmp/lume-settings-folhas/<page>-<sheet>-<look>-<w>x<h>.rgba`.
#[test]
#[ignore = "writes images for a person to look at"]
fn sheets_snapshot() {
    let out = "/tmp/lume-settings-folhas";
    let _ = std::fs::create_dir_all(out);
    let shown = SHEETS;
    let _alone = own_letters();
    for (look, dark, letters, size) in
        [("claro", false, 1.0, (1100, 760)), ("escuro", true, 1.0, (1100, 760)), ("grande", false, 1.4, (1100, 760)), ("minima", true, 1.4, (900, 600))]
    {
        lume_ui::text::set_scale(letters);
        for &(section, which) in shown {
            let mut b = Bench::with_look(section, dark);
            b.size = Size::new(size.0 as f32, size.1 as f32);
            b.stage(section, which);
            assert_eq!(b.app.pages.has_modal(section), !which.starts_with("linha"), "{which}");
            let px = b.screenshot();
            std::fs::write(format!("{out}/{}-{which}-{look}-{}x{}.rgba", section.info().id, size.0, size.1), px).unwrap();
        }
    }
}

/// In the new look an app's row is as tall as the list counts it, its two lines
/// are inside it with the room of any row, and it grows with the letter. The
/// letter is the program's, and the other tests draw meanwhile: it is only
/// counted here, up to the largest there is.
#[test]
fn an_apps_row_holds_its_two_lines() {
    use cosmic::iced::core::widget::{Id, Operation, operation::Outcome};
    if !widgets::nevoa() {
        return;
    }
    struct Words(Vec<(String, Rectangle)>);
    impl Operation<Vec<(String, Rectangle)>> for Words {
        fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Vec<(String, Rectangle)>>)) {
            on(self);
        }
        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_string(), bounds));
        }
        fn finish(&self) -> Outcome<Vec<(String, Rectangle)>> {
            Outcome::Some(self.0.clone())
        }
    }
    let mut b = Bench::new(Section::Applications);
    let _ = b.app.update(Message::Page(PageMsg::Applications(pages::applications::Msg::Read(sample_apps(40)))));
    let _ = b.draw();
    let words = b.operate(Words(Vec::new())).expect("the words of the window");
    let at = |of: &str| words.iter().position(|(t, _)| t == of).unwrap_or_else(|| panic!("no {of:?} in the window"));
    let (h, pad) = (widgets::two_lines_h(), lume_ui::tokens::now().group.row_pad[0]);
    for i in 0..3 {
        let name = at(&format!("Application {i:02}"));
        let (top, foot) = (words[name].1.y, words[name + 1].1.y + words[name + 1].1.height);
        assert_eq!(words[name + 1].0, "Utility", "row {i}");
        let next = words[at(&format!("Application {:02}", i + 1))].1.y;
        assert!((next - top - h).abs() < 0.6, "row {i}: {} apart, {h} counted", next - top);
        assert!(foot - top + 2.0 * pad <= h + 0.6, "row {i}: {} of words in {h}", foot - top);
    }
    let sizes = [1.0, 14.0 / 13.0, 16.0 / 13.0, 18.0 / 13.0].map(widgets::two_lines_at);
    assert!(sizes.windows(2).all(|w| w[0] <= w[1]) && sizes[0] < sizes[3], "{sizes:?}");
}

/// A network that fails with no sheet open says why in its own row, whole, in
/// either look: the next one is under the words.
#[test]
fn a_network_that_fails_says_so_in_its_row() {
    use cosmic::iced::core::widget::{Id, Operation, operation::Outcome};
    use lume_settings_core::wifi_connect::Why;
    struct Texts(Vec<(String, Rectangle)>);
    impl Operation<Vec<(String, Rectangle)>> for Texts {
        fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Vec<(String, Rectangle)>>)) {
            on(self);
        }
        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_string(), bounds));
        }
        fn finish(&self) -> Outcome<Vec<(String, Rectangle)>> {
            Outcome::Some(self.0.clone())
        }
    }
    let words = [Why::NotAllowed, Why::Other].map(|why| why.words());
    let read = |which: &str, width: f32| {
        let mut b = Bench::new(Section::Wifi);
        b.size.width = width;
        b.app.pages.stage(Section::Wifi, which);
        let _ = b.draw();
        let with = b.operate(Texts(Vec::new())).expect("the page has words");
        // The same networks, and nothing went wrong.
        b.app.pages.stage(Section::Wifi, "");
        let _ = b.draw();
        (with, b.operate(Texts(Vec::new())).expect("the page has words"))
    };
    let on = |texts: &[(String, Rectangle)], says: &str| texts.iter().find(|(text, _)| text == says).map(|(_, bounds)| *bounds);
    for (which, says, other) in [("linha-permissao", words[0], words[1]), ("linha-falha", words[1], words[0])] {
        let mut grew = false;
        // Narrower and narrower, till the words take more than a line.
        for width in [1100.0, 900.0, 700.0, 600.0, 500.0, 420.0, 360.0] {
            let (with, without) = read(which, width);
            assert!(on(&with, other).is_none() && words.iter().all(|w| on(&without, w).is_none()), "{which} {width}");
            let (name, said) = (on(&with, "CoffeeShopGuestWithoutASingleSpc").expect("its name"), on(&with, says).expect("the words"));
            let (next, was) = (on(&with, "Library").expect("the next one"), on(&without, "Library").expect("the next one"));
            assert!(said.y >= name.y + name.height && said.x == name.x, "{which} {width}: {said:?} under {name:?}");
            assert!(said.width > 0.0 && next.y >= said.y + said.height, "{which} {width}: {next:?} under {said:?}");
            assert!(next.y >= was.y, "{which} {width}: {next:?}, and {was:?} without the words");
            if said.height > 1.5 * name.height {
                assert!(next.y > was.y, "{which} {width}: the list is no taller");
                grew = true;
                break;
            }
        }
        assert!(grew, "{which}: the words are never of two lines");
    }
}

/// Where the words `of` are in the bar of the new look, from the window's left.
fn word_in_the_bar(b: &mut Bench, of: &'static str) -> Option<Rectangle> {
    use cosmic::iced::core::widget::{Id, Operation, operation::Outcome};
    struct Find(&'static str, Option<Rectangle>);
    impl Operation<Rectangle> for Find {
        fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            on(self);
        }
        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            if text == self.0 && bounds.y < lume_ui::shell::window::height() {
                self.1.get_or_insert(bounds);
            }
        }
        fn finish(&self) -> Outcome<Rectangle> {
            self.1.map_or(Outcome::None, Outcome::Some)
        }
    }
    b.operate(Find(of, None))
}

/// What the window says to two presses `at` a place.
fn press_twice(b: &mut Bench, at: Point) -> Vec<Message> {
    b.cursor = mouse::Cursor::Available(at);
    let _ = b.send(Event::Mouse(mouse::Event::CursorMoved { position: at }));
    // Its answer is read, and not given to the program: it goes nowhere.
    let id = b.app.win.expect("window id");
    let mut messages = Vec::new();
    let mut ui = UserInterface::build(b.app.view_window(id), b.size, std::mem::take(&mut b.cache), &mut b.renderer);
    let twice = [mouse::Event::ButtonPressed, mouse::Event::ButtonReleased, mouse::Event::ButtonPressed].map(|e| Event::Mouse(e(mouse::Button::Left)));
    let _ = ui.update(&twice, b.cursor, &mut b.renderer, &mut clipboard::Null, &mut messages);
    b.cache = ui.into_cache();
    messages
}

/// The Displays page with two lit and one off, which `lume-comp` tells with no
/// size, in a place where another is.
fn with_one_off() -> Bench {
    let screen = |name: &str, x, width: u32, height: u32| lume_shell_core::monitors::Monitor {
        name: name.into(),
        x,
        width,
        height,
        scale: 1.0,
        mode: format!("{width}x{height}@60.00Hz"),
        modes: vec![format!("{width}x{height}@60.00Hz")],
        ..Default::default()
    };
    let off = lume_shell_core::monitors::Monitor { width: 0, height: 0, disabled: true, ..screen("DP-2", 1920, 1920, 1200) };
    let mut b = Bench::new(Section::Displays);
    let told = vec![screen("eDP-1", 0, 1920, 1200), screen("HDMI-A-1", 1920, 2560, 1440), off];
    let _ = b.app.update(Message::Page(PageMsg::Displays(pages::displays::Msg::Read(told, None))));
    let _ = b.draw();
    b
}

/// What the window would do with `event`, which is not done.
fn would(b: &mut Bench, event: Event) -> Vec<Message> {
    let id = b.app.win.expect("window id");
    let mut messages = Vec::new();
    let mut ui = UserInterface::build(b.app.view_window(id), b.size, std::mem::take(&mut b.cache), &mut b.renderer);
    let _ = ui.update(&[event], b.cursor, &mut b.renderer, &mut clipboard::Null, &mut messages);
    b.cache = ui.into_cache();
    messages
}

/// One that is off is seen in the arrangement, and pressed as the others are.
#[test]
fn a_screen_that_is_off_can_be_pressed() {
    use pages::displays::Msg;
    let mut b = with_one_off();
    let mut room = [0; 3];
    for y in (90..450).step_by(15) {
        for x in (0..b.size.width as i32).step_by(15) {
            b.cursor = mouse::Cursor::Available(Point::new(x as f32, y as f32));
            for m in would(&mut b, Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))) {
                if let Message::Page(PageMsg::Displays(Msg::Press(i))) = m {
                    room[i] += 1;
                }
            }
        }
    }
    assert!(room.iter().all(|n| *n >= 8), "points that press each: {room:?}");
}

/// It is turned on, and that is applied, with the keyboard alone.
#[test]
fn a_screen_that_is_off_is_turned_on_with_the_keyboard() {
    let enter = || {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        })
    };
    let mut b = with_one_off();
    for wants in [r#"TurnOn("DP-2")"#, "Displays(Apply)"] {
        let found = (0..80).find_map(|_| {
            b.focus_next();
            would(&mut b, enter()).into_iter().find(|m| format!("{m:?}").contains(wants))
        });
        let found = found.unwrap_or_else(|| panic!("no Tab leads to {wants}"));
        if wants.starts_with("TurnOn") {
            let _ = b.app.update(found);
            let _ = b.draw();
        }
    }
}

/// In the new look back and forward open the page's side of the bar, on every
/// page and at any width. The rest of the bar is the window's, pressed
/// twice to maximize it, but not an arrow that leads nowhere.
#[test]
fn back_and_forward_are_where_the_page_begins() {
    if !widgets::nevoa() {
        return;
    }
    // On the line of the window's buttons, whatever the bar's height is.
    let y = lume_ui::shell::window::height() / 2.0;
    let w = &lume_ui::tokens::now().window;
    let (back, forward_at) = (SIDEBAR_W + w.lead_x, SIDEBAR_W + w.lead_x + NAV_BTN + 2.0);
    for (section, first) in [(Section::Wifi, "Wi-Fi"), (Section::About, "General"), (Section::Displays, "Displays")] {
        for (width, maximized) in [(900.0, false), (1100.0, false), (2560.0, true)] {
            let mut b = Bench::new(section);
            b.size = Size::new(width, 700.0);
            b.app.maximized = maximized;
            for lit in [true, false] {
                b.app.back = if lit { vec![Section::General] } else { Vec::new() };
                b.app.forward = if lit { vec![Section::Audio] } else { Vec::new() };
                let _ = b.draw();
                let case = format!("{section:?} {width} {lit}");
                let ends = |from: f32| [from + 0.5, from + NAV_BTN - 0.5];
                for (x, forward) in [(ends(back)[0], false), (ends(back)[1], false), (ends(forward_at)[0], true), (ends(forward_at)[1], true)] {
                    let said = press_twice(&mut b, Point::new(x, y));
                    match (lit, forward) {
                        (true, false) => assert!(matches!(said[..], [Message::Back, Message::Back]), "{case} {x}: {said:?}"),
                        (true, true) => assert!(matches!(said[..], [Message::Forward, Message::Forward]), "{case} {x}: {said:?}"),
                        _ => assert!(said.is_empty(), "{case} {x}: {said:?}"),
                    }
                }
                let title = word_in_the_bar(&mut b, first).expect("the title");
                let after = lume_ui::shell::window::title_at(2.0 * NAV_BTN + NAV_GAP);
                assert!((title.x - after).abs() <= 0.5, "{case}: {title:?}, and not from {after}");
            }
            // The search, over the sidebar, has the presses on it.
            let search = press_twice(&mut b, Point::new(200.0, y));
            assert!(search.is_empty(), "{section:?} {width}: {search:?}");
            // Over the page, and by the search over the sidebar, not on it.
            for x in [width - 200.0, SIDEBAR_W - NAV_PAD_X / 2.0] {
                let free = press_twice(&mut b, Point::new(x, y));
                assert!(matches!(free[..], [Message::Lights(lume_ui::lights::Event::Press(lume_ui::lights::Light::Zoom))]), "{section:?} {width} {x}: {free:?}");
            }
        }
    }
}

/// In the new look the title begins right after the arrows on every page: with
/// the page it is in, on one that is in another. It ends before the window's
/// buttons, and the name of the page it is in is what is cut for that.
#[test]
fn the_title_is_right_after_the_arrows() {
    if !widgets::nevoa() {
        return;
    }
    let _alone = own_letters();
    let w = &lume_ui::tokens::now().window;
    for letters in [1.0, 18.0 / 13.0] {
        lume_ui::text::set_scale(letters);
        for section in sections::ALL.iter().map(|i| i.section) {
            // How wide each name is where there is room for all of it.
            let mut whole = Vec::new();
            // The last is of a window no one can make.
            for width in [2560.0, 1100.0, 900.0, SIDEBAR_W + 390.0] {
                let mut b = Bench::new(section);
                b.size = Size::new(width, 700.0);
                let _ = b.draw();
                // Once drawn: the window says there how wide its sidebar is.
                let begins = lume_ui::shell::window::title_at(2.0 * NAV_BTN + NAV_GAP);
                let here = word_in_the_bar(&mut b, section.info().label).expect("the title");
                let first = section.parent().map_or(here, |on| word_in_the_bar(&mut b, on.info().label).expect("the page it is in"));
                let right = here.x + here.width;
                let buttons = width - lume_ui::shell::window::buttons_w();
                let case = format!("{section:?} {letters} {width}: {first:?} to {here:?}");
                assert!((first.x - begins).abs() <= 0.5 && right <= buttons - w.title_end + 0.5, "{case}");
                if whole.is_empty() {
                    whole = vec![first.width, here.width];
                }
                // The page's own name is cut only where the other has no room.
                assert!(here.width >= whole[1] - 0.5 || section.parent().is_none() || first.width < 1.0, "{case}, of {whole:?}");
                if width >= 900.0 {
                    assert!(first.width >= whole[0] - 0.5 && here.width >= whole[1] - 0.5, "{case}, of {whole:?}");
                }
                // Pressed twice where it is written it moves the window, or
                // goes to the page it is in; past it, it moves the window.
                let past = Point::new((right + buttons) / 2.0, here.center_y());
                for (at, up) in [(here.center(), None), (first.center(), section.parent()), (past, None)] {
                    let said = press_twice(&mut b, at);
                    match up {
                        Some(_) if first.width < 1.0 => {}
                        Some(on) => assert!(matches!(said[..], [Message::Select(a), Message::Select(c)] if a == on && c == on), "{case}: {said:?}"),
                        None => assert!(matches!(said[..], [Message::Lights(lume_ui::lights::Event::Press(lume_ui::lights::Light::Zoom))]), "{case}: {said:?}"),
                    }
                }
            }
        }
    }
}

/// In the new look the search is over the sidebar, on the line of the title,
/// and it takes the presses on it. What it finds keeps its place under the bar.
#[test]
fn the_search_is_on_the_line_of_the_title() {
    use cosmic::iced::core::widget::{Id, Operation, operation::{Focusable, Outcome}};
    if !widgets::nevoa() {
        return;
    }
    struct Field(Option<Rectangle>);
    impl Operation<Rectangle> for Field {
        fn traverse(&mut self, on: &mut dyn FnMut(&mut dyn Operation<Rectangle>)) {
            on(self);
        }
        fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, _: &mut dyn Focusable) {
            if id.is_some_and(|id| *id == SEARCH_ID.clone().into()) {
                self.0 = Some(bounds);
            }
        }
        fn finish(&self) -> Outcome<Rectangle> {
            self.0.map_or(Outcome::None, Outcome::Some)
        }
    }
    let _alone = own_letters();
    let (bar, line) = (lume_ui::shell::window::height(), lume_ui::shell::window::height());
    for letters in [1.0, 18.0 / 13.0] {
        lume_ui::text::set_scale(letters);
        for query in ["", "wi"] {
            let mut b = Bench::new(Section::Displays);
            let _ = b.app.update(Message::Query(query.into()));
            let _ = b.draw();
            let field = b.operate(Field(None)).expect("the search");
            assert!((field.center_y() - line / 2.0).abs() <= 1.0, "{letters} {query:?}: {field:?}");
            assert!(letters > 1.0 || field.y >= 8.0 && field.y + field.height <= bar - 8.0, "{query:?}: {field:?} is not 8 from the top");
            assert!(field.y >= 0.0 && field.y + field.height <= bar && field.x + field.width <= SIDEBAR_W, "{letters} {query:?}: {field:?}");
            assert!(press_twice(&mut b, field.center()).is_empty(), "{letters} {query:?}: a press on it moves the window");
        }
    }
}

/// In the new look nothing is drawn over a page at its top, and a scrolled one
/// goes into its own colour under the bar.
#[test]
fn a_scrolled_page_melts_under_the_bar() {
    use cosmic::iced::{Background, Gradient};
    if !widgets::nevoa() {
        return;
    }
    let (bar, high) = (lume_ui::shell::window::height(), lume_ui::tokens::now().window.melt_h);
    let veils = |b: &mut Bench| -> Vec<(Rectangle, Color)> {
        let cosmic::Renderer::Secondary(ts) = &mut b.renderer else { panic!("expected tiny-skia") };
        let of = |quads: &[(cosmic::iced::advanced::renderer::Quad, Background)]| -> Vec<(Rectangle, Color)> {
            quads.iter().filter_map(|(quad, bg)| match bg {
                Background::Gradient(Gradient::Linear(g)) if quad.bounds.x >= SIDEBAR_W && (quad.bounds.y - (bar - 1.0)).abs() < 0.5 => {
                    Some((quad.bounds, g.stops[0].expect("a stop").color))
                }
                _ => None,
            }).collect()
        };
        ts.layers().iter().flat_map(|layer| of(&layer.quads)).collect()
    };
    for section in [Section::Displays, Section::DateTime, Section::General] {
        let mut b = Bench::new(section);
        b.size = Size::new(900.0, 400.0);
        let _ = b.draw();
        let _ = b.frame(16);
        assert!(veils(&mut b).is_empty(), "{section:?}: at its top");
        b.cursor = mouse::Cursor::Available(Point::new(600.0, 300.0));
        for _ in 0..3 {
            let _ = b.wheel(-1.0);
        }
        b.now = Instant::now() + Duration::from_secs(2);
        for _ in 0..3 {
            let _ = b.frame(16);
        }
        let (offset, _) = b.app.ctx.page_scroll.get();
        let found = veils(&mut b);
        assert!(offset >= high, "{section:?}: scrolled {offset}");
        assert!(matches!(found[..], [(of, color)] if (of.height - high - 1.0).abs() < 0.01 && color == b.app.ctx.look.palette.window.page), "{section:?}: {found:?}");
    }
}

/// The bar with its arrows, for who looks: raw RGBA in
/// `/tmp/lume-settings-folhas/setas-<scene>-<look>-<scale>-<w>x<h>.rgba`.
#[test]
#[ignore = "writes images for a person to look at"]
fn arrows_snapshot() {
    let out = "/tmp/lume-settings-folhas";
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out).unwrap();
    let _alone = own_letters();
    for scale in [16.0 / 15.0, 1.5] {
        for dark in [false, true] {
            for (scene, section, lit, size, letters) in [
                ("aceso", Section::About, true, (1100.0, 720.0), 1.0),
                ("apagado", Section::Wifi, false, (900.0, 600.0), 1.0),
                ("ponteiro", Section::About, true, (900.0, 600.0), 1.0),
                ("longo", Section::DateTime, true, (900.0, 600.0), 18.0 / 13.0),
                ("maximizada", Section::About, true, (1920.0, 1040.0), 1.0),
            ] {
                lume_ui::text::set_scale(letters);
                let mut b = Bench::with_look(section, dark);
                b.app.ctx.look = Look::new(dark, crate::look::parse_hex("#006ECE").unwrap());
                b.size = Size::new(size.0, size.1);
                b.app.maximized = scene == "maximizada";
                b.app.lights.active = true;
                if lit {
                    b.app.back = vec![Section::General];
                }
                b.scale = scale;
                if scene == "ponteiro" {
                    b.cursor = mouse::Cursor::Available(Point::new({ let w = &lume_ui::tokens::now().window; SIDEBAR_W + w.lead_x + NAV_BTN / 2.0 }, lume_ui::shell::window::height() / 2.0));
                }
                let _ = b.draw();
                let (w, h) = ((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
                let px = b.renderer.screenshot(Size::new(w, h), scale, Color::TRANSPARENT);
                let look = if dark { "escuro" } else { "claro" };
                std::fs::write(format!("{out}/setas-{scene}-{look}-{scale:.4}-{w}x{h}.rgba"), px).unwrap();
            }
        }
    }
}

/// What the window says of itself to who asks: whoever acts on it does on
/// what it says, where it says.
#[cfg(feature = "a11y")]
mod told {
    use super::*;
    use cosmic::iced_accessibility::accesskit::{Action, ActionData, ActionRequest, Node, NodeId, Role, TreeId, TreeUpdate};
    use cosmic::iced_accessibility::{COMPLETE, described};

    const ROOT: NodeId = NodeId(9_000_000_000);

    impl Bench {
        fn told(&mut self) -> TreeUpdate {
            let id = self.app.win.expect("window id");
            let size = self.size;
            let mut ui = UserInterface::build(self.app.view_window(id), size, std::mem::take(&mut self.cache), &mut self.renderer);
            let (tree, focus) = ui.a11y_described(&self.renderer, mouse::Cursor::Unavailable).expect("nothing over it");
            self.cache = ui.into_cache();
            described(ROOT, "Settings", (f64::from(size.width), f64::from(size.height)), tree, focus.as_ref()).expect("a tree")
        }

        fn ask(&mut self, of: NodeId, action: Action, data: Option<ActionData>) -> Vec<Message> {
            let request = ActionRequest { action, target_tree: TreeId::ROOT, target_node: of, data };
            self.send(Event::A11y(widget::Id::from(of.0), request)).0
        }
    }

    /// Every word in `id`, its own first.
    fn words(update: &TreeUpdate, id: NodeId) -> Vec<String> {
        let node = &update.nodes.iter().find(|(i, _)| *i == id).expect("a node").1;
        let own = [node.label(), node.value()].into_iter().flatten().filter(|w| !w.trim().is_empty()).map(String::from);
        own.chain(node.children().iter().flat_map(|c| words(update, *c))).collect()
    }

    fn is_used(n: &Node) -> bool {
        [Action::Click, Action::Focus, Action::SetValue].iter().any(|a| n.supports_action(*a))
    }

    /// The switches and the rest that have no words in them are named by what
    /// is written beside them.
    fn unnamed(update: &TreeUpdate) -> Vec<(Role, Option<[i32; 4]>)> {
        let wordless = [Role::Switch, Role::Slider, Role::ComboBox, Role::TextInput, Role::PasswordInput];
        let used = update.nodes.iter().filter(|(_, n)| is_used(n));
        let mute = used.filter(|(id, n)| {
            let name = if matches!(n.role(), Role::TextInput | Role::PasswordInput) { n.label().or(n.placeholder()) } else { n.label() };
            if wordless.contains(&n.role()) { name.is_none_or(|l| l.trim().is_empty()) } else { words(update, *id).is_empty() }
        });
        mute.map(|(_, n)| (n.role(), n.bounds().map(|b| [b.x0, b.y0, b.x1, b.y1].map(|v| v as i32)))).collect()
    }

    fn pages() -> impl Iterator<Item = Section> {
        sections::ALL.iter().map(|i| i.section)
    }

    /// The pages with something that is drawn by hand and used by the pointer:
    /// the screens on the table, the windows to try the focus with, the curves
    /// and the switcher's preview. Nothing is told of those, and the window
    /// says that it is not all there.
    const DRAWN_BY_HAND: [Section; 4] = [Section::Switcher, Section::Displays, Section::Motion, Section::Decorations];

    #[test]
    fn each_page_is_told_whole_and_by_name() {
        let mut wrong = Vec::new();
        for section in pages() {
            let mut b = Bench::new(section);
            populate_for_pixel_check(&mut b, section);
            b.size.height = 4000.0;
            let update = b.told();
            let mute = unnamed(&update);
            if !mute.is_empty() {
                wrong.push(format!("{section:?}: {} with no name: {mute:?}", mute.len()));
            }
            let is_whole = update.nodes[0].1.author_id() == Some(COMPLETE);
            if is_whole == DRAWN_BY_HAND.contains(&section) {
                wrong.push(format!("{section:?}: {}", if is_whole { "nothing in it is silent any more" } else { "something in it is silent" }));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// What is asked over a page is told, each answer by its name, and never
    /// what is written in a field for a password.
    #[test]
    fn what_a_page_asks_is_told_and_by_name() {
        let mut wrong = Vec::new();
        for &(section, which) in SHEETS {
            let mut b = Bench::new(section);
            b.stage(section, which);
            let _ = b.frame(400);
            let update = b.told();
            let mute = unnamed(&update);
            if !mute.is_empty() {
                wrong.push(format!("{section:?}, {which}: {} with no name: {mute:?}", mute.len()));
            }
            if update.nodes.iter().any(|(_, n)| n.role() == Role::PasswordInput && n.value().is_some()) {
                wrong.push(format!("{section:?}, {which}: a password is told"));
            }
            // A color is chosen on a drawing, and the screens are one: they are
            // silent. What else is asked there is told.
            let silent = which == "cor" || section == Section::Displays;
            if (update.nodes[0].1.author_id() == Some(COMPLETE)) == silent {
                wrong.push(format!("{section:?}, {which}: {}", if silent { "nothing in it is silent any more" } else { "something in it is silent" }));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// What is saved for a network, or paired by, is for the eyes: with it on
    /// the screen, no word of the window has it.
    #[test]
    fn a_secret_on_the_screen_is_not_told() {
        use pages::wifi::Msg;
        const SECRET: &str = "not a real one";
        let mut b = Bench::new(Section::Wifi);
        b.app.pages.stage(Section::Wifi, "rede");
        let _ = b.app.update(Message::Page(PageMsg::Wifi(Msg::ToggleRevealPassword)));
        b.app.pages.allow_secret(true);
        assert!(b.app.pages.wifi().unwrap().draws_secret(), "it is on the screen");
        let update = b.told();
        let said = words(&update, ROOT);
        assert!(!said.iter().any(|w| w.contains(SECRET)), "{said:?}");
        assert!(said.iter().any(|w| w == "Hide"), "{said:?}");
    }

    /// The same of the PIN a phone is paired by, which only the look of today
    /// draws; the code is there too, and neither is told.
    #[test]
    fn a_pairing_pin_on_the_screen_is_not_told() {
        let mut b = Bench::new(Section::Devices);
        b.app.pages.stage(Section::Devices, "parear");
        b.app.pages.allow_secret(true);
        let update = b.told();
        let said = words(&update, ROOT);
        let digits = |w: &String| w.chars().filter(char::is_ascii_digit).collect::<String>();
        assert!(!said.iter().any(|w| digits(w).contains("123456")), "{said:?}");
        assert!(said.iter().any(|w| w == "Pair New Device"), "the sheet itself is: {said:?}");
        if !crate::widgets::nevoa() {
            assert!(b.app.pages.devices().unwrap().draws_secret(), "it is on the screen");
        }
    }

    /// The code to be typed on a keyboard is for who does not see it too: once,
    /// with how many keys are left, and not a word for each.
    #[test]
    fn a_code_to_type_is_read_in_one_go() {
        let mut b = Bench::new(Section::Bluetooth);
        b.app.pages.stage(Section::Bluetooth, "parear-mostra");
        let update = b.told();
        let said = words(&update, ROOT);
        assert_eq!(said.iter().filter(|w| *w == "1 2 3 4 5 6. 4 keys left").count(), 1, "{said:?}");
        assert!(!said.iter().any(|w| w.chars().count() == 1 && w.chars().all(|c| c.is_ascii_digit())), "{said:?}");
    }

    /// The seconds go by beside them: who read the button before one went
    /// still presses that button.
    #[test]
    fn what_ends_a_countdown_is_the_same_as_it_goes() {
        use pages::displays::Msg;
        for (name, is_it) in [("Keep Changes", (|m| matches!(m, Msg::Keep)) as fn(&Msg) -> bool), ("Revert", |m| matches!(m, Msg::Revert))] {
            let mut b = Bench::new(Section::Displays);
            b.app.pages.stage(Section::Displays, "telas");
            let find = |b: &mut Bench| {
                let update = b.told();
                let of = |(id, n): &&(NodeId, Node)| n.supports_action(Action::Click) && words(&update, *id) == [name];
                let all: Vec<_> = update.nodes.iter().filter(of).map(|(id, _)| *id).collect();
                assert_eq!(all.len(), 1, "{name}");
                all[0]
            };
            let was = find(&mut b);
            for _ in 0..3 {
                let _ = b.app.update(Message::Page(PageMsg::Displays(Msg::Countdown(0))));
                b.draw();
            }
            assert_eq!(find(&mut b), was, "{name}");
            let said = b.ask(was, Action::Click, None);
            assert!(matches!(&said[..], [Message::Page(PageMsg::Displays(m))] if is_it(m)), "{name}: {said:?}");
        }
    }

    #[test]
    fn a_place_of_the_sidebar_is_told_and_a_click_on_it_goes_there() {
        let mut b = Bench::new(Section::Appearance);
        let find = |b: &mut Bench, name: &str| {
            let update = b.told();
            let of = |(id, n): &&(NodeId, Node)| n.supports_action(Action::Click) && words(&update, *id).iter().any(|w| w == name);
            let (id, n) = update.nodes.iter().find(of).unwrap_or_else(|| panic!("no {name}"));
            (*id, n.is_selected())
        };
        assert_eq!(find(&mut b, Section::Appearance.info().label).1, Some(true));
        let (id, chosen) = find(&mut b, Section::Audio.info().label);
        assert_eq!(chosen, Some(false));
        b.ask(id, Action::Click, None);
        assert_eq!(b.app.section, Section::Audio);
        assert_eq!(find(&mut b, Section::Audio.info().label).1, Some(true));
    }

    /// What is asked of a switch and of a slider is what the pointer would do.
    #[test]
    fn a_switch_and_a_slider_do_as_they_are_asked() {
        // The slider is that of the letters' size, which is every test's.
        let _alone = own_letters();
        for (section, role) in [(Section::Dock, Role::Switch), (Section::Appearance, Role::Slider)] {
            // Today's slider is iced's, which says its value and is not asked for one.
            if role == Role::Slider && !widgets::nevoa() {
                continue;
            }
            let mut b = Bench::new(section);
            b.size.height = 4000.0;
            let all = |b: &mut Bench| -> Vec<(NodeId, String, Option<bool>, Option<f64>, Option<f64>)> {
                let update = b.told();
                let used = update.nodes.iter().filter(|(_, n)| n.role() == role && is_used(n));
                used.map(|(id, n)| (*id, n.label().unwrap_or_default().into(), n.toggled().map(|t| t == true.into()), n.numeric_value(), n.max_numeric_value())).collect()
            };
            let was = all(&mut b);
            let (id, name, on, value, most) = was.first().unwrap_or_else(|| panic!("no {role:?} in {section:?}")).clone();
            let said = if role == Role::Switch {
                b.ask(id, Action::Click, None)
            } else {
                let to = if value == most { 0.0 } else { most.expect("its most") };
                b.ask(id, Action::SetValue, Some(ActionData::NumericValue(to)))
            };
            assert!(!said.is_empty(), "{name}: nothing was sent");
            let now = all(&mut b).into_iter().find(|n| n.1 == name).expect("it is still there");
            assert_ne!((now.2, now.3), (on, value), "{name}");
        }
    }
}
