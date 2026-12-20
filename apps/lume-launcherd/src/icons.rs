//! App icons as PNG files the launcher's window can load.
//!
//! The shell paints a theme icon through Qt's `image://icon/<name>`: an SVG
//! rendered on demand, at the row's size TIMES the scale of the screen the
//! launcher is on. Its decoded icons are therefore good for one scale only,
//! and opening the launcher on a screen of another scale renders all of them
//! again (measured: the visible rows wait 0.45 to 0.95 s for theirs). A PNG
//! file is loaded at the same size on every screen, so here each icon name is
//! resolved to its file in the theme and, when that file is an SVG, rendered
//! once into the cache.
//!
//! Only an EXACT name found through the theme's inheritance chain is answered.
//! Everything Qt does beyond that (the dash fallback, unthemed pixmaps) stays
//! with the shell: a name with no answer here is painted the way it always was.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

/// Side of a rendered icon, in pixels. The launcher loads it at 140.
pub const RASTER: u32 = 256;

/// Part of every cache name: bump it when the rendering changes.
const CACHE_VERSION: &str = "v1";

/// One directory of a theme, as its index.theme describes it.
#[derive(Clone, Debug)]
struct ThemeDir {
    rel: String,
    /// Largest side this directory is meant for, in pixels (scale included).
    reach: u32,
    scalable: bool,
}

struct Theme {
    /// Every `<base>/<theme>` that exists, in base-directory order.
    roots: Vec<PathBuf>,
    dirs: Vec<ThemeDir>,
    parents: Vec<String>,
}

/// Where an icon name was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub svg: bool,
}

/// The icon themes of this machine, read as they are asked for.
pub struct Lookup {
    bases: Vec<PathBuf>,
    themes: HashMap<String, Option<Theme>>,
    /// File names of each theme directory read so far. A name is looked for
    /// in every directory of a theme (a few hundred), so one listing per
    /// directory replaces two stats per directory and name.
    listings: HashMap<PathBuf, HashSet<std::ffi::OsString>>,
}

/// The directories that hold icon themes, in precedence order (what Qt searches).
pub fn base_dirs() -> Vec<PathBuf> {
    let home = crate::util::home();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut out = vec![PathBuf::from(format!("{home}/.icons")), PathBuf::from(data_home).join("icons")];
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        out.push(PathBuf::from(d).join("icons"));
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

/// Reads the live icon theme from GSettings (`org.gnome.desktop.interface icon-theme`).
pub fn theme_from_gsettings() -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout)
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .to_string();
    (!name.is_empty()).then_some(name)
}

/// The icon theme to resolve app icons against: `QS_ICON_THEME` / `LUME_ICON_THEME`
/// if set, falling back to GTK's `settings.ini` (`gtk-icon-theme-name`), then
/// `gsettings org.gnome.desktop.interface icon-theme`, then `"hicolor"`.
pub fn theme_from_env() -> String {
    for key in ["QS_ICON_THEME", "LUME_ICON_THEME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    let home = crate::util::home();
    let cfg_home = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.config"));
    for rel in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
        if let Ok(text) = std::fs::read_to_string(Path::new(&cfg_home).join(rel)) {
            for line in text.lines() {
                let line = line.trim();
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim() == "gtk-icon-theme-name" {
                        let name = v.trim().trim_matches('"').trim_matches('\'');
                        if !name.is_empty() {
                            return name.to_string();
                        }
                    }
                }
            }
        }
    }
    if let Some(name) = theme_from_gsettings() {
        return name;
    }
    "hicolor".to_string()
}

pub fn cache_dir() -> PathBuf {
    let base = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.cache", crate::util::home()));
    PathBuf::from(base).join("lumeos").join("launcher-icons")
}

fn parse_theme(text: &str) -> (Vec<ThemeDir>, Vec<String>) {
    let mut section = String::new();
    let mut listed: Vec<String> = Vec::new();
    let mut parents: Vec<String> = Vec::new();
    // section -> (Size, Scale, MaxSize, Type)
    let mut props: HashMap<String, (u32, u32, Option<u32>, String)> = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if section == "Icon Theme" {
            let list = || v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from);
            match k {
                "Directories" | "ScaledDirectories" => listed.extend(list()),
                "Inherits" => parents.extend(list()),
                _ => {}
            }
            continue;
        }
        let p = props.entry(section.clone()).or_insert((48, 1, None, String::new()));
        match k {
            "Size" => p.0 = v.parse().unwrap_or(48),
            "Scale" => p.1 = v.parse().unwrap_or(1),
            "MaxSize" => p.2 = v.parse().ok(),
            "Type" => p.3 = v.to_string(),
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    let dirs = listed
        .into_iter()
        .filter(|rel| seen.insert(rel.clone()))
        .map(|rel| {
            let (size, scale, max, kind) = props.get(&rel).cloned().unwrap_or((48, 1, None, String::new()));
            let scalable = kind == "Scalable";
            let side = if scalable { max.unwrap_or(size) } else { size };
            ThemeDir { rel, reach: side.saturating_mul(scale.max(1)), scalable }
        })
        .collect();
    (dirs, parents)
}

