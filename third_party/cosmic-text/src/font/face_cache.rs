//! The system's fonts, loaded as `fontdb::Database::load_system_fonts` loads
//! them on Linux (fontconfig's directories, walked the same way, in the same
//! order), with each file's faces kept on disk between runs
//! (`$XDG_CACHE_HOME/cosmic-text/faces`). Reading 1500 files for their names
//! took ~30 ms at every app's start; a file with the same modification time
//! and size since is taken from here, which costs its `stat`.
//!
//! Each file is a line `F secs nanos size path`, followed by one line per
//! face: `P index style weight stretch monospaced postscript (lang family)*`,
//! tab separated, `lang` a Windows language id in hex or `-`. A file whose
//! names hold a tab or a line break is never kept, nor one with no face.
//! Written whole to a file of its own and renamed over.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use fontdb::{Database, FaceInfo, Language, Source, Stretch, Style, Weight, ID};

const HEADER: &str = "cosmic-text faces 2";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Stamp {
    secs: u64,
    nanos: u32,
    size: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let since = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            secs: since.as_secs(),
            nanos: since.subsec_nanos(),
            size: meta.len(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WatchStamp {
    Missing,
    Present {
        secs: u64,
        nanos: u32,
        size: u64,
        ino: u64,
    },
}

impl WatchStamp {
    fn of(path: &Path) -> Self {
        let Ok(meta) = fs::metadata(path) else {
            return Self::Missing;
        };
        let Ok(since) = meta
            .modified()
            .and_then(|t| t.duration_since(UNIX_EPOCH).map_err(std::io::Error::other))
        else {
            return Self::Missing;
        };
        #[cfg(unix)]
        let ino = {
            use std::os::unix::fs::MetadataExt;
            meta.ino()
        };
        #[cfg(not(unix))]
        let ino = 0;
        Self::Present {
            secs: since.as_secs(),
            nanos: since.subsec_nanos(),
            size: meta.len(),
            ino,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct FontconfigEnv {
    file: Option<String>,
    path: Option<String>,
    xdg_config_home: Option<String>,
    xdg_data_home: Option<String>,
    home: Option<String>,
}

impl FontconfigEnv {
    fn current() -> Self {
        Self {
            file: std::env::var("FONTCONFIG_FILE").ok(),
            path: std::env::var("FONTCONFIG_PATH").ok(),
            xdg_config_home: std::env::var("XDG_CONFIG_HOME").ok(),
            xdg_data_home: std::env::var("XDG_DATA_HOME").ok(),
            home: std::env::var("HOME").ok(),
        }
    }

    fn xdg_config_dir(&self) -> Option<PathBuf> {
        if let Some(ref val) = self.xdg_config_home {
            Some(PathBuf::from(val))
        } else {
            self.home
                .as_deref()
                .map(|h| Path::new(h).join(".config"))
        }
    }

    fn storable(&self) -> bool {
        [
            self.file.as_deref(),
            self.path.as_deref(),
            self.xdg_config_home.as_deref(),
            self.xdg_data_home.as_deref(),
            self.home.as_deref(),
        ]
        .into_iter()
        .flatten()
        .all(clean)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FontconfigCache {
    env: FontconfigEnv,
    watches: Vec<(PathBuf, WatchStamp)>,
    aliases: Vec<(String, String)>,
    dirs: Vec<PathBuf>,
}

impl FontconfigCache {
    fn is_valid(&self, current_env: &FontconfigEnv) -> bool {
        self.env == *current_env
            && !self.dirs.is_empty()
            && self
                .watches
                .iter()
                .all(|(path, stamp)| WatchStamp::of(path) == *stamp)
    }

    fn storable(&self) -> bool {
        self.env.storable()
            && self
                .watches
                .iter()
                .all(|(p, _)| p.to_str().is_some_and(clean))
            && self
                .aliases
                .iter()
                .all(|(k, v)| clean(k) && clean(v))
            && self
                .dirs
                .iter()
                .all(|p| p.to_str().is_some_and(clean))
    }
}

/// What `FaceInfo` holds besides its id and source.
#[derive(Clone, Debug, PartialEq)]
struct Face {
    index: u32,
    families: Vec<(String, Language)>,
    post_script_name: String,
    style: Style,
    weight: u16,
    stretch: Stretch,
    monospaced: bool,
}

impl Face {
    fn of(info: &FaceInfo) -> Self {
        Self {
            index: info.index,
            families: info.families.clone(),
            post_script_name: info.post_script_name.clone(),
            style: info.style,
            weight: info.weight.0,
            stretch: info.stretch,
            monospaced: info.monospaced,
        }
    }

    fn info(&self, path: &Path) -> FaceInfo {
        FaceInfo {
            id: ID::dummy(),
            source: Source::File(path.to_path_buf()),
            index: self.index,
            families: self.families.clone(),
            post_script_name: self.post_script_name.clone(),
            style: self.style,
            weight: Weight(self.weight),
            stretch: self.stretch,
            monospaced: self.monospaced,
        }
    }
}

struct Entry {
    stamp: Stamp,
    faces: Vec<Face>,
}

pub(crate) struct Cache {
    /// None: nothing read from or written to disk.
    path: Option<PathBuf>,
    fontconfig: Option<FontconfigCache>,
    files: HashMap<PathBuf, Entry>,
    /// The files met in this walk.
    seen: HashSet<PathBuf>,
    dirty: bool,
}

impl Cache {
    /// The user's cache.
    pub(crate) fn user() -> Self {
        let dir = std::env::var_os("XDG_CACHE_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
        match dir {
            Some(dir) => Self::at(dir.join("cosmic-text").join("faces")),
            None => Self {
                path: None,
                fontconfig: None,
                files: HashMap::new(),
                seen: HashSet::new(),
                dirty: false,
            },
        }
    }

    /// The cache kept in `path`.
    pub(crate) fn at(path: PathBuf) -> Self {
        let (fontconfig, files) = fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse(&text))
            .unwrap_or_else(|| (None, HashMap::new()));
        Self {
            path: Some(path),
            fontconfig,
            files,
            seen: HashSet::new(),
            dirty: false,
        }
    }

    /// `path`'s faces into `db`: kept ones, or read from it and kept.
    fn load_file(&mut self, db: &mut Database, path: &Path) {
        let Some(stamp) = self.path.as_ref().and_then(|_| Stamp::of(path)) else {
            if let Err(e) = db.load_font_file(path) {
                log::warn!("Failed to load '{}' cause {}.", path.display(), e);
            }
            return;
        };
        self.seen.insert(path.to_path_buf());
        if let Some(entry) = self.files.get(path) {
            if entry.stamp == stamp {
                for face in &entry.faces {
                    db.push_face_info(face.info(path));
                }
                return;
            }
        }
        // As `load_font_file`: the same source, the faces in its order.
        let ids = db.load_font_source(Source::File(path.to_path_buf()));
        if ids.is_empty() {
            log::warn!("Failed to load '{}'.", path.display());
        }
        let faces: Vec<Face> = ids
            .iter()
            .filter_map(|id| db.face(*id))
            .map(Face::of)
            .collect();
        if faces.is_empty() || !faces.iter().all(storable) {
            self.files.remove(path);
        } else {
            self.files
                .insert(path.to_path_buf(), Entry { stamp, faces });
        }
        self.dirty = true;
    }

    /// Writes it out if anything was read anew or is gone.
    pub(crate) fn save(&mut self) {
        let before = self.files.len();
        self.files.retain(|path, _| self.seen.contains(path));
        if !self.dirty && self.files.len() == before {
            return;
        }
        self.dirty = false;
        let Some(path) = &self.path else { return };
        let mut text = String::with_capacity(self.files.len() * 160 + 4096);
        text.push_str(HEADER);
        text.push('\n');
        if let Some(fc) = self.fontconfig.as_ref().filter(|fc| fc.storable()) {
            let enc = |opt: &Option<String>| match opt {
                Some(s) => format!("={s}"),
                None => "-".to_string(),
            };
            text.push_str(&format!(
                "E\t{}\t{}\t{}\t{}\t{}\n",
                enc(&fc.env.file),
                enc(&fc.env.path),
                enc(&fc.env.xdg_config_home),
                enc(&fc.env.xdg_data_home),
                enc(&fc.env.home),
            ));
            for (wpath, stamp) in &fc.watches {
                if let Some(name) = wpath.to_str() {
                    match stamp {
                        WatchStamp::Missing => text.push_str(&format!("W\t-\t0\t0\t0\t{name}\n")),
                        WatchStamp::Present {
                            secs,
                            nanos,
                            size,
                            ino,
                        } => text.push_str(&format!("W\t{secs}\t{nanos}\t{size}\t{ino}\t{name}\n")),
                    }
                }
            }
            for (alias, family) in &fc.aliases {
                text.push_str(&format!("A\t{alias}\t{family}\n"));
            }
            for dir in &fc.dirs {
                if let Some(name) = dir.to_str() {
                    text.push_str(&format!("D\t{name}\n"));
                }
            }
        }
        for (file, entry) in &self.files {
            let Some(name) = file.to_str().filter(|n| clean(n)) else {
                continue;
            };
            let Stamp { secs, nanos, size } = entry.stamp;
            text.push_str(&format!("F\t{secs}\t{nanos}\t{size}\t{name}\n"));
            for face in &entry.faces {
                let style = match face.style {
                    Style::Normal => 0,
                    Style::Italic => 1,
                    Style::Oblique => 2,
                };
                text.push_str(&format!(
                    "P\t{}\t{style}\t{}\t{}\t{}\t{}",
                    face.index,
                    face.weight,
                    face.stretch.to_number(),
                    u8::from(face.monospaced),
                    face.post_script_name
                ));
                for (family, language) in &face.families {
                    match language_id(*language) {
                        Some(id) => text.push_str(&format!("\t{id:x}\t{family}")),
                        None => text.push_str(&format!("\t-\t{family}")),
                    }
                }
                text.push('\n');
            }
        }
        if let Err(e) = write(path, &text) {
            log::debug!("font faces cache {}: {e}", path.display());
        }
    }
}

fn clean(s: &str) -> bool {
    !s.contains(['\t', '\n', '\r'])
}

/// A face whose names fit the format, every language among those it knows.
fn storable(face: &Face) -> bool {
    clean(&face.post_script_name)
        && face.families.iter().all(|(family, language)| {
            clean(family) && (*language == Language::Unknown || language_id(*language).is_some())
        })
}

/// A Windows language id's language (as ttf-parser reads a name record).
fn language(id: u16) -> Language {
    ttf_parser::name::Name {
        platform_id: ttf_parser::PlatformId::Windows,
        encoding_id: 1,
        language_id: id,
        name_id: 0,
        name: &[],
    }
    .language()
}

/// The Windows language id of `language`; None for `Unknown`.
fn language_id(wanted: Language) -> Option<u16> {
    if wanted == Language::Unknown {
        return None;
    }
    if wanted == Language::English_UnitedStates {
        return Some(0x0409);
    }
    // Only when a file is read anew: every id once, the first of each.
    static IDS: OnceLock<Vec<(Language, u16)>> = OnceLock::new();
    IDS.get_or_init(|| {
        let mut ids: Vec<(Language, u16)> = Vec::new();
        for id in 0..=u16::MAX {
            let l = language(id);
            if l != Language::Unknown && !ids.iter().any(|(k, _)| *k == l) {
                ids.push((l, id));
            }
        }
        ids
    })
    .iter()
    .find(|(l, _)| *l == wanted)
    .map(|(_, id)| *id)
}

fn stretch(n: u16) -> Option<Stretch> {
    Some(match n {
        1 => Stretch::UltraCondensed,
        2 => Stretch::ExtraCondensed,
        3 => Stretch::Condensed,
        4 => Stretch::SemiCondensed,
        5 => Stretch::Normal,
        6 => Stretch::SemiExpanded,
        7 => Stretch::Expanded,
        8 => Stretch::ExtraExpanded,
        9 => Stretch::UltraExpanded,
        _ => return None,
    })
}

fn parse_env_field(field: &str) -> Option<Option<String>> {
    if field == "-" {
        Some(None)
    } else {
        field.strip_prefix('=').map(|s| Some(s.to_string()))
    }
}

/// None: not a cache of this kind, or broken; read every font again.
fn parse(text: &str) -> Option<(Option<FontconfigCache>, HashMap<PathBuf, Entry>)> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return None;
    }
    let mut fc_env: Option<FontconfigEnv> = None;
    let mut fc_watches: Vec<(PathBuf, WatchStamp)> = Vec::new();
    let mut fc_aliases: Vec<(String, String)> = Vec::new();
    let mut fc_dirs: Vec<PathBuf> = Vec::new();
    let mut files = HashMap::new();
    let mut current: Option<(PathBuf, Entry)> = None;
    for line in lines {
        let mut it = line.split('\t');
        match it.next()? {
            "E" => {
                fc_env = Some(FontconfigEnv {
                    file: parse_env_field(it.next()?)?,
                    path: parse_env_field(it.next()?)?,
                    xdg_config_home: parse_env_field(it.next()?)?,
                    xdg_data_home: parse_env_field(it.next()?)?,
                    home: parse_env_field(it.next()?)?,
                });
            }
            "W" => {
                let first = it.next()?;
                let nanos: u32 = it.next()?.parse().ok()?;
                let size: u64 = it.next()?.parse().ok()?;
                let ino: u64 = it.next()?.parse().ok()?;
                let path = PathBuf::from(it.next()?);
                let stamp = if first == "-" {
                    WatchStamp::Missing
                } else {
                    WatchStamp::Present {
                        secs: first.parse().ok()?,
                        nanos,
                        size,
                        ino,
                    }
                };
                fc_watches.push((path, stamp));
            }
            "A" => {
                let alias = it.next()?.to_string();
                let family = it.next()?.to_string();
                fc_aliases.push((alias, family));
            }
            "D" => {
                fc_dirs.push(PathBuf::from(it.next()?));
            }
            "F" => {
                if let Some((path, entry)) = current.take() {
                    files.insert(path, entry);
                }
                let stamp = Stamp {
                    secs: it.next()?.parse().ok()?,
                    nanos: it.next()?.parse().ok()?,
                    size: it.next()?.parse().ok()?,
                };
                current = Some((
                    PathBuf::from(it.next()?),
                    Entry {
                        stamp,
                        faces: Vec::new(),
                    },
                ));
            }
            "P" => {
                let index = it.next()?.parse().ok()?;
                let style = match it.next()? {
                    "0" => Style::Normal,
                    "1" => Style::Italic,
                    "2" => Style::Oblique,
                    _ => return None,
                };
                let weight = it.next()?.parse().ok()?;
                let stretch = stretch(it.next()?.parse().ok()?)?;
                let monospaced = it.next()? == "1";
                let post_script_name = it.next()?.to_string();
                let mut families = Vec::new();
                while let Some(id) = it.next() {
                    let language = match id {
                        "-" => Language::Unknown,
                        id => language(u16::from_str_radix(id, 16).ok()?),
                    };
                    families.push((it.next()?.to_string(), language));
                }
                current.as_mut()?.1.faces.push(Face {
                    index,
                    families,
                    post_script_name,
                    style,
                    weight,
                    stretch,
                    monospaced,
                });
            }
            _ => return None,
        }
    }
    if let Some((path, entry)) = current {
        files.insert(path, entry);
    }
    let fontconfig = fc_env.map(|env| FontconfigCache {
        env,
        watches: fc_watches,
        aliases: fc_aliases,
        dirs: fc_dirs,
    });
    Some((fontconfig, files))
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(text.as_bytes())?;
    drop(file);
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// `Database::load_system_fonts`, on Linux with fontconfig, through `cache`.
pub(crate) fn load_system_fonts(db: &mut Database, cache: &mut Cache) {
    if !load_fontconfig(db, cache) {
        log::warn!("Fallback to loading from known font dir paths.");
        let mut seen = HashSet::new();
        walk(db, cache, Path::new("/usr/share/fonts/"), &mut seen);
        walk(db, cache, Path::new("/usr/local/share/fonts/"), &mut seen);
        if let Ok(ref home) = std::env::var("HOME") {
            let home = Path::new(home);
            walk(db, cache, &home.join(".fonts"), &mut seen);
            walk(db, cache, &home.join(".local/share/fonts"), &mut seen);
        }
    }
    cache.save();
}

fn apply_aliases(db: &mut Database, aliases: &[(String, String)]) {
    for (alias, name) in aliases {
        match alias.as_str() {
            "serif" => db.set_serif_family(name),
            "sans-serif" | "sans serif" => db.set_sans_serif_family(name),
            "monospace" => db.set_monospace_family(name),
            "cursive" => db.set_cursive_family(name),
            "fantasy" => db.set_fantasy_family(name),
            _ => {}
        }
    }
}

fn strip_xml_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn extract_include_tags(xml: &str) -> Vec<(Option<String>, String)> {
    let cleaned = strip_xml_comments(xml);
    let mut out = Vec::new();
    let mut rest = cleaned.as_str();
    while let Some(pos) = rest.find("<include") {
        let after_tag = &rest[pos + "<include".len()..];
        let Some(first_ch) = after_tag.chars().next() else {
            break;
        };
        if !first_ch.is_whitespace() && first_ch != '>' {
            rest = after_tag;
            continue;
        }
        let Some(gt) = after_tag.find('>') else {
            break;
        };
        let attrs = &after_tag[..gt];
        let body_start = &after_tag[gt + 1..];
        let Some(end) = body_start.find("</include>") else {
            rest = body_start;
            continue;
        };
        let target = body_start[..end].trim().to_string();
        let prefix = attrs
            .find("prefix=")
            .and_then(|i| {
                let v = &attrs[i + "prefix=".len()..];
                let quote = v.chars().next().filter(|&c| c == '"' || c == '\'')?;
                let inner = &v[1..];
                let qend = inner.find(quote)?;
                Some(inner[..qend].to_string())
            });
        if !target.is_empty() {
            out.push((prefix, target));
        }
        rest = &body_start[end + "</include>".len()..];
    }
    out
}

fn watch_config_path(
    path: &Path,
    env: &FontconfigEnv,
    watches: &mut Vec<(PathBuf, WatchStamp)>,
    visited: &mut HashSet<PathBuf>,
) {
    if !visited.insert(path.to_path_buf()) {
        return;
    }
    let stamp = WatchStamp::of(path);
    watches.push((path.to_path_buf(), stamp));
    if stamp == WatchStamp::Missing {
        return;
    }
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.is_dir() {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".conf"))
            })
            .collect();
        children.sort();
        for child in children {
            watch_config_path(&child, env, watches, visited);
        }
    } else if meta.is_file() {
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let fc_base = env
            .path
            .as_deref()
            .and_then(|p| p.split(':').find(|s| !s.is_empty()))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/etc/fonts"));
        for (prefix, target) in extract_include_tags(&text) {
            let mut candidates: Vec<PathBuf> = Vec::new();
            match prefix.as_deref() {
                Some("xdg") => {
                    if let Some(xdg) = env.xdg_config_dir() {
                        candidates.push(xdg.join(&target));
                    }
                }
                Some("relative") => {
                    let base = path.parent().unwrap_or_else(|| Path::new("/"));
                    candidates.push(base.join(&target));
                }
                _ => {
                    if let Some(rest) = target.strip_prefix('~') {
                        if let Some(ref home) = env.home {
                            candidates.push(Path::new(home).join(rest.trim_start_matches('/')));
                        }
                    } else if Path::new(&target).is_absolute() {
                        candidates.push(PathBuf::from(&target));
                    } else {
                        let base_cand = fc_base.join(&target);
                        candidates.push(base_cand.clone());
                        if let Some(parent) = path.parent() {
                            let rel_cand = parent.join(&target);
                            if rel_cand != base_cand {
                                candidates.push(rel_cand);
                            }
                        }
                    }
                }
            }
            for cand in candidates {
                watch_config_path(&cand, env, watches, visited);
            }
        }
    }
}

fn collect_fontconfig_watches(env: &FontconfigEnv) -> Vec<(PathBuf, WatchStamp)> {
    let mut watches = Vec::new();
    let mut visited = HashSet::new();
    if let Some(ref config_file) = env.file {
        watch_config_path(Path::new(config_file), env, &mut watches, &mut visited);
    } else {
        if let Some(xdg) = env.xdg_config_dir() {
            watch_config_path(
                &xdg.join("fontconfig/fonts.conf"),
                env,
                &mut watches,
                &mut visited,
            );
        }
        watch_config_path(
            Path::new("/etc/fonts/local.conf"),
            env,
            &mut watches,
            &mut visited,
        );
        watch_config_path(
            Path::new("/etc/fonts/fonts.conf"),
            env,
            &mut watches,
            &mut visited,
        );
    }
    watches
}

// fontdb 0.23's `load_fontconfig`, the same files read in the same order,
// with resolved dirs and aliases kept in the cache header until any watched
// fontconfig file/directory or environment variable changes.
fn load_fontconfig(db: &mut Database, cache: &mut Cache) -> bool {
    let env = FontconfigEnv::current();

    if let Some(fc) = cache
        .fontconfig
        .as_ref()
        .filter(|fc| fc.is_valid(&env))
        .cloned()
    {
        apply_aliases(db, &fc.aliases);
        let mut seen = HashSet::new();
        for dir in &fc.dirs {
            walk(db, cache, dir, &mut seen);
        }
        return true;
    }

    let mut fontconfig = fontconfig_parser::FontConfig::default();

    if let Some(ref config_file) = env.file {
        let _ = fontconfig.merge_config(Path::new(config_file));
    } else {
        let read_global = match env.xdg_config_dir() {
            Some(p) => fontconfig
                .merge_config(&p.join("fontconfig/fonts.conf"))
                .is_err(),
            None => true,
        };

        if read_global {
            let _ = fontconfig.merge_config(Path::new("/etc/fonts/local.conf"));
        }
        let _ = fontconfig.merge_config(Path::new("/etc/fonts/fonts.conf"));
    }

    let mut aliases: Vec<(String, String)> = Vec::new();
    for fontconfig_parser::Alias {
        alias,
        default,
        prefer,
        accept,
    } in fontconfig.aliases
    {
        let name = prefer
            .first()
            .or_else(|| accept.first())
            .or_else(|| default.first());

        if let Some(name) = name {
            let key = alias.to_lowercase();
            let canonical = match key.as_str() {
                "serif" => "serif",
                "sans-serif" | "sans serif" => "sans-serif",
                "monospace" => "monospace",
                "cursive" => "cursive",
                "fantasy" => "fantasy",
                _ => continue,
            };
            if let Some(slot) = aliases.iter_mut().find(|(k, _)| k == canonical) {
                slot.1 = name.clone();
            } else {
                aliases.push((canonical.to_string(), name.clone()));
            }
        }
    }

    apply_aliases(db, &aliases);

    if fontconfig.dirs.is_empty() {
        cache.fontconfig = None;
        return false;
    }

    let mut dirs = Vec::with_capacity(fontconfig.dirs.len());
    for dir in fontconfig.dirs {
        let path = if dir.path.starts_with("~") {
            if let Some(ref home) = env.home {
                Path::new(home).join(dir.path.strip_prefix("~").unwrap())
            } else {
                continue;
            }
        } else {
            dir.path
        };
        dirs.push(path);
    }

    if cache.path.is_some() {
        let watches = collect_fontconfig_watches(&env);
        let next_fc = FontconfigCache {
            env,
            watches,
            aliases,
            dirs: dirs.clone(),
        };
        if next_fc.storable() {
            cache.fontconfig = Some(next_fc);
            cache.dirty = true;
        } else {
            cache.fontconfig = None;
        }
    }

    let mut seen = HashSet::new();
    for path in &dirs {
        walk(db, cache, path, &mut seen);
    }

    true
}

// fontdb 0.23's `canonicalize`.
fn canonicalize(
    db: &Database,
    path: PathBuf,
    entry: fs::DirEntry,
    seen: &mut HashSet<PathBuf>,
) -> Option<(PathBuf, fs::FileType)> {
    let file_type = entry.file_type().ok()?;
    if !file_type.is_symlink() {
        if !seen.is_empty() {
            if seen.contains(&path) {
                return None;
            }
            seen.insert(path.clone());
        }

        return Some((path, file_type));
    }

    if seen.is_empty() && file_type.is_dir() {
        seen.reserve(8192 / std::mem::size_of::<PathBuf>());

        for info in db.faces() {
            let path = match &info.source {
                Source::Binary(_) => continue,
                Source::File(path) => path.to_path_buf(),
                Source::SharedFile(path, _) => path.to_path_buf(),
            };
            seen.insert(path);
        }
    }

    let stat = fs::metadata(&path).ok()?;
    if stat.is_symlink() {
        return None;
    }

    let canon = fs::canonicalize(path).ok()?;
    if seen.contains(&canon) {
        return None;
    }
    seen.insert(canon.clone());
    Some((canon, stat.file_type()))
}

// fontdb 0.23's `load_fonts_dir_impl`, each file through the cache.
fn walk(db: &mut Database, cache: &mut Cache, dir: &Path, seen: &mut HashSet<PathBuf>) {
    let fonts_dir = match fs::read_dir(dir) {
        Ok(dir) => dir,
        Err(_) => return,
    };

    for entry in fonts_dir.flatten() {
        let (path, file_type) = match canonicalize(db, entry.path(), entry, seen) {
            Some(v) => v,
            None => continue,
        };

        if file_type.is_file() {
            match path.extension().and_then(|e| e.to_str()) {
                #[rustfmt::skip] // keep extensions match as is
                Some("ttf") | Some("ttc") | Some("TTF") | Some("TTC") |
                Some("otf") | Some("otc") | Some("OTF") | Some("OTC") => {
                    cache.load_file(db, &path);
                }
                _ => {}
            }
        } else if file_type.is_dir() {
            walk(db, cache, &path, seen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faces(db: &Database) -> Vec<(Option<PathBuf>, Face)> {
        db.faces()
            .map(|f| {
                let path = match &f.source {
                    Source::File(p) => Some(p.clone()),
                    _ => None,
                };
                (path, Face::of(f))
            })
            .collect()
    }

    fn aliases(db: &Database) -> Vec<String> {
        use fontdb::Family;
        [
            Family::Serif,
            Family::SansSerif,
            Family::Monospace,
            Family::Cursive,
            Family::Fantasy,
        ]
        .iter()
        .map(|f| db.family_name(f).to_string())
        .collect()
    }

    #[test]
    fn the_same_faces_as_fontdb_read_or_kept() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut plain = Database::new();
        plain.load_system_fonts();
        assert!(
            plain.len() > 0,
            "no system fonts here: the test proves nothing"
        );

        let dir = std::env::temp_dir().join(format!("cosmic-text-faces-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache_path = dir.join("faces");
        // Read, then kept: the same each time.
        for round in 0..2 {
            let mut db = Database::new();
            let mut cache = Cache::at(cache_path.clone());
            if round == 1 {
                assert!(!cache.files.is_empty(), "nothing was kept");
            }
            load_system_fonts(&mut db, &mut cache);
            assert_eq!(faces(&db), faces(&plain), "round {round}");
            assert_eq!(aliases(&db), aliases(&plain), "round {round}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn languages_go_and_come_back() {
        for id in [0x0409, 0x0411, 0x0804, 0x0404, 0x0c04, 0x0412, 0x0407] {
            let l = language(id);
            assert_ne!(l, Language::Unknown, "{id:x}");
            assert_eq!(language(language_id(l).unwrap()), l, "{id:x}");
        }
        assert_eq!(language_id(Language::Unknown), None);
    }

    #[test]
    #[ignore = "reads fonts/Inter and fonts/NotoSans of upstream, which are not in this repository"]
    fn a_changed_file_is_read_again() {
        let dir = std::env::temp_dir().join(format!("cosmic-text-faces-ch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let font = dir.join("Inter.ttf");
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/Inter-Regular.ttf"),
            &font,
        )
        .unwrap();
        let cache_path = dir.join("faces");

        let mut cache = Cache::at(cache_path.clone());
        let mut db = Database::new();
        cache.load_file(&mut db, &font);
        cache.save();
        assert_eq!(db.len(), 1);

        // Kept: a broken file under the same stamp would still give it.
        let mut cache = Cache::at(cache_path.clone());
        assert_eq!(cache.files.len(), 1);
        let kept = cache.files.values().next().unwrap().faces.clone();
        assert_eq!(
            kept[0].post_script_name,
            Face::of(db.faces().next().unwrap()).post_script_name
        );

        // Another font in its place: read again.
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/NotoSans-Regular.ttf"),
            &font,
        )
        .unwrap();
        let mut db = Database::new();
        cache.load_file(&mut db, &font);
        assert!(db.faces().next().unwrap().families[0]
            .0
            .starts_with("Noto Sans"));
        let _ = fs::remove_dir_all(&dir);
    }

    struct EnvGuard {
        key: &'static str,
        prev: Option<std::ffi::OsString>,
    }

    impl EnvGuard {
        fn set(key: &'static str, val: &Path) -> Self {
            let prev = std::env::var_os(key);
            std::env::set_var(key, val);
            Self { key, prev }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn fontconfig_cache_detects_new_deleted_fonts_and_conf_changes() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        // Pick two distinct real system .ttf files so the test is self-contained
        // without relying on vendored font fixtures.
        let mut sys = Database::new();
        sys.load_system_fonts();
        let mut sample_fonts: Vec<(PathBuf, String)> = Vec::new();
        for face in sys.faces() {
            let Source::File(p) = &face.source else {
                continue;
            };
            if p.extension().and_then(|e| e.to_str()) != Some("ttf") {
                continue;
            }
            let Some((fam, _)) = face.families.first() else {
                continue;
            };
            if sample_fonts
                .iter()
                .all(|(sp, sf)| sp != p && sf != fam)
            {
                sample_fonts.push((p.clone(), fam.clone()));
                if sample_fonts.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(
            sample_fonts.len(),
            2,
            "need at least two system .ttf files with distinct families"
        );
        let (src_font1, fam1) = &sample_fonts[0];
        let (src_font2, fam2) = &sample_fonts[1];

        let root = std::env::temp_dir().join(format!(
            "cosmic-text-fc-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let dir1 = root.join("fonts1");
        let dir2 = root.join("fonts2");
        let conf_d = root.join("conf.d");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();
        fs::create_dir_all(&conf_d).unwrap();

        let font1_dst = dir1.join("font1.ttf");
        let font2_dst = dir1.join("font2.ttf");
        let dir2_font = dir2.join("font1_copy.ttf");
        fs::copy(src_font1, &font1_dst).unwrap();

        let conf = root.join("fonts.conf");
        let write_conf = |alias: &str, include_dir2: bool| {
            let extra = if include_dir2 {
                format!("<dir>{}</dir>", dir2.display())
            } else {
                String::new()
            };
            let xml = format!(
                r#"<?xml version="1.0"?>
<fontconfig>
  <dir>{}</dir>
  {extra}
  <alias>
    <family>sans-serif</family>
    <prefer><family>{alias}</family></prefer>
  </alias>
  <include ignore_missing="yes" prefix="relative">conf.d</include>
</fontconfig>
"#,
                dir1.display()
            );
            // Atomic rename guarantees a fresh inode + mtime even inside one fs tick.
            let tmp = root.join("fonts.conf.tmp");
            fs::write(&tmp, xml).unwrap();
            fs::rename(&tmp, &conf).unwrap();
        };

        write_conf(fam1, false);
        let _guard = EnvGuard::set("FONTCONFIG_FILE", &conf);
        let cache_path = root.join("faces");

        // Round 1 (cold): populates fontconfig header + font1.
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        load_system_fonts(&mut db, &mut cache);
        let n1 = db.len();
        assert!(n1 >= 1);
        assert_eq!(db.family_name(&fontdb::Family::SansSerif), fam1);

        // Round 2 (warm hit): header is valid and matches.
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        assert!(cache
            .fontconfig
            .as_ref()
            .is_some_and(|fc| fc.is_valid(&FontconfigEnv::current())));
        load_system_fonts(&mut db, &mut cache);
        assert_eq!(db.len(), n1);
        assert_eq!(db.family_name(&fontdb::Family::SansSerif), fam1);

        // Adding a new font file is noticed immediately.
        fs::copy(src_font2, &font2_dst).unwrap();
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        load_system_fonts(&mut db, &mut cache);
        let n12 = db.len();
        assert!(n12 > n1, "added font must be discovered ({n12} > {n1})");

        // Deleting a font file is noticed immediately.
        fs::remove_file(&font1_dst).unwrap();
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        load_system_fonts(&mut db, &mut cache);
        let n2 = db.len();
        assert!(n2 < n12 && n2 >= 1, "deleted font must disappear");
        assert!(db
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n == fam2)));
        assert!(!db
            .faces()
            .any(|f| f.families.iter().any(|(n, _)| n == fam1)));

        // Modifying fonts.conf (alias + new <dir>) invalidates the cached header.
        fs::copy(src_font1, &dir2_font).unwrap();
        write_conf(fam2, true);
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        assert!(
            !cache
                .fontconfig
                .as_ref()
                .unwrap()
                .is_valid(&FontconfigEnv::current()),
            "modified fonts.conf must invalidate fontconfig header"
        );
        load_system_fonts(&mut db, &mut cache);
        assert_eq!(db.family_name(&fontdb::Family::SansSerif), fam2);
        assert_eq!(db.len(), n12, "new <dir> in fonts.conf must be walked");

        // Adding a new snippet under included conf.d also invalidates the header.
        let dropin = conf_d.join("99-override.conf");
        fs::write(
            &dropin,
            r#"<?xml version="1.0"?>
<fontconfig>
  <alias>
    <family>monospace</family>
    <prefer><family>DejaVu Sans Mono</family></prefer>
  </alias>
</fontconfig>
"#,
        )
        .unwrap();
        let mut db = Database::new();
        let mut cache = Cache::at(cache_path.clone());
        load_system_fonts(&mut db, &mut cache);
        assert_eq!(
            db.family_name(&fontdb::Family::Monospace),
            "DejaVu Sans Mono",
            "new conf.d drop-in must invalidate fontconfig header"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
