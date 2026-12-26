// SPDX-License-Identifier: GPL-3.0-or-later
//! Finds the file or folder the user named, so that it opens without a click nobody can check.
//!
//! The name comes from what the user wrote or said, see [`is_named`]; a page and the model cannot
//! start a search alone. It looks in the folders every user has and then in the rest of the home, never
//! at anything hidden, at settings or at keys, and gives up after [`PATIENCE`] with what it has: a
//! network disk that hangs holds one thread, and the next search goes around it. Only names and kinds of file leave here,
//! and never what a file says.

use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant, SystemTime};

use serde_json::json;
use tokio::sync::Mutex as TokioMutex;

use crate::brake::By;
use crate::confirm::{Subject, Try, Yes};
use crate::daemon::{SharedState, launch_by};
use crate::trace;

const PATIENCE: Duration = Duration::from_millis(300);
/// Of each: more than a question shows, to say how many there are.
const MOST: usize = 50;
/// Of what is read in one search, and of the folders that still wait. A home has fewer; a tree without an
/// end does not.
const MOST_SEEN: usize = 200_000;
const MOST_FOLDERS: usize = 50_000;
/// Folders that a program filled. They open by their own name, and nothing is looked for inside.
const FILLED: [&str; 5] = ["node_modules", "target", "dist", "build", "vendor"];

/// Folders of code, with more in them than all the rest of a home. In the form of [`low`].
const CODE: [&str; 13] =
    ["development", "desenvolvimento", "dev", "code", "codigo", "projects", "projetos", "src", "repos", "git", "github", "workspace", "go"];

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

/// Where it looks, one after the other: the folders every user has, then the rest of the home.
const COMMON: usize = 0;
const REST: usize = 1;

/// What was seen until now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Search {
    /// With exactly that name, and in which part.
    exact: Vec<(usize, Found)>,
    /// The same words with something else between them, see [`is_same`].
    near: Vec<(usize, Found)>,
    /// `exact` has only what was `near`: the user is told the name and the folder of what opens.
    promoted: bool,
    /// The name was written with a "_", a "-" or its ending, so whoever wrote it knows which one it is.
    spelled: bool,
    /// With a name like it. Never opens without a question.
    alike: Vec<Found>,
    /// The parts that were seen whole.
    whole: [bool; 2],
    /// There is a file of exactly that name, which the user may not read.
    locked: bool,
}

impl Search {
    /// The only one with exactly that name, when nothing that comes before it, and nothing beside it, is
    /// still unseen. Where the rest was not seen whole the user is told, see [`open`]: a large home would
    /// be asked about each time otherwise.
    fn only(&self) -> Option<&Found> {
        let [(part, found)] = self.exact.as_slice() else { return None };
        self.whole[..=*part].iter().all(|whole| *whole).then_some(found)
    }

    fn is_whole(&self) -> bool {
        self.whole == [true; 2]
    }

    /// Once a search is over. The ones in a folder called `shown`, which Files shows and tells only by its name, then part by
    /// part, the last changed first.
    fn sort(&mut self, shown: &str) {
        // One that is spelled out is that one. Of the words alone nobody knows what is between them, so all of them count.
        let mut near = std::mem::take(&mut self.near);
        if let ([(part, _)], true) = (near.as_mut_slice(), self.exact.is_empty()) {
            // The only one opens. By the words alone, and in a folder that every user has, it does once those were seen: a large
            // home is never seen whole, and would be asked about each time. One of a project, or another than was spelled out,
            // waits for all of it: there may be more like it in what was not seen.
            if self.spelled {
                *part = REST;
            }
        }
        self.promoted |= self.exact.is_empty() && !near.is_empty();
        if self.exact.is_empty() || !self.spelled {
            self.exact.extend(near);
        }
        let shown = low(shown);
        let first = |f: &Found| shown.is_empty() || f.folder().file_name().is_none_or(|n| low(&n.to_string_lossy()) != shown);
        let newest = |a: &Found, b: &Found| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path));
        self.exact.sort_by(|(p, a), (q, b)| first(a).cmp(&first(b)).then(p.cmp(q)).then_with(|| newest(a, b)));
        self.alike.sort_by(|a, b| first(a).cmp(&first(b)).then_with(|| newest(a, b)));
    }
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
        if root.is_absolute() && !whole && !root.components().any(|c| is_closed(&low(&c.as_os_str().to_string_lossy()))) && !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// Names that are never looked at, nor anything in them. In the form of [`low`].
fn is_closed(name: &str) -> bool {
    const FOLDERS: [&str; 9] = ["keyrings", "keys", "chaves", "senhas", "passwords", "secrets", "segredos", "credentials", "credenciais"];
    const ENDS: [&str; 12] = ["kdbx", "kdb", "key", "pem", "p12", "pfx", "gpg", "asc", "pgp", "jks", "keystore", "ovpn"];
    name.starts_with('.') || name.starts_with(crate::lumeos_apps::OWN_KEY) || FOLDERS.contains(&name) || name.rsplit_once('.').is_some_and(|(_, end)| ENDS.contains(&end))
}

/// Looks for `name`, see [`timed`]. `shown` is the title of the window of Files, empty without one.
pub(crate) fn search(name: &str, wanted: Wanted, roots: Vec<PathBuf>, home: PathBuf, shown: &str) -> Search {
    let until = Instant::now() + PATIENCE;
    let name = name.to_string();
    let mut seen: Search = timed(until, move |seen| find(&name, wanted, &roots, &home, until, seen));
    seen.sort(shown);
    seen
}

/// What a search reads now.
struct Reading {
    who: ThreadId,
    path: PathBuf,
    until: Instant,
}

/// The searches that did not end yet. One may hang on a disk of the network for as long as that is away.
static READING: Mutex<Vec<Reading>> = Mutex::new(Vec::new());
/// More than that would only wait beside the others.
const AT_ONCE: usize = 8;

fn reading() -> MutexGuard<'static, Vec<Reading>> {
    READING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Notes that this thread reads `path` next. `false` when another one hangs there: this one goes around it.
fn enter(path: &Path) -> bool {
    let (mut all, me, now) = (reading(), std::thread::current().id(), Instant::now());
    let hangs = |other: &Reading| other.who != me && now >= other.until + PATIENCE && !other.path.as_os_str().is_empty();
    if all.iter().any(|other| hangs(other) && path.starts_with(&other.path)) {
        return false;
    }
    if let Some(mine) = all.iter_mut().find(|one| one.who == me) {
        mine.path = path.to_path_buf();
    }
    true
}

/// What `look` has seen when it ends or when the time is over, on a thread of its own. Nothing was seen
/// whole when it could not even begin, and the user reads that the search did not end.
fn timed<T: Clone + Default + Send + 'static>(until: Instant, look: impl FnOnce(&Mutex<T>) + Send + 'static) -> T {
    if reading().len() >= AT_ONCE {
        return T::default();
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            let me = std::thread::current().id();
            reading().retain(|one| one.who != me);
        }
    }
    let seen = Arc::new(Mutex::new(T::default()));
    let (tx, rx) = mpsc::sync_channel(1);
    let for_thread = Arc::clone(&seen);
    let thread = std::thread::Builder::new().name("dive-named".into()).spawn(move || {
        reading().push(Reading { who: std::thread::current().id(), path: PathBuf::new(), until });
        let done = Done;
        look(&for_thread);
        drop(done);
        let _ = tx.send(());
    });
    if thread.is_ok() {
        let _ = rx.recv_timeout(until.saturating_duration_since(Instant::now()));
    }
    // The lock is held only to add something, never while a disk is asked.
    let now = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
    now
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
    timed(Instant::now() + PATIENCE, move |seen| {
        // Another search hangs there: nothing is known of it.
        let Some(found) = at_now(&whole, &homes) else { return };
        *seen.lock().unwrap_or_else(|e| e.into_inner()) = found;
    })
}

fn at_now(path: &Path, homes: &[PathBuf]) -> Option<Search> {
    let real: Vec<PathBuf> = homes.iter().filter_map(|h| fs::canonicalize(h).ok()).collect();
    // What was written counts too: a path through a closed folder does not come back by a link.
    let open = path.is_absolute() && homes.iter().chain(&real).any(|home| {
        path.strip_prefix(home).is_ok_and(|rest| {
            rest.components().all(|c| matches!(c, std::path::Component::Normal(name) if !is_closed(&low(&name.to_string_lossy()))))
        })
    });
    if open && !enter(path) {
        return None;
    }
    let real = open.then(|| inside(path, &real)).flatten();
    let found = real.as_deref().and_then(look);
    let locked = found.is_none() && real.as_deref().is_some_and(is_locked);
    Some(Search { exact: found.into_iter().map(|found| (COMMON, found)).collect(), locked, whole: [true; 2], ..Search::default() })
}

/// After the Dive said it needs a name, or found more than one, the next thing the user says may be
/// only that.
#[derive(Debug, Default)]
pub(crate) struct NameAsked(Option<(Instant, Waiting)>, Option<Other>);

/// The request that may have meant a menu or a program, and the number that says so.
#[derive(Debug)]
struct Other(String, usize);

/// What was found and shown, in the order it was shown. Empty when only a name was asked for.
#[derive(Debug, Default)]
pub(crate) struct Waiting(Vec<Found>);

impl NameAsked {
    const LASTS: Duration = Duration::from_secs(30);

    pub(crate) fn ask(&mut self, now: Instant) {
        *self = Self(Some((now, Waiting::default())), None);
    }

    fn ask_which(&mut self, now: Instant, shown: Vec<Found>) {
        *self = Self(Some((now, Waiting(shown))), None);
    }

    fn ask_either(&mut self, now: Instant, shown: Vec<Found>, request: String) {
        let other = Other(request, shown.len());
        *self = Self(Some((now, Waiting(shown))), Some(other));
    }

    /// How long the user may still answer.
    pub(crate) fn until(&self) -> Option<Instant> {
        self.0.as_ref().map(|(at, _)| *at + Self::LASTS)
    }

    /// The request of before, when `said` answers that it was for the menu or the program, and for no file, see [`picked`].
    pub(crate) fn other(&mut self, said: &str, now: Instant) -> Option<String> {
        let Other(request, last) = self.1.take()?;
        let waits = self.0.as_ref().is_some_and(|(at, _)| now.saturating_duration_since(*at) <= Self::LASTS);
        (waits && picked(after_no(said).unwrap_or(said), Some(last)) == Some(last)).then(|| {
            self.0 = None;
            request
        })
    }

    /// Counts once, whatever is said next.
    pub(crate) fn take(&mut self, now: Instant) -> Option<Waiting> {
        self.0.take().filter(|(at, _)| now.saturating_duration_since(*at) <= Self::LASTS).map(|(_, waiting)| waiting)
    }
}

/// Which one of a list a word says, from 0 on. "Um" is told apart in [`picked`].
fn nth(word: &str) -> Option<usize> {
    const NAMES: [&[&str]; 3] = [&["1", "primeiro", "primeira"], &["2", "dois", "segundo", "segunda"], &["3", "tres", "terceiro", "terceira"]];
    NAMES.iter().position(|names| names.contains(&word))
}

const THINGS: [&str; 5] = ["menu", "programa", "program", "app", "aplicativo"];
/// What may stand around an answer and says nothing.
const AROUND: [&str; 23] = [
    "o", "a", "uma", "the", "era", "foi", "it", "is", "s", "opcao", "numero", "option", "number", "por", "favor", "please", "abre", "abra", "open", "arquivo", "pasta",
    "file", "folder",
];

fn words_of(said: &str) -> Vec<String> {
    let said = said.to_lowercase();
    // "É o menu", and not the "e" of "o menu e o arquivo".
    said.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && *w != "é").map(low).collect()
}

/// Which one of a list `said` answers, from 0 on: one number, and no word that is not of an answer. "O segundo vídeo da página"
/// is a new request. `thing` is the number of the menu or the program, where that is one of the list.
fn picked(said: &str, thing: Option<usize>) -> Option<usize> {
    let words = words_of(said);
    let words: Vec<&str> = words.iter().map(String::as_str).filter(|w| !["por", "favor", "please"].contains(w)).collect();
    let (mut picks, mut one) = (Vec::new(), false);
    for (at, word) in words.iter().copied().enumerate().filter(|(_, w)| !AROUND.contains(w)) {
        if ["um", "one"].contains(&word) {
            // A number when it is alone or called one. In "abre um arquivo" and "um menu" it says nothing.
            one |= words.len() == 1 || at > 0 && ["o", "opcao", "numero", "option", "number"].contains(&words[at - 1]);
        } else {
            picks.push(if THINGS.contains(&word) { thing? } else { nth(word)? });
        }
    }
    picks.dedup();
    match picks.as_slice() {
        _ if said.contains('?') => None,
        [pick] => Some(*pick),
        [] if one => Some(0),
        _ => None,
    }
}

