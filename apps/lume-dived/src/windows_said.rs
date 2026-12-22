// SPDX-License-Identifier: GPL-3.0-or-later
//! The one window that a request says, in the words of the user alone.
//!
//! It is said when every order in it names the same open window as the place where it is to be done: "na janela da loja",
//! "no Telegram", "na agenda". Where a word stands and the windows that are open decide, and in any doubt there is none:
//! the model then goes where it finds right, as if there were no such rule.

use std::collections::{HashMap, HashSet};

use lume_wm::WmState;

use crate::router::fold_accents;

/// The orders that say more than what is to be done. With any other verb nothing changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// What it is about goes away.
    Closes,
    /// The first thing it is about may be a button.
    Clicks,
    /// A text comes.
    Writes,
    /// It only ends a text that is dictated: "escreve oi e salva". One that is missing here makes the text longer, so
    /// fewer requests say a window, and never more.
    Other,
}

const ORDERS: &[(Does, &str)] = &[
    (Does::Closes, " fecha feche fechar minimiza minimize minimizar esconde esconda esconder encerra encerre encerrar close hide "),
    (Does::Clicks, " clica clique clicar aperta aperte apertar pressiona pressione pressionar toca toque tocar click press "),
    (Does::Writes, " escreve escreva escrever digita digite digitar manda mande mandar envia envie enviar pesquisa pesquise pesquisar busca busque buscar responde responda responder write type send search "),
    (
        Does::Other,
        " vai va ir volta volte voltar abre abra abrir mostra mostre mostrar foca foque focar usa use usar traz traga trazer troca troque trocar muda mude mudar ponha poe coloca coloque colocar bota bote deixa deixe \
          move mova mover escolhe escolha escolher cola cole colar copia copie copiar pega pegue pegar le leia ler ve veja ver confirma confirme confirmar resgata resgate resgatar continua continue \
          compra compre comprar preenche preencha preencher faz faca fazer salva salve salvar guarda guarde guardar grava grave gravar seleciona selecione selecionar marca marque marcar anexa anexe \
          anexar espera espere esperar baixa baixe baixar apaga apague apagar remove remova remover desfaz desfaca procura procure procurar rola role rolar arrasta arraste arrastar imprime imprima \
          imprimir diz diga dizer tira tire tirar cria crie criar adiciona adicione adicionar anota anote anotar entra entre entrar soma some somar open go show switch paste copy \
          read save select wait download delete find scroll drag print ",
    ),
];
/// What comes between one order and the next.
const THEN: &[&str] = &["e", "depois", "entao", "ai", "seguida", "logo", "favor", "and", "then", "please"];
/// What an order may begin with, before what it says.
const BEFORE: &[&str] = &["me", "te", "se", "lhe", "por", "ja", "agora", "so", "voce", "pode", "poderia", "just", "you", "can"];
const NOT: &[&str] = &["nao", "sem", "menos", "exceto", "fora", "tirando", "nunca", "not", "dont", "without", "except", "but", "never"];
/// Those that take something out of what came before.
const EXCEPT: &[&str] = &["menos", "exceto", "fora", "tirando", "except", "but"];
const PLACES: &[&str] = &["no", "na", "nos", "nas", "em", "ao", "para", "pra", "pro", "ate", "num", "numa", "in", "on", "to", "into"];
const THROUGH: &[&str] = &["pelo", "pela", "with", "using"];
const OF: &[&str] = &["do", "da", "dos", "das", "from", "of"];
const SKIPPED: &[&str] = &["o", "a", "os", "as", "um", "uma", "de", "meu", "minha", "seu", "sua", "nosso", "nossa", "este", "esta", "esse", "essa", "aquele", "aquela", "outro", "outra", "the", "my", "this", "that"];
const WINDOW: &[&str] = &["janela", "programa", "app", "aplicativo", "window"];
const WINDOWS: &[&str] = &["janelas", "programas", "apps", "aplicativos", "windows"];
/// What is inside a window: "fecha a aba do pedido".
const PARTS: &[&str] = &["aba", "abas", "guia", "guias", "pagina", "site", "tab", "tabs"];
/// What leaves something as it is, as `NOT` does.
const KEEPS: &[&str] = &["deixa", "deixe", "mantem", "mantenha", "mas", "keep", "leave", "but"];
const ANOTHER: &[&str] = &["outra", "outro", "other", "another"];
const ALL: &[&str] = &["tudo", "todas", "todos", "ambas", "ambos", "duas", "dois", "tres", "all", "both", "everything"];
const OTHERS: &[&str] = &["outras", "outros", "others", "other", "resto"];

