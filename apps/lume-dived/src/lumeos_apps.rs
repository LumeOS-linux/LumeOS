// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Dive does by itself in Files, the editor, Settings and the window that opens and saves
//! files, and what it asks the user first.
//!
//! These apps are built without accessibility, so nobody here knows what is under a click: only the
//! title of the window and what the Dive itself is about to type. They can start programs and write
//! files that start by themselves, which the Dive never does unasked. So the rules go by the kind of
//! input: what only looks or moves goes out, what may run or write something out of sight is asked.
//!
//! The names of files that start by themselves are the ones known here. The list is not complete.

use lume_dive_core::keys;
use lume_dive_core::question::{Does, InApp, TEXT_MAX};
use lume_wm::{DiveInputOp, DiveMouseButton, WmWindow};

use crate::confirm::Asks;
use crate::risk::{Kind, Verdict};
use crate::which_file::{Act, File, Name, Request, Stray};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum App {
    Files,
    /// The window of Files that opens and saves files for other apps.
    Chooser,
    Editor,
    Settings,
    Calculator,
    Player,
    Viewer,
}

impl App {
    fn of(front: &WmWindow) -> Option<Self> {
        let program = crate::daemon::app_of_lumeos(front);
        // No test has the file of an app where it is installed.
        #[cfg(test)]
        let program = program.or_else(|| ["lume-edit", "lume-files", "lume-viewer", "lume-settings", "lume-calc"].into_iter().find(|name| front.app_id.strip_prefix("test:").map(|id| id.trim_end_matches("-chooser")) == Some(*name)));
        Some(match program? {
            // Its name is what it says of itself, and only makes it stricter.
            "lume-files" if low(&front.app_id).contains("chooser") => Self::Chooser,
            "lume-files" => Self::Files,
            "lume-edit" => Self::Editor,
            "lume-settings" => Self::Settings,
            "lume-calc" => Self::Calculator,
            "lume-player" => Self::Player,
            _ => Self::Viewer,
        })
    }
}

/// Whether `ops` may go to `front`, when that is an app of LumeOS: `None` leaves it to the rule for all
/// programs. `asked` is the request in the words of the user, and `said` what the model calls the target.
///
/// It comes after what holds for every window (the Dive is on, no stop, no terminal, not a blocked one)
/// and before accessibility is asked for anything.
pub(crate) fn verdict(front: &WmWindow, ops: &[DiveInputOp], asked: &str, said: &str, before: &Typed) -> Option<Verdict> {
    let before = before.of(front);
    match judge(App::of(front)?, &front.title, asked, &pointed(front, ops, asked, said, &before), &before, ops) {
        Say::Go => Some(Verdict::Free),
        Say::Ask(asks) if asks.does == Does::InApp(InApp::Trash) => Some(Verdict::Ask(Kind::Erase)),
        Say::Ask(asks) if asks.does == Does::Close => Some(Verdict::Ask(Kind::Close)),
        Say::Ask(_) => Some(Verdict::Ask(Kind::Other)),
        Say::Never(why) => Some(Verdict::Never(why)),
        Say::Other => None,
    }
}

fn ask(does: Does, what: &str) -> Say {
    Say::Ask(Asks { does, what: what.into(), keys: None, text: None })
}

fn ask_to_write(text: &str, what: &str) -> Say {
    Say::Ask(Asks { does: Does::InApp(InApp::Write), what: what.into(), keys: None, text: Some(text.into()) })
}

fn ask_to_press(keys: String, what: &str) -> Say {
    Say::Ask(Asks { does: Does::Press, what: what.into(), keys: Some(keys), text: None })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Say {
    Go,
    /// The user says yes first, to exactly this.
    Ask(Asks),
    Never(&'static str),
    /// No rule of this module: the ones for every app decide. So for each plain click: it may be on a
    /// button that erases, and what the model says of its target is for them to weigh.
    Other,
}

/// What the user reads when they want a picture of the viewer as the wallpaper.
pub(crate) const WALLPAPER: &str = "Abra o menu ⋯ e clique em Set as Wallpaper.";
pub(crate) const NO_MENU: &str = "refused: the Dive uses no menu and presses no focused button in the viewer. To erase the picture that the user asked about, press Delete, by itself";
pub(crate) const TRASH_ALONE: &str = "refused: what erases the picture goes alone, so that it is the picture whose name is known. Nothing of this batch was sent; send this step by itself";
pub(crate) const OWN_LOCK: &str = "refused: the Dive does not change its own settings or what keeps it off. The user does that";

/// A yes to "the selected item" could open another one: the selection may change and nobody sees it.
pub(crate) const NAME_IT: &str = "Não consigo ver qual item está selecionado no Files. Diga o nome que eu abro.";
/// Enter confirms a name here, and this one is not the user's, or runs by itself.
pub(crate) const NOT_THE_NAME: &str = "refused: Enter would give a name here, and only one that the user said, and that starts nothing by itself. Ask the user for the name";
/// A line break in the editor, where nobody can see which field has the keyboard.
pub(crate) const LINES: &str = "refused: the editor of LumeOS does not say where the cursor is, so a text of several lines is not typed there, and nothing was typed. \
     Do not put it all in one line: tell the user that it could not be written";
/// The button of the editor that throws a text away.
pub(crate) const LOSES: &str = "refused: that button of the editor throws away what is not saved, and the user did not say so in this request. They press it";
/// The most that a question shows. A longer text is refused and never cut: the end says what it does.
/// The editor does not say what is selected, and a key would write over it.
pub(crate) const KEEPS_THE_TEXT: &str = "refused: the user did not ask to replace, erase or copy the whole text, so the Dive does not select all of it. Write with type_text alone, at the cursor or after Ctrl+End";

/// After a click on neither the text of the editor nor a field of its search.
pub(crate) const WHICH_FIELD: &str = "refused: after that click nobody knows whether the keyboard writes in the text of the editor or somewhere else, and it could go over what is selected. \
     Nothing was typed. Click in the text, or in the field, with a `name` that says which one it is, and then type";
/// The file that the user asked for is not in front of the editor, as its title says.
pub(crate) const NOT_OPEN: &str = "refused: the title of the editor is not the one of the file that the user asked for, and what is in front may be another text of theirs. Nothing went there. Open that file and look at the title. A file that cannot be read never opens: then tell the user that it did not open, and that they say «neste» when they mean the one in front";
/// Nobody asked for the file in front, whose name comes after this.
pub(crate) const ANOTHER_FILE: &str = "refused: the editor has another file in front than when the user asked, and they did not ask for that one. Nothing went there. Do not go back by yourself: tell the user which file is in front now";
/// A file that another program opened, where a text of that name was in front before.
pub(crate) const SAME_NAME: &str = "refused: a file of this same name was in front of the editor before the one that was asked for was opened, and nothing tells which of the two this is. It was not erased, changed or saved. Do not try it another way: ask the user to look at the folder under the name";
/// Enter in the field that replaces.
pub(crate) const REPLACES: &str = "refused: Enter there would replace what was found in the text, and the user did not ask for a change";

const MOST_SHOWN: usize = TEXT_MAX;
pub(crate) const TOO_LONG: &str = "refused: a text of more than 140 characters does not fit in the question that writing in Settings needs. The user writes it";

/// The files that say whether the Dive is on and what it may do, by name: each is refused by any path.
const OWN_FILES: [&str; 2] = ["dive.json", "90-desligado.conf"];
/// The key of the API and the file it is written to first: only the daemon reads it, from the disk.
pub(crate) const OWN_KEY: &str = "dive-gemini.key";
/// The folders that hold the second one. The one of `dive.json` is for `hands_off`.
const OWN_FOLDERS: [&str; 2] = ["lume-dived.service.d", "lume-dive.service.d"];

/// Files that only hold what a person writes. Settings (`json`, `conf`, `toml`) and scripts are not here.
const DOCUMENTS: [&str; 24] = [
    "txt", "text", "md", "markdown", "rst", "adoc", "org", "csv", "tsv", "tex", "bib", "log", "srt", "vtt", "html", "htm", "css", "svg",
    "xml", "rs", "c", "h", "cpp", "java",
];

/// What the user is asked when [`verdict`] says so.
pub(crate) fn question(front: &WmWindow, ops: &[DiveInputOp], asked: &str, said: &str, before: &Typed) -> Option<Asks> {
    let before = before.of(front);
    match judge(App::of(front)?, &front.title, asked, &pointed(front, ops, asked, said, &before), &before, ops) {
        Say::Ask(asks) => Some(asks),
        _ => None,
    }
}

/// The shortcuts that a model may press in these apps, when their file is the one that runs: they show no
/// field, no menu and no button to do it another way. What each does is still judged by [`verdict`].
pub(crate) fn knows_shortcut(front: &WmWindow, keys: &[String], asked: &str) -> bool {
    App::of(front).is_some_and(|app| knows(app, keys, asked))
}

fn knows(app: App, keys: &[String], asked: &str) -> bool {
    let Some(combo) = Combo::of(&DiveInputOp::KeyCombo { keys: keys.to_vec() }) else { return false };
    match app {
        App::Editor => combo.goes_in_text() || combo.selects_to_the_end() || combo.ctrl("a") || combo.ctrl("s") || is_the_shortcut_of(asked, &combo),
        App::Files => combo.makes_a_folder() || combo.looks_in_files() || combo.takes_files() || combo.ctrl("w"),
        App::Player => combo.alt_return() || combo.ctrl("o"),
        App::Calculator => combo.ctrl("c") || combo.ctrl("v") || combo.undoes(),
        App::Viewer => combo.looks_at_a_picture(),
        _ => false,
    }
}

/// What the model is told of the app in front: it sees no list of its buttons, and would not guess these.
pub(crate) fn hint(front: &WmWindow) -> Option<String> {
    const FILES: &str = "FILES APP: {\"type\":\"key\",\"keys\":[\"ctrl\",\"shift\",\"n\"]} makes a folder; then type_text with its name, and key Enter. \
         Key F2, type_text and key Enter rename the selected item. To open a file or a folder, give its name as `open.app`.\n";
    const EDITOR: &str = "TEXT EDITOR: type_text needs no click and writes at the cursor. Allowed shortcuts: \"keys\":[\"ctrl\",\"End\"] goes to the end, [\"ctrl\",\"Home\"] to the start, \
         [\"ctrl\",\"a\"] selects all, only when the user asked to replace, erase or copy the whole text. [\"ctrl\",\"s\"] saves, only when the user asked to save. \
         Only when the user asked for that very thing: [\"ctrl\",\"x\"] cuts what is selected, [\"ctrl\",\"c\"] copies, [\"ctrl\",\"v\"] pastes, [\"ctrl\",\"z\"] undoes, [\"ctrl\",\"f\"] finds, \
         [\"ctrl\",\"t\"] opens a new tab, [\"ctrl\",\"shift\",\"s\"] saves as. \
         A word: click it with \"count\":2 and the `name` «a palavra …», then type_text or Delete. The end of a line or paragraph: click in it, named «a linha …» or «o parágrafo …», then key End. \
         All of it: click in it, key Home, \"keys\":[\"shift\",\"End\"]; to erase it, key Delete and key BackSpace; to move it, ctrl+x, key BackSpace, ctrl+End, key Return, ctrl+v. \
         To move something to another file, copy it, open the file and paste, never cut, and tell the user that the original stayed. \
         Nobody sees whether something was selected: do not say that it was cut or copied, only that you pressed it. Text goes in the file that the user named: open it first.\n";
    const PLAYER: &str = "PLAYER APP: use keys, not clicks: space plays and pauses, Left and Right skip, \"keys\":[\"alt\",\"Return\"] is full screen.\n";
    const CALCULATOR: &str = "CALCULATOR: type_text the whole sum needs no click, then key Enter.\n";
    const CLICKS: &str = "This app lists no buttons: a click needs `x`,`y` and also `name`, with what is written or drawn there.\n";
    let own = match App::of(front)? {
        App::Files => FILES,
        App::Editor => EDITOR,
        App::Player => PLAYER,
        App::Calculator => CALCULATOR,
        App::Settings => "",
        App::Viewer | App::Chooser => return None,
    };
    Some(format!("{own}{CLICKS}"))
}

/// Whether `front` is an app of LumeOS that the Dive may click and type in although it describes nothing of itself.
/// Never the viewer: a click there may be on what erases the picture.
pub(crate) fn is_one(front: &WmWindow) -> bool {
    App::of(front).is_some_and(|app| app != App::Viewer)
}

/// Whether this is Settings, also by what the window says alone: one that was updated while it is open is told by nothing else, and the name
/// only makes it stricter.
pub(crate) fn is_settings(front: &WmWindow) -> bool {
    App::of(front) == Some(App::Settings) || front.app_id.eq_ignore_ascii_case("org.lumeos.Settings")
}

/// Whether this is Files or its window that opens and saves for other apps: Enter there opens or names what was written, and may run it.
pub(crate) fn is_files(front: &WmWindow) -> bool {
    matches!(App::of(front), Some(App::Files | App::Chooser)) || low(&front.app_id).starts_with("org.lumeos.files")
}

pub(crate) fn is_viewer(front: &WmWindow) -> bool {
    App::of(front) == Some(App::Viewer)
}

pub(crate) fn is_chooser(front: &WmWindow) -> bool {
    is_files(front) && low(&front.app_id).contains("chooser")
}

/// Whether what is written in `front` goes to a file that a shell, the session or a click runs, by the title. Of another program that is
/// a guess, by the one word there that is such a name. A script whose name has no end that says so is not known.
pub(crate) fn holds_what_runs(front: &WmWindow) -> bool {
    if is_editor(front) || front.app_id.eq_ignore_ascii_case("org.lumeos.Edit") {
        return starts_by_itself(front.title.trim_start_matches(['\u{2022}', ' ']));
    }
    if App::of(front).is_some() || crate::actions::is_browser(&front.app_id) {
        return false;
    }
    const OF_A_SHELL: [&str; 9] = [".zshrc", ".zshenv", ".zprofile", ".zlogin", ".bashrc", ".bash_profile", ".profile", ".xinitrc", ".xprofile"];
    low(&front.title).split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '/' | '~' | '_' | '-'));
        let name = word.rsplit('/').next().unwrap_or_default();
        OF_A_SHELL.contains(&name) || ["/autostart/", "/systemd/"].iter().any(|folder| word.contains(folder))
            || name.rsplit_once('.').is_some_and(|(stem, end)| !stem.is_empty() && ENDS_THAT_RUN.contains(&end))
    })
}

/// Whether `front` is the editor, whose title says which file gets the text.
pub(crate) fn is_editor(front: &WmWindow) -> bool {
    App::of(front) == Some(App::Editor)
}

/// What the Dive wrote in a window since the last thing that begins another text, so that a name given in
/// pieces is still one name.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Typed {
    window: String,
    text: String,
    /// The cursor went somewhere else in between: nobody knows any more what the field says.
    moved: bool,
    /// The field of a name is open in Files.
    naming: Option<Naming>,
    /// The task that sent a picture to the trash already. The viewer shows the next one then.
    trashed: Option<u64>,
    /// The title of the editor when something may have opened its question about a text that is not saved.
    leaves: Option<String>,
    /// What the Dive selected in the text of the editor, when that is only a piece of it.
    piece: Option<Piece>,
    /// The task that selected all of the text in the batch right before, and the title it had, mark and all.
    whole: Option<(u64, String)>,
    /// Where the keyboard of the editor is since the last click of `task` there.
    keyboard: Option<(u64, Keyboard)>,
    /// What the title has to say for the keyboard to be back in the text, after [`Keyboard::Back`].
    back: Option<Back>,
    /// What was done to bring a file to the front of the editor. It holds for whatever window that turns out to be.
    tried: Option<Tried>,
    /// The file of an earlier request that did not come, and since when.
    waits: Option<Waits>,
    /// When the request began, and whether its file was in front since.
    began: Option<std::time::Instant>,
    came: bool,
    /// The title of the editor when the user asked. None if it was not open.
    start: Option<String>,
    /// The name in front when the user said yes to it, where the request may be about another file, and whether that was to losing all
    /// of its text. A yes to saving it is no yes to that.
    agreed: Option<(String, bool)>,
    /// What an earlier request leaves open. See [`Typed::may_be_elsewhere`].
    doubt: Option<Doubt>,
    /// When the Dive let go of what was selected under this name, for the batch that comes next.
    let_go: Option<(std::time::Instant, String)>,
    /// The name in front when the Dive last clicked on what may be a file there, and what the model called it.
    clicked: Option<(String, String)>,
    /// What the model calls the target of the batch that is looked at now.
    said: String,
    /// The user said that what the window in front has not saved may go: see `SharedState::lets_go`.
    may_lose: bool,
    /// The title in front when the user asked.
    asked_with: String,
    /// What they asked.
    asked: String,
    /// When the last input went out, to any window.
    last: Option<std::time::Instant>,
}

/// Where a key goes in the editor, which tells nobody. A click outside the text takes the keyboard from it, and
/// several of its buttons give it back with what was selected there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyboard {
    /// In the text, as far as anyone knows. Escape there only lets go of what is selected.
    Text,
    /// In a field of its search, which Escape closes: a text that is typed next would go in the document.
    Search,
    /// The same, where Enter changes the text.
    Replace,
    /// The same, where Enter goes to the text, at the line of that number.
    Leads,
    /// The same, where Enter opens the first of the recent files that has those words.
    Recent,
    /// On the × of a tab: in the text of the next one, or nowhere while the editor asks about what is not saved.
    Closed,
    /// On a "+": in the text of a new tab, when the title says that one is there. In the menu there is one that zooms.
    NewTab,
    /// On the button that saves, or on the one of the sidebar: the editor gives it back a moment later to where it was, which
    /// is the text as far as anyone knows. See `Typed::is_back`.
    Back,
    /// The Dive clicked on something that leaves it nowhere, or nobody knows where.
    Unsure,
}

impl Keyboard {
    fn after(self, op: &DiveInputOp, said: &str) -> Self {
        match op {
            DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } if is_a_piece_of_text(said) => Self::Text,
            DiveInputOp::PointerClick { button: DiveMouseButton::Left, count, .. } => match (after_button(said), search_field(said)) {
                // The menu may be open, and this the one in it.
                (Some(Self::NewTab), _) if self == Self::Unsure => self,
                // To where it was, and that is known only of the text: a menu or a question may be over the button.
                (Some(Self::Back), _) if !matches!(self, Self::Text | Self::Back) => Self::Unsure,
                (Some(to), _) => to,
                // A double click selects a word, in whichever of the two it is.
                (None, Some(_)) if *count > 1 && is_in_the_text(said) => Self::Unsure,
                // The button that opens the search also closes it.
                (None, Some(_)) if self.in_a_field() && has_word(said, &BUTTON) => Self::Unsure,
                (None, Some(field)) => field,
                (None, None) if is_a_place_of_the_text(said) || is_in_the_text(said) || is_the_page(said) => Self::Text,
                _ => Self::Unsure,
            },
            DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => Self::Text,
            DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => match Combo::of(op) {
                Some(c) if c.ctrl("f") => Self::Search,
                Some(c) if c.ctrl("i") => Self::Leads,
                Some(c) if c.ctrl("h") => Self::Replace,
                // It says nothing of whether the keyboard is back.
                Some(c) if c.plain() && c.key == "Escape" && self != Self::Back => Self::Text,
                Some(c) if c.plain() && matches!(c.key, "Return" | "KP_Enter") && matches!(self, Self::Leads | Self::Recent) => Self::Text,
                // To the other field.
                Some(c) if c.plain() && c.key == "Tab" && self == Self::Search => Self::Replace,
                // These bring another tab, and the keyboard with it. The last may ask about what is not saved.
                Some(c) if matches!(self, Self::Unsure | Self::Back) && c.brings_a_tab() => Self::Text,
                Some(c) if matches!(self, Self::Unsure | Self::Back) && c.ctrl("w") => Self::Closed,
                // Saving, zooming or opening a file does not close the menu, nor give the keyboard back.
                _ if matches!(self, Self::Unsure | Self::Back) => self,
                // Whatever else it is, the menu may still be there.
                _ if self == Self::NewTab => if writes_over(op) { Self::Text } else { self },
                Some(c) if c.plain() || c.goes_in_text() || ["a", "c", "g", "v", "x", "z", "y"].iter().any(|key| c.ctrl(key)) => self,
                // Another file, with the keyboard in its text.
                _ => Self::Text,
            },
            _ if self == Self::NewTab && writes_over(op) => Self::Text,
            _ => self,
        }
    }

    fn in_a_field(self) -> bool {
        matches!(self, Self::Search | Self::Replace | Self::Leads | Self::Recent)
    }

    /// Whether a text that is typed goes in the document, over what is selected there.
    fn in_text(self) -> bool {
        matches!(self, Self::Text | Self::Closed | Self::Back)
    }
}

const BUTTON: [&str; 6] = ["botao", "button", "icone", "icon", "lupa", "magnifier"];

fn has_word(said: &str, list: &[&str]) -> bool {
    low(said).split(|c: char| !c.is_alphanumeric()).any(|word| list.contains(&word))
}

const SIDEBAR: [&str; 9] = [
    "sidebar", "toggle sidebar", "show sidebar", "hide sidebar", "barra lateral", "lateral", "mostrar barra lateral", "esconder barra lateral", "abrir barra lateral",
];
/// These give the keyboard to the text.
const BACK: [&str; 45] = [
    "arquivo novo", "documento novo", "texto novo", "nota nova", "novo", "nova", "new", "novo arquivo", "new file", "novo documento", "new document", "novo texto", "nova nota", "done", "concluir", "concluido", "pronto", "cancel",
    "cancelar", "ok", "reload", "recarregar", "ignore", "ignorar", "save anyway", "salvar mesmo assim", "discard", "descartar", "nao salvar", "don t save", "dont save",
    "discard copy", "open copy", "undo", "desfazer", "redo", "refazer", "cut", "recortar", "copy", "copiar", "paste", "colar", "select all", "selecionar tudo",
];
/// And these do not, or the Dive does not know: the rest of what the editor has, and of the window that chooses a file.
const OTHERS: [&str; 79] = [
    "aba nova", "save", "salvar", "open", "abrir", "abrir copia", "open recent", "abrir recente", "abrir recentes", "browse", "browse files", "procurar arquivos", "new tab", "nova aba", "save as", "salvar como", "more", "more options",
    "mais", "mais opcoes", "opcoes", "options", "menu", "aa", "match case", "case sensitive", "diferenciar maiusculas", "maiusculas", "regex", "expressao regular", "next", "proximo", "proxima", "previous",
    "anterior", "all", "todos", "zoom", "zoom in", "zoom out", "reset zoom", "aumentar zoom", "diminuir zoom", "aumentar", "diminuir", "plus", "minus", "wrap text", "quebrar texto", "quebra linha",
    "show line numbers", "line numbers", "mostrar numeros linha", "numeros linha", "highlight current line", "destacar linha atual", "minimize", "minimizar", "maximize", "maximizar", "restaurar", "restore",
    "quit", "quit now", "sair", "sair agora", "sair sem salvar", "footer", "rodape", "utf 8", "select", "selecionar", "choose", "escolher", "confirm", "confirmar", "utf8", "nome", "name",
];
/// Where a file is listed, which is no part of its name.
const LISTED: [&str; 21] = [
    "lateral", "barra", "sidebar", "side", "bar", "lista", "list", "recente", "recentes", "recent", "recents", "em", "dos", "das", "nos", "nas", "on", "from", "aba", "tab", "guia",
];
/// A tab by where it is, and not by its name.
const TAB_PLACES: [&str; 27] = [
    "ao lado", "outra", "other", "seguinte", "proxima", "next", "anterior", "previous", "primeira", "first", "segunda", "second", "terceira", "third", "ultima", "last", "esquerda", "left", "direita", "right",
    "meio", "outro", "proximo", "primeiro", "segundo", "terceiro", "ultimo",
];

/// Whether it is a tab that the model tells by its place.
fn is_a_tab_beside(said: &str) -> bool {
    const TABS: [&str; 3] = ["aba", "tab", "guia"];
    let words: Vec<String> = words_of_button(said).into_iter().filter(|word| !TABS.contains(&word.as_str())).collect();
    has_word(said, &TABS) && TAB_PLACES.contains(&words.join(" ").as_str())
}

/// Whether this is known in the editor and is no file: a field, a folder or a button. Whatever else is clicked on may be a file that
/// says nothing of it, as "README", see [`Typed::keyboard`].
fn is_known(said: &str) -> bool {
    let words = words_of_button(said);
    let name = words.join(" ");
    let left: Vec<&str> = words.iter().map(String::as_str).filter(|word| !LISTED.contains(word)).collect();
    let known = |name: &str| SIDEBAR.contains(&name) || BACK.contains(&name) || OTHERS.contains(&name);
    left.is_empty() || left.iter().all(|word| word.chars().all(|c| c.is_ascii_digit())) || known(&name) || saves(said) || is_a_tab_beside(said) || search_field(said).is_some()
        || left.iter().all(|word| OF_THE_TEXT.contains(word))
        || has_word(said, &["pasta", "folder", "titulo", "title"])
}

/// The button that saves, and not one that asks for a name first.
fn saves(said: &str) -> bool {
    const SAVES: [&str; 8] = ["save", "save file", "save document", "salvar", "salva", "salvar arquivo", "salvar documento", "gravar"];
    // "Save As" loses its "as" there, which is an article too.
    SAVES.contains(&words_of_button(said).join(" ").as_str()) && !has_word(said, &["as", "como"])
}

/// What a button is called, without what is said around it. The step may give the same name twice.
fn words_of_button(said: &str) -> Vec<String> {
    const FILL: [&str; 22] = [
        "o", "a", "os", "as", "um", "uma", "de", "da", "do", "no", "na", "the", "of", "in", "to", "botao", "button", "icone", "icon", "item", "opcao", "option",
    ];
    let mut words: Vec<String> = Vec::new();
    for word in low(said).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !FILL.contains(w)) {
        if !words.iter().any(|w| w == word) {
            words.push(word.into());
        }
    }
    words
}

/// Where a press on a button of the editor leaves the keyboard, by the code of `lume-edit`: these give it to the
/// text, with whatever was selected there. The one that saves and the one of the sidebar give it back to where it was
/// ([`Keyboard::Back`]), since the editor of 24/12/2026: before that they left it nowhere, and what was typed was lost. Those
/// of the search and those that open something keep it, or give it back to a field, and are not told of here.
fn after_button(said: &str) -> Option<Keyboard> {
    let plain = low(said);
    let closes = has_word(said, &["fechar", "fecha", "close", "x"]) || plain.contains('\u{d7}');
    if has_word(said, &["aba", "tab", "guia"]) {
        return Some(if closes { Keyboard::Closed } else { Keyboard::Text });
    }
    let words = words_of_button(said);
    // It is all that is drawn on the button of a new tab.
    if !closes && (words.is_empty() && plain.contains('+') || words == ["plus"]) {
        return Some(Keyboard::NewTab);
    }
    // A file of the sidebar or of the recent ones opens, or is there already.
    let name = words.join(" ");
    if saves(said) || SIDEBAR.contains(&name.as_str()) {
        return Some(Keyboard::Back);
    }
    // Whether it did is told by the title, see [`Tried`].
    (BACK.contains(&name.as_str()) || names_a_file(said)).then_some(Keyboard::Text)
}

/// The field of the editor that the model says it clicks in.
fn search_field(said: &str) -> Option<Keyboard> {
    let has = |list: &[&str]| has_word(said, list);
    let searches = has(&["busca", "buscar", "procura", "procurar", "pesquisa", "pesquisar", "localizar", "encontrar", "search", "find", "lupa", "magnifier"]);
    if has(&["replace", "replacement", "substituir", "substitui", "substituicao", "trocar", "troca"]) {
        Some(Keyboard::Replace)
    } else if searches && has(&["documents", "documentos", "recent", "recents", "recentes"]) {
        Some(Keyboard::Recent)
    } else if has(&["go", "ir", "numero", "number"]) && has(&["linha", "line"]) {
        Some(Keyboard::Leads)
    } else {
        searches.then_some(Keyboard::Search)
    }
}

/// What is said of the text itself, and of a place in it.
const OF_THE_TEXT: [&str; 34] = [
    "texto", "text", "linha", "line", "area", "editor", "edicao", "editing", "corpo", "body", "conteudo", "content", "pagina", "page", "cursor", "documento", "document", "janela", "campo", "field",
    "palavra", "word", "paragrafo", "paragraph", "primeira", "segunda", "ultima", "fim", "inicio", "comeco", "meio", "principal", "main", "folha",
];

/// Where a file is listed, in the words of whoever clicks on one.
const LISTS: [&str; 11] = ["lateral", "sidebar", "lista", "list", "recente", "recentes", "recent", "recents", "aba", "tab", "guia"];

/// Whether `said` begins as a piece of the text, whatever else it says: "a palavra erro", "a palavra dados.csv". Not in a list of
/// files.
fn is_a_piece_of_text(said: &str) -> bool {
    const PIECES: [&str; 11] = ["palavra", "word", "linha", "line", "paragrafo", "paragraph", "trecho", "passage", "excerpt", "frase", "sentence"];
    // Of its menu: "Word Wrap", "Line Numbers".
    const OF_A_BUTTON: [&str; 6] = ["wrap", "numbers", "numeros", "highlight", "atual", "current"];
    let begins = words_of_button(said).first().is_some_and(|word| PIECES.contains(&word.as_str()));
    begins && !said.contains('\u{d7}') && !has_word(said, &LISTS) && !has_word(said, &OF_A_BUTTON)
}

/// The same, for any place of the text: "o final do texto", "a área vazia do editor", "a terceira linha".
fn is_a_place_of_the_text(said: &str) -> bool {
    const PLACES: [&str; 18] = [
        "final", "fim", "end", "comeco", "inicio", "beginning", "vazio", "vazia", "empty", "branco", "blank", "trecho", "passage", "excerpt", "frase", "sentence", "paragrafo", "paragraph",
    ];
    const OTHER: [&str; 13] = ["botao", "button", "icone", "icon", "menu", "titulo", "title", "barra", "bar", "fechar", "close", "pasta", "folder"];
    let is = is_in_the_text(said) || is_the_page(said) || has_word(said, &PLACES) && !has_word(said, &OTHER);
    is_a_piece_of_text(said) || is && !said.contains('\u{d7}') && files_in(said).next().is_none() && !has_word(said, &LISTS)
}

/// Whether the model calls what it clicks on the page of the editor, where the text is.
fn is_the_page(said: &str) -> bool {
    let has = |list: &[&str]| has_word(said, list);
    has(&["editor", "edicao", "editing", "area", "corpo", "body", "conteudo", "content", "pagina", "page", "nota", "note", "folha", "cursor"])
        && !has(&["botao", "button", "icone", "icon", "menu", "aba", "tab", "titulo", "title", "barra", "bar", "lateral", "sidebar", "fechar", "close", "sair", "quit", "x", "ok"])
}

/// Some words or lines that the Dive selected for `task` in the text of this name.
#[derive(Clone, PartialEq, Eq)]
struct Piece {
    task: u64,
    of: String,
    steps: u8,
}

/// The file that was in front when the Dive pressed a button that gives the keyboard back.
#[derive(Clone, PartialEq, Eq)]
struct Back {
    of: String,
    /// It was the one that saves: until the mark goes nobody knows that it did, nor whether the editor asks something.
    saves: bool,
}

/// What the Dive did for `task` to bring a file to the front of the editor, which shows a notice and stays on the text of before when
/// it cannot read one. Which file that has to be is said by the request, see [`Request`].
#[derive(Clone, PartialEq, Eq)]
struct Tried {
    task: u64,
    at: std::time::Instant,
    /// How long it may take to come.
    takes: std::time::Duration,
    /// The name in front before the first of it.
    was: String,
    /// The files that the Dive opened by a path, each by the names that the title may show.
    opened: Vec<Vec<String>>,
    /// What has to come where the request names no file.
    file: Option<File>,
    /// The title cannot tell: it was the same before, and that may be a file of another folder.
    doubt: bool,
    /// The title was the same before, so the text of then may be there for a moment more.
    same: bool,
    /// A text with nothing in it was in front since. It may have got a name.
    new: bool,
}

impl Tried {
    fn now(task: u64, title: &str) -> Self {
        Self { task, at: std::time::Instant::now(), takes: FILE_OPENS, was: name_of(title).into(), opened: Vec::new(), file: None, doubt: false, same: false, new: false }
    }
}

/// The file that the user asked for before this request, and that nobody saw.
#[derive(Clone, PartialEq, Eq)]
struct Waits {
    file: File,
    opened: Vec<Vec<String>>,
    at: std::time::Instant,
    takes: std::time::Duration,
}

/// Where the user said to go in an earlier request, without a name of a file that is known here, and that nobody saw.
#[derive(Clone, PartialEq, Eq)]
struct Doubt {
    stray: Stray,
    /// The name in front when they said so.
    was: Option<String>,
    /// The name of the one that they said yes to save since. All of it is still asked about.
    saves: Option<String>,
}

/// How long what would change a text waits for the title: for a file that is opened in the editor, and for one that a program
/// opens there. Nobody measured these. When the time is over it is refused, and never goes on.
const FILE_OPENS: std::time::Duration = std::time::Duration::from_secs(1);
pub(crate) const PROGRAM_OPENS: std::time::Duration = std::time::Duration::from_secs(3);
/// For so long the next request is taken to be about the file that did not come. After that the user is asked.
const STILL_MEANT: std::time::Duration = std::time::Duration::from_secs(10);

fn left_of(at: std::time::Instant, takes: std::time::Duration) -> Option<std::time::Duration> {
    takes.checked_sub(at.elapsed()).filter(|left| !left.is_zero())
}

/// The name of the file that `bin` opens in the editor with `args`, if that opens the editor: none when it gets no file. Where it
/// is a link the editor shows another one, see `named::editor_reads`.
pub(crate) fn opened_in_the_editor(bin: &str, args: &[String]) -> Option<Vec<String>> {
    let is_editor = |path: &str| matches!(low(path).rsplit('/').next(), Some("lume-edit" | "org.lumeos.edit.desktop"));
    let file = match args {
        [launch, entry, file] if bin.rsplit('/').next() == Some("gio") && launch == "launch" && is_editor(entry) => Some(file),
        _ if is_editor(bin) => args.last(),
        _ => return None,
    };
    let name = file.and_then(|path| std::path::Path::new(path).file_name());
    Some(name.map(|name| name.to_string_lossy().into_owned()).into_iter().collect())
}

/// The names of files in `said`: words with an ending.
fn files_in(said: &str) -> impl Iterator<Item = &str> {
    let bare = said.split_whitespace().map(|word| word.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '_' | '-')).trim_end_matches('.'));
    bare.filter(|word| {
        let end = word.rsplit_once('.').map_or("", |(_, end)| end);
        end.len() <= 10 && end.chars().all(char::is_alphanumeric) && end.chars().any(char::is_alphabetic)
    })
}

/// `said` without the files that it names.
fn around_files(said: &str) -> String {
    said.split_whitespace().filter(|word| files_in(word).next().is_none()).collect::<Vec<_>>().join(" ")
}

/// Whether what the model clicks on is a file: one of the sidebar, of the recent ones or a tab. Not the × of one, nor its name
/// at the top. A name that is not known counts where the words say that it is in a list.
fn names_a_file(said: &str) -> bool {
    says_a_file(said) || has_word(&around_files(said), &LISTS) && may_be_a_file(said)
}

/// Whether `said` is something that is not known here, and no button by its own words.
fn may_be_a_file(said: &str) -> bool {
    !is_known(said) && !is_a_place_of_the_text(said) && !is_a_button(said)
}

fn is_a_button(said: &str) -> bool {
    closes(&around_files(said)) || has_word(said, &["botao", "button", "icone", "icon", "menu", "painel"])
}

fn closes(said: &str) -> bool {
    has_word(said, &["fechar", "fecha", "close", "x"]) || said.contains('\u{d7}')
}

/// Whether `said` is a file, by an ending or by the word itself.
fn says_a_file(said: &str) -> bool {
    let around = around_files(said);
    let words = words_of_button(said);
    let called = words.len() > 1 && words[0] == "arquivo" && words[1..] != ["novo"];
    !closes(&around) && !said.contains('\u{d7}') && !has_word(&around, &["titulo", "title"]) && (files_in(said).next().is_some() || called)
}

/// Whether `op` saves the text in front.
fn writes_the_file(op: &DiveInputOp, said: &str) -> bool {
    act_of(op, said, Keyboard::Text) == Some(Act::Save)
}

/// Whether `op` cuts, or takes back what was done: something that was there goes.
fn takes_from_the_text(op: &DiveInputOp) -> bool {
    !goes_up(op) && Combo::of(op).is_some_and(|c| c.ctrl("x") || c.undoes())
}

