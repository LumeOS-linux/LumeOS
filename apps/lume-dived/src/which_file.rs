// SPDX-License-Identifier: GPL-3.0-or-later
//! Which file of the editor a request is about, in the words of the user and of nobody else.
//!
//! The editor tells nobody which file it could not open: it stays on the one of before, and what comes next would go there. So what
//! has to be in front is read in the request, never in what the model says that it clicks on. No list of words has an end: with a
//! verb that opens, what may be a file counts as one, and a part of the program does not.

use std::ops::Range;

use crate::named::low;

/// What is done to a text of the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Write,
    Erase,
    Paste,
    Copy,
    Cut,
    Undo,
    Save,
    Close,
}

impl Act {
    /// Whether the wrong file would lose something by it, so that a name that is only alike is not enough.
    pub(crate) fn needs_the_same_name(self) -> bool {
        matches!(self, Self::Erase | Self::Cut | Self::Save | Self::Close)
    }
}

/// What a request says of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum File {
    /// Its name. There are two where the words do not tell how long it is.
    Named(Vec<Name>),
    /// Another than the one in front.
    Other,
    /// One with nothing in it.
    New,
    /// The one that was in front when they asked.
    Start,
}

/// A name as people say it: without accents, articles and what parts its words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name {
    words: Vec<String>,
    end: Option<String>,
}

const ARTICLES: [&str; 20] = [
    "o", "a", "os", "as", "um", "uma", "the", "an", "meu", "minha", "meus", "minhas", "my", "nosso", "nossa", "nossos", "nossas", "seu", "sua", "our",
];

impl Name {
    /// Of a title too, whose mark of what is not saved is no part of it.
    pub(crate) fn of(text: &str) -> Option<Self> {
        const OF: [&str; 6] = ["de", "da", "do", "das", "dos", "of"];
        let text = low(text.trim().trim_start_matches('\u{2022}'));
        let is_an_end = |end: &str| end.len() <= 10 && end.chars().all(char::is_alphanumeric) && end.chars().any(char::is_alphabetic);
        let (stem, end) = match text.rsplit_once('.') {
            Some((stem, end)) if !stem.is_empty() && is_an_end(end) => (stem, Some(end.to_string())),
            _ => (text.as_str(), None),
        };
        let all: Vec<String> = stem.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(String::from).collect();
        let told: Vec<String> = all.iter().filter(|word| !ARTICLES.contains(&word.as_str()) && !OF.contains(&word.as_str())).cloned().collect();
        // As people here call it.
        let words = if ["leia me", "leiame"].contains(&told.join(" ").as_str()) { vec!["readme".into()] } else if told.is_empty() { all } else { told };
        (!words.is_empty()).then_some(Self { words, end })
    }

    fn may_end_as(&self, title: &Self) -> bool {
        self.end.is_none() || self.end == title.end
    }

    /// Whether `title` is this name, and no other. The ending counts when it was said.
    pub(crate) fn is(&self, title: &Self) -> bool {
        self.words == title.words && self.may_end_as(title)
    }

    /// Whether `title` has all the words of this name.
    pub(crate) fn is_in(&self, title: &Self) -> bool {
        self.words.iter().all(|word| title.words.contains(word)) && self.may_end_as(title)
    }

    /// Whether the editor may open a file that ends so. One without an ending may be anything.
    pub(crate) fn ends_as_a_text(&self) -> bool {
        self.end.as_deref().is_some_and(|end| ENDS.contains(&end) || ["txt", "md", "log", "csv", "srt"].contains(&end))
    }

    pub(crate) fn has_end(&self) -> bool {
        self.end.is_some()
    }

    /// Whether `said`, which tells of more than a file, has the words of this name.
    fn is_said_in(&self, said: &str) -> bool {
        let said = low(said);
        let words: Vec<&str> = said.split(|c: char| !c.is_alphanumeric()).collect();
        self.words.iter().all(|word| words.contains(&word.as_str()))
    }
}

/// A word, or all that is in quotes.
struct Token {
    text: String,
    at: Range<usize>,
    quoted: bool,
    /// A comma or the end of a sentence comes after it.
    cut: bool,
    colon: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Open,
    /// To another tab, or back.
    Go,
    Back,
    Create,
    Write,
    /// One thing for another: "troca A por B".
    Change,
    /// The text for one that says the same.
    Rewrite,
    Erase,
    Paste,
    Copy,
    Cut,
    Move,
    Undo,
    Save,
    Close,
    Look,
}

impl Verb {
    fn of(word: &str) -> Option<Self> {
        const VERBS: [(Verb, &[&str]); 16] = [
            (Verb::Open, &["abre", "abra", "abrir", "abrindo", "open", "opens"]),
            (Verb::Go, &["vai", "va", "ir", "go", "mostra", "mostre", "mostrar", "show"]),
            (Verb::Back, &["volta", "volte", "voltar", "back", "return"]),
            (Verb::Create, &["cria", "crie", "criar", "create", "make"]),
            (Verb::Write, &[
                "escreve", "escreva", "escrever", "write", "type", "digita", "digite", "digitar", "poe", "ponha", "coloca", "coloque", "colocar", "bota", "bote", "botar", "adiciona", "adicione", "adicionar", "acrescenta",
                "acrescente", "acrescentar", "insere", "insira", "inserir", "insert", "add", "anota", "anote", "anotar", "put", "append",
            ]),
            (Verb::Change, &[
                "troca", "troque", "trocar", "substitui", "substitua", "substituir", "muda", "mude", "mudar", "altera", "altere", "alterar", "replace", "change", "renomeia", "renomeie", "renomear", "rename",
            ]),
            (Verb::Rewrite, &[
                "reescreve", "reescreva", "reescrever", "rewrite", "traduz", "traduza", "traduzir", "translate", "refaca", "corrige", "corrija", "corrigir", "correct", "fix", "resume", "resuma", "resumir",
                "edita", "edite", "editar", "edit",
            ]),
            (Verb::Erase, &[
                "apaga", "apague", "apagar", "deleta", "delete", "deletar", "exclui", "exclua", "excluir", "remove", "remova", "remover", "tira", "tire", "tirar", "limpa", "limpe", "limpar", "erase", "clear",
            ]),
            (Verb::Paste, &["cola", "cole", "colar", "paste"]),
            (Verb::Copy, &["copia", "copie", "copiar", "copy"]),
            (Verb::Cut, &["recorta", "recorte", "recortar", "cut"]),
            (Verb::Move, &["move", "mova", "mover", "transfere", "transfira", "transferir"]),
            (Verb::Undo, &["desfaz", "desfaca", "desfazer", "undo", "refaz", "refazer", "redo"]),
            (Verb::Save, &["salva", "salve", "salvar", "save", "grava", "grave", "gravar", "guarda", "guarde", "guardar"]),
            (Verb::Close, &["fecha", "feche", "fechar", "close"]),
            (Verb::Look, &["procura", "procure", "procurar", "busca", "busque", "buscar", "localiza", "localizar", "acha", "ache", "achar", "encontra", "encontrar", "search", "find", "seleciona", "selecione", "selecionar", "select"]),
        ];
        VERBS.iter().find(|(_, words)| words.contains(&word)).map(|(verb, _)| *verb)
    }

    fn acts(self) -> &'static [Act] {
        match self {
            Self::Open | Self::Go | Self::Back | Self::Create | Self::Look => &[],
            Self::Write => &[Act::Write],
            Self::Change | Self::Rewrite => &[Act::Write, Act::Erase],
            Self::Erase => &[Act::Erase],
            Self::Paste => &[Act::Paste],
            Self::Copy => &[Act::Copy],
            Self::Cut => &[Act::Cut],
            Self::Move => &[Act::Copy, Act::Cut, Act::Paste],
            Self::Undo => &[Act::Undo],
            Self::Save => &[Act::Save],
            Self::Close => &[Act::Close],
        }
    }
}

/// Somewhere that the request goes to, or something that it is about, that nobody here knows: maybe another file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stray {
    /// Where it stands among the words of the request.
    at: usize,
    /// What is left of it, without what only leads there.
    words: Vec<String>,
    /// They go there, and the next request may be about it.
    goes: bool,
    /// It may as well be more of what is written, looked for or copied: it stands in the way of losing all of a text, and not of saving.
    soft: bool,
    looks: bool,
}