/// Words that are of no window, wherever they stand.
const EMPTY: &str = " agora ainda algo algum alguma antes aqui area areas assim cada como dela dele desktop duas embaixo frente hoje isso isto mais meio mesma mesmo muito nela nele nova novo onde \
     primeira primeiro quando qual quem segunda segundo seguida sempre sobre terceira terceiro todas todos tudo ultima ultimo workspace ";
/// What a name says of an app beyond which it is.
const OF_APPS: &str = " desktop stable client application app org com net io dev ";
/// What the apps of LumeOS are called, which other things are called as well.
const LUME: &[(&str, &[&str])] = &[("calc", &["calculadora"]), ("files", &["arquivos"]), ("edit", &["editor"]), ("settings", &["configuracoes", "ajustes"]), ("term", &["terminal"])];
const BROWSER: &[&str] = &["navegador", "browser"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// "abre a loja"
    Bare,
    /// "o preço da loja"
    From,
    /// "na loja", "pelo Telegram"
    Place,
    /// "a janela da loja"
    Window,
}

#[derive(Debug, Clone)]
struct Word {
    word: String,
    how: How,
    /// The order it is in, and how many things that order said before it.
    order: usize,
    after: usize,
    /// It is in a text that is dictated without quotes, and may be where that goes: "escreve oi no Telegram".
    dictated: bool,
    /// It is only something that is written, or read on a button.
    text: bool,
    /// "para a Ana"
    to: bool,
    /// It comes after a "não" or a "menos".
    denied: bool,
}

#[derive(Debug, Default)]
struct Order {
    does: Option<Does>,
    /// "deixa o mapa"
    keeps: bool,
    /// All its words, without the dictated ones.
    words: Vec<String>,
}

/// What a request says.
#[derive(Debug)]
pub struct Said {
    words: Vec<Word>,
    orders: Vec<Order>,
    /// It says "não", "menos" or "deixa" somewhere outside a text.
    denies: bool,
}

/// The windows that a request says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Windows {
    /// The one where all of it is to be done.
    pub only: Option<String>,
    /// Those to leave open when all the others are closed: "fecha tudo menos a loja".
    pub keeps: HashSet<String>,
}

enum Token {
    Word(String),
    /// What is between quotes.
    Quoted(Vec<String>),
    Stop(char),
}

fn tokens(prompt: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let (mut quoted, mut word, mut inside) = (None, String::new(), String::new());
    for c in fold_accents(prompt).chars().chain(['\n']) {
        if let Some(end) = quoted {
            if c == end {
                quoted = None;
                tokens.push(Token::Quoted(inside.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(String::from).collect()));
                inside.clear();
            } else {
                inside.push(c);
            }
            continue;
        }
        if c.is_alphanumeric() {
            word.push(c);
            continue;
        }
        if matches!(c, '\'' | '\u{2019}') && !word.is_empty() {
            // "don't"
            continue;
        }
        if !word.is_empty() {
            tokens.push(Token::Word(std::mem::take(&mut word)));
        }
        match c {
            '"' => quoted = Some('"'),
            '\u{201c}' => quoted = Some('\u{201d}'),
            '\u{ab}' => quoted = Some('\u{bb}'),
            ',' | '.' | ';' | ':' | '!' | '?' | '\n' => tokens.push(Token::Stop(c)),
            _ => {}
        }
    }
    tokens
}