/// Whether `said` chooses what is in the folder called `folder`, and does nothing else: "o de Downloads", "a da pasta Downloads".
/// "Salva em Downloads" is a new request, and so is "abre a pasta Downloads", which is for the folder.
fn says_folder(said: &str, folder: &str) -> bool {
    const FROM: [&str; 13] = ["de", "do", "da", "dos", "das", "em", "no", "na", "nos", "nas", "in", "from", "of"];
    const WITH: [&str; 4] = ["que", "esta", "ta", "one"];
    let (words, folder) = (words_of(said), words_of(folder));
    if folder.is_empty() || said.contains('?') {
        return false;
    }
    (0..words.len()).filter(|at| words[*at..].starts_with(&folder)).any(|at| {
        let rest: Vec<&str> = words[..at].iter().chain(&words[at + folder.len()..]).map(String::as_str).collect();
        let has = |any: &[&str]| rest.iter().any(|w| any.contains(w));
        rest.iter().all(|w| AROUND.contains(w) || FROM.contains(w) || WITH.contains(w)) && (!has(&["abre", "abra", "open"]) || has(&FROM))
    })
}

/// What comes after a "não" that stands by itself: "não, o segundo" chooses the second, and "não o segundo" does not.
fn after_no(said: &str) -> Option<&str> {
    let (no, rest) = said.split_once([',', '.', ';', '!', '-', '—'])?;
    ["nao", "no"].contains(&low(no).as_str()).then_some(rest)
}

/// Whether `said` has a no in it, and whether that is all: "nenhum dos dois" is, and "não, abre o Firefox" asks for something.
fn turned_down(said: &str) -> (bool, bool) {
    const NO: [&str; 11] = ["nao", "nem", "nenhum", "nenhuma", "nada", "not", "none", "neither", "cancela", "cancelar", "cancel"];
    const WITH_NO: [&str; 21] = [
        "um", "quero", "queria", "e", "dos", "das", "de", "duas", "desses", "dessas", "deles", "delas", "isso", "esse", "essa", "obrigado", "obrigada", "of", "them",
        "these", "thanks",
    ];
    let words = words_of(said);
    // Alone it is English; "no Documents" says where.
    let english = matches!(words.iter().map(String::as_str).collect::<Vec<_>>().as_slice(), ["no"] | ["no", "thanks"]);
    let is_no = |w: &&String| NO.contains(&w.as_str());
    let all = words.iter().all(|w| is_no(&w) || nth(w).is_some() || [&WITH_NO[..], &AROUND, &THINGS].iter().any(|of| of.contains(&w.as_str())));
    let any = words.iter().any(|w| is_no(&w));
    // "Não, abre um arquivo" asks for another one.
    let asks = after_no(said).map(words_of).is_some_and(|rest| rest.iter().any(|w| ["abre", "abra", "open"].contains(&w.as_str())) && !rest.iter().any(|w| is_no(&w)));
    (any || english, any && all && !asks || english)
}

impl Waiting {
    /// As [`Self::answer`], and a name that does not look like one of a file counts only when there is
    /// something with exactly that name.
    pub(crate) async fn request(self, shared: &Arc<TokioMutex<SharedState>>, said: &str) -> Option<Request> {
        let request = self.answer(said)?;
        let Request::Name(name, wanted) = &request else { return Some(request) };
        if looks_like_a_file(name) {
            return Some(request);
        }
        let seen = look_for(shared, name, *wanted).await.ok()?;
        (!seen.exact.is_empty()).then_some(request)
    }

    /// What `said` answers: a name alone, or one of those that were shown, by its number or its folder.
    pub(crate) fn answer(self, said: &str) -> Option<Request> {
        let name = bare(said);
        let fits = !name.is_empty() && name.chars().count() <= 160 && !name.contains(char::is_control) && !said.contains('?');
        if !fits || name.split_whitespace().count() > 8 {
            return None;
        }
        if self.0.is_empty() {
            return Some(by_name(name, Wanted::Either));
        }
        let chosen = |said: &str| {
            let mut inside = self.0.iter().filter(|f| f.folder().file_name().is_some_and(|n| says_folder(said, &n.to_string_lossy())));
            let by_folder = inside.next().filter(|_| inside.next().is_none());
            by_folder.or_else(|| self.0.get(picked(said, None)?)).cloned().map(Request::This)
        };
        if let Some(other) = after_no(said).and_then(chosen) {
            return Some(other);
        }
        match turned_down(said) {
            (_, true) => return Some(Request::Nothing),
            (true, _) => return None,
            _ => {}
        }
        chosen(said)
    }
}

/// What the user asked to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    Name(String, Wanted),
    /// What only may be a name: "a pasta Fotos" is one, and "a pasta Enviados no Gmail" is not. See [`Request::if_there`].
    Guess(String, Wanted),
    /// The same, where English says a part of the screen or a program as well: "the File menu", "the file manager".
    Part(String, Wanted),
    /// A guess that is the name of something, and what was found.
    Seen(String, Search),
    /// This whole request may be for what was found and for a menu or a program: the user is asked which.
    Either(String, Search),
    Path(String),
    /// One of those the Dive had shown.
    This(Found),
    /// None of them.
    Nothing,
    /// A page of Settings.
    Page(&'static str),
}

impl Request {
    /// The name of the file that is to open, or that may be one.
    pub(crate) fn file(&self) -> Option<String> {
        match self {
            Self::Name(name, wanted) | Self::Guess(name, wanted) | Self::Part(name, wanted) if *wanted != Wanted::Folder => Some(name.clone()),
            Self::Path(path) => Path::new(path).file_name().map(|name| name.to_string_lossy().into_owned()),
            _ => None,
        }
    }

    /// A guess counts only when something has exactly that name. A folder may have it after a "de": "a pasta de downloads". Not
    /// a file: "a foto do perfil" is of the page in front, and a "perfil.png" somewhere is not. All the rest goes on as it is.
    async fn if_there(self, shared: &Arc<TokioMutex<SharedState>>) -> Option<Self> {
        match self {
            Self::Guess(name, wanted) => {
                let short = strip_words(&name, &["de", "do", "da", "dos", "das"]).filter(|_| wanted == Wanted::Folder);
                let shorter = async { Some(look_for(shared, short?, wanted).await) };
                // At the same time: the second search costs no second wait.
                let (seen, other) = tokio::join!(look_for(shared, &name, wanted), shorter);
                let seen = seen.ok()?;
                if !seen.exact.is_empty() {
                    return Some(Self::Seen(name, seen));
                }
                let (short, seen) = (short?.to_string(), other?.ok()?);
                (!seen.exact.is_empty()).then_some(Self::Seen(short, seen))
            }
            sure => Some(sure),
        }
    }
}

/// What `prompt` asks to open by its name. What only may be a name is looked for first, and not at all when the Dive does
/// not act or has a shortcut for the request: it is `None` when nothing has that name, and the router goes on with it.
///
/// Where the words are also those of a menu or of a program, only the folders that every user has count: a project has a
/// "menu" or a "settings" somewhere, and nobody means that. With a file in both senses the user is asked.
pub(crate) async fn asked(shared: &Arc<TokioMutex<SharedState>>, prompt: &str) -> Option<Request> {
    use crate::router::{ReflexAction::OpenOrFocusApp, RouteDecision::Reflex, route_prompt};
    let request = request(prompt)?;
    let (Request::Guess(name, wanted) | Request::Part(name, wanted)) = &request else { return Some(request) };
    let route = {
        let st = shared.lock().await;
        if !st.acts_on_windows() {
            return None;
        }
        route_prompt(prompt, true, &st.config.app_aliases)
    };
    if matches!(request, Request::Part(..)) || matches!(route, Reflex(OpenOrFocusApp { .. })) {
        let seen = look_in(shared, name, *wanted, false).await.ok()?;
        return (!seen.exact.is_empty()).then(|| Request::Either(prompt.into(), seen));
    }
    if matches!(route, Reflex(_)) { None } else { request.if_there(shared).await }
}

fn by_name(name: &str, wanted: Wanted) -> Request {
    if name.starts_with('/') || name.starts_with("~/") { Request::Path(name.into()) } else { Request::Name(name.into(), wanted) }
}

fn is_part(name: &str) -> bool {
    low(name).split_whitespace().next().is_some_and(|first| PARTS.contains(&first))
}

/// Without quotes, and without the end of a sentence.
fn bare(text: &str) -> &str {
    let text = text.trim().trim_end_matches(['!', '?']).trim();
    let text = text.strip_suffix('.').unwrap_or(text);
    text.trim_matches(|c| matches!(c, '"' | '\'' | '«' | '»' | '“' | '”' | '`')).trim()
}

/// Words of English that begin with the kind of a file and are none: "the File menu", "the file manager", "video settings".
const ENGLISH: [&str; 4] = ["file", "folder", "document", "video"];
const PARTS: [&str; 10] = ["menu", "manager", "explorer", "player", "editor", "viewer", "settings", "properties", "options", "tab"];

/// A request that is only to open one thing, said by its name. `None` for all the rest, which goes on to
/// the router: an app, a site, or more than one thing to do. What comes after the kind of a thing is only sure to be its
/// name when the user wrote it as one; else it is a [`Request::Guess`].
pub(crate) fn request(prompt: &str) -> Option<Request> {
    let mut rest = prompt.trim();
    for polite in [", por favor", " por favor", ", please", " please"] {
        rest = strip_end(rest, polite);
    }
    rest = strip_words(rest, &["abre", "abra", "abrir", "open"])?;
    rest = strip_words(rest, &["o", "a", "os", "as", "the", "meu", "minha", "my"]).unwrap_or(rest);
    if let Some(page) = strip_words(rest, &["configuracoes", "configuracao", "ajustes", "settings"]) {
        let page = strip_words(page, &["de", "do", "da", "dos", "das", "of", "for"]).unwrap_or(page);
        return crate::lumeos_apps::settings_page(bare(page)).map(Request::Page);
    }
    rest = strip_end(strip_end(rest, " no files"), " in files");
    let folder = strip_words(rest, &["pasta", "folder"]);
    let file = strip_words(rest, &["arquivo", "documento", "planilha", "imagem", "foto", "video", "musica", "apresentacao", "file", "document"]);
    let kind = folder.or(file);
    let called = kind.and_then(|rest| strip_words(rest, &["chamada", "chamado", "called", "named"]));
    let named = called.or(kind);
    let name = bare(named.unwrap_or(rest));
    let is_path = name.starts_with('/') || name.starts_with("~/");
    // More than one thing to do is for the model, unless it is all between quotes.
    let quoted = named.unwrap_or(rest).trim().starts_with(['"', '«', '“', '\'']);
    let one = quoted || !low(name).split_whitespace().any(|w| ["e", "and", "depois", "then"].contains(&w)) && !name.contains(',');
    if name.is_empty() || !one || name.chars().count() > 160 || name.contains(char::is_control) {
        return None;
    }
    let wanted = match (folder, file) {
        (Some(_), _) => Wanted::Folder,
        (_, Some(_)) => Wanted::File,
        _ => Wanted::Either,
    };
    // Without a word that says what it is, only a name that can be nothing else.
    if named.is_none() && !is_path && !has_known_end(name) {
        return None;
    }
    // One word that ends as a document does. An address has a slash, and "anexo fatura.pdf" is more than a name.
    let is_file = has_known_end(name) && !name.contains(|c: char| c == '/' || c.is_whitespace());
    if quoted || is_path || called.is_some() || is_file {
        return Some(by_name(name, wanted));
    }
    let in_english = strip_words(rest, &ENGLISH).is_some();
    Some(if in_english && is_part(name) { Request::Part(name.into(), wanted) } else { Request::Guess(name.into(), wanted) })
}

/// A name with an ending, as files have.
fn looks_like_a_file(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(stem, end)| !stem.is_empty() && (1..=8).contains(&end.len()) && end.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// What a model may open by `name` in a request that says more: only what the user themselves called a
/// folder or a file by this name, or a name with the ending of one.
pub(crate) fn in_request(asked: &str, name: &str) -> Option<Request> {
    const KINDS: [(&str, Wanted); 12] = [
        ("pasta", Wanted::Folder), ("folder", Wanted::Folder), ("arquivo", Wanted::File), ("documento", Wanted::File), ("planilha", Wanted::File),
        ("imagem", Wanted::File), ("foto", Wanted::File), ("video", Wanted::File), ("musica", Wanted::File), ("apresentacao", Wanted::File),
        ("file", Wanted::File), ("document", Wanted::File),
    ];
    let name = bare(name);
    if name.chars().count() > 160 || name.contains(char::is_control) || !is_named(asked, name) {
        return None;
    }
    if name.starts_with('/') || name.starts_with("~/") || has_known_end(name) {
        return Some(by_name(name, Wanted::Either));
    }
    // A name may be an emoji, and nothing else.
    let parts = |c: char| c.is_whitespace() || c.is_ascii_punctuation() || matches!(c, '«' | '»' | '“' | '”' | '…' | '—' | '–');
    let plain = |text: &str| low(text).split(parts).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    let (asked, bare_name) = (format!(" {} ", plain(asked)), plain(name));
    // "The File menu" is on the screen, and "the file called menu" is not.
    let on_screen = |kind: &str, word: &str| word.is_empty() && ENGLISH.contains(&kind) && is_part(name);
    let is_called = |kind: &str| {
        ["", "chamada ", "chamado ", "called ", "named "].iter().any(|word| !on_screen(kind, word) && asked.contains(&format!(" {kind} {word}{bare_name} ")))
    };
    KINDS.iter().find(|(kind, _)| is_called(kind)).map(|(_, wanted)| by_name(name, *wanted))
}

/// `text` after one of `words`, which are in the form of [`low`].
fn strip_words<'a>(text: &'a str, words: &[&str]) -> Option<&'a str> {
    let (first, rest) = text.trim_start().split_once(char::is_whitespace)?;
    words.contains(&low(first).as_str()).then(|| rest.trim_start())
}