impl Stray {
    /// Whether the text of the name `now` is it, the one in front having been `was`. Another title alone does not say so: that may be
    /// the wrong file. Where nothing is left of what they said, it is all that there is to go by.
    pub(crate) fn is_reached(&self, now: &str, was: Option<&str>) -> bool {
        let changed = was.is_none_or(|was| low(was) != low(now));
        let Some(name) = Name::of(now) else { return false };
        let tells = |word: &&String| {
            let word = word.as_str();
            !(LIGHT.contains(&word) || KINDS.contains(&word) || ALSO_KINDS.contains(&word) || OTHERS.contains(&word) || word.chars().all(|c| c.is_ascii_digit()))
        };
        let is_it = Name::of(&self.words.join(" ")).is_some_and(|said| said.is(&name));
        // "Lista de tarefas" is no list of "compras", and "compras" is.
        let is_a_kind = |word: &&String| OTHER_TEXTS.contains(&word.as_str()) || OF_MANY.contains(&word.as_str());
        let (kinds, own): (Vec<&String>, Vec<&String>) = self.words.iter().filter(tells).partition(is_a_kind);
        let has = |word: &&String| name.words.contains(*word);
        is_it || changed && (self.words.is_empty() || if own.is_empty() { kinds.iter().any(has) } else { own.iter().all(has) })
    }

    pub(crate) fn has_words(&self) -> bool {
        !self.words.is_empty()
    }
}

/// How a file stands in its part of the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// "Do dados.csv": what is copied comes from there.
    From,
    At,
    /// "No dados.csv, move o parágrafo para o fim": all of it is there.
    Both,
}

struct Part {
    /// In the request, up to where the next one begins.
    at: Range<usize>,
    acts: Vec<Act>,
    files: Vec<(Role, File)>,
    /// Where the names of them are in the request.
    names: Vec<Range<usize>>,
}

impl Part {
    fn without_names(&self, asked: &str) -> String {
        let (mut said, mut from) = (String::new(), self.at.start);
        for name in self.names.iter().filter(|name| name.start >= self.at.start) {
            let ends = asked[name.clone()].trim_end_matches(|c: char| !c.is_alphanumeric()).len() + name.start;
            said.push_str(&asked[from.max(self.at.start)..name.start.max(from)]);
            said.push_str(if low(&asked[name.clone()]).starts_with("em ") { "no arquivo" } else { "arquivo" });
            from = ends.max(from);
        }
        said + &asked[from..self.at.end]
    }
}

/// A request, read once.
pub(crate) struct Request {
    parts: Vec<Part>,
    /// It is about the file in front: "neste", "aqui".
    here: bool,
    /// It asks for another file, or another name for this one, without saying which.
    moves: bool,
    saves: bool,
    /// The names that it gives to a text: "salva como X".
    called: Vec<Name>,
    /// Which words say each file, and where each verb that does something stands, among all the words.
    cited: Vec<Range<usize>>,
    /// Something is taken from the last of these: "copia tudo de dados.csv", "pega tudo de dados.csv".
    taken: bool,
    /// Something is pasted "aqui", and a file is cited too.
    lands_here: bool,
    acts: Vec<(Act, usize)>,
    strays: Vec<Stray>,
}

const CONJUNCTIONS: [&str; 9] = ["e", "depois", "entao", "mas", "porem", "and", "then", "but", "ai"];
/// After these a file is not to be touched, and after "sem" it may be: "escreve oi sem apagar nada no dados.csv".
const NOT: [&str; 10] = ["nao", "nem", "nunca", "not", "never", "don't", "dont", "don\u{2019}t", "evita", "evite"];
const DENIES: [&str; 12] = ["nao", "nem", "sem", "nunca", "not", "never", "without", "don't", "dont", "don\u{2019}t", "evita", "evite"];
const FROM: [&str; 7] = ["de", "do", "da", "dos", "das", "of", "from"];
const TO: [&str; 9] = ["para", "pra", "pro", "por", "pelo", "pela", "to", "with", "by"];
const AT: [&str; 14] = ["em", "no", "na", "nos", "nas", "num", "numa", "in", "into", "on", "at", "ao", "dentro", "inside"];
/// What comes after these is a piece of the text.
const PIECES: [&str; 14] = ["palavra", "word", "palavras", "words", "frase", "sentence", "texto", "text", "expressao", "termo", "nome", "name", "trecho", "string"];
/// What a file is called, whatever its name.
const KINDS: [&str; 4] = ["arquivo", "file", "documento", "document"];
/// The same, but these are words of a text as well.
const ALSO_KINDS: [&str; 3] = ["nota", "note", "planilha"];
const TABS: [&str; 3] = ["aba", "tab", "guia"];
const OTHERS: [&str; 28] = [
    "outro", "outra", "other", "another", "seguinte", "proxima", "proximo", "next", "anterior", "previous", "segunda", "second", "terceira", "third", "primeira", "first", "ultima", "last", "lado", "beside", "direita",
    "right", "esquerda", "left", "primeiro", "segundo", "terceiro", "ultimo",
];
/// What a text has, or is made to be, besides [`PIECES`] and [`OF_THE_PROGRAM`]: who goes there, or looks for it, stays in the file in front.
const PLACES: [&str; 66] = [
    "fim", "final", "end", "comeco", "inicio", "start", "beginning", "topo", "top", "meio", "middle", "rodape", "cabecalho", "header", "conteudo",
    "content", "corpo", "body", "letra", "letras", "letter", "caractere", "cursor", "selecao", "selection", "secao", "section", "capitulo", "chapter",
    "item", "parte", "part", "resto", "rest", "linhas", "lines", "paragrafos", "paragraphs", "frases", "ponto", "virgula", "baixo", "cima", "embaixo",
    "abaixo", "acima", "negrito", "italico", "sublinhado", "maiusculas", "maiuscula", "minusculas", "minuscula", "alteracoes", "alteracao",
    "mudancas", "mudanca", "changes", "botao", "button", "icone", "icon", "erro", "erros", "error", "errors",
];
/// The same, of who saves, corrects, translates or puts something. Who goes there goes to another text: "o trabalho de português".
const WORKS: [&str; 11] = ["trabalho", "work", "progresso", "ordem", "ingles", "portugues", "espanhol", "frances", "italiano", "alemao", "english"];
/// These are of the program in [`OF_THE_PROGRAM`], and what is there is not the text in front.
const BEYOND: [&str; 12] = [
    "pasta", "folder", "site", "link", "navegador", "browser", "calculadora", "arquivos", "app", "aplicativo", "programa", "program",
];
/// How people speak to someone, which says nothing of what they want.
const VOICE: [&str; 81] = [
    "dive", "lume", "oi", "ola", "ei", "hey", "opa", "hi", "hello", "ok", "okay", "beleza", "blz", "ta", "certo", "pronto", "valeu", "obrigada",
    "thanks", "sim", "yes", "pode", "podia", "poderia", "consegue", "quero", "queria", "gostaria", "preciso", "precisa", "voce", "vc", "tu", "me",
    "te", "nos", "eu", "gente", "vamos", "vem", "ver", "vez", "so", "bom", "boa", "dia", "tarde", "noite", "rapido", "rapidinho", "direto", "mesmo",
    "ainda", "assim", "bem", "mais", "muito", "pouco", "tambem", "can", "could", "would", "you", "want", "need", "like", "i", "us", "let", "just",
    "up", "manda", "mande", "tenta", "tente", "perguntar", "confirmar", "avisar", "jeito", "hein", "ne",
];
/// To press on something, and no more than that.
const HANDS: [&str; 12] = [
    "clica", "clique", "clicar", "aperta", "aperte", "apertar", "toca", "toque", "tocar", "click", "press", "tap",
];
/// What comes after these is made by them.
const MAKES: [&str; 11] = [
    "faz", "faca", "fazer", "gera", "gere", "gerar", "monta", "monte", "montar", "do", "generate",
];
/// These are done to the text in front, whatever the rest of it says, but for [`OTHER_TEXTS`].
const FIXES: [&str; 48] = [
    "arruma", "arrume", "arrumar", "revisa", "revise", "revisar", "melhora", "melhore", "melhorar", "formata", "formate", "formatar", "ajusta",
    "ajuste", "ajustar", "organiza", "organize", "organizar", "ordena", "ordene", "ordenar", "continua", "continue", "continuar", "completa",
    "complete", "completar", "aumenta", "aumente", "aumentar", "diminui", "diminua", "diminuir", "centraliza", "centralize", "centralizar", "encurta",
    "encurte", "encurtar", "simplifica", "simplifique", "simplificar", "conta", "conte", "contar", "improve", "format", "review",
];
/// A text of its own, by what it is.
const OTHER_TEXTS: [&str; 29] = [
    "ata", "atas", "lista", "listas", "relatorio", "relatorios", "carta", "cartas", "contrato", "contratos", "roteiro", "roteiros", "receita",
    "receitas", "curriculo", "curriculos", "planilha", "diario", "agenda", "orcamento", "orcamentos", "proposta", "propostas", "minutes", "list",
    "report", "letter", "contract", "recipe",
];
/// The same, in the names of files: with another word beside it, it does not tell which one.
const OF_MANY: [&str; 3] = ["notas", "trabalho", "work"];
/// Words that many names have, and that tell none from another.
const LIGHT: [&str; 22] = [
    "ontem", "hoje", "amanha", "semana", "mes", "ano", "velho", "velha", "velhos", "velhas", "antigo", "antiga", "antigos", "antigas", "yesterday",
    "today", "old", "texto", "text", "grande", "pequeno", "pequena",
];
/// The one in front, when they are said of what comes after them.
const THIS: [&str; 13] = [
    "este", "esse", "esta", "essa", "neste", "nesse", "nesta", "nessa", "deste", "desse", "desta", "dessa", "this",
];
/// Someone points at it, with no name.
const THAT: [&str; 7] = [
    "isso", "isto", "ele", "ela", "aquilo", "it", "that",
];
const NEWS: [&str; 3] = ["novo", "nova", "new"];
const HERE: [&str; 16] = ["neste", "nesse", "nesta", "nessa", "deste", "desse", "desta", "dessa", "aqui", "here", "this", "atual", "current", "aberto", "aberta", "frente"];
/// The words that no name begins or goes on with.
const NO_NAME: [&str; 44] = [
    "todo", "toda", "tudo", "inteiro", "inteira", "completo", "whole", "entire", "all", "este", "esse", "esta", "essa", "que", "isso", "isto", "ele", "ela", "it", "that", "agora", "now", "please", "favor", "obrigado", "mim",
    "logo", "ja", "la", "ali", "com", "lateral", "sidebar", "recentes", "recente", "recent", "outro", "outra", "chamado", "chamada", "called", "named", "como", "as",
];
/// What the editor has, and what a text has, which nobody opens as a file.
const OF_THE_PROGRAM: [&str; 63] = [
    "aba", "abas", "tab", "tabs", "guia", "guias", "menu", "menus", "busca", "pesquisa", "search", "janela", "window", "editor", "configuracoes", "configuracao", "settings", "preferencias", "preferences", "opcoes", "options",
    "linha", "line", "paragrafo", "paragraph", "aspas", "parenteses", "parentese", "parentesis", "espaco", "space", "barra", "bar", "tela", "screen", "zoom", "painel", "panel", "ferramentas", "tools", "teclado", "keyboard", "app", "aplicativo",
    "programa", "program", "navegador", "browser", "site", "link", "pasta", "folder", "calculadora", "arquivos", "ajuda", "help", "palavra", "word", "trecho", "titulo", "title", "sidebar", "bloco",
];
/// Files that have no ending, and are known by that.
const WITHOUT_END: [&str; 13] = ["readme", "leia-me", "leiame", "license", "licence", "makefile", "dockerfile", "changelog", "contributing", "pkgbuild", "justfile", "gemfile", "vagrantfile"];
/// Besides the ones of `named.rs`, which are not only of texts.
const ENDS: [&str; 34] = [
    "text", "markdown", "rst", "adoc", "tsv", "tex", "bib", "vtt", "html", "htm", "css", "svg", "xml", "rs", "c", "h", "cpp", "java", "json", "toml", "yaml", "yml", "ini", "conf", "cfg", "py", "js", "ts", "go", "sh", "sql", "lua", "env", "desktop",
];
/// The ones that people say aloud, and that are no other word.
const SPOKEN: [&str; 18] = ["csv", "txt", "md", "pdf", "json", "html", "xml", "yaml", "toml", "docx", "xlsx", "css", "srt", "rtf", "tsv", "ini", "jpg", "png"];

