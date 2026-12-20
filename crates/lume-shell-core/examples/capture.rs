// SPDX-License-Identifier: GPL-3.0-or-later
//! Captures one window frame (Hyprland or `lume-comp`) and writes a binary PPM to `./.out/`.
//!
//! Usage: `cargo run --example capture -- <window-address> [max-px] [app-id] [title]`

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use lume_shell_core::capture::Capturer;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let address = args
        .next()
        .ok_or("usage: capture <window-address> [max-px] [app-id] [title]")?;
    let max: u32 = match args.next() {
        Some(raw) => raw.parse()?,
        None => 512,
    };
    let app_id = args.next().unwrap_or_default();
    let title = args.next().unwrap_or_default();

    let t0 = Instant::now();
    let capturer = Capturer::new()
        .ok_or("compositor unavailable or lacks supported capture protocol / wl_shm")?;
    let t_init = t0.elapsed();
    let t1 = Instant::now();
    let frame = capturer
        .grab_window(&address, &app_id, &title, max)
        .await
        .ok_or("window capture failed or timed out")?;
    let t_grab = t1.elapsed();
    eprintln!(
        "captured {}x{} ({} bytes) in {:?} (init {:?})",
        frame.width,
        frame.height,
        frame.rgba.len(),
        t_grab,
        t_init
    );

    let mut ppm = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    ppm.reserve((frame.width as usize) * (frame.height as usize) * 3);
    for px in frame.rgba.chunks_exact(4) {
        let a = px[3] as u16;
        if a == 255 {
            ppm.extend_from_slice(&px[..3]);
        } else {
            ppm.push(((px[0] as u16 * a + 127) / 255) as u8);
            ppm.push(((px[1] as u16 * a + 127) / 255) as u8);
            ppm.push(((px[2] as u16 * a + 127) / 255) as u8);
        }
    }

    let safe_name: String = address
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let stem = if safe_name.is_empty() { "frame" } else { &safe_name };
    let out_dir = PathBuf::from(".out");
    fs::create_dir_all(&out_dir)?;
    fs::write(out_dir.join(format!("{stem}.ppm")), ppm)?;
    Ok(())
}
