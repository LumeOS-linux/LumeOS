// SPDX-License-Identifier: GPL-3.0-or-later
//! Which windows a request is about, in the words of the user alone.
//!
//! The windows that are open and the place of a word decide, and not what is to be done: "na loja", "o carimbo do
//! Diário" and "abre a loja" say a window when a single one goes by that name, and `daemon` says when it counts. What
//! is no place, as in "compra uma agenda" or in a text to write, only happens to have the name of a window: that one is
//! asked about. "Confere a agenda" is in between, and what the window in front shows tells.
//!
//! In any doubt nothing is concluded, and the Dive acts as if there were no such rule. A request is only held to what
//! it says while it is clear: no "não" and no "menos" in it, and one window for every place it names.

use std::collections::{HashMap, HashSet};

use lume_wm::WmState;

use crate::router::fold_accents;

/// The orders that say more than what is to be done. With any other verb nothing changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// What it is about goes away, and what comes after it is somewhere else.
    Closes,
    /// The first thing it is about may be a button.
    Clicks,
    /// The first thing it is about is where to go.
    Goes,
    /// A text comes.
    Writes,
    /// It only ends a text that is dictated: "escreve oi e salva". One that is missing here makes the text longer, so
    /// fewer windows are named, and never more.
    Other,
}

const ORDERS: &[(Does, &str)] = &[
    (Does::Closes, " fecha feche fechar minimiza minimize minimizar esconde esconda esconder encerra encerre encerrar close hide "),
    (Does::Clicks, " clica clique clicar aperta aperte apertar pressiona pressione pressionar toca toque tocar click press "),
    (Does::Goes, " vai va ir volta volte voltar abre abra abrir mostra mostre mostrar foca foque focar usa use usar traz traga trazer open go show "),
    (Does::Writes, " escreve escreva escrever digita digite digitar manda mande mandar envia envie enviar pesquisa pesquise pesquisar busca busque buscar responde responda responder write type send search "),
    (
        Does::Other,
        " troca troque trocar muda mude mudar ponha poe coloca coloque colocar bota bote deixa deixe \
          move mova mover escolhe escolha escolher cola cole colar copia copie copiar pega pegue pegar le leia ler ve veja ver confirma confirme confirmar resgata resgate resgatar continua continue \
          compra compre comprar preenche preencha preencher faz faca fazer salva salve salvar guarda guarde guardar grava grave gravar seleciona selecione selecionar marca marque marcar anexa anexe \
          anexar espera espere esperar baixa baixe baixar apaga apague apagar remove remova remover desfaz desfaca procura procure procurar rola role rolar arrasta arraste arrastar imprime imprima \
          imprimir diz diga dizer tira tire tirar cria crie criar adiciona adicione adicionar anota anote anotar entra entre entrar soma some somar switch paste copy \
          read save select wait download delete find scroll drag print ",
    ),
];
/// What comes between one order and the next.
const THEN: &[&str] = &["e", "depois", "entao", "ai", "seguida", "logo", "favor", "and", "then", "please"];
/// What an order may begin with, before what it says.
const BEFORE: &[&str] = &["me", "te", "se", "lhe", "por", "ja", "agora", "so", "voce", "pode", "poderia", "just", "you", "can"];
const NOT: &[&str] = &["nao", "sem", "menos", "exceto", "fora", "tirando", "nunca", "not", "without", "except", "but", "never"];
const PLACES: &[&str] = &["no", "na", "nos", "nas", "em", "ao", "para", "pra", "pro", "ate", "num", "numa", "in", "on", "to", "into"];
const THROUGH: &[&str] = &["pelo", "pela", "with", "using"];
const OF: &[&str] = &["do", "da", "dos", "das", "from", "of"];
const SKIPPED: &[&str] = &["o", "a", "os", "as", "um", "uma", "de", "meu", "minha", "seu", "sua", "nosso", "nossa", "este", "esta", "esse", "essa", "aquele", "aquela", "outro", "outra", "the", "my", "this", "that"];
const WINDOW: &[&str] = &["janela", "programa", "app", "aplicativo", "window"];
const WINDOWS: &[&str] = &["janelas", "programas", "apps", "aplicativos", "windows"];
/// What is inside a window: "fecha a aba do pedido".
const PARTS: &[&str] = &["aba", "abas", "guia", "guias", "pagina", "site", "tab", "tabs"];
/// The window is said by where it is: "clique no bloco que está atrás".
const BEHIND: &[&str] = &["atras", "behind"];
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
    /// It is in a text that is dictated, and only names where that goes: "escreve oi no Telegram".
    dictated: bool,
    /// It is only something that is written, or read on a button.
    text: bool,
    /// "a agenda", and "uma agenda".
    the: bool,
    any: bool,
    /// It comes after a "não" or a "menos", and nobody can say what that is about.
    denied: bool,
}

