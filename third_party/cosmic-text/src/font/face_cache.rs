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

const HEADER: &str = "cosmic-text faces 1";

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
                files: HashMap::new(),
                seen: HashSet::new(),
                dirty: false,
            },
        }
    }

    /// The cache kept in `path`.
    pub(crate) fn at(path: PathBuf) -> Self {
        let files = fs::read_to_string(&path)
            .ok()
            .and_then(|text| parse(&text))
            .unwrap_or_default();
        Self {
            path: Some(path),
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
        let mut text = String::with_capacity(self.files.len() * 160);
        text.push_str(HEADER);
        text.push('\n');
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

/// None: not a cache of this kind, or broken; read every font again.
fn parse(text: &str) -> Option<HashMap<PathBuf, Entry>> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return None;
    }
    let mut files = HashMap::new();
    let mut current: Option<(PathBuf, Entry)> = None;
    for line in lines {
        let mut it = line.split('\t');
        match it.next()? {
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
    Some(files)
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

// fontdb 0.23's `load_fontconfig`, the same files read in the same order.
fn load_fontconfig(db: &mut Database, cache: &mut Cache) -> bool {
    let mut fontconfig = fontconfig_parser::FontConfig::default();
    let home = std::env::var("HOME");

    if let Ok(ref config_file) = std::env::var("FONTCONFIG_FILE") {
        let _ = fontconfig.merge_config(Path::new(config_file));
    } else {
        let xdg_config_home = if let Ok(val) = std::env::var("XDG_CONFIG_HOME") {
            Some(val.into())
        } else if let Ok(ref home) = home {
            Some(Path::new(home).join(".config"))
        } else {
            None
        };

        let read_global = match xdg_config_home {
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
            match alias.to_lowercase().as_str() {
                "serif" => db.set_serif_family(name),
                "sans-serif" => db.set_sans_serif_family(name),
                "sans serif" => db.set_sans_serif_family(name),
                "monospace" => db.set_monospace_family(name),
                "cursive" => db.set_cursive_family(name),
                "fantasy" => db.set_fantasy_family(name),
                _ => {}
            }
        }
    }

    if fontconfig.dirs.is_empty() {
        return false;
    }

    let mut seen = HashSet::new();
    for dir in fontconfig.dirs {
        let path = if dir.path.starts_with("~") {
            if let Ok(ref home) = home {
                Path::new(home).join(dir.path.strip_prefix("~").unwrap())
            } else {
                continue;
            }
        } else {
            dir.path
        };
        walk(db, cache, &path, &mut seen);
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
}
