// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the file or folder the user named, so that it opens without a click nobody can check.
//!
//! The name comes from what the user wrote or said, see [`is_named`]; a page and the model cannot
//! start a search alone. It looks only in the folders every user has, never at anything hidden, at
//! settings or at keys, and gives up after [`PATIENCE`]: a network disk that hangs holds one thread
//! and not the Dive. Only names and kinds of file leave here, and never what a file says.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

const PATIENCE: Duration = Duration::from_millis(300);
/// How many folders down from one of the roots.
const DEPTH: usize = 6;
/// More than the question shows, to say how many there are.
const MOST: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wanted {
    Folder,
    File,
    Either,
}

/// What a file is, by what it is and not by what its name says alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Folder,
    /// Of this mime type, and nothing in it runs.
    Document(&'static str),
    /// It runs, or nobody can tell that it does not.
    Program,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    changed: Option<SystemTime>,
    /// Device, inode, size, mode and the time of the last change of any kind.
    print: (u64, u64, u64, u32, i64, i64),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Search {
    /// What has that name, the last changed first. Empty: there is none.
    Done(Vec<Found>),
    /// The time was over before all was seen. Not the same as finding nothing.
    Unfinished,
}

/// Whether the user's own words have this name, as whole words.
pub(crate) fn is_named(asked: &str, name: &str) -> bool {
    let (asked, name) = (low(asked), low(name));
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    !name.is_empty()
        && asked.match_indices(&name).any(|(at, _)| edge(asked[..at].chars().next_back()) && edge(asked[at + name.len()..].chars().next()))
}

/// The folders to look in: the ones of `user-dirs.dirs`, or what they are called by default.
pub(crate) fn roots(home: &Path, user_dirs: Option<&str>) -> Vec<PathBuf> {
    const KEYS: [(&str, &str); 6] = [
        ("XDG_DOCUMENTS_DIR", "Documents"),
        ("XDG_DOWNLOAD_DIR", "Downloads"),
        ("XDG_DESKTOP_DIR", "Desktop"),
        ("XDG_PICTURES_DIR", "Pictures"),
        ("XDG_VIDEOS_DIR", "Videos"),
        ("XDG_MUSIC_DIR", "Music"),
    ];
    let set = |key: &str| {
        let line = user_dirs?.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))?;
        let path = line.trim().trim_matches('"');
        Some(path.strip_prefix("$HOME").map_or_else(|| PathBuf::from(path), |rest| home.join(rest.trim_start_matches('/'))))
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    for (key, name) in KEYS {
        let root = set(key).unwrap_or_else(|| home.join(name));
        // A folder that is turned off points at the home, where the settings and the keys are.
        let whole = home.starts_with(&root);
        if root.is_absolute() && !whole && !root.components().any(|c| is_closed(&c.as_os_str().to_string_lossy())) && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// Names that are never looked at, nor anything in them.
fn is_closed(name: &str) -> bool {
    const FOLDERS: [&str; 9] = ["keyrings", "keys", "chaves", "senhas", "passwords", "secrets", "segredos", "credentials", "credenciais"];
    const ENDS: [&str; 12] = ["kdbx", "kdb", "key", "pem", "p12", "pfx", "gpg", "asc", "pgp", "jks", "keystore", "ovpn"];
    let name = low(name);
    name.starts_with('.') || FOLDERS.contains(&name.as_str()) || name.rsplit_once('.').is_some_and(|(_, end)| ENDS.contains(&end))
}

/// Looks for `name` on a thread of its own, one search at a time: one that hangs on a disk does not
/// gather others behind it.
pub(crate) fn search(name: &str, wanted: Wanted, roots: Vec<PathBuf>) -> Search {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return Search::Unfinished;
    }
    let until = Instant::now() + PATIENCE;
    let name = name.to_string();
    timed(until, move || find(&name, wanted, &roots, until), || BUSY.store(false, Ordering::Release))
}

fn timed(until: Instant, look: impl FnOnce() -> Option<Vec<Found>> + Send + 'static, over: impl FnOnce() + Send + 'static) -> Search {
    let (tx, rx) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new().name("dive-named".into()).spawn(move || {
        let found = look();
        over();
        let _ = tx.send(found);
    });
    if thread.is_err() {
        return Search::Unfinished;
    }
    match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        Ok(Some(found)) => Search::Done(found),
        _ => Search::Unfinished,
    }
}