/// Width of a PNG, from its header.
fn png_width(path: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
        return None;
    }
    Some(u32::from_be_bytes([head[16], head[17], head[18], head[19]]))
}

impl Lookup {
    pub fn new(bases: Vec<PathBuf>) -> Self {
        Lookup { bases, themes: HashMap::new(), listings: HashMap::new() }
    }

    fn has(listings: &mut HashMap<PathBuf, HashSet<std::ffi::OsString>>, dir: &Path, file: &str) -> bool {
        if !listings.contains_key(dir) {
            let names = std::fs::read_dir(dir)
                .map(|rd| rd.flatten().map(|e| e.file_name()).collect())
                .unwrap_or_default();
            listings.insert(dir.to_path_buf(), names);
        }
        listings[dir].contains(std::ffi::OsStr::new(file))
    }

    fn theme(&mut self, name: &str) -> Option<&Theme> {
        if !self.themes.contains_key(name) {
            let roots: Vec<PathBuf> = self.bases.iter().map(|b| b.join(name)).filter(|p| p.is_dir()).collect();
            // The first index.theme found describes the theme (Qt and GTK stop there too).
            let text = roots.iter().find_map(|r| std::fs::read_to_string(r.join("index.theme")).ok());
            let theme = text.map(|t| {
                let (dirs, mut parents) = parse_theme(&t);
                if name != "hicolor" && !parents.iter().any(|p| p == "hicolor") {
                    parents.push("hicolor".into());
                }
                Theme { roots, dirs, parents }
            });
            self.themes.insert(name.to_string(), theme);
        }
        self.themes.get(name).and_then(Option::as_ref)
    }

    /// The file of `name` in the first theme of the chain that has it.
    pub fn find(&mut self, theme: &str, name: &str) -> Option<Source> {
        if theme.is_empty() || name.is_empty() || name.contains('/') {
            return None;
        }
        let mut visited = Vec::new();
        self.find_in(theme, name, &mut visited)
    }

    fn find_in(&mut self, theme: &str, name: &str, visited: &mut Vec<String>) -> Option<Source> {
        if visited.iter().any(|v| v == theme) {
            return None;
        }
        visited.push(theme.to_string());
        self.theme(theme)?;
        let (hit, parents) = {
            let t = self.themes[theme].as_ref()?;
            let listings = &mut self.listings;
            // (rank, source): an SVG of a scalable directory first, then the
            // largest file; on a tie the first one found stays.
            let mut best: Option<((bool, u32, bool), Source)> = None;
            for root in &t.roots {
                for d in &t.dirs {
                    let dir = root.join(&d.rel);
                    for (ext, svg) in [("svg", true), ("png", false)] {
                        let file = format!("{name}.{ext}");
                        if !Self::has(listings, &dir, &file) {
                            continue;
                        }
                        let path = dir.join(&file);
                        if !path.is_file() {
                            continue;
                        }
                        let reach = if svg { d.reach } else { png_width(&path).unwrap_or(d.reach) };
                        let rank = (svg && d.scalable, reach, svg);
                        if best.as_ref().map_or(true, |(r, _)| rank > *r) {
                            best = Some((rank, Source { path, svg }));
                        }
                    }
                }
            }
            (best.map(|(_, s)| s), t.parents.clone())
        };
        if hit.is_some() {
            return hit;
        }
        parents.iter().find_map(|p| self.find_in(p, name, visited))
    }
}

fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The PNG to hand out for a source: the file itself, or its place in the
/// cache. The cache name carries the real path, its mtime and its size, so an
/// icon that changes gets a new file and two themes that share an SVG share it.
pub fn png_for(src: &Source, cache: &Path) -> PathBuf {
    if !src.svg {
        return src.path.clone();
    }
    let real = std::fs::canonicalize(&src.path).unwrap_or_else(|_| src.path.clone());
    let (mtime, len) = std::fs::metadata(&real)
        .map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            (t.map_or(0, |d| d.as_nanos()), m.len())
        })
        .unwrap_or((0, 0));
    let key = format!("{CACHE_VERSION}|{RASTER}|{}|{mtime}|{len}", real.display());
    let stem: String = src
        .path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
        .take(80)
        .collect();
    cache.join(format!("{stem}.{:016x}.png", fnv1a(&key)))
}