#[derive(Debug, Default)]
struct Order {
    does: Option<Does>,
    negated: bool,
    /// All its words, without the dictated ones.
    words: Vec<String>,
}

impl Order {
    fn has(&self, any: &[&str]) -> bool {
        self.words.iter().any(|word| any.contains(&word.as_str()))
    }

    /// Whether it closes a window, or puts one away.
    fn closes(&self) -> bool {
        self.does == Some(Does::Closes) && !self.negated && !self.has(PARTS)
    }
}

/// What a request says.
#[derive(Debug)]
pub struct Said {
    words: Vec<Word>,
    orders: Vec<Order>,
    /// It says "não", "menos" or "deixa" somewhere outside a text.
    denies: bool,
    /// The same, and of windows: "não fecha", "menos esta". "Sem salvar" is not that.
    excepts: bool,
    /// A "não" was just read, and whether anything came after it.
    not: Option<bool>,
}

/// How a window was said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cited {
    /// The word is of the request, and not maybe of a text or of what is not to be done.
    pub certain: bool,
    /// As a window, or by the name of its program as a place: nothing else is called that.
    pub sure: bool,
    /// After something was to be closed: it is not in the window that is.
    pub after: bool,
    /// Something was to be closed after it, so the request is over with it by then.
    pub falls: bool,
    /// What it may be instead, if the window in front has that.
    pub or: Option<Or>,
}

/// What else a word may be of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Or {
    /// "Clica no mapa": something that is called exactly that, or that and the next words.
    Called(Vec<String>),
    /// "Confere a agenda": anything with the word.
    Has(String),
}

impl Or {
    /// Whether it may be what is called `name`.
    pub fn is(&self, name: &str) -> bool {
        let name = fold_accents(name);
        let mut words = name.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
        match self {
            Self::Has(word) => words.any(|one| one == word),
            Self::Called(said) => {
                let words: Vec<&str> = words.filter(|word| !joins(word)).collect();
                !words.is_empty() && words.len() <= said.len() && words.iter().zip(said).all(|(one, said)| one == said)
            }
        }
    }
}

/// The windows that a request is about.
#[derive(Debug, Default)]
pub struct Windows {
    pub cited: HashMap<String, Cited>,
    /// Those that go by the same word, for each word that says more than one and none of them is in front.
    pub several: Vec<HashSet<String>>,
    /// Those to close or to put away, and those that are meant by a "fecha" alone after what was done in them.
    pub closes: HashSet<String>,
    pub then_closes: HashSet<String>,
    /// Those that only happen to be called like something in it.
    pub chance: HashSet<String>,
    /// Those that go by a word of it, and those that are the only one that does, whatever the word is about.
    pub heard: HashSet<String>,
    pub said: HashSet<String>,
    /// It is held to these windows.
    pub clear: bool,
    /// Something is to stay open: which ones are closed is a question.
    pub excepts: bool,
    /// Any window may be put elsewhere.
    pub arranges: bool,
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
    the: bool,
    any: bool,
    how: Option<How>,
    window: bool,
    after: usize,
}

impl Said {
    pub fn of(prompt: &str) -> Self {
        let mut said = Self { words: Vec::new(), orders: vec![Order::default()], denies: false, excepts: false, not: None };
        let mut at = Reading { begins: true, ..Reading::default() };
        for token in tokens(prompt) {
            match token {
                Token::Stop(c) => {
                    said.excepts |= said.not.take() == Some(true);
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
                    let of = |word| Word { word, how, order, after: at.after, dictated: at.dictated, text, the: true, any: false, denied: at.spares };
                    said.words.extend(words.into_iter().filter(|word| !leads(word)).map(of));
                    // The text is there, and what comes is not of it.
                    (at.dictated, at.told, at.how, at.window) = (false, false, None, false);
                    at.after += 1;
                }
                Token::Word(word) => said.reads(&word, &mut at),
            }
        }
        said.excepts |= said.not.take() == Some(true);
        said
    }

    /// Whether what is left of a request after a "não" is about its windows.
    fn after_not(&mut self, word: &str) {
        let Some(_) = self.not.filter(|_| !BEFORE.contains(&word)) else { return };
        match does(word) {
            Some(does) => self.excepts |= does == Does::Closes,
            None if NOT.contains(&word) || THEN.contains(&word) => {}
            None if leads(word) => {
                self.not = Some(true);
                return;
            }
            None => self.excepts = true,
        }
        self.not = None;
    }