fn ends_as_a_file(word: &str) -> bool {
    let end = word.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, end)| end);
    let elsewhere = word.contains('@') || word.contains("://") || word.starts_with("www.");
    !elsewhere && (crate::named::has_known_end(word) || end.is_some_and(|end| ENDS.contains(&end)))
}

fn tokens(asked: &str) -> Vec<Token> {
    let mut found: Vec<Token> = Vec::new();
    let mut from = 0;
    while let Some(c) = asked[from..].chars().next() {
        if c.is_whitespace() {
            if let (true, Some(last)) = (c == '\n', found.last_mut()) {
                last.cut = true;
            }
            from += c.len_utf8();
            continue;
        }
        let close = match c {
            '"' | '\'' | '`' => Some(c),
            '\u{201c}' => Some('\u{201d}'),
            '\u{2018}' => Some('\u{2019}'),
            '\u{ab}' => Some('\u{bb}'),
            _ => None,
        };
        let begins = from + c.len_utf8();
        // The one of "d'água" closes nothing.
        let ends = close.and_then(|close| {
            let after = |at: usize| asked[at + close.len_utf8()..].chars().next();
            asked[begins..].match_indices(close).map(|(at, _)| begins + at).find(|at| !after(*at).is_some_and(char::is_alphanumeric)).map(|at| (at, at + close.len_utf8()))
        });
        if let Some((ends, to)) = ends.filter(|(ends, _)| !asked[begins..*ends].trim().is_empty()) {
            found.push(Token { text: low(&asked[begins..ends]), at: from..to, quoted: true, cut: false, colon: false });
            from = to;
            continue;
        }
        let to = asked[from..].find(char::is_whitespace).map_or(asked.len(), |at| from + at);
        let word = &asked[from..to];
        let left = word.trim_start_matches(|c: char| !c.is_alphanumeric());
        let bare = left.trim_end_matches(|c: char| !c.is_alphanumeric());
        let after = &left[bare.len()..];
        let cut = after.contains([',', ';', ':', '!', '?']) || after.ends_with('.') && !after.ends_with("..");
        if !bare.is_empty() {
            // Of a path only the name shows.
            let name = if bare.contains("://") { bare } else { bare.rsplit('/').next().unwrap_or(bare) };
            found.push(Token { text: low(name), at: from..to, quoted: false, cut, colon: after.contains(':') });
        } else if let (true, Some(last)) = (word.contains([',', ';', ':', '!', '?', '.']) && !word.contains(".."), found.last_mut()) {
            (last.cut, last.colon) = (true, last.colon || word.contains(':'));
        }
        from = to;
    }
    found
}

impl Token {
    fn is(&self, list: &[&str]) -> bool {
        !self.quoted && list.contains(&self.text.as_str())
    }
}

/// The verb at `n`, when that word is one there: "a cola", "a palavra salvar" and "escreve salva" have none.
fn verb_at(words: &[Token], n: usize) -> Option<Verb> {
    let word = words.get(n).filter(|word| !word.quoted)?;
    let verb = Verb::of(&word.text)?;
    let before = n.checked_sub(1).map(|n| &words[n]);
    let is_a_name = before.is_some_and(|before| {
        !before.cut && (before.is(&PIECES) || before.is(&ARTICLES) && !(before.text == "a" && word.text.ends_with('r')) || Verb::of(&before.text) == Some(Verb::Write) && !before.quoted)
    });
    (!is_a_name).then_some(verb)
}

/// Whether what is at `n` is not wanted: "não abre", "sem salvar".
fn is_denied(words: &[Token], n: usize, list: &[&str]) -> bool {
    (n.saturating_sub(4)..n).rev().take_while(|at| !words[*at].cut && verb_at(words, *at).is_none()).any(|at| words[at].is(list))
}

/// Where each part begins: at a verb of its own, or where something is not wanted. What has no verb goes with what is before it.
fn parts_of(words: &[Token]) -> Vec<Range<usize>> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    let begins = |n: usize| {
        let conjunction = words[n].is(&CONJUNCTIONS) && !(words[n].text == "depois" && words.get(n + 1).is_some_and(|next| next.is(&FROM)));
        n == 0 || words[n - 1].cut || conjunction && !(words[n - 1].is(&CONJUNCTIONS))
    };
    let starts: Vec<usize> = (0..words.len()).filter(|n| begins(*n)).collect();
    for (at, start) in starts.iter().enumerate() {
        let piece = *start..starts.get(at + 1).copied().unwrap_or(words.len());
        let acts = |piece: &Range<usize>| piece.clone().any(|n| verb_at(words, n).is_some());
        let denied = words[piece.clone()].iter().find(|word| !word.is(&CONJUNCTIONS)).is_some_and(|word| word.is(&DENIES));
        // "Escreve: abre a porta" says what is written.
        let is_written = piece.start.checked_sub(1).is_some_and(|last| words[last].colon && verb_at(words, last) == Some(Verb::Write));
        match parts.last_mut() {
            Some(last) if is_written || !denied && (!acts(&piece) || !acts(last)) => last.end = piece.end,
            _ => parts.push(piece),
        }
    }
    parts
}

