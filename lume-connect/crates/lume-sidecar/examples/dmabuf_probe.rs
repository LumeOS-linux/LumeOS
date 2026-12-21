//! Headless proof of the zero-copy encoder on real hardware: GBM buffers with the modifier
//! `vapostproc` takes, through `vapostproc` + `va*enc`, with no compositor and no window.
//!
//! `dmabuf_probe <out-dir> [cycles] [frames] [codec] [WxH...]`
//! Writes `<out-dir>/<cycle>-<W>x<H>.<h265|h264>` and prints one line per run, with the open
//! file descriptors before and after each run (a resize builds and drops everything again).

use std::io::Write;

use lume_protocol::SidecarCodec;
use lume_sidecar::ext_capture::headless_probe;

fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").map(|d| d.count()).unwrap_or(0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(args.get(1).map(String::as_str).unwrap_or("."));
    let cycles: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let frames: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(30);
    let codec = match args.get(4).map(String::as_str) {
        Some("h264") => SidecarCodec::H264,
        _ => SidecarCodec::Hevc,
    };
    let ext = if codec == SidecarCodec::H264 { "h264" } else { "h265" };
    let mut sizes: Vec<(u32, u32)> = args
        .iter()
        .skip(5)
        .filter_map(|s| s.split_once('x'))
        .filter_map(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .collect();
    if sizes.is_empty() {
        sizes = vec![(1920, 1200), (1280, 800), (2560, 1600)];
    }
    std::fs::create_dir_all(&dir).expect("out dir");
    let start_fds = open_fds();
    println!("fds at start: {start_fds}");
    let mut failed = false;
    for cycle in 0..cycles {
        for &(w, h) in &sizes {
            let path = dir.join(format!("{cycle}-{w}x{h}.{ext}"));
            let mut file = std::io::BufWriter::new(std::fs::File::create(&path).expect("out file"));
            let before = open_fds();
            let t = std::time::Instant::now();
            let res = headless_probe(codec, w, h, frames, &mut file);
            let ms = t.elapsed().as_millis();
            let _ = file.flush();
            drop(file);
            let after = open_fds();
            match res {
                Ok(r) => {
                    if cycle == 0 && (w, h) == sizes[0] {
                        println!("vapostproc DMABuf formats: {:?}", r.vapostproc_formats);
                    }
                    println!(
                        "cycle={cycle} {w}x{h} {} fmt={} modifier=0x{:016x} stride={} offset={} size={} linear_size={} filled={} units={} keyframes={} bytes={} ms={ms} fds_before={before} fds_after={after}",
                        r.encoder, r.format, r.modifier, r.stride, r.offset, r.size, r.linear_size,
                        r.filled, r.units, r.keyframes, r.bytes
                    );
                }
                Err(e) => {
                    failed = true;
                    println!("cycle={cycle} {w}x{h} FAILED: {e} fds_before={before} fds_after={after}");
                }
            }
        }
    }
    println!("fds at end: {} (start {start_fds})", open_fds());
    std::process::exit(i32::from(failed));
}