    fn reads(&mut self, word: &str, at: &mut Reading) {
        let kind = does(word);
        if !at.dictated {
            self.after_not(word);
        }
        let now = self.orders.last().expect("there is one").does;
        let named = !leads(word) && !THEN.contains(&word) && !BEFORE.contains(&word);
        let new = if at.dictated {
            at.begins && kind.is_some()
        } else {
            // "vai fechar", "quero que copie", "sem fechar", and any verb where one may stand. After "menos o mapa e" it
            // may be another one to spare.
            let goes_on = kind.is_some() && at.how.is_none() && !at.noun && (now.is_none() || matches!(now, Some(Does::Other | Does::Goes)) && at.after == 0);
            kind.is_some() && (at.begins || at.not || goes_on) || at.begins && named && !at.spares
        };
        if (!at.dictated || new) && KEEPS.contains(&word) {
            self.denies = true;
            self.excepts |= !["mas", "but"].contains(&word);
        }
        if new {
            let negated = at.not;
            self.orders.push(Order { does: kind, negated, words: Vec::new() });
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
            if NOT.contains(&word) {
                (self.denies, self.not) = (true, Some(false));
            }
            if NOT.contains(&word) && at.how.is_none() {
                (at.not, at.spares, at.begins) = (true, true, begins);
                return;
            }
        }
        at.not = false;
        at.noun = SKIPPED.contains(&word) || OF.contains(&word);
        let any = ["um", "uma"].contains(&word);
        (at.the, at.any) = if at.noun { (!any && word != "de", any) } else if named { (at.the, at.any) } else { (false, false) };
        if PLACES.contains(&word) || THROUGH.contains(&word) {
            at.how = Some(How::Place);
        } else if OF.contains(&word) {
            at.how = at.how.or(Some(How::From));
        } else if WINDOW.contains(&word) {
            at.window = true;
        } else if named || WINDOWS.contains(&word) {
            let how = if at.window { How::Window } else { at.how.unwrap_or(How::Bare) };
            self.words.push(Word { word: word.into(), how, order: self.orders.len() - 1, after: at.after, dictated: at.dictated, text: at.told, the: at.the, any: at.any, denied: at.spares });
            (at.how, at.window, at.the, at.any) = (None, false, false, false);
            at.after += 1;
        }
    }

    /// Whether something is closed before the order `at`: what comes after it is in another window.
    fn closes_before(&self, at: usize) -> bool {
        self.orders[..at].iter().any(Order::closes)
    }

    /// Whether something is closed in the order `at`, or after it.
    fn closes_from(&self, at: usize) -> bool {
        self.orders[at..].iter().any(Order::closes)
    }

    /// Whether the word at `at` stands where a place does.
    fn is_place(&self, at: usize) -> bool {
        let word = &self.words[at];
        !word.text && (word.how != How::Bare || !word.denied && word.after == 0 && !word.any && !word.dictated && self.orders[word.order].does == Some(Does::Goes))
    }

    /// Whether the place at `at` is of the request, and not maybe of a text without quotes: where that goes is the first
    /// thing after the order, or the last.
    fn is_certain(&self, at: usize) -> bool {
        let word = &self.words[at];
        !word.denied && (!word.dictated || word.how != How::From && (word.after == 0 || self.words.get(at + 1).is_none_or(|next| next.order != word.order)))
    }

