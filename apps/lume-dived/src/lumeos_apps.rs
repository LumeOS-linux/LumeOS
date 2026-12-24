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
        Some(match crate::daemon::app_of_lumeos(front)? {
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
    match judge(App::of(front)?, &front.title, asked, said, &before.of(front), ops) {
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
/// The file that was to come to the front of the editor is not there, as its title says.
pub(crate) const NOT_OPEN: &str = "refused: the title of the editor is not the one of the file that was to open, and what is in front may be another text of the user. Nothing went there. A file that cannot be read never opens: look at the title again, and if it is still another, tell the user that the file did not open. If the file is in front already, click on it by its name";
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
    match judge(App::of(front)?, &front.title, asked, said, &before.of(front), ops) {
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
        App::Editor => combo.goes_in_text() || combo.ctrl("a") || combo.ctrl("s") || is_the_shortcut_of(asked, &combo),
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
         [\"ctrl\",\"t\"] opens a new tab, [\"ctrl\",\"shift\",\"s\"] saves as.\n";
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
    /// The file that is to come to the front of the editor. It holds for whatever window that turns out to be.
    opens: Option<Opens>,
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
const TAB_PLACES: [&str; 22] = [
    "ao lado", "outra", "other", "seguinte", "proxima", "next", "anterior", "previous", "primeira", "first", "segunda", "second", "terceira", "third", "ultima", "last", "esquerda", "left", "direita", "right",
    "meio", "outro",
];

/// Whether it is a tab that the model tells by its place.
fn is_a_tab_beside(said: &str) -> bool {
    const TABS: [&str; 3] = ["aba", "tab", "guia"];
    let words: Vec<String> = words_of_button(said).into_iter().filter(|word| !TABS.contains(&word.as_str())).collect();
    has_word(said, &TABS) && TAB_PLACES.contains(&words.join(" ").as_str())
}

/// Whether this is known in the editor and is no file: its text, a field, a folder or a button. Whatever else is clicked on may
/// be a file that says nothing of it, as "README", see [`Typed::asks_for_a_file`].
fn is_no_file(said: &str) -> bool {
    is_known(said) || is_a_place_of_the_text(said)
}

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
    // Whether it did is told by the title, see [`Opens`].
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

/// Whether `said` begins as a piece of the text, whatever else it says: "a palavra erro", "o parágrafo sobre custos". Not with the
/// ending of a file, nor in a list of them.
fn is_a_piece_of_text(said: &str) -> bool {
    const PIECES: [&str; 11] = ["palavra", "word", "linha", "line", "paragrafo", "paragraph", "trecho", "passage", "excerpt", "frase", "sentence"];
    // Of its menu: "Word Wrap", "Line Numbers".
    const OF_A_BUTTON: [&str; 6] = ["wrap", "numbers", "numeros", "highlight", "atual", "current"];
    let begins = words_of_button(said).first().is_some_and(|word| PIECES.contains(&word.as_str()));
    begins && !said.contains('\u{d7}') && files_in(said).next().is_none() && !has_word(said, &LISTS) && !has_word(said, &OF_A_BUTTON)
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

/// What was asked to come to the front of the editor, which shows a notice and stays on the text of before when it cannot read a
/// file. Until the title tells that it came, nothing that changes a text goes out.
#[derive(Clone, PartialEq, Eq)]
struct Opens {
    task: u64,
    at: std::time::Instant,
    /// How long it may take to come.
    takes: std::time::Duration,
    what: Awaited,
    /// The title cannot tell: it was the same before, and that may be a file of another folder.
    doubt: bool,
    /// The title was the same before, but the file is one that the editor reads: it is there a moment later.
    settles: bool,
    /// The last click of the Dive there was the one on that file.
    clicked: bool,
    /// What was in front then.
    was: String,
    /// Nobody said that it is a file: neither the user, nor its ending, nor the word itself. A click in the text ends the wait.
    unsure: bool,
}

#[derive(Clone, PartialEq, Eq)]
enum Awaited {
    /// The file that the model said it clicks on, in its words.
    Said(String),
    /// Any of these names: a link has the one of its file too.
    Named(Vec<String>),
    /// Nobody knows which one: another than this.
    Other(String),
    /// Maybe none: a list or a window to choose from is open.
    Maybe,
}

/// How long what would change a text waits for the title: for a file that is opened in the editor, and for one that a program
/// opens there. Nobody measured these. When the time is over it is refused, and never goes on.
const FILE_OPENS: std::time::Duration = std::time::Duration::from_secs(1);
pub(crate) const PROGRAM_OPENS: std::time::Duration = std::time::Duration::from_secs(3);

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

/// Whether the last of `ops` presses where the sidebar of the editor has its files, when it is open: that is not known.
fn is_in_the_sidebar(front: &WmWindow, ops: &[DiveInputOp]) -> bool {
    // The width of the sidebar, and less than the height of the bar with the first row, in `lume-edit` of 24/12/2026.
    const SIDE: (f64, f64) = (224.0, 40.0);
    crate::actions::press_point(ops).is_some_and(|(x, y)| {
        let (x, y) = (x - f64::from(front.x), y - f64::from(front.y));
        (0.0..SIDE.0).contains(&x) && (SIDE.1..f64::from(front.height)).contains(&y)
    })
}

impl Opens {
    fn left(&self) -> Option<std::time::Duration> {
        self.takes.checked_sub(self.at.elapsed()).filter(|left| !left.is_zero())
    }

    /// How long the text of before, of the same name, may still be the one in front.
    fn settling(&self, title: &str) -> Option<std::time::Duration> {
        let left = FILE_OPENS.checked_sub(self.at.elapsed()).filter(|left| !left.is_zero())?;
        (self.settles && self.is_there(title)).then_some(left)
    }

    /// Whether the text in front is the one that was to come, or none was.
    fn is_there(&self, title: &str) -> bool {
        let title = name_of(title);
        match &self.what {
            // A list may show it without its ending, or cut. Then only one that was not in front before can be it.
            Awaited::Said(said) => says_the_file(said, title) || title != self.was && says_a_part_of(said, title),
            Awaited::Named(names) => names.iter().any(|name| low(name) == low(title)),
            Awaited::Other(was) => title != was,
            Awaited::Maybe => true,
        }
    }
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
    !is_no_file(said) && !is_a_button(said)
}

fn is_a_button(said: &str) -> bool {
    closes(&around_files(said)) || has_word(said, &["botao", "button", "icone", "icon", "menu", "painel"])
}

fn closes(said: &str) -> bool {
    has_word(said, &["fechar", "fecha", "close", "x"]) || said.contains('\u{d7}')
}

/// Whether the user calls `said` a file in `asked`, without its ending: "abre README", "o arquivo plano de aula". In "troca erro
/// por acerto" the word is not one, and in "abre a tela cheia" it is a part of the program.
fn is_a_file_of_the_request(asked: &str, said: &str) -> bool {
    const OPENS: [&str; 10] = ["abre", "abra", "abrir", "open", "opens", "mostra", "mostre", "show", "edita", "edit"];
    const CALLED: [&str; 11] = ["arquivo", "file", "documento", "document", "nota", "note", "chamado", "chamada", "called", "named", "planilha"];
    const OF_THE_PROGRAM: [&str; 15] = [
        "tela", "screen", "barra", "bar", "janela", "window", "zoom", "ferramentas", "tools", "configuracoes", "settings", "preferencias", "preferences", "opcoes", "options",
    ];
    let words = |text: &str| -> Vec<String> {
        let parts = low(text);
        parts.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(String::from).collect()
    };
    let is = |list: &[&str], word: Option<&String>| word.is_some_and(|word| list.contains(&word.as_str()));
    let mut name: Vec<String> = words(said).into_iter().skip_while(|word| ["o", "a", "the", "item", "arquivo", "file"].contains(&word.as_str())).filter(|word| !LISTED.contains(&word.as_str())).collect();
    while name.last().is_some_and(|word| ["da", "do", "de", "of", "in"].contains(&word.as_str())) {
        name.pop();
    }
    // The step may give the same name twice.
    if let (one, true) = (name.len() / 2, name.len() % 2 == 0)
        && name[..one] == name[one..]
    {
        name.truncate(one);
    }
    // "A nota compras" is one, and "o final do texto" is not.
    let is_text = is_a_piece_of_text(said) || is_a_place_of_the_text(said) && !is(&CALLED, name.first());
    if name.is_empty() || is_text || is_known(said) || is_a_button(said) || has_word(said, &OF_THE_PROGRAM) {
        return false;
    }
    let asked = words(asked);
    (0..asked.len()).filter(|at| asked[*at..].starts_with(&name)).any(|at| {
        let before: Vec<&String> = asked[..at].iter().rev().skip_while(|word| ["o", "a", "the", "um", "uma", "meu", "minha", "my"].contains(&word.as_str())).collect();
        is(&CALLED, before.first().copied()) || is(&OPENS, before.first().copied())
    })
}

/// The same, by an ending or by the word itself.
fn says_a_file(said: &str) -> bool {
    let around = around_files(said);
    let words = words_of_button(said);
    let called = words.len() > 1 && words[0] == "arquivo" && words[1..] != ["novo"];
    !closes(&around) && !said.contains('\u{d7}') && !has_word(&around, &["titulo", "title"]) && (files_in(said).next().is_some() || called)
}

/// Whether it is the text that they mean, and not a file in a list: "o texto de notas.txt".
fn means_the_text(said: &str) -> bool {
    let around = around_files(said);
    let listed = has_word(&around, &["lateral", "sidebar", "barra", "lista", "list", "recente", "recentes", "recent", "recents", "aba", "tab", "guia", "arquivo", "file"]);
    !listed && has_word(&around, &["texto", "text", "linha", "line", "area", "editor", "edicao", "corpo", "body", "conteudo", "content", "pagina", "page", "cursor"])
}

/// Whether `said` is of the file `name`, by the whole of it: "velhas notas.txt" is another than "notas.txt".
fn says_the_file(said: &str, name: &str) -> bool {
    const AROUND: [&str; 37] = [
        "arquivo", "file", "nota", "note", "documento", "document", "texto", "text", "nome", "name", "lateral", "barra", "sidebar", "side", "bar", "lista", "list", "recente", "recentes", "recent", "recents", "aba",
        "tab", "guia", "chamado", "named", "called", "em", "editor", "pasta", "folder", "dos", "das", "nos",
        "nas", "on", "from",
    ];
    let (said, name) = (low(said), low(name));
    if name.is_empty() {
        return false;
    }
    let of_a_name = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'));
    let mut rest = said.trim_end_matches('.');
    let (mut around, mut found) = (String::new(), false);
    while let Some(at) = rest.find(&name) {
        let (left, right) = (&rest[..at], &rest[at + name.len()..]);
        if of_a_name(left.chars().last()) || of_a_name(right.chars().next()) {
            return false;
        }
        (around, found, rest) = (format!("{around} {left}"), true, right);
    }
    let around = format!("{around} {rest}");
    found && (means_the_text(&said) || words_of_button(&around).iter().all(|word| AROUND.contains(&word.as_str())))
}

/// Whether `said` has the name of the file without its ending, or the beginning of it as a list cuts it: "relatorio-de-ve…".
fn says_a_part_of(said: &str, name: &str) -> bool {
    if files_in(said).next().is_some() {
        return false;
    }
    if let Some((begins, _)) = said.split_once('\u{2026}').or_else(|| said.split_once("...")) {
        let (begins, name) = (low(begins), low(name));
        let mut from = begins.char_indices().filter(|(at, _)| *at == 0 || begins[..*at].ends_with(|c: char| !c.is_alphanumeric())).map(|(at, _)| &begins[at..]);
        return from.any(|begins| begins.chars().count() >= 4 && name.starts_with(begins));
    }
    name.rsplit_once('.').is_some_and(|(stem, _)| says_the_file(said, stem))
}

/// Whether `op` saves the text in front.
fn writes_the_file(op: &DiveInputOp, said: &str) -> bool {
    match op {
        DiveInputOp::PointerClick { .. } => !says_a_file(said) && has_word(said, &["save", "salvar", "salva", "gravar"]),
        _ => !goes_up(op) && Combo::of(op).is_some_and(|c| c.ctrl && c.key == "s"),
    }
}

/// Whether `op` cuts, or takes back what was done: something that was there goes.
fn takes_from_the_text(op: &DiveInputOp) -> bool {
    !goes_up(op) && Combo::of(op).is_some_and(|c| c.ctrl("x") || c.undoes())
}

/// Whether `op` changes, saves or closes the text in front, when that may be another than the one that was asked for. What only
/// moves there, looks for something or opens another one does not.
fn touches(op: &DiveInputOp, said: &str) -> bool {
    const PRESSED: [&str; 24] = [
        "save", "salvar", "salva", "gravar", "undo", "desfazer", "redo", "refazer", "cut", "recortar", "paste", "colar", "discard", "descartar", "reload", "recarregar", "replace", "substituir",
        "fechar", "fecha", "close", "x", "duplicar", "duplicate",
    ];
    // Not "c": what is copied would be of another file, and is pasted next.
    const WITH_CTRL: [&str; 15] = ["a", "f", "g", "h", "i", "l", "n", "o", "t", "0", "plus", "minus", "equal", "Page_Up", "Page_Down"];
    match op {
        DiveInputOp::TypeText { text } => !text.is_empty(),
        // "All" is the button that replaces every match.
        DiveInputOp::PointerClick { .. } => {
            let all = matches!(words_of_button(said).as_slice(), [all] if ["all", "todos", "todas"].contains(&all.as_str()));
            !says_a_file(said) && (all || has_word(said, &PRESSED) || said.contains('\u{d7}'))
        }
        DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => Combo::of(op).is_none_or(|c| {
            let moves = c.moves() && c.key != "Tab" || c.goes_in_text() || c.key.is_empty() || c.plain() && c.key.len() > 1 && c.key.starts_with('F');
            let goes = c.ctrl && !c.alt && !c.superkey && (WITH_CTRL.contains(&c.key) || c.key == "Tab") || c.brings_the_tab_of_a_number();
            !moves && !goes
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
    keeps(&to.title, focused, ops, asked, &before.of(to))
}

fn keeps(title: &str, focused: bool, ops: Vec<DiveInputOp>, asked: &str, before: &Typed) -> Vec<DiveInputOp> {
    let wants = wants_all(asked);
    if wants == Wants::Yes {
        return ops;
    }
    // Enter and space press a button of its question, which Escape would close.
    let asks = before.leaves.as_deref() == Some(title.trim());
    let presses = |op: &DiveInputOp| Combo::of(op).is_some_and(|c| matches!(c.key, "Return" | "KP_Enter" | "space"));
    let changes = orders(asked, &CHANGES);
    // "Recorta isso" is for what the user selected: an Escape would let go of it. What is cut can be pasted and undone.
    let cuts = |op: &DiveInputOp| asks_to_cut(asked) && Combo::of(op).is_some_and(|c| c.ctrl("x"));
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
        } else if agreed || !keyboard.in_text() || cuts(&op) {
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
        if self.window == front.id { self.clone() } else { Self { trashed: self.trashed, asked_with: self.asked_with.clone(), asked: self.asked.clone(), may_lose: self.may_lose, last: self.last, said: self.said.clone(), opens: self.opens.clone(), ..Self::default() } }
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

    /// The file that was clicked on, and that nobody knew for one, is in front: the editor gave the keyboard to its text.
    fn keyboard(&self, title: &str) -> Keyboard {
        let came = self.opens.as_ref().is_some_and(|opens| opens.clicked && opens.what != Awaited::Maybe && opens.is_there(title));
        self.keyboard.map(|(_, at)| at).filter(|at| *at != Keyboard::Unsure || !came).unwrap_or(Keyboard::Text)
    }

    /// Whether the click that `said` tells of is on a file, `at` being where the keyboard was: by its name, by the request, or by
    /// where it is, which is `in_a_list`. A button that is not known opens nothing.
    fn asks_for_a_file(&self, at: Keyboard, in_a_list: bool) -> bool {
        let said = &self.said;
        let listed = in_a_list || at == Keyboard::Recent || self.opens.as_ref().is_some_and(|opens| opens.what == Awaited::Maybe);
        names_a_file(said) || is_a_file_of_the_request(&self.asked, said) || listed && may_be_a_file(said)
    }

    /// Whether the keyboard is back in the text, after a button that gives it back. With another title the button closed a
    /// tab, or gave the file a name, and then it is not.
    fn is_back(&self, title: &str) -> bool {
        self.back.as_ref().is_some_and(|back| back.of == name_of(title) && !(back.saves && is_unsaved(title)))
    }

    /// Whether `op` clicks in the text, by the words of the model, where the file that is waited for may be none.
    fn lets_go(&self, op: &DiveInputOp) -> bool {
        let clicks = matches!(op, DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. }) && is_a_place_of_the_text(&self.said);
        clicks && self.opens.as_ref().is_some_and(|opens| opens.unsure)
    }

    /// What `op` is to bring to the front of the editor, pressed where the keyboard is `at`, and maybe `in_a_list` of files.
    fn awaits(&self, op: &DiveInputOp, at: Keyboard, title: &str, in_a_list: bool) -> Option<Awaited> {
        let (said, was) = (&self.said, name_of(title));
        // Another tab does not bring the file that is still to come.
        let waits = self.opens.as_ref().is_some_and(|opens| matches!(opens.what, Awaited::Said(_) | Awaited::Named(_)) && !opens.is_there(title));
        let new = || waits.then(|| Awaited::Named(vec!["Untitled".into()]));
        match op {
            DiveInputOp::PointerClick { button: DiveMouseButton::Left, .. } => {
                if self.asks_for_a_file(at, in_a_list) {
                    // A click in its text opens nothing.
                    return (!(means_the_text(said) && says_the_file(said, was))).then(|| Awaited::Said(said.clone()));
                }
                if is_a_tab_beside(said) {
                    return (!waits && was != "Untitled").then(|| Awaited::Other(was.into()));
                }
                match words_of_button(said).join(" ").as_str() {
                    "open copy" | "abrir copia" => Some(Awaited::Named(vec!["Untitled".into()])),
                    "browse files" | "browse" | "procurar arquivos" => Some(Awaited::Other(was.into())),
                    "open" | "abrir" | "open recent" | "abrir recente" | "abrir recentes" if !waits => Some(Awaited::Maybe),
                    "novo" | "nova" | "new" | "new tab" | "nova aba" | "aba nova" | "new file" | "novo arquivo" | "arquivo novo" | "novo documento" | "documento novo" | "novo texto" | "texto novo" | "nova nota" | "nota nova" => new(),
                    _ if after_button(said) == Some(Keyboard::NewTab) => new(),
                    _ => None,
                }
            }
            DiveInputOp::KeyCombo { .. } | DiveInputOp::KeySym { .. } if !goes_up(op) => {
                let combo = Combo::of(op)?;
                let reopens = combo.ctrl && combo.shift && !combo.alt && !combo.superkey && combo.key == "t";
                let picks = at == Keyboard::Recent && combo.plain() && matches!(combo.key, "Return" | "KP_Enter");
                // On the last tab, and with only one, these go nowhere. Two tabs with no file have the same title.
                let beside = combo.brings_a_tab() && !combo.ctrl("t") || combo.ctrl("Page_Down") || combo.brings_the_tab_of_a_number();
                if combo.ctrl("t") {
                    new()
                } else {
                    (combo.ctrl("o") || reopens || picks || beside && !waits && was != "Untitled").then(|| Awaited::Other(was.into()))
                }
            }
            _ => None,
        }
    }

    /// Whether nothing of `ops` changes another text than the one that was asked for. In the batch that opens one nobody knows yet.
    fn may_change(&self, title: &str, ops: &[DiveInputOp]) -> bool {
        let mut waits = self.opens.as_ref().is_some_and(|opens| !opens.is_there(title));
        let mut keyboard = self.keyboard(title);
        ops.iter().all(|op| {
            // The words that find the file in the list of the recent ones.
            let looks = keyboard == Keyboard::Recent && (matches!(op, DiveInputOp::TypeText { .. }) || Combo::of(op).is_some_and(|c| c.plain()));
            waits &= !self.lets_go(op);
            let fine = !waits || looks || !touches(op, &self.said);
            waits |= self.awaits(op, keyboard, title, false).is_some_and(|what| what != Awaited::Maybe);
            keyboard = keyboard.after(op, &self.said);
            fine
        })
    }

    /// How long the file that was asked for may still take to show in `front`, for what would change the text there.
    pub(crate) fn comes_in(&self, front: &WmWindow, ops: &[DiveInputOp], said: &str) -> Option<std::time::Duration> {
        if is_editor(front) { self.comes_under(&front.title, ops, said) } else { None }
    }

    fn comes_under(&self, title: &str, ops: &[DiveInputOp], said: &str) -> Option<std::time::Duration> {
        // What is selected before it comes is of the text of before.
        if ops.iter().any(|op| touches(op, said) || selects_all(op)) { self.still_comes(title) } else { None }
    }

    /// Whether a file was clicked on, and another is in front.
    fn is_without_its_file(&self, title: &str) -> bool {
        self.opens.as_ref().is_some_and(|opens| matches!(opens.what, Awaited::Said(_)) && !opens.is_there(title))
    }

    /// Whether what is in front may be of another folder than the file that was asked for.
    fn doubts(&self, title: &str) -> bool {
        self.opens.as_ref().is_some_and(|opens| opens.doubt && opens.is_there(title))
    }

    pub(crate) fn still_comes(&self, title: &str) -> Option<std::time::Duration> {
        let opens = self.opens.as_ref()?;
        if opens.is_there(title) { opens.settling(title) } else { opens.left() }
    }

    /// A program opened a file in the editor for `task`, by one of these `names`. With none it opens a new text where the editor
    /// is open already, and else the ones of before. `there` are the titles that the editor has now. `reads`: the file was looked
    /// at, and the editor does open it.
    pub(crate) fn opening(mut self, task: u64, names: Vec<String>, there: &[&str], reads: bool) -> Self {
        let new = names.is_empty();
        // What the editor had before may come back with it. After a file that did not come, only a new text is no surprise.
        if new && there.is_empty() && self.opens.is_none() {
            return self;
        }
        let what = Awaited::Named(if new { vec!["Untitled".into()] } else { names });
        let opens = Opens { task, at: std::time::Instant::now(), takes: PROGRAM_OPENS, what, doubt: false, settles: false, clicked: false, was: String::new(), unsure: false };
        let same = !new && there.iter().any(|title| opens.is_there(title));
        self.opens = Some(Opens { doubt: same && !reads, settles: same && reads, ..opens });
        self
    }

    /// The file called `name` did not open for `task`, and nothing is on its way.
    pub(crate) fn did_not_open(self, task: u64, name: String, there: &[&str]) -> Self {
        let mut typed = self.opening(task, vec![name], there, false);
        typed.opens.iter_mut().for_each(|opens| opens.takes = std::time::Duration::ZERO);
        typed
    }

    /// What was done in the window that chooses a file for another program.
    fn in_the_chooser(mut self, ops: &[DiveInputOp]) -> Self {
        let Some(opens) = self.opens.take() else { return self };
        let cancels = |op: &DiveInputOp| match op {
            DiveInputOp::PointerClick { .. } => has_word(&self.said, &["cancel", "cancelar"]),
            _ => !goes_up(op) && Combo::of(op).is_some_and(|c| c.plain() && c.key == "Escape"),
        };
        if ops.iter().any(cancels) && matches!(opens.what, Awaited::Other(_) | Awaited::Maybe) {
            return self;
        }
        // The path that is written, or the file that is clicked on.
        let written = self.text.rsplit('/').next().filter(|name| files_in(name).next().is_some()).map(|name| Awaited::Named(vec![name.into()]));
        let clicked = ops.iter().any(clicks) && names_a_file(&self.said);
        let what = if clicked { Some(Awaited::Said(self.said.clone())) } else { written }.unwrap_or_else(|| opens.what.clone());
        self.opens = Some(Opens { what, at: std::time::Instant::now(), ..opens });
        self
    }

    /// Whether the last thing that the Dive did here was to select all of this text.
    fn has_all(&self, title: &str) -> bool {
        self.whole.as_ref().is_some_and(|(_, of)| of == title.trim())
    }

    fn selected(&self, title: &str) -> Selected {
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
        self.opens = self.opens.filter(|opens| opens.task == task);
        self
    }

    /// What only the editor needs to be told of `ops`.
    fn in_the_editor(mut self, front: &WmWindow, ops: &[DiveInputOp], task: u64) -> Self {
        self = self.during(task);
        // The editor may be asking already. The button that saves is then the one of its question, which closes the tab, and the
        // next one may have the same name.
        let asked = self.leaves.as_deref() == Some(front.title.trim());
        self.leaves = leaves_with(front, ops, self.leaves);
        let at = |from: Keyboard, ops: &[DiveInputOp]| ops.iter().fold(from, |at, op| at.after(op, &self.said));
        let from = self.keyboard(&front.title);
        // What was to come is there: from here on the user, or the request, may go to another.
        let mut opens = self.opens.clone().filter(|opens| opens.doubt || opens.what == Awaited::Maybe || !opens.is_there(&front.title) || opens.settling(&front.title).is_some());
        for (n, op) in ops.iter().enumerate() {
            opens = opens.filter(|_| !self.lets_go(op)).map(|opens| Opens { clicked: opens.clicked && !clicks(op), ..opens });
            if let Some(what) = self.awaits(op, at(from, &ops[..n]), &front.title, is_in_the_sidebar(front, &ops[..=n])) {
                // A click on that same name proves nothing more.
                let doubted = opens.as_ref().is_some_and(|opens| opens.doubt && opens.is_there(&front.title));
                let settles = opens.as_ref().is_some_and(|opens| opens.settling(&front.title).is_some());
                // One that is sure and did not come is still waited for after a click on another that is not.
                let sure = opens.is_some_and(|opens| !opens.unsure && opens.what != Awaited::Maybe && !opens.is_there(&front.title));
                let unsure = matches!(what, Awaited::Said(_)) && !sure && !says_a_file(&self.said) && !is_a_file_of_the_request(&self.asked, &self.said);
                let now = Opens { task, at: std::time::Instant::now(), takes: FILE_OPENS, what, doubt: false, settles: false, clicked: false, was: String::new(), unsure: false };
                let same = now.is_there(&front.title);
                opens = Some(Opens { doubt: doubted && same, settles: settles && same, clicked: clicks(op), was: name_of(&front.title).into(), unsure, ..now });
            }
        }
        // Nothing that began or ended in a field is a piece of the text.
        let in_text = (0..=ops.len()).all(|n| at(from, &ops[..n]).in_text()) && !ops.iter().any(|op| clicks_beside(op, &self.said));
        let to = at(from, ops);
        self.piece = self.piece_after(&front.title, ops, task).filter(|_| in_text);
        self.keyboard = Some((task, to));
        self.opens = opens;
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
        if App::of(front) == Some(App::Chooser) {
            now = now.in_the_chooser(ops);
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
    let wants = if app == App::Editor { wants_all(asked) } else { Wants::No };
    let asks_first = wants == Wants::Unsure && ops.iter().any(selects_all) && !before.has_all(title);
    if asks_first && !ops.iter().all(only_writes) {
        // The yes would be for the rest too.
        return Say::Never(KEEPS_THE_TEXT);
    }
    if app == App::Editor && ops.iter().any(selects_all) && wants == Wants::No {
        // The editor selects a little after the key, when what comes next in the batch may be there already.
        if ops.iter().any(writes_over) || !orders(asked, &["seleciona", "selecione", "selecionar", "select", "copia", "copie", "copiar", "copy"]) {
            return Say::Never(KEEPS_THE_TEXT);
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
                Keyboard::Unsure if changes_the_text(op) && !answers => return Say::Never(if before.is_without_its_file(title) { NOT_OPEN } else { WHICH_FIELD }),
                // With this title there is no file and no text to lose. With any other it may be the one that zooms, whose
                // menu takes the Escape that would let go of what is selected.
                Keyboard::NewTab if title != "Untitled" && changes_the_text(op) && !answers => return Say::Never(WHICH_FIELD),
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
    if app == App::Editor && !before.clone().pointing_at(said).may_change(title, ops) {
        return Say::Never(NOT_OPEN);
    }
    if app == App::Editor && before.doubts(title) && ops.iter().any(|op| writes_the_file(op, said) || takes_from_the_text(op) || wants != Wants::No && (selects_all(op) || touches(op, said))) {
        return Say::Never(SAME_NAME);
    }
    if asks_first {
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
    let all = ops.iter().map(|op| match app {
        App::Settings => settings(op, &typed),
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

/// Whether the user asked for files to go somewhere: a cut and a paste are a part of that.
/// Whether `asked` tells to do what `combo` does in the editor. Not in "não recorta", nor for what the model finds of use.
fn is_the_shortcut_of(asked: &str, combo: &Combo) -> bool {
    let has = |list: &[&str]| orders(asked, list);
    let saves_as = || {
        let (asked, says) = (low(asked), |word: &&str, list: &[&str]| list.contains(word));
        let words: Vec<&str> = asked.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        // "Salva como", "salva o arquivo como".
        words.iter().enumerate().any(|(at, word)| {
            let next = &words[at + 1..words.len().min(at + 5)];
            says(word, &["salva", "salve", "salvar", "save", "grava", "grave", "gravar"]) && next.iter().any(|word| says(word, &["como", "as"]))
        }) && asks_to_save(&asked)
    };
    match combo {
        _ if combo.ctrl("x") => asks_to_cut(asked),
        _ if combo.ctrl("c") => has(&["copia", "copie", "copiar", "copy", "duplica", "duplique", "duplicar", "duplicate"]),
        _ if combo.ctrl("v") => has(&["cola", "cole", "colar", "paste"]),
        _ if combo.ctrl("z") => has(&["desfaz", "desfaca", "desfazer", "undo"]),
        _ if combo.ctrl("f") => has(&["procura", "procure", "procurar", "busca", "busque", "buscar", "pesquisa", "pesquise", "pesquisar", "localiza", "localize", "localizar", "acha", "ache", "achar", "encontra", "encontre", "encontrar", "find", "search"]),
        _ if combo.ctrl("t") => {
            let new = has(&["nova", "novas", "new", "uma", "mais", "another"]) && has(&["aba", "abas", "tab", "tabs", "guia", "guias"]);
            new && has(&["abre", "abra", "abrir", "cria", "crie", "criar", "open", "create", "add"])
        }
        _ => combo.ctrl && combo.shift && !combo.alt && !combo.superkey && combo.key == "s" && saves_as(),
    }
}

fn asks_to_cut(asked: &str) -> bool {
    orders(asked, &["recorta", "recorte", "recortar", "cut"])
}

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

/// A name, or a path, that a session, a shell or a click runs.
fn starts_by_itself(text: &str) -> bool {
    const ENDS: [&str; 14] =
        ["sh", "bash", "zsh", "fish", "desktop", "service", "timer", "path", "socket", "conf", "py", "appimage", "run", "exe"];
    let text = low(text);
    let name = text.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    name.starts_with('.') || text.contains("/.") || name.rsplit_once('.').is_some_and(|(_, end)| ENDS.contains(&end))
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
fn shown(text: &str) -> String {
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
            assert_eq!(on(&ops), Say::Never(NOT_OPEN), "{ops:?}: nobody knows yet whether another file came");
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
        for asked in ["recorta isso", "recorta essa palavra", "cut this"] {
            assert_eq!(sent(asked, &[&["ctrl+x"]]), ["ctrl+x"], "{asked}");
        }
        assert_eq!(sent("recorta a última palavra", &[&["ctrl+End"], &["ctrl+shift+Left"], &["ctrl+x"]]), ["ctrl+End", "-", "ctrl+shift+Left", "ctrl+x"]);
        for asked in ["não recorta isso", "arruma isso", "apaga isso"] {
            assert_eq!(sent(asked, &[&["ctrl+x"]]), ["-", "ctrl+x"], "{asked}");
        }
        assert_eq!(sent("recorta isso e escreve oi", &[&["'oi"]]), ["-", "'oi"], "only the cut");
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
        for begins in [("o campo Go to Line", [click()]), ("", [keys("ctrl+i")])] {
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
            for tab in ["ctrl+t", "ctrl+w"] {
                assert_eq!(run("escreve oi", &[(place, &[click()]), ("", &[keys(tab)]), ("", &[oi()])]).unwrap(), format!("click {tab} - 'oi"), "{place}, {tab}");
            }
            // These bring the tab beside, and with the title of before none came.
            for tab in ["ctrl+Tab", "ctrl+shift+Tab", "ctrl+Page_Up"] {
                assert_eq!(run("escreve oi", &[(place, &[click()]), ("", &[keys(tab)]), ("", &[oi()])]), Err(NOT_OPEN), "{place}, {tab}");
            }
        }
        // These give the keyboard back to the text, by the code of the editor, with what was selected there.
        for place in [
            "Novo", "o botão Novo", "New Tab", "New Tab New Tab", "Nova aba", "a aba notas.txt", "notas.txt", "o × da aba", "fechar a aba", "Done", "Cancel", "OK", "Reload", "Ignorar",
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

    /// A file that cannot be read never comes to the front, and the text that is there is another one of the user.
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
        let step = |before: Typed, title: &str, said: &str, ops: &[DiveInputOp]| step_for(ASKED, before, title, said, ops);
        let run_for = |asked: &str, batches: &[(&str, &str, &[DiveInputOp])]| {
            let begins = Typed { window: "1".into(), ..Typed::default() };
            batches.iter().try_fold(begins, |before, (title, said, ops)| step_for(asked, before, title, said, ops)).map(drop)
        };
        let run = |begins: &Typed, batches: &[(&str, &str, &[DiveInputOp])]| batches.iter().try_fold(begins.clone(), |before, (title, said, ops)| step(before, title, said, ops)).map(drop);
        let fresh = || Typed { window: "1".into(), ..Typed::default() };
        let on = [press(LEFT, 1)];
        let changes = || [text("oi"), keys("Delete"), keys("Return"), keys("Tab"), keys("ctrl+v"), keys("ctrl+x"), keys("ctrl+z"), keys("ctrl+y"), keys("ctrl+s"), keys("ctrl+w"), keys("alt+Up")];
        for file in ["dados.csv", "o arquivo dados.csv", "dados.csv na lateral", "a aba dados.csv", "«dados.csv» dos recentes", "dados.csv dados.csv", "o texto de dados.csv", "o arquivo dados"] {
            let there = if file.contains(".csv") { "dados.csv" } else { "dados" };
            for change in changes() {
                let change = std::slice::from_ref(&change);
                // The case of the laudo: the other file is still in front.
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "", &[keys("ctrl+a")]), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: all of it, {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "o texto", &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: a click in the other text, {change:?}");
                assert_eq!(run(&fresh(), &[(NOTES, file, &[press(LEFT, 1), change[0].clone()])]), Err(NOT_OPEN), "{file}: in one batch, {change:?}");
                // It came, and it was there all along.
                for title in [there.to_string(), format!("\u{2022} {there}")] {
                    assert_eq!(run(&fresh(), &[(NOTES, file, &on), (&title, "", change)]), Ok(()), "{file}: {change:?}");
                    assert_eq!(run(&fresh(), &[(&title, file, &on), (&title, "", change)]), Ok(()), "{file}, in front already: {change:?}");
                }
                // Then the request goes on in another one.
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (there, "", &[text("oi")]), (NOTES, "", change)]), Ok(()), "{file}, and then another: {change:?}");
            }
            for save in ["Save", "o botão Salvar", "Desfazer", "Colar", "Fechar", "o × da aba"] {
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, save, &on)]), Err(NOT_OPEN), "{file}: {save}");
            }
            // To look, to read the notice and to try another way.
            for (said, goes) in [("OK", press(LEFT, 1)), ("Open", press(LEFT, 1)), ("notas.txt", press(LEFT, 1)), ("", keys("Down")), ("", keys("Escape")), ("", keys("ctrl+o")), ("", keys("ctrl+Tab"))] {
                assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, said, &[goes])]), Ok(()), "{file}: {said}");
            }
            // The user may want the one of before, by its name.
            assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "notas.txt", &on), (NOTES, "", &[text("oi")])]), Ok(()), "{file}");
            assert_eq!(run(&fresh(), &[(NOTES, file, &on), (NOTES, "", &[keys("ctrl+Tab")]), ("contas.txt", "", &[text("oi")])]), Err(NOT_OPEN), "{file}: another tab is not that file");
        }
        // A file that says nothing of it: the request calls it so.
        for (asks, file) in [
            ("abre README", "README"), ("abre o Makefile", "o item Makefile"), ("abre o arquivo LICENSE", "LICENSE LICENSE"), ("abre o meu plano de aula", "plano de aula"), ("mostra a nota compras", "a nota compras"),
            ("abre README", "README da barra lateral"),
        ] {
            let there = ["README", "Makefile", "LICENSE", "plano de aula", "compras"].into_iter().find(|name| file.contains(name)).unwrap();
            let asked = format!("{asks}, apaga tudo, escreve oi e salva");
            for change in changes() {
                let change = std::slice::from_ref(&change);
                assert_eq!(run_for(&asked, &[(NOTES, file, &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: {change:?}");
                assert_eq!(run_for(&asked, &[(NOTES, file, &on), (NOTES, "o texto", &on), (NOTES, "", change)]), Err(NOT_OPEN), "{file}: a click in the other text, {change:?}");
                assert_eq!(run_for(&asked, &[(NOTES, file, &on), (there, "", change), (there, "", change)]), Ok(()), "{file}: {change:?}");
            }
        }
        // Or it is where the files are: by the words, by the list that is open or by the place in the window.
        let (side, page) = ([DiveInputOp::PointerClick { x: Some(100.0), y: Some(60.0), button: LEFT, count: 1 }], [DiveInputOp::PointerClick { x: Some(600.0), y: Some(60.0), button: LEFT, count: 1 }]);
        let oi = [text("oi")];
        let lists: [(&str, &[(&str, &str, &[DiveInputOp])]); 6] = [
            ("README", &[(NOTES, "README na lateral", &on)]), ("README", &[(NOTES, "a aba README", &on)]), ("LICENSE", &[(NOTES, "LICENSE dos recentes", &on)]), ("README", &[(NOTES, "README", &side)]),
            ("README", &[(NOTES, "Open", &on), (NOTES, "README", &page)]), ("README", &[(NOTES, "Open", &on), (NOTES, "Search documents", &on), (NOTES, "README", &page)]),
        ];
        for (there, clicks) in lists {
            let then = |title: &str| run_for("abre o leia-me e escreve oi", &[clicks, &[(title, "", &oi[..])]].concat());
            assert_eq!((then(NOTES), then(there)), (Err(NOT_OPEN), Ok(())), "{there}: {}", clicks.last().unwrap().1);
        }
        // A click in the text ends the wait for one that nobody called a file, and no other.
        for (said, goes) in [("README", Ok(())), ("README na lateral", Ok(())), ("dados.csv", Err(NOT_OPEN)), ("o arquivo dados", Err(NOT_OPEN)), ("leia-me", Err(NOT_OPEN))] {
            let run = |batches: &[(&str, &str, &[DiveInputOp])]| run_for("abre o leia-me e escreve oi", batches);
            for text in ["o texto", "a palavra erro", "o final do texto", "a área vazia"] {
                assert_eq!(run(&[(NOTES, said, &side), (NOTES, text, &page), (NOTES, "", &oi)]), goes, "{said}, {text}");
                assert_eq!(run(&[(NOTES, said, &side), (NOTES, text, &[page[0].clone(), oi[0].clone()])]), goes, "{said}, {text}: in one batch");
            }
            assert_eq!(run(&[(NOTES, "dados.csv", &side), (NOTES, said, &side), (NOTES, "o texto", &page), (NOTES, "", &oi)]), Err(NOT_OPEN), "{said}: the first one did not come either");
        }
        // A list may show the name without its ending, or cut. It is that file when it was not in front before.
        for (said, there) in [("dados", "dados.csv"), ("o item dados", "dados.csv"), ("relatorio-de-ve\u{2026}", "Relatório-de-vendas.txt"), ("ata da reu...", "ata da reunião.md")] {
            let then = |was: &str, title: &str| run_for("abre dados.csv e escreve oi", &[(was, said, &side), (title, "", &oi)]);
            assert_eq!((then(NOTES, there), then(NOTES, NOTES), then(there, there)), (Ok(()), Err(NOT_OPEN), Err(NOT_OPEN)), "{said}");
            assert_eq!(then(NOTES, "outra.csv"), Err(NOT_OPEN), "{said}");
        }
        // Nobody can tell two tabs with no file by the title, and there is nothing to wait for.
        for (said, tab) in [("", keys("ctrl+Tab")), ("", keys("ctrl+Page_Down")), ("a outra aba", press(LEFT, 1))] {
            assert_eq!(run_for("vai para a outra aba e escreve oi", &[("Untitled", said, std::slice::from_ref(&tab)), ("Untitled", "", &oi)]), Ok(()), "{tab:?}");
        }
        // A new text, after a file that did not come.
        for new in ["Novo", "Arquivo novo", "Novo arquivo", "Aba nova", "Documento novo"] {
            let then = |title: &str| run_for(ASKED, &[(NOTES, "dados.csv", &on), (NOTES, new, &on), (title, "", &oi)]);
            assert_eq!((then("Untitled"), then(NOTES)), (Ok(()), Err(NOT_OPEN)), "{new}");
            assert_eq!(run_for("abre um texto novo e escreve oi", &[(NOTES, new, &on), ("Untitled", "", &oi)]), Ok(()), "{new}");
        }
        let empty = fresh().did_not_open(7, "dados.csv".into(), &[]).opening(7, vec![], &[], false);
        assert_eq!((run(&empty, &[("Untitled", "", &oi)]), run(&empty, &[(NOTES, "", &oi)])), (Ok(()), Err(NOT_OPEN)), "the editor was opened with nothing, and may bring what it had");
        // The button that replaces every match changes the text as well.
        for all in ["All", "o botão All", "Todos"] {
            assert_eq!(run_for(ASKED, &[(NOTES, "dados.csv", &on), (NOTES, all, &on)]), Err(NOT_OPEN), "{all}");
        }
        // With another click in between nobody knows where the keyboard is, and a button that is not known brings no file.
        assert_eq!(run_for("escreve oi", &[(NOTES, "README", &side), ("README", "três pontos", &page), ("README", "", &oi)]), Err(WHICH_FIELD));
        for button in ["três pontos", "menu hambúrguer", "tela cheia", "barra de ferramentas", "Go", "Regular Expression", "Copiar tudo", "LF", "o botão README"] {
            assert_eq!(run_for("abre a tela cheia, abre o menu hambúrguer e escreve oi", &[(NOTES, button, &page), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{button}");
            assert_eq!(run_for("abre a tela cheia, abre o menu hambúrguer e escreve oi", &[(NOTES, button, &page), (NOTES, "o texto", &page), (NOTES, "", &oi)]), Ok(()), "{button}: and then in the text");
        }
        for tab in ["a aba ao lado", "a outra aba", "a próxima aba", "a aba da direita"] {
            assert_eq!(run(&fresh(), &[(NOTES, tab, &on), (NOTES, "", &[text("oi")])]), Err(NOT_OPEN), "{tab}");
            assert_eq!(run(&fresh(), &[(NOTES, tab, &on), ("contas.txt", "", &[text("oi")])]), Ok(()), "{tab}");
        }
        // Of another request, or of a name that only ends in the same.
        let asked = step(fresh(), NOTES, "dados.csv", &on).unwrap();
        assert!(asked.clone().during(8).opens.is_none() && asked.opens.is_some());
        for other in ["velhas notas.txt", "minhas-notas.txt", "docs/notas.txt", "notas.txt.bak"] {
            assert_eq!(run(&fresh(), &[(NOTES, other, &on), (NOTES, "", &[text("oi")])]), Err(NOT_OPEN), "{other}");
        }
        // The tab beside, the one of a number, the last one that closed and the window that opens files: some other file.
        for key in ["ctrl+Tab", "ctrl+shift+Tab", "ctrl+Page_Up", "ctrl+Page_Down", "alt+2", "ctrl+shift+t", "ctrl+o"] {
            assert_eq!(run(&fresh(), &[(NOTES, "", &[keys(key)]), (NOTES, "", &[text("oi")])]), Err(NOT_OPEN), "{key}");
            assert_eq!(run(&fresh(), &[(NOTES, "", &[keys(key)]), ("dados.csv", "", &[text("oi")])]), Ok(()), "{key}");
        }
        // The list of the recent ones: what finds the file goes in its field.
        let recent = |title: &str| run(&fresh(), &[(NOTES, "Open", &on), (NOTES, "Search documents", &on), (NOTES, "", &[text("dados")]), (NOTES, "", &[keys("Return")]), (title, "", &[text("oi")])]);
        assert_eq!((recent(NOTES), recent("dados.csv")), (Err(NOT_OPEN), Ok(())));
        assert_eq!(run(&fresh(), &[(NOTES, "Open", &on), (NOTES, "o texto", &on), (NOTES, "", &[text("oi")])]), Ok(()), "nothing was chosen");
        // The window that chooses a file is of another program.
        let chosen = |ops: &[(&str, &[DiveInputOp])]| {
            let opens = step(fresh(), NOTES, "", &[keys("ctrl+o")]).unwrap();
            ops.iter().fold(opens, |before, (said, ops)| {
                let mut now = before.pointing_at(said);
                ops.iter().for_each(|op| if let DiveInputOp::TypeText { text } = op { now.text.push_str(text) });
                now.in_the_chooser(ops)
            })
        };
        let named = chosen(&[("", &[text("/home/eu/dados.csv")]), ("", &[keys("Return")])]);
        let clicked = chosen(&[("dados.csv", &on), ("Open", &on)]);
        for opens in [&named, &clicked] {
            assert_eq!(run(opens, &[(NOTES, "", &[text("oi")])]), Err(NOT_OPEN));
            assert_eq!(run(opens, &[("contas.txt", "", &[text("oi")])]), Err(NOT_OPEN));
            assert_eq!(run(opens, &[("dados.csv", "", &[text("oi")])]), Ok(()));
        }
        for gone in [chosen(&[("", &[keys("Escape")])]), chosen(&[("Cancelar", &on)])] {
            assert_eq!(run(&gone, &[(NOTES, "", &[text("oi")])]), Ok(()), "no file was chosen");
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
                assert_eq!(run(&opens, &[(NOTES, "", change)]), Err(NOT_OPEN), "{bin}: {change:?}");
                assert_eq!(run(&opens, &[("dados.csv", "", change)]), Ok(()), "{bin}: {change:?}");
            }
        }
        // With that name in front before, the title does not tell whether it opened: the text may be of another folder.
        for (there, doubt) in [(&["dados.csv"][..], true), (&["\u{2022} dados.csv"], true), (&[NOTES], false), (&[], false)] {
            let opens = fresh().opening(7, vec!["dados.csv".into()], there, false);
            for change in [keys("ctrl+a"), text("oi"), keys("Delete"), keys("ctrl+s")] {
                let change = std::slice::from_ref(&change);
                let goes = if doubt { Err(SAME_NAME) } else { Ok(()) };
                assert_eq!(run(&opens, &[("dados.csv", "", change)]), goes, "{there:?}: {change:?}");
                assert_eq!(run(&opens, &[("dados.csv", "", &[keys("Down")]), ("dados.csv", "dados.csv", &on), ("dados.csv", "", change)]), goes, "{there:?}, and a click on it: {change:?}");
                assert_eq!(run(&opens, &[(NOTES, "", change)]), if change[0] == keys("ctrl+a") { Ok(()) } else { Err(NOT_OPEN) }, "{there:?}: {change:?}");
            }
            for takes in ["ctrl+x", "ctrl+z"] {
                let says = super::judge(App::Editor, "dados.csv", "abre dados.csv, recorta isso e desfaz", "", &opens, &[keys(takes)]);
                assert_eq!(says, if doubt { Say::Never(SAME_NAME) } else { Say::Go }, "{there:?}: {takes}");
            }
            assert_eq!(run(&opens, &[("dados.csv", "Salvar", &on)]), if doubt { Err(SAME_NAME) } else { Ok(()) }, "{there:?}");
            // What changes nothing that was there still goes.
            let writes = |ops: &[DiveInputOp]| super::judge(App::Editor, "dados.csv", "abre dados.csv e escreve oi", "", &opens, ops);
            assert_eq!(writes(&[text("oi")]), Say::Go, "{there:?}");
        }
        // One that the editor reads does come: the user asked for it, and is obeyed as soon as it had the time to.
        for title in ["dados.csv", "\u{2022} dados.csv"] {
            let opens = fresh().opening(7, vec!["dados.csv".into()], &[title], true);
            for change in changes() {
                assert_eq!(run(&opens, &[(title, "", std::slice::from_ref(&change))]), Ok(()), "{change:?}");
            }
            let front = WmWindow { app_id: "org.lumeos.Edit".into(), title: title.into(), ..WmWindow::default() };
            let waits = |opens: &Typed, ops: &[DiveInputOp]| opens.comes_under(title, ops, "").is_some_and(|left| left <= FILE_OPENS);
            assert!(waits(&opens, &[text("oi")]) && waits(&opens, &[keys("ctrl+a")]) && !waits(&opens, &[keys("Down")]), "it may be the one of before");
            assert!(waits(&opens.clone().in_the_editor(&front, &[keys("Down")], 7), &[text("oi")]), "a key in between does not end the wait");
            let clicked = opens.clone().pointing_at("dados.csv").in_the_editor(&front, &on, 7);
            assert!(waits(&clicked, &[text("oi")]), "nor does a click on that name");
            let mut later = opens.clone();
            later.opens.as_mut().unwrap().at -= FILE_OPENS;
            assert!(!waits(&later, &[text("oi")]), "and it ends");
        }
        // One that did not open is not waited for, and nothing goes in its place.
        let gone = fresh().did_not_open(7, "dados.csv".into(), &[NOTES]);
        assert_eq!(gone.still_comes(NOTES), None);
        for change in changes() {
            assert_eq!(run(&gone, &[(NOTES, "", std::slice::from_ref(&change))]), Err(NOT_OPEN), "{change:?}");
        }
        assert_eq!(run(&fresh().did_not_open(7, "dados.csv".into(), &["dados.csv"]), &[("dados.csv", "", &[keys("ctrl+a")])]), Err(SAME_NAME));
        // The editor with no file: a new text where it is open, and the ones of before where it is not.
        assert_eq!(run(&fresh().opening(7, vec![], &[NOTES], false), &[(NOTES, "", &[text("oi")])]), Err(NOT_OPEN));
        assert_eq!(run(&fresh().opening(7, vec![], &[NOTES], false), &[("Untitled", "", &[text("oi")])]), Ok(()));
        assert_eq!(run(&fresh().opening(7, vec![], &[], false), &[(NOTES, "", &[text("oi")])]), Ok(()));
        assert_eq!(opened_in_the_editor("lume-edit", &[]), Some(vec![]));
        for (bin, given) in [("gio", args(&["launch", "/usr/share/applications/org.gnome.Loupe.desktop", "/x/a.png"])), ("lume-files", args(&["/x"])), ("firefox", vec![])] {
            assert_eq!(opened_in_the_editor(bin, &given), None, "{bin}");
        }
    }

    /// What people ask every day of the editor. A request of this table that was obeyed and is refused after a change is a fault of
    /// that change: no line goes from here to the other table without the word of the user.
    #[test]
    fn common_requests_in_the_editor_are_obeyed() {
        const DIRTY: &str = "\u{2022} notas.txt";
        const OFF: &str = "keyboard shortcuts are off";
        type Step<'a> = (&'a str, &'a str, &'a [DiveInputOp]);
        // The title in front, what the model calls the target, and what it does there. What the user reads if it is refused.
        let run = |asked: &str, steps: &[Step<'_>]| -> Result<(), &'static str> {
            let mut before = Typed::default();
            for (title, said, ops) in steps {
                let front = WmWindow { id: "1".into(), app_id: "org.lumeos.Edit".into(), title: (*title).into(), width: 1000, height: 800, ..WmWindow::default() };
                before = Typed { window: "1".into(), ..before }.during(7).asked(asked).pointing_at(said);
                // What `check_plan` turns down before any rule of here is asked.
                let off = |op: &DiveInputOp| matches!(op, DiveInputOp::KeyCombo { keys } if crate::actions::shortcut(keys).is_some() && !knows(App::Editor, keys, asked));
                if ops.iter().any(off) {
                    return Err(OFF);
                }
                let says = super::judge(App::Editor, title, asked, said, &before, ops);
                if let Say::Never(why) = says {
                    return Err(why);
                }
                assert!(!matches!(says, Say::Ask(_)), "{asked}: it asks at {said:?} {ops:?}");
                assert_eq!(before.comes_under(title, ops, said), None, "{asked}: it waits for nothing at {said:?} {ops:?}");
                let kept = keeps(title, true, ops.to_vec(), asked, &before);
                before = before.in_the_editor(&front, &kept, 7);
            }
            Ok(())
        };
        let at = |x: f64, count: u8| DiveInputOp::PointerClick { x: Some(x), y: Some(200.0), button: LEFT, count };
        let (page, twice, thrice, side) = ([at(600.0, 1)], [at(600.0, 2)], [at(600.0, 3)], [at(100.0, 1)]);
        let (oi, all, end, save, enter) = ([text("oi")], [keys("ctrl+a")], [keys("ctrl+End")], [keys("ctrl+s")], [keys("Return")]);
        let obeyed: &[(&str, &[Step<'_>])] = &[
            // A word, a line, a place of the text.
            ("troca a palavra erro por acerto", &[(NOTES, "a palavra erro", &twice), (NOTES, "", &[text("acerto")])]),
            ("troca a palavra erro por acerto", &[(NOTES, "palavra 'erro' no texto", &twice), (NOTES, "", &[text("acerto")])]),
            ("troca a palavra salvar por gravar", &[(NOTES, "a palavra salvar", &twice), (NOTES, "", &[text("gravar")])]),
            ("troca o trecho sobre custos", &[(NOTES, "o trecho sobre custos", &twice), (NOTES, "", &oi)]),
            ("change the word error", &[(NOTES, "the word error", &twice), (NOTES, "", &oi)]),
            ("escreve oi na linha 3", &[(NOTES, "linha 3", &page), (NOTES, "", &oi)]),
            ("escreve oi na terceira linha", &[(NOTES, "a terceira linha", &page), (NOTES, "", &oi)]),
            ("troca a linha 3 por oi", &[(NOTES, "linha 3", &thrice), (NOTES, "", &oi)]),
            ("vai para a linha 12 e escreve oi", &[(NOTES, "o campo Go to Line", &page), (NOTES, "", &[text("12")]), (NOTES, "", &enter), (NOTES, "", &oi)]),
            ("escreve oi no fim", &[(NOTES, "", &end), (NOTES, "", &oi)]),
            ("escreve oi no fim", &[(NOTES, "o final do texto", &page), (NOTES, "", &end), (NOTES, "", &oi)]),
            ("escreve oi no fim", &[(NOTES, "área em branco", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "área vazia do editor", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "conteúdo do arquivo", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "o texto do arquivo", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "o texto de notas.txt", &page), (NOTES, "", &oi)]),
            ("escreve oi depois do parágrafo sobre custos", &[(NOTES, "o parágrafo sobre custos", &page), (NOTES, "", &end), (NOTES, "", &oi)]),
            ("escreve oi depois de olá mundo", &[(NOTES, "texto 'olá mundo'", &page), (NOTES, "", &oi)]),
            ("write hi at the end", &[(NOTES, "end of the text", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "o começo da página", &side), (NOTES, "", &oi)]),
            // All of it, and saving.
            ("apaga tudo e escreve oi", &[(NOTES, "", &all), (NOTES, "", &oi)]),
            ("apaga tudo, escreve oi e salva", &[(NOTES, "o texto", &page), (NOTES, "", &all), (NOTES, "", &oi), (DIRTY, "", &save)]),
            ("escreve oi e salva", &[(NOTES, "", &oi), (DIRTY, "", &save), (NOTES, "", &oi)]),
            ("salva e escreve oi", &[(NOTES, "Save", &page), (NOTES, "", &oi)]),
            ("salva como relatorio.txt e escreve oi", &[(NOTES, "Salvar como", &page), ("relatorio.txt", "o texto", &page), ("relatorio.txt", "", &oi)]),
            ("desfaz e escreve oi", &[(NOTES, "Desfazer", &page), (NOTES, "", &oi)]),
            ("substitui erro por acerto", &[(NOTES, "o campo de busca", &page), (NOTES, "", &[text("erro")]), (NOTES, "o campo Replace", &page), (NOTES, "", &[text("acerto")]), (NOTES, "All", &page)]),
            ("procura erro", &[(NOTES, "Find", &page), (NOTES, "", &[text("erro")]), (NOTES, "", &enter)]),
            // A file that opens, and the one that is there.
            ("abre dados.csv e escreve oi", &[(NOTES, "dados.csv", &side), ("dados.csv", "", &oi)]),
            ("abre dados.csv, apaga tudo, escreve oi e salva", &[(NOTES, "dados.csv na lateral", &side), ("dados.csv", "", &all), ("dados.csv", "", &oi), ("\u{2022} dados.csv", "", &save)]),
            ("abre dados e escreve oi", &[(NOTES, "dados", &side), ("dados.csv", "", &oi)]),
            ("abre README e escreve oi", &[(NOTES, "README", &side), ("README", "", &oi)]),
            ("abre o leia-me e escreve oi", &[(NOTES, "README", &side), ("README", "", &oi), ("\u{2022} README", "", &oi)]),
            ("abre notas.txt, apaga tudo e escreve oi", &[(NOTES, "notas.txt", &side), (NOTES, "", &all), (NOTES, "", &oi)]),
            ("abre notas.txt e escreve oi", &[(DIRTY, "o texto", &page), (DIRTY, "", &oi)]),
            ("abre dados.csv dos recentes e escreve oi", &[(NOTES, "Open", &page), (NOTES, "Search documents", &page), (NOTES, "", &[text("dados")]), (NOTES, "", &enter), ("dados.csv", "", &oi)]),
            ("abre dados.csv e escreve oi", &[(NOTES, "Browse Files…", &page), ("dados.csv", "", &oi)]),
            // A new text, and two tabs.
            ("abre um texto novo e escreve oi", &[(NOTES, "Novo", &page), ("Untitled", "", &oi)]),
            ("abre um arquivo novo e escreve oi", &[(NOTES, "Arquivo novo", &page), ("Untitled", "", &oi)]),
            ("abre uma aba e escreve oi", &[(NOTES, "+", &page), ("Untitled", "", &oi), ("\u{2022} Untitled", "", &oi)]),
            ("vai para a aba contas.txt e escreve oi", &[(NOTES, "a aba contas.txt", &page), ("contas.txt", "", &oi)]),
            ("vai para a outra aba e escreve oi", &[(NOTES, "a outra aba", &page), ("contas.txt", "", &oi)]),
            ("vai para a outra aba e escreve oi", &[("Untitled", "a outra aba", &page), ("Untitled", "", &oi)]),
            // By the shortcut, where the request is for that.
            ("recorta isso", &[(NOTES, "", &[keys("ctrl+x")])]),
            ("recorta a última palavra e cola no começo", &[
                (NOTES, "", &end), (NOTES, "", &[keys("ctrl+shift+Left")]), (NOTES, "", &[keys("ctrl+x")]), (DIRTY, "", &[keys("ctrl+Home")]), (DIRTY, "", &[keys("ctrl+v")]),
            ]),
            ("copia tudo e cola na aba contas.txt", &[(NOTES, "", &all), (NOTES, "", &[keys("ctrl+c")]), (NOTES, "a aba contas.txt", &page), ("contas.txt", "", &[keys("ctrl+v")])]),
            ("cola aqui", &[(NOTES, "", &[keys("ctrl+v")])]),
            ("abre dados.csv e cola no fim", &[(NOTES, "dados.csv", &side), ("dados.csv", "", &end), ("dados.csv", "", &[keys("ctrl+v")])]),
            ("desfaz isso", &[(DIRTY, "", &[keys("ctrl+z")])]),
            ("undo that", &[(DIRTY, "", &[keys("ctrl+z")])]),
            ("procura erro", &[(NOTES, "", &[keys("ctrl+f")]), (NOTES, "", &[text("erro")]), (NOTES, "", &enter)]),
            ("abre uma aba e escreve oi", &[(NOTES, "", &[keys("ctrl+t")]), ("Untitled", "", &oi)]),
            ("abre uma nova aba", &[(NOTES, "", &[keys("ctrl+t")])]),
            ("salva o arquivo como relatorio.txt e escreve oi", &[(NOTES, "", &[keys("ctrl+shift+s")]), ("relatorio.txt", "", &oi)]),
            // A button that is not known, and then the text.
            ("coloca em tela cheia e escreve oi", &[(NOTES, "tela cheia", &page), (NOTES, "o texto", &page), (NOTES, "", &oi)]),
            ("abre o menu e escreve oi", &[(NOTES, "três pontos", &page), (NOTES, "", &[keys("Escape")]), (NOTES, "a linha 2", &page), (NOTES, "", &oi)]),
            ("escreve oi", &[(NOTES, "barra de ferramentas", &page), (NOTES, "o editor", &page), (NOTES, "", &oi)]),
        ];
        // And these are not, each for its reason.
        let refused: &[(&str, &[Step<'_>], &str)] = &[
            ("abre dados.csv e escreve oi", &[(NOTES, "dados.csv", &side), (NOTES, "", &oi)], NOT_OPEN),
            ("abre dados.csv e escreve oi", &[(NOTES, "dados.csv", &side), (NOTES, "o texto", &page), (NOTES, "", &oi)], NOT_OPEN),
            ("abre README e escreve oi", &[(NOTES, "README", &side), (NOTES, "", &oi)], NOT_OPEN),
            ("vai para a outra aba e escreve oi", &[(NOTES, "a outra aba", &page), (NOTES, "", &oi)], NOT_OPEN),
            ("escreve oi", &[(NOTES, "três pontos", &page), (NOTES, "", &oi)], WHICH_FIELD),
            // As it always was: the name alone does not say that it is in the text.
            ("troca a palavra erro por acerto", &[(NOTES, "erro", &twice), (NOTES, "", &[text("acerto")])], WHICH_FIELD),
            ("escreve oi", &[(NOTES, "", &all)], KEEPS_THE_TEXT),
            // What is pasted, cut, undone or copied is of the file that was asked for, and with the keyboard in its text.
            ("abre dados.csv e cola aqui", &[(NOTES, "dados.csv", &side), (NOTES, "", &[keys("ctrl+v")])], NOT_OPEN),
            ("abre dados.csv e cola aqui", &[(NOTES, "dados.csv", &side), (NOTES, "o texto", &page), (NOTES, "", &[keys("ctrl+v")])], NOT_OPEN),
            ("abre dados.csv e recorta a linha", &[(NOTES, "dados.csv", &side), (NOTES, "", &[keys("ctrl+x")])], NOT_OPEN),
            ("abre dados.csv e desfaz", &[(NOTES, "dados.csv", &side), (NOTES, "", &[keys("ctrl+z")])], NOT_OPEN),
            ("abre dados.csv e copia tudo", &[(NOTES, "dados.csv", &side), (NOTES, "", &[keys("ctrl+c")])], NOT_OPEN),
            ("abre o menu e cola", &[(NOTES, "três pontos", &page), (NOTES, "", &[keys("ctrl+v")])], WHICH_FIELD),
            ("abre o menu e recorta", &[(NOTES, "três pontos", &page), (NOTES, "", &[keys("ctrl+x")])], WHICH_FIELD),
            ("abre o menu e desfaz", &[(NOTES, "três pontos", &page), (NOTES, "", &[keys("ctrl+z")])], WHICH_FIELD),
            ("procura oi", &[(NOTES, "o campo Replace", &page), (NOTES, "", &oi), (NOTES, "", &enter)], REPLACES),
        ];
        let mut wrong = Vec::new();
        for (asked, steps) in obeyed {
            if let Err(why) = run(asked, steps) {
                wrong.push(format!("refused: {asked}, at {:?}: {why}", steps[0].1));
            }
        }
        assert!(wrong.is_empty(), "common requests that are not obeyed:\n{}", wrong.join("\n"));
        for (asked, steps, why) in refused {
            let last = steps.len() - 1;
            assert_eq!((run(asked, &steps[..last]), judged_at_the_end(asked, steps)), (Ok(()), Some(*why)), "{asked}");
        }
        // Shortcuts that the editor has and the Dive does not press, whatever the user says: the model hears it and clicks instead.
        for (asked, key) in [("vai para a outra aba", "ctrl+Tab"), ("vai para a linha 3", "ctrl+i"), ("abre um arquivo", "ctrl+o"), ("substitui erro por acerto", "ctrl+h"), ("seleciona até o fim da linha", "shift+End")] {
            assert_eq!(run(asked, &[(NOTES, "", &[keys(key)])]), Err(OFF), "{asked}: {key}");
        }
        // Nor the others where the user did not ask for that very thing.
        for key in ["ctrl+x", "ctrl+c", "ctrl+v", "ctrl+z", "ctrl+f", "ctrl+t", "ctrl+shift+s"] {
            for asked in ["", "arruma isso", "não recorta, não copia, não cola, não desfaz, não procura, não abre uma aba e não salva como outro", "vai para a outra aba e salva"] {
                assert_eq!(run(asked, &[(NOTES, "", &[keys(key)])]), Err(OFF), "{asked}: {key}");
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

    /// Why the last of `steps` is refused, without the wait that comes before it.
    fn judged_at_the_end(asked: &str, steps: &[(&str, &str, &[DiveInputOp])]) -> Option<&'static str> {
        let mut before = Typed::default();
        for (title, said, ops) in steps {
            let front = WmWindow { id: "1".into(), title: (*title).into(), width: 1000, height: 800, ..WmWindow::default() };
            before = Typed { window: "1".into(), ..before }.during(7).asked(asked).pointing_at(said);
            if let Say::Never(why) = super::judge(App::Editor, title, asked, said, &before, ops) {
                return Some(why);
            }
            let kept = keeps(title, true, ops.to_vec(), asked, &before);
            before = before.in_the_editor(&front, &kept, 7);
        }
        None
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
                assert_eq!(run(ASKED, &[pressed, (NOTES, "", &[keys(key)]), (NOTES, "", &oi)]), Err(NOT_OPEN), "{gives}, {key}: no other file came");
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
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "mais opções", &on), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{asked}");
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "+", &on), ("Untitled", "", &oi)]).unwrap(), "xcx", "{asked}");
            assert_eq!(run_for(asked, &[(NOTES, "", &copy), (NOTES, "", &oi)]).unwrap(), "xx", "{asked}");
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
            for between in ["ctrl+s", "ctrl+Tab", "Down"] {
                assert_eq!(run(&[(NOTES, plus, &on), (NOTES, "", &[keys(between)]), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{plus}, {between}: the menu may still be open");
            }
            assert_eq!(run(&[(NOTES, plus, &[press(LEFT, 1), text("oi")])]), Err(WHICH_FIELD), "{plus}: the title is the one of before");
            for menu in ["mais opções", "⋯", "More"] {
                assert_eq!(run(&[(NOTES, menu, &on), (NOTES, plus, &on), (NOTES, "", &oi)]), Err(WHICH_FIELD), "{menu}, {plus}");
                assert_eq!(run(&[("Untitled", menu, &on), ("Untitled", plus, &on), ("Untitled", "", &oi)]), Err(WHICH_FIELD), "{menu}, {plus}: nobody knows");
            }
        }
        assert_eq!(run(&[(NOTES, "+", &on), (NOTES, "o texto", &on), (NOTES, "", &oi)]).unwrap(), "cc-x");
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