fn strip_end<'a>(text: &'a str, end: &str) -> &'a str {
    let at = text.len().saturating_sub(end.len());
    match text.get(at..) {
        Some(last) if last.eq_ignore_ascii_case(end) => text[..at].trim_end(),
        _ => text,
    }
}

/// What a step says when the folder it named is on the disk: the Dive looked, and no screen has to show it.
pub(crate) const FOLDER_IS_THERE: &str = "the folder is there now";

/// The folder that Files is making, before and after the Enter that names it.
pub(crate) struct NewFolder {
    name: String,
    /// The folder it is in. `None` when that is not sure: the window only shows a name.
    inside: Option<PathBuf>,
}

impl NewFolder {
    /// The one that `task` began, while Files is in front.
    pub(crate) async fn of(shared: &Arc<TokioMutex<SharedState>>, task: u64) -> Option<Self> {
        let (name, shown) = {
            let st = shared.lock().await;
            let front = crate::daemon::in_front(&st.wm_state).filter(|w| crate::daemon::app_of_lumeos(w) == Some("lume-files"))?;
            (st.typed_now(task).new_folder()?.trim().to_string(), front.title.clone())
        };
        let seen = look_for(shared, &shown, Wanted::Folder).await.unwrap_or_default();
        let mut with = seen.exact.into_iter().map(|(_, f)| f.path).filter(|path| was_just_begun(path));
        let inside = with.next().filter(|_| with.next().is_none());
        Some(Self { name, inside })
    }

    /// Why the name is not confirmed: Files would refuse it, or open what has it already.
    pub(crate) fn is_taken(&self) -> Option<String> {
        let taken = self.inside.as_ref()?.join(&self.name).symlink_metadata().is_ok();
        taken.then(|| format!("Já existe \"{}\" nessa pasta, então não confirmei. A pasta nova ficou sem esse nome.", shown(&self.name)))
    }

    /// Whether it is there now, for the model to tell.
    pub(crate) async fn confirm(&self, shared: &Arc<TokioMutex<SharedState>>, task: u64) -> &'static str {
        let until = Instant::now() + Duration::from_secs(1);
        while let Some(inside) = &self.inside {
            if inside.join(&self.name).is_dir() {
                return FOLDER_IS_THERE;
            }
            if Instant::now() >= until || shared.lock().await.halt.load(Ordering::Acquire) != task {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        "Dive could not confirm that the folder was made: tell the user exactly that, and not that it was done"
    }
}

/// Whether Files made a folder there within the last minute that still has no name of its own.
fn was_just_begun(folder: &Path) -> bool {
    let new = |entry: &fs::DirEntry| {
        let young = entry.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age < Duration::from_secs(60)));
        entry.file_name().to_string_lossy().starts_with("Untitled Folder") && young
    };
    fs::read_dir(folder).is_ok_and(|entries| entries.flatten().any(|entry| new(&entry)))
}

/// What opened, or why nothing did: what the user reads, and what a model hears, which has no names of folders.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) user: String,
    pub(crate) model: String,
}

impl From<String> for Told {
    fn from(why: String) -> Self {
        Self { user: why.clone(), model: why }
    }
}

async fn look_for(shared: &Arc<TokioMutex<SharedState>>, name: &str, wanted: Wanted) -> Result<Search, String> {
    look_in(shared, name, wanted, true).await
}

/// `rest`: also in the home outside the folders that every user has.
async fn look_in(shared: &Arc<TokioMutex<SharedState>>, name: &str, wanted: Wanted, rest: bool) -> Result<Search, String> {
    let (home, name) = (crate::daemon::home(), name.to_string());
    let shown = crate::daemon::folder_of_files(&*shared.lock().await);
    let look = move || {
        let dirs = fs::read_to_string(home.join(".config/user-dirs.dirs")).ok();
        let roots = roots(&home, dirs.as_deref());
        search(&name, wanted, roots, if rest { home } else { PathBuf::new() }, &shown)
    };
    tokio::task::spawn_blocking(look).await.map_err(|err| err.to_string())
}

/// Leaves a question open, unless the request was stopped before it was asked: then nobody waits for an answer.
async fn waits_for(shared: &Arc<TokioMutex<SharedState>>, epoch: u64, ask: impl FnOnce(&mut NameAsked)) -> Result<(), Told> {
    let mut st = shared.lock().await;
    if st.halt.load(Ordering::Acquire) != epoch {
        return Err(crate::daemon::STOPPED.to_string().into());
    }
    ask(&mut st.name_asked);
    Ok(())
}

/// Does what [`request`] found. The answer is what the user reads.
pub(crate) async fn open(shared: &Arc<TokioMutex<SharedState>>, epoch: u64, by: By, request: Request) -> Result<Told, Told> {
    let home = crate::daemon::home();
    if home.as_os_str().is_empty() {
        return Err("Não sei qual é a sua pasta pessoal.".to_string().into());
    }
    let (name, seen) = match request {
        Request::Page(page) => {
            launch_by(shared, epoch, by, ("lume-settings", None), &[page.into()], (None, None), || Ok(())).await?;
            return Ok("Abri as configurações nessa página.".to_string().into());
        }
        Request::Nothing => return Ok("Certo, não abri nada.".to_string().into()),
        Request::This(found) => (found.path.display().to_string(), Search { exact: vec![(COMMON, found)], whole: [true; 2], ..Search::default() }),
        Request::Path(path) => {
            let (of, home) = (path.clone(), home.clone());
            (path, tokio::task::spawn_blocking(move || at(&of, &home)).await.map_err(|err| err.to_string())?)
        }
        Request::Either(request, seen) => {
            let first: Vec<Found> = seen.exact.into_iter().take(2).map(|(_, found)| found).collect();
            let list: Vec<String> = first.iter().zip(1..).map(|(f, n)| format!("{n}) {} em {}", called(f), shown(&place(f, &home)))).collect();
            let question = format!("Achei isso nas suas pastas, e também pode ser um menu ou um programa. Qual abro? {}; {}) o menu ou programa", list.join("; "), first.len() + 1);
            waits_for(shared, epoch, |name| name.ask_either(Instant::now(), first, request)).await?;
            return Err(Told { user: question, model: "asked the user which one, on the HUD. Stop here: the user answers there".into() });
        }
        Request::Name(name, wanted) | Request::Guess(name, wanted) | Request::Part(name, wanted) => {
            let seen = look_for(shared, &name, wanted).await?;
            (name, seen)
        }
        Request::Seen(name, seen) => (name, seen),
    };
    let next = next(&name, &seen, &home);
    trace::emit("named.searched", json!({ "exact": seen.exact.len(), "alike": seen.alike.len(), "whole": seen.whole }));
    match next {
        Next::Say(why) => Err(why.into()),
        Next::Which(question, shown) => {
            waits_for(shared, epoch, |name| name.ask_which(Instant::now(), shown)).await?;
            let count = if seen.exact.is_empty() { seen.alike.len() } else { seen.exact.len() };
            let model = format!("found {count} with that name and asked the user which one, on the HUD. Stop here: the user answers there");
            Err(Told { user: question, model })
        }
        Next::Open(found) => {
            let done = start(shared, epoch, by, &found, &way(&found).await?, (None, None)).await?;
            Ok(opened(done, &seen, &found, &home))
        }
        Next::Ask(found) => {
            let (folder, way) = (place(&found, &home), way(&found).await?);
            let done = crate::confirm::until_done(shared, |yes| {
                let starts: Vec<String> = std::iter::once(way.0.clone()).chain(way.1.iter().cloned()).collect();
                let asks = Subject::of_program(&called(&found), &folder, &starts);
                let (found, way) = (&found, &way);
                async move {
                    if yes.is_none() {
                        return Ok(Try::Asks(asks));
                    }
                    start(shared, epoch, by, found, way, (Some(&asks), yes.as_ref())).await.map(Try::Done)
                }
            });
            Ok(done.await?.into())
        }
    }
}

/// What is said of `found`, which opened: also that another one may be where nobody looked yet.
fn opened(done: String, seen: &Search, found: &Found, home: &Path) -> Told {
    if seen.promoted {
        let rest = if seen.is_whole() { "." } else { "; não terminei de procurar no resto." };
        return Told { user: format!("Abri {}, de {}{rest}", called(found), shown(&place(found, home))), model: done };
    }
    if seen.is_whole() {
        return done.into();
    }
    let user = format!("Abri o de {}; não terminei de procurar no resto.", shown(&place(found, home)));
    Told { user, model: format!("{done} Not all of the home was searched, and the user was told so") }
}

/// Whether `why` is a sentence of this module, which names what was looked for, and no reason for the table of `daemon.rs`.
pub(crate) fn is_said_to_the_user(why: &str) -> bool {
    ["Achei ", "Não achei ", "Não terminei de procurar ", CHANGED].iter().any(|begins| why.starts_with(begins))
}

const LOCKED: &str = "mas você não tem permissão para ler esse arquivo";

/// Whether the editor of LumeOS opens a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Reads {
    /// Nobody could tell in time.
    #[default]
    Unsure,
    Yes,
    /// And why, for the user.
    No(&'static str),
}

/// Looks at `path` as the editor does when it opens it: a file, of any size, that the user may read and that is UTF-8 to the
/// end. For one that is not the editor shows a notice, and stays on the text that it had in front. Nothing of what it says is
/// kept or told. It may still change before the editor reads it. Also the name of the file that a link leads to, which is the one
/// that the editor shows.
pub(crate) async fn editor_reads(path: &str) -> (Reads, Option<String>) {
    let path = PathBuf::from(path);
    let look = move || {
        let until = Instant::now() + PATIENCE;
        timed::<(Reads, Option<String>)>(until, move |seen| {
            if path.is_absolute() && enter(&path) {
                let name = fs::canonicalize(&path).ok().and_then(|real| real.file_name().map(|name| name.to_string_lossy().into_owned()));
                seen.lock().unwrap_or_else(|e| e.into_inner()).1 = name;
                let reads = is_text(&path, until);
                seen.lock().unwrap_or_else(|e| e.into_inner()).0 = reads;
            }
        })
    };
    let (reads, name) = tokio::task::spawn_blocking(look).await.unwrap_or_default();
    trace::emit("named.editor_reads", json!({ "reads": match reads { Reads::Unsure => "unsure", Reads::Yes => "yes", Reads::No(_) => "no" } }));
    (reads, name)
}

/// A piece at a time, so that a large one takes no memory and ends in time.
fn is_text(path: &Path, until: Instant) -> Reads {
    const NONBLOCK: i32 = 0o4000;
    let fails = |err: std::io::Error| {
        Reads::No(match err.kind() {
            std::io::ErrorKind::PermissionDenied => LOCKED,
            std::io::ErrorKind::NotFound => "mas ele não está mais lá",
            _ => "mas não consegui ler esse arquivo",
        })
    };
    let no_file = Reads::No("mas isso não é um arquivo comum");
    // Looked at before it is opened: to open a device may do something.
    match fs::metadata(path) {
        Ok(is) if !is.is_file() => return no_file,
        Err(err) => return fails(err),
        Ok(_) => {}
    }
    let mut file = match fs::OpenOptions::new().read(true).custom_flags(NONBLOCK).open(path) {
        Ok(file) => file,
        Err(err) => return fails(err),
    };
    if !file.metadata().is_ok_and(|is| is.is_file()) {
        return no_file;
    }
    let no_text = Reads::No("mas o Editor só abre texto em UTF-8, e esse arquivo não está assim");
    let mut piece = vec![0; 64 * 1024];
    // The beginning of a letter that was cut at the end of the last piece.
    let mut cut = 0;
    while Instant::now() < until {
        let end = match file.read(&mut piece[cut..]) {
            Ok(0) => return if cut == 0 { Reads::Yes } else { no_text },
            Ok(read) => cut + read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return fails(err),
        };
        cut = match std::str::from_utf8(&piece[..end]).map(|_| ()) {
            Ok(()) => 0,
            Err(err) if err.error_len().is_some() => return no_text,
            Err(err) => {
                piece.copy_within(err.valid_up_to()..end, 0);
                end - err.valid_up_to()
            }
        };
    }
    Reads::Unsure
}

/// What the user reads of a file that the editor does not open.
pub(crate) fn not_read(path: &str, why: &str) -> String {
    let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
    format!("Achei {}, {why}. Então não abri.", shown(&name))
}

const CHANGED: &str = "O arquivo mudou enquanto eu abria, então não abri.";

/// How something opens: the program, what it gets, and what the user reads that it opened with.
type Way = (String, Vec<String>, String);