    /// The windows that it is about. The request begins in `start`.
    pub fn windows(&self, wm: &WmState, start: Option<&str>) -> Windows {
        let mut found = Windows { excepts: self.excepts && self.orders.iter().any(|order| order.does == Some(Does::Closes)), ..Windows::default() };
        let known: Vec<Known> = wm.windows.iter().map(Known::of).collect();
        let mut cited_in: Vec<HashSet<String>> = vec![HashSet::new(); self.orders.len()];
        // Every place it names is one window.
        let mut clear = !self.denies;
        for (at, said) in self.words.iter().enumerate() {
            let word = said.word.as_str();
            let order = &self.orders[said.order];
            // The name of a program is of its windows, whatever else is written in a title.
            let mut of: Vec<&Known> = known.iter().filter(|w| w.is_called(word)).collect();
            if of.is_empty() {
                of = known.iter().filter(|w| w.title.contains(word)).collect();
            }
            if of.len() > 1 && order.has(ANOTHER) {
                of.retain(|w| Some(w.id) != start);
            }
            if EMPTY.contains(&format!(" {word} ")) && said.how != How::Window {
                continue;
            }
            if let ([one], false) = (of.as_slice(), said.denied) {
                found.said.insert(one.id.to_string());
            }
            let place = self.is_place(at);
            let certain = place && self.is_certain(at);
            // "Confere a agenda"
            let first = said.after == 0 || said.after == 1 && order.does.is_none();
            let maybe = !place && said.the && first && said.how == How::Bare && !said.text && !said.dictated && !said.denied;
            // "clica em Comprar" is no place.
            clear &= !(place && matches!(said.how, How::Place | How::Window)) || order.does == Some(Does::Clicks) && said.after == 0 || certain && !of.is_empty();
            if !place && !maybe {
                found.chance.extend(of.iter().map(|w| w.id.to_string()));
            }
            if of.is_empty() || !place && !maybe {
                continue;
            }
            let ids = || of.iter().map(|w| w.id.to_string());
            if certain || maybe {
                found.heard.extend(ids());
            }
            if of.len() > 1 {
                let in_front = of.iter().any(|w| Some(w.id) == start);
                clear &= in_front || !certain;
                if in_front {
                    // That is the one meant.
                    found.chance.extend(ids());
                } else if (certain || maybe) && !self.denies {
                    found.several.push(ids().collect());
                }
                continue;
            }
            let id = of[0].id.to_string();
            let first_click = order.does == Some(Does::Clicks) && said.after == 0;
            let sure = certain && (said.how == How::Window || !said.dictated && order.has(BEHIND) || said.how == How::Place && of[0].app.contains(word) && !first_click);
            let or = if maybe {
                Some(Or::Has(word.to_string()))
            } else {
                (first_click && !sure).then(|| Or::Called(order.words.iter().skip_while(|more| *more != word).filter(|more| !joins(more)).cloned().collect()))
            };
            let (before, after) = (self.closes_before(said.order), self.closes_from(said.order));
            if certain || maybe {
                cited_in[said.order].insert(id.clone());
            }
            let one = found.cited.entry(id).or_insert_with(|| Cited { falls: true, or: or.clone(), ..Cited::default() });
            one.certain |= certain;
            one.sure |= sure;
            one.after |= (certain || maybe) && before;
            one.falls &= !before && after;
            one.or = one.or.take().filter(|_| or.is_some());
        }
        // "no Chrome, na loja": of the two, the one that says more.
        let cited = &found.cited;
        found.several.retain(|several| !several.iter().any(|id| cited.get(id).is_some_and(|cited| cited.certain)));
        found.clear = clear && found.several.is_empty() && found.cited.values().any(|cited| cited.certain);
        found.chance.retain(|id| !found.cited.contains_key(id) && Some(id.as_str()) != start);
        found.arranges = self.denies || self.orders.iter().any(|order| order.has(WINDOWS) || order.has(ALL));
        for (at, order) in self.orders.iter().enumerate().filter(|(_, order)| order.closes()) {
            let objects: Vec<&Word> = self.words.iter().filter(|word| word.order == at && !word.denied && !word.text && !EMPTY.contains(&format!(" {} ", word.word))).collect();
            if let Some(all) = order.all_of(&known, start) {
                found.closes.extend(all);
            } else if objects.iter().all(|word| WINDOWS.contains(&word.word.as_str())) && !order.has(ALL) && !order.has(OTHERS) {
                // "salva isso no diário e fecha"
                found.then_closes.extend(cited_in[..at].iter().rev().find(|ids| !ids.is_empty()).into_iter().flatten().cloned());
            }
            // "o mapa da cidade" is that map, and "a compra do mercado" is no window of the market.
            let is = |word: &&&Word, w: &Known| w.is_called(&word.word) || w.title.contains(&word.word);
            let heads: Vec<&&Word> = objects.iter().filter(|word| matches!(word.how, How::Bare | How::Window)).collect();
            for word in &heads {
                let of: Vec<&Known> = known.iter().filter(|w| is(word, w)).collect();
                let narrowed: Vec<&&Known> = of.iter().filter(|w| objects.iter().filter(|more| more.how == How::From || more.after > word.after).any(|more| is(&more, w))).collect();
                match (of.len(), narrowed.len()) {
                    (1, _) => drop(found.closes.insert(of[0].id.to_string())),
                    (_, 1) => drop(found.closes.insert(narrowed[0].id.to_string())),
                    _ => {}
                }
            }
        }
        if found.excepts {
            // "Fecha tudo menos esta."
            found.closes.clear();
            found.then_closes.clear();
        }
        found
    }

    /// Whether it says to go to a desktop, and the number of it if it says one.
    pub fn desktop(&self) -> Option<Option<i32>> {
        const NUMBERS: [&[&str]; 9] = [
            &["primeira", "um"], &["segunda", "dois"], &["terceira", "tres"], &["quarta", "quatro"], &["quinta", "cinco"], &["sexta", "seis"], &["setima", "sete"], &["oitava", "oito"], &["nona", "nove"],
        ];
        let number = |word: &str| word.parse().ok().or_else(|| NUMBERS.iter().position(|names| names.contains(&word)).and_then(|at| i32::try_from(at + 1).ok()));
        self.orders.iter().filter(|order| !order.negated).find_map(|order| {
            let at = order.words.iter().position(|word| ["area", "areas", "workspace", "desktop"].contains(&word.as_str()))?;
            let near = |from: usize, to: usize| order.words[from..to.min(order.words.len())].iter().find_map(|word| number(word));
            Some(near(at + 1, at + 5).or_else(|| near(at.saturating_sub(1), at)))
        })
    }
}