/// A path the user wrote whole, from the root or from `~`. Only inside their home, and never what is
/// hidden, a setting or a key: then it is as if it were not there.
pub(crate) fn at(path: &str, home: &Path) -> Search {
    let path = path.trim();
    let whole = match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    };
    let homes = vec![home.to_path_buf()];
    timed(Instant::now() + PATIENCE, move || Some(at_now(&whole, &homes)), || {})
}

fn at_now(path: &Path, homes: &[PathBuf]) -> Vec<Found> {
    let real: Vec<PathBuf> = homes.iter().filter_map(|h| fs::canonicalize(h).ok()).collect();
    // What was written counts too: a path through a closed folder does not come back by a link.
    let open = path.is_absolute() && homes.iter().chain(&real).any(|home| {
        path.strip_prefix(home).is_ok_and(|rest| {
            rest.components().all(|c| matches!(c, std::path::Component::Normal(name) if !is_closed(&name.to_string_lossy())))
        })
    });
    open.then(|| inside(path, &real)).flatten().and_then(|real| look(&real)).into_iter().collect()
}

/// After the Dive said it needs a name, the next thing the user says may be only that name.
#[derive(Debug, Default)]
pub(crate) struct NameAsked(Option<Instant>);

impl NameAsked {
    const LASTS: Duration = Duration::from_secs(30);

    pub(crate) fn ask(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    /// The name in `said`, if one was asked for a moment ago. Counts once, whatever is said.
    pub(crate) fn take(&mut self, said: &str, now: Instant) -> Option<String> {
        let asked = self.0.take()?;
        let name = said.trim().trim_matches(|c| matches!(c, '"' | '\'' | '«' | '»' | '“' | '”')).trim();
        let fits = !name.is_empty() && name.chars().count() <= 160 && !name.contains(char::is_control);
        (fits && now.saturating_duration_since(asked) <= Self::LASTS).then(|| name.to_string())
    }
}

/// `None` when the time was over first.
fn find(name: &str, wanted: Wanted, roots: &[PathBuf], until: Instant) -> Option<Vec<Found>> {
    let name = low(name);
    if name.is_empty() || name.contains('/') || is_closed(&name) {
        return Some(Vec::new());
    }
    let real: Vec<PathBuf> = roots.iter().filter_map(|r| fs::canonicalize(r).ok()).collect();
    let mut found: Vec<Found> = Vec::new();
    let mut folders: Vec<(PathBuf, usize)> = real.iter().map(|r| (r.clone(), 0)).collect();
    // A root is a folder with a name too: "abre a pasta Downloads".
    let named_roots = folders.iter().filter(|(path, _)| is_called(path, &name)).map(|(path, _)| path.clone());
    let mut hits: Vec<PathBuf> = named_roots.collect();
    while let Some((folder, depth)) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            if Instant::now() >= until {
                return None;
            }
            if is_closed(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let path = entry.path();
            if is_called(&path, &name) {
                hits.push(path.clone());
            }
            // Never through a link: it may lead anywhere.
            if depth < DEPTH && entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push((path, depth + 1));
            }
        }
    }
    for hit in hits {
        let Some(real_path) = inside(&hit, &real) else { continue };
        let Some(file) = look(&real_path) else { continue };
        let fits = match wanted {
            Wanted::Either => true,
            Wanted::Folder => file.kind == Kind::Folder,
            Wanted::File => file.kind != Kind::Folder,
        };
        if fits && !found.iter().any(|f| f.path == file.path) {
            found.push(file);
        }
    }
    found.sort_by(|a, b| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    found.truncate(MOST);
    Some(found)
}

/// Where `path` leads, when that is still inside one of the roots and not closed on the way.
fn inside(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real = fs::canonicalize(path).ok()?;
    let rest = roots.iter().find_map(|root| real.strip_prefix(root).ok())?;
    (!rest.components().any(|c| is_closed(&c.as_os_str().to_string_lossy()))).then_some(real.clone())
}