/// All that the request says and that is no file of `cited`, nothing done to a text and nothing known of the one in front or of the
/// program. No list of verbs or of names has an end, so each piece is taken apart until nothing is left of it, whatever its verb.
fn strays_of(words: &[Token], cited: &[Range<usize>]) -> Vec<Stray> {
    // "Apaga tudo neste arquivo": they say which one.
    let is_this = |n: usize| {
        let next = words.get(n + 1).filter(|_| !words[n].cut);
        words[n].is(&THIS) && !words[n].is(&["este", "esse", "esta", "essa"]) && next.is_none_or(|next| next.is(&KINDS) || next.is(&ALSO_KINDS) || is_of_the_text(next) || next.is(&CONJUNCTIONS) || next.is(&VOICE))
    };
    if (0..words.len()).any(is_this) {
        return Vec::new();
    }
    let mut strays = Vec::new();
    // What came last is done to the text: "escreve leite, pão e ovos".
    let mut in_text = false;
    let mut is_written = false;
    let mut from = 0;
    while from < words.len() {
        let verb = verb_at(words, from);
        let begins = |n: usize| words[n - 1].cut || words[n].is(&CONJUNCTIONS) && !words[n].is(&["ai"]) || verb_at(words, n).is_some();
        let to = (from + 1..words.len()).find(|n| begins(*n)).unwrap_or(words.len());
        let denied = match verb {
            Some(_) => is_denied(words, from, &DENIES),
            None => words[from..to].iter().find(|word| !is_small(word)).is_some_and(|word| word.is(&DENIES)),
        };
        let skips = std::mem::replace(&mut is_written, verb == Some(Verb::Write) && words[from].colon);
        let is_a_file = cited.iter().any(|file| file.start < to && from < file.end);
        if !(denied || skips || is_a_file) {
            // "Apaga tudo depois de ir para a lista de compras": there first.
            let first = (from.saturating_sub(3)..from).any(|n| words[n].is(&["depois", "after"]) && !words[n].cut && words.get(n + 1).is_some_and(|next| next.is(&FROM) || next.is(&["que"])));
            // "Apaga tudo, na lista de compras" says where only then. "Em seguida" says when.
            let first = first || verb.is_none() && leads(words, from..to).is_some_and(|word| word.is(&["na", "no", "nas", "nos"])) && matches!((0..from).rev().find_map(|n| verb_at(words, n)), Some(Verb::Erase | Verb::Change));
            strays.extend(stray_in(words, from..to, verb, in_text).map(|stray| Stray { at: if first { 0 } else { stray.at }, ..stray }));
        }
        in_text = match verb {
            None => in_text && !goes_by_a_verb(words, from..to),
            Some(verb) => !matches!(verb, Verb::Open | Verb::Go | Verb::Back | Verb::Look | Verb::Save | Verb::Close),
        };
        from = to;
    }
    strays
}

/// Whether a word leads somewhere, or is only how people speak.
fn is_small(word: &Token) -> bool {
    word.is(&ARTICLES) || word.is(&AT) || word.is(&TO) || word.is(&FROM) || word.is(&NEWS) || word.is(&HERE) || word.is(&NO_NAME) || word.is(&CONJUNCTIONS) || word.is(&VOICE) || word.is(&THAT)
}

fn is_of_the_text(word: &Token) -> bool {
    word.is(&OF_THE_PROGRAM) && !word.is(&BEYOND) || word.is(&PLACES) || word.is(&PIECES) || !word.quoted && word.text.chars().all(|c| c.is_ascii_digit())
}

/// The next word in `said` that is more than how people speak: "lá na", "aí a".
fn leads(words: &[Token], said: Range<usize>) -> Option<&Token> {
    let speaks = |word: &Token| word.is(&VOICE) || word.is(&["la", "ali", "ai", "aqui", "here", "logo", "ja", "agora", "now", "there"]);
    words[said].iter().find(|word| !speaks(*word))
}

/// The first word of a piece with no known verb, when that word may be one: "entra na lista", and not "a lista" or "lista de compras".
fn unknown_verb(words: &[Token], said: Range<usize>) -> Option<usize> {
    let first = said.clone().find(|n| !is_small(&words[*n]))?;
    let next = words.get(first + 1).filter(|_| first + 1 < said.end);
    let after_a_noun = first > said.start && (words[first - 1].is(&ARTICLES) || words[first - 1].is(&AT) || words[first - 1].is(&FROM) || words[first - 1].is(&TO));
    let is_led = next.is_some_and(|next| next.is(&ARTICLES) || next.is(&AT) || next.is(&TO));
    let known = is_of_the_text(&words[first]) || words[first].is(&WORKS) || words[first].is(&KINDS) || words[first].is(&ALSO_KINDS) || words[first].is(&OTHERS);
    (!(words[first].quoted || after_a_noun || next.is_some_and(|next| next.is(&["de", "of"])) || known && !is_led)).then_some(first)
}

/// "Entra na", "pula para a", with a verb that nobody knows here.
fn goes_by_a_verb(words: &[Token], said: Range<usize>) -> bool {
    unknown_verb(words, said.clone()).is_some_and(|verb| leads(words, verb + 1..said.end).is_some_and(|next| next.is(&AT) || next.is(&TO)))
}

/// What is left of `said` without what only leads there, and nothing where all of it is of the text in front or of the program: "o
/// começo", and not "o começo da lista de compras". `opens`: a text or a file is another one then. `goes`: so is "a outra". `works`:
/// the words of [`WORKS`] are of the text in front.
fn left_of(words: &[Token], said: Range<usize>, opens: bool, goes: bool, works: bool) -> Option<Vec<String>> {
    let mut left: Vec<String> = Vec::new();
    let (mut known, mut untold, mut leads) = (false, false, false);
    for n in said {
        let word = &words[n];
        if word.is(&DENIES) || word.is(&["editor", "bloco"]) || word.is(&PIECES) && !word.is(&PIECES[6..8]) {
            break;
        }
        if word.is(&AT) || word.is(&TO) || word.is(&FROM) {
            leads = true;
            continue;
        }
        if word.is(&KINDS) || word.is(&ALSO_KINDS) || word.is(&PIECES[6..8]) {
            (known, untold) = (known || !opens, untold || opens && !known);
        } else if word.is(&OTHERS) || word.is(&THAT) {
            untold |= !known && (goes && word.is(&OTHERS) || opens && word.is(&THAT));
            continue;
        } else if is_of_the_text(word) || works && word.is(&WORKS) {
            known = true;
        } else if is_small(word) {
            continue;
        } else if known && !leads && left.is_empty() {
            // "O parágrafo sobre custos", "no fim oi".
            break;
        } else {
            left.extend(word.text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(String::from));
        }
        leads = false;
    }
    (!left.is_empty() || untold && !known).then_some(left)
}

