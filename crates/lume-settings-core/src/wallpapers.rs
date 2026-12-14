//! Wallpapers service (WallpapersPage.qml): reading and writing wallpaper
//! state via `~/.config/hypr/scripts/wallpaper.sh`, reading the fallback folder
//! from waypaper's config, listing images, launching the portal folder picker,
//! and decoding downscaled RGBA thumbnails off the UI thread.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use image::ImageReader;
use image::imageops::FilterType;

/// Image fit on screen (hyprpaper's `fit_mode`, persisted in wallpaper.conf).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FitMode {
    #[default]
    Cover,
    Contain,
    Tile,
}

impl FitMode {
    pub const ALL: [FitMode; 3] = [FitMode::Cover, FitMode::Contain, FitMode::Tile];
    pub const LABELS: [&'static str; 3] = ["Fill", "Fit", "Tile"];

    pub fn as_str(self) -> &'static str {
        match self {
            FitMode::Cover => "cover",
            FitMode::Contain => "contain",
            FitMode::Tile => "tile",
        }
    }

    pub fn parse(s: &str) -> Option<FitMode> {
        match s.trim() {
            "cover" => Some(FitMode::Cover),
            "contain" => Some(FitMode::Contain),
            "tile" => Some(FitMode::Tile),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            FitMode::Cover => 0,
            FitMode::Contain => 1,
            FitMode::Tile => 2,
        }
    }
}

/// State returned by `wallpaper.sh status`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WallpaperStatus {
    pub current: String,
    pub mode: FitMode,
    pub per_scheme: bool,
    pub light: String,
    pub dark: String,
}

/// Downscaled RGBA pixels ready for a UI image handle.
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Serializes mutating calls to `wallpaper.sh` so rapid clicks (e.g. picking a
/// wallpaper then immediately switching fit mode) do not race on wallpaper.conf.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub fn script_path() -> PathBuf {
    PathBuf::from(home_dir()).join(".config/hypr/scripts/wallpaper.sh")
}

pub fn state_path() -> PathBuf {
    PathBuf::from(home_dir()).join(".config/hypr/wallpaper.conf")
}

pub fn waypaper_config_path() -> PathBuf {
    PathBuf::from(home_dir()).join(".config/waypaper/config.ini")
}

/// Parses the 5-line output of `wallpaper.sh status`:
/// current image, fit_mode, per_scheme ("on"/"off"), light image, dark image.
pub fn parse_status(output: &str) -> WallpaperStatus {
    let mut lines = output.lines();
    let next = |it: &mut std::str::Lines<'_>| it.next().unwrap_or("").trim().to_string();
    let current = next(&mut lines);
    let mode = FitMode::parse(&next(&mut lines)).unwrap_or(FitMode::Cover);
    let per_scheme = next(&mut lines) == "on";
    let light = next(&mut lines);
    let dark = next(&mut lines);
    WallpaperStatus { current, mode, per_scheme, light, dark }
}

/// Reads the current wallpaper state via `wallpaper.sh status`.
pub fn read_status() -> WallpaperStatus {
    let out = Command::new(script_path())
        .arg("status")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => parse_status(&String::from_utf8_lossy(&o.stdout)),
        _ => WallpaperStatus::default(),
    }
}

/// Parses the first `folder = ...` entry from waypaper's config.ini and
/// expands a leading `~` to `home`.
pub fn parse_waypaper_folder(ini: &str, home: &str) -> Option<String> {
    for line in ini.lines() {
        if !line.starts_with("folder") {
            continue;
        }
        let Some((_, value)) = line.split_once(" = ") else { continue };
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix('~') {
            return Some(format!("{home}{rest}"));
        }
        return Some(trimmed.to_string());
    }
    None
}

/// Reads the fallback wallpaper folder from `~/.config/waypaper/config.ini`.
pub fn read_waypaper_folder() -> Option<String> {
    let raw = std::fs::read_to_string(waypaper_config_path()).ok()?;
    parse_waypaper_folder(&raw, &home_dir())
}