/// The whole name, or the name without its ending. Nothing that is only alike.
fn is_called(path: &Path, name: &str) -> bool {
    let of = |part: Option<&std::ffi::OsStr>| part.is_some_and(|p| low(&p.to_string_lossy()) == name);
    of(path.file_name()) || of(path.file_stem())
}

/// What is at `path` right now. The file is opened once, and all that is said of it is of that one.
pub(crate) fn look(path: &Path) -> Option<Found> {
    const NOFOLLOW_NONBLOCK: i32 = 0o400_000 | 0o4000;
    let mut file = fs::OpenOptions::new().read(true).custom_flags(NOFOLLOW_NONBLOCK).open(path).ok()?;
    let is = file.metadata().ok()?;
    let kind = if is.is_dir() {
        Kind::Folder
    } else if !is.is_file() {
        return None;
    } else {
        let mut start = Vec::new();
        let _ = file.by_ref().take(512).read_to_end(&mut start);
        kind_of(path, is.mode(), &start)
    };
    let print = (is.dev(), is.ino(), is.size(), is.mode(), is.ctime(), is.ctime_nsec());
    Some(Found { path: path.to_path_buf(), kind, changed: is.modified().ok(), print })
}

impl Found {
    /// Whether the file at the path is still the one that was looked at, as it was. For right before
    /// it opens. What changes after this still runs nothing: an app was chosen for the kind of the
    /// file that was seen, and that app gets the path.
    pub(crate) fn is_still(&self) -> bool {
        fs::canonicalize(&self.path).is_ok_and(|real| real == self.path)
            && look(&self.path).is_some_and(|now| now.kind == self.kind && (self.kind == Kind::Folder || now.print == self.print))
    }

    /// The folder it is in, for the question.
    pub(crate) fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }
}

fn kind_of(path: &Path, mode: u32, start: &[u8]) -> Kind {
    const TYPES: [(&str, &str); 46] = [
        ("pdf", "application/pdf"), ("txt", "text/plain"), ("md", "text/markdown"), ("log", "text/plain"), ("csv", "text/csv"),
        ("png", "image/png"), ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("gif", "image/gif"), ("webp", "image/webp"),
        ("avif", "image/avif"), ("heic", "image/heif"), ("bmp", "image/bmp"), ("tif", "image/tiff"), ("tiff", "image/tiff"),
        ("mp3", "audio/mpeg"), ("ogg", "audio/ogg"), ("opus", "audio/ogg"), ("flac", "audio/flac"), ("wav", "audio/x-wav"),
        ("m4a", "audio/mp4"), ("aac", "audio/aac"), ("mp4", "video/mp4"), ("mkv", "video/x-matroska"), ("webm", "video/webm"),
        ("mov", "video/quicktime"), ("avi", "video/x-msvideo"), ("m4v", "video/mp4"), ("srt", "application/x-subrip"),
        ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"), ("doc", "application/msword"),
        ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), ("xls", "application/vnd.ms-excel"),
        ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"), ("ppt", "application/vnd.ms-powerpoint"),
        ("odt", "application/vnd.oasis.opendocument.text"), ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
        ("odp", "application/vnd.oasis.opendocument.presentation"), ("rtf", "application/rtf"), ("epub", "application/epub+zip"),
        ("zip", "application/zip"), ("7z", "application/x-7z-compressed"), ("rar", "application/vnd.rar"), ("tar", "application/x-tar"),
        ("ics", "text/calendar"), ("vcf", "text/vcard"),
    ];
    let runs = mode & 0o111 != 0
        || [&b"\x7fELF"[..], b"#!", b"MZ", b"\xef\xbb\xbf#!", b"\xca\xfe\xba\xbe"].iter().any(|magic| start.starts_with(magic))
        || start.windows(15).any(|w| w == b"[Desktop Entry]");
    let end = path.extension().map(|e| low(&e.to_string_lossy())).unwrap_or_default();
    match TYPES.iter().find(|(known, _)| *known == end) {
        Some((_, mime)) if !runs => Kind::Document(mime),
        _ => Kind::Program,
    }
}

/// What is done with what was found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// It opens, without a question.
    Open(Found),
    /// The user is asked: one that runs, or up to three of the same name.
    Ask(String),
    Say(String),
}