/// What is left of one piece of the request, `verb` being the known one that it begins with.
fn stray_in(words: &[Token], said: Range<usize>, verb: Option<Verb>, in_text: bool) -> Option<Stray> {
    const PUTS: [&str; 10] = ["poe", "ponha", "coloca", "coloque", "colocar", "bota", "bote", "botar", "put", "insere"];
    let (from, to) = (said.start, said.end);
    let stray = |at: usize, left: Option<Vec<String>>, goes: bool| left.map(|words| Stray { at, words, goes, soft: false, looks: false });
    let next = leads(words, from + 1..to);
    let is_this = |said: Range<usize>| words[said].iter().any(|word| word.is(&THIS));
    // "Corrige os erros", and not "corrige a ata de ontem". "Resume em uma lista" says what it is to be.
    let fixes = |at: usize| {
        let before = |n: usize| (at + 1..n).rev().find(|n| !words[*n].is(&ARTICLES)).map(|n| &words[n]);
        let other = (at + 1..to).find(|n| words[*n].is(&OTHER_TEXTS) && !before(*n).is_some_and(|word| word.is(&["em", "in", "into", "como", "as"])))?;
        let left = if is_this(at + 1..to) { None } else { left_of(words, at + 1..to, false, false, true).or_else(|| Some(vec![words[other].text.clone()])) };
        stray(at, left, false)
    };
    let Some(verb) = verb else {
        let Some(at) = unknown_verb(words, said.clone()) else {
            return stray(from, left_of(words, said, false, false, in_text), !in_text).map(|stray| Stray { soft: in_text, ..stray });
        };
        if words[at].is(&MAKES) {
            return None;
        }
        if words[at].is(&FIXES) {
            return fixes(at);
        }
        let goes = goes_by_a_verb(words, said) || words[at].is(&HANDS);
        let alone = !words[at].is(&HANDS) && !is_of_the_text(&words[at]) && words[at + 1..to].iter().all(is_small);
        let left = left_of(words, at + 1..to, true, goes, false);
        // "Compras, apaga tudo", and "formata o arquivo e salva" is of the one in front.
        let untold = left.as_ref().is_some_and(Vec::is_empty);
        let alone = left.is_none() && alone;
        let left = if alone { Some(vec![words[at].text.clone()]) } else { left };
        return stray(from, left, goes).map(|stray| Stray { soft: alone || !goes && (in_text || untold), ..stray });
    };
    match verb {
        Verb::Open => stray(from, left_of(words, from + 1..to, true, true, false), true),
        Verb::Go | Verb::Back => stray(from, left_of(words, from + 1..to, false, true, false), true),
        // "Põe na lista de compras" and "muda para a lista de compras" say nothing that is put or changed.
        Verb::Write if words[from].is(&PUTS) && next.is_some_and(|next| next.is(&AT)) => stray(from, left_of(words, from + 1..to, false, false, true), true),
        Verb::Change if next.is_some_and(|next| next.is(&["para", "pra", "pro", "to"])) => stray(from, left_of(words, from + 1..to, false, true, false), true),
        // "Apaga tudo pra mim na lista de compras". It says where, and that is asked before all of a text goes, and not a piece of it.
        Verb::Erase | Verb::Change if !is_this(from + 1..to) => {
            let to = (from + 1..to).find(|n| verb == Verb::Change && words[*n].is(&["por", "pelo", "pela", "with", "by"])).unwrap_or(to);
            let place = (from + 1..to).find(|n| words[*n].is(&AT) || words[*n].is(&FROM))?;
            stray(from, left_of(words, place..to, false, false, false), false).map(|stray| Stray { soft: true, ..stray })
        }
        Verb::Rewrite if words[from].is(&["edita", "edite", "editar", "edit"]) && !is_this(from + 1..to) => stray(from, left_of(words, from + 1..to, false, false, false), false),
        Verb::Rewrite => fixes(from),
        Verb::Look => {
            let picks = words[from].text.starts_with("sele");
            if next.is_some_and(|next| next.quoted) {
                return None;
            }
            let left = left_of(words, from + 1..to, !picks, false, false)?;
            // "Procura erro" is most likely about a word of the text.
            let bare = left.len() == 1 && next.is_some_and(|next| next.text == left[0]);
            Some(Stray { at: from, words: left, goes: !bare && !picks, soft: bare, looks: true })
        }
        Verb::Copy if !is_this(from + 1..to) => stray(from, left_of(words, from + 1..to, false, false, true), false).map(|stray| Stray { soft: true, ..stray }),
        // "Salva a lista de compras", and not what comes after it: "como X", "na pasta", "sem perguntar".
        Verb::Save | Verb::Close if !is_this(from + 1..to) => {
            let ends = |word: &Token| word.is(&AT) || word.is(&TO) || word.is(&["como", "com", "with", "que", "that"]) || word.is(&["as"]) && words[from].is(&["save"]);
            let to = (from + 1..to).find(|n| ends(&words[*n])).unwrap_or(to);
            stray(from, left_of(words, from + 1..to, false, false, true), false)
        }
        _ => None,
    }
}

/// The words of a name from `n` on, and where they end.
fn name_from(words: &[Token], n: usize, end: usize) -> (Vec<&str>, usize) {
    let begins = (n..end).find(|n| !words[*n].is(&ARTICLES)).unwrap_or(end);
    let mut name = Vec::new();
    let mut at = begins;
    while at < end && name.len() < 7 {
        let word = &words[at];
        if word.quoted {
            if name.is_empty() {
                (name, at) = (vec![word.text.as_str()], at + 1);
            }
            break;
        }
        let ends = |word: &Token| word.is(&NO_NAME) || word.is(&HERE) || word.is(&AT) || word.is(&TO) || word.is(&CONJUNCTIONS) || word.is(&DENIES);
        // "Dos recentes" says where it is.
        let of = word.is(&FROM);
        if ends(word) || of && words.get(at + 1).filter(|_| at + 1 < end).is_none_or(|next| ends(next) || next.is(&FROM)) || of && word.cut {
            break;
        }
        name.push(word.text.as_str());
        at += 1;
        if word.cut {
            break;
        }
    }
    (name, at)
}

/// What a part says of files.
struct Reader<'a> {
    words: &'a [Token],
    part: Range<usize>,
    /// The part that is written, after "escreve:".
    written: Range<usize>,
    /// Something is written, erased, saved or closed in the request: what it looks for and ends as a file is then one.
    loses: bool,
}