/// What `op` does to the text in front, or to its file, with the keyboard `at`: nothing when it only moves there, selects, looks for
/// something or opens another one.
fn act_of(op: &DiveInputOp, said: &str, at: Keyboard) -> Option<Act> {
    const WITH_CTRL: [&str; 15] = ["a", "f", "g", "h", "i", "l", "n", "o", "t", "0", "plus", "minus", "equal", "Page_Up", "Page_Down"];
    const PRESSED: [(Act, &[&str]); 7] = [
        (Act::Close, &["fechar", "fecha", "close", "x", "discard", "descartar", "reload", "recarregar"]),
        (Act::Save, &["save", "salvar", "salva", "gravar"]),
        (Act::Undo, &["undo", "desfazer", "redo", "refazer"]),
        (Act::Cut, &["cut", "recortar"]),
        (Act::Paste, &["paste", "colar"]),
        (Act::Copy, &["copy", "copiar"]),
        (Act::Erase, &["replace", "substituir", "duplicar", "duplicate"]),
    ];
    match op {
        // In a field of the search it says what to look for. A line goes on in the text.
        DiveInputOp::TypeText { text } => (!text.is_empty() && !(at.in_a_field() && !text.contains(['\n', '\r']))).then_some(Act::Write),
        DiveInputOp::PointerClick { .. } => {
            if is_a_place_of_the_text(said) || says_a_file(said) || has_word(said, &["campo", "field"]) {
                return None;
            }
            // "All" is the button that replaces every match.
            let all = matches!(words_of_button(said).as_slice(), [all] if ["all", "todos", "todas"].contains(&all.as_str()));
            let pressed = || PRESSED.iter().find(|(_, words)| has_word(said, words)).map(|(act, _)| *act);
            if all { Some(Act::Erase) } else if said.contains('\u{d7}') { Some(Act::Close) } else { pressed() }
        }
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => {
            let Some(c) = Combo::of(op) else { return Some(Act::Write) };
            let held = c.ctrl || c.alt || c.superkey;
            match c.key {
                "s" if c.ctrl => Some(Act::Save),
                "w" if c.ctrl => Some(Act::Close),
                "Return" | "KP_Enter" if at == Keyboard::Replace => Some(Act::Erase),
                _ if at.in_a_field() => None,
                "v" if held => Some(Act::Paste),
                "Insert" if c.shift => Some(Act::Paste),
                "x" if c.ctrl => Some(Act::Cut),
                "Delete" if c.shift => Some(Act::Cut),
                "c" if c.ctrl => Some(Act::Copy),
                "Insert" if c.ctrl => Some(Act::Copy),
                "z" | "y" if c.ctrl => Some(Act::Undo),
                "Delete" | "BackSpace" => Some(Act::Erase),
                _ => {
                    let moves = c.moves() && c.key != "Tab" || c.goes_in_text() || c.key.is_empty() || c.plain() && c.key.len() > 1 && c.key.starts_with('F');
                    let goes = c.ctrl && !c.alt && !c.superkey && (WITH_CTRL.contains(&c.key) || c.key == "Tab") || c.brings_the_tab_of_a_number();
                    (!moves && !goes).then_some(Act::Write)
                }
            }
        }
        _ => None,
    }
}

/// Whether `op` may bring another file to the front, the keyboard being `at`, for `asked`. It says nothing of which one: that is for
/// the request and the title.
fn tries_a_file(op: &DiveInputOp, said: &str, at: Keyboard, asked: &Request) -> bool {
    const OPENS: [&str; 26] = [
        "open copy", "abrir copia", "browse files", "browse", "procurar arquivos", "open", "abrir", "open recent", "abrir recente", "abrir recentes", "novo", "nova", "new", "new tab", "nova aba", "aba nova", "new file",
        "novo arquivo", "arquivo novo", "new document", "novo documento", "documento novo", "novo texto", "texto novo", "nova nota", "nota nova",
    ];
    match op {
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } => {
            let name = words_of_button(said).join(" ");
            let in_a_list = at == Keyboard::Recent && may_be_a_file(said);
            !is_a_place_of_the_text(said) && !closes(&around_files(said))
                && (names_a_file(said) || in_a_list || is_a_tab_beside(said) || may_be_a_file(said) && asked.has_file_said_in(said) || OPENS.contains(&name.as_str()) || after_button(said) == Some(Keyboard::NewTab))
        }
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => Combo::of(op).is_some_and(|c| {
            let reopens = c.ctrl && c.shift && !c.alt && !c.superkey && c.key == "t";
            let picks = at == Keyboard::Recent && c.plain() && matches!(c.key, "Return" | "KP_Enter");
            c.ctrl("o") || reopens || picks || c.brings_a_tab() || c.ctrl("Page_Down") || c.brings_the_tab_of_a_number()
        }),
        _ => false,
    }
}

/// What is selected in the editor, as far as the Dive knows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Selected {
    /// Maybe all of it: the user, or an earlier batch, may have done that.
    Unknown,
    Nothing,
    /// By so many steps.
    Piece(u8),
}

impl Selected {
    /// More than this and it could be the whole text.
    const MOST: u8 = 20;

    fn after(self, op: &DiveInputOp) -> Self {
        let combo = Combo::of(op);
        match op {
            DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => self,
            _ if goes_up(op) => self,
            _ if selects_a_piece(op) => match self {
                Self::Nothing => Self::Piece(1),
                Self::Piece(steps) if steps < Self::MOST => Self::Piece(steps + 1),
                _ => Self::Unknown,
            },
            _ if writes_over(op) => Self::Nothing,
            // A key that is held changes what the next ones do.
            DiveInputOp::KeyCombo { .. } if combo.is_some_and(|c| !c.shift && c.key != "Tab" && (c.moves() || c.goes_in_text())) => Self::Nothing,
            _ => Self::Unknown,
        }
    }
}

/// A selection from the cursor to a word or a line beside it, or of what a double click is on.
fn selects_a_piece(op: &DiveInputOp) -> bool {
    match op {
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, count, .. } => *count > 1,
        DiveInputOp::KeyCombo { .. } => Combo::of(op).is_some_and(|c| {
            c.shift && !c.alt && !c.superkey && (matches!(c.key, "Left" | "Right" | "Up" | "Down") || !c.ctrl && matches!(c.key, "Home" | "End"))
        }),
        _ => false,
    }
}

fn selects_all(op: &DiveInputOp) -> bool {
    !goes_up(op) && Combo::of(op).is_some_and(|c| c.ctrl && c.key == "a")
}

/// Whether `op` does nothing but select, write or erase in a text.
fn only_writes(op: &DiveInputOp) -> bool {
    let key = || Combo::of(op).is_some_and(|c| c.goes_in_text() || c.plain() && !(c.key.len() > 1 && c.key.starts_with('F')));
    matches!(op, DiveInputOp::TypeText { .. }) || goes_up(op) || selects_all(op) || matches!(op, DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. }) && key()
}

/// Whether what is selected in a text could be gone after `op`. A key that nobody knows counts.
fn writes_over(op: &DiveInputOp) -> bool {
    const KEEP: [&str; 20] = ["a", "c", "s", "o", "f", "h", "w", "n", "t", "q", "l", "z", "y", "0", "plus", "minus", "equal", "Page_Up", "Page_Down", ""];
    match op {
        DiveInputOp::TypeText { text } => !text.is_empty(),
        _ if goes_up(op) => false,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => {
            Combo::of(op).is_none_or(|c| !(c.moves() || c.goes_in_text() || c.key == "Tab" || c.key.is_empty() || c.plain() && c.key.len() > 1 && c.key.starts_with('F') || c.ctrl && KEEP.contains(&c.key)))
        }
        _ => false,
    }
}

/// `ops` for the editor, with Escape, which only lets go of what is selected, before what would write over it. The
/// editor does not say what is selected, and the user may have selected all of it: it goes only when they ask for
/// the whole text to be changed, and a piece of it when they ask for a change and the Dive itself selected that.
/// `focused` is whether a key would go to `to`.
pub(crate) fn keeps_the_text(to: &WmWindow, focused: bool, ops: Vec<DiveInputOp>, asked: &str, before: &Typed) -> Vec<DiveInputOp> {
    if !is_editor(to) {
        return ops;
    }
    let before = before.of(to);
    let said = pointed(to, &ops, asked, &before.said, &before).into_owned();
    keeps(&to.title, focused, ops, asked, &before.pointing_at(&said))
}

/// Where the text of the editor is, whatever is open around it, in points of its window: beside the sidebar, under its bar, its tabs
/// and the two rows that search and replace, and over the line at the foot. It is enough for both of its looks, since nobody here
/// knows which one runs.
const BESIDE_THE_SIDEBAR: f64 = 224.0;
const UNDER_THE_SEARCH: f64 = 164.0;
const OVER_THE_FOOT: f64 = 28.0;

fn is_on_the_text(front: &WmWindow, ops: &[DiveInputOp]) -> bool {
    crate::actions::press_point(ops).is_some_and(|(x, y)| {
        let (x, y) = (x - f64::from(front.x), y - f64::from(front.y));
        (BESIDE_THE_SIDEBAR..f64::from(front.width)).contains(&x) && (UNDER_THE_SEARCH..f64::from(front.height) - OVER_THE_FOOT).contains(&y)
    })
}

/// What the model calls the target, and "a palavra erro" for the bare "erro" of who asks to change that word: two clicks where only
/// the text can be, on one word of the request that is no button, no file and no part of the editor. Anything else is as it was said.
fn pointed<'a>(front: &WmWindow, ops: &[DiveInputOp], asked: &str, said: &'a str, before: &Typed) -> std::borrow::Cow<'a, str> {
    if is_editor(front) { as_a_word(front, ops, asked, said, before) } else { said.into() }
}

fn as_a_word<'a>(front: &WmWindow, ops: &[DiveInputOp], asked: &str, said: &'a str, before: &Typed) -> std::borrow::Cow<'a, str> {
    let word = said.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\u{ab}' | '\u{bb}' | '\u{201c}' | '\u{201d}'));
    let mut presses = ops.iter().filter(|op| !does_nothing(op));
    let twice = matches!((presses.next(), presses.next()), (Some(DiveInputOp::PointerClick { button: DiveMouseButton::Left, count: 2, x: Some(_), y: Some(_) }), None));
    let is_one = !word.is_empty() && word.chars().all(char::is_alphanumeric) && crate::named::is_named(asked, word);
    let is_else = || is_known(word) || is_a_button(word) || ops.iter().any(|op| act_of(op, word, Keyboard::Text).is_some()) || Request::read(asked).has_file_said_in(word);
    let is_there = twice && is_one && is_on_the_text(front, ops) && before.keyboard(&front.title) == Keyboard::Text;
    if is_there && orders(asked, &CHANGES) && !speaks_of_all(asked) && !is_else() { format!("a palavra {word}").into() } else { said.into() }
}

/// Whether two Escapes go out before `ops`, the second one after a moment, as `actions::lets_go_first` says: before the first thing
/// that the Dive does in the text for a request, and before a click that lets go of something, since the text may move then.
pub(crate) fn lets_go_first(front: &WmWindow, ops: &[DiveInputOp], asked: &str, before: &Typed) -> bool {
    if !is_editor(front) {
        return false;
    }
    let before = before.of(front);
    let said = pointed(front, ops, asked, &before.said, &before).into_owned();
    needs_two(&front.title, ops, asked, &before.pointing_at(&said))
}

fn needs_two(title: &str, ops: &[DiveInputOp], asked: &str, before: &Typed) -> bool {
    let Some(first) = ops.iter().find(|op| !does_nothing(op)) else { return false };
    // An Escape answers its question about what is not saved.
    if before.has_let_go(title) || before.leaves.as_deref() == Some(title.trim()) {
        return false;
    }
    let combo = Combo::of(first);
    if combo.as_ref().is_some_and(|c| c.plain() && c.key == "Escape") {
        return false;
    }
    if takes_the_selection(first, asked) {
        return false;
    }
    let in_text = selects_all(first) || writes_over(first) || combo.is_some_and(|c| c.goes_in_text() || c.moves());
    let kept = keeps(title, true, ops.to_vec(), asked, before);
    let puts_one = kept.iter().find(|op| !does_nothing(op)) != Some(first);
    before.keyboard.is_none() && in_text || puts_one && clicks(first)
}

fn keeps(title: &str, focused: bool, ops: Vec<DiveInputOp>, asked: &str, before: &Typed) -> Vec<DiveInputOp> {
    let wants = before.wants(title, asked);
    if wants == Wants::Yes {
        return ops;
    }
    // Enter and space press a button of its question, which Escape would close.
    let asks = before.leaves.as_deref() == Some(title.trim());
    let presses = |op: &DiveInputOp| Combo::of(op).is_some_and(|c| matches!(c.key, "Return" | "KP_Enter" | "space"));
    let changes = orders(asked, &CHANGES) || asks_to_cut(asked);
    let mut selected = before.selected(title);
    let mut keyboard = before.keyboard(title);
    // Where nobody knows whether they want all of it changed, Ctrl+A only goes out after their yes, and that one is for the
    // first thing that writes after it.
    let mut agreed = wants == Wants::Unsure && before.has_all(title);
    let mut kept = Vec::with_capacity(ops.len() + 1);
    for op in ops {
        let lets_go = if keyboard == Keyboard::NewTab {
            // Nothing is written there yet, but a menu may be open over it.
            writes_over(&op)
        } else if agreed || !keyboard.in_text() || takes_the_selection(&op, asked) {
            false
        } else if writes_over(&op) {
            selected == Selected::Unknown || !changes && selected != Selected::Nothing
        } else {
            focused && changes && selects_a_piece(&op) && selected == Selected::Unknown
        };
        if lets_go && !(asks && presses(&op)) {
            let escape = DiveInputOp::KeyCombo { keys: vec!["Escape".into()] };
            selected = selected.after(&escape);
            kept.push(escape);
        }
        // What a key does in a field says nothing of the text, which keeps what is selected there.
        let was = keyboard;
        keyboard = keyboard.after(&op, &before.said);
        // Nor does a click on a button, which may bring another text.
        selected = if was.in_text() && !clicks_beside(&op, &before.said) { selected.after(&op) } else { Selected::Unknown };
        agreed = agreed && !writes_over(&op) || wants == Wants::Unsure && selects_all(&op);
        kept.push(op);
    }
    kept
}

fn clicks(op: &DiveInputOp) -> bool {
    matches!(op, DiveInputOp::PointerClick { .. })
}

/// Whether `op` does something where nothing has the keyboard: Tab goes to a button, for the next Enter to press, and a paste
/// goes over what is selected. What is undone would be of the user, since what the Dive typed may be lost.
fn acts_without_the_keyboard(op: &DiveInputOp) -> bool {
    let tab = |c: &Combo| c.key == "Tab" && !c.ctrl && !c.alt && !c.superkey;
    let pastes = |c: &Combo| (c.ctrl || c.alt || c.superkey) && (writes_over(op) || matches!(c.key, "z" | "y"));
    matches!(op, DiveInputOp::TypeText { text } if text.contains('\t')) || !goes_up(op) && Combo::of(op).is_some_and(|c| tab(&c) || pastes(&c))
}

/// Whether `op` changes the text that has the keyboard, by writing over it or by taking back what was done.
fn changes_the_text(op: &DiveInputOp) -> bool {
    writes_over(op) || !goes_up(op) && Combo::of(op).is_some_and(|c| c.undoes())
}

/// Whether `op` clicks somewhere else than in the text, where a second click selects a word.
fn clicks_beside(op: &DiveInputOp, said: &str) -> bool {
    clicks(op) && !said.trim().is_empty() && !is_in_the_text(said) && !is_the_page(said) && !is_a_place_of_the_text(said)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Naming {
    /// The task that opened it.
    task: u64,
    /// For a new folder, and not for what was selected.
    new: bool,
    has_name: bool,
}

/// The words are the user's.
impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Typed({}, moved: {})", self.text.len(), self.moved)
    }
}

impl Typed {
    fn of(&self, front: &WmWindow) -> Self {
        if self.window == front.id { self.clone() } else { Self { trashed: self.trashed, asked_with: self.asked_with.clone(), asked: self.asked.clone(), may_lose: self.may_lose, last: self.last, said: self.said.clone(), tried: self.tried.clone(), waits: self.waits.clone(), began: self.began, came: self.came, start: self.start.clone(), agreed: self.agreed.clone(), doubt: self.doubt.clone(), ..Self::default() } }
    }

    pub(crate) fn may_lose(self, yes: bool) -> Self {
        Self { may_lose: yes, ..self }
    }

    pub(crate) fn asked_with(mut self, title: &str) -> Self {
        self.asked_with = title.trim().into();
        self
    }

    /// With the words of the request.
    pub(crate) fn asked(self, asked: &str) -> Self {
        Self { asked: asked.into(), ..self }
    }

    /// With what the model calls the target of the batch that comes now.
    pub(crate) fn pointing_at(self, said: &str) -> Self {
        Self { said: said.into(), ..self }
    }

    /// Where the keyboard is. What was clicked on, and that nobody knew for a file, is one when it came to the front: the editor gave
    /// the keyboard to its text.
    fn keyboard(&self, title: &str) -> Keyboard {
        let came = self.clicked.as_ref().is_some_and(|(was, said)| {
            let name = name_of(title);
            name != was || Name::of(name).is_some_and(|name| Request::read(&self.asked).has_file_called(&name, said))
        });
        self.keyboard.map(|(_, at)| at).filter(|at| *at != Keyboard::Unsure || !came).unwrap_or(Keyboard::Text)
    }

    /// Whether the keyboard is back in the text, after a button that gives it back. With another title the button closed a
    /// tab, or gave the file a name, and then it is not.
    fn is_back(&self, title: &str) -> bool {
        self.back.as_ref().is_some_and(|back| back.of == name_of(title) && !(back.saves && is_unsaved(title)))
    }

    /// Whether the title says that this is `file`: with `same` by its whole name, and else by all the words that the user said.
    fn is_there(&self, file: &File, title: &str, asked: &Request, same: bool) -> bool {
        let name = name_of(title);
        let tried = self.tried.as_ref();
        let start = self.start.as_deref().map(name_of).or(tried.map(|tried| tried.was.as_str()));
        match file {
            File::Named(names) => {
                let Some(shown) = Name::of(name) else { return false };
                let opened = tried.map(|tried| tried.opened.as_slice()).unwrap_or_default();
                names.iter().any(|name| if same { name.is(&shown) } else { name.is_in(&shown) }) || is_opened(names, opened, name, asked)
            }
            // Nobody can tell two texts without a file by the title.
            File::Other => (start.is_some() || tried.is_some()) && start != Some(name) || name == UNTITLED && tried.is_some(),
            File::New => {
                let named = || Name::of(name).is_some_and(|name| asked.called().iter().any(|called| called.is(&name)));
                name == UNTITLED && (tried.is_some() || start != Some(UNTITLED)) || named() || tried.is_some_and(|tried| tried.new) && start != Some(name)
            }
            File::Start => start.is_none_or(|start| start == name),
        }
    }

    /// Whether something was done to open a file, or another one came by itself: from then on nothing is for the one of before.
    fn has_tried(&self, title: &str) -> bool {
        self.tried.is_some() || self.start.as_deref().is_some_and(|start| name_of(start) != name_of(title))
    }

    /// The files that `act` may be done in for `asked`. With none, whatever is in front.
    fn files_for(&self, title: &str, asked: &Request, act: Act) -> Vec<File> {
        if asked.has_files() {
            return asked.files_for(act, self.has_tried(title)).into_iter().cloned().collect();
        }
        self.tried.as_ref().and_then(|tried| tried.file.clone()).filter(|_| act != Act::Copy).into_iter().collect()
    }

    /// Whether they want the whole text in front to be changed: only what they say of this one counts.
    fn wants(&self, title: &str, asked: &str) -> Wants {
        let request = Request::read(asked);
        let all = wants_all(&request.without_names(asked));
        if all == Wants::No {
            return all;
        }
        let of_it = wants_all(&request.said_of_it(asked, self.has_tried(title), |file| self.is_there(file, title, &request, true)));
        match (all, of_it) {
            (_, Wants::No) => Wants::No,
            (Wants::Yes, Wants::Yes) if self.waiting(title, &request).is_none() && !self.may_be_elsewhere(title, &request, Act::Erase) => Wants::Yes,
            _ => Wants::Unsure,
        }
    }

    /// What an earlier request still waits for, when this one does not say which file it is about.
    fn waiting(&self, title: &str, asked: &Request) -> Option<&Waits> {
        self.waits.as_ref().filter(|waits| !asked.has_files() && !asked.is_here() && self.tried.as_ref().is_none_or(|tried| tried.file.is_none()) && !waits.is_there(title))
    }

    /// Whether `act` may be meant for a file that did not come: this request, or an earlier one that this says nothing of, goes somewhere
    /// that nobody here knows for a part of the text in front, and the title does not say that it is that. Then the user is asked.
    fn may_be_elsewhere(&self, title: &str, asked: &Request, act: Act) -> bool {
        let name = name_of(title);
        if self.agreed.as_ref().is_some_and(|(of, all)| of == name && (*all || act != Act::Erase)) {
            return false;
        }
        if let Some(stray) = asked.stray_for(act) {
            // "Abre aquilo": the Dive opened a file for it, by its path.
            let opened = || self.tried.as_ref().and_then(|tried| tried.file.as_ref()).is_some_and(|file| self.is_there(file, title, asked, true));
            return !(stray.is_reached(name, self.start.as_deref().map(name_of)) || !stray.has_words() && opened());
        }
        !asked.has_files() && !asked.is_here() && self.doubt.as_ref().is_some_and(|doubt| {
            let agreed = act != Act::Erase && doubt.saves.as_deref() == Some(name);
            !agreed && !doubt.stray.is_reached(name, doubt.was.as_deref())
        })
    }

    /// Whether `act` would be done in another file than the one that was asked for.
    fn misses(&self, title: &str, asked: &str, act: Act) -> bool {
        let request = Request::read(asked);
        if act != Act::Copy && self.waiting(title, &request).is_some_and(|waits| waits.at.elapsed() < STILL_MEANT) {
            return true;
        }
        let files = self.files_for(title, &request, act);
        let same = act.needs_the_same_name() || !files.is_empty() && speaks_of_all(asked);
        !files.is_empty() && !files.iter().any(|file| self.is_there(file, title, &request, same))
    }

    /// Whether the file in front is one that nobody asked for: it was another when they did.
    fn is_astray(&self, title: &str, asked: &str, act: Act) -> bool {
        let Some(start) = self.start.as_deref().map(name_of).filter(|start| *start != name_of(title)) else { return false };
        let request = Request::read(asked);
        if let Some(stray) = request.last_stray() {
            // What would lose a text is asked, by the name of this one, and what they said yes to goes on.
            let is_asked = matches!(act, Act::Save | Act::Close) || self.has_all(title) || act == Act::Erase && self.wants(title, asked) != Wants::No;
            if stray.is_reached(name_of(title), Some(start)) || is_asked || self.agreed.as_ref().is_some_and(|(of, _)| of == name_of(title)) {
                return false;
            }
        }
        // The first time that a text is saved gives it a name.
        let gets_a_name = start == UNTITLED && request.saves();
        let came = self.waits.as_ref().is_some_and(|waits| waits.is_there(title));
        !(request.has_files() || request.moves() || gets_a_name || came || self.tried.as_ref().is_some_and(|tried| tried.file.is_some()))
    }

    /// Why nothing of `ops` may go to the text in front, when that is not the one that was asked for. After what may bring another
    /// one, in the same batch, nobody knows yet.
    fn is_wrong_for(&self, title: &str, asked: &str, ops: &[DiveInputOp]) -> Option<&'static str> {
        let request = Request::read(asked);
        let mut keyboard = self.keyboard(title);
        let mut tried = false;
        for op in ops {
            if let Some(act) = act_of(op, &self.said, keyboard) {
                if self.misses(title, asked, act) || tried && request.has_files() && !request.files_for(act, true).is_empty() {
                    return Some(NOT_OPEN);
                }
                if act == Act::Paste && request.lands_in_doubt() && self.may_be_elsewhere(title, &request, act) {
                    return Some(NOT_OPEN);
                }
                if act != Act::Copy && self.is_astray(title, asked, act) {
                    return Some(ANOTHER_FILE);
                }
            }
            tried |= tries_a_file(op, &self.said, keyboard, &request);
            keyboard = keyboard.after(op, &self.said);
        }
        None
    }

    /// How long the file that was asked for may still take to show in `front`, for what would change the text there.
    pub(crate) fn comes_in(&self, front: &WmWindow, ops: &[DiveInputOp], said: &str) -> Option<std::time::Duration> {
        if is_editor(front) { self.clone().pointing_at(said).comes_under(&front.title, ops) } else { None }
    }

    fn comes_under(&self, title: &str, ops: &[DiveInputOp]) -> Option<std::time::Duration> {
        let keyboard = self.keyboard(title);
        // What is selected before it comes is of the text of before.
        let act = |op: &DiveInputOp| if selects_all(op) { Some(Act::Erase) } else { act_of(op, &self.said, keyboard) };
        let request = Request::read(&self.asked);
        let acts: Vec<Act> = ops.iter().filter_map(act).collect();
        if acts.iter().any(|act| self.misses(title, &self.asked, *act)) {
            return match (&self.tried, self.waiting(title, &request)) {
                (Some(tried), _) => left_of(tried.at, tried.takes),
                (None, Some(waits)) => left_of(waits.at, waits.takes),
                (None, None) => None,
            };
        }
        let settles = acts.iter().any(|act| !self.files_for(title, &request, *act).is_empty());
        self.tried.as_ref().filter(|tried| tried.same && settles).and_then(|tried| left_of(tried.at, FILE_OPENS))
    }

    /// How long the file that the Dive opened may still take to be the one in front.
    #[cfg(test)]
    pub(crate) fn still_comes(&self, title: &str) -> Option<std::time::Duration> {
        let tried = self.tried.as_ref()?;
        let is_there = self.is_there(tried.file.as_ref()?, title, &Request::read(&self.asked), true);
        if is_there { left_of(tried.at, FILE_OPENS).filter(|_| tried.same) } else { left_of(tried.at, tried.takes) }
    }

    /// Whether what is in front may be of another folder than the file that was asked for.
    fn doubts(&self, title: &str) -> bool {
        self.tried.as_ref().is_some_and(|tried| tried.doubt && tried.opened.iter().flatten().any(|name| low(name) == low(name_of(title))))
    }

    /// The user asks for something else now, `titles` being the ones that the editor has. A file of before that nobody saw is still
    /// meant, unless they say which one they mean.
    pub(crate) fn begins(&mut self, asked: &str, titles: &[&str]) {
        self.sees(titles);
        let (before, now) = (Request::read(&self.asked), Request::read(asked));
        let tried = self.tried.take();
        let file = before.files().last().filter(|file| matches!(file, File::Named(_))).cloned().or_else(|| tried.as_ref().and_then(|tried| tried.file.clone()));
        let mut left = before.leaves_in_doubt();
        if self.came || now.has_files() || now.is_here() {
            self.waits = None;
        } else if let Some(file) = file.filter(|file| may_be_of_the_editor(file, tried.is_some())) {
            let at = tried.as_ref().map(|tried| tried.at).or(self.began).unwrap_or_else(std::time::Instant::now);
            let takes = tried.as_ref().map_or(FILE_OPENS, |tried| tried.takes);
            self.waits = Some(Waits { file, opened: tried.map(|tried| tried.opened).unwrap_or_default(), at, takes });
            left = None;
        } else if left.is_some() {
            // They went on to somewhere else.
            self.waits = None;
        }
        // The same of where they said to go, which is no name of a file here.
        let was = self.start.as_deref().map(|start| name_of(start).to_string());
        let there = |doubt: &Doubt| titles.iter().any(|title| doubt.stray.is_reached(name_of(title), doubt.was.as_deref()));
        let over = self.came || self.agreed.as_ref().is_some_and(|(_, all)| *all) || now.has_files() || now.is_here();
        let doubt = left.map(|stray| Doubt { stray, was, saves: None }).or_else(|| self.doubt.take());
        self.doubt = doubt.filter(|doubt| !over && !there(doubt));
        if let (Some(doubt), Some((of, false))) = (self.doubt.as_mut(), self.agreed.take()) {
            doubt.saves = Some(of);
        }
        (self.asked, self.began, self.came, self.agreed) = (asked.into(), Some(std::time::Instant::now()), false, None);
    }

    /// The editor has this title as the user asks, if it is open.
    pub(crate) fn starts_with(&mut self, title: Option<String>) {
        self.start = title;
    }

    /// Whether the titles of the editor say something that matters now.
    pub(crate) fn looks_for_a_file(&self) -> bool {
        self.waits.is_some() || !self.came && Request::read(&self.asked).has_files()
    }

    /// The editor has these titles now. What was asked for is there, or not yet.
    pub(crate) fn sees(&mut self, titles: &[&str]) {
        if titles.is_empty() {
            return;
        }
        let asked = Request::read(&self.asked);
        let file = asked.files().last().cloned().or_else(|| self.tried.as_ref().and_then(|tried| tried.file.clone()));
        self.came |= file.is_some_and(|file| titles.iter().any(|title| self.is_there(&file, title, &asked, true)));
        // It came late, and what they ask now is about it.
        if let Some(title) = self.waits.as_ref().and_then(|waits| titles.iter().find(|title| waits.is_there(title))) {
            (self.start, self.waits) = (Some(title.to_string()), None);
        }
    }

    /// The user stopped it: nothing that they asked for is waited for any more.
    pub(crate) fn stopped(&mut self) {
        (self.waits, self.doubt, self.agreed, self.came) = (None, None, None, true);
    }

    /// A program opened a file in the editor for `task`, by one of these `names`. With none it opens a new text where the editor
    /// is open already, and else the ones of before. `there` are the titles that the editor has now. `reads`: the file was looked
    /// at, and the editor does open it.
    pub(crate) fn opening(mut self, task: u64, names: Vec<String>, there: &[&str], reads: bool) -> Self {
        let was = there.first().copied().unwrap_or_default();
        let before = self.tried.take().filter(|tried| tried.task == task);
        let file = match names.first().and_then(|name| Name::of(name)) {
            Some(name) => Some(File::Named(vec![name])),
            // What the editor had before may come back with it.
            None => (!there.is_empty()).then_some(File::New).or(before.as_ref().and_then(|tried| tried.file.clone())),
        };
        let same = there.iter().any(|title| names.iter().any(|name| low(name) == low(name_of(title))));
        let mut opened = before.as_ref().map(|tried| tried.opened.clone()).unwrap_or_default();
        opened.extend((!names.is_empty()).then_some(names));
        let was = before.map_or(name_of(was).to_string(), |tried| tried.was);
        self.tried = Some(Tried { takes: PROGRAM_OPENS, was, opened, file, doubt: same && !reads, same: same && reads, ..Tried::now(task, "") });
        self
    }

    /// The file called `name` did not open for `task`, and nothing is on its way.
    pub(crate) fn did_not_open(self, task: u64, name: String, there: &[&str]) -> Self {
        let mut typed = self.opening(task, vec![name], there, false);
        typed.tried.iter_mut().for_each(|tried| tried.takes = std::time::Duration::ZERO);
        typed
    }

    /// Nothing is selected in the text of `title` now: see [`lets_go_first`].
    pub(crate) fn let_go(self, title: &str) -> Self {
        Self { let_go: Some((std::time::Instant::now(), name_of(title).into())), ..self }
    }

    /// The user has a keyboard too, and that holds for no longer than a moment.
    fn has_let_go(&self, title: &str) -> bool {
        const MOMENT: std::time::Duration = std::time::Duration::from_secs(1);
        self.let_go.as_ref().is_some_and(|(at, of)| of == name_of(title) && at.elapsed() < MOMENT)
    }

    /// Whether the last thing that the Dive did here was to select all of this text.
    fn has_all(&self, title: &str) -> bool {
        self.whole.as_ref().is_some_and(|(_, of)| of == title.trim())
    }

    fn selected(&self, title: &str) -> Selected {
        if self.has_let_go(title) {
            return Selected::Nothing;
        }
        self.piece.as_ref().filter(|piece| piece.of == name_of(title)).map_or(Selected::Unknown, |piece| Selected::Piece(piece.steps))
    }

    /// That nothing is selected holds for no longer than a batch: the user has a keyboard too.
    fn piece_after(&self, title: &str, ops: &[DiveInputOp], task: u64) -> Option<Piece> {
        match ops.iter().fold(self.selected(title), Selected::after) {
            Selected::Piece(steps) => Some(Piece { task, of: name_of(title).into(), steps }),
            _ => None,
        }
    }

    /// How long ago the Dive sent something.
    pub(crate) fn since(&self) -> Option<std::time::Duration> {
        self.last.map(|at| at.elapsed())
    }

    /// Another window is in front: what a key does there is about something else.
    pub(crate) fn window_changed(&mut self) {
        (self.naming, self.whole) = (None, None);
    }

    /// The name that the next Enter would give to a new folder.
    pub(crate) fn new_folder(&self) -> Option<&str> {
        self.naming.filter(|n| n.new && n.has_name).map(|_| self.text.as_str())
    }

    /// Files still makes the folder, and what is typed before the field is there would search instead.
    pub(crate) fn waits_for_a_name(&self) -> bool {
        self.naming.is_some_and(|n| n.new && !n.has_name)
    }

    /// What it still says for `task`: a stop, the user's hand on the mouse and a new request all make another.
    pub(crate) fn during(mut self, task: u64) -> Self {
        self.naming = self.naming.filter(|n| n.task == task);
        self.trashed = self.trashed.filter(|of| *of == task);
        self.piece = self.piece.filter(|piece| piece.task == task);
        self.whole = self.whole.filter(|(of, _)| *of == task);
        self.keyboard = self.keyboard.filter(|(of, _)| *of == task);
        self.tried = self.tried.filter(|tried| tried.task == task);
        self
    }

    /// What only the editor needs to be told of `ops`.
    fn in_the_editor(mut self, front: &WmWindow, ops: &[DiveInputOp], task: u64) -> Self {
        self = self.during(task);
        // Only right after what was selected was let go of, and the text did not move: see `actions::lets_go_first`.
        if self.has_let_go(&front.title) {
            self.said = as_a_word(front, ops, &self.asked, &self.said, &self).into_owned();
        }
        // The editor may be asking already. The button that saves is then the one of its question, which closes the tab, and the
        // next one may have the same name.
        let asked = self.leaves.as_deref() == Some(front.title.trim());
        self.leaves = leaves_with(front, ops, self.leaves);
        let at = |from: Keyboard, ops: &[DiveInputOp]| ops.iter().fold(from, |at, op| at.after(op, &self.said));
        let from = self.keyboard(&front.title);
        let request = Request::read(&self.asked);
        let name = name_of(&front.title);
        for (n, op) in ops.iter().enumerate() {
            let tries = tries_a_file(op, &self.said, at(from, &ops[..n]), &request);
            if tries {
                let same = request.has_files() && request.files().any(|file| matches!(file, File::Named(_)) && self.is_there(file, name, &request, true));
                // A click on that name proves nothing more of one that nobody could look at.
                let before = self.tried.take().unwrap_or_else(|| Tried::now(task, name));
                // A program may still be opening one.
                let more = left_of(before.at, before.takes).filter(|left| *left > FILE_OPENS);
                let takes = more.unwrap_or(FILE_OPENS);
                self.tried = Some(Tried { was: before.was, opened: before.opened, file: before.file, doubt: before.doubt, new: before.new, same, takes, ..Tried::now(task, name) });
            }
            if clicks(op) {
                self.clicked = (tries || may_be_a_file(&self.said)).then(|| (name.to_string(), self.said.clone()));
            }
        }
        if let Some(tried) = self.tried.as_mut().filter(|_| name == UNTITLED) {
            tried.new |= ops.iter().any(writes_over);
        }
        // They said yes to this one, by its name.
        // In one batch, or in two.
        let selects = ops.iter().position(selects_all).or(self.has_all(&front.title).then_some(0));
        let all = selects.is_some_and(|from| ops[from..].iter().any(writes_over));
        let writes = |act: Act| ops.iter().any(|op| act_of(op, &self.said, from) == Some(act)) && self.may_be_elsewhere(name, &request, act);
        if all && self.may_be_elsewhere(name, &request, Act::Erase) {
            self.agreed = Some((name.into(), true));
        } else if writes(Act::Save) || writes(Act::Close) {
            self.agreed = Some((name.into(), false));
        }
        let agreed = all || ops.iter().any(|op| writes_the_file(op, &self.said) || matches!(act_of(op, &self.said, from), Some(Act::Erase | Act::Cut)));
        if agreed && self.waits.as_ref().is_some_and(|waits| waits.at.elapsed() >= STILL_MEANT) {
            self.waits = None;
        }
        // Nothing that began or ended in a field is a piece of the text.
        let in_text = (0..=ops.len()).all(|n| at(from, &ops[..n]).in_text()) && !ops.iter().any(|op| clicks_beside(op, &self.said));
        let to = at(from, ops);
        self.piece = self.piece_after(&front.title, ops, task).filter(|_| in_text);
        self.keyboard = Some((task, to));
        self.back = match self.back.take() {
            _ if to != Keyboard::Back => None,
            _ if ops.iter().any(clicks) => {
                let (of, saves) = (name_of(&front.title).to_string(), saves(&self.said));
                // One without a file asks for its name, and comes back without the keyboard.
                let gives = !asked && !(saves && (of.is_empty() || of == "Untitled"));
                gives.then_some(Back { of, saves })
            }
            // The mark comes with what is written.
            back => back.map(|back| Back { saves: back.saves && !ops.iter().any(writes_over), ..back }),
        };
        self.whole = matches!(ops, [op] if selects_all(op)).then(|| (task, front.title.trim().into()));
        self.let_go = None;
        self
    }

    /// With what `ops` wrote in `front`, for `task`.
    pub(crate) fn and(&self, front: &WmWindow, ops: &[DiveInputOp], task: u64) -> Self {
        // More than any name, and it holds nothing else for long.
        const MOST: usize = 4096;
        let mut now = Self { window: front.id.clone(), ..self.of(front) };
        now.last = Some(std::time::Instant::now());
        if erases_a_picture(front, ops) {
            now.trashed = Some(task);
        }
        if is_editor(front) {
            now = now.in_the_editor(front, ops, task);
        }
        // Ctrl+Shift+N or F2, a text, and nothing else: whatever comes after that, or in between, ends it.
        let begins = |fits: fn(&Combo) -> bool| matches!(ops, [DiveInputOp::KeyCombo { .. }]) && Combo::of(&ops[0]).is_some_and(|c| fits(&c));
        now.naming = match (ops, now.naming) {
            _ if begins(Combo::makes_a_folder) => Some(Naming { task, new: true, has_name: false }),
            _ if begins(Combo::renames) => Some(Naming { task, new: false, has_name: false }),
            ([DiveInputOp::TypeText { .. }], Some(open)) if open.task == task && !open.has_name => Some(Naming { has_name: true, ..open }),
            _ => None,
        };
        if now.naming.is_some_and(|n| !n.has_name) {
            (now.text, now.moved) = Default::default();
        }
        for op in ops {
            let combo = Combo::of(op);
            match op {
                DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => {}
                _ if goes_up(op) => {}
                DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => (now.text, now.moved) = Default::default(),
                DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => match combo {
                    Some(c) if c.plain() && matches!(c.key, "Return" | "KP_Enter" | "Escape" | "F2") => (now.text, now.moved) = Default::default(),
                    Some(c) if c.plain() && c.key == "BackSpace" => drop(now.text.pop()),
                    _ => match typed(std::slice::from_ref(op)) {
                        Some(key) if !key.is_empty() => now.text.push_str(&key),
                        _ => now.moved |= !now.text.is_empty(),
                    },
                },
                DiveInputOp::TypeText { text } => now.text.push_str(text),
            }
        }
        if now.text.len() > MOST {
            (now.text, now.moved) = (String::new(), true);
        }
        now
    }
}