fn does(word: &str) -> Option<Does> {
    ORDERS.iter().find(|(_, words)| words.contains(&format!(" {word} "))).map(|(does, _)| *does)
}

/// Whether it only joins the words of a name: "o mapa do site" and "Mapa site".
fn joins(word: &str) -> bool {
    [PLACES, THROUGH, OF, SKIPPED].iter().any(|some| some.contains(&word))
}

/// Whether it says nothing by itself, only how what follows is meant.
fn leads(word: &str) -> bool {
    [PLACES, THROUGH, OF, SKIPPED, WINDOW, PARTS, NOT, ALL, OTHERS, WINDOWS].iter().any(|some| some.contains(&word))
}

/// Where the reading of a request is.
#[derive(Default)]
struct Reading {
    /// An order may begin here.
    begins: bool,
    /// What comes is a text, and nothing in it says where that goes: "que ...", or after a colon.
    dictated: bool,
    told: bool,
    /// The word before said not to, and what comes is spared.
    not: bool,
    spares: bool,
    /// The word before was an article: "a compra" is no order.
    noun: bool,
    to: bool,
    how: Option<How>,
    window: bool,
    after: usize,
}

impl Said {
    pub fn of(prompt: &str) -> Self {
        let mut said = Self { words: Vec::new(), orders: vec![Order::default()], denies: false };
        let mut at = Reading { begins: true, ..Reading::default() };
        for token in tokens(prompt) {
            match token {
                Token::Stop(c) => {
                    at.told |= c == ':' && at.dictated;
                    at.begins = !(c == ':' && at.dictated);
                    // "Não, fecha isto."
                    at.spares &= !at.not;
                    (at.not, at.noun, at.how, at.window) = (false, false, None, false);
                }
                Token::Quoted(words) => {
                    let order = said.orders.len() - 1;
                    let text = at.dictated || matches!(said.orders[order].does, Some(Does::Writes | Does::Clicks));
                    let how = if at.window { How::Window } else { at.how.unwrap_or(How::Bare) };
                    let of = |word| Word { word, how, order, after: at.after, dictated: at.dictated, text, to: at.to, denied: at.spares };
                    said.words.extend(words.into_iter().filter(|word| !leads(word)).map(of));
                    // The text is there, and what comes is not of it.
                    (at.dictated, at.told, at.how, at.window) = (false, false, None, false);
                    at.after += 1;
                }
                Token::Word(word) => said.reads(&word, &mut at),
            }
        }
        said
    }