/// The way it would open, before the user is asked. Never with a terminal: what a file says of itself, and
/// the app that the system has for its kind, are looked at first.
async fn way(found: &Found) -> Result<Way, String> {
    let (path, name) = (found.path.display().to_string(), called(found));
    let with = |app: App| ("gio".to_string(), vec!["launch".into(), app.file.display().to_string(), path.clone()], app.name);
    let no_app = || format!("Achei {name}, mas não sei com qual programa abrir.");
    let terminal = || format!("Achei {name}, mas ele abre um terminal, ou não diz o que abre. Isso fica com você.");
    match found.kind {
        Kind::Folder => Ok(("lume-files".into(), vec![path], "Files".into())),
        Kind::Document(mime) => app_for(mime).map(with).or_else(|| of_lumeos(mime, &path)).ok_or_else(no_app),
        Kind::Program if is_entry(&found.path) => {
            let read = tokio::time::timeout(Duration::from_secs(1), tokio::fs::read_to_string(&found.path)).await;
            let entry = read.ok().and_then(Result::ok).unwrap_or_default();
            app_in(&entry).map(|_| ("gio".into(), vec!["launch".into(), path], "o próprio atalho".into())).ok_or_else(terminal)
        }
        Kind::Program if found.print.3 & 0o111 != 0 => {
            let is_one = lume_dive_core::is_terminal(&found.path.file_name().unwrap_or_default().to_string_lossy());
            if is_one { Err(terminal()) } else { Ok((path, Vec::new(), "ele mesmo".into())) }
        }
        // A script that may not be run, or a kind that nobody knows: the app of the system for it.
        Kind::Program => {
            let names = data_dirs().iter().find_map(|dir| fs::read_to_string(dir.join("mime/globs2")).ok()).unwrap_or_default();
            let mime = mime_of(&found.path.file_name().unwrap_or_default().to_string_lossy(), &names).ok_or_else(no_app)?;
            app_for(&mime).map(with).ok_or_else(terminal)
        }
    }
}

/// The app of LumeOS for a document that no other app with a window of its own opens.
fn of_lumeos(mime: &str, path: &str) -> Option<Way> {
    let (bin, name) = match mime.split('/').next()? {
        "text" => ("lume-edit", "Editor"),
        "image" => ("lume-viewer", "Viewer"),
        "video" | "audio" => ("lume-player", "Player"),
        _ => return None,
    };
    crate::daemon::command_exists(bin).then(|| (bin.into(), vec![path.into()], name.into()))
}

/// Opens it, if it is still what was looked at.
async fn start(shared: &Arc<TokioMutex<SharedState>>, epoch: u64, by: By, found: &Found, (bin, args, with): &Way, asked: (Option<&Subject>, Option<&Yes>)) -> Result<String, String> {
    let still = || if found.is_still() { Ok(()) } else { Err(CHANGED.to_string()) };
    launch_by(shared, epoch, by, (bin, None), args, asked, still).await?;
    Ok(format!("Abri {} com {with}.", called(found)))
}

fn is_entry(path: &Path) -> bool {
    path.extension().is_some_and(|end| low(&end.to_string_lossy()) == "desktop")
}

struct App {
    file: PathBuf,
    name: String,
}

fn data_dirs() -> Vec<PathBuf> {
    let own = std::env::var_os("XDG_DATA_HOME").map_or_else(|| crate::daemon::home().join(".local/share"), PathBuf::from);
    let dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    std::iter::once(own).chain(dirs.split(':').map(PathBuf::from)).collect()
}

/// The app of the user for this kind of file, from the files where a desktop keeps it: no program is asked. Chosen for
/// the kind that was seen, and the app gets the path: a file that changed meanwhile is read by that app, and is not run.
fn app_for(mime: &str) -> Option<App> {
    let own = std::env::var_os("XDG_CONFIG_HOME").map_or_else(|| crate::daemon::home().join(".config"), PathBuf::from);
    let shared = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    let configs: Vec<PathBuf> = std::iter::once(own).chain(shared.split(':').map(PathBuf::from)).collect();
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    chosen_for(mime, &configs, &data_dirs(), &desktops)
}

/// What the user chose, then what the system did, then any app that says it opens this. An app that is not there any
/// more does not count, and one that is a terminal ends the search.
fn chosen_for(mime: &str, configs: &[PathBuf], data: &[PathBuf], desktops: &str) -> Option<App> {
    let apps: Vec<PathBuf> = data.iter().map(|dir| dir.join("applications")).collect();
    let listed = |file: PathBuf, group: &str| -> Vec<String> {
        let text = fs::read_to_string(file).unwrap_or_default();
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                inside = line == group;
            } else if let Some(ids) = line.strip_prefix(mime).and_then(|rest| rest.trim_start().strip_prefix('=')).filter(|_| inside) {
                return ids.split(';').map(str::trim).filter(|id| !id.is_empty()).map(String::from).collect();
            }
        }
        Vec::new()
    };
    let names: Vec<String> = desktops.split(':').filter(|name| !name.is_empty()).map(|name| format!("{name}-mimeapps.list")).chain(["mimeapps.list".into()]).collect();
    let chosen = configs.iter().chain(&apps).flat_map(|dir| names.iter().map(|name| dir.join(name)));
    chosen
        .flat_map(|file| listed(file, "[Default Applications]"))
        .chain(apps.iter().flat_map(|dir| listed(dir.join("mimeinfo.cache"), "[MIME Cache]")))
        .find_map(|id| desktop_file(&id, &apps))
        .and_then(app_called)
}

fn desktop_file(id: &str, apps: &[PathBuf]) -> Option<PathBuf> {
    apps.iter().map(|dir| dir.join(id)).find(|file| !id.contains('/') && file.is_file())
}

/// The kind that the system has for a name: `globs` has a line for each, as "50:text/x-python:*.py". The heavier
/// counts, and of two the longer.
fn mime_of(name: &str, globs: &str) -> Option<String> {
    let name = low(name);
    let fits = |glob: &str| glob.strip_prefix('*').map_or(name == low(glob), |end| !end.contains(['*', '?', '[']) && name.ends_with(&low(end)));
    let lines = globs.lines().filter(|line| !line.starts_with('#')).filter_map(|line| {
        let mut parts = line.split(':');
        Some((parts.next()?.parse::<u32>().ok()?, parts.next()?, parts.next()?))
    });
    lines.filter(|(_, _, glob)| fits(glob)).max_by_key(|(weight, _, glob)| (*weight, glob.len())).map(|(_, mime, _)| mime.to_string())
}

/// The app in this desktop entry, unless it is a terminal.
fn app_called(file: PathBuf) -> Option<App> {
    let entry = fs::read_to_string(&file).ok()?;
    app_in(&entry).map(|name| App { file, name })
}

/// The name of the app of a desktop entry, unless it is a terminal or needs one.
fn app_in(entry: &str) -> Option<String> {
    let main = entry.split("\n[").find(|part| part.trim_start_matches('[').starts_with("Desktop Entry]"))?;
    let get = |key: &str| main.lines().find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('=')).map(str::trim);
    let exec = get("Exec")?;
    let terminal = get("Terminal").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let runs_one = exec.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'')).any(|w| lume_dive_core::is_terminal(w.rsplit('/').next().unwrap_or(w)));
    (!terminal && !runs_one).then(|| shown(get("Name").unwrap_or("o programa padrão")))
}

fn find(name: &str, wanted: Wanted, roots: &[PathBuf], home: &Path, until: Instant, seen: &Mutex<Search>) {
    find_among(name, wanted, roots, home, until, seen, (MOST_SEEN, MOST_FOLDERS));
}

fn find_among(name: &str, wanted: Wanted, roots: &[PathBuf], home: &Path, until: Instant, seen: &Mutex<Search>, (most, most_folders): (usize, usize)) {
    let name = low(name);
    let add = |change: &dyn Fn(&mut Search)| change(&mut seen.lock().unwrap_or_else(|e| e.into_inner()));
    if name.is_empty() || name.contains('/') || is_closed(&name) {
        return add(&|seen| seen.whole = [true; 2]);
    }
    add(&|seen| seen.spelled = name.contains(['_', '-', '.']));
    // What could not be read: a part with such a place was not seen whole.
    let mut unread = [false; 2];
    let mut real: Vec<PathBuf> = Vec::new();
    for root in roots {
        if enter(root) {
            real.extend(fs::canonicalize(root));
        } else {
            unread[COMMON] = true;
        }
    }
    let home: Vec<PathBuf> = fs::canonicalize(home).into_iter().collect();
    let all: Vec<PathBuf> = real.iter().chain(&home).cloned().collect();
    // `false` when it may be the one, and another search hangs on it.
    let hit = |part: usize, path: &Path, called: &str| {
        let exact = is_called(called, &name);
        let near = !exact && is_same(called, &name);
        if !exact && !near && !is_like(called, &name) {
            return true;
        }
        if !enter(path) {
            return false;
        }
        let Some(real) = inside(path, &all) else { return true };
        let Some(found) = look(&real) else {
            if exact && wanted != Wanted::Folder && is_locked(&real) {
                add(&|seen| seen.locked = true);
            }
            return true;
        };
        let fits = match wanted {
            Wanted::Either => true,
            Wanted::Folder => found.kind == Kind::Folder,
            Wanted::File => found.kind != Kind::Folder,
        };
        add(&|seen| {
            if exact {
                // The very name of something that a link had shown by another one.
                seen.near.retain(|(_, f)| f.path != found.path);
            }
            let known = seen.exact.iter().chain(&seen.near).map(|(_, f)| f).chain(&seen.alike).any(|f| f.path == found.path);
            if fits && !known && exact && seen.exact.len() < MOST {
                seen.exact.push((part, found.clone()));
            } else if fits && !known && near && seen.near.len() < MOST {
                seen.near.push((part, found.clone()));
            } else if fits && !known && !exact && !near && seen.alike.len() < MOST {
                seen.alike.push(found.clone());
            }
        });
        true
    };
    // A root is a folder with a name too: "abre a pasta Downloads".
    for root in &real {
        unread[COMMON] |= !hit(COMMON, root, &low(&root.file_name().unwrap_or_default().to_string_lossy()));
    }
    let mut read = 0;
    for (part, from) in [(COMMON, &real), (REST, &home)] {
        // Level by level: what is near comes first when the time ends, and code after all the rest.
        let mut folders: VecDeque<PathBuf> = from.iter().cloned().collect();
        let mut code = VecDeque::new();
        while let Some(folder) = folders.pop_front().or_else(|| code.pop_front()) {
            if Instant::now() >= until {
                return;
            }
            if !enter(&folder) {
                unread[part] = true;
                continue;
            }
            let Ok(entries) = fs::read_dir(&folder) else { continue };
            for entry in entries.flatten() {
                read += 1;
                if Instant::now() >= until || read > most {
                    return;
                }
                let called = low(&entry.file_name().to_string_lossy());
                if is_closed(&called) {
                    continue;
                }
                let path = entry.path();
                if part == REST && real.contains(&path) {
                    continue;
                }
                unread[part] |= !hit(part, &path, &called);
                enter(&folder);
                // Never through a link: it may lead anywhere.
                if entry.file_type().is_ok_and(|t| t.is_dir()) && !FILLED.contains(&called.as_str()) {
                    let of_code = part == REST && CODE.contains(&called.as_str());
                    if folders.len() + code.len() >= most_folders {
                        unread[part] = true;
                    } else if of_code {
                        code.push_back(path);
                    } else {
                        folders.push_back(path);
                    }
                }
            }
        }
        add(&|seen| seen.whole[part] = !unread[part]);
    }
}

/// Where `path` leads, when that is still inside one of the roots and not closed on the way.
fn inside(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    let real = fs::canonicalize(path).ok()?;
    let rest = roots.iter().find_map(|root| real.strip_prefix(root).ok())?;
    (!rest.components().any(|c| is_closed(&low(&c.as_os_str().to_string_lossy())))).then_some(real.clone())
}

/// The whole name, or the name without its ending. Both in the form of [`low`].
fn is_called(called: &str, name: &str) -> bool {
    called == name || called.rsplit_once('.').is_some_and(|(stem, _)| stem == name)
}

/// As [`is_called`], whatever is between the words: nobody says it, so "gastos 2025" is "gastos_2025.xlsx". With
/// "gastos-2025.xlsx" beside it there are two, and the user is asked.
fn is_same(called: &str, name: &str) -> bool {
    // Nothing is copied: this is asked of every name in the home.
    let between = |b: u8| matches!(b, b' ' | b'_' | b'-' | b'.');
    let same = |text: &str| text.len() == name.len() && text.bytes().zip(name.bytes()).all(|(a, b)| a == b || between(a) && between(b));
    same(called) || called.rsplit_once('.').is_some_and(|(stem, _)| same(stem))
}

/// All the words of `name` are in it.
fn is_like(called: &str, name: &str) -> bool {
    name.chars().count() >= 3 && name.split_whitespace().all(|word| called.contains(word))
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

/// A file that is there, and that the user may not read.
fn is_locked(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|is| is.is_file()) && fs::File::open(path).is_err_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied)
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

/// The documents that open without a question, by the ending of the name.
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