impl Order {
    /// "fecha tudo", "as duas janelas", "todas as outras", "todas as janelas do Chrome". `None` when it says anything
    /// else, as "salva tudo" or "fecha duas horas depois" do.
    fn all_of(&self, known: &[Known], start: Option<&str>) -> Option<HashSet<String>> {
        let mut words = self.words.iter().map(String::as_str).filter(|word| !SKIPPED.contains(word)).peekable();
        let (mut all, mut others, mut count) = (false, false, None);
        // "as janelas todas"
        words.next_if(|word| WINDOWS.contains(word));
        while let Some(word) = words.next_if(|word| ALL.contains(word) || OTHERS.contains(word)) {
            all = true;
            others |= OTHERS.contains(&word);
            count = count.or(match word {
                "duas" | "dois" | "ambas" | "ambos" | "both" => Some(2),
                "tres" => Some(3),
                _ => None,
            });
        }
        if !all {
            return None;
        }
        words.next_if(|word| WINDOWS.contains(word));
        let of: Vec<&Known> = match words.next() {
            None => known.iter().collect(),
            Some(next) if THEN.contains(&next) || NOT.contains(&next) => known.iter().collect(),
            Some(next) if OF.contains(&next) || PLACES.contains(&next) => {
                let name = words.next()?;
                known.iter().filter(|w| w.is_called(name) || w.title.contains(name)).collect()
            }
            Some(_) => return None,
        };
        let of: Vec<&Known> = of.into_iter().filter(|w| !others || Some(w.id) != start).collect();
        // "As duas janelas" of five is a question.
        (count.is_none_or(|count| count == of.len())).then(|| of.iter().map(|w| w.id.to_string()).collect())
    }
}