    fn reads(&mut self, word: &str, at: &mut Reading) {
        let kind = does(word);
        let now = self.orders.last().expect("there is one").does;
        let named = !leads(word) && !THEN.contains(&word) && !BEFORE.contains(&word);
        let new = if at.dictated {
            at.begins && kind.is_some()
        } else {
            // "vai fechar", "quero que copie", "sem fechar", and any verb where one may stand. After "menos o mapa e" it
            // may be another one to spare.
            let goes_on = kind.is_some() && at.how.is_none() && !at.noun && (now.is_none() || now == Some(Does::Other) && at.after == 0);
            // "dá pra fechar", "gostaria de abrir"
            let first = kind.is_some() && word.ends_with('r') && self.orders.iter().all(|order| order.does.is_none());
            kind.is_some() && (at.begins || at.not || goes_on || first) || at.begins && named && !at.spares
        };
        self.denies |= (!at.dictated || new) && KEEPS.contains(&word);
        if new {
            let negated = at.not;
            self.orders.push(Order { does: kind, keeps: KEEPS.contains(&word), words: Vec::new() });
            *at = Reading { dictated: kind == Some(Does::Writes) && !negated, spares: negated, ..Reading::default() };
            if kind.is_some() {
                return;
            }
        } else if THEN.contains(&word) {
            // Of a text as well: only an order after it ends that.
            at.begins = true;
            (at.not, at.noun) = (false, false);
            if !at.dictated {
                self.orders.last_mut().expect("there is one").words.push(word.into());
            }
            return;
        } else if BEFORE.contains(&word) {
            return;
        }
        if at.begins && !at.dictated && !at.spares && PLACES.contains(&word) && now.is_some() {
            // "fecha isso e, na loja, clica em Comprar"
            self.orders.push(Order::default());
            *at = Reading::default();
        }
        let begins = std::mem::take(&mut at.begins);
        at.told |= at.dictated && word == "que" && at.after == 0;
        if !at.dictated {
            self.orders.last_mut().expect("there is one").words.push(word.into());
            self.denies |= NOT.contains(&word);
            if NOT.contains(&word) && at.how.is_none() {
                (at.not, at.spares, at.begins) = (true, true, begins);
                return;
            }
        }
        at.not = false;
        at.noun = SKIPPED.contains(&word) || OF.contains(&word);
        if PLACES.contains(&word) || THROUGH.contains(&word) {
            at.how = Some(How::Place);
            at.to = ["para", "pra", "pro", "ate", "to"].contains(&word);
        } else if OF.contains(&word) {
            at.how = at.how.or(Some(How::From));
        } else if WINDOW.contains(&word) {
            at.window = true;
        } else if named || WINDOWS.contains(&word) {
            let how = if at.window { How::Window } else { at.how.unwrap_or(How::Bare) };
            self.words.push(Word { word: word.into(), how, order: self.orders.len() - 1, after: at.after, dictated: at.dictated, text: at.told, to: at.to, denied: at.spares });
            (at.how, at.window, at.to) = (None, false, false);
            at.after += 1;
        }
    }

    /// Whether the word at `at` says a place where its order is to be done. "Da loja" and "para a loja" may say something
    /// else, "clica na loja" a button, and in a text without quotes only what stands first or last is where that goes.
    fn is_place(&self, at: usize) -> bool {
        let word = &self.words[at];
        let first_or_last = word.after == 0 || self.words.get(at + 1).is_none_or(|next| next.order != word.order);
        let clicked = word.after == 0 && self.orders[word.order].does == Some(Does::Clicks);
        matches!(word.how, How::Place | How::Window) && !word.to && !word.text && !word.denied && !(clicked && word.how == How::Place) && (!word.dictated || first_or_last)
    }