fn is_png(path: &Path) -> bool {
    png_width(path).is_some()
}

/// Renders an SVG into `dst` (written beside it first, then renamed). The
/// tools are tried in order; one that is not installed is just skipped.
pub fn render(svg: &Path, dst: &Path) -> bool {
    let Some(dir) = dst.parent() else { return false };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = dst.with_extension(format!("tmp{}", std::process::id()));
    let side = RASTER.to_string();
    let attempts: [(&str, Vec<&std::ffi::OsStr>); 2] = [
        ("rsvg-convert", vec!["-w".as_ref(), side.as_ref(), "-h".as_ref(), side.as_ref(), "-a".as_ref(), "-o".as_ref(), tmp.as_ref(), svg.as_ref()]),
        ("resvg", vec!["-w".as_ref(), side.as_ref(), "-h".as_ref(), side.as_ref(), svg.as_ref(), tmp.as_ref()]),
    ];
    for (tool, args) in attempts {
        let ok = Command::new("nice")
            .args(["-n", "19", tool])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok && is_png(&tmp) && std::fs::rename(&tmp, dst).is_ok() {
            return true;
        }
        let _ = std::fs::remove_file(&tmp);
    }
    false
}

/// What one pass found.
#[derive(Default)]
pub struct Pass {
    /// icon name -> PNG file that exists now
    pub files: HashMap<String, String>,
    /// icon name -> where it was found (for `lume-launcherd icons`)
    pub sources: HashMap<String, Source>,
    pub rendered: usize,
    pub failed: usize,
}

