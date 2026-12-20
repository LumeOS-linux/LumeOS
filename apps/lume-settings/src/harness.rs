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

fn sandbox() -> PathBuf {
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
    size: Size,
    scale: f32,
    renderer: cosmic::Renderer,
    cache: Cache,
    now: Instant,
    cursor: mouse::Cursor,
}

impl Bench {
    fn new(section: Section) -> Self {
        let dir = sandbox();
        let mut store = Store::open(dir.join("settings.json"));
        store.allow_create();
        let look = Look::new(true, Color::from_rgb8(0x25, 0x63, 0xEB));
        let mut core = Core::default();
        core.window.content_container = false;
        core.window.show_headerbar = false;

        let mut app = App {
            core,
            win: Some(window::Id::unique()),
            win_size: WINDOW_SIZE,
            applied_blur: None,
            select_popup: None,
            select_flush: 0,
            shortcut_recording: None,
            ctx: Ctx { store, look, goto: None },
            pages: Pages::default(),
            section,
            back: section.parent().into_iter().collect(),
            forward: Vec::new(),
            query: String::new(),
            demo_scroll: None,
            account: ("Gabriel".into(), "G".into()),
            lights: lume_ui::lights::State::default(),
        };
        let _ = app.pages.show(section, &app.ctx);

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia headless renderer");
        Self {
            app,
            size: WINDOW_SIZE,
            scale: 1.5,
            renderer,
            cache: Cache::default(),
            now: Instant::now(),
            cursor: mouse::Cursor::Unavailable,
        }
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
        ui.draw(&mut self.renderer, &cosmic::theme::active(), &style, self.cursor);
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
        clock: ("12:34".into(), "Saturday, 19 December".into()),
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
        let (m, _) = sb.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
        }));
        total_msgs += m.len();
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

    // Wheel down over the sidebar: zero Messages emitted, both top and bottom fades appear mid-scroll.
    sb.cursor = mouse::Cursor::Available(Point::new(120.0, 420.0));
    let mut total_msgs = 0usize;
    for _ in 0..3 {
        let (m, _) = sb.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -0.5 },
        }));
        total_msgs += m.len();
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
        let (m, _) = sb.send(Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 },
        }));
        total_msgs += m.len();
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
        (Section::Switcher, 7),
        (Section::Island, 7),
        (Section::Wifi, 6),
        (Section::Bluetooth, 6),
        (Section::Devices, 7),
    ] {
        let mut b = Bench::new(section);
        let st = b.draw();
        assert!(
            st.merged_visible <= max_layers,
            "{section:?} exceeded layer budget: {} > {max_layers}",
            st.merged_visible
        );
    }
}