    /// Of several that go by `word`, the one that the rest of its order says, or the one that is called just that. Here
    /// every part of a title counts: "a agenda da Bia", "a Semana 2".
    fn which<'a>(&self, word: &Word, of: &[&'a Known<'a>]) -> Option<&'a Known<'a>> {
        let said: Vec<&str> = self.words.iter().filter(|more| more.order == word.order && !more.text && !more.denied).map(|more| more.word.as_str()).collect();
        let only = |is: &dyn Fn(&Known) -> bool| {
            let mut found = of.iter().filter(|w| is(w));
            found.next().copied().filter(|_| found.next().is_none())
        };
        let more = said.iter().filter(|more| **more != word.word && !of.iter().all(|w| w.whole.contains(**more)));
        let more: Vec<&str> = more.copied().collect();
        only(&|w| more.iter().any(|more| w.whole.contains(*more))).or_else(|| only(&|w| w.whole.iter().any(|part| !joins(part)) && w.whole.iter().all(|part| joins(part) || said.contains(&part.as_str()))))
    }

    /// The windows that it says. The request begins in `start`, which is the one meant when it is one of several.
    pub fn windows(&self, wm: &WmState, start: Option<&str>) -> Windows {
        let known: Vec<Known> = wm.windows.iter().map(Known::of).collect();
        Windows { only: self.only(&known, start), keeps: self.keeps(&known, start) }
    }

    fn only(&self, known: &[Known], start: Option<&str>) -> Option<String> {
        if self.denies {
            return None;
        }
        let mut only: Option<&str> = None;
        // Whether every order until here says it, and whether the last one was only a place: "Na loja, clica em Comprar".
        let mut place = false;
        for (at, order) in self.orders.iter().enumerate().filter(|(_, order)| order.does.is_some() || !order.words.is_empty()) {
            let mut said = false;
            for (at, word) in self.words.iter().enumerate().filter(|(_, word)| word.order == at).filter(|(at, _)| self.is_place(*at)) {
                if EMPTY.contains(&format!(" {} ", word.word)) {
                    continue;
                }
                let of: Vec<&Known> = known.iter().filter(|w| w.goes_by_the_name(&word.word, known)).collect();
                let one = match of.as_slice() {
                    // "clica em Salvar no topo" is of no window.
                    [] => continue,
                    [one] => *one,
                    _ => self.which(&self.words[at], &of).or_else(|| of.iter().copied().find(|w| Some(w.id) == start))?,
                };
                if order.has(ANOTHER) || only.is_some_and(|only| only != one.id) {
                    return None;
                }
                (only, said) = (Some(one.id), true);
            }
            if !said && !place {
                return None;
            }
            place = said && order.does.is_none() || !said && place;
        }
        only.map(String::from)
    }

    fn keeps(&self, known: &[Known], start: Option<&str>) -> HashSet<String> {
        let mut keeps = HashSet::new();
        for (at, order) in self.orders.iter().enumerate().filter(|(_, order)| order.does == Some(Does::Closes) && order.is_of_all()) {
            // "Todas as janelas do Chrome" are those to close.
            let out = |word: &&Word| word.order >= at && !word.text && (word.denied || self.orders[word.order].keeps || self.orders[word.order].has(&["excecao", "salvo", "exception"]) || word.order == at && order.has(KEEPS));
            let named: Vec<&Word> = self.words.iter().filter(out).filter(|word| !EMPTY.contains(&format!(" {} ", word.word))).collect();
            keeps.extend(known.iter().filter(|w| named.iter().any(|word| w.goes_by_the_name(&word.word, known))).map(|w| w.id.to_string()));
            if named.is_empty() && order.has(EXCEPT) {
                // "Fecha todas menos esta."
                keeps.extend(start.map(String::from));
            }
        }
        keeps
    }
}

impl Order {
    fn has(&self, any: &[&str]) -> bool {
        self.words.iter().any(|word| any.contains(&word.as_str()))
    }

    /// "Fecha tudo", "as janelas todas", "todas as outras", and whatever comes after that.
    fn is_of_all(&self) -> bool {
        const EVERY: &[&str] = &["tudo", "todas", "todos", "all", "everything"];
        let first = self.words.iter().map(String::as_str).find(|word| !SKIPPED.contains(word) && !WINDOWS.contains(word));
        first.is_some_and(|word| EVERY.contains(&word) || OTHERS.contains(&word))
    }
}

/// What a window goes by.
struct Known<'a> {
    id: &'a str,
    /// The names of its program, and those that other things have as well.
    app: HashSet<String>,
    loose: HashSet<String>,
    title: HashSet<String>,
    /// The title with its short words and its numbers.
    whole: HashSet<String>,
}