/// The name of the file that `name` looks like, if it does: "dados.csv", "~/caso/dados.csv", and "dados csv" of who says it aloud.
pub(crate) fn like_a_file(name: &str) -> Option<String> {
    let name = bare(name);
    let last = Path::new(name).file_name()?.to_string_lossy().into_owned();
    if name.starts_with('/') || name.starts_with("~/") || has_known_end(&last) {
        return Some(last);
    }
    let (stem, end) = last.trim().rsplit_once(char::is_whitespace)?;
    let file = format!("{}.{end}", stem.trim_end());
    has_known_end(&file).then_some(file)
}

/// Whether a name ends as one of the documents does.
pub(crate) fn has_known_end(name: &str) -> bool {
    low(name).rsplit_once('.').is_some_and(|(_, end)| TYPES.iter().any(|(known, _)| *known == end))
}

fn kind_of(path: &Path, mode: u32, start: &[u8]) -> Kind {
    let runs = mode & 0o111 != 0
        || [&b"\x7fELF"[..], b"#!", b"MZ", b"\xef\xbb\xbf#!", b"\xca\xfe\xba\xbe"].iter().any(|magic| start.starts_with(magic))
        || start.windows(15).any(|w| w == b"[Desktop Entry]");
    let end = path.extension().map(|e| low(&e.to_string_lossy())).unwrap_or_default();
    match TYPES.iter().find(|(known, _)| *known == end) {
        Some((_, mime)) if !runs => Kind::Document(mime),
        _ => Kind::Program,
    }
}

fn place(file: &Found, home: &Path) -> String {
    let folder = file.folder();
    folder.strip_prefix(home).map_or_else(|_| folder.display().to_string(), |rest| format!("~/{}", rest.display()))
}

fn called(file: &Found) -> String {
    shown(&file.path.file_name().unwrap_or_default().to_string_lossy())
}

/// What is done with what was found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// It opens, without a question.
    Open(Found),
    /// One that may run: the user says yes first.
    Ask(Found),
    /// Which one: the words for the user, and up to three in the order they are shown.
    Which(String, Vec<Found>),
    Say(String),
}

/// `name` as the user wrote it. No model hears any of this.
pub(crate) fn next(name: &str, search: &Search, home: &Path) -> Next {
    let program = |f: &Found| f.kind == Kind::Program;
    if let Some(one) = search.only().filter(|f| !program(f)) {
        return Next::Open(one.clone());
    }
    let exact = !search.exact.is_empty();
    let found: Vec<&Found> = if exact { search.exact.iter().map(|(_, f)| f).collect() } else { search.alike.iter().collect() };
    let whole = search.is_whole();
    if search.locked && !exact {
        return Next::Say(format!("Achei \"{}\", {LOCKED}. Então não abri.", shown(name)));
    }
    match found.as_slice() {
        [] if whole => Next::Say(format!("Não achei \"{}\" nas suas pastas.", shown(name))),
        [] => Next::Say(format!("Não terminei de procurar \"{}\" a tempo. Ele pode existir.", shown(name))),
        [one] if exact && whole => Next::Ask((*one).clone()),
        many => {
            let first: Vec<Found> = many.iter().take(3).map(|f| (*f).clone()).collect();
            let list: Vec<String> = first.iter().zip(1..).map(|(f, n)| format!("{n}) {} em {}", called(f), shown(&place(f, home)))).collect();
            let until_now = if whole { "" } else { " até agora" };
            let how = if exact { "" } else { " com nome parecido" };
            Next::Which(format!("Achei {}{how}{until_now}. Qual abro? {}", many.len(), list.join("; ")), first)
        }
    }
}