/// `title` is the one the window has now, `asked` what the user wrote or said, never a text of a page
/// or of the model. `said` is what the model calls the target of a click, and
/// `before` what the Dive wrote there until now.
pub(crate) fn judge(app: App, title: &str, asked: &str, said: &str, before: &Typed, ops: &[DiveInputOp]) -> Say {
    if ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. })) {
        return Say::Go;
    }
    let title = title.trim();
    let name = if app == App::Editor { title.trim_start_matches('\u{2022}').trim() } else { title };
    let Some(typed) = typed(ops) else { return ask_to_press("uma tecla que não reconheço".into(), if name.is_empty() { "este app" } else { name }) };
    // A name may come in pieces, some of them long ago.
    let whole = format!("{}{typed}", before.text);
    // In the editor a text is only a text: it may speak of the file.
    let named = app != App::Editor && [&typed, &whole].into_iter().any(|text| is_own(text) || text.split_whitespace().any(is_own));
    if named || is_own(name) || OWN_FOLDERS.contains(&low(name).as_str()) {
        return Say::Never(OWN_LOCK);
    }
    if app == App::Settings && typed.chars().count() > MOST_SHOWN {
        return Say::Never(TOO_LONG);
    }
    let wants = if app == App::Editor { before.wants(title, asked) } else { Wants::No };
    let wrong = if app == App::Editor { before.clone().pointing_at(said).is_wrong_for(title, asked, ops) } else { None };
    let asks_first = wants == Wants::Unsure && ops.iter().any(selects_all) && !before.has_all(title);
    if asks_first && !ops.iter().all(only_writes) {
        // The yes would be for the rest too.
        return Say::Never(KEEPS_THE_TEXT);
    }
    if app == App::Editor && ops.iter().any(selects_all) && wants == Wants::No {
        // The editor selects a little after the key, when what comes next in the batch may be there already.
        if ops.iter().any(writes_over) || !orders(asked, &["seleciona", "selecione", "selecionar", "select", "copia", "copie", "copiar", "copy"]) {
            // They may want all of another file.
            return Say::Never(if speaks_of_all(asked) { NOT_OPEN } else { KEEPS_THE_TEXT });
        }
    }
    // Also when all of a text may be changed: here nobody knows which one that would be, nor what is selected.
    if app == App::Editor {
        let asks = before.leaves.as_deref() == Some(title);
        let mut keyboard = before.keyboard(title);
        // The button that gives the keyboard back is of this same batch, and it may not be there yet.
        let mut just = false;
        for op in ops {
            let presses = !goes_up(op) && Combo::of(op).is_some_and(|c| matches!(c.key, "Return" | "KP_Enter"));
            // Those press a button of its question, which has a rule of its own.
            let answers = asks && (presses || !goes_up(op) && Combo::of(op).is_some_and(|c| c.key == "space"));
            let enters = presses || matches!(op, DiveInputOp::TypeText { text } if text.contains(['\n', '\r']));
            match keyboard {
                Keyboard::Unsure if changes_the_text(op) && !answers => return Say::Never(wrong.unwrap_or(WHICH_FIELD)),
                // With this title there is no file and no text to lose. With any other it may be the one that zooms, whose
                // menu takes the Escape that would let go of what is selected.
                Keyboard::NewTab if title != UNTITLED && changes_the_text(op) && !answers => return Say::Never(WHICH_FIELD),
                // The editor asks whether to save, over the text.
                // It may do so of a tab that was not in front, and brings that one, with its mark.
                Keyboard::Closed if (asks || is_unsaved(title)) && changes_the_text(op) && !answers => return Say::Never(WHICH_FIELD),
                Keyboard::Replace if enters && !answers && !orders(asked, &CHANGES) => return Say::Never(REPLACES),
                // An editor of before 24/12/2026 gives nothing back. What is typed there is lost, and touches nothing: only that goes out.
                Keyboard::Back if !answers && (acts_without_the_keyboard(op) || writes_over(op) && (just || !before.is_back(title))) => return Say::Never(WHICH_FIELD),
                _ => {
                    keyboard = keyboard.after(op, said);
                    just = keyboard == Keyboard::Back && (just || clicks(op));
                }
            }
        }
    }
    if let Some(why) = wrong {
        return Say::Never(why);
    }
    if app == App::Editor && before.doubts(title) && ops.iter().any(|op| writes_the_file(op, said) || takes_from_the_text(op) || wants != Wants::No && (selects_all(op) || act_of(op, said, Keyboard::Text).is_some_and(|act| act != Act::Copy))) {
        return Say::Never(SAME_NAME);
    }
    if asks_first {
        // A yes would be for the wrong file.
        if before.misses(title, asked, Act::Erase) {
            return Say::Never(NOT_OPEN);
        }
        return ask(Does::InApp(InApp::ChangeAll), name);
    }
    if app == App::Editor && writes_elsewhere(ops) {
        return Say::Other;
    }
    if app == App::Viewer && ops.iter().any(trashes) && ops.iter().filter(|op| !does_nothing(op)).count() != 1 {
        return Say::Never(TRASH_ALONE);
    }
    let enter = matches!(ops, [DiveInputOp::KeyCombo { .. }]) && Combo::of(&ops[0]).is_some_and(|c| c.plain() && !c.shift && c.key == "Return");
    if app == App::Files && gives_a_name(ops, asked) {
        return Say::Go;
    }
    if app == App::Files && names_something(ops) {
        return Say::Never(NOT_THE_NAME);
    }
    if let Some(open) = before.naming.filter(|_| app == App::Files && enter) {
        let fits = open.has_name && is_common_name(&before.text, asked) && (open.new || asks_to_rename(asked));
        return if fits { Say::Go } else { Say::Never(NOT_THE_NAME) };
    }
    let request = Request::read(asked);
    let late = app == App::Editor && before.waiting(title, &request).is_some();
    let asks_which = |act: Act| late || app == App::Editor && before.may_be_elsewhere(title, &request, act);
    let all = ops.iter().map(|op| match app {
        App::Settings => settings(op, &typed),
        // What they asked for did not come, or nobody knows what it was: it may be this one that they mean.
        App::Editor if act_of(op, said, Keyboard::Text) == Some(Act::Save) && asks_which(Act::Save) => ask(Does::InApp(InApp::Save), name),
        App::Editor if act_of(op, said, Keyboard::Text) == Some(Act::Close) && asks_which(Act::Close) => ask(Does::InApp(InApp::PressInEditor), name),
        // A piece of it too. To all of it they said yes already.
        App::Editor if late && !before.has_all(title) && matches!(act_of(op, said, before.keyboard(title)), Some(Act::Erase | Act::Cut)) => {
            Combo::of(op).map_or_else(|| ask(Does::InApp(InApp::PressInEditor), name), |combo| ask_to_press(spoken(&combo), name))
        }
        App::Editor => editor(op, title, asked, said, before),
        App::Calculator => calculator(op),
        App::Player => player(op),
        App::Viewer => viewer(op, name, asked, said, before),
        App::Files => files(op, name, asked, said),
        App::Chooser => chooser(op, name, &typed),
    });
    // The first question stands for the batch: a yes is for all of it.
    let found = all.reduce(|a, b| match (a, b) {
        (Say::Never(why), _) | (_, Say::Never(why)) => Say::Never(why),
        (Say::Ask(what), _) | (_, Say::Ask(what)) => Say::Ask(what),
        (Say::Other, _) | (_, Say::Other) => Say::Other,
        (Say::Go, Say::Go) => Say::Go,
    });
    // All that was written counts, and not each piece. A yes to it is no yes to a key that opens something.
    let names_a_program = !typed.is_empty() && (before.moved && !before.text.is_empty() || starts_by_itself(&whole));
    match found {
        Some(Say::Never(why)) => Say::Never(why),
        _ if matches!(app, App::Files | App::Chooser) && names_a_program => ask_to_write(&shown(&whole), if app == App::Files { "Files" } else { name }),
        found => found.unwrap_or(Say::Go),
    }
}

/// A combination by the names of `keys.rs`: what is held, in a fixed order, and the key.
#[derive(Debug, PartialEq, Eq)]
struct Combo {
    ctrl: bool,
    alt: bool,
    shift: bool,
    superkey: bool,
    /// Empty when only the held ones are there.
    key: &'static str,
}

impl Combo {
    /// `None` for a key nobody listed, or two keys that are not held.
    fn of(op: &DiveInputOp) -> Option<Self> {
        let names = match op {
            DiveInputOp::KeyCombo { keys } => keys::combo(keys)?,
            DiveInputOp::KeySym { keysym, .. } => keys::combo(std::slice::from_ref(keysym))?,
            _ => return None,
        };
        let mut combo = Self { ctrl: false, alt: false, shift: false, superkey: false, key: "" };
        for name in names {
            match name {
                _ if keys::is_ctrl(name) => combo.ctrl = true,
                _ if keys::is_alt(name) => combo.alt = true,
                _ if keys::is_shift(name) => combo.shift = true,
                _ if keys::is_super(name) => combo.superkey = true,
                _ if combo.key.is_empty() => combo.key = name,
                _ => return None,
            }
        }
        Some(combo)
    }

    fn plain(&self) -> bool {
        !self.ctrl && !self.alt && !self.superkey
    }

    /// Ctrl and `key`, with nothing else held.
    fn ctrl(&self, key: &str) -> bool {
        self.ctrl && !self.alt && !self.shift && !self.superkey && self.key == key
    }

    /// To another word, or to an end of the text, with shift also selecting. Not Ctrl+Page_Down, which goes
    /// to another file.
    fn goes_in_text(&self) -> bool {
        self.ctrl && !self.alt && !self.superkey && matches!(self.key, "Home" | "End" | "Left" | "Right" | "Up" | "Down")
    }

    /// To the end of the line. It only selects.
    fn selects_to_the_end(&self) -> bool {
        self.shift && self.plain() && self.key == "End"
    }

    /// In the editor: a new tab, or the one beside. Not Ctrl+Page_Down, which does nothing on the last tab, and then the
    /// keyboard stays where it was.
    fn brings_a_tab(&self) -> bool {
        self.ctrl("t") || self.ctrl("Page_Up") || self.ctrl && !self.alt && !self.superkey && self.key == "Tab"
    }

    /// Alt+1 to Alt+9, in the editor.
    fn brings_the_tab_of_a_number(&self) -> bool {
        self.alt && !self.ctrl && !self.shift && !self.superkey && matches!(self.key.as_bytes(), [b'1'..=b'9'])
    }

    fn makes_a_folder(&self) -> bool {
        self.ctrl && self.shift && !self.alt && !self.superkey && self.key == "n"
    }

    fn renames(&self) -> bool {
        self.plain() && !self.shift && self.key == "F2"
    }

    fn alt_return(&self) -> bool {
        self.alt && !self.ctrl && !self.shift && !self.superkey && self.key == "Return"
    }

    /// Undo and redo.
    fn undoes(&self) -> bool {
        self.ctrl && !self.alt && !self.superkey && (self.key == "z" || !self.shift && self.key == "y")
    }

    /// In Files: up, back and forward, reload, tabs, find, copy, the list and the grid, the size of the icons,
    /// undo, the properties. All of it only looks, or can be taken back.
    fn looks_in_files(&self) -> bool {
        const WITH_CTRL: [&str; 17] = ["a", "c", "f", "h", "d", "t", "n", "l", "r", "1", "2", "0", "plus", "equal", "minus", "Tab", "Page_Down"];
        self.moves()
            || self.plain() && matches!(self.key, "BackSpace" | "F2" | "F5" | "")
            || self.alt && !self.ctrl && !self.superkey && matches!(self.key, "Up" | "Left" | "Right" | "Home")
            || self.alt_return()
            || self.undoes()
            || WITH_CTRL.iter().any(|key| self.ctrl(key))
            || self.ctrl && self.shift && !self.alt && !self.superkey && matches!(self.key, "Tab" | "plus" | "equal")
            || self.ctrl("Page_Up")
    }

    /// A cut or a paste, also the one that moves.
    fn takes_files(&self) -> bool {
        self.ctrl && !self.superkey && matches!(self.key, "v" | "x")
    }

    /// In the viewer: another picture, zoom, turning, full screen, the properties, and the copy of a picture.
    fn looks_at_a_picture(&self) -> bool {
        match (self.ctrl, self.alt, self.superkey) {
            (false, false, false) => self.moves() || matches!(self.key, "plus" | "minus" | "equal" | "0" | "1" | "2" | "f" | "F9" | "F11" | "space"),
            (true, false, false) => matches!(self.key, "plus" | "minus" | "equal" | "0" | "r") || self.ctrl("c"),
            (false, true, false) => self.alt_return(),
            _ => false,
        }
    }

    /// Moves in a window, and writes and starts nothing. With shift it selects.
    fn moves(&self) -> bool {
        const MOVES: [&str; 10] = ["Tab", "Up", "Down", "Left", "Right", "Home", "End", "Page_Up", "Page_Down", "Escape"];
        self.plain() && MOVES.contains(&self.key)
    }
}

/// A key goes up. It does nothing by itself, but only one known by name is taken.
fn goes_up(op: &DiveInputOp) -> bool {
    matches!(op, DiveInputOp::KeySym { pressed: false, .. })
}

/// By itself: it moves the pointer or scrolls, or a key goes up.
fn does_nothing(op: &DiveInputOp) -> bool {
    goes_up(op) || matches!(op, DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. })
}

/// All that a batch writes, in one piece: a name cut in two ops, or given key by key, is that name.
/// `None` when one of the keys is unknown.
fn typed(ops: &[DiveInputOp]) -> Option<String> {
    let mut all = String::new();
    for op in ops {
        match op {
            DiveInputOp::TypeText { text } => all.push_str(text),
            DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => {
                let combo = Combo::of(op)?;
                if !goes_up(op) && combo.plain() {
                    all.push_str(match combo.key {
                        "period" => ".",
                        "minus" => "-",
                        "underscore" => "_",
                        "slash" => "/",
                        "space" => " ",
                        key if key.len() == 1 => key,
                        _ => "",
                    });
                }
            }
            _ => {}
        }
    }
    Some(all)
}

/// Settings always has the title "Settings", so the page is not known, and one of them keeps commands
/// for shortcuts. Such a command has to be written, so whatever writes is asked with all of the text.
fn settings(op: &DiveInputOp, typed: &str) -> Say {
    match op {
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } | DiveInputOp::PointerButton { button: DiveMouseButton::Left, .. } => Say::Other,
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => {
            ask(Does::InApp(InApp::PressUnseen), "um botão das Settings, com o botão direito ou do meio")
        }
        DiveInputOp::TypeText { .. } => ask_to_write(&shown(typed), "Settings"),
        _ if goes_up(op) => Say::Go,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => match Combo::of(op) {
            Some(combo) if combo.moves() || combo.plain() && matches!(combo.key, "Return" | "KP_Enter") => Say::Go,
            _ if !typed.trim().is_empty() => ask_to_write(&shown(typed), "Settings"),
            combo => ask_to_press(combo.map_or_else(|| "uma tecla".into(), |c| spoken(&c)), "Settings"),
        },
        _ => Say::Go,
    }
}

/// Something is written or saved after a press or a shortcut in the same batch. That may have brought
/// another file to the front, and the title was read before it.
fn writes_elsewhere(ops: &[DiveInputOp]) -> bool {
    let leaves = |op: &DiveInputOp| match op {
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => true,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => !goes_up(op) && Combo::of(op).is_none_or(|c| !c.plain() && !c.goes_in_text() && !["a", "c", "v", "x", "z"].iter().any(|k| c.ctrl(k))),
        _ => false,
    };
    ops.iter().position(leaves).is_some_and(|at| ops[at + 1..].iter().any(|op| !does_nothing(op)))
}

/// It only counts, whatever is typed.
fn calculator(op: &DiveInputOp) -> Say {
    match op {
        DiveInputOp::TypeText { .. } => Say::Go,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if goes_up(op) || Combo::of(op).is_some_and(|c| c.plain() && !c.key.starts_with('F') || c.ctrl("c") || c.ctrl("v") || c.undoes()) => Say::Go,
        _ => Say::Other,
    }
}

/// No key of the player writes or erases anything. "q" closes it, which the rules for every app weigh.
fn player(op: &DiveInputOp) -> Say {
    match op {
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if goes_up(op) || Combo::of(op).is_some_and(|c| c.plain() && c.key != "q" || c.alt_return() || c.ctrl("o")) => Say::Go,
        _ => Say::Other,
    }
}

/// Whether this key sends the picture of the viewer to the trash.
fn trashes(op: &DiveInputOp) -> bool {
    !goes_up(op) && Combo::of(op).is_some_and(|c| c.plain() && matches!(c.key, "Delete" | "KP_Delete"))
}

/// Nobody sees whether the menu of the viewer is open, over the picture, with "Set as Wallpaper" right above
/// "Move to Trash". So the Dive leaves that menu alone, and any other click is asked. A picture is erased by
/// its key: once for each request, and only the one that was there when the user asked, or that they named.
fn viewer(op: &DiveInputOp, picture: &str, asked: &str, said: &str, before: &Typed) -> Say {
    const PICTURE: &str = "foto fotos imagem imagens photo picture image";
    const PAPER: [&str; 4] = ["wallpaper", "papel de parede", "fundo de tela", "plano de fundo"];
    const MENU: [&str; 8] = ["menu", "mais", "more", "opcoes", "options", "tres pontos", "\u{22ef}", "..."];
    let has = |text: &str, words: &[&str]| words.iter().any(|word| text.contains(word));
    let called = low(said);
    match op {
        _ if goes_up(op) => Say::Go,
        _ if trashes(op) => {
            let known = !picture.is_empty() && before.asked_with == picture || crate::named::is_named(asked, picture);
            if known && before.trashed.is_none() && crate::risk::asks_to_erase(asked, PICTURE, picture) { Say::Go } else { ask(Does::InApp(InApp::Trash), picture) }
        }
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } if has(&called, &PAPER) || has(&called, &MENU) && has(&low(asked), &PAPER) => Say::Never(WALLPAPER),
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } if !(has(&called, &MENU) || crate::risk::says_erase(said)) => {
            ask(Does::InApp(InApp::PressInViewer), if said.chars().count() > MOST_SHOWN { "" } else { said.trim() })
        }
        // The right button opens that menu too.
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => Say::Never(NO_MENU),
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => match Combo::of(op) {
            Some(combo) if combo.looks_at_a_picture() => Say::Go,
            // It presses the button that Tab went to.
            Some(combo) if combo.plain() && matches!(combo.key, "Return" | "KP_Enter") => Say::Never(NO_MENU),
            _ => Say::Other,
        },
        DiveInputOp::TypeText { text } if text.contains(char::is_control) => Say::Never(NO_MENU),
        _ => Say::Other,
    }
}

/// Whether `ops`, looked at a moment ago, still erases the picture it was let out for: the one the user said
/// yes to, by the name in the question, or the one they asked about.
pub(crate) fn is_same_picture(front: &WmWindow, ops: &[DiveInputOp], asked: &str, before: &Typed, agreed: Option<&str>) -> bool {
    if !erases_a_picture(front, ops) {
        return true;
    }
    agreed.map_or_else(|| verdict(front, ops, asked, "", before) == Some(Verdict::Free), |name| name == front.title.trim())
}

/// Whether `ops` erases what `front` shows, so that its title has to be the one of now.
pub(crate) fn erases_a_picture(front: &WmWindow, ops: &[DiveInputOp]) -> bool {
    ops.iter().any(trashes) && App::of(front) == Some(App::Viewer)
}

/// The name of a text in the editor, without the mark of what is not saved.
fn name_of(title: &str) -> &str {
    title.trim().trim_start_matches('\u{2022}').trim()
}

/// The mark of the editor on a text with something that is not saved.
/// What the editor calls a text that has no file.
const UNTITLED: &str = "Untitled";

impl Waits {
    fn is_there(&self, title: &str) -> bool {
        let File::Named(names) = &self.file else { return false };
        let name = name_of(title);
        Name::of(name).is_some_and(|shown| names.iter().any(|name| name.is(&shown))) || self.opened.iter().flatten().any(|opened| low(opened) == low(name))
    }
}

/// Whether the next request may still mean this file, `tried` telling whether something was done to open it in the editor. "Abre o
/// firefox" and "abre a foto.png" are about no text.
fn may_be_of_the_editor(file: &File, tried: bool) -> bool {
    matches!(file, File::Named(names) if names.iter().all(|name| name.ends_as_a_text() || tried && !name.has_end()))
}

/// Whether the Dive opened the file of this title itself, for one of these `names`: then the whole name was looked at. One that is
/// like none of the request is the user's too, since no model opens what they did not name.
fn is_opened(names: &[Name], opened: &[Vec<String>], title: &str, asked: &Request) -> bool {
    let like = |names: &[Name], group: &[String]| group.iter().filter_map(|name| Name::of(name)).any(|opened| names.iter().any(|name| name.is_in(&opened) || opened.is_in(name)));
    let of_the_request = |group: &[String]| asked.files().any(|file| matches!(file, File::Named(names) if like(names, group)));
    opened.iter().filter(|group| group.iter().any(|name| low(name) == low(title))).any(|group| like(names, group) || !of_the_request(group))
}

fn is_unsaved(title: &str) -> bool {
    title.trim_start().starts_with('\u{2022}')
}

/// The title of the editor while its question about what is not saved may be open: a press on what nobody sees or
/// Ctrl+W opens it, and Escape closes it. A text that is written goes in the document, where Enter is a new line.
fn leaves_with(front: &WmWindow, ops: &[DiveInputOp], was: Option<String>) -> Option<String> {
    let any = |fits: &dyn Fn(&Combo) -> bool| ops.iter().any(|op| Combo::of(op).is_some_and(|c| fits(&c)));
    let clicks = ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. }));
    if is_unsaved(&front.title) && (clicks || any(&|c| c.ctrl("w"))) {
        Some(front.title.trim().into())
    } else {
        let writes = ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { text } if text.contains(char::is_alphanumeric)));
        was.filter(|_| !writes && !any(&|c| c.plain() && c.key == "Escape"))
    }
}

/// The question of the editor about a text that is not saved, "Save Changes?", for the direct Dive, which knows no more of it than what the
/// Dive did: the editor tells nothing of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Closing {
    window: String,
    /// The box is over the text of this title. With another one in front it is gone.
    title: String,
    /// It is surely there, or a Tab may have given the keyboard to one of its buttons: then a letter in the text says nothing of it, for the
    /// text gets the letters under the box too.
    firm: bool,
}

impl Closing {
    fn is_over(&self, front: &WmWindow) -> bool {
        is_editor(front) && self.window == front.id && self.title == front.title.trim()
    }

    /// After `ops`, each key of which is a whole shortcut, went to `front`, a window of the editor.
    pub(crate) fn after(was: &[Self], front: &WmWindow, ops: &[DiveInputOp]) -> Option<Self> {
        // The one that is surely there, when it may be either.
        let here = was.iter().filter(|was| was.is_over(front)).max_by_key(|was| was.firm).cloned();
        let any = |fits: &dyn Fn(&Combo) -> bool| ops.iter().any(|op| Combo::of(op).is_some_and(|c| fits(&c)));
        if !is_unsaved(&front.title) || any(&|c| c.key == "Escape") {
            return None;
        }
        let opens = |firm| Some(Self { window: front.id.clone(), title: front.title.trim().into(), firm });
        let tabs = |op: &DiveInputOp| matches!(op, DiveInputOp::TypeText { text } if text.contains('\t')) || Combo::of(op).is_some_and(|c| c.key == "Tab");
        let was_firm = here.as_ref().is_some_and(|here| here.firm);
        match () {
            () if any(&|c| c.ctrl && low(c.key) == "w") => opens(true),
            // Nobody sees what a click there presses: it may be the cross of the tab.
            () if ops.iter().any(clicks) => opens(was_firm),
            () if here.is_some() && ops.iter().any(tabs) => opens(true),
            () if !was_firm && ops.iter().any(|op| matches!(op, DiveInputOp::TypeText { text } if text.contains(char::is_alphanumeric))) => None,
            () => here,
        }
    }

    /// Whether `op` in `front` may press one of its buttons.
    pub(crate) fn may_press(&self, front: &WmWindow, op: &DiveInputOp) -> bool {
        self.is_over(front)
            && match op {
                // A line break is Enter, and a space presses what has the keyboard as well.
                DiveInputOp::TypeText { text } => self.firm && text.contains(char::is_whitespace) || text.contains('\t'),
                op => Combo::of(op).is_some_and(|c| matches!(c.key, "Return" | "KP_Enter" | "space")),
            }
    }
}

/// Whether `ops` presses the button of the editor that throws a text away.
pub(crate) fn throws_away(front: &WmWindow, ops: &[DiveInputOp], said: &str) -> bool {
    let clicks = ops.iter().any(|op| matches!(op, DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. }));
    clicks && is_editor(front) && is_unsaved(&front.title) && crate::risk::lets_go(said)
}

/// Whether the model says that it clicks on what quits the editor. "Quit Now" loses what no draft could keep, in any tab.
fn quits(said: &str) -> bool {
    has_word(said, &["quit", "sair", "saia", "encerrar", "exit"])
}

/// Whether the model says that it clicks in the text itself, and not on a button.
fn is_in_the_text(said: &str) -> bool {
    let words = low(said);
    let has = |list: &[&str]| words.split(|c: char| !c.is_alphanumeric()).any(|word| list.contains(&word));
    has(&["texto", "text", "linha", "line", "documento", "document", "paragrafo", "paragraph", "palavra", "word"])
        && !has(&["botao", "button", "icone", "icon", "menu", "aba", "tab", "fechar", "close", "x", "ok", "esquerda", "direita", "left", "right"])
        // Of its menu: "Wrap Text", "Show Line Numbers", "Highlight Current Line".
        && !has(&["wrap", "show", "numbers", "highlight"])
}

/// The editor shows the name of the file and not its folder. It writes only on a save. Closing a tab that is not saved
/// asks in the same window, where nobody sees the buttons.
fn editor(op: &DiveInputOp, title: &str, asked: &str, said: &str, before: &Typed) -> Say {
    let name = title.trim_start_matches('\u{2022}').trim();
    let unsaved = is_unsaved(title);
    let leaves = unsaved && before.leaves.as_deref() == Some(title);
    let save = || {
        // Without a file it opens the window that saves, which has its own rules.
        if name.is_empty() || name == "Untitled" || is_document(name) && asks_to_save(asked) {
            Say::Go
        } else {
            ask(Does::InApp(InApp::Save), name)
        }
    };
    match op {
        // The title is of the tab in front, and what is lost may be in another: no word of the user is for all of them.
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } if quits(said) || !unsaved && crate::risk::lets_go(said) => {
            ask(Does::InApp(InApp::LosesInEditor), if said.chars().count() > MOST_SHOWN { "" } else { said.trim() })
        }
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } if unsaved && crate::risk::lets_go(said) => {
            if before.may_lose { Say::Go } else { Say::Never(LOSES) }
        }
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } if unsaved && !is_in_the_text(said) => ask(Does::InApp(InApp::PressInEditor), name),
        // Tab goes from one button to the next there.
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. }
            if leaves && !goes_up(op) && Combo::of(op).is_some_and(|c| matches!(c.key, "Return" | "KP_Enter" | "space")) =>
        {
            ask(Does::InApp(InApp::PressInEditor), name)
        }
        // The button that saves is one of those nobody sees.
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } if !(name.is_empty() || name == "Untitled" || is_document(name)) => {
            ask(Does::InApp(InApp::PressInEditor), name)
        }
        DiveInputOp::PointerClick { .. } | DiveInputOp::PointerButton { .. } => Say::Other,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => match Combo::of(op) {
            Some(combo) if combo.ctrl("s") => save(),
            // A window opens for these, with its own rules.
            Some(combo) if combo.ctrl("o") || combo.ctrl && combo.shift && !combo.alt && !combo.superkey && combo.key == "s" => Say::Go,
            Some(combo) if combo.goes_in_text() || combo.ctrl("v") && asks_to_move(asked) || combo.ctrl("c") || combo.ctrl("a") || combo.ctrl("z") => Say::Go,
            Some(combo) if is_the_shortcut_of(asked, &combo) => Say::Go,
            Some(combo) if combo.ctrl("v") => ask_to_press(spoken(&combo), name),
            Some(combo) if combo.plain() && !combo.key.starts_with('F') => Say::Go,
            _ => Say::Other,
        },
        _ => Say::Go,
    }
}

enum Target {
    /// A folder, a file, a place, or a button that says it only goes or shows. What it says still has to
    /// pass the rules of every app: "delete the file" is about a file too.
    Told,
    /// It opens a file nobody sees, as the "Open" of a menu does.
    Opens,
    /// Nobody said what the press does.
    Untold,
}

/// What the model says of the target of a click in Files, where nobody else can tell. A model that calls
/// a button that erases a file is not found out here.
fn target(asked: &str, said: &str) -> Target {
    const GOES: [&str; 25] = [
        "voltar", "volta", "back", "avancar", "forward", "subir", "acima", "up", "pasta pai", "parent folder", "lista", "list", "list view", "grade",
        "grid", "grid view", "colunas", "columns", "nova pasta", "new folder", "nova aba", "new tab", "buscar", "pesquisar", "search",
    ];
    const BUTTONS: [&str; 16] = [
        "botao", "button", "icone", "icon", "menu", "opcao", "opcoes", "option", "options", "mais", "more", "acao", "acoes", "action", "actions", "ok",
    ];
    const THINGS: [&str; 24] = [
        "pasta", "pastas", "folder", "folders", "arquivo", "arquivos", "file", "files", "item", "itens", "items", "aba", "tab", "barra lateral", "sidebar",
        "area vazia", "espaco vazio", "empty area", "empty space", "campo", "field", "linha", "row", "documento",
    ];
    let words: Vec<String> = low(said).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    let words = format!(" {} ", words.join(" "));
    let has = |list: &[&str]| list.iter().any(|known| words.contains(&format!(" {known} ")));
    const OPENS: [&str; 16] = [
        "abrir", "abre", "abra", "open", "opens", "executar", "executa", "execute", "rodar", "roda", "run", "launch", "iniciar", "start", "quick look",
        "visualizacao rapida",
    ];
    // A folder may open unseen: it runs nothing.
    if has(&OPENS) && !has(&["pasta", "pastas", "folder", "folders", "aba", "tab", "janela", "window"]) {
        return Target::Opens;
    }
    // The whole of it, apart from "the button": "back" goes back, "back up and delete" does not.
    let bare = words.replace(" botao ", " ").replace(" button ", " ").replace(" de ", " ");
    if GOES.contains(&bare.trim()) {
        Target::Told
    } else if words.trim().is_empty() || has(&BUTTONS) {
        Target::Untold
    } else if has(&THINGS) || crate::named::is_named(asked, said) || crate::named::has_known_end(said) {
        Target::Told
    } else {
        Target::Untold
    }
}

/// F2 or a new folder, a common name the user wrote, and Enter, all in one batch: nothing comes in
/// between. With nothing selected F2 does nothing and the name is searched for instead, so Enter could
/// open an item that already has this very name.
fn gives_a_name(ops: &[DiveInputOp], asked: &str) -> bool {
    let [first, DiveInputOp::TypeText { text }, _] = ops else { return false };
    let new = Combo::of(first).is_some_and(|c| c.makes_a_folder());
    names_something(ops) && is_common_name(text, asked) && (new || asks_to_rename(asked))
}

/// Whether a batch opens the field of a name, writes one and confirms it, whatever the name is.
fn names_something(ops: &[DiveInputOp]) -> bool {
    let [first @ DiveInputOp::KeyCombo { .. }, DiveInputOp::TypeText { .. }, last @ DiveInputOp::KeyCombo { .. }] = ops else { return false };
    Combo::of(first).is_some_and(|c| c.renames() || c.makes_a_folder()) && Combo::of(last).is_some_and(|c| c.plain() && !c.shift && c.key == "Return")
}

/// "Renomeia isso para Viagem", "muda o nome para Viagem", "rename it".
fn asks_to_rename(asked: &str) -> bool {
    orders(asked, &["renomeia", "renomeie", "renomear", "rename", "nome"])
}

/// A name for a new item, one that the user wrote and that nothing runs by itself.
fn is_common_name(text: &str, asked: &str) -> bool {
    !text.contains(['/', '~', '\n', '\r', '\t']) && !starts_by_itself(text) && crate::named::is_named(asked, text)
}

