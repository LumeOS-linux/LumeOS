//! lume: what each frame asks of the GPU, off unless `LUME_GPU_PROF` names a
//! file. One line per frame drawn:
//! `<unix ms> <W>x<H> layers <n> passes <n> solid <n>/<Mpx> gradient <n>/<Mpx>
//! text <n>/<Mpx> image <n>/<Mpx> mesh <layers>/<Mpx> shader <n>/<Mpx>`,
//! each area in physical megapixels, clipped to its layer (a quad counts its
//! shadow too: that is what the shader covers). Their sum over the window's
//! own area is how many times each pixel is written.
//!
//! `LUME_GPU_PROF_BIG=<physical px>` adds each quad covering at least that
//! much, after the line, indented.
//!
//! `LUME_GPU_SKIP=quad,solid,gradient,text,image,mesh,shader` leaves those out of the
//! render (they are still prepared), so a GPU timer tells what each costs.
//! A thread of its own writes the lines, so a frame does no I/O.

use std::io::Write;
use std::sync::LazyLock;
use std::sync::mpsc::{Sender, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::Rectangle;

static SINK: LazyLock<Option<std::sync::Mutex<Sender<String>>>> =
    LazyLock::new(|| {
        let path =
            std::env::var_os("LUME_GPU_PROF").filter(|p| !p.is_empty())?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        let (tx, rx) = channel::<String>();
        let _writer = std::thread::Builder::new()
            .name("lume-gpu-prof".into())
            .spawn(move || {
                while let Ok(line) = rx.recv() {
                    let _ = file.write_all(line.as_bytes());
                }
            })
            .ok()?;
        Some(std::sync::Mutex::new(tx))
    });

#[derive(Clone, Copy, Default)]
pub struct Skip {
    pub quad: bool,
    pub solid: bool,
    pub gradient: bool,
    pub text: bool,
    pub image: bool,
    pub mesh: bool,
    pub shader: bool,
}

pub static SKIP: LazyLock<Skip> = LazyLock::new(|| {
    let list = std::env::var("LUME_GPU_SKIP").unwrap_or_default();
    let has = |name: &str| list.split(',').any(|s| s.trim() == name);
    Skip {
        quad: has("quad"),
        solid: has("solid"),
        gradient: has("gradient"),
        text: has("text"),
        image: has("image"),
        mesh: has("mesh"),
        shader: has("shader"),
    }
});

pub fn on() -> bool {
    SINK.is_some()
}

/// A count and the physical area it covers.
#[derive(Clone, Copy, Default)]
pub struct Tally {
    pub count: usize,
    pub pixels: f64,
}

impl Tally {
    /// Adds a logical rectangle, clipped to the layer's logical `clip`.
    pub fn add(&mut self, bounds: Rectangle, clip: Rectangle, scale: f32) {
        self.count += 1;
        if let Some(r) = bounds.intersection(&clip) {
            self.pixels += f64::from(r.width * r.height * scale * scale);
        }
    }
}

#[derive(Default)]
pub struct Frame {
    /// Milliseconds: waiting for the surface's texture, preparing (uploads,
    /// text), encoding the render, submitting, presenting.
    pub acquire: f64,
    pub prepare: f64,
    pub encode: f64,
    pub submit: f64,
    pub present: f64,
    pub layers: usize,
    pub passes: usize,
    pub fixed: bool,
    pub merge: f64,
    pub solid: Tally,
    pub gradient: Tally,
    pub text: Tally,
    pub image: Tally,
    pub mesh: Tally,
    pub shader: Tally,
    pub big: Vec<String>,
}

/// The least a quad covers to be listed (`LUME_GPU_PROF_BIG`), or never.
pub fn big_quad() -> f32 {
    static BIG: LazyLock<f32> = LazyLock::new(|| {
        std::env::var("LUME_GPU_PROF_BIG").ok().and_then(|v| v.parse().ok()).unwrap_or(f32::INFINITY)
    });
    *BIG
}

impl Frame {
    pub fn send(&self, width: u32, height: u32) {
        let Some(sink) = SINK.as_ref() else { return };
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or_default();
        let t = |t: &Tally| format!("{}/{:.3}", t.count, t.pixels / 1e6);
        let line = format!(
            "{wall:.3} {width}x{height} merge {} {:.4} acquire {:.3} prepare {:.3} encode {:.3} submit {:.3} present {:.3} layers {} passes {} solid {} gradient {} text {} image {} mesh {} shader {}\n",
            if self.fixed { "fixed" } else { "now" },
            self.merge,
            self.acquire,
            self.prepare,
            self.encode,
            self.submit,
            self.present,
            self.layers,
            self.passes,
            t(&self.solid),
            t(&self.gradient),
            t(&self.text),
            t(&self.image),
            t(&self.mesh),
            t(&self.shader),
        );
        let mut line = line;
        for big in &self.big {
            line.push_str("  ");
            line.push_str(big);
            line.push('\n');
        }
        if let Ok(tx) = sink.lock() {
            let _ = tx.send(line);
        }
    }
}

/// Milliseconds from `a` to `b`.
pub fn ms(a: std::time::Instant, b: std::time::Instant) -> f64 {
    b.saturating_duration_since(a).as_secs_f64() * 1000.0
}