/// In lower case and without accents.
pub(crate) fn low(text: &str) -> String {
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
        fn all(&self, name: &str, wanted: Wanted) -> Search {
            let seen = Mutex::default();
            find(name, wanted, &roots(&self.0, None), &self.0, Instant::now() + Duration::from_secs(60), &seen);
            let mut seen = seen.into_inner().unwrap();
            assert!(seen.is_whole());
            seen.sort("");
            seen
        }
        fn paths(&self, name: &str) -> Vec<PathBuf> {
            let seen = self.all(name, Wanted::Either);
            seen.exact.into_iter().map(|(_, f)| f).chain(seen.alike).map(|f| f.path).collect()
        }
        fn next(&self, name: &str) -> Next {
            next(name, &self.all(name, Wanted::Either), &self.0)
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
        assert_eq!(home.all("fotos", Wanted::File).exact, []);
        assert_eq!(home.all("relatorio", Wanted::Folder).exact, []);
        // and in the rest of the home
        let file = home.put("Development/app/plano.md", b"x", 1);
        assert!(matches!(home.next("plano.md"), Next::Open(f) if f.path == file));
    }

    #[test]
    fn what_is_only_alike_is_asked_and_never_beside_an_exact_one() {
        let home = Home::new("alike");
        assert_eq!(home.next("relatorio"), Next::Say("Não achei \"relatorio\" nas suas pastas.".into()));
        home.put("Documents/Relatório antigo.pdf", b"%PDF", 1);
        for name in ["relatorio", "antigo relatorio"] {
            assert!(matches!(home.next(name), Next::Which(q, _) if q.contains("parecido") && q.contains("Relatório antigo.pdf")), "{name}");
        }
        let exact = home.put("Development/relatorio.pdf", b"%PDF", 900);
        assert!(matches!(home.next("relatorio"), Next::Open(f) if f.path == exact));
    }

    #[test]
    fn what_a_program_filled_opens_by_its_name_and_is_not_looked_into() {
        let home = Home::new("filled");
        for folder in FILLED {
            home.put(&format!("Development/app/{folder}/sub/nota.txt"), b"x", 1);
            assert!(matches!(home.next(folder), Next::Open(f) if f.path == home.0.join("Development/app").join(folder)), "{folder}");
        }
        assert_eq!(home.paths("nota.txt"), Vec::<PathBuf>::new());
    }

    #[test]
    fn half_a_search_opens_only_what_nothing_unseen_can_match() {
        let home = Home::new("half");
        let file = look(&home.put("Documents/a/nota.txt", b"x", 1)).unwrap();
        let of = |part, whole| next("nota.txt", &Search { exact: vec![(part, file.clone())], whole, ..Search::default() }, &home.0);
        assert!(matches!(of(COMMON, [true, false]), Next::Open(_)) && matches!(of(REST, [true, true]), Next::Open(_)));
        for (part, whole) in [(COMMON, [false, false]), (REST, [true, false]), (REST, [false, true])] {
            assert!(matches!(of(part, whole), Next::Which(q, _) if q.contains("até agora")), "{part} {whole:?}");
        }
        // One that is only near: spelled out it waits for all, for the very name may be in what nobody saw. By the words alone it
        // opens with the common folders seen when it is in one of them, and the user reads which one it was.
        for (spelled, part, whole, opens) in [
            (true, COMMON, [true, false], false), (true, COMMON, [false, false], false), (true, COMMON, [true, true], true), (true, REST, [true, true], true),
            (false, COMMON, [false, false], false), (false, REST, [false, true], false), (false, COMMON, [true, false], true), (false, REST, [true, false], false),
            (false, COMMON, [true, true], true), (false, REST, [true, true], true),
        ] {
            let mut seen = Search { near: vec![(part, file.clone())], spelled, whole, ..Search::default() };
            seen.sort("");
            let next = next("no ta.txt", &seen, &home.0);
            assert_eq!(matches!(next, Next::Open(_)), opens, "{spelled} {part} {whole:?}: {next:?}");
            assert!(opens || matches!(&next, Next::Which(q, _) if q.contains("até agora") && q.contains("nota.txt em ~/Documents/a")), "{next:?}");
            let told = opened("Abri nota.txt com Leitor.".into(), &seen, &file, &home.0);
            let rest = if whole == [true, true] { "" } else { "; não terminei de procurar no resto" };
            assert_eq!(told.user, format!("Abri nota.txt, de ~/Documents/a{rest}."));
            assert!(!told.model.contains("Documents"), "{told:?}");
        }
        // two of them are asked about, however they were said and whatever was seen
        let other = look(&home.put("Documents/b/no_ta.txt", b"x", 1)).unwrap();
        for (spelled, whole) in [(false, [true, false]), (false, [true, true]), (true, [true, true])] {
            let mut seen = Search { near: vec![(COMMON, file.clone()), (COMMON, other.clone())], spelled, whole, ..Search::default() };
            seen.sort("");
            assert!(matches!(next("no ta.txt", &seen, &home.0), Next::Which(q, _) if q.contains("Achei 2")), "{spelled} {whole:?}");
        }
    }

    #[test]
    fn a_document_of_the_common_folders_does_not_wait_for_the_rest() {
        let home = Home::new("large-home");
        let file = |path: &str, what: &[u8]| look(&home.put(path, what, 1)).unwrap();
        let (one, other) = (file("Documents/a/nota.txt", b"x"), file("Downloads/nota.txt", b"x"));
        let (code, program) = (file("Development/nota.txt", b"x"), file("Documents/nota.sh", b"x"));
        let half = |exact: &[(usize, &Found)], alike: &[&Found]| Search {
            exact: exact.iter().map(|(part, f)| (*part, (*f).clone())).collect(),
            alike: alike.iter().map(|f| (*f).clone()).collect(),
            whole: [true, false],
            ..Search::default()
        };
        let seen = half(&[(COMMON, &one)], &[&other]);
        assert_eq!(next("nota.txt", &seen, &home.0), Next::Open(one.clone()));
        let told = opened("Abri nota.txt com Leitor.".into(), &seen, &one, &home.0);
        assert_eq!(told.user, "Abri o de ~/Documents/a; não terminei de procurar no resto.");
        assert!(told.model.contains("Not all") && !told.model.contains("Documents"), "{told:?}");
        let whole = Search { whole: [true; 2], ..seen };
        assert_eq!(opened("Abri nota.txt com Leitor.".into(), &whole, &one, &home.0), Told::from("Abri nota.txt com Leitor.".to_string()));
        // two of them, one that is only alike, a program, and one that the common folders do not have
        for seen in [half(&[(COMMON, &one), (COMMON, &other)], &[]), half(&[(COMMON, &one), (REST, &code)], &[]), half(&[], &[&one]), half(&[(COMMON, &program)], &[]), half(&[(REST, &code)], &[])] {
            assert!(matches!(next("nota.txt", &seen, &home.0), Next::Which(why, _) if why.contains("até agora")), "{seen:?}");
        }
    }

    #[test]
    fn code_is_looked_into_after_all_the_rest() {
        let home = Home::new("code-last");
        for n in 0..40 {
            home.put(&format!("Development/app/{n}.txt"), b"x", 1);
        }
        home.put("Zebra/fundo/mais/alvo.txt", b"x", 1);
        home.put("Development/app/so-aqui.txt", b"x", 1);
        let look = |name: &str, most| {
            let seen = Mutex::default();
            find_among(name, Wanted::Either, &roots(&home.0, None), &home.0, Instant::now() + Duration::from_secs(60), &seen, (most, 1000));
            seen.into_inner().unwrap()
        };
        let seen = look("alvo.txt", 25);
        assert_eq!((seen.exact.len(), seen.whole), (1, [true, false]), "found before the code was read");
        assert_eq!(look("so-aqui.txt", 1000).exact.len(), 1, "and the code is still looked into");
        // the folders that every user has come before all of it, and are seen whole though the rest is cut short
        let wanted = home.put("Documents/a/gastos_2025.xlsx", b"PK", 1);
        for (said, opens) in [("gastos 2025", true), ("gastos-2025", false)] {
            let mut seen = look(said, 25);
            seen.sort("");
            assert_eq!(seen.whole, [true, false]);
            assert_eq!(matches!(next(said, &seen, &home.0), Next::Open(f) if f.path == wanted), opens, "{said}");
        }
        // the only one that was seen is of a project: it is asked about, with its folder
        home.put("Zebra/conta_de_luz.pdf", b"%PDF", 1);
        let mut seen = look("conta de luz", 25);
        seen.sort("");
        assert_eq!(seen.whole, [true, false]);
        assert!(matches!(next("conta de luz", &seen, &home.0), Next::Which(q, _) if q.contains("conta_de_luz.pdf em ~/Zebra")));
    }

    #[test]
    fn a_stop_ends_the_wait_for_a_new_folder() {
        let home = Home::new("stop");
        let st = SharedState::new(lume_dive_core::config::DiveConfig::default(), tokio::sync::broadcast::channel(16).0);
        let shared = Arc::new(TokioMutex::new(st));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let folder = NewFolder { name: "Viagem".into(), inside: Some(home.0.clone()) };
        let began = Instant::now();
        // the task is over: another one runs by now
        assert!(runtime.block_on(folder.confirm(&shared, 7)).contains("could not confirm"));
        assert!(began.elapsed() < Duration::from_millis(500), "{:?}", began.elapsed());
        fs::create_dir(home.0.join("Viagem")).unwrap();
        assert!(runtime.block_on(folder.confirm(&shared, 7)).contains("is there now"));
    }

    #[test]
    fn what_may_run_is_always_asked() {
        let home = Home::new("runs");
        for (name, start) in [
            ("a.sh", &b"echo"[..]), ("b.desktop", b"[Desktop Entry]"), ("c.AppImage", b"\x7fELF"), ("d", b"texto"), ("e.pdf", b"#!/bin/sh"),
            ("f.txt", b"\x7fELF"), ("g.png", b"# x\n[Desktop Entry]\n"), ("h.py", b"print()"), ("i.html", b"<p>"), ("j.jar", b"PK"), ("k.exe", b"MZ"),
        ] {
            home.put(&format!("Downloads/{name}"), start, 1);
            assert!(matches!(home.next(name), Next::Ask(f) if called(&f) == name && place(&f, &home.0) == "~/Downloads"), "{name}");
        }
        let file = home.put("Downloads/solto.pdf", b"%PDF", 1);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(home.next("solto.pdf"), Next::Ask(_)), "it may be run");
        symlink(home.put("Downloads/real.sh", b"x", 1), home.0.join("Downloads/foto.png")).unwrap();
        assert!(matches!(home.next("foto.png"), Next::Ask(f) if called(&f) == "real.sh"), "a link is what it leads to");
    }

    #[test]
    fn hidden_things_settings_and_keys_are_never_found() {
        let home = Home::new("closed");
        for path in [
            ".config/lumeos/dive.json", ".local/bin/nota.txt", "Documents/.oculto/nota.txt", "Documents/.nota.txt", "Documents/Chaves/nota.txt",
            "Documents/keyrings/nota.txt", "Documents/cofre.kdbx", "Documents/dive-gemini.key.new", "Documents/id.pem",
        ] {
            home.put(path, b"x", 1);
        }
        for name in ["dive.json", "nota.txt", "nota", ".nota.txt", "cofre", "cofre.kdbx", "gemini", "dive-gemini.key.new", "id.pem", "id", "chaves", "lumeos", "../nota.txt", ""] {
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
        let other = Home::new("links-out");
        let out = other.put("fora/segredo.txt", b"x", 1);
        let hidden = home.put(".config/a.txt", b"x", 1);
        symlink(&out, home.0.join("Documents/segredo.txt")).unwrap();
        symlink(&hidden, home.0.join("Documents/a.txt")).unwrap();
        symlink(other.0.join("fora"), home.0.join("Documents/fora")).unwrap();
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
        // newer, but in the rest of the home, and one older in the folder that Files shows
        home.put("Development/nota.txt", b"x", 1);
        let mut search = home.all("nota.txt", Wanted::Either);
        search.sort("a");
        assert!(search.exact[0].1.path.ends_with("a/nota.txt") && search.exact[4].0 == REST);
        search.sort("");
        let next = next("nota.txt", &search, &home.0);
        let Next::Which(question, shown) = next else { panic!("{next:?}") };
        let at = |n: usize, folder: &str| question.contains(&format!("{n}) nota.txt em ~/Documents/{folder}"));
        assert!(question.contains("Achei 5") && at(1, "b") && at(2, "d") && at(3, "c") && !question.contains("Documents/a"), "{question}");
        // and the answer is one of these, by its number or its folder, once
        let answer = |said: &str| Waiting(shown.clone()).answer(said);
        for (said, folder) in [("1", "b"), ("o segundo", "d"), ("a terceira", "c"), ("a da pasta d", "d"), ("b", "b"), ("um", "b"), ("opção um", "b"), ("o número um", "b"), ("abre o 2, por favor", "d"), ("o segundo arquivo", "d"),
            ("um, por favor", "b"), ("o um", "b"), ("d", "d"), ("abre o da pasta d", "d"), ("o que está em d, por favor", "d"), ("não, o segundo", "d"), ("Não. A da pasta c", "c"),
        ] {
            assert!(matches!(answer(said), Some(Request::This(f)) if f.path == home.0.join(format!("Documents/{folder}/nota.txt"))), "{said}");
        }
        for said in ["4", "b ou d", "", "um ou dois", "o primeiro e o segundo", "abre o segundo vídeo da página", "não, abre o firefox", "não é a da pasta d, é outra coisa",
            // "um" is an article here, and the folder is where something else goes
            "abre um arquivo", "abre um", "uma pasta", "open one file", "baixa a nota e salva em d", "abre a pasta d", "apaga o da pasta d", "abre outro na pasta d",
            "não, abre um arquivo", "o de d?",
        ] {
            assert_eq!(answer(said), None, "{said}");
        }
        for said in ["nenhum", "nenhum dos dois", "não quero o primeiro", "Não, obrigado.", "não é o 2", "nem um nem dois", "no", "cancela", "não o segundo", "não, nenhum", "não, não abre"] {
            assert_eq!(answer(said), Some(Request::Nothing), "{said}");
        }
    }

    #[test]
    fn a_search_that_hangs_says_so_in_time() {
        let began = Instant::now();
        let (free, stuck) = mpsc::channel::<()>();
        let said = timed::<Search>(began + PATIENCE, move |_| {
            let _ = stuck.recv();
        });
        assert_eq!(said, Search::default());
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        drop(free);
        let Next::Say(why) = next("nota", &said, Path::new("/home/a")) else { panic!() };
        assert!(why.contains("Não terminei") && !why.contains("Não achei"), "{why}");
        let (home, seen) = (Home::new("late"), Mutex::default());
        find("fotos", Wanted::Either, &roots(&home.0, None), &home.0, Instant::now(), &seen);
        assert_eq!(seen.into_inner().unwrap().whole, [false; 2], "it stops by itself too");
    }

    /// How long a home of many folders takes. Run it alone: `--ignored --nocapture how_long`.
    #[test]
    #[ignore = "measures"]
    fn how_long_a_large_home_takes() {
        for folders in [1_000, 5_000, 20_000] {
            let home = Home::new("large");
            for n in 0..folders {
                let dir = home.0.join(format!("Development/p{}/d{}/s{n}", n % 40, n % 400));
                fs::create_dir_all(&dir).unwrap();
                for file in 0..5 {
                    fs::write(dir.join(format!("arquivo-{file}.txt")), b"x").unwrap();
                }
            }
            home.put("Documents/a/alvo.pdf", b"%PDF", 1);
            for round in 0..3 {
                let (began, seen) = (Instant::now(), Mutex::default());
                find("alvo.pdf", Wanted::Either, &roots(&home.0, None), &home.0, began + Duration::from_secs(60), &seen);
                let whole = began.elapsed();
                let began = Instant::now();
                let real = search("alvo.pdf", Wanted::Either, roots(&home.0, None), home.0.clone(), "");
                println!("{folders} folders, round {round}: whole {whole:?}; with the limit {:?}, seen {:?}, opens {}", began.elapsed(), real.whole, real.only().is_some());
                std::thread::sleep(Duration::from_millis(50));
            }
        }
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
            assert!(matches!(next("nota", &at(&path, &home.0), &home.0), Next::Open(f) if f.path == file), "{path}");
        }
        home.put(".config/a.txt", b"x", 1);
        home.put("Development/id.pem", b"x", 1);
        symlink(home.0.join(".config/a.txt"), home.0.join("Development/a.txt")).unwrap();
        symlink(home.0.join("Development"), home.0.join(".atalho")).unwrap();
        for path in [
            "~/.atalho/app/nota.txt", "~/.config/a.txt", "~/Development/id.pem", "~/Development/a.txt", "~/Development/../.config/a.txt", "/etc/passwd", "/etc", "nota.txt",
            "~/nada.txt", "",
        ] {
            assert_eq!(at(path, &home.0).exact, [], "{path}");
        }
    }

    #[test]
    fn a_name_alone_answers_once_and_for_a_while() {
        let now = Instant::now();
        let mut asked = NameAsked::default();
        assert!(asked.take(now).is_none(), "nobody asked");
        asked.ask(now);
        let waiting = asked.take(now + Duration::from_secs(30)).unwrap();
        assert_eq!(waiting.answer(" «relatório.pdf». "), Some(Request::Name("relatório.pdf".into(), Wanted::Either)));
        assert!(asked.take(now).is_none(), "once");
        asked.ask(now);
        assert!(asked.take(now + Duration::from_secs(31)).is_none(), "too late");
        for said in ["", "a\nb", "por que você não abriu?", "deixa isso para lá e me conta como foi o dia de ontem"] {
            assert_eq!(Waiting::default().answer(said), None, "{said}");
        }
        assert_eq!(Waiting::default().answer("~/a/b.pdf"), Some(Request::Path("~/a/b.pdf".into())));
    }

    #[test]
    fn a_request_to_open_one_thing_is_known_by_its_words() {
        let name = |name: &str, wanted| Some(Request::Name(name.into(), wanted));
        let guess = |name: &str, wanted| Some(Request::Guess(name.into(), wanted));
        for (said, wants) in [
            ("abre a pasta Fotos", guess("Fotos", Wanted::Folder)),
            ("Abra o arquivo Relatório Final, por favor.", None),
            ("Abra o arquivo Relatório Final por favor", guess("Relatório Final", Wanted::File)),
            ("abre o arquivo relatório.pdf", name("relatório.pdf", Wanted::File)),
            ("abre relatório.pdf", name("relatório.pdf", Wanted::Either)),
            ("abre a pasta \"Contas e Notas\"", name("Contas e Notas", Wanted::Folder)),
            ("abre a planilha chamada gastos no Files", name("gastos", Wanted::File)),
            ("abre ~/Development/app", Some(Request::Path("~/Development/app".into()))),
            ("abre as configurações de som", Some(Request::Page("audio"))),
            ("open settings for sound", Some(Request::Page("audio"))),
            // for the router and the model
            ("abre o firefox", None),
            ("abre o relatório", None),
            ("abre as configurações", None),
            ("abre as configurações do Dive", None),
            ("abre relatório.pdf e resume", None),
            ("abre a pasta Fotos e apaga tudo", None),
            ("fecha relatório.pdf", None),
            ("abre", None),
        ] {
            assert_eq!(request(said), wants, "{said}");
        }
    }

    /// What begins with the kind of a file and is no name of one, in the words of every day.
    const NO_NAMES: &[&str] = &[
        "abre a pasta dos documentos", "abre a pasta do projeto", "abre a pasta Enviados no Gmail", "abre a pasta de spam",
        "abre a foto do perfil", "abre a imagem do logo", "abre o vídeo do curso", "abre o documento da ata", "abre a foto do perfil dela", "abre a foto dela no Instagram", "abre o vídeo do YouTube", "abre a música da Anitta no Spotify",
        "abre a planilha de gastos no navegador", "abre o arquivo mais recente", "abre o arquivo que eu baixei ontem", "abre a imagem maior", "abre o documento novo",
        "abre o vídeo em tela cheia", "abre o documento em outra aba", "abre a imagem em uma nova aba", "abre a apresentação em modo de slides",
        "abre o anexo fatura.pdf", "abre o link relatorio.pdf", "open https://site.com/a.pdf", "abre site.com/manual.pdf",
        // with an article and in the plural
        "abre as fotos da viagem", "abre os arquivos do projeto", "abre os documentos da empresa", "abre as músicas da Anitta", "abre os vídeos do canal",
        "open the photos from the trip",
        // the kind comes first in English, and is not what opens
        "open the File menu", "open the file manager", "open the file explorer", "open the video player", "open video settings",
        "open the document properties", "open the folder options", "open the file tab",
    ];

    /// Triagem of 2026-12-24, G4: "open the File menu" was told that there is no file "menu", and never got to a model.
    #[test]
    fn what_only_may_be_a_name_goes_on_when_nothing_has_it() {
        let home = Home::new("guess");
        let photos = home.0.join("Pictures/Fotos");
        home.put("Documents/Relatório Final.pdf", b"%PDF", 1);
        home.put("Pictures/capa.png", b"x", 1);
        for file in ["Pictures/perfil.png", "Pictures/logo.png", "Videos/curso.mp4", "Documents/ata.pdf"] {
            home.put(file, b"x", 1);
        }
        // nothing that is only like it opens for a guess, and the "menu" of a project is no menu.txt of the user
        home.put("Documents/Gastos de gastos no navegador.ods", b"PK", 1);
        home.put("Development/app/menu.txt", b"x", 1);
        crate::daemon::tests::HOME.set(Some(home.0.clone()));
        let config = lume_dive_core::config::DiveConfig {
            enabled: true,
            app_aliases: vec![lume_dive_core::config::AppAlias { spoken: "foto capa".into(), command: "album".into() }],
            ..Default::default()
        };
        let mut st = SharedState::new(config, tokio::sync::broadcast::channel(16).0);
        st.status.mode = lume_wm::DiveMode::Act;
        let shared = Arc::new(TokioMutex::new(st));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for said in NO_NAMES {
            assert_eq!(runtime.block_on(asked(&shared, said)), None, "{said}");
        }
        // the search has 300 ms, and the machine of the tests may be busy
        let opens = |said: &str| (0..20).find_map(|_| match runtime.block_on(asked(&shared, said)) {
            Some(Request::Seen(_, seen)) => seen.only().map(|found| found.path.clone()),
            None => None,
            other => panic!("{said}: {other:?}"),
        });
        for said in ["abre a pasta Fotos", "Abre a pasta fotos, por favor", "open the folder Fotos"] {
            assert_eq!(opens(said).as_deref(), Some(&*photos), "{said}");
        }
        // after a "de" too, and a name that has one is a name
        home.put("Documents/Da Vinci/a.txt", b"x", 1);
        home.put("Documents/Vinci/a.txt", b"x", 1);
        for (said, folder) in [("abre a pasta de downloads", "Downloads"), ("abre a pasta das fotos", "Pictures/Fotos"), ("abre a pasta Da Vinci", "Documents/Da Vinci"), ("abre a pasta Vinci", "Documents/Vinci")] {
            assert_eq!(opens(said), Some(home.0.join(folder)), "{said}");
        }
        // what stands between the words is not said, and one word more or less is another name
        home.put("Documents/gastos_2025.xlsx", b"PK", 1);
        assert_eq!(opens("abre a planilha gastos 2025"), Some(home.0.join("Documents/gastos_2025.xlsx")));
        for said in ["abre a planilha gastos", "abre a planilha gastos 2025 final", "abre a planilha gastos2025"] {
            assert_eq!(runtime.block_on(asked(&shared, said)), None, "{said}");
        }
        home.put("Downloads/gastos-2025.xlsx", b"PK", 1);
        let two = (0..20).any(|_| matches!(runtime.block_on(asked(&shared, "abre a planilha gastos 2025")), Some(Request::Seen(_, seen)) if seen.exact.len() == 2 && seen.only().is_none()));
        assert!(two, "it asks which one");
        // who writes one of the two as it is means that one, with its ending or without, wherever the other is
        for (said, file) in [
            ("abre a planilha gastos_2025", "Documents/gastos_2025.xlsx"), ("abre a planilha gastos-2025", "Downloads/gastos-2025.xlsx"),
            ("abre a planilha chamada gastos_2025.xlsx", "Documents/gastos_2025.xlsx"), ("abre gastos-2025.xlsx", "Downloads/gastos-2025.xlsx"),
        ] {
            let Some(Request::Name(name, _) | Request::Guess(name, _)) = request(said) else { panic!("{said}") };
            assert_eq!(home.next(&name), Next::Open(look(&home.0.join(file)).unwrap()), "{said}");
        }
        home.put("Development/app/gastos 2025.xlsx", b"PK", 1);
        // the words alone, spoken or written, do not say which: a space is no proof that it is the one with a space
        let Next::Which(why, _) = home.next("gastos 2025") else { panic!("it asks") };
        for one in ["gastos 2025.xlsx em ~/Development/app", "gastos_2025.xlsx em ~/Documents", "gastos-2025.xlsx em ~/Downloads"] {
            assert!(why.contains("Achei 3.") && why.contains(one), "{why}");
        }
        assert!(matches!(home.next("gastos 2025.xlsx"), Next::Open(f) if f.path.ends_with("app/gastos 2025.xlsx")), "with its ending it is spelled out");
        // two with the very name are two
        home.put("Pictures/gastos_2025.xlsx", b"PK", 1);
        assert!(matches!(home.next("gastos_2025"), Next::Which(why, _) if why.contains("Achei 2.")));
        assert_eq!(opens("abre o arquivo Relatório Final"), Some(home.0.join("Documents/Relatório Final.pdf")));
        // what is a name for sure is told to be missing, as ever
        for said in ["abre nada.pdf", "abre a pasta \"Nada\"", "abre o arquivo chamado nada", "abre ~/nada"] {
            assert!(matches!(runtime.block_on(asked(&shared, said)), Some(Request::Name(..) | Request::Path(_))), "{said}");
        }
        // an app of the user, and a menu, are not passed over for a file of that name without a word
        assert!(opens("abre a imagem capa").is_some());
        home.put("Documents/menu.txt", b"x", 1);
        for (said, file) in [("abre a foto capa", "Pictures/capa.png"), ("open the File menu", "Documents/menu.txt")] {
            let either = (0..20).find_map(|_| runtime.block_on(asked(&shared, said))).unwrap();
            let Request::Either(request, seen) = &either else { panic!("{either:?}") };
            assert!(request == said && seen.exact.len() == 1 && seen.exact[0].1.path == home.0.join(file), "{either:?}");
            for (answer, other) in [
                ("o menu", true), ("2", true), ("o segundo", true), ("o programa.", true), ("um menu", true), ("um programa", true), ("É o menu!", true),
                ("o menu, por favor", true), ("a opção 2", true), ("abre o menu", true), ("1", false), ("um", false), ("opção um", false), ("o menu ou o programa", false), ("nenhum dos dois", false), ("o primeiro", false),
                // each is a new request, and opens nothing by itself
                ("abre o menu Editar", false), ("não, o menu", true), ("não quero o menu", false), ("um menu bonito", false), ("abre um arquivo", false), ("o menu?", false),
            ] {
                let why = runtime.block_on(open(&shared, 0, By::Old, either.clone())).unwrap_err();
                assert!(why.user.contains("Qual abro? 1) ") && why.user.ends_with("; 2) o menu ou programa") && is_said_to_the_user(&why.user), "{why:?}");
                assert!(!why.model.contains("Documents") && !why.model.contains("Pictures"), "{why:?}");
                let mut st = runtime.block_on(shared.lock());
                assert_eq!(st.name_asked.other(answer, Instant::now()).as_deref(), other.then_some(said), "{answer}");
                let file = st.name_asked.take(Instant::now()).and_then(|waiting| waiting.answer(answer));
                assert_eq!(matches!(file, Some(Request::This(_))), ["1", "um", "opção um", "o primeiro"].contains(&answer), "{answer}: {file:?}");
                assert_eq!(file == Some(Request::Nothing), ["não quero o menu", "nenhum dos dois"].contains(&answer), "{answer}: {file:?}");
            }
            // stopped before it was asked: there is nothing to answer
            assert_eq!(runtime.block_on(open(&shared, 7, By::Old, either.clone())).unwrap_err().user, crate::daemon::STOPPED);
            assert!(runtime.block_on(shared.lock()).name_asked.take(Instant::now()).is_none());
            // too late, and once
            runtime.block_on(open(&shared, 0, By::Old, either.clone())).unwrap_err();
            let mut st = runtime.block_on(shared.lock());
            assert_eq!(st.name_asked.other("o menu", Instant::now() + Duration::from_secs(31)), None);
            assert_eq!(st.name_asked.other("o menu", Instant::now()), None);
        }
        // who says the kind in Portuguese means the file
        let both = (0..20).any(|_| matches!(runtime.block_on(asked(&shared, "abre o arquivo menu")), Some(Request::Seen(_, seen)) if seen.exact.len() == 2));
        assert!(both, "menu.txt of the user and the one of a project, and no menu of the screen");
        assert_eq!(opens("abre a imagem capa"), Some(home.0.join("Pictures/capa.png")));
        // and where the Dive does not act nothing is looked for
        runtime.block_on(shared.lock()).status.mode = lume_wm::DiveMode::Guide;
        assert_eq!(runtime.block_on(asked(&shared, "abre a pasta Fotos")), None);
        crate::daemon::tests::HOME.set(None);
    }

    #[test]
    fn a_model_hears_how_many_there_are_and_not_where() {
        let home = Home::new("which");
        for folder in ["Divorcio", "Contas"] {
            home.put(&format!("Documents/{folder}/ata.pdf"), b"%PDF", 1);
        }
        crate::daemon::tests::HOME.set(Some(home.0.clone()));
        let st = SharedState::new(lume_dive_core::config::DiveConfig::default(), tokio::sync::broadcast::channel(16).0);
        let shared = Arc::new(TokioMutex::new(st));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        // the search has 300 ms, and the machine of the tests may be busy
        let mut tries = (0..20).map(|_| runtime.block_on(open(&shared, 0, By::Old, Request::Name("ata.pdf".into(), Wanted::Either))).unwrap_err());
        let why = tries.find(|why| why.user.contains("Achei 2")).unwrap();
        // and nothing is opened, nor said to have failed, for a no
        assert_eq!(runtime.block_on(open(&shared, 0, By::Old, Request::Nothing)), Ok(Told::from("Certo, não abri nada.".to_string())));
        let waits = || runtime.block_on(shared.lock()).name_asked.take(Instant::now()).is_some();
        assert!(waits(), "the answer is waited for");
        // stopped before it was asked
        assert!((0..20).any(|_| runtime.block_on(open(&shared, 7, By::Old, Request::Name("ata.pdf".into(), Wanted::Either))).unwrap_err().user == crate::daemon::STOPPED));
        assert!(!waits(), "and no answer is waited for");
        crate::daemon::tests::HOME.set(None);
        assert!(why.user.contains("Divorcio") && why.user.contains("Contas"), "{why:?}");
        assert!(why.model.contains("found 2") && !["Divorcio", "Contas", "Documents"].iter().any(|name| why.model.contains(name)), "{why:?}");
    }

    /// `said` right after the Dive asked for a name, with `home` as the home.
    fn after_the_question(home: &Home, said: &str) -> Option<Request> {
        crate::daemon::tests::HOME.set(Some(home.0.clone()));
        let st = SharedState::new(lume_dive_core::config::DiveConfig::default(), tokio::sync::broadcast::channel(16).0);
        let shared = Arc::new(TokioMutex::new(st));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut found = None;
        // the search has 300 ms, and the machine of the tests may be busy
        for _ in 0..20 {
            found = runtime.block_on(Waiting::default().request(&shared, said));
            if found.is_some() {
                break;
            }
        }
        crate::daemon::tests::HOME.set(None);
        found
    }

    #[test]
    fn a_new_request_after_the_question_is_a_new_request() {
        let home = Home::new("new-request");
        home.put("Documents/ata", b"x", 1);
        for said in ["resume a página", "pesquisa por notebooks", "qual é a capital da França", "abre o steam", "deixa pra lá"] {
            assert_eq!(after_the_question(&home, said), None, "{said}");
        }
        // what looks like a file, or is the name of something
        let name = |name: &str| Some(Request::Name(name.into(), Wanted::Either));
        assert_eq!(after_the_question(&home, "relatório.pdf"), name("relatório.pdf"), "it says that it did not find it");
        assert_eq!(after_the_question(&home, "ata"), name("ata"));
        assert_eq!(after_the_question(&home, "Fotos"), name("Fotos"));
    }

    #[test]
    fn a_model_opens_only_what_the_user_called_a_file() {
        let name = |name: &str, wanted| Some(Request::Name(name.into(), wanted));
        for (asked, said, wants) in [
            ("abre o relatório.pdf e resume", "relatório.pdf", name("relatório.pdf", Wanted::Either)),
            ("abre a pasta Fotos e conta quantas tem", "Fotos", name("Fotos", Wanted::Folder)),
            ("abre a pasta 🎉 e conta quantos arquivos tem", "🎉", name("🎉", Wanted::Folder)),
            ("abre a pasta 🎉 e conta", "🎈", None),
            ("pega o arquivo chamado Ata Final e lê", "ata final", name("ata final", Wanted::File)),
            // an app, a name of the page, a name of the model
            ("abre o steam e joga", "steam", None),
            ("resume essa página", "fatura.pdf", None),
            ("abre a pasta Fotos", "Documentos", None),
            ("abre as fotos da pasta", "fotos", None),
            // a part of the screen, unless it is called so
            ("open the File menu", "menu", None),
            ("open the file called menu", "menu", name("menu", Wanted::File)),
            ("abre o arquivo menu", "menu", name("menu", Wanted::File)),
        ] {
            assert_eq!(in_request(asked, said), wants, "{asked}: {said}");
        }
    }

    #[test]
    fn nothing_opens_a_terminal_not_even_with_a_yes() {
        crate::daemon::tests::stack::stays_within("named::nothing_opens_a_terminal_not_even_with_a_yes", nothing_opens_a_terminal_not_even_with_a_yes_now);
    }

    async fn nothing_opens_a_terminal_not_even_with_a_yes_now() {
        let home = Home::new("terminal");
        let entry = |name: &str, rest: &str| look(&home.put(&format!("Downloads/{name}.desktop"), format!("[Desktop Entry]\nName=x\n{rest}\n").as_bytes(), 1)).unwrap();
        for (n, rest) in ["Exec=vim\nTerminal=true", "Exec=foot", "Exec=/usr/bin/kitty -e sh", "Exec=sh -c 'foot'", "Exec=env \"lume-term\"", "Icon=x"].iter().enumerate() {
            let found = entry(&format!("t{n}"), rest);
            assert_eq!(found.kind, Kind::Program);
            assert!(way(&found).await.is_err_and(|why| why.contains("terminal")), "{rest}");
        }
        let (bin, args, _) = way(&entry("jogo", "Exec=/usr/bin/jogo")).await.unwrap();
        assert_eq!((bin.as_str(), args[0].as_str(), args.len()), ("gio", "launch", 2));
        for (name, opens) in [("foot", false), ("lume-term", false), ("jogo", true)] {
            let path = home.put(&format!("Downloads/{name}"), b"\x7fELF", 1);
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(way(&look(&path).unwrap()).await.is_ok(), opens, "{name}");
        }
        // the app that the system has for a kind of file
        let dir = home.0.join("share");
        home.put("share/applications/foot.desktop", b"[Desktop Entry]\nName=Foot\nExec=foot %f\n", 1);
        home.put("share/applications/leitor.desktop", b"[Desktop Entry]\nName=Leitor\nExec=leitor %f\n", 1);
        let apps = [dir.join("applications")];
        let app = |id: &str| app_called(desktop_file(id, &apps)?).map(|app| app.name);
        assert_eq!((app("foot.desktop"), app("leitor.desktop").as_deref(), app("../applications/leitor.desktop")), (None, Some("Leitor"), None));
    }

    #[test]
    fn the_app_for_a_kind_is_the_one_the_user_chose() {
        let home = Home::new("chosen");
        let entry = |id: &str, rest: &str| home.put(&format!("share/applications/{id}.desktop"), format!("[Desktop Entry]\nName={id}\n{rest}\n[Desktop Action new]\nExec=foot\n").as_bytes(), 1);
        entry("org.gnome.Papers", "Exec=papers %U");
        entry("libreoffice-writer", "Exec=/usr/bin/env A=1 \"/usr/lib/libreoffice\" --writer %U");
        entry("vim", "Exec=vim %F\nTerminal=true");
        home.put("share/applications/mimeinfo.cache", b"[MIME Cache]\napplication/pdf=gone.desktop;org.gnome.Papers.desktop;\ntext/plain=libreoffice-writer.desktop;\n", 1);
        let (configs, data) = ([home.0.join("config"), home.0.join("etc")], [home.0.join("none"), home.0.join("share")]);
        let app = |mime: &str| chosen_for(mime, &configs, &data, "lumeos:cosmic").map(|app| app.name);
        let is = |name: &str| Some(name.to_string());
        assert_eq!(app("application/pdf"), is("org.gnome.Papers"), "any that opens it, and one that is gone does not count");
        assert_eq!(app("text/plain"), is("libreoffice-writer"));
        assert_eq!((app("image/png"), app("application/pd")), (None, None));
        home.put("etc/mimeapps.list", b"[Default Applications]\napplication/pdf=libreoffice-writer.desktop\n", 1);
        assert_eq!(app("application/pdf"), is("libreoffice-writer"), "the system chose");
        home.put("config/mimeapps.list", b"[Added Associations]\napplication/pdf=vim.desktop;\n[Default Applications]\napplication/pdf=org.gnome.Papers.desktop;\n", 1);
        assert_eq!(app("application/pdf"), is("org.gnome.Papers"), "the user chose");
        home.put("config/lumeos-mimeapps.list", b"[Default Applications]\napplication/pdf=vim.desktop\n", 1);
        assert_eq!(app("application/pdf"), None, "the choice is a terminal, and no other opens in its place");
    }

    /// Only what the editor of LumeOS opens, by the rule that it has: `read_to_string` of the whole file, of any size.
    #[test]
    fn the_editor_gets_only_what_it_reads() {
        crate::daemon::tests::stack::stays_within("named::the_editor_gets_only_what_it_reads", the_editor_gets_only_what_it_reads_now);
    }

    async fn the_editor_gets_only_what_it_reads_now() {
        const NO_TEXT: &str = "só abre texto em UTF-8";
        let home = Home::new("reads");
        let late = Instant::now() + Duration::from_secs(60);
        let long = "a".repeat(64 * 1024 - 1);
        let bytes = |parts: &[&[u8]]| parts.concat();
        for (name, what, reads) in [
            ("plain.csv", "nome;ação\n".as_bytes().to_vec(), true),
            ("empty.txt", vec![], true),
            ("nul.txt", b"a\0b".to_vec(), true),
            // a letter in two pieces, and one after the other
            ("cut.txt", bytes(&[long.as_bytes(), "ção".as_bytes()]), true),
            ("emoji.txt", bytes(&[&long.as_bytes()[1..], "🎉".as_bytes(), long.as_bytes(), "🎉".as_bytes()]), true),
            ("latin.csv", b"nome;a\xe7\xe3o\n".to_vec(), false),
            ("late.csv", bytes(&[long.as_bytes(), long.as_bytes(), b"\xe7 fim"]), false),
            ("half.txt", b"fim \xf0\x9f".to_vec(), false),
            ("utf16.txt", b"\xff\xfeo\0i\0".to_vec(), false),
        ] {
            let path = home.put(&format!("Documents/{name}"), &what, 1);
            let now = is_text(&path, late);
            assert!(if reads { now == Reads::Yes } else { matches!(now, Reads::No(why) if why.contains(NO_TEXT)) }, "{name}: {now:?}");
            assert_eq!(fs::read_to_string(&path).is_ok(), reads, "{name}: the same as the editor");
            assert_eq!(is_text(&path, Instant::now()), Reads::Unsure, "{name}: no time left");
        }
        symlink(home.0.join("Documents/plain.csv"), home.0.join("Documents/link.csv")).unwrap();
        assert_eq!(is_text(&home.0.join("Documents/link.csv"), late), Reads::Yes);
        // Neither a folder nor what is no file, and it does not hang there.
        let (pipe, socket) = (home.0.join("Documents/pipe.txt"), home.0.join("Documents/s.txt"));
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let _socket = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        for path in [home.0.join("Documents").as_path(), &pipe, &socket, Path::new("/dev/zero")] {
            assert!(matches!(is_text(path, late), Reads::No(why) if why.contains("arquivo comum")), "{path:?}");
        }
        assert!(matches!(is_text(&home.0.join("Documents/nada.txt"), late), Reads::No(why) if why.contains("não está mais lá")));
        assert_eq!(editor_reads("dados.csv").await, (Reads::Unsure, None), "nobody knows from which folder");
        assert_eq!(editor_reads(home.0.join("Documents/link.csv").to_str().unwrap()).await, (Reads::Yes, Some("plain.csv".into())), "the editor shows the name of the file");

        // One that may not be read is there, and the user is told so. For root there is none.
        let shut = home.put("Documents/shut.csv", b"x", 1);
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::File::open(&shut).is_err() {
            assert_eq!(is_text(&shut, late), Reads::No(LOCKED));
            for (name, seen) in [("shut.csv", home.all("shut.csv", Wanted::Either)), ("shut", home.all("shut", Wanted::File)), ("shut.csv", at("~/Documents/shut.csv", &home.0))] {
                let Next::Say(why) = next(name, &seen, &home.0) else { panic!("{name}") };
                assert!(why.contains(LOCKED) && why.contains(name) && is_said_to_the_user(&why), "{why}");
            }
            assert!(matches!(next("shut", &home.all("shut", Wanted::Folder), &home.0), Next::Say(why) if why.contains("Não achei")));
        }
        assert!(is_said_to_the_user(&not_read("/x/dados.csv", LOCKED)));
    }

    #[test]
    fn a_name_that_is_no_program_may_look_like_a_file() {
        for (name, file) in [
            ("dados.csv", Some("dados.csv")), ("~/caso/dados.csv", Some("dados.csv")), ("/x/README", Some("README")), ("dados csv", Some("dados.csv")), ("plano de aula txt", Some("plano de aula.txt")),
            ("dados", None), ("csv", None), ("Google Chrome", None), ("org.lumeos.Edit", None), ("", None),
        ] {
            assert_eq!(like_a_file(name).as_deref(), file, "{name}");
        }
    }

    #[test]
    fn why_a_file_did_not_open_is_told_with_its_name() {
        crate::daemon::tests::stack::stays_within("named::why_a_file_did_not_open_is_told_with_its_name", why_a_file_did_not_open_is_told_with_its_name_now);
    }

    async fn why_a_file_did_not_open_is_told_with_its_name_now() {
        let home = Home::new("told");
        let found = look(&home.put("Downloads/planta.dwg", b"x", 1)).unwrap();
        let why = way(&found).await.unwrap_err();
        assert!(why.contains("planta.dwg") && is_said_to_the_user(&why), "{why}");
        for name in ["relatorio", "nada.txt"] {
            assert!(matches!(home.next(name), Next::Say(why) if is_said_to_the_user(&why) && why.contains(name)));
        }
        assert!(is_said_to_the_user(CHANGED) && !is_said_to_the_user("refused: that task is over"));
        // an app of LumeOS opens what no other does, and only the kinds it shows
        assert!(of_lumeos("application/pdf", "/a.pdf").is_none() && of_lumeos("text", "/a").is_none_or(|(bin, args, _)| bin == "lume-edit" && args == ["/a"]));
    }

    #[test]
    fn the_kind_of_a_name_is_the_one_of_the_system() {
        let globs = "# weight\n80:application/x-rare:*.rare\n50:application/gzip:*.gz\n50:application/x-compressed-tar:*.tar.gz\n50:text/x-makefile:makefile\n50:text/x-python:*.py\n";
        let kind = |name: &str| mime_of(name, globs);
        assert_eq!(kind("a.tar.gz").as_deref(), Some("application/x-compressed-tar"));
        assert_eq!((kind("A.PY").as_deref(), kind("Makefile").as_deref()), (Some("text/x-python"), Some("text/x-makefile")));
        assert_eq!((kind("py"), kind("a.txt"), kind("meu makefile")), (None, None, None));
    }

    #[test]
    fn one_disk_that_hangs_does_not_hold_the_other_searches() {
        let home = Home::new("hangs");
        home.put("Documents/ata.txt", b"x", 1);
        home.put("Pictures/rede/nota.txt", b"x", 1);
        let place = home.0.join("Pictures/rede");
        let (free, stuck) = mpsc::channel::<()>();
        let (at, long_ago) = (place.clone(), Instant::now() - PATIENCE * 3);
        // its time is long over, and it still reads there
        let began = Instant::now();
        assert_eq!(timed::<Search>(long_ago, move |_| { enter(&at); let _ = stuck.recv(); }), Search::default());
        while !reading().iter().any(|one| one.path == place) {
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let look = |name: &str| {
            let seen = Mutex::default();
            find(name, Wanted::Either, &roots(&home.0, None), &home.0, Instant::now() + Duration::from_secs(60), &seen);
            seen.into_inner().unwrap()
        };
        let found = look("ata.txt");
        assert_eq!((found.exact.len(), found.whole), (1, [false, true]), "it goes around that folder and says so");
        assert!(matches!(next("ata.txt", &found, &home.0), Next::Which(why, _) if why.contains("até agora")));
        let none = look("nota.txt");
        assert!(none.exact.is_empty());
        assert!(matches!(next("nota.txt", &none, &home.0), Next::Say(why) if why.contains("Não terminei")));
        drop(free);
        while reading().iter().any(|one| one.path == place) {
            assert!(began.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
        assert_eq!(look("nota.txt").exact.len(), 1, "it came back");
    }

    #[test]
    fn a_file_that_hangs_is_not_said_to_be_missing() {
        let home = Home::new("hangs-file");
        let file = home.put("Documents/preso.txt", b"x", 1);
        let (free, stuck) = mpsc::channel::<()>();
        let (at_file, began) = (file.clone(), Instant::now());
        timed::<Search>(began - PATIENCE * 3, move |_| { enter(&at_file); let _ = stuck.recv(); });
        while !reading().iter().any(|one| one.path == file) {
            assert!(began.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        let seen = Mutex::default();
        find("preso.txt", Wanted::Either, &roots(&home.0, None), &home.0, Instant::now() + Duration::from_secs(60), &seen);
        let by_name = seen.into_inner().unwrap();
        let by_path = at("~/Documents/preso.txt", &home.0);
        for (seen, whole) in [(by_name, [false, true]), (by_path, [false, false])] {
            assert_eq!((seen.exact.len(), seen.whole), (0, whole));
            assert!(matches!(next("preso.txt", &seen, &home.0), Next::Say(why) if why.contains("Não terminei")));
        }
        drop(free);
    }

    #[test]
    fn a_tree_without_an_end_is_left_and_the_user_is_told() {
        let home = Home::new("endless");
        for n in 0..30 {
            home.put(&format!("Documents/{n}/a/nota.txt"), b"x", 1);
        }
        let look = |most| {
            let seen = Mutex::default();
            find_among("nada.txt", Wanted::Either, &roots(&home.0, None), &home.0, Instant::now() + Duration::from_secs(60), &seen, most);
            seen.into_inner().unwrap()
        };
        assert_eq!(look((1000, 1000)).whole, [true; 2]);
        for most in [(20, 1000), (1000, 5)] {
            let seen = look(most);
            assert!(!seen.is_whole() && matches!(next("nada.txt", &seen, &home.0), Next::Say(why) if why.contains("Não terminei")), "{most:?}");
        }
    }

    #[test]
    fn no_file_opens_with_a_terminal() {
        let entry = |rest: &str| app_in(&format!("[Desktop Entry]\nName=Leitor\n{rest}\n[Desktop Action x]\nExec=foot\n"));
        assert_eq!(entry("Exec=/usr/bin/leitor %f").as_deref(), Some("Leitor"));
        for rest in ["Exec=vim %f\nTerminal=true", "Exec=foot -e vim %f", "Exec=/usr/bin/kitty %f", "Icon=x"] {
            assert_eq!(entry(rest), None, "{rest}");
        }
    }

    #[test]
    fn a_name_cannot_write_the_question() {
        let home = Home::new("name");
        home.put("Downloads/foto\n\u{202e}gnp.sh", b"x", 1);
        assert!(matches!(home.next("foto\n\u{202e}gnp.sh"), Next::Ask(f) if !called(&f).contains(['\n', '\u{202e}'])));
    }
}