/// What a window goes by.
struct Known<'a> {
    id: &'a str,
    /// The names of its program, and those that other things have as well.
    app: HashSet<String>,
    loose: HashSet<String>,
    title: HashSet<String>,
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
        Self { id: &w.id, app: own, loose, title: words_of(&w.title) }
    }

    fn is_called(&self, word: &str) -> bool {
        self.app.contains(word) || self.loose.contains(word)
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

    fn sorted<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<String> {
        let mut ids: Vec<String> = ids.into_iter().cloned().collect();
        ids.sort();
        ids
    }

    /// The request begins in the window 0.
    fn read(prompt: &str, windows: &[(&str, &str)]) -> Windows {
        Said::of(prompt).windows(&screen(windows), Some("0"))
    }

    const OPEN: &[(&str, &str)] = &[
        ("Rascunho", "org.lumeos.Edit"), ("Diário de Ana", "firefox"), ("Mapa do bairro", "google-chrome"), ("Conversas", "org.telegram.desktop"), ("Loja do Zé", "chromium"),
        ("Reunião semanal - Meet", "brave-browser"), ("Bloco de anotações", "org.gnome.TextEditor"), ("Agenda", "org.gnome.Calendar"), ("Orçamento - Vendas", "org.gnome.Papers"),
        ("WhatsApp", "vivaldi"), ("Planilha de gastos", "org.asterly.Gridcraft"), ("Relatório anual", "librewolf"),
    ];

    /// `s`: nothing else is called that. `c`: a place. `m`: unless the window in front has it. `d`: it may be of a text, or of
    /// what is not to be done.
    fn cited(read: &Windows) -> Vec<(String, char)> {
        let how = |cited: &Cited| if cited.sure { 's' } else if cited.certain { 'c' } else if matches!(cited.or, Some(Or::Has(_))) { 'm' } else { 'd' };
        let mut all: Vec<_> = read.cited.iter().map(|(id, cited)| (id.clone(), how(cited))).collect();
        all.sort_by_key(|(id, _)| id.parse::<u32>().unwrap());
        all
    }

    #[test]
    fn a_window_is_said_by_its_place_in_the_request_with_any_verb() {
        for (prompt, expected) in [
            ("Na janela do bloco, clique na anotação e escreva: Comprar tinta.", &[("6", 's')][..]),
            ("Clique no bloco que está atrás e, na anotação dele, escreva: Comprar tinta.", &[("6", 's')]),
            ("Vá para a janela do mapa.", &[("2", 's')]),
            ("Pegue o código do pedido no Chrome e resgate no Firefox.", &[("1", 's'), ("2", 's')]),
            ("Clique na anotação que está aberta no Firefox e escreva: oi", &[("1", 's')]),
            ("clica em Enviar no Chrome", &[("2", 's')]),
            ("escreve oi no Telegram", &[("3", 's')]),
            ("manda oi pelo Telegram", &[("3", 's')]),
            ("cola na outra janela do Chrome", &[("2", 's')]),
            ("Me abre o Telegram", &[("3", 'c')]),
            // R-JANELA-NOVA P2
            ("Manda oi no WhatsApp", &[("9", 'c')]),
            ("Escreve oi no diário", &[("1", 'c')]),
            ("Escreve no diário: comprar pão", &[("1", 'c')]),
            ("Pesquisa tênis na loja", &[("4", 'c')]),
            ("Digita 10 no orçamento", &[("8", 'c')]),
            ("Na loja, clica em Comprar", &[("4", 'c')]),
            ("No diário, clica em Salvar", &[("1", 'c')]),
            ("Entra na loja e clica em Comprar", &[("4", 'c')]),
            ("Anota no diário que amanhã tem jogo", &[("1", 'c')]),
            ("Traz a loja para frente", &[("4", 'c')]),
            ("Me mostra o mapa", &[("2", 'c')]),
            ("Me copia o preço da loja", &[("4", 'c')]),
            ("Põe isso no diário", &[("1", 'c')]),
            ("Abre a loja e clica em Comprar", &[("4", 'c')]),
            ("Copia o preço da loja e do mapa", &[("2", 'c'), ("4", 'c')]),
            ("Soma a coluna B da planilha", &[("10", 'c')]),
            ("Clica no mapa e aumenta o zoom", &[("2", 'c')]),
            ("Dá uma olhada no orçamento", &[("8", 'c')]),
            ("Responde na loja que sim", &[("4", 'c')]),
            ("cola no editor", &[("0", 'c')]),
            // the object itself
            ("Marca a reunião de sexta na agenda", &[("5", 'm'), ("7", 'c')]),
            ("Salva o relatório anual e fecha", &[("11", 'm')]),
            ("Você pode conferir o orçamento?", &[("8", 'm')]),
            ("Confere a agenda", &[("7", 'm')]),
            // R-JANELA-NOVA Q3: who gets the text comes after where it goes
            ("Manda oi no WhatsApp para a Ana", &[("9", 'd')]),
            ("Manda bom dia no Telegram pro Paulo", &[("3", 'd')]),
            ("Manda uma mensagem no Telegram dizendo que já vou", &[("3", 'd')]),
            ("Manda oi no grupo do Telegram", &[("3", 'd')]),
            ("Responde a Ana no Telegram com oi", &[("3", 'd')]),
            ("Escreve comprar pão no diário de Ana", &[("1", 'd')]),
            // Q2: what is not to be closed is no less a place
            ("Vai na loja e clica em Comprar, mas não fecha a janela da loja", &[("4", 'c')]),
            ("Copia o preço da loja sem fechar a loja e cola no diário", &[("1", 'c'), ("4", 'c')]),
            ("Não esquece de mandar oi no Telegram", &[("3", 'd')]),
            ("Não deixa de anotar no diário", &[("1", 'd')]),
            ("Se não achar na loja, procura no mapa", &[("2", 'c'), ("4", 'd')]),
            ("Não usa o Telegram, manda no mapa", &[("2", 'c')]),
        ] {
            let read = read(prompt, OPEN);
            assert_eq!(cited(&read), expected.iter().map(|(id, how)| ((*id).to_string(), *how)).collect::<Vec<_>>(), "{prompt}: {read:?}");
        }
    }

    #[test]
    fn a_word_that_is_no_place_only_happens_to_be_the_name_of_a_window() {
        for (prompt, chance) in [
            ("compra uma agenda", &["7"][..]),
            ("desenha um mapa", &["2"]),
            ("Escreve que fui na loja, salva e fecha", &["4"]),
            ("Escreve: compra na loja e fecha", &["4"]),
            ("escreve: a loja fechou", &["4"]),
            ("responde que a reunião ficou para amanhã e fecha", &["5"]),
            ("manda \"vi o mapa na loja\" e fecha", &["2", "4"]),
            ("clica em \"Ver agenda\"", &["7"]),
            ("Não usa o Telegram", &["3"]),
            ("fecha tudo menos o mapa", &["2"]),
            ("Salva tudo e fecha", &[]),
            ("salva isso, fecha e me diz como ficou", &[]),
            ("clica em Salvar", &[]),
            ("rola até o final", &[]),
            ("copia o texto e a lista", &[]),
        ] {
            let read = read(prompt, OPEN);
            assert_eq!((sorted(&read.chance), read.cited.len()), (chance.iter().map(|id| (*id).to_string()).collect::<Vec<_>>(), 0), "{prompt}: {read:?}");
        }
    }

    #[test]
    fn a_request_is_held_to_its_windows_only_while_it_is_clear() {
        for prompt in ["Marca a reunião na agenda", "Copia o preço da loja e cola no diário", "Na loja, clica em Comprar", "Clica no mapa e aumenta o zoom", "escreve oi no Telegram", "clica em Enviar no Chrome", "salva no rascunho", "abre a loja"] {
            assert!(read(prompt, OPEN).clear, "{prompt}");
        }
        for prompt in [
            "salva isto", "Manda oi para a Ana", "Manda oi no WhatsApp para a Ana", "Copia o preço da loja e cola no xadrez", "Copia o preço da loja sem fechar a loja e cola no diário", "confere a agenda",
            "Não esquece de mandar oi no Telegram", "Copia o preço da loja, mas cola no diário", "fecha tudo menos o mapa",
        ] {
            assert!(!read(prompt, OPEN).clear, "{prompt}");
        }
    }

    #[test]
    fn what_may_be_instead_is_the_whole_name_or_a_word_of_it() {
        let or = |prompt: &str, id: &str| read(prompt, OPEN).cited[id].or.clone();
        let called = or("Clica no mapa e aumenta o zoom", "2").unwrap();
        assert!(called.is("Mapa") && called.is("o MAPA") && !called.is("Mapa do site") && !called.is("Ver mapa") && !called.is(""));
        assert!(or("Clica no mapa do site", "2").unwrap().is("Mapa do site"));
        let has = or("Confere a agenda", "7").unwrap();
        assert!(has.is("Agenda de sexta") && has.is("Nova agenda") && !has.is("Agendar"));
        assert!(or("Marca isso na agenda", "7").is_none() && or("Confere a agenda e marca na agenda", "7").is_none());
    }

    #[test]
    fn what_comes_after_something_is_closed_is_in_another_window() {
        // whether the window is said after something was to be closed
        for (prompt, id, after) in [
            ("Grave e feche o rascunho, e depois clique no terceiro carimbo do Diário.", "1", true), ("Feche isto e clique no diário", "1", true), ("fecha, clica no diário e escreve oi", "1", true),
            ("fecha a nota e aperta o segundo botão da Planilha", "10", true), ("minimiza essa e abre a agenda", "7", true), ("Encerra o editor, vai na loja e compra o tênis", "4", true),
            ("fecha o rascunho e anota no diário que acabou", "1", true), ("Feche este documento e me mostra o orçamento", "8", true), ("fecha aqui e responde no Telegram", "3", true),
            ("esconde essa janela e soma os valores da planilha", "10", true), ("fecha isso e, na loja, clica em Comprar", "4", true), ("feche o rascunho e confirme na agenda", "7", true),
            // R-JANELA-NOVA P1: what is closed comes last
            ("Copia o texto da reunião e fecha", "5", false), ("Copia a lista da loja e fecha", "4", false), ("Clica em Ver no mapa e fecha", "2", false), ("Salva na planilha e fecha", "10", false),
            ("marca na agenda e fecha", "7", false), ("clica no diário e feche", "1", false),
            // only a part of the window is closed, or nothing is
            ("feche a aba e clique no diário", "1", false), ("não fecha nada e clica no diário", "1", false),
        ] {
            assert_eq!(read(prompt, OPEN).cited.get(id).map(|cited| cited.after), Some(after), "{prompt}");
        }
        // whether it is over by the time something was closed
        for (prompt, falls) in [("Copia a lista da agenda e fecha", true), ("Marca na agenda", false), ("Feche isto e marca na agenda", false), ("Termina aqui e abre a agenda", false), ("Mata essa janela e continua na agenda", false), ("Marca na agenda e não fecha", false)] {
            assert_eq!(read(prompt, OPEN).cited["7"].falls, falls, "{prompt}");
        }
    }

    #[test]
    fn when_a_window_is_to_stay_open_none_is_picked_to_close() {
        let three = [("Rascunho", "org.lumeos.Edit"), ("Mapa", "firefox"), ("Loja", "google-chrome"), ("Conversas", "org.telegram.desktop")];
        for prompt in [
            "Fecha tudo menos o mapa", "fecha tudo, exceto a loja", "Fecha todas menos esta", "Fecha tudo menos essa janela", "Fecha tudo mas deixa o mapa", "fecha todas menos mapa e loja", "fecha tudo sem fechar o mapa",
            "Não fecha o Telegram", "clica em Salvar sem fechar a loja",
        ] {
            let read = read(prompt, &three);
            assert!(read.excepts && read.closes.is_empty() && read.then_closes.is_empty(), "{prompt}: {read:?}");
        }
        for (prompt, closes) in [("Não, fecha o mapa", &["1"][..]), ("fecha o mapa sem salvar", &["1"]), ("não salva e fecha o mapa", &["1"]), ("escreve que não vou e fecha", &[]), ("não clica em nada", &[])] {
            let read = read(prompt, &three);
            assert_eq!((read.excepts, sorted(&read.closes)), (false, closes.iter().map(|id| (*id).to_string()).collect()), "{prompt}");
        }
    }

    #[test]
    fn what_is_closed_is_what_the_order_to_close_says() {
        let windows = [("Rascunho", "org.lumeos.Edit"), ("Mapa da cidade", "google-chrome"), ("Mapa do metrô", "google-chrome"), ("Receita", "firefox")];
        for (prompt, closes) in [
            ("fecha a receita", &["3"][..]), ("fecha o mapa do metrô", &["2"]), ("minimiza a receita e o rascunho", &["0", "3"]), ("fecha a janela da receita", &["3"]), ("feche o Firefox", &["3"]),
            ("fecha tudo", &["0", "1", "2", "3"]), ("fecha as janelas todas", &["0", "1", "2", "3"]), ("fecha as janelas", &[]), ("Fecha todas as outras janelas", &["1", "2", "3"]), ("fecha as outras", &["1", "2", "3"]), ("Fecha todas as janelas do Chrome", &["1", "2"]), ("fecha as duas janelas do Chrome", &["1", "2"]),
            ("escreve oi e fecha tudo", &["0", "1", "2", "3"]), ("salva e fecha todas as janelas, por favor", &["0", "1", "2", "3"]),
            // two go by it, or it is something else
            ("fecha o mapa", &[]), ("fecha o Chrome", &[]), ("fecha as duas janelas", &[]), ("fecha isto", &[]), ("fecha a aba da receita", &[]), ("fecha a compra na receita", &[]), ("fecha a conta da receita", &[]),
            // R-JANELA-NOVA N2
            ("Salva tudo e fecha", &[]), ("Seleciona tudo, copia e fecha", &[]), ("espera duas horas e fecha", &[]), ("escreve oi, tudo bem? e fecha", &[]), ("fecha duas horas depois", &[]), ("fecha todas as abas", &[]),
            ("copia todas as janelas e fecha", &[]), ("fecha isto e salva tudo", &[]), ("escreve fecha tudo", &[]),
        ] {
            assert_eq!(sorted(&read(prompt, &windows).closes), sorted(&closes.iter().map(|id| (*id).to_string()).collect::<Vec<_>>()), "{prompt}");
        }
        assert_eq!(sorted(&read("Salva a receita e fecha", &windows).then_closes), ["3"]);
        assert!(read("Salva a receita e fecha a janela do rascunho", &windows).then_closes.is_empty());
    }

    #[test]
    fn a_name_that_more_than_one_goes_by_is_a_question_unless_one_is_in_front() {
        let twins = screen(&[("Agenda - Ana", "firefox"), ("Agenda - Bia", "firefox"), ("Mapa", "google-chrome"), ("Firefox: baixar", "vivaldi")]);
        let read = |prompt: &str, start| Said::of(prompt).windows(&twins, start);
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_string()).collect::<Vec<_>>();
        for (prompt, several) in [("marca na agenda", &["0", "1"][..]), ("abre a agenda", &["0", "1"]), ("clica em Enviar no Firefox", &["0", "1"]), ("cola no navegador", &["0", "1", "2", "3"])] {
            let asks = read(prompt, None);
            assert_eq!((asks.several.len(), sorted(&asks.several[0]), asks.cited.len(), asks.clear), (1, ids(several), 0, false), "{prompt}");
            // the one in front is meant, and no question comes of it
            let own = read(prompt, Some("0"));
            assert!(own.several.is_empty() && !own.chance.contains("0") && own.chance.contains("1"), "{prompt}: {own:?}");
        }
        assert_eq!((read("cola na outra janela do Firefox", Some("0")).cited.keys().cloned().collect::<Vec<_>>(), read("marca na agenda da Bia", None).several.len()), (ids(&["1"]), 1));
        assert!(read("cola na janela do mapa no navegador", None).several.is_empty(), "the title says which");
        assert!(read("compra uma agenda", None).several.is_empty() && read("não marca na agenda", None).several.is_empty());
        // one that begins with a letter that is not of the alphabet of ASCII
        assert_eq!(Said::of("cola no ωmega").windows(&screen(&[("A", "ωmega"), ("B", "ωmega")]), None).several.len(), 1);
        assert!(Said::of("cola no navegador").windows(&screen(&[("A", "gimp"), ("B", "firefox")]), None).cited.contains_key("1"));
    }

    #[test]
    fn a_desktop_is_said_in_words() {
        for (prompt, desktop) in [
            ("vai para a área 2 e escreve oi", Some(Some(2))), ("vá para a segunda área de trabalho", Some(Some(2))), ("troca de área de trabalho", Some(None)),
            ("vai para o workspace três", Some(Some(3))), ("fecha a janela", None), ("escreve área 2", None), ("abre um app na área 2", Some(Some(2))),
        ] {
            assert_eq!(Said::of(prompt).desktop(), desktop, "{prompt}");
        }
    }
}