impl Reader<'_> {
    /// The word before `n` in this part, without articles.
    fn before(&self, n: usize) -> Option<usize> {
        (self.part.start..n).rev().find(|n| !self.words[*n].is(&ARTICLES))
    }

    /// The last verb before `n`.
    fn verb_before(&self, n: usize) -> Option<(usize, Verb)> {
        (self.part.start..n).rev().find_map(|n| verb_at(self.words, n).map(|verb| (n, verb)))
    }

    /// Whether what begins at `n` and ends before `end` is a file there, and not a text that is written, replaced or looked for.
    /// `cited` is whether there is one before it in the same part.
    fn is_cited(&self, n: usize, end: usize, cited: bool) -> Option<Role> {
        let verb = self.verb_before(n).map(|(_, verb)| verb);
        let named = |verb: Option<Verb>| match verb {
            Some(Verb::Look) if self.loses && self.words[n..end].iter().any(|word| !word.quoted && ends_as_a_file(&word.text)) => Some(Role::At),
            Some(Verb::Write | Verb::Change | Verb::Look) => cited.then_some(Role::At),
            // "Apaga dados.csv da lista": that is a word of a list.
            Some(Verb::Erase) => {
                let next = |n: usize| self.words.get(n).filter(|_| n < self.part.end);
                let in_text = next(end).is_some_and(|word| word.is(&FROM) || word.is(&AT)) && next(end + 1).is_some_and(|word| word.is(&["texto", "text", "lista", "list", "linha", "line"]));
                (!in_text).then_some(Role::From)
            }
            _ => Some(Role::From),
        };
        let Some(before) = self.before(n) else { return Some(Role::Both) };
        let word = &self.words[before];
        if word.quoted || word.cut || word.is(&CONJUNCTIONS) {
            return named(verb);
        }
        if word.is(&PIECES) || word.is(&["como", "as"]) {
            return None;
        }
        // "Troca A por B", and not "muda para dados.csv".
        if verb == Some(Verb::Change) && word.is(&TO) && !(word.is(&["para", "pra", "pro", "to"]) && self.before(before).is_some_and(|n| verb_at(self.words, n).is_some())) {
            return None;
        }
        if word.is(&FROM) {
            return Some(Role::From);
        }
        // "Escreve veja dados.csv" and "abre lá dados.csv" go by the verb.
        match verb {
            None | Some(Verb::Move | Verb::Cut) if word.is(&AT) => Some(Role::Both),
            _ if word.is(&AT) || word.is(&TO) => Some(Role::At),
            _ => named(verb),
        }
    }

    /// The names of a file whose last word is `last`: that one alone, and with the words before it, which may be of its name.
    fn names_until(&self, last: usize, end: &str) -> (usize, Vec<Name>) {
        const NEVER: [&str; 27] = [
            "fim", "final", "end", "comeco", "inicio", "beginning", "linha", "line", "conteudo", "content", "paragrafo", "paragraph", "titulo", "title", "resto", "meio", "cabecalho", "rodape", "topo", "primeira", "ultima", "segunda",
            "letra", "letras", "formato", "format", "tipo",
        ];
        let stem = |n: usize| self.words[n].text.trim_end_matches(&format!(".{end}")).to_string();
        let one = Name::of(&format!("{}.{end}", stem(last)));
        let of_a_name = |n: usize| {
            let word = &self.words[n];
            !(word.quoted || word.cut || word.is(&NEVER) || word.is(&PIECES) || word.is(&KINDS) || word.is(&ALSO_KINDS) || word.is(&TABS) || word.is(&NO_NAME) || word.is(&HERE) || word.is(&AT) || word.is(&TO) || word.is(&CONJUNCTIONS) || word.is(&DENIES))
                && verb_at(self.words, n).is_none()
                && !ends_as_a_file(&word.text)
        };
        let mut from = last;
        while from > self.part.start && last - from < 6 && of_a_name(from - 1) && !self.words[from - 1].is(&ARTICLES) {
            from -= 1;
        }
        while from < last && self.words[from].is(&FROM) {
            from += 1;
        }
        let opens = self.before(from).is_some_and(|n| verb_at(self.words, n) == Some(Verb::Open) || self.words[n].is(&KINDS));
        let placed = opens || self.before(from).is_some_and(|n| self.words[n].is(&AT) || self.words[n].is(&FROM));
        if from == last || !placed {
            return (last, one.into_iter().collect());
        }
        let long = (from..last).map(|n| self.words[n].text.clone()).chain([stem(last)]).collect::<Vec<_>>().join(" ");
        let long = Name::of(&format!("{long}.{end}"));
        // "Abre o plano de aula.txt" is that one, and "no resumo de dados.csv" may be either.
        (from, if opens { long.into_iter().collect() } else { one.into_iter().chain(long).collect() })
    }

    /// A file at `n`: what it is, how it stands there and which words say it.
    fn file_at(&self, n: usize, cited: bool) -> Option<(File, Option<Role>, Range<usize>)> {
        let (words, end) = (self.words, self.part.end);
        let word = &words[n];
        let next = |at: usize| words.get(at).filter(|_| at < end);
        let named = |text: &str| Name::of(text).map(|name| File::Named(vec![name]));
        let before = self.before(n);
        let is_before = |list: &[&str]| before.is_some_and(|n| words[n].is(list));
        let verb = self.verb_before(n);
        if word.quoted {
            let opened = verb.is_some_and(|(at, verb)| verb == Verb::Open && Some(at) == before);
            let kind = is_before(&KINDS) || is_before(&ALSO_KINDS) && verb.is_some_and(|(_, verb)| verb == Verb::Open);
            let kind = kind || is_before(&["chamado", "chamada", "called", "named"]);
            if !(ends_as_a_file(&word.text) || opened || kind) {
                return None;
            }
            let from = if kind { before.unwrap_or(n) } else { n };
            return Some((named(&word.text)?, if kind { Some(self.is_cited(from, n + 1, cited).unwrap_or(Role::At)) } else { self.is_cited(n, n + 1, cited) }, n..n + 1));
        }
        if ends_as_a_file(&word.text) {
            let end = word.text.rsplit_once('.').map_or("", |(_, end)| end);
            let (from, names) = self.names_until(n, end);
            return (!names.is_empty()).then(|| (File::Named(names), self.is_cited(self.from_kind(from), n + 1, cited), from..n + 1));
        }
        if let Some(end) = next(n + 1).filter(|next| next.is(&SPOKEN) && !word.cut) {
            let says_a_name = !(word.is(&PIECES) || word.is(&KINDS) || word.is(&["formato", "format", "tipo"]) || word.is(&FROM) || word.is(&AT) || word.is(&TO) || word.is(&ARTICLES) || word.is(&NO_NAME) || word.is(&NEWS)) && verb_at(words, n).is_none();
            if says_a_name {
                let (from, names) = self.names_until(n, &end.text);
                return (!names.is_empty()).then(|| (File::Named(names), self.is_cited(self.from_kind(from), n + 2, cited), from..n + 2));
            }
        }
        if word.is(&WITHOUT_END) {
            return Some((named(&word.text)?, self.is_cited(self.from_kind(n), n + 1, cited), n..n + 1));
        }
        if word.is(&KINDS) || word.is(&ALSO_KINDS) || word.is(&TABS) || word.is(&PIECES[6..8]) {
            return self.kind_at(n, cited);
        }
        // "Abre os dados".
        if self.verb_before(n + 1) == Some((n, Verb::Open)) {
            let (name, to) = name_from(words, n + 1, end);
            let last = name.last().is_some_and(|last| SPOKEN.contains(last));
            let first = name.first()?;
            // "Abre um novo", "abre o último".
            if let ([_], Some(one)) = (name.as_slice(), words.get(to - 1).filter(|word| word.is(&NEWS) || word.is(&OTHERS))) {
                return Some((if one.is(&NEWS) { File::New } else { File::Other }, Some(Role::At), n + 1..to));
            }
            let told = (n + 1..to).any(|n| words[n].is(&TABS) || ends_as_a_file(&words[n].text) || words[n].is(&WITHOUT_END) || words[n].is(&KINDS) || words[n].is(&ALSO_KINDS) || words[n].quoted || words[n].is(&PIECES) || words[n].is(&NEWS));
            if last || told || OF_THE_PROGRAM.contains(first) || PIECES.contains(first) || crate::open::is_an_app(&name.join(" ")) {
                return None;
            }
            return Some((named(&name.join(" "))?, Some(Role::From), n + 1..to));
        }
        None
    }

    /// Where the words before a name begin, when they only say that it is a file: "o arquivo dados.csv", "o texto dados.csv".
    fn from_kind(&self, n: usize) -> usize {
        let is_a_text = |word: &Token| word.is(&PIECES[6..8]) && !self.words[n].quoted;
        let kind = |word: &Token| is_a_text(word) || word.is(&KINDS) || word.is(&ALSO_KINDS) || word.is(&TABS) || word.is(&["chamado", "chamada", "called", "named"]);
        let mut from = n;
        while let Some(before) = self.before(from).filter(|n| kind(&self.words[*n])) {
            from = before;
        }
        from
    }

    /// "O arquivo X", "a outra aba", "uma nota nova", with that word at `n`.
    fn kind_at(&self, n: usize, cited: bool) -> Option<(File, Option<Role>, Range<usize>)> {
        const NOT_WITHOUT_OPENING: [&str; 5] = ["final", "principal", "original", "oficial", "fiscal"];
        let (words, end) = (self.words, self.part.end);
        let word = &words[n];
        let next = |at: usize| words.get(at).filter(|_| at < end && !words[at - 1].cut);
        let last = n.checked_sub(1).filter(|n| *n >= self.part.start).map(|n| &words[n]);
        let verb = self.verb_before(n);
        let moves = verb.is_some_and(|(_, verb)| matches!(verb, Verb::Open | Verb::Go | Verb::Back | Verb::Create));
        // "Abre o texto da reunião".
        let opened = verb.is_some_and(|(at, verb)| verb == Verb::Open && words[at + 1..n].iter().all(|word| word.is(&ARTICLES) || word.is(&OTHERS) || word.is(&NEWS)));
        let is_text = word.is(&PIECES) && !opened;
        let one = last.is_some_and(|last| last.is(&["um", "uma", "a", "an"])) && !(last.is_some_and(|last| last.text == "a") && word.is(&["aba", "nota", "guia", "planilha"]));
        let is_new = last.is_some_and(|last| last.is(&NEWS)) || next(n + 1).is_some_and(|next| next.is(&NEWS));
        let made = one && verb.is_some_and(|(_, verb)| verb == Verb::Create);
        // What "neste arquivo" says, `here` tells.
        if next(n + 1).is_some_and(|next| next.is(&HERE)) || last.is_some_and(|last| last.is(&HERE)) {
            return None;
        }
        // With what stands before it: "na outra aba".
        let begins = if last.is_some_and(|last| last.is(&OTHERS) || last.is(&NEWS)) { n - 1 } else { n };
        let is_written = self.is_cited(begins, n + 1, cited).is_none();
        if is_new && !is_written || made || one && moves && (word.is(&TABS) || word.is(&["nota", "note"])) && next(n + 1).is_none_or(|next| next.is(&AT) || next.is(&TO)) {
            return Some((File::New, Some(Role::At), n..n + 1));
        }
        if is_text {
            return None;
        }
        // "A aba ao lado", "a segunda aba", "a aba da direita".
        let beside = (n + 1..end.min(n + 4)).take_while(|n| next(*n).is_some()).find(|n| !words[*n].is(&FROM) && !words[*n].is(&AT)).is_some_and(|n| words[n].is(&OTHERS));
        let changes_tab = word.is(&TABS) && last.is_some_and(|last| last.text == "de") && verb.is_some_and(|(_, verb)| matches!(verb, Verb::Change | Verb::Go));
        if !is_written && (last.is_some_and(|last| last.is(&OTHERS)) || word.is(&TABS) && beside) || changes_tab {
            return Some((File::Other, Some(Role::At), n..n + 1));
        }
        let called = next(n + 1).is_some_and(|next| next.is(&["chamado", "chamada", "called", "named"]));
        let (name, to) = name_from(words, if called { n + 2 } else { n + 1 }, end);
        // "O arquivo dados.csv" is read at its name.
        let told = words[n + 1..to].iter().any(|word| word.quoted || ends_as_a_file(&word.text) || word.is(&WITHOUT_END)) || words.get(to.saturating_sub(1)).is_some_and(|word| to > n + 1 && word.is(&SPOKEN));
        let opens = verb.is_some_and(|(_, verb)| verb == Verb::Open);
        if name.is_empty() {
            // "Abre um arquivo": any but this.
            let any = opens && one && word.is(&KINDS) && next(n + 1).is_none();
            return any.then_some((File::Other, Some(Role::At), n..n + 1));
        }
        let first = if name[0] == "de" || FROM.contains(&name[0]) { name.get(1)? } else { &name[0] };
        if told || OF_THE_PROGRAM.contains(first) || PIECES.contains(first) || *first == "rodape" || OTHERS.contains(first) || !moves && NOT_WITHOUT_OPENING.contains(first) {
            return None;
        }
        // "Troca a nota 7": of a text, and not of a file.
        let placed = self.before(n).is_none_or(|n| words[n].is(&AT) || words[n].is(&TO) || words[n].is(&FROM) || verb_at(words, n).is_some() && moves);
        if !word.is(&KINDS) && !placed {
            return None;
        }
        Some((File::Named(vec![Name::of(&name.join(" "))?]), self.is_cited(n, to, cited), n..to))
    }
}