impl<'a> Known<'a> {
    fn of(w: &'a lume_wm::WmWindow) -> Self {
        let mut loose: HashSet<String> = HashSet::new();
        let app = w.app_id.to_lowercase();
        let last = app.rsplit('.').next().unwrap_or_default();
        if app.contains("lume") {
            loose.extend(LUME.iter().filter(|(app, _)| last.trim_start_matches("lume-") == *app).flat_map(|(_, names)| names.iter().map(|name| (*name).to_string())));
        }
        if crate::actions::is_browser(&app) {
            loose.extend(BROWSER.iter().map(|name| (*name).to_string()));
        }
        let own = of_app(&app);
        Self { id: &w.id, app: own, loose, title: words_of(&w.title), whole: fold_accents(&w.title).split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).map(String::from).collect() }
    }

    fn is_called(&self, word: &str) -> bool {
        self.app.contains(word) || self.loose.contains(word)
    }

    /// The name of a program is of its windows, whatever else is written in the title of another one.
    fn goes_by_the_name(&self, word: &str, all: &[Known]) -> bool {
        self.is_called(word) || self.title.contains(word) && !all.iter().any(|w| w.is_called(word))
    }
}

fn is_word(word: &str) -> bool {
    word.chars().count() > 3 && word.chars().any(char::is_alphabetic)
}

fn words_of(title: &str) -> HashSet<String> {
    fold_accents(title).split(|c: char| !c.is_alphanumeric()).filter(|word| is_word(word)).map(String::from).collect()
}