/// `name` as the user wrote it. The names of the folders go to the HUD only; the model hears [`told`].
pub(crate) fn next(name: &str, search: &Search, home: &Path) -> Next {
    let place = |file: &Found| {
        let folder = file.folder();
        folder.strip_prefix(home).map_or_else(|_| folder.display().to_string(), |rest| format!("~/{}", rest.display()))
    };
    let called = |file: &Found| shown(&file.path.file_name().unwrap_or_default().to_string_lossy());
    match search {
        Search::Unfinished => Next::Say(format!("Não terminei de procurar \"{}\" a tempo. Ele pode existir.", shown(name))),
        Search::Done(found) => match found.as_slice() {
            [] => Next::Say(format!("Não achei \"{}\" nas suas pastas.", shown(name))),
            [one] if one.kind == Kind::Program => Next::Ask(format!("Abro {}, de {}? Ele pode rodar como programa.", called(one), shown(&place(one)))),
            [one] => Next::Open(one.clone()),
            many => {
                let list: Vec<String> = many.iter().take(3).map(|f| format!("{} em {}", called(f), shown(&place(f)))).collect();
                Next::Ask(format!("Achei {}. Qual abro? {}", many.len(), list.join("; ")))
            }
        },
    }
}

/// What the model hears: never a path.
pub(crate) fn told(name: &str, next: &Next, search: &Search) -> String {
    match (next, search) {
        (Next::Open(_), _) => format!("abri {}", shown(name)),
        (Next::Ask(_), Search::Done(found)) => format!("achei {}, e perguntei ao usuário", found.len()),
        (Next::Say(why), _) | (Next::Ask(why), Search::Unfinished) => why.clone(),
    }
}

fn low(text: &str) -> String {
    let plain = |c: char| match c {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        'ñ' => 'n',
        c => c,
    };
    // An accent may come as a sign of its own, as in the names a Mac writes.
    text.trim().chars().flat_map(char::to_lowercase).filter(|c| !('\u{300}'..='\u{36f}').contains(c)).map(plain).collect()
}