impl Request {
    pub(crate) fn read(asked: &str) -> Self {
        let words = tokens(asked);
        let ranges = parts_of(&words);
        let changes = |n: usize, verb: Verb| match verb {
            // "Procura dados.csv e troca por contas.csv" is about two words of the text.
            Verb::Change => words[n..].iter().any(|word| word.is(&["tudo", "todo", "all", "everything"])),
            _ => verb.acts().iter().any(|act| !matches!(act, Act::Copy | Act::Undo)),
        };
        let loses = (0..words.len()).any(|n| verb_at(&words, n).is_some_and(|verb| changes(n, verb)) && !is_denied(&words, n, &DENIES));
        let mut now = Self { parts: Vec::new(), here: false, moves: false, saves: false, called: Vec::new(), cited: Vec::new(), taken: false, lands_here: false, acts: Vec::new(), strays: Vec::new() };
        for (n, range) in ranges.iter().enumerate() {
            let from = if n == 0 { 0 } else { words[range.start].at.start };
            let to = ranges.get(n + 1).map_or(asked.len(), |next| words[next.start].at.start);
            let part = now.part(&words, range.clone(), from..to, loses);
            now.parts.push(part);
        }
        now.strays = strays_of(&words, &now.cited);
        now
    }

    fn part(&mut self, words: &[Token], range: Range<usize>, at: Range<usize>, loses: bool) -> Part {
        let mut part = Part { at, acts: Vec::new(), files: Vec::new(), names: Vec::new() };
        // What is after "escreve:" is only written.
        let written = range.clone().find(|n| words[*n].colon && verb_at(words, *n) == Some(Verb::Write)).map_or(range.end, |n| n + 1);
        let reader = Reader { words, part: range.start..written, written: written..range.end, loses };
        // Where "cola aqui" says it, and how many files are cited in this part before that.
        let here = range.clone().rev().find(|n| words[*n].is(&["aqui", "here", "neste", "nesse"]));
        let mut early = None;
        let mut n = range.start;
        let mut denied = false;
        while n < reader.written.start {
            if let Some(verb) = verb_at(words, n) {
                denied = is_denied(words, n, &NOT);
                if !is_denied(words, n, &DENIES) {
                    self.verb(&reader, n, verb, &mut part);
                }
            } else {
                // "Não mexe no dados.csv": no verb of here, and not wanted either.
                denied |= words[n].is(&NOT);
            }
            self.here |= words[n].is(&HERE) && !denied;
            if here == Some(n) {
                early = Some(part.files.len());
            }
            match reader.file_at(n, !part.files.is_empty()) {
                Some((file, role, said)) => {
                    if role.is_some() && matches!(file, File::Named(_)) {
                        // "Em dados.csv" is "no arquivo".
                        let from = said.start.checked_sub(1).filter(|n| words[*n].is(&["em"]) && *n >= range.start).unwrap_or(said.start);
                        part.names.push(words[from].at.start..words[said.end - 1].at.end);
                    }
                    let is_a_name = reader.before(reader.from_kind(n)).is_some_and(|n| words[n].is(&["como", "as"]));
                    let after = here.filter(|here| *here < said.start && part.acts.contains(&Act::Paste));
                    let role = match (role, after) {
                        // "Cola neste arquivo dados.csv".
                        (Some(Role::From), Some(here)) if words[here].is(&THIS) && reader.from_kind(said.start) == here + 1 => Some(Role::At),
                        // "Cola aqui o que está em dados.csv".
                        (Some(Role::At), Some(here)) if (here + 1..said.start).any(|n| words[n].is(&["que", "what", "that"]) && words[n + 1].is(&["esta", "ta", "estiver", "tem", "ha", "is"])) => Some(Role::From),
                        _ => role,
                    };
                    match (file, role) {
                        (File::Named(names), None) if is_a_name => self.called.extend(names),
                        (file, Some(role)) if !denied => {
                            self.cited.push(said.clone());
                            let stands = |list: &[&str]| reader.before(reader.from_kind(said.start)).is_some_and(|n| words[n].is(list));
                            self.taken = match reader.verb_before(said.start) {
                                None => stands(&FROM),
                                Some((n, _)) if is_denied(words, n, &DENIES) => false,
                                Some((_, Verb::Copy | Verb::Cut | Verb::Move)) => !stands(&TO),
                                Some((n, Verb::Look)) => words[n].text.starts_with("sele"),
                                _ => false,
                            };
                            // "Cria o arquivo compras": it is new, and this is its name.
                            let made = reader.verb_before(n).is_some_and(|(_, verb)| verb == Verb::Create) || part.files.iter().any(|(_, file)| *file == File::New);
                            match file {
                                File::Named(names) if made => {
                                    self.called.extend(names);
                                    if !part.files.iter().any(|(_, file)| *file == File::New) {
                                        part.files.push((Role::At, File::New));
                                    }
                                }
                                file => part.files.push((role, file)),
                            }
                        }
                        _ => {}
                    }
                    n = said.end.max(n + 1);
                }
                None => n += 1,
            }
        }
        if let (Some(here), Some(early), true) = (here, early, part.acts.contains(&Act::Paste)) {
            self.pastes_here(words, here, early, &mut part);
        }
        part
    }

    /// Which file is "aqui" in "cola aqui", the first `early` files of this part being said before it. The last one of those, as in
    /// "copia isso, abre dados.csv e cola aqui", unless what is pasted comes from there: then it is the one that was in front.
    fn pastes_here(&mut self, words: &[Token], here: usize, early: usize, part: &mut Part) {
        // "Cola aqui em dados.csv".
        if part.files[early..].iter().any(|(role, _)| *role != Role::From) {
            return;
        }
        let source = part.files.get(early).map(|(_, file)| file.clone());
        let last = part.files[..early].last().map(|(_, file)| file).or(self.files().last()).cloned();
        // "Volta para onde eu estava e cola aqui" is known.
        self.lands_here = last != Some(File::Start) && (last.is_some() || source.is_some());
        if let Some(source) = source {
            // "Copia e cola aqui o conteúdo de dados.csv": it is copied there.
            if let Some(copies) = self.parts.last_mut().filter(|part| part.files.is_empty() && !part.acts.is_empty() && part.acts.iter().all(|act| matches!(act, Act::Copy | Act::Cut))) {
                copies.files.push((Role::From, source));
            }
            self.taken = true;
            part.files.push((Role::At, last.unwrap_or(File::Start)));
            return;
        }
        let (Some(last), Some(ends)) = (last, self.cited.last().map(|file| file.end)) else { return };
        let copies = self.acts.iter().any(|(act, at)| matches!(act, Act::Copy | Act::Cut) && (ends..here).contains(at));
        // "Abre dados.csv, pega tudo e cola aqui", and not "pega o que copiei".
        let has = |list: &[&str]| words[ends.min(here)..here].iter().any(|word| word.is(list));
        let takes = has(&["pega", "pegue", "pegar"]) && !has(&["copiei", "copiado", "copiada", "recortei"]);
        if !(self.taken || copies || takes) {
            if part.files.iter().all(|(role, _)| *role == Role::From) {
                part.files.push((Role::At, last));
            }
        } else if part.acts.iter().any(|act| matches!(act, Act::Write | Act::Erase)) {
            // "Abre dados.csv escreve oi copia tudo cola aqui", with no pause: only what is pasted is for the file of before.
            part.files.insert(0, (Role::At, File::Start));
            part.files.push((Role::From, last));
        } else {
            part.files.push((Role::At, File::Start));
        }
    }

