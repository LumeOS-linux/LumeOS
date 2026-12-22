// SPDX-License-Identifier: GPL-3.0-only
//! What the login screen shows of a user, without ever opening their home
//! (0700, and the greeter runs as `greeter`).
//!
//! `install-greeter.sh` makes `/var/lib/lume-greeter/<user>`, owned by that
//! user and readable by everybody. `lume-greeter --sync` run AS THE USER
//! copies their wallpaper and photo there. The greeter only decodes what it
//! finds, as an account that owns nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::users::UserEntry;
use crate::wallpaper;

const PUBLISHED: &str = "/var/lib/lume-greeter";
const WALLPAPER: &str = "wallpaper.jpg";
const AVATAR: &str = "avatar.png";
/// Which file `wallpaper.jpg` was made from, and when that one changed.
const SOURCE: &str = "wallpaper.source";
const XKB_DIR: &str = "/etc/lumeos/greeter/xkb";

fn readable(p: PathBuf) -> Option<PathBuf> {
    (p.is_file() && fs::File::open(&p).is_ok()).then_some(p)
}

/// The wallpaper: `--wallpaper`, what the user published, then the system's.
pub fn wallpaper_for(cli: Option<&Path>, username: &str) -> Option<PathBuf> {
    cli.and_then(|p| readable(p.to_path_buf()))
        .or_else(|| readable(Path::new(PUBLISHED).join(username).join(WALLPAPER)))
        .or_else(|| wallpaper::resolve_wallpaper_path(None, None))
}

pub fn avatar_for(user: &UserEntry) -> Option<PathBuf> {
    readable(Path::new(PUBLISHED).join(&user.username).join(AVATAR)).or_else(|| user.avatar.clone())
}

/// An account whose full name is only its login ("gabriel") reads better
/// with a capital.
pub fn tidy_name(user: &mut UserEntry) {
    if user.display_name == user.username {
        let mut chars = user.username.chars();
        if let Some(first) = chars.next() {
            user.display_name = first.to_uppercase().chain(chars).collect();
        }
    }
}

/// "CUSTOM" says nothing: a layout of the user's own is shown as the one it
/// builds on (`include "br"` in its symbols file).
pub fn layout_label(name: &str) -> String {
    let file = Path::new(XKB_DIR).join("symbols").join(name.to_lowercase());
    fs::read_to_string(file).ok().and_then(|s| included_layout(&s)).unwrap_or_else(|| name.to_string())
}

fn included_layout(symbols: &str) -> Option<String> {
    symbols.lines().map(str::trim).find_map(|line| {
        let spec = line.strip_prefix("include")?.trim().strip_prefix('"')?;
        let name = spec.split(['"', '(', '+', ':']).next()?;
        (!name.is_empty()).then(|| name.to_uppercase())
    })
}

/// `--sync`: publishes this user's wallpaper and photo to `dir`.
pub fn sync(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("{} is not there: the login screen is not installed", dir.display()));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("HOME is not set")?;
    if let Some(src) = wallpaper_line(&home.join(".config/lumeos/wallpaper"), &home) {
        let when = fs::metadata(&src).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let stamp = format!("{}\n{}\n", src.display(), when.map_or(0, |d| d.as_nanos()));
        let same = fs::read_to_string(dir.join(SOURCE)).is_ok_and(|s| s == stamp) && dir.join(WALLPAPER).is_file();
        if !same {
            let img = wallpaper::load_wallpaper_image(&src, wallpaper::MAX_WALLPAPER_DIMENSION)
                .ok_or_else(|| format!("cannot read the image {}", src.display()))?;
            write_jpeg(&dir.join(WALLPAPER), img)?;
            replace(&dir.join(SOURCE), stamp.as_bytes())?;
        }
    }
    let face = [".face", ".face.icon"].iter().map(|f| home.join(f)).find(|p| p.is_file());
    match face.and_then(|p| wallpaper::load_circular_avatar(&p, 256)) {
        Some(img) => {
            let mut png = Vec::new();
            image::RgbaImage::from_raw(img.width, img.height, img.rgba)
                .ok_or("bad photo")?
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            replace(&dir.join(AVATAR), &png)
        }
        None => {
            let _ = fs::remove_file(dir.join(AVATAR));
            Ok(())
        }
    }
}

fn wallpaper_line(file: &Path, home: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(file).ok()?;
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let path = line.strip_prefix("~/").map_or_else(|| PathBuf::from(line), |rest| home.join(rest));
    path.is_file().then_some(path)
}

fn write_jpeg(to: &Path, img: wallpaper::DecodedImage) -> Result<(), String> {
    let rgba = image::RgbaImage::from_raw(img.width, img.height, img.rgba).ok_or("bad image")?;
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 94)
        .encode_image(&image::DynamicImage::ImageRgba8(rgba).to_rgb8())
        .map_err(|e| e.to_string())?;
    replace(to, &out)
}

/// Whole or not at all: the greeter may be reading it.
fn replace(to: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = to.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, to)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {}: {e}", to.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_custom_layout_is_named_after_its_base() {
        let s = "// mine\nxkb_symbols \"backslash_p\" {\n    include \"br\"\n    key <AD10> { [ p ] };\n};\n";
        assert_eq!(included_layout(s).as_deref(), Some("BR"));
        assert_eq!(included_layout("include \"us(intl)\"").as_deref(), Some("US"));
        assert_eq!(included_layout("key <A> {};"), None);
        assert_eq!(layout_label("no-such-layout"), "no-such-layout");
    }

    #[test]
    fn published_wallpaper_is_smaller_and_whole() {
        let d = std::env::temp_dir().join(format!("lume-greeter-sync-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let src = d.join("big.png");
        image::RgbImage::from_pixel(3840, 2160, image::Rgb([9, 90, 200])).save(&src).unwrap();
        let img = wallpaper::load_wallpaper_image(&src, wallpaper::MAX_WALLPAPER_DIMENSION).unwrap();
        write_jpeg(&d.join(WALLPAPER), img).unwrap();
        let got = image::open(d.join(WALLPAPER)).unwrap();
        assert_eq!((got.width(), got.height()), (2560, 1440));
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "no temporary left");
        fs::remove_dir_all(&d).unwrap();
    }
}