fn run_script(args: &[&str]) -> Result<(), String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let out = Command::new(script_path())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("wallpaper.sh: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("wallpaper.sh exited with {}", out.status) } else { err })
    }
}

/// Applies and persists a wallpaper with `mode` (`wallpaper.sh save <path> <mode>`).
pub fn save_wallpaper(path: &str, mode: FitMode) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    run_script(&["save", path, mode.as_str()])
}

/// Reapplies the current wallpaper with a new fit mode (`wallpaper.sh mode <mode>`).
pub fn set_mode(mode: FitMode) -> Result<(), String> {
    run_script(&["mode", mode.as_str()])
}

/// Enables or disables per-scheme (light/dark) wallpapers (`wallpaper.sh scheme on|off`).
pub fn set_per_scheme(on: bool) -> Result<(), String> {
    run_script(&["scheme", if on { "on" } else { "off" }])
}

/// Applies the stored wallpaper for the active system scheme (`wallpaper.sh sync`).
pub fn sync_scheme() -> Result<(), String> {
    run_script(&["sync"])
}

/// Opens the XDG portal folder chooser via lumeos's `scripts/pick-path.py`,
/// matching the QML page's folder picker.
pub fn pick_folder(current: &str) -> Option<String> {
    let script = crate::shell_ipc::script_path("pick-path.py");
    let start = if !current.is_empty() && Path::new(current).is_dir() {
        current.to_string()
    } else {
        home_dir()
    };
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--directory", "--title", "Choose wallpaper folder", "--folder", &start])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if chosen.is_empty() { None } else { Some(chosen) }
}

/// Whether `name` is a non-hidden image filename supported by the gallery.
pub fn is_image_file(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp")
}