/// "org.telegram.desktop", "google-chrome": the first parts of a name in dots are of who made it.
fn of_app(app: &str) -> HashSet<String> {
    let app = fold_accents(app);
    let parts: Vec<&str> = app.split('.').collect();
    let own = if parts.len() > 2 { &parts[1..] } else { &parts[..] };
    own.iter()
        .flat_map(|part| part.split(['-', '_', ' ']))
        .filter(|word| word.chars().count() > 2 && word.chars().any(char::is_alphabetic) && *word != "lumeos" && *word != "lume" && !BROWSER.contains(word) && !OF_APPS.contains(&format!(" {word} ")))
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use lume_wm::WmWindow;

    use super::*;

    fn screen(windows: &[(&str, &str)]) -> WmState {
        let window = |(at, (title, app)): (usize, &(&str, &str))| WmWindow { id: at.to_string(), title: (*title).into(), app_id: (*app).into(), ..WmWindow::default() };
        WmState { windows: windows.iter().enumerate().map(window).collect(), ..WmState::default() }
    }

    /// The request begins in the window 0.
    fn read(prompt: &str, windows: &[(&str, &str)]) -> Windows {
        Said::of(prompt).windows(&screen(windows), Some("0"))
    }

    const OPEN: &[(&str, &str)] = &[
        ("Rascunho", "org.lumeos.Edit"), ("Diário de Ana", "firefox"), ("Mapa do bairro", "google-chrome"), ("Conversas", "org.telegram.desktop"), ("Loja do Zé", "chromium"),
        ("Reunião semanal - Meet", "brave-browser"), ("Bloco de anotações", "org.gnome.TextEditor"), ("Agenda", "org.gnome.Calendar"), ("Orçamento - Vendas", "org.gnome.Papers"),
        ("WhatsApp", "vivaldi"), ("Planilha de gastos", "org.asterly.Gridcraft"), ("Proposta Paulo Silva", "org.gnome.Writer"),
    ];

    #[test]
    fn a_request_says_a_window_when_every_order_in_it_does() {
        for (prompt, only) in [
            ("escreve oi no Telegram", "3"), ("Na janela do mapa, aumenta o zoom", "2"), ("Marca a reunião na agenda", "7"), ("Na loja, clica em Comprar", "4"), ("clica em Enviar no Chrome", "2"),
            ("Na loja, clica em Comprar e confirma", "4"), ("cola no diário e salva no diário", "1"), ("Escreve no diário: comprar pão", "1"), ("clica na janela da loja", "4"), ("salva no rascunho", "0"),
            ("escreve \"vi o mapa na loja\" no Telegram", "3"), ("Você pode marcar isso na agenda?", "7"),
        ] {
            assert_eq!(read(prompt, OPEN).only.as_deref(), Some(only), "{prompt}");
        }
    }

    #[test]
    fn in_any_doubt_a_request_says_no_window() {
        for prompt in [
            // it is of something else, or of somebody
            "Anota o horário da reunião", "Marca a reunião da loja", "Copia o link da loja e responde a Ana", "Vê o total da planilha e avisa o Paulo", "Copia o preço da loja e cola na outra janela",
            "Manda oi para o Paulo", "Reply to Paulo", "Vai para a loja", "compra uma agenda", "Confere a agenda", "abre a loja",
            // one of the orders does not say where, or says another one
            "Marca na agenda e responde a Ana", "Copia o preço da loja e cola no diário", "cola no diário e marca na agenda", "Exporta isso e cola no Telegram", "Grave e feche o rascunho, e depois clique no terceiro carimbo do Diário.",
            // a text, a button, or what is not to be done
            "escreve: fui na loja", "escreve que fui na loja", "escreve \"na loja\"", "Clica no mapa", "Manda oi no WhatsApp para a Ana", "não marca na agenda", "Marca isso, mas não na agenda",
            "cola na outra janela do Chrome", "exporta isso", "", "na", "clica em Salvar no topo",
        ] {
            assert_eq!(read(prompt, OPEN), Windows::default(), "{prompt}");
        }
    }

    #[test]
    fn of_several_with_the_name_it_is_the_one_in_front_or_the_one_that_the_rest_says() {
        let twins = screen(&[("Agenda - Ana", "firefox"), ("Agenda - Bia", "firefox"), ("Mapa", "google-chrome"), ("Semana 1", "gimp"), ("Semana 2", "gimp"), ("A", "ωmega"), ("B", "ωmega")]);
        let only = |prompt: &str, start| Said::of(prompt).windows(&twins, start).only;
        for (prompt, start, expected) in [
            ("marca na agenda", None, None), ("marca na agenda", Some("1"), Some("1")), ("marca na agenda da Bia", None, Some("1")), ("marca na agenda da Bia", Some("0"), Some("1")), ("cola na semana 2", None, Some("4")),
            ("clica em Enviar no Firefox", Some("0"), Some("0")), ("cola no navegador", None, None), ("cola no ωmega", None, None),
        ] {
            assert_eq!(only(prompt, start).as_deref(), expected, "{prompt} {start:?}");
        }
    }

    #[test]
    fn what_is_left_out_of_all_the_windows_to_close_is_kept() {
        for (prompt, keeps) in [
            ("Fecha tudo menos o mapa", &["2"][..]), ("fecha tudo, exceto a loja", &["4"]), ("Fecha todas menos esta", &["0"]), ("Fecha tudo menos essa janela", &["0"]), ("Fecha tudo mas deixa o mapa", &["2"]),
            ("fecha todas menos mapa e loja", &["2", "4"]), ("fecha tudo sem fechar o mapa", &["2"]), ("Fecha tudo que não for a loja", &["4"]), ("Fecha tudo, com exceção da loja", &["4"]), ("Fecha tudo salvo a loja", &["4"]),
            // nothing is left out
            ("Fecha isso, não preciso mais", &[]), ("Fecha essa janela, não estou usando", &[]), ("Fecha o mapa que não vou usar", &[]), ("Fecha o editor sem perder nada", &[]), ("Fecha a loja sem perguntar", &[]),
            ("Se o preço não mudou, fecha a janela", &[]), ("Fecha isso e deixa a agenda na frente", &[]), ("Fecha a loja e não o mapa", &[]), ("Fecha tudo, não preciso mais", &[]), ("Fecha todas as janelas do Chrome", &[]),
            ("fecha tudo", &[]), ("fecha as outras", &[]), ("Salva tudo e fecha", &[]), ("fecha tudo sem salvar", &[]), ("Fecha tudo menos a Netflix", &[]),
        ] {
            let mut kept: Vec<String> = read(prompt, OPEN).keeps.into_iter().collect();
            kept.sort();
            assert_eq!(kept, keeps, "{prompt}");
        }
    }
}