/// Resolves every name under `theme`. With `write`, the SVGs that have no
/// raster yet are rendered and the rasters nothing points at any more are
/// removed; without it, only what already exists is reported.
pub fn pass(theme: &str, names: &[String], bases: Vec<PathBuf>, cache: &Path, write: bool) -> Pass {
    let mut out = Pass::default();
    if theme.is_empty() {
        return out;
    }
    let mut lookup = Lookup::new(bases);
    let mut wanted: HashSet<PathBuf> = HashSet::new();
    for name in names {
        if out.sources.contains_key(name) {
            continue;
        }
        let Some(src) = lookup.find(theme, name) else { continue };
        let png = png_for(&src, cache);
        if src.svg {
            wanted.insert(png.clone());
            if !png.is_file() {
                if !write {
                    out.sources.insert(name.clone(), src);
                    continue;
                }
                if render(&src.path, &png) {
                    out.rendered += 1;
                } else {
                    out.failed += 1;
                    out.sources.insert(name.clone(), src);
                    continue;
                }
            }
        }
        out.files.insert(name.clone(), png.to_string_lossy().into_owned());
        out.sources.insert(name.clone(), src);
    }
    if write && !out.sources.is_empty() {
        // Rasters of icons that changed or are gone (never on a pass that
        // resolved nothing: that is a missing theme, not a cleanup).
        if let Ok(rd) = std::fs::read_dir(cache) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "png") && !wanted.contains(&p) {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG_1X1: &[u8] = &[
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0, 1, 0, 0, 0,
        1, 8, 6, 0, 0, 0,
    ];

    fn png(width: u32) -> Vec<u8> {
        let mut v = PNG_1X1.to_vec();
        v[16..20].copy_from_slice(&width.to_be_bytes());
        v
    }

    struct Tree(PathBuf);
    impl Tree {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lume-icons-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tree(dir)
        }
        fn put(&self, rel: &str, bytes: &[u8]) -> PathBuf {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            p
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn themes(t: &Tree) {
        t.put(
            "icons/over/index.theme",
            b"[Icon Theme]\nName=over\nInherits=base\nDirectories=apps/scalable\n\n[apps/scalable]\nSize=256\nMinSize=8\nMaxSize=1024\nType=Scalable\n",
        );
        t.put(
            "icons/base/index.theme",
            b"[Icon Theme]\nInherits=hicolor\nDirectories=apps/32,apps/scalable\nScaledDirectories=apps@2x/scalable\n\n[apps/32]\nSize=32\nType=Fixed\n\n[apps/scalable]\nSize=64\nMaxSize=512\nType=Scalable\n\n[apps@2x/scalable]\nSize=64\nScale=2\nMaxSize=512\nType=Scalable\n",
        );
        t.put(
            "icons/hicolor/index.theme",
            b"[Icon Theme]\nDirectories=48x48/apps,256x256/apps,scalable/apps\n\n[48x48/apps]\nSize=48\nType=Fixed\n\n[256x256/apps]\nSize=256\nType=Fixed\n\n[scalable/apps]\nSize=64\nMinSize=8\nMaxSize=512\nType=Scalable\n",
        );
    }

    fn lookup(t: &Tree) -> Lookup {
        Lookup::new(vec![t.0.join("icons")])
    }

    #[test]
    fn first_theme_of_the_chain_wins() {
        let t = Tree::new("chain");
        themes(&t);
        let over = t.put("icons/over/apps/scalable/firefox.png", &png(256));
        t.put("icons/base/apps/scalable/firefox.svg", b"<svg/>");
        let base = t.put("icons/base/apps/scalable/gimp.svg", b"<svg/>");
        let hi = t.put("icons/hicolor/256x256/apps/tool.png", &png(256));
        let mut l = lookup(&t);
        assert_eq!(l.find("over", "firefox"), Some(Source { path: over, svg: false }));
        assert_eq!(l.find("over", "gimp"), Some(Source { path: base, svg: true }));
        assert_eq!(l.find("over", "tool"), Some(Source { path: hi, svg: false }));
        assert_eq!(l.find("over", "missing"), None);
        // An absolute path is the shell's business, and so is no theme at all.
        assert_eq!(l.find("over", "/usr/share/x.png"), None);
        assert_eq!(l.find("", "gimp"), None);
    }

    #[test]
    fn the_scalable_art_beats_the_small_variant() {
        let t = Tree::new("pick");
        themes(&t);
        t.put("icons/base/apps/32/kget.svg", b"<svg/>");
        let art = t.put("icons/base/apps/scalable/kget.svg", b"<svg/>");
        t.put("icons/hicolor/48x48/apps/app.png", &png(48));
        let big = t.put("icons/hicolor/256x256/apps/app.png", &png(256));
        t.put("icons/hicolor/256x256/apps/both.png", &png(256));
        let svg = t.put("icons/hicolor/scalable/apps/both.svg", b"<svg/>");
        let mut l = lookup(&t);
        assert_eq!(l.find("base", "kget").unwrap().path, art);
        assert_eq!(l.find("base", "app").unwrap().path, big);
        assert_eq!(l.find("base", "both").unwrap().path, svg);
    }

    #[test]
    fn a_theme_always_falls_back_to_hicolor() {
        let t = Tree::new("hicolor");
        themes(&t);
        t.put("icons/lone/index.theme", b"[Icon Theme]\nDirectories=apps\n\n[apps]\nSize=48\n");
        let hi = t.put("icons/hicolor/48x48/apps/x.png", &png(48));
        assert_eq!(lookup(&t).find("lone", "x").unwrap().path, hi);
    }

    #[test]
    fn cache_name_follows_the_file() {
        let t = Tree::new("cache");
        let svg = t.put("a/icon one.svg", b"<svg/>");
        let cache = t.0.join("cache");
        let src = Source { path: svg.clone(), svg: true };
        let first = png_for(&src, &cache);
        assert_eq!(first, png_for(&src, &cache));
        assert!(first.file_name().unwrap().to_string_lossy().starts_with("icon_one."));
        std::fs::write(&svg, b"<svg></svg>").unwrap();
        assert_ne!(first, png_for(&src, &cache));
        // A PNG is handed out as it is.
        let p = t.put("a/b.png", &png(64));
        assert_eq!(png_for(&Source { path: p.clone(), svg: false }, &cache), p);
    }

    #[test]
    fn a_pass_reports_only_what_exists_and_prunes_the_rest() {
        let t = Tree::new("pass");
        themes(&t);
        let svg = t.put("icons/base/apps/scalable/gimp.svg", b"<svg/>");
        let direct = t.put("icons/hicolor/256x256/apps/tool.png", &png(256));
        let cache = t.0.join("cache");
        let names = vec!["gimp".to_string(), "tool".to_string(), "nope".to_string()];
        let bases = vec![t.0.join("icons")];

        let cold = pass("base", &names, bases.clone(), &cache, false);
        assert_eq!(cold.files.get("tool"), Some(&direct.to_string_lossy().into_owned()));
        assert!(!cold.files.contains_key("gimp"), "no raster yet");
        assert_eq!(cold.sources.get("gimp"), Some(&Source { path: svg.clone(), svg: true }));
        assert!(!cold.sources.contains_key("nope"));

        // A raster in place is reported, a stale one is removed by a writing pass.
        let raster = png_for(&Source { path: svg, svg: true }, &cache);
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(&raster, png(256)).unwrap();
        let stale = cache.join("old.0000000000000000.png");
        std::fs::write(&stale, png(256)).unwrap();
        let warm = pass("base", &names, bases, &cache, true);
        assert_eq!(warm.files.get("gimp"), Some(&raster.to_string_lossy().into_owned()));
        assert_eq!(warm.rendered, 0);
        assert!(raster.is_file() && !stale.exists());
    }
}