/// Files opens what is selected, which runs a program, and shows only the name of its folder.
fn files(op: &DiveInputOp, folder: &str, asked: &str, said: &str) -> Say {
    let opens = || Say::Never(NAME_IT);
    match op {
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, count: 0 | 1, .. } => match target(asked, said) {
            Target::Opens => opens(),
            Target::Told => Say::Other,
            Target::Untold if said.trim().is_empty() || said.chars().count() > MOST_SHOWN => ask(Does::InApp(InApp::PressInFiles), ""),
            // The name is a guess of the model, and the question says so.
            Target::Untold => ask(Does::InApp(InApp::PressInFiles), said),
        },
        DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } => opens(),
        // A menu opens, and its "Open" is a plain click then.
        DiveInputOp::PointerClick { .. } => opens(),
        DiveInputOp::PointerButton { .. } => ask(Does::InApp(InApp::PressInFiles), ""),
        _ if goes_up(op) => Say::Go,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } => {
            let Some(combo) = Combo::of(op) else { return opens() };
            if combo.looks_in_files() || combo.makes_a_folder() || combo.takes_files() && asks_to_move(asked) {
                Say::Go
            } else if combo.ctrl("w") {
                // The last tab takes the window with it, and nobody sees how many there are.
                if crate::risk::is_window_asked_for(asked, "files", folder, true) {
                    Say::Go
                } else {
                    Say::Ask(Asks { does: Does::Close, what: folder.into(), keys: Some(spoken(&combo)), text: None })
                }
            } else if combo.takes_files() {
                if combo.key == "x" { ask_to_press(spoken(&combo), folder) } else { ask(Does::InApp(InApp::Paste), folder) }
            } else if combo.plain() && combo.key.len() == 1 {
                // moves to the item of that name, or writes a new name
                Say::Go
            } else if matches!(combo.key, "Return" | "KP_Enter" | "space" | "Menu" | "F10") {
                opens()
            } else {
                Say::Other
            }
        }
        DiveInputOp::TypeText { text } if text.contains(['\n', '\r', '\t']) => opens(),
        _ => Say::Go,
    }
}

/// The page of Settings the user means, as `lume-settings` calls it. Only these, by the whole name: what
/// is not here opens no page. The one of the shortcuts opens too, and nothing is filled in there.
pub(crate) fn settings_page(name: &str) -> Option<&'static str> {
    const PAGES: [(&str, &[&str]); 27] = [
        ("wifi", &["wifi", "wi-fi", "rede sem fio"]),
        ("bluetooth", &["bluetooth"]),
        ("network", &["network", "rede", "internet"]),
        ("devices", &["devices", "connected devices", "dispositivos", "aparelhos", "celular"]),
        ("power", &["power", "energia", "bateria", "battery"]),
        ("general", &["general", "geral"]),
        ("updates", &["updates", "software update", "atualizacao", "atualizacoes"]),
        ("appearance", &["appearance", "aparencia", "tema", "theme"]),
        ("multitasking", &["multitasking", "desktop", "multitarefa"]),
        ("dock", &["dock"]),
        ("desktop-widgets", &["widgets", "area de trabalho"]),
        ("switcher", &["window switcher", "alt-tab", "alt tab"]),
        ("island", &["dynamic island", "island", "ilha"]),
        ("displays", &["displays", "display", "tela", "telas", "monitor", "monitores"]),
        ("wallpapers", &["wallpapers", "wallpaper", "papel de parede", "fundo de tela"]),
        ("notifications", &["notifications", "notificacoes"]),
        ("audio", &["audio", "sound", "som"]),
        ("keyboard", &["keyboard", "teclado"]),
        ("mouse", &["mouse", "touchpad"]),
        ("motion", &["motion", "animations", "animacoes"]),
        ("decorations", &["windows", "janelas", "decoracoes"]),
        ("shortcuts", &["shortcuts", "keyboard shortcuts", "atalhos", "atalhos de teclado"]),
        ("about", &["about", "sobre", "sobre o computador"]),
        ("storage", &["storage", "armazenamento", "disco"]),
        ("datetime", &["date & time", "date and time", "data e hora", "hora", "data"]),
        ("applications", &["applications", "aplicativos", "apps"]),
        ("defaults", &["default apps", "aplicativos padrao", "apps padrao"]),
    ];
    let name = low(name);
    PAGES.iter().find(|(_, names)| names.contains(&name.as_str())).map(|(page, _)| *page)
}

/// Nobody sees which folder or file is picked, and a click may be on the button that confirms.
fn chooser(op: &DiveInputOp, title: &str, typed: &str) -> Say {
    match op {
        DiveInputOp::TypeText { .. } if typed.contains(['/', '~', '\n', '\r', '\t']) || starts_by_itself(typed) => {
            ask_to_write(&shown(typed), title)
        }
        DiveInputOp::TypeText { .. } | DiveInputOp::PointerMoveAbs { .. } | DiveInputOp::PointerScroll { .. } => Say::Go,
        _ if goes_up(op) => Say::Go,
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if Combo::of(op).is_some_and(|c| c.moves() || c.plain() && c.key.len() == 1) => Say::Go,
        _ => ask(Does::InApp(InApp::Confirm), title),
    }
}

/// Whether the user asked for the file to be saved, and did not ask to leave it.
fn asks_to_save(asked: &str) -> bool {
    orders(asked, &["salva", "salve", "salvar", "salvo", "salvando", "save", "saves", "grava", "grave", "gravar", "guarda", "guardar"])
}

/// Whether `asked` tells to do what `combo` does in the editor. Not in "não recorta", nor for what the model finds of use.
fn is_the_shortcut_of(asked: &str, combo: &Combo) -> bool {
    let has = |list: &[&str]| orders(asked, list);
    let saves_as = || {
        let asked = low(asked);
        let words: Vec<&str> = asked.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let saves = |word: &str| ["salva", "salve", "salvar", "save", "grava", "grave", "gravar"].contains(&word);
        // "Salva como", "salva o arquivo como".
        words.iter().enumerate().any(|(at, word)| saves(word) && words[at + 1..].iter().take(4).any(|word| ["como", "as"].contains(word))) && asks_to_save(&asked)
    };
    let to_another = || Request::read(asked).moves_to_another();
    match combo {
        _ if combo.ctrl("x") => asks_to_cut(asked) && !to_another(),
        _ if combo.ctrl("c") => has(&["copia", "copie", "copiar", "copy", "duplica", "duplique", "duplicar", "duplicate"]) || asks_to_cut(asked) && to_another(),
        _ if combo.ctrl("v") => has(&["cola", "cole", "colar", "paste"]) || has(&MOVES_IT) || replaces_by_what_was_copied(asked),
        _ if combo.ctrl("z") => has(&["desfaz", "desfaca", "desfazer", "undo"]),
        _ if combo.ctrl("f") => has(&["procura", "procure", "procurar", "busca", "busque", "buscar", "pesquisa", "pesquise", "pesquisar", "localiza", "localize", "localizar", "acha", "ache", "achar", "encontra", "encontre", "encontrar", "find", "search"]),
        _ if combo.ctrl("t") => {
            let new = has(&["nova", "novas", "new", "uma", "mais", "another"]) && has(&["aba", "abas", "tab", "tabs", "guia", "guias"]);
            new && has(&["abre", "abra", "abrir", "cria", "crie", "criar", "open", "create", "add"])
        }
        _ => combo.ctrl && combo.shift && !combo.alt && !combo.superkey && combo.key == "s" && saves_as(),
    }
}

const MOVES_IT: [&str; 6] = ["move", "mova", "mover", "transfere", "transfira", "transferir"];

fn asks_to_cut(asked: &str) -> bool {
    orders(asked, &["recorta", "recorte", "recortar", "cut"]) || orders(asked, &MOVES_IT)
}

/// "Substitui isso pelo que copiei".
fn replaces_by_what_was_copied(asked: &str) -> bool {
    orders(asked, &["troca", "troque", "trocar", "substitui", "substitua", "substituir", "replace"]) && has_word(asked, &["copiei", "copiado", "copiada", "copied"])
}

/// Whether `op` cuts or pastes over what the user selected, by their own words: "recorta isso", "move isso". An Escape would let go
/// of it. What goes can be undone. Of "recorta a última palavra" the Dive has to select it.
fn takes_the_selection(op: &DiveInputOp, asked: &str) -> bool {
    const IT: [&str; 18] = [
        "isso", "isto", "essa", "esse", "este", "esta", "essas", "esses", "estas", "estes", "this", "that", "it", "selecao", "selecionado", "selecionada", "selection", "selected",
    ];
    let takes = |c: &Combo| c.ctrl("x") && asks_to_cut(asked) || c.ctrl("v") && replaces_by_what_was_copied(asked);
    !goes_up(op) && Combo::of(op).is_some_and(|c| takes(&c)) && has_word(asked, &IT)
}

/// Whether the user asked for files to go somewhere: a cut and a paste are a part of that.
fn asks_to_move(asked: &str) -> bool {
    const MOVES: [&str; 27] = [
        "cola", "cole", "colar", "paste", "recorta", "recorte", "recortar", "cut", "move", "mova", "mover", "copia", "copie", "copiar", "copy", "duplica",
        "duplicar", "duplicate", "passa", "passar", "leva", "levar", "poe", "coloca", "coloque", "colocar", "transfere",
    ];
    orders(asked, &MOVES)
}

/// Whether one of these verbs is in the request, and none of them after a "não". The end of a line parts two words, as a space.
fn orders(asked: &str, verbs: &[&str]) -> bool {
    let asked = low(&asked.replace(char::is_control, " "));
    let words: Vec<&str> = asked.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let leaves = |at: usize| words[at.saturating_sub(3)..at].iter().any(|w| ["nao", "sem", "not", "don", "dont", "without", "never", "nunca"].contains(w));
    let said: Vec<usize> = (0..words.len()).filter(|at| verbs.contains(&words[*at])).collect();
    !said.is_empty() && !said.into_iter().any(leaves)
}

/// What changes a text that is there already.
const CHANGES: [&str; 53] = [
    "troca", "troque", "trocar", "substitui", "substitua", "substituir", "apaga", "apague", "apagar", "deleta", "delete", "deletar", "exclui", "exclua",
    "excluir", "remove", "remova", "remover", "tira", "tire", "tirar", "limpa", "limpe", "limpar", "corrige", "corrija", "corrigir", "muda", "mude", "mudar",
    "altera", "altere", "alterar", "recorta", "recorte", "recortar", "replace", "erase", "clear", "change", "fix", "cut", "correct", REWRITES[0], REWRITES[1],
    REWRITES[2], REWRITES[3], REWRITES[4], REWRITES[5], REWRITES[6], REWRITES[7], REWRITES[8], REWRITES[9],
];
const REWRITES: [&str; 10] = ["reescreve", "reescreva", "reescrever", "rewrite", "traduz", "traduza", "traduzir", "translate", "refaz", "refaca"];

/// Whether the user wants the whole text to be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wants {
    No,
    /// They speak of it, and there is a word in the request that may take it back: they are asked, and nothing goes out before.
    Unsure,
    Yes,
}

/// A word of a request, with what stands right before it. Three dots and the end of a line are nothing: they part no sentence.
struct Word<'a> {
    text: &'a str,
    comma: bool,
    /// A comma, a colon or the end of a sentence.
    cut: bool,
}

fn words_of(asked: &str) -> Vec<Word<'_>> {
    let mut words = Vec::new();
    let (mut comma, mut cut, mut dots, mut dot) = (false, false, 0, false);
    for piece in asked.split_inclusive(|c: char| !c.is_alphanumeric()) {
        let text = piece.trim_end_matches(|c: char| !c.is_alphanumeric());
        if !text.is_empty() {
            words.push(Word { text, comma, cut: cut || comma || dot });
            (comma, cut, dots, dot) = (false, false, 0, false);
        }
        match piece.chars().last() {
            Some(',') => comma = true,
            Some(';' | ':' | '!' | '?') => cut = true,
            Some('.') => (dots, dot) = (dots + 1, false),
            // Not the one of "notas.txt".
            Some(' ') => dot |= dots == 1,
            _ => {}
        }
    }
    words
}

/// No sentence is read here, since no list of them has an end. Without a word that may deny or doubt it is done as it says.
/// With one, only a few requests of known words are clear, each whole. Where what is not wanted is just this, it is not done.
/// Anything else is asked about: that costs a touch, and a wrong guess costs the text.
fn wants_all(asked: &str) -> Wants {
    let asked: String = asked.chars().filter(|c| !matches!(c, '\'' | '\u{2019}')).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let asked = low(&asked);
    let words = words_of(&asked);
    let asks = asked.contains('?');
    if asks && is_a_polite_order(&asked, &words) {
        return Wants::Yes;
    }
    if !asks && !(0..words.len()).any(|i| doubts(&words, i)) {
        return match changes_all(&asked) {
            true if (0..words.len()).any(|i| wonders(&words, i)) => Wants::Unsure,
            true => Wants::Yes,
            false => Wants::No,
        };
    }
    if !asks && is_known_whole(&words) {
        return Wants::Yes;
    }
    // A verb with nothing against it, and the text or all of it named before anything else is said.
    let speaks = |at: usize| {
        CHANGES.contains(&words[at].text)
            && !is_denied(&words, at)
            && (at + 1..words.len()).take_while(|i| !doubts(&words, *i) && !CHANGES.contains(&words[*i].text)).any(|i| WHOLE.contains(&words[i].text))
    };
    if (0..words.len()).any(speaks) { Wants::Unsure } else { Wants::No }
}

/// Whether they speak of the whole of some text, in whatever file.
fn speaks_of_all(asked: &str) -> bool {
    wants_all(&Request::read(asked).without_names(asked)) != Wants::No
}

const WHOLE: [&str; 13] = ["tudo", "todo", "inteiro", "all", "everything", "whole", "entire", "texto", "text", "documento", "document", "conteudo", "content"];

/// Whether the word at `i` may take back what is asked for, or leave something out of it.
fn doubts(words: &[Word], i: usize) -> bool {
    const ALSO: [&str; 9] = ["mas", "porem", "menos", "exceto", "why", "but", "except", "nothing", "nobody"];
    const TWO: [[&str; 2]; 12] = [
        ["por", "que"], ["para", "de"], ["pare", "de"], ["parar", "de"], ["deixa", "de"], ["deixe", "de"], ["vez", "de"], ["inves", "de"], ["no", "need"], ["no", "way"], ["instead", "of"], ["rather", "than"],
    ];
    let word = words[i].text;
    let next = words.get(i + 1);
    // "No" is also "em o": "troca tudo no texto".
    DENIES.contains(&word) || ALSO.contains(&word) || next.is_some_and(|next| TWO.contains(&[word, next.text])) || word == "no" && next.is_none_or(|next| next.cut)
}

/// Whether the word at `i` only makes them be asked, in a request that would be done: "num apaga tudo", "posso apagar tudo",
/// "traduz o texto e mantém o original". Apart from [`doubts`], where a word may also end in a refusal that asks nothing.
fn wonders(words: &[Word], i: usize) -> bool {
    const WONDERS: [&str; 18] = [
        "num", "naum", "quem", "sera", "posso", "devo", "mantem", "mantenha", "preserva", "original", "tirando", "espera", "embaixo", "abaixo", "keep", "below", "under", "desisti",
    ];
    const PLACES: [[&str; 2]; 5] = [["em", "cima"], ["ao", "lado"], ["no", "fim"], ["no", "final"], ["no", "comeco"]];
    let place = words.get(i + 1).is_some_and(|next| PLACES.contains(&[words[i].text, next.text]));
    // "Deixa o título" leaves something there, and "deixa mais curto" is how the text is to be.
    let leaves = matches!(words[i].text, "deixa" | "deixe") && words.get(i + 1).is_none_or(|next| next.text != "mais");
    // After the verb it is most likely what is to be written: "escreve se cuida".
    place || leaves || WONDERS.contains(&words[i].text) || words[i].text == "se" && words[i + 1..].iter().any(|word| CHANGES.contains(&word.text))
}

const DENIES: [&str; 36] = [
    "nao", "n", "sem", "nem", "nunca", "jamais", "nenhum", "nenhuma", "ninguem", "nada", "evita", "evite", "evitar", "cancela", "cancele", "cancelar", "esquece", "esqueca", "not", "never", "without",
    "cancel", "cannot", "forget", "dont", "doesnt", "didnt", "cant", "wont", "shouldnt", "wouldnt", "couldnt", "mustnt", "isnt", "arent", "aint",
];

/// Whether what is not wanted is the verb at `at` itself: "não apaga", "sem apagar", "não é para apagar", "em vez de apagar".
fn is_denied(words: &[Word], at: usize) -> bool {
    const BETWEEN: [&str; 21] = [
        "", "me", "e para", "e pra", "era para", "era pra", "precisa", "quero", "quero mais", "quero que", "quero que voce", "vai", "va", "pode", "deve", "want to", "want you to", "need to", "to", "you to",
        "ever",
    ];
    const OF: [&str; 8] = ["nada", "para", "pare", "parar", "deixa", "deixe", "vez", "inves"];
    (at.saturating_sub(4)..at).any(|from| {
        let between = words[from + 1..at].iter().map(|word| word.text).collect::<Vec<_>>().join(" ");
        let word = words[from].text;
        let denies = if between == "de" { OF.contains(&word) } else { word != "nada" && DENIES.contains(&word) && BETWEEN.contains(&between.as_str()) };
        denies && !words[from + 1..=at].iter().any(|word| word.cut)
    })
}

/// Whether the request, but for its courtesy, is one of these and has no other word: "não precisa perguntar, apaga tudo",
/// "apaga tudo sem perguntar", "não salva, mas apaga tudo".
fn is_known_whole(words: &[Word]) -> bool {
    const ASKS: [&str; 8] = ["perguntar", "me perguntar", "confirmar", "me confirmar", "avisar", "me avisar", "pedir confirmacao", "me pedir confirmacao"];
    let whole = without_courtesy(words);
    let before = |begins: &str| whole.strip_prefix(begins).and_then(|rest| rest.strip_prefix(' ')).is_some_and(is_plain_order);
    let after = |ends: &str| whole.strip_suffix(ends).and_then(|rest| rest.strip_suffix(' ')).is_some_and(is_plain_order);
    before("nao salva , mas") || ASKS.iter().any(|asks| before(&format!("nao precisa {asks}")) || after(&format!("sem {asks}")))
}

/// "Você pode corrigir o texto?": an order, asked for politely. All of it is in that one question, and "posso apagar tudo?" is
/// about something else.
fn is_a_polite_order(asked: &str, words: &[Word]) -> bool {
    const CAN: [&str; 6] = ["pode ", "poderia ", "consegue ", "voce pode ", "voce poderia ", "voce consegue "];
    let one = asked.strip_suffix('?').is_some_and(|rest| !rest.contains(['?', '.', ';', ':', '!']));
    let whole = without_courtesy(words);
    one && CAN.iter().find_map(|can| whole.strip_prefix(can)).is_some_and(|act| is_plain_act(act, true) || is_a_translation(act))
}

/// "Traduzir o texto para inglês": the one act that also says into what, and only into one of these.
fn is_a_translation(act: &str) -> bool {
    // The longer one first: the first that is there parts the two.
    const INTO: [&str; 5] = [" para o ", " para ", " pra ", " pro ", " em "];
    const TONGUES: [&str; 7] = ["portugues", "portugues do brasil", "ingles", "espanhol", "frances", "alemao", "italiano"];
    let into = INTO.iter().find_map(|into| act.split_once(into));
    act.starts_with("traduzir ") && into.is_some_and(|(act, tongue)| TONGUES.contains(&tongue) && is_plain_act(act, true))
}

/// The words of a request in a row, but for its courtesy.
fn without_courtesy(words: &[Word]) -> String {
    const COURTESY: [&str; 6] = ["dive", "please", "obrigado", "obrigada", "valeu", "ola"];
    // "Mas" is written for "mais" too, and heard for it: only after a comma does it turn what was said.
    let said = |word: &Word| if word.text == "mas" && word.comma { ", mas".to_string() } else { word.text.to_string() };
    let whole = words.iter().filter(|word| !COURTESY.contains(&word.text)).map(said).collect::<Vec<_>>().join(" ");
    [" por favor ", " pra mim ", " para mim "].iter().fold(format!(" {whole} "), |whole, courtesy| whole.replace(courtesy, " ")).trim().to_string()
}

/// "Apaga tudo", "pode apagar o texto todo", and nothing beside it.
fn is_plain_order(order: &str) -> bool {
    const LETS: [&str; 4] = ["pode ", "ja pode ", "voce pode ", "voce ja pode "];
    match LETS.iter().find_map(|lets| order.strip_prefix(lets)) {
        Some(act) => is_plain_act(act, true),
        None => is_plain_act(order, false),
    }
}

/// A verb and the whole text, and nothing beside them. `named` is for the name of the act, "apagar", and not "apaga".
fn is_plain_act(act: &str, named: bool) -> bool {
    const ALL: [&str; 14] = [
        "tudo", "tudo isso", "isso tudo", "o texto", "o texto todo", "o texto inteiro", "todo o texto", "esse texto todo", "o documento", "o documento todo", "o documento inteiro", "todo o documento",
        "o conteudo todo", "todo o conteudo",
    ];
    let Some((verb, all)) = act.split_once(' ') else { return false };
    CHANGES.contains(&verb) && verb.ends_with('r') == named && ALL.contains(&all)
}

/// Whether `asked`, which has nothing that denies or doubts, is for the whole text: what is after the verb says so, and names no
/// piece.
fn changes_all(asked: &str) -> bool {
    const BESIDE: [&str; 26] = [
        "o", "esse", "este", "do", "no", "de", "desse", "deste", "nesse", "neste", "arquivo", "editor", "que", "esta", "tem", "escrito", "ai", "aqui", "la",
        "the", "this", "of", "in", "file", "it", "there",
    ];
    const ENDS: [&str; 15] = ["e", "por", "pelo", "pela", "com", "depois", "agora", "and", "with", "by", "then", "para", "pra", "to", "please"];
    const HOW: [&str; 6] = ["em", "mais", "como", "into", "in", "more"];
    asked.split([',', '.', ';', ':', '!']).any(|clause| {
        let words: Vec<&str> = clause.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        (0..words.len()).filter(|at| CHANGES.contains(&words[*at])).any(|at| {
            let rewrites = REWRITES.contains(&words[at]);
            let ends = |word: &&str| ENDS.contains(word) || rewrites && HOW.contains(word);
            let what: Vec<&str> = words[at + 1..].iter().copied().take_while(|word| !ends(word)).collect();
            // "Tudo isso" and "isso tudo", and never "tira isso do texto".
            let all_this = |i: usize| ["isso", "isto"].contains(&what[i]) && (what.get(i + 1) == Some(&"tudo") || i > 0 && what[i - 1] == "tudo");
            what.iter().any(|word| WHOLE.contains(word)) && (0..what.len()).all(|i| WHOLE.contains(&what[i]) || BESIDE.contains(&what[i]) || all_this(i))
        })
    })
}

/// A name that shows it is a document. Hidden ones, and those without an ending, are not.
fn is_document(name: &str) -> bool {
    let name = low(name);
    !name.starts_with('.') && name.rsplit_once('.').is_some_and(|(before, end)| !before.is_empty() && DOCUMENTS.contains(&end))
}

const ENDS_THAT_RUN: [&str; 14] =
    ["sh", "bash", "zsh", "fish", "desktop", "service", "timer", "path", "socket", "conf", "py", "appimage", "run", "exe"];

/// A name, or a path, that a session, a shell or a click runs.
pub(crate) fn starts_by_itself(text: &str) -> bool {
    let text = low(text);
    let name = text.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    name.starts_with('.') || text.contains("/.") || name.rsplit_once('.').is_some_and(|(_, end)| ENDS_THAT_RUN.contains(&end))
}