    /// Whether they went somewhere that nobody here knows after the last file, and paste "aqui": "copia tudo de dados.csv, vai para a
    /// lista de compras e cola aqui".
    pub(crate) fn lands_in_doubt(&self) -> bool {
        self.lands_here && self.stray_for(Act::Paste).is_some_and(|stray| stray.goes && stray.words != ["ca"])
    }

    fn verb(&mut self, reader: &Reader, n: usize, verb: Verb, part: &mut Part) {
        self.acts.extend(verb.acts().iter().map(|act| (*act, n)));
        part.acts.extend(verb.acts().iter().filter(|act| !part.acts.contains(act)).copied().collect::<Vec<_>>());
        let next = (n + 1..reader.part.end).find(|n| !reader.words[*n].is(&ARTICLES)).map(|n| &reader.words[n]);
        match verb {
            // "Abre isso", "abre o arquivo": nobody knows which one.
            Verb::Open => self.moves |= next.is_none_or(|next| next.is(&["isso", "isto", "ele", "ela", "it", "this", "that", "outro", "outra"]) || next.is(&KINDS)),
            Verb::Back if self.has_files() && !reader.part.clone().any(|n| reader.words[n].is(&TABS)) => part.files.push((Role::At, File::Start)),
            // "Vai para o fim" stays in the text.
            Verb::Go if reader.part.clone().any(|n| reader.words[n].is(&["linha", "line", "fim", "final", "end", "comeco", "inicio", "start", "topo", "top", "paragrafo", "paragraph"])) => {}
            Verb::Go | Verb::Back | Verb::Create | Verb::Close => self.moves = true,
            Verb::Save => {
                self.saves = true;
                // "Salva como X", "salva o arquivo como X".
                self.moves |= reader.words[n + 1..reader.part.end].iter().take(4).any(|word| word.is(&["como", "as"]));
            }
            _ => {}
        }
    }

    /// Whether something goes from one file to another: "move isso para contas.txt", "recorta isso e cola em contas.txt". When the
    /// other one does not open, what was cut would be in neither.
    pub(crate) fn moves_to_another(&self) -> bool {
        let cuts = self.parts.iter().position(|part| part.acts.contains(&Act::Cut));
        let lands = |part: &Part| part.acts.contains(&Act::Paste) && part.files.iter().any(|(role, _)| *role == Role::At);
        cuts.is_some_and(|at| self.parts[at..].iter().any(lands))
    }

    /// Whether it says which file has to be in front.
    pub(crate) fn has_files(&self) -> bool {
        self.parts.iter().any(|part| !part.files.is_empty())
    }

    /// Whether it is about the file that is in front.
    pub(crate) fn is_here(&self) -> bool {
        self.here
    }

    /// Whether it asks for the title to change, without the name of what comes.
    pub(crate) fn moves(&self) -> bool {
        self.moves
    }

    /// The last thing before `act`, or of it, that is no file here, no text to write and nothing of the text in front or of the program:
    /// "entra na lista de compras e apaga tudo". Which file that would be nobody knows. After a file that is known, that one counts.
    pub(crate) fn stray_for(&self, act: Act) -> Option<&Stray> {
        // "Procura o erro, corrige e salva": what is looked for and changed is in the text.
        let changes = self.acts.iter().any(|(act, at)| *act == Act::Write && self.acts.contains(&(Act::Erase, *at)));
        let ends = self.acts.iter().filter(|(of, _)| *of == act).map(|(_, at)| *at).max().unwrap_or(usize::MAX);
        let begins = self.cited.iter().filter(|file| file.start <= ends).map(|file| file.end).max().unwrap_or(0);
        let counts = |stray: &&Stray| act == Act::Erase || !(stray.soft || changes && stray.looks);
        self.strays.iter().filter(|stray| (begins..=ends).contains(&stray.at)).filter(counts).next_back()
    }

    pub(crate) fn last_stray(&self) -> Option<&Stray> {
        self.strays.last()
    }

    /// Where they said to go, for the next request, which may say nothing of it: "vai para a lista de compras", and then "apaga tudo".
    pub(crate) fn leaves_in_doubt(&self) -> Option<Stray> {
        let begins = self.cited.iter().map(|file| file.end).max().unwrap_or(0);
        let named = || match self.files().last() {
            Some(File::Named(names)) if !names.iter().any(Name::has_end) => names.last().map(|name| Stray { at: 0, words: name.words.clone(), goes: true, soft: false, looks: false }),
            _ => None,
        };
        let stray = self.strays.iter().rfind(|stray| stray.goes && stray.at >= begins).cloned().or_else(named)?;
        // "Abre o firefox" is about no text.
        let is_beyond = stray.words.iter().any(|word| BEYOND.contains(&word.as_str())) || crate::open::is_an_app(&stray.words.join(" "));
        (!is_beyond).then_some(stray)
    }

    pub(crate) fn saves(&self) -> bool {
        self.saves
    }

    /// The names that it gives to a text.
    pub(crate) fn called(&self) -> &[Name] {
        &self.called
    }

    /// Whether `said`, in the words of the model, is one of the files of the request.
    pub(crate) fn has_file_said_in(&self, said: &str) -> bool {
        self.files().any(|file| matches!(file, File::Named(names) if names.iter().any(|name| name.is_said_in(said))))
    }

    /// The same, when that file has this `title`.
    pub(crate) fn has_file_called(&self, title: &Name, said: &str) -> bool {
        self.files().any(|file| matches!(file, File::Named(names) if names.iter().any(|name| name.is(title) && name.is_said_in(said))))
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &File> {
        self.parts.iter().flat_map(|part| part.files.iter().map(|(_, file)| file))
    }

    /// The last file up to the part `n`, and with it.
    fn until(&self, n: usize) -> Option<&File> {
        self.parts[..=n].iter().rev().find_map(|part| part.files.last()).map(|(_, file)| file)
    }

    /// The file that `act` is for in the part `n`, which asks for it.
    fn file_of(&self, n: usize, act: Act) -> Option<&File> {
        let fits = |role: &Role| match act {
            Act::Copy | Act::Cut => *role != Role::At,
            Act::Paste => *role != Role::From,
            _ => true,
        };
        let own = self.parts[n].files.iter().rev().find(|(role, _)| fits(role)).map(|(_, file)| file);
        own.or_else(|| n.checked_sub(1).and_then(|n| self.until(n)))
    }

    /// Which files `act` may be done in: any of these, and with none in whatever is in front. What was asked for before the first
    /// file is for the one in front, until something is `tried` to open another.
    pub(crate) fn files_for(&self, act: Act, tried: bool) -> Vec<&File> {
        let Some(last) = self.files().last() else { return Vec::new() };
        let mut files = Vec::new();
        for (n, _) in self.parts.iter().enumerate().filter(|(_, part)| part.acts.contains(&act) || act == Act::Copy && part.acts.contains(&Act::Cut)) {
            match self.file_of(n, act) {
                Some(file) => files.push(file),
                None if !tried || act == Act::Copy => return Vec::new(),
                None => files.push(last),
            }
        }
        // To copy loses nothing: only what the request says of it counts.
        if files.is_empty() && act != Act::Copy { vec![last] } else { files }
    }

    /// `asked`, which is this request, with "no arquivo" for each name of a file: "apaga tudo do dados.csv" is for all of one, and
    /// what the file is called says nothing of what is wanted.
    pub(crate) fn without_names(&self, asked: &str) -> String {
        self.parts.iter().map(|part| part.without_names(asked)).collect()
    }

    /// What of `asked` is said of the text in front, `is` telling whether a file is that one. Also without the names.
    pub(crate) fn said_of_it(&self, asked: &str, tried: bool, is: impl Fn(&File) -> bool) -> String {
        if !self.has_files() {
            return asked.into();
        }
        let pick = |fits: &dyn Fn(Option<&File>) -> bool| -> String {
            self.parts.iter().enumerate().filter(|(n, _)| fits(self.until(*n))).map(|(_, part)| part.without_names(asked)).collect()
        };
        let free = pick(&|file| file.is_none());
        if !tried {
            return if free.trim().is_empty() { self.without_names(asked) } else { free };
        }
        let own = pick(&|file| file.is_some_and(&is));
        if own.trim().is_empty() { pick(&|file| file.is_some()) } else { own }
    }
}