/// A name as it is read in a question: one line, and nothing that hides or turns around.
fn shown(name: &str) -> String {
    let hides = |c: char| c.is_control() || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}');
    name.chars().map(|c| if hides(c) { '\u{fffd}' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A home with the usual folders, gone at the end.
    struct Home(PathBuf);
    impl Home {
        fn new(name: &str) -> Self {
            let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("lume-dived-named-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&home);
            for dir in ["Documents", "Downloads", "Pictures/Fotos", ".config/lumeos", ".local/bin"] {
                fs::create_dir_all(home.join(dir)).unwrap();
            }
            Self(home)
        }
        fn put(&self, path: &str, what: &[u8], age: u64) -> PathBuf {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, what).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
            path
        }
        /// With time enough: the machine of the tests may be slow.
        fn all(&self, name: &str, wanted: Wanted) -> Vec<Found> {
            find(name, wanted, &roots(&self.0, None), Instant::now() + Duration::from_secs(60)).unwrap()
        }
        fn paths(&self, name: &str) -> Vec<PathBuf> {
            self.all(name, Wanted::Either).into_iter().map(|f| f.path).collect()
        }
        fn next(&self, name: &str) -> Next {
            next(name, &Search::Done(self.all(name, Wanted::Either)), &self.0)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_name_the_user_wrote_is_looked_for() {
        assert!(is_named("abre a pasta Fotos", "fotos") && is_named("Abre o Relatório.pdf, por favor", "relatorio.pdf"));
        for (asked, name) in [("resume esta página", "fatura.pdf"), ("abre as fotos", "foto"), ("abre", ""), ("abre refotos", "fotos")] {
            assert!(!is_named(asked, name), "{asked}: {name}");
        }
    }

    #[test]
    fn a_folder_and_a_document_open_at_once() {
        let home = Home::new("opens");
        assert!(matches!(home.next("fotos"), Next::Open(f) if f.path == home.0.join("Pictures/Fotos") && f.kind == Kind::Folder));
        assert!(matches!(home.next("Downloads"), Next::Open(f) if f.path == home.0.join("Downloads")), "one of the roots");
        let file = home.put("Documents/contas/Relatório.pdf", b"%PDF-1.7", 1);
        for name in ["relatorio.pdf", "Relatório"] {
            assert!(matches!(home.next(name), Next::Open(f) if f.path == file && f.kind == Kind::Document("application/pdf")), "{name}");
        }
        assert!(home.all("fotos", Wanted::File).is_empty() && home.all("relatorio", Wanted::Folder).is_empty());
    }

    #[test]
    fn nothing_alike_opens_when_there_is_none() {
        let home = Home::new("none");
        home.put("Documents/relatorio-antigo.pdf", b"%PDF", 1);
        assert_eq!(home.next("relatorio"), Next::Say("Não achei \"relatorio\" nas suas pastas.".into()));
    }

    #[test]
    fn what_may_run_is_always_asked() {
        let home = Home::new("runs");
        for (name, start) in [
            ("a.sh", &b"echo"[..]), ("b.desktop", b"[Desktop Entry]"), ("c.AppImage", b"\x7fELF"), ("d", b"texto"), ("e.pdf", b"#!/bin/sh"),
            ("f.txt", b"\x7fELF"), ("g.png", b"# x\n[Desktop Entry]\n"), ("h.py", b"print()"), ("i.html", b"<p>"), ("j.jar", b"PK"), ("k.exe", b"MZ"),
        ] {
            home.put(&format!("Downloads/{name}"), start, 1);
            assert!(matches!(home.next(name), Next::Ask(q) if q.contains(name) && q.contains("~/Downloads")), "{name}");
        }
        let file = home.put("Downloads/solto.pdf", b"%PDF", 1);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(home.next("solto.pdf"), Next::Ask(_)), "it may be run");
        symlink(home.put("Downloads/real.sh", b"x", 1), home.0.join("Downloads/foto.png")).unwrap();
        assert!(matches!(home.next("foto.png"), Next::Ask(q) if q.contains("real.sh")), "a link is what it leads to");
    }

    #[test]
    fn hidden_things_settings_and_keys_are_never_found() {
        let home = Home::new("closed");
        for path in [
            ".config/lumeos/dive.json", ".local/bin/nota.txt", "nota.txt", "Documents/.oculto/nota.txt", "Documents/.nota.txt", "Documents/Chaves/nota.txt",
            "Documents/keyrings/nota.txt", "Documents/cofre.kdbx", "Documents/id.pem",
        ] {
            home.put(path, b"x", 1);
        }
        for name in ["dive.json", "nota.txt", "nota", ".nota.txt", "cofre", "cofre.kdbx", "id.pem", "id", "chaves", "lumeos", "../nota.txt", ""] {
            assert_eq!(home.paths(name), Vec::<PathBuf>::new(), "{name}");
        }
        // a folder of the user turned off, or put where the settings are
        let set = "XDG_DOCUMENTS_DIR=\"$HOME/\"\nXDG_DOWNLOAD_DIR=\"$HOME/.config\"\nXDG_MUSIC_DIR=\"/\"\nXDG_PICTURES_DIR=\"$HOME/Imagens\"";
        let roots = roots(&home.0, Some(set));
        assert_eq!(roots, [home.0.join("Desktop"), home.0.join("Imagens"), home.0.join("Videos")]);
    }

    #[test]
    fn no_link_leads_out_of_the_folders() {
        let home = Home::new("links");
        let out = home.put("fora/segredo.txt", b"x", 1);
        let hidden = home.put(".config/a.txt", b"x", 1);
        symlink(&out, home.0.join("Documents/segredo.txt")).unwrap();
        symlink(&hidden, home.0.join("Documents/a.txt")).unwrap();
        symlink(home.0.join("fora"), home.0.join("Documents/fora")).unwrap();
        for name in ["segredo.txt", "a.txt", "fora"] {
            assert_eq!(home.paths(name), Vec::<PathBuf>::new(), "{name}");
        }
        let kept = home.put("Downloads/foto.png", b"x", 1);
        symlink(&kept, home.0.join("Documents/atalho.png")).unwrap();
        assert_eq!(home.paths("atalho.png"), [kept], "one that stays inside");
    }

    #[test]
    fn more_than_one_is_asked_with_three_folders_the_newest_first() {
        let home = Home::new("many");
        for (folder, age) in [("a", 400), ("b", 100), ("c", 300), ("d", 200)] {
            home.put(&format!("Documents/{folder}/nota.txt"), b"x", age);
        }
        let search = Search::Done(home.all("nota.txt", Wanted::Either));
        let next = next("nota.txt", &search, &home.0);
        let Next::Ask(question) = &next else { panic!("{next:?}") };
        let at = |folder: &str| question.find(&format!("~/Documents/{folder}"));
        assert!(question.contains("Achei 4") && at("b") < at("d") && at("d") < at("c") && at("b").is_some() && at("a").is_none(), "{question}");
        // the model hears how many, and no folder
        let heard = told("nota.txt", &next, &search);
        assert!(heard.contains("achei 4") && !heard.contains("Documents") && !heard.contains('/'), "{heard}");
    }

    #[test]
    fn a_search_that_hangs_says_so_in_time() {
        let began = Instant::now();
        let (free, stuck) = mpsc::channel::<()>();
        let said = timed(began + PATIENCE, move || stuck.recv().ok().map(|()| Vec::new()), || {});
        assert_eq!(said, Search::Unfinished);
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        drop(free);
        let Next::Say(why) = next("nota", &said, Path::new("/home/a")) else { panic!() };
        assert!(why.contains("Não terminei") && !why.contains("Não achei"), "{why}");
        let home = Home::new("late");
        assert_eq!(find("fotos", Wanted::Either, &roots(&home.0, None), Instant::now()), None, "it stops by itself too");
    }

    #[test]
    fn what_changed_since_it_was_looked_at_does_not_open() {
        let home = Home::new("changed");
        let file = home.put("Downloads/a.pdf", b"%PDF", 100);
        let seen = look(&file).unwrap();
        assert!(seen.is_still());
        // another file in its place, of the same size and age
        let other = home.put("Downloads/b.pdf", b"%PDF", 100);
        fs::rename(&other, &file).unwrap();
        assert!(!seen.is_still(), "another file");
        let seen = look(&file).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!seen.is_still(), "it may be run now");
        fs::remove_file(&file).unwrap();
        symlink(home.put("Downloads/x.sh", b"x", 1), &file).unwrap();
        assert!(!seen.is_still(), "a link now");
    }

    #[test]
    fn a_whole_path_opens_unless_it_is_closed() {
        let home = Home::new("path");
        let file = home.put("Development/app/nota.txt", b"x", 1);
        for path in ["~/Development/app/nota.txt".to_string(), file.display().to_string()] {
            assert!(matches!(at(&path, &home.0), Search::Done(f) if f.len() == 1 && f[0].path == file), "{path}");
        }
        home.put(".config/a.txt", b"x", 1);
        home.put("Development/id.pem", b"x", 1);
        symlink(home.0.join(".config/a.txt"), home.0.join("Development/a.txt")).unwrap();
        for path in [
            "~/.config/a.txt", "~/Development/id.pem", "~/Development/a.txt", "~/Development/../.config/a.txt", "/etc/passwd", "/etc", "nota.txt",
            "~/nada.txt", "",
        ] {
            assert_eq!(at(path, &home.0), Search::Done(Vec::new()), "{path}");
        }
    }

    #[test]
    fn a_name_alone_answers_once_and_for_a_while() {
        let now = Instant::now();
        let mut asked = NameAsked::default();
        assert_eq!(asked.take("relatório.pdf", now), None, "nobody asked");
        asked.ask(now);
        assert_eq!(asked.take(" «relatório.pdf» ", now + Duration::from_secs(30)).as_deref(), Some("relatório.pdf"));
        assert_eq!(asked.take("relatório.pdf", now), None, "once");
        asked.ask(now);
        assert_eq!(asked.take("relatório.pdf", now + Duration::from_secs(31)), None, "too late");
        asked.ask(now);
        assert_eq!(asked.take("a\nb", now), None);
        assert_eq!(asked.take("a.pdf", now), None, "used up by the first answer");
    }

    #[test]
    fn a_name_cannot_write_the_question() {
        let home = Home::new("name");
        home.put("Downloads/foto\n\u{202e}gnp.sh", b"x", 1);
        assert!(matches!(home.next("foto\n\u{202e}gnp.sh"), Next::Ask(q) if !q.contains('\n') && !q.contains('\u{202e}')));
    }
}