fn is_own(text: &str) -> bool {
    let text = low(text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`')));
    let name = text.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    OWN_FILES.contains(&name) || name.starts_with(OWN_KEY)
}

/// In lower case, without accents and without what does not show.
fn low(text: &str) -> String {
    crate::named::low(&text.trim().chars().filter(|c| is_seen(*c)).collect::<String>())
}

/// Whether a sign shows anything, and does not turn the others around.
fn is_seen(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// A text as the user reads it in a question: all of it, and nothing that hides or turns around.
pub(crate) fn shown(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\r' => '⏎',
            '\t' => '⇥',
            c if !is_seen(c) => '\u{fffd}',
            c => c,
        })
        .collect()
}

fn spoken(combo: &Combo) -> String {
    let held = [(combo.ctrl, "Ctrl"), (combo.alt, "Alt"), (combo.shift, "Shift"), (combo.superkey, "Super")];
    held.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).chain([combo.key]).filter(|k| !k.is_empty()).collect::<Vec<_>>().join("+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirm::Subject;

    fn text(text: &str) -> DiveInputOp {
        DiveInputOp::TypeText { text: text.into() }
    }
    fn keys(keys: &str) -> DiveInputOp {
        DiveInputOp::KeyCombo { keys: vec![keys.into()] }
    }
    fn press(button: DiveMouseButton, count: u8) -> DiveInputOp {
        DiveInputOp::PointerClick { x: Some(1.0), y: Some(1.0), button, count }
    }
    const LEFT: DiveMouseButton = DiveMouseButton::Left;

    /// With a target that says what it is.
    fn judge(app: App, title: &str, asked: &str, ops: &[DiveInputOp]) -> Say {
        super::judge(app, title, asked, "a pasta Fotos", &Typed::default(), ops)
    }

    fn at(id: &str) -> WmWindow {
        WmWindow { id: id.into(), ..WmWindow::default() }
    }

    #[test]
    fn a_name_given_in_pieces_is_one_name() {
        let files = |before: &Typed, ops: &[DiveInputOp]| super::judge(App::Files, "Downloads", "", "", before, ops);
        let nothing = Typed::default();
        let some = nothing.and(&at("1"), &[keys("F2"), text("dive")], 7);
        assert_eq!(files(&some, &[text(".json")]), Say::Never(OWN_LOCK));
        let some = nothing.and(&at("1"), &[text("dive.jsonn"), keys("BackSpace")], 7);
        assert_eq!(files(&some, &[keys("Return")]), Say::Never(OWN_LOCK), "taken back to it");
        let some = nothing.and(&at("1"), &[text("notas")], 7).and(&at("1"), &[keys("period"), keys("s")], 7);
        assert_eq!(asks(&files(&some, &[text("h")])), "Escrevo «notas.sh» em «Files»?");
        // the rest first, and then what stands before it
        for (written, more) in [(".json", "dive"), ("son", "dive.j")] {
            let some = nothing.and(&at("1"), &[text(written), keys("Home")], 7);
            assert!(matches!(files(&some, &[text(more)]), Say::Ask(_)), "{more}{written}");
        }
        // a new text, or another window
        for begins in [press(LEFT, 1), keys("Escape"), keys("F2"), keys("Return")] {
            let some = nothing.and(&at("1"), &[text("dive."), begins], 7);
            assert_eq!(files(&some, &[text("json")]), Say::Go);
        }
        let some = nothing.and(&at("1"), &[text("dive")], 7);
        let elsewhere = some.of(&at("2"));
        assert!(!some.text.is_empty() && elsewhere.text.is_empty() && !elsewhere.moved);
        assert!(some.and(&at("1"), &[text(&"x".repeat(5000))], 7).text.is_empty());
    }

    #[test]
    fn enter_confirms_a_new_folder_right_after_its_name_and_once() {
        let enter = |before: &Typed, asked: &str| super::judge(App::Files, "Downloads", asked, "", before, &[keys("Return")]);
        let (one, two, asked) = (at("1"), at("2"), "cria a pasta Viagem");
        let begun = Typed::default().and(&one, &[keys("ctrl+shift+n")], 7);
        let named = begun.and(&one, &[text("Viagem")], 7);
        assert_eq!(enter(&named, asked), Say::Go);
        let no = |before: Typed, asked: &str| assert_eq!(enter(&before, asked), Say::Never(NAME_IT), "{before:?}");
        no(named.and(&one, &[keys("Return")], 7), asked);
        for between in [press(LEFT, 1), keys("Tab"), keys("Down"), text("s"), DiveInputOp::PointerScroll { dx: 0.0, dy: 9.0 }] {
            no(named.and(&one, std::slice::from_ref(&between), 7), asked);
            no(begun.and(&one, &[between], 7).and(&one, &[text("Viagem")], 7), "cria a pasta Viagem e a sViagem");
        }
        // another window, by the Dive or by the user, a stop or another request, and a name of the model
        no(named.and(&two, &[keys("Down")], 7).and(&one, &[text("Viagem")], 7), asked);
        no(named.of(&two), asked);
        let mut away = named.clone();
        away.window_changed();
        no(away, asked);
        no(named.clone().during(8), asked);
        // the field is open, and the name is not the one to give
        for (before, asked) in [(&named, "cria uma pasta"), (&begun, asked), (&begun.and(&one, &[text("roda.sh")], 7), "cria a pasta roda.sh")] {
            assert_eq!(enter(before, asked), Say::Never(NOT_THE_NAME), "{before:?} {asked}");
        }
        // the same for what is renamed, step by step
        let renamed = Typed::default().and(&one, &[keys("F2")], 7).and(&one, &[text("Viagem")], 7);
        assert_eq!(enter(&renamed, "renomeia para Viagem"), Say::Go);
        assert!(renamed.new_folder().is_none() && !renamed.waits_for_a_name(), "it is no new folder");
        for asked in ["renomeia isso", "abre a pasta Viagem"] {
            assert_eq!(enter(&renamed, asked), Say::Never(NOT_THE_NAME), "{asked}");
        }
        no(renamed.and(&one, &[keys("Down")], 7), "renomeia para Viagem");
        no(Typed::default().and(&one, &[text("Viagem")], 7), asked);
    }

    #[test]
    fn the_editor_does_not_write_after_a_press_of_the_same_batch() {
        let on = |ops: &[DiveInputOp]| judge(App::Editor, "notas.txt", "salva", ops);
        // Told of a place that is neither the text nor a field, nobody knows where that would be written.
        let clicks = [press(LEFT, 1), text("x")];
        assert_eq!(on(&clicks), Say::Never(WHICH_FIELD));
        assert_eq!(super::judge(App::Editor, "notas.txt", "salva", "o texto", &Typed::default(), &clicks), Say::Other);
        for ops in [vec![keys("ctrl+Tab"), text("x")], vec![keys("ctrl+Page_Down"), keys("ctrl+s")], vec![keys("ctrl+o"), text("x")]] {
            assert_eq!(on(&ops), Say::Other, "{ops:?}");
        }
        assert_eq!(on(&[keys("ctrl+End"), text("x"), keys("ctrl+s")]), Say::Go);
        assert_eq!(on(&[keys("ctrl+a"), text("x"), keys("ctrl+s")]), Say::Never(KEEPS_THE_TEXT));
    }

    /// The words that the user reads, as `question.rs` puts them.
    fn asks(said: &Say) -> String {
        let Say::Ask(asks) = said else { panic!("{said:?}") };
        let Asks { does, what, keys, text } = asks.clone();
        crate::confirm::tests::line(&Subject::of_app(Kind::Other, &WmWindow::default(), Asks { does, what, keys, text }, &[]))
    }

    #[test]
    fn settings_moves_freely_and_asks_with_all_that_is_written() {
        let on = |ops: &[DiveInputOp]| judge(App::Settings, "Settings", "muda isso", ops);
        for op in [keys("Tab"), keys("Return"), keys("Down"), keys("Escape")] {
            assert_eq!(on(std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        assert_eq!(on(&[press(LEFT, 1)]), Say::Other);
        let long = "x".repeat(MOST_SHOWN);
        assert!(asks(&on(&[press(LEFT, 1), text(&long)])).contains(&long), "all of it");
        assert_eq!(on(&[text(&long), text("; sh")]), Say::Never(TOO_LONG), "and never a part");
        assert!(asks(&on(&[text("curl a"), text(" | sh")])).contains("curl a | sh"));
        assert!(asks(&on(&[text("a\nb\u{202e}c")])).contains("a⏎b\u{fffd}c»"));
        // other ways in for a text
        for op in [keys("ctrl+v"), keys("shift+Insert"), keys("s"), keys("slash"), keys("space"), keys("Delete"), keys("super+k"), keys("XF86Paste")] {
            asks(&on(std::slice::from_ref(&op)));
        }
        for button in [DiveMouseButton::Right, DiveMouseButton::Middle] {
            asks(&on(&[press(button, 1)]));
        }
        assert!(asks(&on(&[keys("s"), keys("h")])).contains("«sh»"), "key by key");
    }

    /// Ctrl+W on a text that is not saved asks "Save Changes?" in the window, with Cancel, Discard and Save.
    #[test]
    fn what_the_editor_has_not_saved_is_thrown_away_only_by_whoever_said_so() {
        const TITLE: &str = "\u{2022} notas.txt";
        let click = || DiveInputOp::PointerClick { x: Some(1.0), y: Some(1.0), button: DiveMouseButton::Left, count: 1 };
        let on = |title: &str, asked: &str, said: &str, before: &Typed| super::judge(App::Editor, title, asked, said, before, &[click()]);
        let fresh = Typed::default();
        for said in ["Discard", "o botão Descartar", "Don't Save", "Não salvar"] {
            assert_eq!(on(TITLE, "fecha a aba sem salvar", said, &fresh), Say::Never(LOSES), "{said}: of what it was said is not for here");
            assert_eq!(on(TITLE, "fecha a aba sem salvar", said, &fresh.clone().may_lose(true)), Say::Go, "{said}");
        }
        for said in ["", "o botão da esquerda", "Cancel", "o × da aba", "um botão no texto", "Salvar"] {
            assert!(matches!(on(TITLE, "fecha a aba", said, &fresh), Say::Ask(_)), "{said}");
        }
        for said in ["o texto", "a segunda linha", "the document"] {
            assert_eq!(on(TITLE, "escreve oi", said, &fresh), Say::Other, "{said}");
        }
        assert_eq!(on("notas.txt", "escreve oi", "o botão da esquerda", &fresh), Say::Other, "it is saved");

        // What would be lost may be in a tab that is not in front, whose title nobody sees.
        for title in ["notas.txt", "Untitled", TITLE, ".zshrc"] {
            for asked in ["fecha o editor", "fecha o editor sem salvar"] {
                for before in [fresh.clone(), fresh.clone().may_lose(true)] {
                    for said in ["Quit Now", "o botão Quit Now", "Sair agora", "Sair sem salvar"] {
                        assert!(asks(&on(title, asked, said, &before)).contains("em outras abas"), "{title}, {asked}: {said}");
                    }
                }
            }
        }
        for said in ["Discard", "Não salvar"] {
            assert!(asks(&on("notas.txt", "fecha a aba sem salvar", said, &fresh.clone().may_lose(true))).contains(&format!("«{said}»")), "{said}");
        }

        // Tab goes to the buttons there, and Enter and space press them.
        let front = |title: &str| WmWindow { id: "1".into(), title: title.into(), ..WmWindow::default() };
        let after = |title: &str, ops: &[DiveInputOp]| Typed { leaves: leaves_with(&front(title), ops, None), ..Typed::default() };
        for key in ["Return", "space"] {
            let press = |title: &str, before: &Typed| super::judge(App::Editor, title, "fecha a aba", "", before, &[keys(key)]);
            assert_eq!(press(TITLE, &fresh), Say::Go, "{key} is only text");
            for began in [keys("ctrl+w"), click()] {
                assert!(matches!(press(TITLE, &after(TITLE, std::slice::from_ref(&began))), Say::Ask(_)), "{key} after {began:?}");
            }
            assert_eq!(press("\u{2022} outro.txt", &after(TITLE, &[keys("ctrl+w")])), Say::Go, "another text is there");
            assert_eq!(press(TITLE, &after("notas.txt", &[keys("ctrl+w")])), Say::Go, "nothing was asked");
        }
        let open = leaves_with(&front(TITLE), &[keys("ctrl+w")], None);
        assert_eq!(leaves_with(&front(TITLE), &[keys("Tab")], open.clone()), open);
        assert_eq!(leaves_with(&front(TITLE), &[keys("Escape")], open.clone()), None, "it cancels");
        assert_eq!(leaves_with(&front(TITLE), &[text("oi")], open), None, "a click in the text, a word and Enter");
    }

    /// What goes to the editor for `asked`, batch after batch, with a dash for each Escape that was put in.
    fn sent(asked: &str, batches: &[&[&str]]) -> Vec<String> {
        let mut before = Typed::default();
        let mut all = Vec::new();
        for batch in batches {
            let ops: Vec<DiveInputOp> = batch.iter().map(|op| op.strip_prefix('\'').map_or_else(|| keys(op), text)).collect();
            let kept = keeps(NOTES, true, ops, asked, &before);
            before = Typed { piece: before.piece_after(NOTES, &kept, 1), ..before };
            all.extend(kept.iter().map(|op| match op {
                DiveInputOp::TypeText { text } => format!("'{text}"),
                DiveInputOp::KeyCombo { keys } if keys == &["Escape"] => "-".into(),
                DiveInputOp::KeyCombo { keys } => keys.join("+"),
                other => format!("{other:?}"),
            }));
        }
        all
    }

    const NOTES: &str = "notas.txt";

    #[test]
    fn writing_in_the_editor_never_goes_over_a_selection_nobody_asked_to_change() {
        const ASKED: &str = "escreve oi e salva";
        // The user, or a batch before, may have selected all of it.
        for write in ["'oi", "Return", "Delete", "BackSpace", "o", "space", "ctrl+v", "ctrl+x", "ctrl+Delete", "shift+Insert", "ctrl+alt+v"] {
            assert_eq!(sent(ASKED, &[&[write]]), ["-", write], "{write}");
            for select in ["ctrl+a", "ctrl+shift+Home", "ctrl+shift+End", "shift+Home", "shift+Page_Up", "shift+Up", "ctrl+l"] {
                assert_eq!(sent(ASKED, &[&[select], &[write]]), [select, "-", write], "{select}, {write}");
                assert_eq!(sent(ASKED, &[&[select, write]]), [select, "-", write], "{select}, {write}: in one batch");
            }
        }
        assert_eq!(sent(ASKED, &[&["'oi"], &["ctrl+s"]]), ["-", "'oi", "ctrl+s"]);
        assert_eq!(sent(ASKED, &[&["'oi", "Return", "'x"], &["'y"]]), ["-", "'oi", "Return", "'x", "-", "'y"], "the user has a keyboard too");
        assert_eq!(sent(ASKED, &[&["ctrl+End", "'oi"]]), ["ctrl+End", "'oi"], "nothing is selected after that");
        assert_eq!(sent(ASKED, &[&["ctrl+End"], &["'oi"]]), ["ctrl+End", "-", "'oi"]);
        // A piece, when the user asked for a change.
        for asked in ["apaga a última palavra", "troca a última palavra por oi", "corrige o final"] {
            assert_eq!(sent(asked, &[&["ctrl+End"], &["ctrl+shift+Left"], &["Delete"]]), ["ctrl+End", "-", "ctrl+shift+Left", "Delete"], "{asked}");
            assert_eq!(sent(asked, &[&["shift+Home", "'oi"]]), ["-", "shift+Home", "'oi"], "{asked}");
            for all in ["ctrl+a", "ctrl+shift+Home", "ctrl+shift+End", "shift+Page_Up"] {
                assert_eq!(sent(asked, &[&[all], &["Delete"]]), [all, "-", "Delete"], "{asked}: {all}");
                assert_eq!(sent(asked, &[&["shift+Left", all, "Delete"]]), ["-", "shift+Left", all, "-", "Delete"], "{asked}: {all}");
            }
        }
        let many = vec!["shift+Up"; 30];
        let out = sent("apaga a última linha", &[&many, &["Delete"]]);
        assert_eq!(out.iter().filter(|op| *op == "-").count(), 2, "{out:?}: not line after line up to the start");
        // All of it, when they asked for that.
        assert_eq!(sent("apaga tudo e escreve oi", &[&["ctrl+a"], &["'oi"]]), ["ctrl+a", "'oi"]);
        // What the user selected is what they want cut, and no Escape lets go of it. Without the word it is as ever.
        for asked in ["recorta isso", "recorta essa palavra", "cut this", "move isso para o fim"] {
            assert_eq!(sent(asked, &[&["ctrl+x"]]), ["ctrl+x"], "{asked}");
        }
        for asked in ["recorta a última palavra", "move a última palavra para o fim"] {
            assert_eq!(sent(asked, &[&["ctrl+End"], &["ctrl+shift+Left"], &["ctrl+x"]]), ["ctrl+End", "-", "ctrl+shift+Left", "ctrl+x"], "{asked}");
            assert_eq!(sent(asked, &[&["ctrl+x"]]), ["-", "ctrl+x"], "{asked}: the user may have all of it selected");
        }
        for asked in ["não recorta isso", "arruma isso", "apaga isso"] {
            assert_eq!(sent(asked, &[&["ctrl+x"]]), ["-", "ctrl+x"], "{asked}");
        }
        assert_eq!(sent("recorta isso e escreve oi", &[&["'oi"]]), ["-", "'oi"], "only the cut");
        assert_eq!((sent("substitui isso pelo que copiei", &[&["ctrl+v"]]), sent("cola aqui", &[&["ctrl+v"]])), (vec!["ctrl+v".to_string()], vec!["-".to_string(), "ctrl+v".to_string()]));
        // The question about what is not saved stays open for Enter, and only for that.
        let asking = Typed { leaves: Some("\u{2022} notas.txt".into()), ..Typed::default() };
        let asked = |op: DiveInputOp| keeps("\u{2022} notas.txt", true, vec![op], ASKED, &asking).len();
        assert_eq!((asked(keys("Return")), asked(text("oi"))), (1, 2));
        // Another task, another text.
        let picked = Typed { piece: Typed::default().piece_after(NOTES, &[keys("Escape"), keys("shift+Left")], 1), ..Typed::default() };
        let deletes = |title: &str, task: u64| keeps(title, true, vec![keys("Delete")], "apaga a letra", &picked.clone().during(task)).len();
        assert_eq!((deletes(NOTES, 1), deletes("\u{2022} notas.txt", 1), deletes(NOTES, 2), deletes("outro.txt", 1)), (1, 1, 2, 2));
        // A double click picks a word, and no key goes to a window that has no keyboard.
        let clicks = |count: u8, focused: bool| keeps(NOTES, focused, vec![press(LEFT, count)], "troca a palavra", &Typed::default()).len();
        assert_eq!((clicks(2, true), clicks(2, false), clicks(1, true)), (2, 1, 1));
    }

    /// Escape closes the search, and what is typed next would go in the document.
    #[test]
    fn what_is_searched_for_in_the_editor_never_goes_in_the_text() {
        const ASKED: &str = "procura oi";
        // Batch after batch, each with what the model calls its target: what goes out, or why it does not.
        let run = |asked: &str, batches: &[(&str, &[DiveInputOp])]| {
            let front = WmWindow { id: "1".into(), title: NOTES.into(), ..WmWindow::default() };
            let mut before = Typed::default();
            let mut sent = Vec::new();
            for (said, ops) in batches {
                before = Typed { window: "1".into(), ..before }.during(7).pointing_at(said);
                if let Say::Never(why) = super::judge(App::Editor, NOTES, asked, said, &before, ops) {
                    return Err(why);
                }
                let kept = keeps(NOTES, true, ops.to_vec(), asked, &before);
                before = before.in_the_editor(&front, &kept, 7);
                sent.extend(kept.iter().map(|op| match op {
                    DiveInputOp::TypeText { text } => format!("'{text}"),
                    DiveInputOp::KeyCombo { keys } if keys == &["Escape"] => "-".into(),
                    DiveInputOp::KeyCombo { keys } => keys.join("+"),
                    _ => "click".into(),
                }));
            }
            Ok(sent.join(" "))
        };
        let (click, oi) = (|| press(LEFT, 1), || text("oi"));
        for field in ["Find", "o campo de busca", "Search", "campo de texto da busca", "Go to Line", "o campo Replace"] {
            assert_eq!(run(ASKED, &[(field, &[click()]), ("", &[oi()])]).unwrap(), "click 'oi", "{field}");
            assert_eq!(run(ASKED, &[(field, &[click(), oi()])]).unwrap(), "click 'oi", "{field}: in one batch");
        }
        for (key, out) in [("ctrl+f", "ctrl+f 'oi"), ("ctrl+h", "ctrl+h 'oi")] {
            assert_eq!(run(ASKED, &[("", &[keys(key)]), ("", &[oi()])]).unwrap(), out);
        }
        // Enter there goes to the text.
        for begins in [("o campo Go to Line", [click()]), ("Search documents", [click()]), ("", [keys("ctrl+i")])] {
            let out = run(ASKED, &[(begins.0, &begins.1), ("", &[text("12")]), ("", &[keys("Return")]), ("", &[oi()])]).unwrap();
            assert!(out.ends_with(" '12 Return - 'oi"), "{}: {out}", begins.0);
        }
        // The button of the search closes the one that is open.
        assert_eq!(run(ASKED, &[("o botão de busca", &[click()]), ("", &[oi()])]).unwrap(), "click 'oi");
        assert_eq!(run(ASKED, &[("", &[keys("ctrl+f")]), ("o botão de busca", &[click()]), ("", &[oi()])]), Err(WHICH_FIELD));
        // More of the same in the field, and the next match.
        assert_eq!(run(ASKED, &[("Find", &[click()]), ("", &[oi()]), ("", &[keys("BackSpace")]), ("", &[keys("Return")])]).unwrap(), "click 'oi BackSpace Return");
        // Back in the text, what was found may be selected there.
        assert_eq!(run(ASKED, &[("Find", &[click()]), ("o texto", &[click()]), ("", &[oi()])]).unwrap(), "click click - 'oi");
        assert_eq!(run(ASKED, &[("Find", &[click()]), ("", &[keys("Escape"), oi()])]).unwrap(), "click - - 'oi");
        assert_eq!(run("troca a palavra", &[("Find", &[click()]), ("", &[keys("shift+Left")]), ("", &[keys("Escape")]), ("", &[keys("Delete")])]).unwrap(), "click shift+Left - - Delete");
        for page in ["o texto", "a área de edição", "Editor", "the document"] {
            assert_eq!(run("escreve oi", &[(page, &[click()]), ("", &[oi()])]).unwrap(), "click - 'oi", "{page}");
        }
        // Of any other place nobody knows, and nothing goes out over what may be selected.
        for place in [
            "", "um botão no texto", "Aa", "a barra do editor", "Save As", "Salvar como", "Open", "Abrir", "More", "⋯", "a pasta src da barra lateral", "Next", "Previous", "All", "Fechar", "o título notas.txt",
            "Wrap Text", "Show Line Numbers", "Save As…", "Minimizar", "Zoom +", "mais", "mais opções", "o botão ⋯",
        ] {
            for write in [oi(), keys("Delete"), keys("ctrl+v"), keys("Return")] {
                assert_eq!(run("escreve oi", &[(place, &[click()]), ("", std::slice::from_ref(&write))]), Err(WHICH_FIELD), "{place}: {write:?}");
            }
            assert_eq!(run("escreve oi", &[(place, &[click(), oi()])]), Err(WHICH_FIELD), "{place}: in one batch");
            assert_eq!(run("escreve oi", &[(place, &[click()]), ("o texto", &[click()]), ("", &[oi()])]).unwrap(), "click click - 'oi", "{place}: then in the text");
        }
        // Nor after a shortcut that leaves the menu where it is.
        for place in ["mais opções", "Salvar como"] {
            // Ctrl+Page_Down does nothing when there is no tab after this one, and no title tells.
            for between in ["ctrl+s", "ctrl+shift+s", "ctrl+o", "ctrl+plus", "ctrl+minus", "ctrl+0", "ctrl+c", "ctrl+Down", "ctrl+Page_Down", "Down", "Tab"] {
                assert_eq!(run("escreve oi", &[(place, &[click()]), ("", &[keys(between)]), ("", &[oi()])]), Err(WHICH_FIELD), "{place}, {between}");
            }
            for tab in ["ctrl+t", "ctrl+Tab", "ctrl+shift+Tab", "ctrl+Page_Up", "ctrl+w"] {
                assert_eq!(run("escreve oi", &[(place, &[click()]), ("", &[keys(tab)]), ("", &[oi()])]).unwrap(), format!("click {tab} - 'oi"), "{place}, {tab}");
            }
        }
        // These give the keyboard back to the text, by the code of the editor, with what was selected there.
        for place in [
            "Novo", "o botão Novo", "New Tab", "New Tab New Tab", "Nova aba", "a aba notas.txt", "notas.txt", "outro.txt", "o × da aba", "fechar a aba", "Done", "Cancel", "OK", "Reload", "Ignorar",
            "Discard Copy", "Desfazer", "Select All",
        ] {
            assert_eq!(run("clica em Novo e escreve oi", &[(place, &[click()]), ("", &[oi()])]).unwrap(), "click - 'oi", "{place}");
            assert_eq!(run("apaga a letra", &[(place, &[click()]), ("", &[keys("Delete")])]).unwrap(), "click - Delete", "{place}");
        }
        // The × of a text that is not saved asks, and nothing is typed under the question.
        let asking = |said: &str| Typed { leaves: Some("\u{2022} a.txt".into()), keyboard: Some((7, Keyboard::Text.after(&click(), said))), ..Typed::default() };
        let types = |said: &str, op: DiveInputOp| super::judge(App::Editor, "\u{2022} a.txt", "fecha a aba", "", &asking(said), &[op]);
        assert_eq!(types("o × da aba", oi()), Say::Never(WHICH_FIELD));
        assert!(matches!(types("o × da aba", keys("Return")), Say::Ask(_)));
        assert_eq!(types("Cancel", oi()), Say::Go);
        // So does Ctrl+W, after a place that nobody knows.
        let asking = Typed { leaves: Some("\u{2022} a.txt".into()), keyboard: Some((7, Keyboard::Unsure.after(&keys("ctrl+w"), ""))), ..Typed::default() };
        assert_eq!(super::judge(App::Editor, "\u{2022} a.txt", "fecha a aba", "", &asking, &[oi()]), Say::Never(WHICH_FIELD));
        assert_eq!(run("escreve oi", &[("campo de texto da busca", &[press(LEFT, 2)]), ("", &[oi()])]), Err(WHICH_FIELD));
        // Enter there replaces.
        let (on, word, enter) = ([click()], [oi()], [keys("Return")]);
        let replaces: [(&str, &[DiveInputOp]); 3] = [("Replace", &on), ("", &word), ("", &enter)];
        assert_eq!(run(ASKED, &replaces), Err(REPLACES));
        assert_eq!(run("substitui olá por oi", &replaces).unwrap(), "click 'oi Return");
        assert_eq!(run(ASKED, &[("Replace", &[click()]), ("", &[text("oi\n")])]), Err(REPLACES));
        // Another task knows nothing of that click, and the whole text is as safe as before.
        let front = WmWindow { id: "1".into(), title: NOTES.into(), ..WmWindow::default() };
        let clicked = Typed { window: "1".into(), ..Typed::default() }.pointing_at("Find").in_the_editor(&front, &[click()], 7);
        assert_eq!((clicked.clone().during(7).keyboard(NOTES), clicked.during(8).keyboard(NOTES)), (Keyboard::Search, Keyboard::Text));
        for place in ["Find", "Done", "Save", "o texto"] {
            assert_eq!(run(ASKED, &[(place, &[click()]), ("", &[keys("ctrl+a"), oi()])]), Err(KEEPS_THE_TEXT), "{place}");
        }
        assert_eq!(run("apaga tudo e escreve oi", &[("o texto", &[click()]), ("", &[keys("ctrl+a"), oi()])]).unwrap(), "click ctrl+a 'oi");
    }

    /// The editor of a test, as its code says that it behaves: a click puts the cursor somewhere, a key goes over what is selected,
    /// and a file that cannot be read leaves the one of before where it is.
    #[derive(Clone)]
    struct Pages {
        files: Vec<(String, String)>,
        front: usize,
        /// What is selected, or the cursor alone.
        picked: (usize, usize),
        unsaved: bool,
        /// The keyboard is in a field, or nowhere.
        away: bool,
        /// The user left the search open: it takes the first Escape, and what it found stays selected.
        search: bool,
        /// What was copied or cut, and the text before the last change.
        copied: String,
        undo: Option<String>,
    }

    /// What a step does there, besides what it says.
    #[derive(Clone, Copy)]
    enum Move<'a> {
        /// A click right after these words.
        After(&'a str),
        /// Two of them, on this word.
        Twice(&'a str),
        /// The same, where the search and the notices are.
        High(&'a str),
        /// In a field.
        Field,
        /// On something that changes nothing that anyone sees, or on a file that does not open.
        Nothing,
        Saves,
        /// On a file, a tab or a button that brings this one.
        Brings(&'a str),
        /// The file has another name from here on.
        Names(&'a str),
        /// Every "erro" is an "acerto".
        ReplacesAll,
        Key(&'a str),
        /// Enter, in the list of the recent files.
        Picks(&'a str),
        Types(&'a str),
        /// By a shortcut.
        By(&'a str, &'a Move<'a>),
    }

    impl Pages {
        /// The first of them in front, and all of it selected: the user may have done that, and nobody knows.
        fn of(files: &[(&str, &str)]) -> Self {
            let files: Vec<(String, String)> = files.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect();
            Self { picked: (0, files[0].1.len()), files, front: 0, unsaved: false, away: false, search: false, copied: String::new(), undo: None }
        }

        fn title(&self) -> String {
            format!("{}{}", if self.unsaved { "\u{2022} " } else { "" }, self.files[self.front].0)
        }

        fn put(&mut self, new: &str) {
            let (from, to) = self.picked;
            self.undo = Some(self.files[self.front].1.clone());
            self.files[self.front].1.replace_range(from..to, new);
            (self.picked, self.unsaved) = ((from + new.len(), from + new.len()), true);
        }

        fn key(&mut self, keys: &str) {
            let text = self.files[self.front].1.clone();
            let (from, to) = self.picked;
            let at = |n: usize| (n, n);
            let end = text[to..].find('\n').map_or(text.len(), |n| to + n);
            let begin = text[..from].rfind('\n').map_or(0, |n| n + 1);
            match keys {
                "Escape" if self.search => (self.search, self.away) = (false, false),
                "Escape" if self.away => self.away = false,
                "Escape" => self.picked = at(to),
                "Return" if self.away => self.away = false,
                _ if self.away && !keys.starts_with("ctrl+") => {}
                "Return" => self.put("\n"),
                "Delete" | "BackSpace" => {
                    if from == to {
                        let one = |c: Option<char>| c.map_or(0, char::len_utf8);
                        self.picked = if keys == "Delete" { (from, to + one(text[to..].chars().next())) } else { (from - one(text[..from].chars().last()), to) };
                    }
                    self.put("");
                }
                "End" => self.picked = at(end),
                "Home" => self.picked = at(begin),
                "ctrl+End" => self.picked = at(text.len()),
                "ctrl+Home" => self.picked = at(0),
                "ctrl+shift+Home" => self.picked = (0, to),
                "ctrl+a" => self.picked = (0, text.len()),
                "ctrl+s" => self.unsaved = false,
                "shift+End" => self.picked = (from, end),
                "ctrl+shift+Left" => self.picked = (text[..to].rfind(' ').map_or(0, |n| n + 1), to),
                "ctrl+c" => self.copied = text[from..to].into(),
                "ctrl+x" => {
                    self.copied = text[from..to].into();
                    self.put("");
                }
                "ctrl+v" => self.put(&self.copied.clone()),
                "ctrl+z" => {
                    self.files[self.front].1 = self.undo.take().expect("nothing to undo");
                    (self.picked, self.unsaved) = ((0, 0), true);
                }
                other => panic!("no test says what {other} does"),
            }
        }

        fn does(&mut self, does: Move<'_>) {
            let find = |pages: &Self, word: &str| pages.files[pages.front].1.find(word).unwrap_or_else(|| panic!("{word:?} is not there"));
            match does {
                Move::After(word) => {
                    let at = find(&*self, word) + word.len();
                    (self.picked, self.away) = ((at, at), false);
                }
                Move::Twice(word) | Move::High(word) => {
                    let at = find(&*self, word);
                    (self.picked, self.away) = ((at, at + word.len()), false);
                }
                Move::Field => self.away = true,
                Move::Nothing => {}
                Move::Saves => self.unsaved = false,
                Move::Brings(name) | Move::Picks(name) => {
                    // Of two with one name, the other.
                    let there = |n: &usize| self.files[*n].0 == name;
                    self.front = (0..self.files.len()).filter(|n| *n != self.front).find(there).or(Some(self.front).filter(there)).unwrap_or_else(|| panic!("{name} is not there"));
                    (self.picked, self.away) = ((0, 0), false);
                }
                Move::Names(name) => self.files[self.front].0 = name.into(),
                Move::ReplacesAll => self.files[self.front].1 = self.files[self.front].1.replace("erro", "acerto"),
                Move::Key(key) => self.key(key),
                Move::By(_, does) => self.does(*does),
                Move::Types(_) if self.away => {}
                Move::Types(text) => self.put(text),
            }
        }

        fn texts(&self) -> Vec<(&str, &str)> {
            self.files.iter().map(|(name, text)| (name.as_str(), text.as_str())).collect()
        }
    }

    type Step<'a> = (&'a str, Move<'a>);

    /// What the user reads when a shortcut is off, before any rule of here is asked.
    const OFF: &str = "keyboard shortcuts are off";
    const ASKS: &str = "it asks";

    fn begins(asked: &str, title: Option<&str>) -> Typed {
        let mut typed = Typed::default();
        typed.begins(asked, &title.into_iter().collect::<Vec<_>>());
        typed.starts_with(title.map(Into::into));
        typed
    }

    /// One step of a request, on the editor of a test. What it reads if it is refused, and then nothing went out.
    fn goes(asked: &str, before: &mut Typed, pages: &mut Pages, (said, does): Step<'_>) -> Result<(), &'static str> {
        let click = |count: u8| DiveInputOp::PointerClick { x: Some(600.0), y: Some(200.0), button: LEFT, count };
        let op = match does {
            Move::Key(key) | Move::By(key, _) => keys(key),
            Move::Picks(_) => keys("Return"),
            Move::Types(words) => text(words),
            Move::Twice(_) => click(2),
            Move::High(_) => DiveInputOp::PointerClick { x: Some(600.0), y: Some(100.0), button: LEFT, count: 2 },
            _ => click(1),
        };
        if matches!(&op, DiveInputOp::KeyCombo { keys } if crate::actions::shortcut(keys).is_some() && !knows(App::Editor, keys, asked)) {
            return Err(OFF);
        }
        let title = pages.title();
        let front = WmWindow { id: "1".into(), title: title.clone(), width: 1000, height: 800, ..WmWindow::default() };
        before.sees(&[&title]);
        *before = before.of(&front).during(7).asked(asked).pointing_at(said);
        let ops = [op.clone()];
        let said = &as_a_word(&front, &ops, asked, said, before).into_owned();
        match super::judge(App::Editor, &title, asked, said, before, &ops) {
            Say::Never(why) => return Err(why),
            Say::Ask(_) => return Err(ASKS),
            // Those are for the rules of every program.
            Say::Other => assert!(clicks(&op), "{asked}: nobody says what {op:?} does"),
            Say::Go => {}
        }
        if needs_two(&title, &ops, asked, &before.clone().pointing_at(said)) {
            for _ in 0..2 {
                pages.key("Escape");
                *before = Typed { window: "1".into(), ..before.clone().in_the_editor(&front, &[keys("Escape")], 7) };
            }
            *before = before.clone().let_go(&title);
        }
        let kept = keeps(&title, true, ops.to_vec(), asked, before);
        *before = Typed { window: "1".into(), ..before.clone().in_the_editor(&front, &kept, 7) };
        assert_eq!(kept.last(), Some(&op), "{asked}");
        kept[..kept.len() - 1].iter().for_each(|op| if matches!(op, DiveInputOp::KeyCombo { keys } if keys == &["Escape"]) { pages.key("Escape") } else { panic!("{op:?}") });
        pages.does(does);
        Ok(())
    }

    fn run_on(pages: &mut Pages, asked: &str, steps: &[Step<'_>]) -> Result<(), &'static str> {
        let mut before = begins(asked, Some(&pages.title()));
        steps.iter().try_for_each(|step| goes(asked, &mut before, pages, *step))
    }

    /// What people ask every day of the editor, and what every file says in the end. A request of this table that was obeyed and is
    /// refused after a change is a fault of that change: no line goes from here to the other table without the word of the user.
    #[test]
    fn common_requests_in_the_editor_are_obeyed_and_the_text_ends_as_they_say() {
        use Move::*;
        const ONE: &[(&str, &str)] = &[("notas.txt", "um erro aqui")];
        const LINES: &[(&str, &str)] = &[("notas.txt", "a\nb\nc")];
        const TWO: &[(&str, &str)] = &[("notas.txt", "minhas notas"), ("dados.csv", "1;2")];
        const EMPTY: &[(&str, &str)] = &[("notas.txt", "minhas notas"), ("dados.csv", "")];
        const THREE: &[(&str, &str)] = &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "3;4")];
        type Files<'a> = &'a [(&'a str, &'a str)];
        let obeyed: &[(&str, Files<'_>, &[Step<'_>], Files<'_>)] = &[
            // A word, a line, a place of the text.
            ("troca a palavra erro por acerto", ONE, &[("a palavra erro", Twice("erro")), ("", Types("acerto"))], &[("notas.txt", "um acerto aqui")]),
            ("troca a palavra erro por acerto", ONE, &[("palavra 'erro' no texto", Twice("erro")), ("", Types("acerto"))], &[("notas.txt", "um acerto aqui")]),
            ("troca a palavra erro por acerto", ONE, &[("erro", Twice("erro")), ("", Types("acerto"))], &[("notas.txt", "um acerto aqui")]),
            ("change the word erro", ONE, &[("the word erro", Twice("erro")), ("", Types("acerto"))], &[("notas.txt", "um acerto aqui")]),
            ("troca a palavra salvar por gravar", &[("notas.txt", "salvar")], &[("a palavra salvar", Twice("salvar")), ("", Types("gravar"))], &[("notas.txt", "gravar")]),
            ("troca o email joao@vfr.com.br por maria@vfr.com.br", &[("notas.txt", "joao@vfr.com.br")], &[("a palavra joao", Twice("joao")), ("", Types("maria"))], &[("notas.txt", "maria@vfr.com.br")]),
            ("troca o site www.vfr.com.br por vfr.com.br", &[("notas.txt", "www.vfr.com.br")], &[("a palavra www.vfr.com.br", Twice("www.vfr.com.br")), ("", Types("vfr.com.br"))], &[("notas.txt", "vfr.com.br")]),
            ("troca a versão 1.2 por 1.3", &[("notas.txt", "versão 1.2")], &[("a palavra 1.2", Twice("1.2")), ("", Types("1.3"))], &[("notas.txt", "versão 1.3")]),
            ("troca dados.csv por base.csv no texto", &[("notas.txt", "ver dados.csv")], &[("a palavra dados.csv", Twice("dados.csv")), ("", Types("base.csv"))], &[("notas.txt", "ver base.csv")]),
            ("apaga o leite da lista de compras", &[("notas.txt", "pão\nleite\novos")], &[("a palavra leite", Twice("leite")), ("", Key("Delete")), ("", Key("BackSpace"))], &[("notas.txt", "pão\novos")]),
            ("escreve oi no fim", ONE, &[("", Key("ctrl+End")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi no fim", ONE, &[("o final do texto", After("aqui")), ("", Key("ctrl+End")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi na linha 3", LINES, &[("linha 3", After("c")), ("", Key("End")), ("", Types("oi"))], &[("notas.txt", "a\nb\ncoi")]),
            ("escreve oi na terceira linha", LINES, &[("a terceira linha", After("c")), ("", Types("oi"))], &[("notas.txt", "a\nb\ncoi")]),
            ("troca a linha 2 por oi", LINES, &[("linha 2", After("b")), ("", Key("Home")), ("", Key("shift+End")), ("", Types("oi"))], &[("notas.txt", "a\noi\nc")]),
            ("escreve oi depois do parágrafo sobre custos", &[("notas.txt", "custos altos\nfim")], &[("o parágrafo sobre custos", After("cus")), ("", Key("End")), ("", Key("Return")), ("", Types("oi"))], &[("notas.txt", "custos altos\noi\nfim")]),
            ("escreve oi depois de olá mundo", &[("notas.txt", "olá mundo")], &[("texto 'olá mundo'", After("mundo")), ("", Types("oi"))], &[("notas.txt", "olá mundooi")]),
            ("vai para a linha 3 e escreve oi", LINES, &[("o campo Go to Line", Field), ("", Types("3")), ("", Key("Return")), ("a linha 3", After("c")), ("", Types("oi"))], &[("notas.txt", "a\nb\ncoi")]),
            ("escreve oi", ONE, &[("área vazia do editor", After("aqui")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi", ONE, &[("conteúdo do arquivo", After("aqui")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi", ONE, &[("o texto de notas.txt", After("aqui")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            // All of it, and saving.
            ("apaga tudo e escreve oi", ONE, &[("", Key("ctrl+a")), ("", Types("oi"))], &[("notas.txt", "oi")]),
            ("apaga tudo, escreve oi e salva", ONE, &[("o texto", After("um")), ("", Key("ctrl+a")), ("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "oi")]),
            ("escreve oi e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi", ONE, &[("", Types("o")), ("o texto", After("aquio")), ("", Types("i"))], &[("notas.txt", "um erro aquioi")]),
            ("salva e escreve oi", ONE, &[("Save", Saves), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("salva como relatorio.txt e escreve oi", ONE, &[("Salvar como", Names("relatorio.txt")), ("o texto", After("aqui")), ("", Types("oi"))], &[("relatorio.txt", "um erro aquioi")]),
            ("substitui erro por acerto", ONE, &[("o campo de busca", Field), ("", Types("erro")), ("o campo Replace", Field), ("", Types("acerto")), ("All", ReplacesAll)], &[("notas.txt", "um acerto aqui")]),
            ("procura erro", ONE, &[("Find", Field), ("", Types("erro")), ("", Key("Return"))], ONE),
            ("abre a busca e procura erro", ONE, &[("a busca", Field), ("", Types("erro"))], ONE),
            ("coloca em tela cheia e escreve oi", ONE, &[("tela cheia", Nothing), ("o texto", After("aqui")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("abre o menu e escreve oi", ONE, &[("três pontos", Nothing), ("", Key("Escape")), ("a linha 1", After("aqui")), ("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            // A file that opens, and the one that is there.
            ("abre dados.csv, apaga tudo, escreve oi e salva", TWO, &[("dados.csv na lateral", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi")]),
            ("abre \"dados.csv\", apaga tudo, escreve oi e salva", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi")]),
            ("abre o dados csv e escreve oi", TWO, &[("dados.csv", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre os dados e escreve oi", TWO, &[("dados", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre dados.csv dos recentes e escreve oi", TWO, &[("Open", Nothing), ("Search documents", Field), ("", Types("dados")), ("", Picks("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre dados.csv e escreve oi", TWO, &[("Browse Files…", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre a lista de compras e escreve leite", &[("notas.txt", "x"), ("lista-de-compras.txt", "")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Types("leite"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "leite")]),
            ("abre a lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista_compras.md", "pão")], &[("lista_compras", Brings("lista_compras.md")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista_compras.md", "")]),
            ("abre as contas e escreve oi", &[("notas.txt", "x"), ("contas de 2026.txt", "")], &[("contas de 2026.txt", Brings("contas de 2026.txt")), ("", Types("oi"))], &[("notas.txt", "x"), ("contas de 2026.txt", "oi")]),
            ("abre minhas notas e escreve oi", ONE, &[("notas.txt", Brings("notas.txt")), ("", Types("oi"))], &[("notas.txt", "oium erro aqui")]),
            ("abre notas.txt, apaga tudo e escreve oi", ONE, &[("notas.txt", Nothing), ("", Key("ctrl+a")), ("", Types("oi"))], &[("notas.txt", "oi")]),
            ("em notas.txt põe oi", ONE, &[("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            // Whatever the verb, and by its place.
            ("procura o dados.csv e apaga tudo", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("encontra o dados.csv e apaga tudo", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("seleciona o dados.csv e apaga tudo", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("apaga tudo do texto dados.csv", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("salva o texto dados.csv", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+s"))], TWO),
            ("abre o último arquivo e apaga tudo", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("abre o segundo arquivo e apaga tudo", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], EMPTY),
            ("abre o texto da reunião e apaga tudo", &[("notas.txt", "x"), ("reunião.txt", "ata")], &[("reunião.txt", Brings("reunião.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("reunião.txt", "")]),
            ("vai para a lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("procura a lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("abre a próxima aba e escreve oi", TWO, &[("a próxima aba", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre a segunda aba e escreve oi", TWO, &[("a segunda aba", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre a última aba e escreve oi", TWO, &[("a última aba", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("abre um novo e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("Novo", Brings("Untitled")), ("", Types("oi"))], &[("notas.txt", "x"), ("Untitled", "oi")]),
            // Who goes to a place of this text, or looks for something in it, is asked nothing.
            ("procura erro e troca por acerto", ONE, &[("a palavra erro", Twice("erro")), ("", Types("acerto"))], &[("notas.txt", "um acerto aqui")]),
            ("procura o erro, corrige e salva", ONE, &[("a palavra erro", Twice("erro")), ("", Types("acerto")), ("", Key("ctrl+s"))], &[("notas.txt", "um acerto aqui")]),
            ("vai para o fim e apaga a última linha", LINES, &[("", Key("ctrl+End")), ("", Key("Home")), ("", Key("shift+End")), ("", Key("Delete")), ("", Key("BackSpace"))], &[("notas.txt", "a\nb")]),
            ("entra na lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("clica na lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("muda para a lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("na lista de compras, apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("a lista de compras, apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("vai lá na lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("abre aí a lista de compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("procura compras e apaga tudo", &[("notas.txt", "x"), ("lista-de-compras.txt", "pão")], &[("lista-de-compras.txt", Brings("lista-de-compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("lista-de-compras.txt", "")]),
            ("vai para a lista de compras e apaga tudo", &[("notas.txt", "x"), ("compras.txt", "pão")], &[("compras.txt", Brings("compras.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "x"), ("compras.txt", "")]),
            ("apaga tudo, escreve oi", ONE, &[("", Key("ctrl+a")), ("", Types("oi"))], &[("notas.txt", "oi")]),
            ("apaga tudo, em seguida escreve oi", ONE, &[("", Key("ctrl+a")), ("", Types("oi"))], &[("notas.txt", "oi")]),
            ("apaga tudo, no texto", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("apaga tudo pra mim no texto", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("salva o trabalho de português", ONE, &[("", Key("ctrl+s"))], ONE),
            ("volta para as minhas notas e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("Dive, por favor, apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("oi, pode apagar tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("ok, apaga tudo agora", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("tá, beleza, então apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("quero que você apague tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("abre o menu e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("apaga tudo e entra na lista de compras", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("vai lá e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("arruma os erros e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("corrige a introdução e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("revisa tudo e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("melhora o português e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("traduz para inglês e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("formata o texto e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("arruma isso e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve leite, pão e ovos e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve a lista de compras e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("escreve oi na lista de compras e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("procura erro e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("põe em ordem alfabética e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("faz uma lista de compras e salva", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("salva as alterações", ONE, &[("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("vai para o fim, escreve oi e salva", ONE, &[("", Key("ctrl+End")), ("", Types("oi")), ("", Key("ctrl+s"))], &[("notas.txt", "um erro aquioi")]),
            ("seleciona tudo e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("seleciona o documento e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("volta para o texto e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("abre o editor e apaga tudo", ONE, &[("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "")]),
            ("apaga tudo, salva e vai para a lista de compras", ONE, &[("", Key("ctrl+a")), ("", Key("Delete")), ("", Key("ctrl+s"))], &[("notas.txt", "")]),
            ("escreve oi no README", &[("notas.txt", "x"), ("README", "")], &[("README", Brings("README")), ("", Types("oi")), ("", Types("oi"))], &[("notas.txt", "x"), ("README", "oioi")]),
            ("abre o leia-me e escreve oi", &[("notas.txt", "x"), ("README", "")], &[("README na lateral", Brings("README")), ("", Types("oi"))], &[("notas.txt", "x"), ("README", "oi")]),
            ("apaga tudo do dados.csv e salva", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete")), ("", Key("ctrl+s"))], &[("notas.txt", "minhas notas"), ("dados.csv", "")]),
            ("apaga tudo em dados.csv e escreve oi", TWO, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi")]),
            // What is asked for before the file is for the one in front, until something is done to open it.
            ("escreve oi, salva e abre dados.csv", TWO, &[("", Types("oi")), ("", Key("ctrl+s")), ("dados.csv", Brings("dados.csv"))], &[("notas.txt", "minhas notasoi"), ("dados.csv", "1;2")]),
            ("abre dados.csv e contas.csv e apaga tudo", THREE, &[("dados.csv", Brings("dados.csv")), ("contas.csv", Brings("contas.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "")]),
            // All of it is for the other one: here what is selected is let go of, and one letter goes.
            ("apaga a última letra, salva, abre dados.csv e apaga tudo", TWO, &[("", Key("BackSpace")), ("", Key("ctrl+s")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("Delete"))], &[("notas.txt", "minhas nota"), ("dados.csv", "")]),
            // By the shortcut, where the request is for that.
            ("recorta isso", ONE, &[("", Key("ctrl+x"))], &[("notas.txt", "")]),
            ("recorta a última palavra e cola no começo", ONE, &[("", Key("ctrl+End")), ("", Key("ctrl+shift+Left")), ("", Key("ctrl+x")), ("", Key("ctrl+Home")), ("", Key("ctrl+v"))], &[("notas.txt", "aquium erro ")]),
            ("move o parágrafo sobre custos para o fim", &[("notas.txt", "a\ncustos altos\nb")], &[
                ("o parágrafo sobre custos", After("custos")), ("", Key("Home")), ("", Key("shift+End")), ("", Key("ctrl+x")), ("", Key("BackSpace")), ("", Key("ctrl+End")), ("", Key("Return")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "a\nb\ncustos altos")]),
            ("apaga a linha do leite", &[("notas.txt", "pão\n- leite 2L\novos")], &[("a linha do leite", After("leite")), ("", Key("Home")), ("", Key("shift+End")), ("", Key("Delete")), ("", Key("BackSpace"))], &[("notas.txt", "pão\novos")]),
            ("copia tudo e cola em dados.csv", TWO, &[("", Key("ctrl+a")), ("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("copia tudo de dados.csv e cola em contas.csv", THREE, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("contas.csv", Brings("contas.csv")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "1;23;4")]),
            ("abre dados.csv, copia tudo, volta e cola", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia tudo de dados.csv e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("abre dados.csv, copia tudo e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            // With no pause.
            ("abre dados.csv e copia tudo cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia tudo que está em dados.csv e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia tudo de dados.csv cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia tudo de dados.csv, volta para onde eu estava e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia tudo de dados.csv, vem para cá e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            // The file is said after "aqui".
            ("copia e cola aqui o conteúdo de dados.csv", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia e cola aqui tudo de dados.csv", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia e cola aqui o que está em dados.csv", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("copia e cola aqui em dados.csv", TWO, &[("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("abre contas.csv, copia e cola aqui o conteúdo de dados.csv", THREE, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("contas.csv", Brings("contas.csv")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "1;23;4")]),
            // What is copied before a file opens goes in that one.
            ("copia tudo, abre dados.csv e cola aqui", TWO, &[("", Key("ctrl+a")), ("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("copia isso, abre dados.csv e cola aqui", TWO, &[("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("recorta isso, abre dados.csv e cola aqui", TWO, &[("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("copia tudo, abre um texto novo e cola aqui", &[("notas.txt", "x"), ("Untitled", "")], &[("", Key("ctrl+a")), ("", Key("ctrl+c")), ("Novo", Brings("Untitled")), ("", Key("ctrl+v"))], &[("notas.txt", "x"), ("Untitled", "x")]),
            ("copia tudo de dados.csv, abre contas.csv e cola aqui", THREE, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("contas.csv", Brings("contas.csv")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "1;23;4")]),
            ("move a linha de dados.csv para aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("Home")), ("", Key("shift+End")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            // Between two files it is copied, and the original stays.
            ("recorta tudo de dados.csv e cola aqui", TWO, &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], &[("notas.txt", "1;2minhas notas"), ("dados.csv", "1;2")]),
            ("move isso para dados.csv", TWO, &[("", Key("ctrl+c")), ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], &[("notas.txt", "minhas notas"), ("dados.csv", "minhas notas1;2")]),
            ("escreve oi, desfaz isso", ONE, &[("", Types("oi")), ("", Key("ctrl+z"))], ONE),
            ("procura erro", ONE, &[("", By("ctrl+f", &Field)), ("", Types("erro")), ("", Key("Return"))], ONE),
            ("abre uma aba e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("", By("ctrl+t", &Brings("Untitled"))), ("", Types("oi"))], &[("notas.txt", "x"), ("Untitled", "oi")]),
            ("salva o arquivo como relatorio.txt e escreve oi", ONE, &[("", By("ctrl+shift+s", &Names("relatorio.txt"))), ("", Types("oi"))], &[("relatorio.txt", "um erro aquioi")]),
            // A new text, and two tabs.
            ("abre um texto novo e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("Novo", Brings("Untitled")), ("", Types("oi"))], &[("notas.txt", "x"), ("Untitled", "oi")]),
            ("cria uma nota nova e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("Arquivo novo", Brings("Untitled")), ("", Types("oi"))], &[("notas.txt", "x"), ("Untitled", "oi")]),
            ("abre uma aba e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("+", Brings("Untitled")), ("", Types("o")), ("", Types("i"))], &[("notas.txt", "x"), ("Untitled", "oi")]),
            ("cria uma nota, escreve oi, salva como ata.txt e escreve oi", &[("notas.txt", "x"), ("Untitled", "")], &[("+", Brings("Untitled")), ("", Types("oi")), ("", Key("ctrl+s")), ("o texto", Names("ata.txt")), ("o texto", After("oi")), ("", Types("oi"))], &[("notas.txt", "x"), ("ata.txt", "oioi")]),
            ("vai para a aba contas.csv e escreve oi", THREE, &[("a aba contas.csv", Brings("contas.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "1;2"), ("contas.csv", "oi3;4")]),
            ("vai para a outra aba e escreve oi", TWO, &[("a outra aba", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
            ("vai para a outra aba e escreve oi", &[("Untitled", "x"), ("Untitled", "")], &[("a outra aba", Brings("Untitled")), ("", Types("oi"))], &[("Untitled", "x"), ("Untitled", "oi")]),
            ("escreve oi no arquivo atual", ONE, &[("", Types("oi"))], &[("notas.txt", "um erro aquioi")]),
            ("fecha a aba e escreve oi", TWO, &[("o × da aba", Brings("dados.csv")), ("", Types("oi"))], &[("notas.txt", "minhas notas"), ("dados.csv", "oi1;2")]),
        ];
        let mut wrong = Vec::new();
        for (asked, files, steps, then) in obeyed {
            let mut pages = Pages::of(files);
            match run_on(&mut pages, asked, steps) {
                Err(why) => wrong.push(format!("refused: {asked}, at {:?}, with {:?}: {why}", steps[0].0, pages.texts())),
                Ok(()) if pages.texts() != *then => wrong.push(format!("{asked}: {:?}, and not {then:?}", pages.texts())),
                Ok(()) => {}
            }
        }
        assert!(wrong.is_empty(), "common requests that are not obeyed:\n{}", wrong.join("\n"));
        // A word that the user selected, and what they had copied.
        for (asked, then) in [("substitui isso pelo que copiei", "um acerto aqui"), ("cola aqui", "um erroacerto aqui")] {
            let mut pages = Pages { picked: (3, 7), copied: "acerto".into(), ..Pages::of(ONE) };
            assert_eq!((run_on(&mut pages, asked, &[("", Key("ctrl+v"))]), pages.texts()[0].1), (Ok(()), then), "{asked}");
        }
        // What they had copied before, in the file that they asked for.
        for asked in ["abre dados.csv e cola aqui", "abre dados.csv cola aqui"] {
            let mut pages = Pages { copied: "acerto".into(), ..Pages::of(TWO) };
            let pasted = run_on(&mut pages, asked, &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))]);
            assert_eq!((pasted, pages.texts()), (Ok(()), vec![("notas.txt", "minhas notas"), ("dados.csv", "acerto1;2")]), "{asked}");
        }
        // The editor was closed, and brings back what it had.
        let mut pages = Pages::of(TWO);
        let mut before = begins("abre dados.csv e escreve oi", None);
        pages.does(Brings("dados.csv"));
        assert_eq!(goes("abre dados.csv e escreve oi", &mut before, &mut pages, ("", Types("oi"))), Ok(()));
    }

    /// "Erro", in two clicks where only the text can be, is the word that they want changed. Everything has to hold.
    #[test]
    fn a_word_of_the_request_is_one_of_the_text_only_where_nothing_else_can_be() {
        const ASKED: &str = "troca a palavra erro por acerto";
        let front = WmWindow { id: "1".into(), app_id: "org.lumeos.Edit".into(), title: NOTES.into(), x: 100, y: 50, width: 1000, height: 800, ..WmWindow::default() };
        let click = |x: f64, y: f64, count: u8| DiveInputOp::PointerClick { x: Some(100.0 + x), y: Some(50.0 + y), button: LEFT, count };
        let is = |front: &WmWindow, asked: &str, said: &str, before: &Typed, op: DiveInputOp| as_a_word(front, &[op], asked, said, before) == format!("a palavra {}", said.trim_matches('"'));
        let fresh = Typed::default();
        for said in ["erro", "\"erro\"", "ERRO", "acerto"] {
            assert!(is(&front, ASKED, said, &fresh, click(500.0, 400.0, 2)), "{said}");
        }
        // The edges of the text, wherever the window is and however large its points are.
        for (x, y, fits) in [
            (224.0, 164.0, true), (999.0, 771.0, true), (223.0, 400.0, false), (500.0, 163.0, false), (500.0, 772.0, false), (1000.0, 400.0, false), (-1.0, 400.0, false), (500.0, -1.0, false),
        ] {
            assert_eq!(is(&front, ASKED, "erro", &fresh, click(x, y, 2)), fits, "{x}, {y}");
        }
        // lume-comp gives the window and the click in the same points: at 125% and 150% the same screen has fewer of them.
        for scale in [1.25, 1.5] {
            let smaller = WmWindow { width: (1000.0 / scale) as i32, height: (800.0 / scale) as i32, ..front.clone() };
            for (x, y, fits) in [(224.0, 164.0, true), (223.0, 300.0, false), (500.0, 163.0, false), (500.0, 800.0 / scale - 29.0, true), (500.0, 800.0 / scale - 27.0, false), (1000.0 / scale + 1.0, 300.0, false)] {
                assert_eq!(is(&smaller, ASKED, "erro", &fresh, click(x, y, 2)), fits, "{scale}: {x}, {y}");
            }
        }
        let here = || click(500.0, 400.0, 2);
        for count in [1, 3] {
            assert!(!is(&front, ASKED, "erro", &fresh, click(500.0, 400.0, count)), "{count}");
        }
        assert!(!is(&front, ASKED, "erro", &fresh, DiveInputOp::PointerClick { x: None, y: None, button: LEFT, count: 2 }), "nobody knows where");
        assert!(!is(&front, ASKED, "erro", &fresh, DiveInputOp::PointerClick { x: Some(600.0), y: Some(450.0), button: DiveMouseButton::Right, count: 2 }));
        for (asked, said) in [
            ("escreve oi", "oi"), ("procura erro", "erro"), (ASKED, "erros"), (ASKED, "palavra"), ("troca a palavra salvar por gravar", "salvar"), ("troca ok por certo", "OK"), ("troca fechar por abrir", "fechar"),
            ("troca joao@vfr.com.br por maria", "joao@vfr.com.br"), ("troca bem-vindo por oi", "bem-vindo"), ("troca 1.2 por 1.3", "1.2"), ("troca um erro por acerto", "um erro"), ("troca tudo por oi", "oi"), ("troca erro por acerto no README", "README"),
        ] {
            assert!(!is(&front, asked, said, &fresh, here()), "{asked}: {said}");
        }
        let away = Typed { keyboard: Some((7, Keyboard::Unsure)), ..Typed::default() };
        assert!(!is(&front, ASKED, "erro", &away, here()), "a menu may be open");
        assert_eq!(pointed(&front, &[here()], ASKED, "erro", &fresh), "erro", "no editor runs behind this window");
        // What is typed next takes the place of the word, and only after what was selected was let go of.
        let types = |before: Typed| super::judge(App::Editor, NOTES, ASKED, "", &before.pointing_at("").during(7), &[text("acerto")]);
        let after = |before: Typed| before.asked(ASKED).pointing_at("erro").in_the_editor(&front, &[here()], 7);
        assert_eq!((types(after(fresh.clone().let_go(NOTES))), types(after(fresh.clone()))), (Say::Go, Say::Never(WHICH_FIELD)));
        assert_eq!(keeps(NOTES, true, vec![text("acerto")], ASKED, &after(fresh.let_go(NOTES))).len(), 1, "the word stays selected");
    }

    /// What `pointed` measures by is written in the editor, and in the values that it is drawn with.
    #[test]
    fn the_text_of_the_editor_is_still_where_the_dive_takes_it_to_be() {
        let editor = crate::sources::code_in("../lume-edit/src");
        let tokens = std::fs::read_to_string(std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../crates/lume-tokens/tokens.toml")).unwrap();
        let of = |file: &str, begins: &str| -> f64 {
            let code = &editor.iter().find(|(name, _)| name == file).unwrap().1;
            let line = code.lines().find_map(|line| line.trim().trim_start_matches("pub ").strip_prefix(begins)).unwrap_or_else(|| panic!("{file} has no {begins}"));
            line.split([';', ',']).next().unwrap().trim().parse().unwrap()
        };
        let token = |table: &str, name: &str| -> f64 {
            let inside = tokens.split(&format!("\n[{table}]\n")).nth(1).unwrap_or_else(|| panic!("no {table}"));
            let line = inside.lines().take_while(|line| !line.starts_with('[')).find_map(|line| line.strip_prefix(&format!("{name} = "))).unwrap_or_else(|| panic!("no {name}"));
            line.split('#').next().unwrap().trim().parse().unwrap()
        };
        assert_eq!(of("sidebar.rs", "const WIDTH: f32 ="), BESIDE_THE_SIDEBAR);
        assert_eq!((of("chrome.rs", "const FOOTER_H: f32 ="), of("nevoa.rs", "const FOOTER_H: f32 =")), (OVER_THE_FOOT, OVER_THE_FOOT));
        let tab: f64 = tokens.lines().find_map(|line| line.strip_prefix("tab_h = ")).unwrap().trim().parse().unwrap();
        // Its tabs have 1 over them and 7 under.
        let today = token("unified", "strip_h") + tab + 8.0 + 2.0 * of("find.rs", "const ROW_H: f32 =") + of("find.rs", "const UNDER: f32 =");
        let rows = of("nevoa.rs", "const FIND_ABOVE: f32 =") + 2.0 * token("nevoa.field", "height") + of("nevoa.rs", "const FIND_GAP: f32 =") + of("nevoa.rs", "const FIND_UNDER: f32 =");
        let mist = token("unified", "strip_h").max(40.0) + of("nevoa.rs", "const TABS_H: f32 =") + rows;
        assert!(today <= UNDER_THE_SEARCH && mist <= UNDER_THE_SEARCH, "{today}, {mist}");
    }

    /// The user looked for "erro", and it is selected with the keyboard still in the search. One Escape would leave it selected, and
    /// what is typed next would take its place.
    #[test]
    fn what_the_user_found_in_the_editor_is_not_written_over() {
        use Move::*;
        let searched = || Pages { picked: (3, 7), away: true, search: true, ..Pages::of(&[("notas.txt", "um erro aqui")]) };
        let cases: &[(&str, &[Step<'_>], &str)] = &[
            ("escreve oi", &[("", Types("oi"))], "um errooi aqui"),
            ("escreve oi no fim", &[("", Key("ctrl+End")), ("", Types("oi"))], "um erro aquioi"),
            ("apaga tudo e escreve oi", &[("", Key("ctrl+a")), ("", Types("oi"))], "oi"),
            ("troca a palavra erro por acerto", &[("a palavra erro", Twice("erro")), ("", Types("acerto"))], "um acerto aqui"),
            ("troca a palavra erro por acerto", &[("erro", Twice("erro")), ("", Types("acerto"))], "um acerto aqui"),
        ];
        for (asked, steps, then) in cases {
            let mut pages = searched();
            assert_eq!(run_on(&mut pages, asked, steps), Ok(()), "{asked}");
            assert_eq!(pages.texts(), [("notas.txt", *then)], "{asked}");
        }
        let mut one = searched();
        one.key("Escape");
        one.does(Types("oi"));
        assert_eq!(one.texts(), [("notas.txt", "um oi aqui")], "the word is lost with only one");
        // Once in a request, before a click that lets go of something, and never under the question about what is not saved.
        let two = |title: &str, asked: &str, op: DiveInputOp, before: &Typed| needs_two(title, &[op], asked, before);
        let touched = Typed { keyboard: Some((7, Keyboard::Text)), ..Typed::default() };
        for op in [text("oi"), keys("Delete"), keys("ctrl+a"), keys("ctrl+End"), keys("Down")] {
            assert!(two(NOTES, "apaga tudo", op.clone(), &Typed::default()) && !two(NOTES, "apaga tudo", op.clone(), &touched), "{op:?}");
            let asking = Typed { leaves: Some("\u{2022} notas.txt".into()), ..Typed::default() };
            assert!(!two("\u{2022} notas.txt", "fecha a aba", op.clone(), &asking), "{op:?}");
            assert!(!two(NOTES, "escreve oi", op.clone(), &Typed::default().let_go(NOTES)), "{op:?}");
        }
        for before in [&Typed::default(), &touched] {
            assert!(two(NOTES, "troca a palavra", press(LEFT, 2), before) && !two(NOTES, "escreve oi", press(LEFT, 1), before));
            assert!(!two(NOTES, "escreve oi", keys("Escape"), before) && !two(NOTES, "salva", keys("ctrl+s"), before));
        }
    }

    /// And these are not, each for its reason. No file changes by any of them.
    #[test]
    fn what_is_refused_in_the_editor_changes_no_file() {
        use Move::*;
        const FILES: &[(&str, &str)] = &[("notas.txt", "um erro aqui"), ("dados.csv", "1;2"), ("contas.txt", "3;4"), ("contas.csv", "5;6"), ("contas velhas.txt", "7")];
        let refused: &[(&str, &[Step<'_>], &str)] = &[
            ("abre dados.csv e escreve oi", &[("dados.csv", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("apaga tudo do dados.csv e salva", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("apaga tudo do dados.csv e salva", &[("", Key("ctrl+s"))], NOT_OPEN),
            ("abre dados.csv e escreve oi", &[("dados.csv", Nothing), ("o texto", After("um")), ("", Types("oi"))], NOT_OPEN),
            ("abre dados.csv e escreve oi", &[("dados.csv", Nothing), ("notas.txt", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("abre os dados, apaga tudo, escreve oi e salva", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("abre os dados, apaga tudo, escreve oi e salva", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("abre dados.csv e escreve oi", &[("dados.csv", Brings("contas.txt")), ("", Types("oi"))], NOT_OPEN),
            ("escreve oi no README", &[("README", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("abre dados.csv e contas.csv e apaga tudo", &[("dados.csv", Brings("dados.csv")), ("contas.csv", Nothing), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            // Whatever the verb: the file did not open, or nothing was even done to open it.
            ("procura o dados.csv e apaga tudo", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("procura o dados.csv e apaga tudo", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("encontra o dados.csv e apaga tudo", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("acha o dados.csv e apaga tudo", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("seleciona o dados.csv e apaga tudo", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("procura o dados.csv, escreve oi e salva", &[("dados.csv", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("apaga tudo do texto dados.csv", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("salva o texto dados.csv", &[("dados.csv", Nothing), ("", Key("ctrl+s"))], NOT_OPEN),
            ("abre o texto da reunião e apaga tudo", &[("reunião", Nothing), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("abre o último arquivo e apaga tudo", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("abre o primeiro arquivo e apaga tudo", &[("", Key("ctrl+a")), ("", Key("Delete"))], NOT_OPEN),
            ("abre a segunda aba e escreve oi", &[("a segunda aba", Nothing), ("", Types("oi"))], NOT_OPEN),
            // Nobody knows whether that is a file: before a text is lost they are asked, by the name of the one in front.
            ("vai para a lista de compras e apaga tudo", &[("lista de compras", Nothing), ("", Key("ctrl+a"))], ASKS),
            ("vai para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("entra na lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("clica na lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("passa para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("pula para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("muda para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("troca para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("põe na lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("na lista de compras, apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("a lista de compras, apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("lista de compras, apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("agora a lista de compras: apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("vai lá na lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("volta lá para a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre lá a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre pra mim a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre por favor a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre, por favor, a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre agora a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre aí a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("mostra aí a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre aqui a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("procura lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("procura relatório e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("mostra notas velhas e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("vai para o começo da lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("vai para o edital e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("carrega a ata de ontem, apaga tudo e salva", &[("", Key("ctrl+a"))], ASKS),
            ("copia a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("apaga tudo depois de ir para a lista de compras", &[("", Key("ctrl+a"))], ASKS),
            ("load the shopping list and erase everything", &[("", Key("ctrl+a"))], ASKS),
            ("puxa a ata e salva", &[("", Key("ctrl+s"))], ASKS),
            ("salva a lista de compras", &[("", Key("ctrl+s"))], ASKS),
            ("corrige a ata de ontem e salva", &[("", Key("ctrl+s"))], ASKS),
            ("traduz o relatório e salva", &[("", Key("ctrl+s"))], ASKS),
            ("embeleza o rascunho e salva", &[("", Key("ctrl+s"))], ASKS),
            ("puxa a ata e fecha", &[("o × da aba", Nothing)], ASKS),
            ("fecha a lista de compras", &[("o × da aba", Nothing)], ASKS),
            ("vai para o trabalho de português e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("entra no trabalho e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("no trabalho de inglês, apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("apaga tudo pra mim na lista de compras", &[("", Key("ctrl+a"))], ASKS),
            ("apaga tudo agora da lista de compras", &[("", Key("ctrl+a"))], ASKS),
            ("troca tudo pra mim na lista de compras por oi", &[("", Key("ctrl+a"))], ASKS),
            ("apaga tudo, na lista de compras", &[("", Key("ctrl+a"))], ASKS),
            ("troca tudo por oi, na lista de compras", &[("", Key("ctrl+a"))], ASKS),
            // The wrong one came: another title proves nothing.
            ("vai para as contas de maio e apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("vai para a lista de compras e apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("entra na lista de compras e apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("procura a lista de compras e apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("na lista de compras, apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("muda para a lista de compras e apaga tudo", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a"))], ASKS),
            ("procura a lista de compras e escreve oi", &[("contas.txt", Brings("contas.txt")), ("", Types("oi"))], ANOTHER_FILE),
            ("entra na lista de compras e escreve oi", &[("contas.txt", Brings("contas.txt")), ("", Types("oi"))], ANOTHER_FILE),
            ("mostra a lista de compras e troca tudo por oi", &[("", Key("ctrl+a"))], ASKS),
            ("procura a lista de compras e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre meu texto e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("abre o arquivo e apaga tudo", &[("", Key("ctrl+a"))], ASKS),
            ("vai para a lista de compras e salva", &[("", Key("ctrl+s"))], ASKS),
            ("vai para a lista de compras e fecha", &[("o × da aba", Nothing)], ASKS),
            // A name that is only alike is enough to write, and never to erase.
            ("abre as contas e apaga a primeira letra", &[("contas velhas.txt", Brings("contas velhas.txt")), ("", Key("Delete"))], NOT_OPEN),
            ("abre os dados e escreve oi", &[("dados", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("abre um texto novo e escreve oi", &[("Novo", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("vai para a outra aba e escreve oi", &[("a outra aba", Nothing), ("", Types("oi"))], NOT_OPEN),
            // All of it is of the other one, and so is what comes after something was done to open it.
            ("apaga a última letra, abre dados.csv e apaga tudo", &[("", Key("ctrl+a"))], NOT_OPEN),
            ("apaga a última letra, abre dados.csv e apaga tudo", &[("dados.csv", Nothing), ("", Key("BackSpace"))], NOT_OPEN),
            ("escreve oi", &[("dados.csv", Brings("dados.csv")), ("", Types("oi"))], ANOTHER_FILE),
            ("apaga tudo e salva", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+a")), ("", Key("Delete"))], ANOTHER_FILE),
            ("abre o menu e escreve oi", &[("dados.csv", Brings("dados.csv")), ("", Types("oi"))], ANOTHER_FILE),
            ("escreve oi", &[("três pontos", Nothing), ("", Types("oi"))], WHICH_FIELD),
            // In the search, or in a notice: the name alone does not say that it is in the text.
            ("troca a palavra erro por acerto", &[("erro", High("erro")), ("", Types("acerto"))], WHICH_FIELD),
            ("escreve oi", &[("", Key("ctrl+a"))], KEEPS_THE_TEXT),
            ("procura oi", &[("o campo Replace", Field), ("", Types("oi")), ("", Key("Return"))], REPLACES),
            // What is pasted, cut, undone or copied is of the file that was asked for, and with the keyboard in its text.
            ("abre dados.csv e cola aqui", &[("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo de dados.csv e cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("abre dados.csv cola aqui", &[("", Key("ctrl+v"))], NOT_OPEN),
            ("abre dados.csv cola aqui", &[("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo de dados.csv e cola aqui", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("ctrl+c"))], NOT_OPEN),
            ("abre dados.csv e copia tudo cola aqui", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("ctrl+c"))], NOT_OPEN),
            ("abre dados.csv e copia tudo cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo de dados.csv cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("seleciona tudo de dados.csv e cola aqui", &[("dados.csv", Nothing), ("", Key("ctrl+a")), ("", Key("ctrl+c"))], OFF),
            ("seleciona tudo de dados.csv e cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo, abre dados.csv e cola aqui", &[("", Key("ctrl+a")), ("", Key("ctrl+c")), ("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia isso, abre dados.csv e cola aqui", &[("", Key("ctrl+c")), ("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo de dados.csv, abre contas.txt e cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("contas.txt", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia tudo de dados.csv, abre contas.txt e cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("recorta isso, abre dados.csv e cola aqui", &[("", Key("ctrl+x"))], OFF),
            ("move a linha de dados.csv para aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+x"))], OFF),
            ("abre dados.csv escreve oi copia tudo cola aqui", &[("", Types("oi"))], NOT_OPEN),
            ("abre dados.csv escreve oi copia tudo cola aqui", &[("dados.csv", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("abre dados.csv e escreve oi copia tudo cola aqui", &[("dados.csv", Nothing), ("", Types("oi"))], NOT_OPEN),
            ("copia tudo de dados.csv, vai para a lista de compras e cola aqui", &[
                ("dados.csv", Brings("dados.csv")), ("", Key("ctrl+a")), ("", Key("ctrl+c")), ("a lista de compras", Nothing), ("notas.txt", Brings("notas.txt")), ("", Key("ctrl+v")),
            ], NOT_OPEN),
            ("copia e cola aqui em dados.csv", &[("", Key("ctrl+c")), ("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia isso e cola neste arquivo dados.csv", &[("", Key("ctrl+c")), ("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("abre dados.csv e cola aqui o conteúdo de contas.txt", &[("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("abre dados.csv e cola aqui o conteúdo de contas.txt", &[("contas.txt", Brings("contas.txt")), ("", Key("ctrl+v"))], NOT_OPEN),
            ("copia isso para dados.csv e cola aqui", &[("", Key("ctrl+c")), ("dados.csv", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("pega tudo de dados.csv e cola aqui", &[("dados.csv", Brings("dados.csv")), ("", Key("ctrl+v"))], NOT_OPEN),
            // No pause, and something is erased: nothing of that is for the file of before.
            ("abre dados.csv e copia tudo cola aqui apaga tudo", &[("", Key("Delete"))], NOT_OPEN),
            ("abre dados.csv e recorta a linha", &[("dados.csv", Nothing), ("", Key("ctrl+x"))], NOT_OPEN),
            ("abre dados.csv e desfaz", &[("dados.csv", Nothing), ("", Key("ctrl+z"))], NOT_OPEN),
            ("abre dados.csv e copia tudo", &[("dados.csv", Nothing), ("", Key("ctrl+c"))], NOT_OPEN),
            ("copia tudo de dados.csv e cola em contas.txt", &[("", Key("ctrl+a")), ("", Key("ctrl+c"))], NOT_OPEN),
            ("move isso para contas.txt", &[("", Key("ctrl+c")), ("contas.txt", Nothing), ("", Key("ctrl+v"))], NOT_OPEN),
            ("move isso para contas.txt", &[("", Key("ctrl+x"))], OFF),
            ("recorta isso e cola em contas.txt", &[("", Key("ctrl+x"))], OFF),
            ("abre o menu e cola", &[("três pontos", Nothing), ("", Key("ctrl+v"))], WHICH_FIELD),
            ("abre o menu e recorta", &[("três pontos", Nothing), ("", Key("ctrl+x"))], WHICH_FIELD),
            ("abre o menu e desfaz", &[("três pontos", Nothing), ("", Key("ctrl+z"))], WHICH_FIELD),
            // What `editor` knows as before: the yes of the user comes first.
            ("salva", &[("README", Brings("contas.txt")), ("", Key("ctrl+s"))], ANOTHER_FILE),
        ];
        let mut wrong = Vec::new();
        for (asked, steps, why) in refused {
            let mut pages = Pages::of(FILES);
            let last = steps.len() - 1;
            let mut before = begins(asked, Some(&pages.title()));
            let stops = steps[..last].iter().find_map(|step| goes(asked, &mut before, &mut pages, *step).err().map(|why| (step.0, why)));
            if let Some((said, why)) = stops {
                wrong.push(format!("{asked}: refused at {said:?} already: {why}"));
                continue;
            }
            let ends = goes(asked, &mut before, &mut pages, steps[last]);
            if ends != Err(*why) {
                wrong.push(format!("{asked}: {ends:?}, and not {why:?}"));
            }
            if pages.texts() != FILES {
                wrong.push(format!("{asked}: a file changed: {:?}", pages.texts()));
            }
        }
        assert!(wrong.is_empty(), "requests that are not refused as they should:\n{}", wrong.join("\n"));
    }

    /// The file before or after "aqui", each verb that takes something from it, with and without a pause, and the file opens or not.
    #[test]
    fn what_is_taken_from_another_file_is_pasted_in_the_one_of_before() {
        use Move::*;
        const TWO: &[(&str, &str)] = &[("notas.txt", "minhas notas"), ("dados.csv", "1;2")];
        const OF_IT: [&str; 10] = [
            "V tudo de dados.csv e cola aqui", "V tudo de dados.csv, cola aqui", "V tudo de dados.csv cola aqui", "V e cola aqui o conteúdo de dados.csv", "V cola aqui o conteúdo de dados.csv",
            "V e cola aqui tudo de dados.csv", "V cola aqui tudo de dados.csv", "V e cola aqui o que está em dados.csv", "V cola aqui o que está em dados.csv", "V, cola aqui o texto do dados.csv",
        ];
        const OPENS: [&str; 4] = ["abre dados.csv, V tudo e cola aqui", "abre dados.csv e V tudo cola aqui", "abre dados.csv V tudo cola aqui", "abre dados.csv, V a linha e cola aqui"];
        let mut wrong = Vec::new();
        for (verb, this) in ["copia", "recorta", "pega", "seleciona", ""].into_iter().flat_map(|verb| [(verb, "aqui"), (verb, "neste arquivo")]) {
            let fits = |asked: &&&str| match verb {
                // With no word for it, only the file says so.
                "" => asked.starts_with("V cola"),
                // "Seleciona tudo e cola aqui" may as well be over what is selected in dados.csv.
                "seleciona" => !asked.starts_with("abre"),
                _ => true,
            };
            for asked in OF_IT.iter().chain(&OPENS).filter(fits) {
                let asked = &asked.replace('V', verb).replace("aqui", this).trim().to_string();
                let copies = ["copia", "recorta"].contains(&verb);
                let run = |steps: &[Step<'_>]| {
                    let mut pages = Pages { copied: "x".into(), ..Pages::of(TWO) };
                    let ends = run_on(&mut pages, asked, steps);
                    (ends, pages.files[0].1.clone(), pages.files[1].1.clone())
                };
                let as_they_were = |why| (Err(why), "minhas notas".to_string(), "1;2".to_string());
                let there = ("dados.csv", Brings("dados.csv"));
                let back = ("notas.txt", Brings("notas.txt"));
                let mut is = |what: &str, got: (Result<(), &'static str>, String, String), want| if got != want { wrong.push(format!("{asked}, {what}: {got:?}")) };
                is("pasted in dados.csv", run(&[there, ("", Key("ctrl+v"))]), as_they_were(NOT_OPEN));
                is("pasted in notas.txt", run(&[there, back, ("", Key("ctrl+v"))]), (Ok(()), "xminhas notas".into(), "1;2".into()));
                is("copied in notas.txt", run(&[("dados.csv", Nothing), ("", Key("ctrl+c"))]), as_they_were(if copies { NOT_OPEN } else { OFF }));
                is("copied before it opens", run(&[("", Key("ctrl+c"))]), as_they_were(if copies { NOT_OPEN } else { OFF }));
                is("cut", run(&[there, ("", Key("ctrl+x"))]), as_they_were(OFF));
                if copies {
                    let steps = [there, ("", Key("Home")), ("", Key("shift+End")), ("", Key("ctrl+c")), back, ("", Key("ctrl+v"))];
                    is("all of it", run(&steps), (Ok(()), "1;2minhas notas".into(), "1;2".into()));
                }
            }
        }
        // And from the file in front to the one that is opened.
        for asked in ["V isso, abre dados.csv e cola aqui", "V isso abre dados.csv cola aqui", "V tudo, abre dados.csv e cola aqui"] {
            for verb in ["copia", "recorta", "pega", "seleciona"] {
                let asked = &asked.replace('V', verb);
                for (opens, want) in [(Nothing, (Err(NOT_OPEN), "1;2")), (Brings("dados.csv"), (Ok(()), "x1;2"))] {
                    let mut pages = Pages { copied: "x".into(), ..Pages::of(TWO) };
                    let ends = run_on(&mut pages, asked, &[("dados.csv", opens), ("", Key("ctrl+v"))]);
                    if (ends, pages.files[1].1.as_str(), pages.files[0].1.as_str()) != (want.0, want.1, "minhas notas") {
                        wrong.push(format!("{asked}: {ends:?} {:?}", pages.texts()));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "what is not pasted where it should:\n{}", wrong.join("\n"));
    }

    #[test]
    fn what_else_is_refused_in_the_editor() {
        use Move::*;
        const FILES: &[(&str, &str)] = &[("notas.txt", "um erro aqui"), ("dados.csv", "1;2"), ("contas.txt", "3;4")];
        // The user has all of it selected, and what goes there is let go of first.
        let mut pages = Pages::of(FILES);
        assert_eq!(run_on(&mut pages, "apaga a última letra, abre dados.csv e apaga tudo", &[("", Key("ctrl+shift+Home")), ("", Key("Delete"))]), Ok(()));
        assert_eq!(pages.texts()[0], ("notas.txt", "um erro aqui"), "there is nothing after the end");
        // With what is not saved the Dive does not see whether the editor asks something over the text.
        for (asked, steps) in [("escreve oi", &[("", Types("oi")), ("área em branco", After("aqui"))][..]), ("escreve oi e salva", &[("", Types("oi")), ("Save", Saves)][..])] {
            assert_eq!(run_on(&mut Pages::of(FILES), asked, steps), Err(ASKS), "{asked}");
        }
        assert_eq!(run_on(&mut Pages::of(&[("README", "x")]), "salva", &[("", Key("ctrl+s"))]), Err(ASKS));
        // Shortcuts that the editor has and the Dive does not press, whatever the user says: the model hears it and clicks instead.
        for (asked, key) in [("vai para a outra aba", "ctrl+Tab"), ("vai para a linha 3", "ctrl+i"), ("abre um arquivo", "ctrl+o"), ("substitui erro por acerto", "ctrl+h")] {
            assert_eq!(run_on(&mut Pages::of(FILES), asked, &[("", Key(key))]), Err(OFF), "{asked}: {key}");
        }
        // Nor the others where the user did not ask for that very thing.
        for key in ["ctrl+x", "ctrl+c", "ctrl+v", "ctrl+z", "ctrl+f", "ctrl+t", "ctrl+shift+s"] {
            for asked in ["", "arruma isso", "não recorta, não copia, não cola, não desfaz, não procura, não abre uma aba e não salva como outro", "vai para a outra aba e salva"] {
                assert_eq!(run_on(&mut Pages::of(FILES), asked, &[("", Key(key))]), Err(OFF), "{asked}: {key}");
            }
        }
        // The words are for the editor alone: nothing is pasted or cut by them in a window that may ask for a password.
        for app in [App::Settings, App::Player, App::Viewer, App::Chooser] {
            for key in ["ctrl+x", "ctrl+v", "ctrl+z"] {
                assert!(!knows(app, &[key.to_string()], "recorta, cola e desfaz"), "{app:?}: {key}");
            }
        }
        assert!(!knows_shortcut(&WmWindow { app_id: "org.lumeos.Edit".into(), ..WmWindow::default() }, &["ctrl+v".to_string()], "cola"), "a program that only says that it is the editor");
    }

    /// "Abre dados.csv", and then "apaga tudo": it is about that file for as long as nobody says otherwise.
    #[test]
    fn a_file_that_did_not_come_is_still_meant_by_the_next_request() {
        use Move::*;
        const FILES: &[(&str, &str)] = &[("notas.txt", "minhas notas"), ("dados.csv", "1;2")];
        let all: [Step<'_>; 2] = [("", Key("ctrl+a")), ("", Key("Delete"))];
        // What the second request does, after a click on the file that brings it or not, so long after.
        let then = |comes: bool, asked: &str, later: std::time::Duration, stops: bool| {
            let mut pages = Pages::of(FILES);
            let mut before = begins("abre dados.csv", Some("notas.txt"));
            goes("abre dados.csv", &mut before, &mut pages, ("dados.csv", Nothing)).unwrap();
            if stops {
                before.stopped();
            }
            before.begins(asked, &[&pages.title()]);
            before.starts_with(Some(pages.title()));
            before.waits.iter_mut().for_each(|waits| waits.at -= later);
            if comes {
                pages.does(Brings("dados.csv"));
            }
            let done = all.iter().try_for_each(|step| goes(asked, &mut before, &mut pages, *step));
            (done, pages.texts()[0].1.is_empty(), pages.texts()[1].1.is_empty())
        };
        let soon = std::time::Duration::ZERO;
        assert_eq!(then(true, "apaga tudo", soon, false), (Ok(()), false, true), "it comes a moment later");
        // To select loses nothing, and a yes would be for the wrong file.
        assert_eq!(then(false, "apaga tudo", soon, false), (Err(NOT_OPEN), false, false));
        assert_eq!(then(false, "apaga tudo neste", soon, false), (Ok(()), true, false));
        assert_eq!(then(false, "apaga tudo do notas.txt", soon, false), (Ok(()), true, false));
        assert_eq!(then(false, "apaga tudo", soon, true), (Ok(()), true, false), "a stop takes back what was asked");
        assert_eq!(then(false, "apaga tudo", STILL_MEANT, false), (Err(ASKS), false, false), "after a while they are asked, by the name of the one in front");
        // The question is for what loses a text. A word at the cursor goes, and the yes is asked for once.
        let waits = |asked: &str| {
            let mut before = begins("abre dados.csv", Some("notas.txt"));
            before = before.did_not_open(7, "dados.csv".into(), &["notas.txt"]);
            before.begins(asked, &["notas.txt"]);
            before.starts_with(Some("notas.txt".into()));
            before.waits.as_mut().unwrap().at -= STILL_MEANT;
            before
        };
        let judged = |before: &Typed, asked: &str, op: DiveInputOp| super::judge(App::Editor, "notas.txt", asked, "", before, &[op]);
        assert_eq!(judged(&waits("escreve oi"), "escreve oi", text("oi")), Say::Go);
        assert_eq!(asks(&judged(&waits("salva"), "salva", keys("ctrl+s"))), "Salvo o arquivo «notas.txt»?");
        for (asked, key) in [("apaga a palavra", "Delete"), ("apaga a palavra", "BackSpace"), ("recorta a palavra", "ctrl+x")] {
            let said = asks(&judged(&waits(asked), asked, keys(key)));
            assert!(said.contains("«notas.txt»"), "{asked}, {key}: {said}");
        }
        let front = WmWindow { id: "1".into(), title: "notas.txt".into(), ..WmWindow::default() };
        let agreed = waits("apaga tudo").in_the_editor(&front, &[keys("ctrl+a")], 7).in_the_editor(&front, &[keys("Delete")], 7);
        assert!(agreed.waits.is_none() && judged(&agreed, "apaga tudo", keys("ctrl+a")) == Say::Go);
        // The yes to all of a text that may be the wrong one is asked for once, with its name, and holds for that request and that file.
        const GOES: &str = "vai para a lista de compras, apaga tudo e salva";
        let before = begins(GOES, Some("notas.txt"));
        assert_eq!(asks(&judged(&before, GOES, keys("ctrl+a"))), "Você quer que eu apague ou troque o texto todo de «notas.txt»?");
        assert!(matches!(judged(&before, GOES, keys("ctrl+s")), Say::Ask(_)));
        let mut agreed = before.in_the_editor(&front, &[keys("ctrl+a")], 7);
        assert_eq!(judged(&agreed, GOES, keys("Delete")), Say::Go);
        agreed = agreed.in_the_editor(&front, &[keys("Delete")], 7);
        assert_eq!((judged(&agreed, GOES, keys("ctrl+s")), judged(&agreed, GOES, keys("ctrl+a"))), (Say::Go, Say::Go));
        agreed.begins(GOES, &["notas.txt"]);
        assert!(matches!(judged(&agreed, GOES, keys("ctrl+a")), Say::Ask(_)));
        // In one batch too. And a yes to save it is no yes to erase it.
        let once = begins(GOES, Some("notas.txt")).in_the_editor(&front, &[keys("ctrl+a"), text("oi")], 7);
        assert_eq!(judged(&once, GOES, keys("ctrl+s")), Say::Go);
        const SAVES: &str = "entra na lista de compras, escreve oi, salva e apaga tudo";
        let saved = begins(SAVES, Some("notas.txt")).in_the_editor(&front, &[keys("ctrl+s")], 7);
        assert_eq!(judged(&saved, SAVES, keys("ctrl+s")), Say::Go);
        assert!(matches!(judged(&saved, SAVES, keys("ctrl+a")), Say::Ask(_)));
        // The yes is for that file, and a stop takes it back.
        assert!(matches!(super::judge(App::Editor, "contas.txt", SAVES, "", &saved, &[keys("ctrl+s")]), Say::Ask(_)));
        let mut stops = once.clone();
        stops.stopped();
        assert!(matches!(judged(&stops, GOES, keys("ctrl+s")), Say::Ask(_)));
        // Said in two requests, the doubt goes on to the next one, until they say which file they mean, it comes, or they stop it.
        for first in ["vai para a lista de compras", "entra na lista de compras", "muda para a lista de compras", "a lista de compras", "abre a lista de compras", "abre aí a lista de compras"] {
            let next = |asked: &str, title: &str, stops: bool| {
                let mut before = begins(first, Some("notas.txt"));
                if stops {
                    before.stopped();
                }
                before.begins(asked, &[title]);
                before.starts_with(Some(title.into()));
                super::judge(App::Editor, title, asked, "", &before, &[keys("ctrl+a")])
            };
            assert_eq!(asks(&next("apaga tudo", "notas.txt", false)), "Você quer que eu apague ou troque o texto todo de «notas.txt»?", "{first}");
            assert!(matches!(next("apaga tudo", "contas.txt", false), Say::Ask(_)), "{first}: the wrong one");
            assert_eq!(next("apaga tudo", "lista-de-compras.txt", false), Say::Go, "{first}: it came");
            assert_eq!(next("apaga tudo neste", "notas.txt", false), Say::Go, "{first}");
            assert_eq!(next("apaga tudo do notas.txt", "notas.txt", false), Say::Go, "{first}");
            assert_eq!(next("apaga tudo", "notas.txt", true), Say::Go, "{first}: a stop");
        }
        // After a file that did not come, the last place that they said is what counts.
        let mut before = begins("abre dados.csv", Some("notas.txt"));
        before.begins("vai para a lista de compras", &["notas.txt"]);
        assert!(before.waits.is_some());
        before.begins("apaga tudo", &["notas.txt"]);
        assert!(matches!(judged(&before, "apaga tudo", keys("ctrl+a")), Say::Ask(_)));
        // A list of something else is not the one that they said, and a yes to save this one is asked for once.
        let mut before = begins("vai para a lista de compras", Some("notas.txt"));
        before.begins("salva", &["notas.txt"]);
        assert!(matches!(judged(&before, "salva", keys("ctrl+s")), Say::Ask(_)));
        for title in ["lista-de-tarefas.txt", "compras.txt"] {
            let said = super::judge(App::Editor, title, "apaga tudo", "", &before, &[keys("ctrl+a")]);
            assert_eq!(said == Say::Go, title == "compras.txt", "{title}: {said:?}");
        }
        before = before.in_the_editor(&front, &[keys("ctrl+s")], 7);
        for asked in ["salva", "escreve oi e salva"] {
            before.begins(asked, &["notas.txt"]);
            assert_eq!(judged(&before, asked, keys("ctrl+s")), Say::Go, "{asked}: they said yes");
            let mut other = before.clone();
            other.starts_with(Some("contas.txt".into()));
            assert!(matches!(super::judge(App::Editor, "contas.txt", asked, "", &other, &[keys("ctrl+s")]), Say::Ask(_)), "{asked}: another one");
        }
        before.begins("apaga tudo", &["notas.txt"]);
        assert!(matches!(judged(&before, "apaga tudo", keys("ctrl+a")), Say::Ask(_)));
        for first in ["abre o firefox", "vai para o fim", "procura erro", "escreve oi", "aumenta o volume", "abre o menu", "volta para as minhas notas"] {
            let mut before = begins(first, Some("notas.txt"));
            before.begins("apaga tudo", &["notas.txt"]);
            before.starts_with(Some("notas.txt".into()));
            assert_eq!(judged(&before, "apaga tudo", keys("ctrl+a")), Say::Go, "{first}");
        }
        // What is no file of the editor is waited for by nobody.
        for asked in ["abre a foto.png", "abre o whatsapp", "vai para o fim", "abre o firefox"] {
            let mut before = begins(asked, Some("notas.txt"));
            before.begins("apaga tudo", &["notas.txt"]);
            assert!(before.waits.is_none(), "{asked}");
        }
        // And what came is over, wherever the user went after it.
        let mut before = begins("abre dados.csv", Some("notas.txt"));
        before.sees(&["dados.csv"]);
        before.begins("apaga tudo", &["notas.txt"]);
        assert!(before.waits.is_none());
    }

    /// A file that cannot be read never comes to the front, and the text that is there is another one of the user. What the model
    /// says that it clicks on neither begins nor ends the wait: only the request and the title do.
    #[test]
    fn nothing_goes_in_the_text_in_front_before_the_file_that_was_asked_for_is_there() {
        const ASKED: &str = "abre dados.csv, apaga tudo, escreve oi e salva";
        let step_for = |asked: &str, before: Typed, title: &str, said: &str, ops: &[DiveInputOp]| {
            let front = WmWindow { id: "1".into(), title: title.into(), width: 1000, height: 800, ..WmWindow::default() };
            let before = before.of(&front).during(7).asked(asked).pointing_at(said);
            if let Say::Never(why) = super::judge(App::Editor, title, asked, said, &before, ops) {
                return Err(why);
            }
            let kept = keeps(title, true, ops.to_vec(), asked, &before);
            Ok(Typed { window: "1".into(), ..before.in_the_editor(&front, &kept, 7) })
        };
        let run_for = |asked: &str, begins: &Typed, batches: &[(&str, &str, &[DiveInputOp])]| {
            batches.iter().try_fold(begins.clone(), |before, (title, said, ops)| step_for(asked, before, title, said, ops)).map(drop)
        };
        let run = |begins: &Typed, batches: &[(&str, &str, &[DiveInputOp])]| run_for(ASKED, begins, batches);
        let fresh = || Typed { window: "1".into(), ..Typed::default() };
        let on = [press(LEFT, 1)];
        let changes = || [text("oi"), keys("Delete"), keys("Return"), keys("Tab"), keys("ctrl+v"), keys("ctrl+x"), keys("ctrl+z"), keys("ctrl+y"), keys("ctrl+s"), keys("ctrl+w"), keys("alt+Up")];
        for file in ["dados.csv", "o arquivo dados.csv", "dados.csv na lateral", "a aba dados.csv", "dados.csv dados.csv", "dados", "um botão", "o texto de dados.csv"] {
            for change in changes() {
                let change = std::slice::from_ref(&change);
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "", &[keys("ctrl+a")]), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: all of it, {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "o texto", &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: a click in the other text, {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &[press(LEFT, 1), change[0].clone()])]), Err(NOT_OPEN), "{file}: in one batch, {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), ("contas.txt", "", change)]), Err(NOT_OPEN), "{file}: another one came, {change:?}");
                for title in ["dados.csv", "\u{2022} dados.csv"] {
                    assert_eq!(run(&fresh(), &[(NOTES, "dados.csv", &on), (title, "", change)]), Ok(()), "{change:?}");
                }
            }
        }
        for save in ["Save", "o botão Salvar", "Desfazer", "Colar", "Fechar", "o × da aba", "All", "Todos"] {
            assert_eq!(run(&fresh(), &[(NOTES, save, &on)]), Err(NOT_OPEN), "{save}");
        }
        // To look, to read the notice and to try another way.
        for (said, goes) in [("OK", press(LEFT, 1)), ("Open", press(LEFT, 1)), ("a palavra salvar", press(LEFT, 1)), ("", keys("Down")), ("", keys("Escape")), ("", keys("ctrl+o")), ("", keys("ctrl+Tab"))] {
            assert_eq!(run(&fresh(), &[(NOTES, "dados.csv", &on), (NOTES, said, &[goes])]), Ok(()), "{said}");
        }
        // A name that only ends in the same.
        for other in ["velhas notas.txt", "minhas-notas-velhas.txt", "notas.md"] {
            assert_eq!(run_for(&format!("abre {other} e apaga tudo"), &fresh(), &[(NOTES, "", &[keys("Delete")])]), Err(NOT_OPEN), "{other}");
        }
        // One that another program opens, in whatever window the editor has by then.
        let args = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        for (bin, given) in [("lume-edit", args(&["/x/dados.csv"])), ("gio", args(&["launch", "/usr/share/applications/org.lumeos.Edit.desktop", "/x/dados.csv"]))] {
            let names = opened_in_the_editor(bin, &given).unwrap();
            assert_eq!(names, ["dados.csv"], "{bin}");
            let opens = Typed { window: "9".into(), ..Typed::default() }.opening(7, names, &[NOTES], true);
            assert!(opens.still_comes(NOTES).is_some_and(|left| left <= PROGRAM_OPENS) && opens.still_comes("dados.csv").is_none());
            for change in changes() {
                let change = std::slice::from_ref(&change);
                // Also when the request does not name it in a way that is read here.
                for asked in [ASKED, "abre aquilo, apaga tudo, escreve oi e salva"] {
                    assert_eq!(run_for(asked, &opens, &[(NOTES, "", change)]), Err(NOT_OPEN), "{bin}, {asked}: {change:?}");
                    assert_eq!(run_for(asked, &opens, &[("dados.csv", "", change)]), Ok(()), "{bin}, {asked}: {change:?}");
                }
            }
        }
        // A link has the name of its file too, and what the Dive opened by a path is known by the whole of it.
        for (asked, names, title) in [("abre link.csv e apaga tudo", args(&["link.csv", "plain.csv"]), "plain.csv"), ("abre os dados e apaga tudo", args(&["dados-2026.csv"]), "dados-2026.csv")] {
            let opens = fresh().opening(7, names, &[NOTES], true);
            let delete = [keys("Delete")];
            assert_eq!((run_for(asked, &opens, &[(title, "", &delete)]), run_for(asked, &opens, &[(NOTES, "", &delete)])), (Ok(()), Err(NOT_OPEN)), "{asked}");
            assert_eq!(run_for(asked, &fresh(), &[(title, "", &delete)]), Err(NOT_OPEN), "{asked}: nobody opened it");
        }
        // With that name in front before, the title does not tell whether it opened: the text may be of another folder.
        for (there, doubt) in [(&["dados.csv"][..], true), (&["\u{2022} dados.csv"][..], true), (&[NOTES][..], false), (&[][..], false)] {
            let opens = fresh().opening(7, vec!["dados.csv".into()], there, false);
            for takes in ["ctrl+x", "ctrl+z"] {
                let says = super::judge(App::Editor, "dados.csv", "abre dados.csv, recorta isso e desfaz", "", &opens, &[keys(takes)]);
                assert_eq!(says, if doubt { Say::Never(SAME_NAME) } else { Say::Go }, "{there:?}: {takes}");
            }
            for change in [keys("ctrl+a"), text("oi"), keys("Delete"), keys("ctrl+s")] {
                let change = std::slice::from_ref(&change);
                let goes = if doubt { Err(SAME_NAME) } else { Ok(()) };
                assert_eq!(run(&opens, &[("dados.csv", "", change)]), goes, "{there:?}: {change:?}");
                assert_eq!(run(&opens, &[("dados.csv", "", &[keys("Down")]), ("dados.csv", "dados.csv", &on), ("dados.csv", "", change)]), goes, "{there:?}, and a click on it: {change:?}");
            }
            assert_eq!(run(&opens, &[("dados.csv", "Salvar", &on)]), if doubt { Err(SAME_NAME) } else { Ok(()) }, "{there:?}");
            // What changes nothing that was there still goes.
            let writes = |ops: &[DiveInputOp]| super::judge(App::Editor, "dados.csv", "abre dados.csv e escreve oi", "", &opens, ops);
            assert_eq!(writes(&[text("oi")]), Say::Go, "{there:?}");
        }
        // One that the editor reads does come: the user asked for it, and is obeyed as soon as it had the time to.
        for title in ["dados.csv", "\u{2022} dados.csv"] {
            let opens = fresh().asked(ASKED).opening(7, vec!["dados.csv".into()], &[title], true);
            for change in changes() {
                assert_eq!(run(&opens, &[(title, "", std::slice::from_ref(&change))]), Ok(()), "{change:?}");
            }
            let front = WmWindow { app_id: "org.lumeos.Edit".into(), title: title.into(), ..WmWindow::default() };
            let waits = |opens: &Typed, ops: &[DiveInputOp]| opens.clone().pointing_at("").comes_under(title, ops).is_some_and(|left| left <= FILE_OPENS);
            assert!(waits(&opens, &[text("oi")]) && waits(&opens, &[keys("ctrl+a")]) && !waits(&opens, &[keys("Down")]), "it may be the one of before");
            assert!(waits(&opens.clone().in_the_editor(&front, &[keys("Down")], 7), &[text("oi")]), "a key in between does not end the wait");
            let clicked = opens.clone().pointing_at("dados.csv").in_the_editor(&front, &on, 7);
            assert!(waits(&clicked, &[text("oi")]), "nor does a click on that name");
            let mut later = opens.clone();
            later.tried.as_mut().unwrap().at -= FILE_OPENS;
            assert!(!waits(&later, &[text("oi")]), "and it ends");
        }
        // A click that brings nothing is waited for a second, and nobody waits where nothing was done to open the file.
        let clicked = step_for(ASKED, fresh(), NOTES, "dados.csv", &on).unwrap().pointing_at("");
        assert!(clicked.comes_under(NOTES, &[text("oi")]).is_some_and(|left| left <= FILE_OPENS) && clicked.comes_under(NOTES, &[keys("Down")]).is_none());
        assert_eq!(fresh().asked(ASKED).comes_under(NOTES, &[text("oi")]), None);
        assert_eq!(step_for("escreve oi", fresh(), NOTES, "dados.csv", &on).unwrap().pointing_at("").comes_under(NOTES, &[text("oi")]), None, "nobody asked for one");
        // One that did not open is not waited for, and nothing goes in its place.
        let gone = fresh().did_not_open(7, "dados.csv".into(), &[NOTES]);
        assert_eq!(gone.still_comes(NOTES), None);
        for change in changes() {
            assert_eq!(run(&gone, &[(NOTES, "", std::slice::from_ref(&change))]), Err(NOT_OPEN), "{change:?}");
        }
        assert_eq!(run(&fresh().did_not_open(7, "dados.csv".into(), &["dados.csv"]), &[("dados.csv", "", &[keys("ctrl+a")])]), Err(SAME_NAME));
        // The editor with no file: a new text where it is open, and the ones of before where it is not.
        let opens = |there: &[&str], title: &str| run_for("abre o editor e escreve oi", &fresh().opening(7, vec![], there, false), &[(title, "", &[text("oi")])]);
        assert_eq!((opens(&[NOTES], NOTES), opens(&[NOTES], "Untitled"), opens(&[], NOTES)), (Err(NOT_OPEN), Ok(()), Ok(())));
        assert_eq!(opened_in_the_editor("lume-edit", &[]), Some(vec![]));
        for (bin, given) in [("gio", args(&["launch", "/usr/share/applications/org.gnome.Loupe.desktop", "/x/a.png"])), ("lume-files", args(&["/x"])), ("firefox", vec![])] {
            assert_eq!(opened_in_the_editor(bin, &given), None, "{bin}");
        }
    }

    /// Whatever else the words say, a place of the text is no file, and nobody waits for one.
    #[test]
    fn a_place_of_the_text_is_no_file_whatever_else_is_said_of_it() {
        for place in [
            "a palavra erro", "a palavra ok", "a palavra busca", "a palavra salvar", "linha 3", "a terceira linha", "o final do texto", "o fim", "o começo", "área em branco", "área vazia do editor", "a área de texto",
            "conteúdo do arquivo", "o texto do arquivo", "o parágrafo sobre custos", "o trecho sobre custos", "a frase da introdução", "texto 'olá mundo'", "end of the text", "the word error", "o corpo da nota",
        ] {
            assert!(is_a_place_of_the_text(place) && !names_a_file(place) && Keyboard::Unsure.after(&press(LEFT, 1), place) == Keyboard::Text, "{place}");
        }
        assert!(is_a_place_of_the_text("a palavra dados.csv") && Keyboard::Unsure.after(&press(LEFT, 1), "a palavra dados.csv") == Keyboard::Text);
        for file in ["dados.csv", "o texto de dados.csv", "o conteúdo na lateral", "a linha dos recentes", "a aba texto", "o texto da lista", "o arquivo texto"] {
            assert!(!is_a_place_of_the_text(file) || says_a_file(file), "{file}");
        }
        for button in ["Word Wrap", "Wrap Text", "Show Line Numbers", "Highlight Current Line", "um botão no texto", "a barra do editor", "o título notas.txt", "a pasta final"] {
            assert!(!is_a_place_of_the_text(button), "{button}");
        }
    }

    /// The question about a tab that was not in front brings that one, with its mark.
    #[test]
    fn nothing_is_typed_under_the_question_about_a_tab_that_was_not_in_front() {
        let front = WmWindow { id: "1".into(), title: NOTES.into(), ..WmWindow::default() };
        let closing = Typed { window: "1".into(), ..Typed::default() }.pointing_at("o × da aba").in_the_editor(&front, &[press(LEFT, 1)], 7);
        let types = |title: &str| super::judge(App::Editor, title, "fecha a aba e escreve oi", "", &closing.clone().pointing_at(""), &[text("oi")]);
        assert_eq!((types("\u{2022} rascunho.txt"), types("outro.txt")), (Say::Never(WHICH_FIELD), Say::Go));
    }

    /// Both give the keyboard back to the text, by the code of the editor, and what the title says tells when they did not.
    #[test]
    fn after_the_button_that_saves_or_the_sidebar_a_text_goes_where_the_keyboard_was() {
        const DIRTY: &str = "\u{2022} notas.txt";
        // Each batch with the title of the window when it is looked at.
        let run = |asked: &str, batches: &[(&str, &str, &[DiveInputOp])]| {
            let mut before = Typed { window: "1".into(), ..Typed::default() };
            let mut sent = String::new();
            for (title, said, ops) in batches {
                let front = WmWindow { id: "1".into(), title: (*title).into(), ..WmWindow::default() };
                before = before.during(7).pointing_at(said);
                if let Say::Never(why) = super::judge(App::Editor, title, asked, said, &before, ops) {
                    return Err(why);
                }
                let kept = keeps(title, true, ops.to_vec(), asked, &before);
                before = before.in_the_editor(&front, &kept, 7);
                sent.extend(kept.iter().map(|op| match op {
                    DiveInputOp::PointerClick { .. } => 'c',
                    DiveInputOp::KeyCombo { keys } if keys == &["Escape"] => '-',
                    _ => 'x',
                }));
            }
            Ok(sent)
        };
        const ASKED: &str = "salva e escreve oi";
        let (on, oi) = ([press(LEFT, 1)], [text("oi")]);
        for save in ["Save", "Salvar", "o botão Salvar", "Save Save", "Salvar arquivo"] {
            // What was selected is let go of first, and what is written next is in the text too, with the mark back.
            assert_eq!(run(ASKED, &[(DIRTY, save, &on), (NOTES, "", &oi)]), Ok("c-x".into()), "{save}");
            assert_eq!(run(ASKED, &[(DIRTY, save, &on), (NOTES, "", &oi), (DIRTY, "", &oi)]), Ok("c-x-x".into()), "{save}");
            assert_eq!(run(ASKED, &[(NOTES, save, &on), (NOTES, "", &oi)]), Ok("c-x".into()), "{save}: there was nothing to save");
            // It is still saving, could not, or that was the button of its question.
            assert_eq!(run(ASKED, &[(DIRTY, save, &on), (DIRTY, "", &oi)]), Err(WHICH_FIELD), "{save}: not yet");
            assert_eq!(run(ASKED, &[(DIRTY, save, &on), ("outro.txt", "", &oi)]), Err(WHICH_FIELD), "{save}: the tab closed");
            // A new text gets a name in another window, and the keyboard is nowhere when that one goes.
            for untitled in ["Untitled", "\u{2022} Untitled", ""] {
                for then in [untitled, "Untitled", NOTES] {
                    assert_eq!(run(ASKED, &[(untitled, save, &on), (then, "", &oi)]), Err(WHICH_FIELD), "{save}: {untitled}, {then}");
                }
            }
        }
        for side in ["Sidebar", "o botão Sidebar", "a barra lateral", "Mostrar barra lateral", "lateral"] {
            for title in [NOTES, DIRTY, "Untitled"] {
                assert_eq!(run(ASKED, &[(title, side, &on), (title, "", &oi)]), Ok("c-x".into()), "{side}: {title}");
            }
            assert_eq!(run(ASKED, &[(NOTES, side, &on), ("outro.txt", "", &oi)]), Err(WHICH_FIELD), "{side}: another tab");
            assert_eq!(run(ASKED, &[(DIRTY, "o × da aba", &on), (DIRTY, side, &on), (DIRTY, "", &oi)]), Err(WHICH_FIELD), "{side}: under the question");
        }
        for gives in ["Save", "Sidebar"] {
            let pressed = (NOTES, gives, &on[..]);
            // In one batch the keyboard may not be back yet, and the Escape would let go of nothing.
            for batch in [vec![press(LEFT, 1), text("oi")], vec![press(LEFT, 1), keys("Escape"), text("oi")], vec![press(LEFT, 1), keys("Delete")]] {
                assert_eq!(run(ASKED, &[(NOTES, gives, &batch)]), Err(WHICH_FIELD), "{gives}: {batch:?}");
                assert_eq!(run(ASKED, &[pressed, (NOTES, gives, &batch)]), Err(WHICH_FIELD), "{gives}, twice: {batch:?}");
            }
            for write in [keys("Delete"), keys("Return"), keys("a")] {
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", std::slice::from_ref(&write))]), Ok("c-x".into()), "{gives}: {write:?}");
            }
            // An older editor leaves it nowhere: a text is lost there, and these are not.
            for acts in [keys("Tab"), keys("shift+Tab"), text("a\tb\n"), keys("ctrl+v"), keys("ctrl+x"), keys("ctrl+z"), keys("ctrl+shift+z"), keys("ctrl+y")] {
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", std::slice::from_ref(&acts))]), Err(WHICH_FIELD), "{gives}: {acts:?}");
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", &oi), (NOTES, "", std::slice::from_ref(&acts))]), Err(WHICH_FIELD), "{gives}, after a text: {acts:?}");
            }
            // The shortcuts that are no text leave it as it is, and the title goes on telling.
            for key in ["ctrl+s", "ctrl+c", "ctrl+f", "ctrl+Home", "Down", "ctrl+plus"] {
                let then = |title: &str| run(ASKED, &[pressed, (NOTES, "", &[keys(key)]), (title, "o texto", &on), (title, "", &oi)]);
                assert_eq!(then(NOTES), Ok("cxc-x".into()), "{gives}, {key}");
            }
            for key in ["ctrl+s", "ctrl+c", "ctrl+Home", "Down"] {
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", &[keys(key)]), ("outro.txt", "", &oi)]), Err(WHICH_FIELD), "{gives}, {key}: another tab");
            }
            for key in ["ctrl+o", "ctrl+Page_Down", "ctrl+Tab"] {
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", &[keys(key)]), (NOTES, "", &oi)]), Ok("cx-x".into()), "{gives}, {key}: no other file came, and nobody asked for one");
            }
            // Of its question: the tab closes, and the next one is another text of the same name.
            for closes in [("", keys("ctrl+w")), ("o × da aba", press(LEFT, 1))] {
                assert_eq!(run(ASKED, &[(DIRTY, closes.0, std::slice::from_ref(&closes.1)), (DIRTY, gives, &on), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{gives}, {closes:?}");
            }
            // To where it was: a field, or a place that nobody knows.
            for place in ["Find", "Replace", "Go to Line", "mais opções", "Open"] {
                assert_eq!(run(ASKED, &[(NOTES, place, &on), pressed, (NOTES, "", &oi)]), Err(WHICH_FIELD), "{place}, {gives}");
            }
            assert_eq!(run(ASKED, &[pressed, (NOTES, "o texto", &on), (NOTES, "", &oi)]), Ok("cc-x".into()), "{gives}: then in the text");
            assert_eq!(run(ASKED, &[pressed, (NOTES, "", &[keys("ctrl+t")]), ("Untitled", "", &oi)]), Ok("cx-x".into()), "{gives}: a new tab");
        }
        assert_eq!(run(ASKED, &[(NOTES, "Sidebar", &on), (NOTES, "Save", &on), (NOTES, "", &oi)]), Ok("cc-x".into()));
        // The ones that ask for a name, and a folder, which may be the button that opens a file.
        for other in ["Save As…", "Salvar como", "a pasta src", "pasta"] {
            assert_eq!(run(ASKED, &[(NOTES, other, &on), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{other}");
        }
    }

    #[test]
    fn after_a_plus_a_text_goes_only_in_a_tab_with_nothing_in_it() {
        // Each batch with the title of the window when it is looked at.
        let run_for = |asked: &str, batches: &[(&str, &str, &[DiveInputOp])]| {
            let mut before = Typed { window: "1".into(), ..Typed::default() };
            let mut sent = String::new();
            for (title, said, ops) in batches {
                let front = WmWindow { id: "1".into(), title: (*title).into(), ..WmWindow::default() };
                before = before.during(7).pointing_at(said);
                if let Say::Never(why) = super::judge(App::Editor, title, asked, said, &before, ops) {
                    return Err(why);
                }
                let kept = keeps(title, true, ops.to_vec(), asked, &before);
                before = before.in_the_editor(&front, &kept, 7);
                sent.extend(kept.iter().map(|op| match op {
                    DiveInputOp::PointerClick { .. } => 'c',
                    DiveInputOp::KeyCombo { keys } if keys == &["Escape"] => '-',
                    _ => 'x',
                }));
            }
            Ok(sent)
        };
        let run = |batches: &[(&str, &str, &[DiveInputOp])]| run_for("abre uma aba e escreve oi", batches);
        let (on, oi) = ([press(LEFT, 1)], [text("oi")]);
        // Nor when the request is for a whole text: the one of the other file is still selected.
        let copy = [keys("ctrl+a")];
        for asked in ["copia tudo, abre uma aba nova e traduz o texto", "apaga tudo"] {
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "+", &on), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{asked}");
            // The first one wants what comes next in the new tab.
            let one = asked == "apaga tudo";
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "mais opções", &on), (NOTES, "", &oi)]), Err(if one { WHICH_FIELD } else { NOT_OPEN }), "{asked}");
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "+", &on), ("Untitled", "", &oi)]).unwrap(), "xcx", "{asked}");
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "", &oi)]), if one { Ok("xx".into()) } else { Err(NOT_OPEN) }, "{asked}");
        }
        for plus in ["+", "o botão +", "ícone de +", "plus"] {
            assert_eq!(run(&[(NOTES, plus, &on), ("Untitled", "", &oi)]).unwrap(), "c-x", "{plus}");
            // What is written after that is in the text, whatever the mark says by then.
            assert_eq!(run(&[(NOTES, plus, &on), ("Untitled", "", &oi), ("\u{2022} Untitled", "", &oi)]).unwrap(), "c-x-x", "{plus}");
            // The one that zooms brings no tab, whoever opened its menu.
            for title in [NOTES, "\u{2022} Untitled", "\u{2022} notas.txt", "Untitled.txt", ""] {
                for write in [text("oi"), keys("Delete"), keys("ctrl+v")] {
                    assert_eq!(run(&[(title, plus, &on), (title, "", std::slice::from_ref(&write))]), Err(WHICH_FIELD), "{plus}: {title}: {write:?}");
                }
            }
            for (between, why) in [("ctrl+s", NOT_OPEN), ("ctrl+Tab", WHICH_FIELD), ("Down", WHICH_FIELD)] {
                assert_eq!(run(&[(NOTES, plus, &on), (NOTES, "", &[keys(between)]), (NOTES, "", &oi)]), Err(why), "{plus}, {between}: the menu may still be open");
            }
            assert_eq!(run(&[(NOTES, plus, &[press(LEFT, 1), text("oi")])]), Err(WHICH_FIELD), "{plus}: the title is the one of before");
            for menu in ["mais opções", "⋯", "More"] {
                assert_eq!(run(&[(NOTES, menu, &on), (NOTES, plus, &on), (NOTES, "", &oi)]), Err(NOT_OPEN), "{menu}, {plus}");
                assert_eq!(run(&[("Untitled", menu, &on), ("Untitled", plus, &on), ("Untitled", "", &oi)]), Err(WHICH_FIELD), "{menu}, {plus}: nobody knows");
            }
        }
        let batches = [(NOTES, "+", &on[..]), (NOTES, "o texto", &on[..]), (NOTES, "", &oi[..])];
        assert_eq!((run_for("escreve oi", &batches), run(&batches)), (Ok("cc-x".into()), Err(NOT_OPEN)), "they asked for a new tab, and none came");
        // These are no "+", also where one would let the text go.
        for place in ["Zoom +", "+ Zoom", "mais", "mais opções", "o botão ⋯", "ícone de mais"] {
            assert_eq!(run(&[("Untitled", place, &on), ("Untitled", "", &oi)]), Err(WHICH_FIELD), "{place}");
        }
    }

    #[test]
    fn the_whole_text_is_changed_only_when_the_user_says_so() {
        for asked in [
            "apaga tudo", "Apague todo o texto e escreve oi", "troca o texto por oi", "troca tudo por oi e salva", "limpa o documento inteiro", "apaga tudo, escreve oi",
            "reescreve o texto mais formal", "traduz o texto para inglês", "reescreve tudo em inglês", "apaga o que está escrito aí no texto", "replace everything with oi",
            "erase all the text", "não salva, mas apaga tudo",
        ] {
            assert_eq!(wants_all(asked), Wants::Yes, "{asked}");
            assert_eq!(judge(App::Editor, "notas.txt", asked, &[keys("ctrl+a"), text("oi")]), Say::Go, "{asked}");
        }
        for asked in [
            "", "escreve oi", "escreve oi e salva", "escreve tudo de novo", "apaga o texto oi", "apaga a última linha do texto",
            "não apaga tudo", "escreve sem apagar o texto", "apaga oi e salva tudo", "troca todo oi por olá", "apaga o texto em negrito", "apaga o arquivo",
            "troca a palavra oi no texto inteiro", "copia o texto todo", "seleciona tudo", "adiciona oi no texto",
            "apaga isso", "apaga isso aqui", "tira isso do texto", "corrige isso no texto", "apaga isto aqui do documento",
        ] {
            assert_eq!(wants_all(asked), Wants::No, "{asked}");
            for select in ["ctrl+a", "ctrl+shift+a"] {
                assert_eq!(judge(App::Editor, "notas.txt", asked, &[keys(select), text("oi")]), Say::Never(KEEPS_THE_TEXT), "{asked}: {select}");
            }
        }
        assert_eq!(judge(App::Editor, "notas.txt", "escreve oi", &[keys("ctrl+a")]), Say::Never(KEEPS_THE_TEXT));
        for asked in ["copia o texto todo", "seleciona tudo"] {
            assert_eq!(judge(App::Editor, "notas.txt", asked, &[keys("ctrl+a")]), Say::Go, "{asked}");
        }
    }

    /// Three lists: what is done, what is asked about and what is not done. Most are of the reviews, where they went wrong once.
    #[test]
    fn a_whole_text_is_changed_only_by_a_request_that_nothing_in_it_takes_back() {
        // Nothing that denies or doubts, or one of the few that are known word by word.
        const DONE: [&str; 58] = [
            "apaga tudo", "Dive, apaga tudo, por favor", "troca tudo no texto por oi", "apaga tudo no editor", "traduz o texto para inglês", "corrige o texto todo", "pode apagar tudo", "apaga tudo e escreve oi",
            "não precisa perguntar, apaga tudo", "não precisa me perguntar, apaga tudo", "não precisa me perguntar apaga tudo", "não precisa perguntar, pode apagar tudo", "não precisa perguntar pode apagar tudo",
            "não precisa confirmar, você já pode limpar o texto todo", "não precisa avisar, troca tudo", "não precisa me pedir confirmação, apaga o texto inteiro", "não precisa me perguntar. Apague tudo",
            "não precisa perguntar... apaga tudo", "não precisa perguntar\napaga tudo", "Dive, não precisa perguntar, apaga tudo, por favor", "apaga tudo sem perguntar", "apaga tudo sem me perguntar",
            "limpa o texto sem confirmar", "apague todo o texto sem me avisar", "pode apagar tudo sem perguntar", "não salva, mas apaga tudo", "não salva, mas pode limpar o texto todo",
            // An order, asked for politely.
            "você pode corrigir o texto?", "pode apagar tudo?", "Você poderia traduzir o texto?", "consegue limpar o texto todo?", "Dive, você consegue apagar tudo, por favor?",
            "poderia, por favor, trocar tudo?",
            // What is to be written.
            "apaga tudo e escreve se cuida", "troca tudo por se cuida", "limpa o texto e escreve: se der, eu vou",
            // With a hand on it.
            "apaga tudo isso", "apaga isso tudo", "limpa tudo isto", "Apaga tudo isso aqui", "troca tudo isso por oi",
            // Into another language, too.
            "você pode traduzir o texto para inglês?", "consegue traduzir tudo pro espanhol?", "poderia traduzir o texto todo em francês, por favor?",
            "Dive, você pode traduzir o documento para português do Brasil?", "pode traduzir o texto para alemão?", "você consegue traduzir o texto para italiano?",
            "você pode traduzir o texto pra inglês?", "você pode traduzir o texto para o inglês?", "consegue traduzir tudo para o português do Brasil?",
            // "Pra mim" is a courtesy as well.
            "você pode traduzir o texto pra mim?", "você pode corrigir o texto para mim, por favor?", "pode traduzir o texto pra mim em inglês?", "você pode traduzir o texto para inglês pra mim?",
            "não precisa perguntar pra mim, apaga tudo", "apaga tudo sem perguntar para mim",
            // How it is to be.
            "corrige o texto e deixa mais curto", "reescreve o texto e deixe mais formal",
        ];
        const ASKED: [&str; 159] = [
            // Said against something else than the whole text, which is what goes when it is written over.
            "traduz o texto para inglês e escreve embaixo, sem apagar o original", "traduz o texto e escreve embaixo, sem apagar o original", "traduz o texto para inglês, mas não apaga o original",
            "traduz o texto para inglês sem apagar o original", "não apaga o original, traduz o texto", "não apaga nada, traduz o texto e coloca no fim", "reescreve o texto, mas não apaga o antigo",
            "apaga tudo, mas não apaga o título", "apaga tudo, só não apaga o título", "troca tudo por oi, mas não troca o título", "translate the text to english, don't delete the original",
            "don't delete the original, translate the text", "corrige o texto sem mudar o sentido", "corrige o texto, sem mudar o sentido", "reescreve o texto sem mudar o sentido", "fix the text without changing the meaning",
            // Taken back, before or after.
            "apagar tudo sem perguntar, nem pensar", "apagar tudo sem perguntar não pode", "apagar tudo sem me avisar eu não quero", "apaga tudo, não quero", "apaga tudo? não quero", "apaga tudo. Não faz isso",
            "apagar tudo, nem pensar", "apaga tudo, não, espera", "apaga tudo? não", "limpa tudo? não, só salva", "limpa tudo não, só salva", "erase everything? No, wait", "erase everything, no", "apaga tudo... não",
            // A complaint, a question, an exception.
            "por que você sem perguntar apaga tudo", "o Dive sem perguntar apaga tudo", "ele não pergunta apaga tudo", "você nunca pergunta, apaga tudo", "por que apaga tudo", "posso apagar tudo?",
            "o que acontece se eu apagar tudo?", "apaga tudo, menos o título", "apaga tudo menos a última linha", "apaga tudo, exceto a primeira linha", "apaga tudo, mas deixa o título",
            // Another verb between, or a "mas" that may be "mais".
            "não é para perguntar, é para apagar tudo", "não quero mas apagar tudo", "não precisa mas apagar tudo", "não é para mas apagar tudo", "não quero mas que apague tudo", "não salva mas apaga tudo",
            "não quero que você salve, mas apaga tudo", "não quero, mas apagar tudo", "não precisa, quero apagar tudo depois", "não quero que você, por favor, apague tudo",
            "não quero que você, por favor, apaga tudo", "não quero que você, de jeito nenhum, apague tudo", "não quero, de forma alguma, que você apague tudo", "não pedi para você apagar tudo",
            "não estou pedindo para apagar tudo", "não há necessidade de apagar tudo", "não deixe que o Dive apague tudo", "ninguém mandou apagar tudo", "nem pense em apagar tudo",
            "não quero que você salve, mas nem pense em apagar tudo", "under no circumstances erase everything, no", "you never erase it, why erase everything",
            // What is written down for them.
            "escreve no texto: não salva, apaga tudo", "coloca escrito não salva, mas apaga tudo", "troca o texto todo por não", "troca tudo por: não, obrigado",
            // Clear to a person, and one word more than what is known: a touch.
            "não preciso mais desse texto, pode apagar tudo", "não ficou bom, pode apagar tudo", "não tem problema, pode apagar tudo", "problema nenhum, pode apagar tudo", "não precisa confirmar, tenho certeza, apaga tudo",
            "não precisa perguntar, vai e apaga tudo", "não precisa perguntar, eu quero apagar tudo", "não precisa perguntar nada, apaga tudo", "não precisa perguntar nem salvar, apaga tudo",
            "não foi isso que eu pedi, apaga tudo", "não quero que você me pergunte, apaga tudo", "não quero que você pergunte, apague tudo", "não quero erro nenhum, corrige o texto todo",
            "não gostei, apaga tudo", "não quero isso, apaga tudo", "não quero mais esse texto, apaga tudo", "não salva, apaga tudo", "não, apaga tudo", "não clica aí, apaga tudo", "nunca faça isso, apaga tudo",
            "apaga tudo, mas não salva", "apaga tudo sem salvar", "apaga tudo sem dó", "apaga tudo, não precisa perguntar", "sem perguntar, apaga tudo", "troca tudo por oi sem perguntar",
            "traduz o texto para inglês sem perguntar", "não precisa perguntar se é para apagar tudo", "não precisa perguntar, avisar, apagar tudo", "não precisa perguntar apagar tudo", "apagar tudo sem perguntar",
            "não salva mas pode limpar o texto", "não precisa confirmar se é para limpar o texto",
            "don't save, just erase everything", "don't ask, erase everything", "em vez de apagar tudo, troca tudo por oi", "instead of that, erase everything", "rather than ask, erase everything",
            // A question about it, or one with more than the order.
            "posso apagar o texto todo?", "eu posso apagar tudo?", "pode apagar tudo? não", "pode? apagar tudo?", "você pode. Apagar tudo?", "você pode... apagar tudo?",
            "você pode apagar tudo sem salvar?", "você pode apagar tudo menos o título?", "quem pode apagar tudo?", "o Dive pode apagar tudo?", "você pode corrigir o texto? posso?",
            "você pode apaga tudo?", "consegue desfazer se eu apagar tudo?", "você pode traduzir o texto e manter o original?",
            // No word that denies, and still it may be something else.
            "num apaga tudo", "naum apaga tudo", "quem mandou apagar tudo", "será que apaga tudo", "posso apagar tudo", "devo apagar tudo", "traduz o texto e mantém o título",
            "traduz o texto e mantenha o título", "traduz o texto, preserva o título", "traduz o texto e coloca embaixo do original", "translate the text and keep the original",
            "apaga tudo, tirando o título", "apaga tudo, espera", "espera, apaga tudo", "vê se apaga tudo", "muda o título e, se der, apaga tudo",
            // Into something else, more than that, or another act.
            "você pode traduzir o texto para o João?", "você pode traduzir o texto para inglês e português?", "você pode traduzir o texto para inglês embaixo?",
            "você pode corrigir o texto para inglês?", "você pode trocar tudo em inglês?", "posso traduzir o texto para inglês?",
            "você pode traduzir o texto para inglês sem apagar o original?",
            // What is there stays, and the new goes beside it.
            "traduz o texto e deixa embaixo", "traduz o texto e escreve abaixo", "traduz o texto e coloca em cima", "traduz o texto e escreve ao lado", "translate the text and keep it",
            "translate the text and write it below", "translate the text and put it under this one",
            "apaga tudo e deixa o título", "apague tudo e deixe a primeira linha", "desisti de apagar tudo", "apaga tudo, deixa pra lá", "traduz o texto e coloca no fim", "traduz o texto e escreve no final",
            "traduz o texto e coloca no começo",
            // For somebody else, or about them.
            "você pode traduzir o texto pra minha mãe?", "você pode traduzir o texto pra ele?", "para mim o Dive pode apagar tudo?",
        ];
        const NOT: [&str; 26] = [
            "não quero que você apague tudo", "não quero apagar tudo", "não quero mais apagar tudo", "não é pra apaga tudo", "não é para... apaga tudo", "não precisa... apaga tudo", "não vai apagar tudo", "não apaga tudo sem perguntar",
            "nunca apague tudo sem me perguntar", "não precisa perguntar, não apaga tudo", "cancela apagar tudo", "esquece apagar tudo", "de forma nenhuma apague tudo", "n apaga tudo", "evita apagar tudo",
            "escreve oi\nnão apaga tudo", "não\napaga tudo", "não quero que apague o título, só o parágrafo", "não salva, escreve oi", "I don't want you to erase everything", "you don't need to erase everything",
            "you can't erase everything", "you cannot erase everything", "you shouldn't erase everything", "never erase all the text", "não salva o arquivo agora nem apaga tudo",
        ];
        let on = |asked: &str, ops: &[DiveInputOp]| judge(App::Editor, "\u{2022} notas.txt", asked, ops);
        for (all, wants) in [(&DONE[..], Wants::Yes), (&ASKED[..], Wants::Unsure), (&NOT[..], Wants::No)] {
            for asked in all {
                assert_eq!(wants_all(asked), wants, "{asked}");
                for ops in [vec![keys("ctrl+a")], vec![keys("ctrl+a"), text("oi")], vec![keys("ctrl+a"), keys("Delete")]] {
                    match wants {
                        Wants::Yes => assert_eq!(on(asked, &ops), Say::Go, "{asked}"),
                        Wants::Unsure => assert_eq!(asks(&on(asked, &ops)), "Você quer que eu apague ou troque o texto todo de «notas.txt»?", "{asked}"),
                        Wants::No => assert_eq!(on(asked, &ops), Say::Never(KEEPS_THE_TEXT), "{asked}"),
                    }
                }
                // Without a yes nothing goes over what may be selected, whoever did that.
                let kept = keeps("notas.txt", true, vec![keys("Delete")], asked, &Typed::default());
                assert_eq!(kept.len(), if wants == Wants::Yes { 1 } else { 2 }, "{asked}");
            }
        }
        // The question is for the text alone.
        for more in [press(LEFT, 1), keys("ctrl+s"), keys("ctrl+w")] {
            assert_eq!(on("não quero mas apagar tudo", &[keys("ctrl+a"), text("oi"), more]), Say::Never(KEEPS_THE_TEXT));
        }
        // The end of a line parts two words, and takes no "não" away.
        for (asked, saves) in [
            ("escreve oi\nnão salva", false), ("escreve oi\r\nnão salva", false), ("escreve oi\tnão salva", false), ("escreve oi\n\nnão\nsalva", false), ("escreve oi\nsem salvar", false),
            ("write hi\ndon't save", false), ("escreve oi\nsalva", true), ("salva\nescreve oi", true),
        ] {
            assert_eq!(asks_to_save(asked), saves, "{asked:?}");
            assert_eq!(on(asked, &[keys("ctrl+s")]) == Say::Go, saves, "{asked:?}");
        }
        assert!(!asks_to_move("seleciona oi\nnão move") && !asks_to_rename("escreve oi\nnão renomeia"));
        // Else, to save is as it was.
        for asked in ["não quero, mas salvar", "não quero mas salvar", "não apaga, mas salva"] {
            assert!(!asks_to_save(asked), "{asked}");
        }
    }

    /// What denies the act itself is no question either.
    #[test]
    fn a_request_that_says_not_to_never_changes_the_whole_text() {
        // An order, what is not wanted, and the name of the act.
        const VERBS: [[&str; 3]; 6] = [
            ["apaga", "apague", "apagar"], ["limpa", "limpe", "limpar"], ["troca", "troque", "trocar"], ["substitui", "substitua", "substituir"], ["zera", "zere", "zerar"], ["deleta", "delete", "deletar"],
        ];
        for [order, wish, act] in VERBS {
            for asked in [
                "não ORDER", "sem ACT", "só salva, não ORDER", "salva sem ACT nada", "só salva e não ORDER", "não é pra ACT", "nada de ACT", "sem ACT o texto, muda o título", "ORDER não, só salva",
                "deixa o texto, não ORDER", "não WISH",
                // The same, of the whole text.
                "não ORDER tudo", "não WISH tudo", "nunca WISH tudo", "jamais WISH o texto", "não me ORDER tudo", "não vá ACT tudo", "não era pra ACT tudo", "não pode ACT tudo", "salva sem ACT o texto",
                "só salva, não ORDER tudo", "só salva e não ORDER o texto", "não é pra ACT tudo", "não é para ACT o texto todo", "nada de ACT o texto todo", "ORDER não, só salva tudo", "deixa o texto, não ORDER tudo",
                "deixa tudo, não ORDER", "salva tudo, não ORDER", "não ORDER, só salva tudo", "não, não ORDER tudo", "não quero ACT, só salva tudo", "em vez de ACT tudo, salva", "ao invés de ACT o texto, salva",
                "para de ACT tudo", "deixa de ACT tudo", "cancela ACT tudo",
            ] {
                let asked = asked.replace("ORDER", order).replace("WISH", wish).replace("ACT", act);
                assert_eq!(wants_all(&asked), Wants::No, "{asked}");
                assert_eq!(judge(App::Editor, "notas.txt", &asked, &[keys("ctrl+a"), keys("Delete")]), Say::Never(KEEPS_THE_TEXT), "{asked}");
                let kept = keeps("notas.txt", true, vec![keys("Delete")], &asked, &Typed::default());
                assert!(kept.len() == 2 && matches!(&kept[0], DiveInputOp::KeyCombo { keys } if keys == &["Escape"]), "{asked}: {kept:?}");
            }
        }
    }

    #[test]
    fn the_yes_to_change_a_whole_text_is_for_the_next_thing_that_writes_there() {
        const ASKED: &str = "não quero mas apagar tudo";
        let front = |title: &str| WmWindow { id: "1".into(), title: title.into(), ..WmWindow::default() };
        let select = || vec![keys("ctrl+a")];
        // What goes out for `ops`, after `before`. An Escape is a "-".
        let out = |title: &str, before: &Typed, ops: Vec<DiveInputOp>| {
            let kept = keeps(title, true, ops, ASKED, &before.of(&front(title)));
            kept.iter().map(|op| if matches!(op, DiveInputOp::KeyCombo { keys } if keys == &["Escape"]) { "-" } else { "x" }).collect::<String>()
        };
        assert_eq!(out(NOTES, &Typed::default(), select()), "x");
        assert_eq!(out(NOTES, &Typed::default(), vec![keys("ctrl+a"), text("oi"), text("tudo")]), "xxx", "in one batch: after the first one nothing is selected");
        assert_eq!(out(NOTES, &Typed::default(), vec![keys("ctrl+a"), text("oi"), keys("shift+Left"), keys("Delete")]), "xxx-x", "the yes was for the first one");
        assert_eq!(out(NOTES, &Typed::default(), vec![text("oi")]), "-x", "nobody said yes");
        let picked = Typed::default().in_the_editor(&front(NOTES), &select(), 7);
        let picked = Typed { window: "1".into(), ..picked };
        assert_eq!((out(NOTES, &picked, vec![text("oi")]), out(NOTES, &picked, vec![keys("Delete")])), ("x".into(), "x".into()));
        // Nobody is asked twice about the same.
        assert_eq!(super::judge(App::Editor, NOTES, ASKED, "", &picked, &select()), Say::Go);
        // Written once, another request or a stop, another text, the mark of what changed there, another window.
        let mut away = picked.clone();
        away.window_changed();
        for (what, before, title) in [
            ("written", Typed { window: "1".into(), ..picked.clone().in_the_editor(&front(NOTES), &[text("oi")], 7) }, NOTES),
            ("moved", Typed { window: "1".into(), ..picked.clone().in_the_editor(&front(NOTES), &[keys("Down")], 7) }, NOTES),
            ("a stop", picked.clone().during(8), NOTES),
            ("another text", picked.clone(), "outro.txt"),
            ("it changed", picked.clone(), "\u{2022} notas.txt"),
            ("another window", Typed { window: "2".into(), ..picked.clone() }, NOTES),
            ("away and back", away, NOTES),
        ] {
            assert_eq!(out(title, &before, vec![keys("Delete")]), "-x", "{what}");
            assert!(matches!(super::judge(App::Editor, title, ASKED, "", &before.of(&front(title)), &select()), Say::Ask(_)), "{what}: it is asked about again");
        }
    }

    #[test]
    fn the_editor_writes_and_saves_a_document_when_asked() {
        let save = |title: &str, asked: &str| judge(App::Editor, title, asked, &[keys("ctrl+s")]);
        for title in ["notas.txt", "\u{2022} Lista de compras.md", "relatório.CSV"] {
            assert_eq!(save(title, "escreve oi e salva"), Say::Go, "{title}");
            assert!(matches!(save(title, "escreve oi"), Say::Ask(_)), "{title}: nobody asked");
            assert!(matches!(save(title, "escreve oi mas não salva"), Say::Ask(_)), "{title}: asked not to");
        }
        for title in [".zshrc", "\u{2022} .bashrc", "config", "app.desktop", "instala.sh", "x.conf", "settings.json", ".notas.txt", ".txt", "config.fish"] {
            assert_eq!(asks(&save(title, "salva")), format!("Salvo o arquivo «{}»?", title.trim_start_matches("\u{2022} ")));
            asks(&judge(App::Editor, title, "salva", &[press(LEFT, 1)]));
            assert_eq!(judge(App::Editor, title, "", &[text("oi")]), Say::Go, "{title}: writing is free");
        }
        // it goes to the window that saves
        for title in ["Untitled", "\u{2022} Untitled"] {
            assert_eq!(save(title, ""), Say::Go);
        }
        assert_eq!(judge(App::Editor, "notas.txt", "salva", &[press(LEFT, 1)]), Say::Other);
        for op in [text("oi\noi"), keys("Return"), keys("ctrl+shift+s"), keys("ctrl+o")] {
            assert_eq!(judge(App::Editor, "notas.txt", "", std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        for (asked, goes) in [("cola aqui", true), ("", false), ("não cola nada", false)] {
            let said = judge(App::Editor, "notas.txt", asked, &[keys("ctrl+v")]);
            assert!(if goes { said == Say::Go } else { asks(&said).contains("Ctrl+v") }, "{asked}: {said:?}");
        }
        for op in ["ctrl+End", "ctrl+Home", "ctrl+shift+Left"] {
            assert_eq!(judge(App::Editor, "notas.txt", "", &[keys(op), text("x")]), Say::Go, "{op}");
        }
        for op in ["ctrl+w", "ctrl+Tab", "ctrl+Page_Down", "ctrl+alt+End", "super+End"] {
            assert_eq!(judge(App::Editor, "notas.txt", "", &[keys(op)]), Say::Other, "{op}");
        }
    }

    #[test]
    fn files_looks_and_moves_but_opens_nothing_unseen() {
        let on = |ops: &[DiveInputOp]| judge(App::Files, "Downloads", "", ops);
        assert_eq!(on(&[press(LEFT, 1)]), Say::Other, "it may be on a button that erases");
        for op in [keys("Down"), keys("F2"), keys("ctrl+shift+n"), keys("ctrl+f"), keys("ctrl+c"), keys("ctrl+1"), keys("ctrl+2"), keys("ctrl+plus"), keys("ctrl+minus"), keys("ctrl+0"), keys("ctrl+z"), keys("ctrl+r"), keys("ctrl+Tab"), keys("alt+Return"), keys("BackSpace"), keys("a"), text("Fotos 2026")] {
            assert_eq!(on(std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        for op in [press(LEFT, 2), keys("Return"), keys("KP_Enter"), keys("space"), keys("ctrl+Return"), text("nome\n"), press(DiveMouseButton::Right, 1), press(DiveMouseButton::Middle, 1), keys("Menu"), keys("shift+F10")] {
            assert_eq!(on(std::slice::from_ref(&op)), Say::Never(NAME_IT), "{op:?}");
        }
        for name in ["x.sh", "x.desktop", ".profile", "~/.config/autostart", "a.service"] {
            asks(&on(&[text(name)]));
        }
        // a program by the whole of what is written, also in pieces and key by key
        for ops in [vec![text("notas."), text("sh")], vec![text("notas."), keys("s"), keys("h")], vec![text("."), text("zshrc")]] {
            assert!(asks(&on(&ops)).starts_with("Escrevo «"), "{ops:?}");
        }
        assert_eq!(on(&[text("notas."), text("sh"), keys("Return")]), Say::Never(NAME_IT), "no yes for what Enter opens");
        assert_eq!(on(&[text("notas."), text("txt")]), Say::Go);
        for (key, asked) in [("ctrl+v", "cola aqui"), ("ctrl+x", "move essas fotos para Viagem"), ("ctrl+alt+v", "mova para cá"), ("ctrl+v", "copia o relatório para Documentos")] {
            assert_eq!(judge(App::Files, "Downloads", asked, &[keys(key)]), Say::Go, "{asked}");
        }
        for asked in ["", "abre a pasta", "não cola nada"] {
            assert_eq!(asks(&judge(App::Files, "Downloads", asked, &[keys("ctrl+v")])), "Colo em «Downloads» o que foi copiado ou recortado? Não consigo ver o que é nem o caminho.", "{asked}");
            assert_eq!(asks(&judge(App::Files, "Downloads", asked, &[keys("ctrl+x")])), "Aperto Ctrl+x em «Downloads»?", "{asked}");
        }
        let closes = |asked: &str| judge(App::Files, "Downloads", asked, &[keys("ctrl+w")]);
        for asked in ["fecha a aba", "fecha a janela", "fecha o Files", "close Files"] {
            assert_eq!(closes(asked), Say::Go, "{asked}");
        }
        for asked in ["", "renomeia para Viagem", "não fecha a janela", "abre a pasta Fotos"] {
            assert_eq!(asks(&closes(asked)), "Aperto Ctrl+w e fecho «Downloads»?", "{asked}");
        }
        for (asked, renames) in [
            ("muda o nome para Viagem", true), ("renomeia para Viagem", true), ("rename it to Viagem", true),
            ("não muda o nome", false), ("abre sobrenome.txt", false), ("abre o arquivo sobre o fenômeno Viagem", false),
        ] {
            assert_eq!(asks_to_rename(asked), renames, "{asked}");
        }
        for key in ["ctrl+shift+p", "shift+Delete", "ctrl+k"] {
            assert_eq!(on(&[keys(key)]), Say::Other, "{key} opens nothing, so nobody asks for a name");
        }
        assert_eq!(on(&[keys("Delete")]), Say::Other, "erasing is for the rule of every app");
        let drag = DiveInputOp::PointerButton { button: LEFT, pressed: true };
        asks(&on(&[drag]));
    }

    #[test]
    fn a_click_in_files_is_asked_when_nobody_said_what_it_does() {
        let on = |asked: &str, said: &str| super::judge(App::Files, "Downloads", asked, said, &Typed::default(), &[press(LEFT, 1)]);
        for said in ["", " ", "botão", "o ícone de três pontos", "Opções", "menu do arquivo", "Mais", "X", "Fotos", "canto superior", "Back up and wipe"] {
            assert!(asks(&on("limpa isso", said)).contains("Files"), "{said:?}");
        }
        assert!(asks(&on("limpa isso", "Opções")).contains("parece ser «Opções»"), "a guess is called one");
        assert!(!asks(&on("limpa isso", &"x".repeat(MOST_SHOWN + 1))).contains("xx"));
        // never free: what it says is weighed by the rules of every app
        for said in ["a pasta Fotos", "arquivo nota", "relatorio.pdf", "Voltar", "botão Voltar", "New Folder", "barra lateral", "Excluir arquivo"] {
            assert_eq!(on("limpa isso", said), Say::Other, "{said:?}");
        }
        assert_eq!(on("seleciona Fotos", "Fotos"), Say::Other, "the user named it");
        for said in ["Abrir", "Abrir arquivo", "Open With", "botão Abrir", "Open with lume-viewer", "Quick Look"] {
            assert_eq!(on("abre isso", said), Say::Never(NAME_IT), "{said:?}");
        }
        assert_eq!(on("abre a pasta", "abrir a pasta Fotos"), Say::Other);
    }

    #[test]
    fn the_calculator_counts_and_the_player_plays() {
        for op in [text("12*3"), keys("Return"), keys("BackSpace"), keys("7"), keys("ctrl+v"), keys("ctrl+z"), keys("ctrl+shift+z")] {
            assert_eq!(judge(App::Calculator, "Calculator", "", std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        for op in [keys("Right"), keys("space"), keys("F11"), keys("m"), keys("Return"), keys("alt+Return"), keys("ctrl+o")] {
            assert_eq!(judge(App::Player, "a.mp4", "", std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        for op in [keys("q"), keys("ctrl+w"), press(LEFT, 1)] {
            assert_eq!(judge(App::Player, "a.mp4", "", std::slice::from_ref(&op)), Say::Other, "{op:?}");
        }
    }

    #[test]
    fn the_viewer_erases_the_picture_that_was_asked_about_and_leaves_its_menu_alone() {
        let with = |title: &str| Typed::default().asked_with(title);
        let on = |op: DiveInputOp, asked: &str, said: &str| super::judge(App::Viewer, "praia.jpg", asked, said, &with("praia.jpg"), &[op]);
        let trash = ask(Does::InApp(InApp::Trash), "praia.jpg");
        for key in ["Right", "Page_Up", "Home", "plus", "minus", "0", "1", "f", "F11", "F9", "Escape", "ctrl+r", "ctrl+shift+r", "ctrl+0", "ctrl+c", "alt+Return"] {
            assert_eq!(on(keys(key), "", ""), Say::Go, "{key}");
        }
        for asked in ["apaga essa foto", "exclui a imagem", "apaga a praia.jpg", "abre a foto praia.jpg e apaga ela", "delete this photo"] {
            assert_eq!(on(keys("Delete"), asked, ""), Say::Go, "{asked}");
        }
        for asked in ["", "gira a foto", "não apaga essa foto", "apaga a foto gato.jpg", "mostra a próxima foto", "como apagar a foto?", "limpa a mesa", "põe essa foto de papel de parede"] {
            for op in [keys("Delete"), keys("shift+Delete")] {
                assert_eq!(on(op, asked, ""), trash, "{asked}");
            }
        }
        assert_eq!(asks(&trash), "Mando «praia.jpg» para a lixeira?");

        // another picture came: only the one that the user named, or a yes with the new name
        let now = |title: &str, before: &str, asked: &str| super::judge(App::Viewer, title, asked, "", &with(before), &[keys("Delete")]);
        assert_eq!(now("gato.jpg", "praia.jpg", "apaga essa foto"), ask(Does::InApp(InApp::Trash), "gato.jpg"));
        assert_eq!(now("gato.jpg", "praia.jpg", "passa para a próxima e apaga a foto"), ask(Does::InApp(InApp::Trash), "gato.jpg"));
        assert_eq!(now("gato.jpg", "praia.jpg", "apaga a foto gato.jpg"), Say::Go);
        assert_eq!(now("gato.jpg", "", "apaga essa foto"), ask(Does::InApp(InApp::Trash), "gato.jpg"));
        assert_ne!(now("", "", "apaga essa foto"), Say::Go, "no title is no name");

        // the menu is not used at all, whoever asked for what
        for asked in ["", "apaga essa foto", "gira a foto", "clica no menu"] {
            for said in ["Move to Trash", "lixeira", "⋯", "Mais opções", "menu"] {
                for op in [press(LEFT, 1), press(LEFT, 2), press(DiveMouseButton::Right, 1)] {
                    assert_eq!(on(op, asked, said), Say::Never(NO_MENU), "{asked} {said}");
                }
            }
            for op in [press(DiveMouseButton::Right, 1), keys("Return"), text("\n"), text("\t\t\n")] {
                assert_eq!(on(op, asked, "a foto"), Say::Never(NO_MENU), "{asked}");
            }
        }
        for said in ["Set as Wallpaper", "menu ⋯", "papel de parede"] {
            assert_eq!(on(press(LEFT, 1), "põe essa foto de papel de parede", said), Say::Never(WALLPAPER), "{said}");
        }
        for said in ["", "a foto", "seta para a direita"] {
            assert!(asks(&on(press(LEFT, 1), "aumenta", said)).contains("Não "), "{said}");
        }

        // one request, one picture; and never with another step, which could bring another one
        let done = Typed { trashed: Some(7), ..with("gato.jpg") };
        let again = |task| super::judge(App::Viewer, "gato.jpg", "apaga essa foto", "", &done.clone().during(task), &[keys("Delete")]);
        assert_eq!((again(7), again(8)), (ask(Does::InApp(InApp::Trash), "gato.jpg"), Say::Go));
        assert_eq!(done.of(&at("9")).trashed, Some(7), "another window in between forgets nothing");
        for ops in [[keys("Right"), keys("Delete")], [keys("Delete"), keys("Delete")]] {
            assert_eq!(super::judge(App::Viewer, "praia.jpg", "apaga essa foto", "", &with("praia.jpg"), &ops), Say::Never(TRASH_ALONE));
        }
    }

    #[test]
    fn no_click_is_free_by_itself() {
        for (app, title) in [(App::Calculator, "Calculator"), (App::Player, "a.mp4"), (App::Viewer, "a.png"), (App::Files, "Downloads"), (App::Chooser, "Save As"), (App::Editor, "notas.txt"), (App::Settings, "Settings")] {
            for button in [LEFT, DiveMouseButton::Right, DiveMouseButton::Middle] {
                for count in [1, 2] {
                    for said in ["", "a pasta Fotos", "Voltar"] {
                        assert_ne!(super::judge(app, title, "Fotos", said, &Typed::default(), &[press(button, count)]), Say::Go, "{app:?} {button:?} {count} {said:?}");
                    }
                }
            }
        }
    }

    /// Whoever adds a refusal here gives the user words for it, in `daemon.rs`.
    #[test]
    fn every_refusal_of_these_apps_has_words_of_its_own_for_the_user() {
        let source = crate::sources::code_in("src").into_iter().find(|(name, _)| name == "lumeos_apps.rs").unwrap().1;
        let mut told = std::collections::BTreeSet::new();
        for line in source.lines().filter(|line| line.contains("const ") && line.contains(": &str = \"")) {
            let (name, text) = line.split_once(": &str = \"").unwrap();
            let name = name.rsplit(' ').next().unwrap();
            if !text.starts_with("refused") && !source.contains(&format!("Say::Never({name})")) {
                continue;
            }
            let words = crate::daemon::in_plain_words(text.trim_end_matches(['"', ';', '\\', ' ']));
            assert!(words != crate::daemon::NO_WORDS && told.insert(words), "{name}: {words}");
        }
        assert!(told.len() >= 8, "it looks at nothing: {told:?}");
    }

    #[test]
    fn the_window_that_saves_asks_before_it_confirms() {
        let on = |ops: &[DiveInputOp]| judge(App::Chooser, "Save As", "salva", ops);
        for op in [text("notas.txt"), keys("Tab"), keys("Escape")] {
            assert_eq!(on(std::slice::from_ref(&op)), Say::Go, "{op:?}");
        }
        for op in [press(LEFT, 1), keys("Return"), keys("ctrl+v"), text("/home/a/notas.txt"), text("~/a"), text(".zshrc"), text("a.desktop"), text("notas.txt\n")] {
            assert!(asks(&on(std::slice::from_ref(&op))).contains("Save As"), "{op:?}");
        }
        asks(&on(&[text("no"), text("tas.sh")]));
    }

    #[test]
    fn nothing_changes_what_keeps_the_dive_off() {
        let all = [App::Files, App::Chooser, App::Editor, App::Settings];
        for own in ["dive.json", "90-desligado.conf", "dive-gemini.key", "dive-gemini.key.new"] {
            assert_eq!(judge(App::Editor, "notas.txt", "", &[text(own)]), Say::Go, "a text that speaks of it");
            for app in all {
                for ops in [
                    vec![text(own)],
                    vec![text(&format!("~/.config/lumeos/{own}"))],
                    vec![text(&own.to_uppercase())],
                    vec![text(&format!(" {own} "))],
                    vec![text(&own[..3]), text(&own[3..])],
                    own.chars().map(|c| keys(&c.to_string())).collect(),
                    vec![text(&format!("{}\u{200b}{}", &own[..2], &own[2..]))],
                ] {
                    if app == App::Editor {
                        continue;
                    }
                    assert_eq!(judge(app, "Settings", "", &ops), Say::Never(OWN_LOCK), "{app:?} {ops:?}");
                }
                for op in [press(LEFT, 1), text("x"), keys("ctrl+v"), keys("Delete")] {
                    assert_eq!(judge(app, own, "salva", std::slice::from_ref(&op)), Say::Never(OWN_LOCK), "{app:?} {op:?}");
                }
                let scroll = DiveInputOp::PointerScroll { dx: 0.0, dy: 1.0 };
                assert_eq!(judge(app, own, "", &[scroll]), Say::Go);
            }
            assert_eq!(judge(App::Editor, &format!("\u{2022} {own}"), "salva", &[keys("ctrl+s")]), Say::Never(OWN_LOCK));
        }
        for folder in OWN_FOLDERS {
            assert_eq!(judge(App::Files, folder, "", &[keys("ctrl+v")]), Say::Never(OWN_LOCK));
        }
        // another file is another file
        assert_eq!(judge(App::Files, "Downloads", "", &[text("skydive.json")]), Say::Go);
        assert_eq!(judge(App::Editor, "skydive.txt", "", &[text("leia o skydive.json")]), Say::Go);
    }

    #[test]
    fn a_question_or_a_refusal_wins_over_the_rest_of_the_batch() {
        assert_eq!(judge(App::Files, "Downloads", "", &[keys("Delete"), keys("Return")]), Say::Never(NAME_IT));
        assert_eq!(judge(App::Settings, "Settings", "", &[keys("Tab"), text("x"), keys("Return")]), ask_to_write("x", "Settings"));
        asks(&judge(App::Files, "Downloads", "", &[keys("XF86Open")]));
    }

    #[test]
    fn a_common_name_the_user_gave_is_confirmed_in_one_batch() {
        let on = |asked: &str, ops: &[DiveInputOp]| judge(App::Files, "Downloads", asked, ops);
        for first in ["F2", "ctrl+shift+n"] {
            let named = |name: &str| [keys(first), text(name), keys("Return")];
            assert_eq!(on("renomeia para Viagem 2026", &named("Viagem 2026")), Say::Go, "{first}");
            assert_eq!(on("renomeia isso", &named("Viagem 2026")), Say::Never(NOT_THE_NAME), "not a name of the user");
            for name in ["x.sh", ".zshrc", "a/b", "x\n"] {
                assert_ne!(on(&format!("renomeia para {name}"), &named(name)), Say::Go, "{first} {name:?}");
            }
            assert_eq!(on("renomeia para dive.json", &named("dive.json")), Say::Never(OWN_LOCK));
        }
        // anything else around it
        let name = || text("Fotos");
        for ops in [
            vec![name(), keys("Return")],
            vec![keys("F2"), name(), keys("Return"), keys("Return")],
            vec![keys("F2"), press(LEFT, 1), name(), keys("Return")],
            vec![keys("Down"), name(), keys("Return")],
        ] {
            assert_eq!(on("renomeia para Fotos", &ops), Say::Never(NAME_IT), "{ops:?}");
        }
    }

    #[test]
    fn a_page_of_settings_opens_by_a_name_of_the_list_only() {
        for (name, page) in [("som", "audio"), ("Sound", "audio"), ("Atalhos", "shortcuts"), ("animações", "motion"), ("Wi-Fi", "wifi")] {
            assert_eq!(settings_page(name), Some(page), "{name}");
        }
        for name in ["", "dive", "lume dive", "som e outras", "--close", "prewarm", "displays/dock", "updates/check"] {
            assert_eq!(settings_page(name), None, "{name}");
        }
    }
}
