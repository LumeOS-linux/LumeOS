// SPDX-License-Identifier: GPL-3.0-only
//! Wallpaper resolution, single-decode VRAM-capped image loading, and circular avatar rendering.

use std::fs;
use std::path::{Path, PathBuf};

use image::imageops::FilterType;

/// Maximum pixel dimension for decoded wallpapers (~15–25 MB RGBA ceiling for low-end GPUs).
pub const MAX_WALLPAPER_DIMENSION: u32 = 2560;

/// Decoded RGBA image buffer ready to wrap in a shared `cosmic::widget::image::Handle`.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Resolves the best readable wallpaper path according to the precedence order:
/// 1. Explicit CLI override (`--wallpaper`)
/// 2. `$LUME_GREETER_WALLPAPER` environment variable
/// 3. `/etc/lumeos/greeter-wallpaper` (and `.jpg`, `.jpeg`, `.png`, `.webp`)
/// 4. User's `~/.config/lumeos/settings.json` (`wallpaper` key) or `~/.config/lumeos/wallpaper`
/// 5. `/usr/share/lumeos/wallpaper.{jpg,png,webp}`
pub fn resolve_wallpaper_path(
    cli_override: Option<&Path>,
    user_home: Option<&Path>,
) -> Option<PathBuf> {
    let env_override = std::env::var("LUME_GREETER_WALLPAPER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    resolve_wallpaper_path_with_roots(
        cli_override,
        env_override.as_deref(),
        Path::new("/etc/lumeos"),
        user_home,
        Path::new("/usr/share/lumeos"),
    )
}

pub fn resolve_wallpaper_path_with_roots(
    cli_override: Option<&Path>,
    env_override: Option<&Path>,
    etc_dir: &Path,
    user_home: Option<&Path>,
    share_dir: &Path,
) -> Option<PathBuf> {
    if let Some(p) = cli_override
        && is_readable_file(p)
    {
        return Some(p.to_path_buf());
    }

    if let Some(p) = env_override
        && is_readable_file(p)
    {
        return Some(p.to_path_buf());
    }

    for name in [
        "greeter-wallpaper",
        "greeter-wallpaper.jpg",
        "greeter-wallpaper.jpeg",
        "greeter-wallpaper.png",
        "greeter-wallpaper.webp",
    ] {
        let candidate = etc_dir.join(name);
        if is_readable_file(&candidate) {
            return Some(candidate);
        }
    }

    if let Some(home) = user_home {
        if let Some(p) = read_wallpaper_from_settings_json(&home.join(".config/lumeos/settings.json"), home)
            && is_readable_file(&p)
        {
            return Some(p);
        }
        if let Ok(raw) = fs::read_to_string(home.join(".config/lumeos/wallpaper")) {
            let expanded = expand_tilde(raw.trim(), home);
            if is_readable_file(&expanded) {
                return Some(expanded);
            }
        }
    }

    for name in ["wallpaper.jpg", "wallpaper.jpeg", "wallpaper.png", "wallpaper.webp"] {
        let candidate = share_dir.join(name);
        if is_readable_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

/// Extracts the `"wallpaper"` string from `~/.config/lumeos/settings.json`.
pub fn read_wallpaper_from_settings_json(settings_path: &Path, home: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(settings_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let wp = val.get("wallpaper")?.as_str()?.trim();
    if wp.is_empty() {
        return None;
    }
    Some(expand_tilde(wp, home))
}

fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else if path == "~" {
        home.to_path_buf()
    } else {
        PathBuf::from(path)
    }
}

fn is_readable_file(path: &Path) -> bool {
    path.is_file() && fs::File::open(path).is_ok()
}

/// Decodes an image file once and caps its longest side to `max_dim` to minimize VRAM.
pub fn load_wallpaper_image(path: &Path, max_dim: u32) -> Option<DecodedImage> {
    let img = image::open(path).ok()?;
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    Some(DecodedImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// Decodes a user avatar, center-crops to a square of `size x size`, and applies a smooth
/// anti-aliased circular alpha mask (crisp edges even with `antialiasing(false)`).
pub fn load_circular_avatar(path: &Path, size: u32) -> Option<DecodedImage> {
    let img = image::open(path).ok()?;
    let cropped = img.resize_to_fill(size, size, FilterType::Triangle).to_rgba8();
    let mut raw = cropped.into_raw();

    let center = (size as f32) * 0.5;
    let radius = center - 0.5;

    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let coverage = (radius - dist + 0.5).clamp(0.0, 1.0);
            let idx = ((y * size + x) * 4 + 3) as usize;
            let orig_a = raw[idx] as f32;
            raw[idx] = (orig_a * coverage).round() as u8;
        }
    }

    Some(DecodedImage {
        width: size,
        height: size,
        rgba: raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallpaper_resolution_respects_precedence() {
        let root = std::env::temp_dir().join(format!("lume-greeter-wp-{}", std::process::id()));
        let etc = root.join("etc");
        let home = root.join("home");
        let share = root.join("share");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&etc).unwrap();
        fs::create_dir_all(home.join(".config/lumeos")).unwrap();
        fs::create_dir_all(&share).unwrap();

        let share_wp = share.join("wallpaper.jpg");
        let user_wp = home.join("my-wp.png");
        let etc_wp = etc.join("greeter-wallpaper.png");
        let env_wp = root.join("env-wp.webp");

        fs::write(&share_wp, b"share").unwrap();
        assert_eq!(
            resolve_wallpaper_path_with_roots(None, None, &etc, Some(&home), &share),
            Some(share_wp.clone())
        );

        fs::write(&user_wp, b"user").unwrap();
        fs::write(
            home.join(".config/lumeos/settings.json"),
            r#"{"wallpaper": "~/my-wp.png"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_wallpaper_path_with_roots(None, None, &etc, Some(&home), &share),
            Some(user_wp.clone())
        );

        fs::write(&etc_wp, b"etc").unwrap();
        assert_eq!(
            resolve_wallpaper_path_with_roots(None, None, &etc, Some(&home), &share),
            Some(etc_wp.clone())
        );

        fs::write(&env_wp, b"env").unwrap();
        assert_eq!(
            resolve_wallpaper_path_with_roots(None, Some(&env_wp), &etc, Some(&home), &share),
            Some(env_wp)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