/// Lists non-hidden image files in `folder`, sorted by name as the QML's
/// FolderListModel does (case-sensitive: "Zulu" before "alpha").
pub fn list_wallpapers(folder: &str) -> Vec<PathBuf> {
    if folder.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !is_image_file(&name) {
                return None;
            }
            let path = e.path();
            if !path.is_file() {
                return None;
            }
            Some((name, path))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// Percent-encodes a single URI path segment like JS `encodeURIComponent`,
/// matching the freedesktop thumbnail URI calculation in WallpapersPage.qml.
fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Standard RFC 1321 MD5 digest as a 32-char lowercase hex string.
fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Freedesktop `x-large` (512 px) cached thumbnail path for `path`, if any.
pub fn freedesktop_thumb_path(path: &Path, home: &str) -> PathBuf {
    let raw = path.to_string_lossy();
    let encoded: String = raw.split('/').map(encode_uri_segment).collect::<Vec<_>>().join("/");
    let uri = format!("file://{encoded}");
    PathBuf::from(home)
        .join(".cache/thumbnails/x-large")
        .join(format!("{}.png", md5_hex(uri.as_bytes())))
}

fn decode_cropped(source: &Path, width: u32, height: u32) -> Option<Thumbnail> {
    let img = ImageReader::open(source).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let scaled = img.resize_to_fill(width, height, FilterType::Triangle).into_rgba8();
    let (w, h) = scaled.dimensions();
    Some(Thumbnail { width: w, height: h, rgba: scaled.into_raw() })
}

/// Decodes and center-crops `path` into a `width x height` RGBA thumbnail.
/// Prefers the freedesktop `x-large` cached PNG to avoid decoding 4K-7K originals,
/// falling back to `path` once if the cache entry is absent or unreadable.
pub fn decode_thumbnail(path: &Path, width: u32, height: u32) -> Option<Thumbnail> {
    let home = home_dir();
    if !home.is_empty() {
        let cached = freedesktop_thumb_path(path, &home);
        if cached.is_file()
            && let Some(thumb) = decode_cropped(&cached, width, height)
        {
            return Some(thumb);
        }
    }
    decode_cropped(path, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-wallpapers-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_status_lines() {
        let s = parse_status("/home/u/bg.jpg\ncontain\non\n/home/u/light.png\n/home/u/dark.webp\n");
        assert_eq!(s.current, "/home/u/bg.jpg");
        assert_eq!(s.mode, FitMode::Contain);
        assert!(s.per_scheme);
        assert_eq!(s.light, "/home/u/light.png");
        assert_eq!(s.dark, "/home/u/dark.webp");

        let empty = parse_status("");
        assert_eq!(empty, WallpaperStatus::default());

        let bad_mode = parse_status("/a.jpg\nstretch\noff\n\n\n");
        assert_eq!(bad_mode.mode, FitMode::Cover);
        assert!(!bad_mode.per_scheme);
    }

    #[test]
    fn parses_waypaper_folder() {
        let ini = "[Settings]\nlanguage = en\nfolder = ~/Pictures/My Wallpapers\nmonitors = All\n";
        assert_eq!(parse_waypaper_folder(ini, "/home/alice").as_deref(), Some("/home/alice/Pictures/My Wallpapers"));

        let abs = "[Settings]\nfolder = /mnt/data/walls\nfolder = /ignored/second\n";
        assert_eq!(parse_waypaper_folder(abs, "/home/alice").as_deref(), Some("/mnt/data/walls"));

        assert_eq!(parse_waypaper_folder("[Settings]\nmonitors = All\n", "/home/alice"), None);
    }

    #[test]
    fn filters_image_filenames() {
        assert!(is_image_file("a.jpg"));
        assert!(is_image_file("B.JPEG"));
        assert!(is_image_file("wall.png"));
        assert!(is_image_file("scene.WebP"));
        assert!(!is_image_file(".hidden.png"));
        assert!(!is_image_file("readme.txt"));
        assert!(!is_image_file("noext"));
    }

    #[test]
    fn md5_matches_rfc1321() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5_hex(b"abcdefghijklmnopqrstuvwxyz"), "c3fcd3d76192e4007dfb496cca67e13b");
    }

    #[test]
    fn computes_freedesktop_thumb_path() {
        let p = Path::new("/home/user/Pictures/Wallpapers/sample.png");
        let t = freedesktop_thumb_path(p, "/home/user");
        let expected_sample = md5_hex(b"file:///home/user/Pictures/Wallpapers/sample.png");
        assert_eq!(t, PathBuf::from(format!("/home/user/.cache/thumbnails/x-large/{expected_sample}.png")));

        let spaced = Path::new("/home/u/9. Attachments/my bg.jpg");
        let expected_hash = md5_hex(b"file:///home/u/9.%20Attachments/my%20bg.jpg");
        assert_eq!(
            freedesktop_thumb_path(spaced, "/home/u"),
            PathBuf::from(format!("/home/u/.cache/thumbnails/x-large/{expected_hash}.png"))
        );
    }

    #[test]
    fn lists_and_sorts_wallpapers() {
        let dir = tmpdir("list");
        std::fs::write(dir.join("zebra.jpg"), b"").unwrap();
        std::fs::write(dir.join("Alpha.PNG"), b"").unwrap();
        std::fs::write(dir.join("beta.webp"), b"").unwrap();
        std::fs::write(dir.join("Zulu.jpg"), b"").unwrap();
        std::fs::write(dir.join(".secret.jpg"), b"").unwrap();
        std::fs::write(dir.join("notes.md"), b"").unwrap();
        std::fs::create_dir(dir.join("nested.jpg")).unwrap();

        let listed = list_wallpapers(dir.to_str().unwrap());
        let names: Vec<_> = listed.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["Alpha.PNG", "Zulu.jpg", "beta.webp", "zebra.jpg"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_and_scales_thumbnail() {
        let dir = tmpdir("thumb");
        let path = dir.join("sample.png");
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        img.save(&path).unwrap();

        let thumb = decode_cropped(&path, 16, 10).expect("thumbnail should decode");
        assert_eq!((thumb.width, thumb.height), (16, 10));
        assert_eq!(thumb.rgba.len(), 16 * 10 * 4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
