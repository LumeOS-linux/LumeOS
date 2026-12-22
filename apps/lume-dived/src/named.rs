// SPDX-License-Identifier: GPL-3.0-or-later
//! Which windows a request is about, in the words of the user alone.
//!
//! The windows that are open and the place of a word decide, and not what is to be done: "na loja", "o carimbo do
//! Diário" and "abre a loja" say a window when a single one goes by that name. Such a word may as well be of a button
//! or of something in the window in front, so it only makes a candidate: `daemon` says when one counts. What the user
//! says to spare counts for nothing and is never closed. A text that is dictated names only where it goes.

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
    /// A text comes.
    Writes,
    /// It only ends a text that is dictated: "escreve oi e salva". One that is missing here makes the text longer, so
    /// fewer windows are named, and never more.
    Other,
}

const ORDERS: &[(Does, &str)] = &[
    (Does::Closes, " fecha feche fechar minimiza minimize minimizar esconde esconda esconder encerra encerre encerrar close hide "),
    (Does::Clicks, " clica clique clicar aperta aperte apertar pressiona pressione pressionar toca toque tocar click press "),
    (Does::Writes, " escreve escreva escrever digita digite digitar manda mande mandar envia envie enviar pesquisa pesquise pesquisar busca busque buscar responde responda responder write type send search "),
    (
        Does::Other,
        " vai va ir volta volte voltar abre abra abrir troca troque trocar muda mude mudar mostra mostre mostrar foca foque focar usa use usar ponha poe coloca coloque colocar bota bote deixa deixe \
          move mova mover escolhe escolha escolher cola cole colar copia copie copiar pega pegue pegar le leia ler ve veja ver confirma confirme confirmar resgata resgate resgatar continua continue \
          compra compre comprar preenche preencha preencher faz faca fazer salva salve salvar guarda guarde guardar grava grave gravar seleciona selecione selecionar marca marque marcar anexa anexe \
          anexar espera espere esperar baixa baixe baixar apaga apague apagar remove remova remover desfaz desfaca procura procure procurar rola role rolar arrasta arraste arrastar imprime imprima \
          imprimir diz diga dizer tira tire tirar cria crie criar adiciona adicione adicionar anota anote anotar entra entre entrar traz traga trazer soma some somar open go switch show paste copy \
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
const BEHIND: &[&str] = &["atras", "lado", "behind", "beside"];
const ALL: &[&str] = &["tudo", "todas", "todos", "ambas", "ambos", "duas", "dois", "tres", "all", "both", "everything"];
const OTHERS: &[&str] = &["outras", "outros", "others", "other", "resto"];

/// Words that are of no window, wherever they stand.
const EMPTY: &str = " agora ainda algo algum alguma antes aqui area areas assim cada como dela dele desktop duas embaixo frente hoje isso isto mais meio mesma mesmo muito nela nele nova novo onde \
     primeira primeiro quando qual quem segunda segundo seguida sempre sobre terceira terceiro todas todos tudo ultima ultimo workspace ";
/// Things that are in most windows. After an order that is about something else they say none, unless they are a place.
const COMMON: &str = " arquivo arquivos barra botao campo campos canto carrinho chat coisa coluna comentario conta contato conversa codigo documento documentos email endereco entrada enter favoritos \
     formulario foto fotos grupo historico icone imagem inicio internet item itens lista linha link links mensagem mensagens menu nome nota notas opcao opcoes painel pasta pastas pedido pedidos \
     perfil planilha planilhas preco produto rascunho recado resposta resultado rodape senha tabela tarefa tarefas teclado tela tempo texto tipo titulo topo usuario valor video videos zoom \
     page home mail list file files folder field button text title ";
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
    /// The user said to leave it alone.
    spared: bool,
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
}

/// How a window was said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cited {
    /// As a window, or by the name of its program as a place: nothing else is called that.
    pub sure: bool,
    /// After something was to be closed: it is not in the window that is.
    pub after: bool,
    /// The word, when it is what is to be clicked and may be a button.
    pub button: Option<String>,
}

/// The windows that a request is about.
#[derive(Debug, Default)]
pub struct Windows {
    pub cited: HashMap<String, Cited>,
    /// Those that go by the same word, for each word that says more than one.
    pub several: Vec<HashSet<String>>,
    /// Those of a program that was named and has more than one, what it is called, and whether that was after something
    /// was to be closed.
    pub programs: HashMap<String, (String, bool)>,
    /// Those to close or to put away, and those that are meant by a "fecha" alone after what was done in them.
    pub closes: HashSet<String>,
    pub then_closes: HashSet<String>,
    /// Those the user said to leave alone.
    pub spared: HashSet<String>,
    /// Those that go by any word of it.
    pub heard: HashSet<String>,
}

enum Token {
    Word(String),
    /// Something between quotes.
    Quoted,
    Stop(char),
}

fn tokens(prompt: &str, quotes: bool) -> Vec<Token> {
    let mut tokens = Vec::new();
    let (mut quoted, mut word) = (None, String::new());
    for c in fold_accents(prompt).chars().chain(['\n']) {
        if let Some(end) = quoted {
            if c == end {
                quoted = None;
                tokens.push(Token::Quoted);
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
            '"' if quotes => quoted = Some('"'),
            '\u{201c}' if quotes => quoted = Some('\u{201d}'),
            '\u{ab}' if quotes => quoted = Some('\u{bb}'),
            ',' | '.' | ';' | ':' | '!' | '?' | '\n' => tokens.push(Token::Stop(c)),
            _ => {}
        }
    }
    tokens
}

fn does(word: &str) -> Option<Does> {
    ORDERS.iter().find(|(_, words)| words.contains(&format!(" {word} "))).map(|(does, _)| *does)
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
    how: Option<How>,
    window: bool,
    after: usize,
}

impl Said {
    pub fn of(prompt: &str) -> Self {
        let mut said = Self { words: Vec::new(), orders: vec![Order::default()] };
        let mut at = Reading { begins: true, ..Reading::default() };
        for token in tokens(prompt, true) {
            match token {
                Token::Stop(c) => {
                    at.told |= c == ':' && at.dictated;
                    at.begins = !(c == ':' && at.dictated);
                    // "Não, fecha isto."
                    at.spares &= !at.not;
                    (at.not, at.noun, at.how, at.window) = (false, false, None, false);
                }
                Token::Quoted => {
                    // The text is there, and what comes is not of it.
                    (at.dictated, at.told, at.how, at.window) = (false, false, None, false);
                    at.after += 1;
                }
                Token::Word(word) => said.reads(&word, &mut at),
            }
        }
        said
    }

    /// The answer to a question of the Dive, "na loja" or "Loja do Zé": every word is of a window. `None` when it says
    /// what to do, for then it is a request of its own.
    pub fn answer(prompt: &str) -> Option<Self> {
        const GOES_ON: &[&str] = &["continua", "continue", "segue", "sim", "ok", "eh", "yes"];
        let words: Vec<String> = tokens(prompt, false).into_iter().filter_map(|token| if let Token::Word(word) = token { Some(word) } else { None }).collect();
        let words: Vec<String> = words.into_iter().filter(|word| !GOES_ON.contains(&word.as_str())).collect();
        if words.len() > 6 || words.iter().any(|word| NOT.contains(&word.as_str())) || words.first().is_some_and(|word| does(word).is_some() || BEFORE.contains(&word.as_str())) {
            return None;
        }
        let words = words.into_iter().filter(|word| !leads(word)).map(|word| Word { word, how: How::Window, order: 0, after: 0, dictated: false, spared: false }).collect::<Vec<_>>();
        (!words.is_empty()).then(|| Self { words, orders: vec![Order::default()] })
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
            kind.is_some() && (at.begins || at.not || goes_on) || at.begins && named && !at.spares
        };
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
            if NOT.contains(&word) && at.how.is_none() {
                (at.not, at.spares, at.begins) = (true, true, begins);
                return;
            }
        }
        at.not = false;
        at.noun = SKIPPED.contains(&word) || OF.contains(&word);
        if PLACES.contains(&word) || THROUGH.contains(&word) {
            at.how = Some(How::Place);
        } else if OF.contains(&word) {
            at.how = at.how.or(Some(How::From));
        } else if WINDOW.contains(&word) {
            at.window = true;
        } else if named || WINDOWS.contains(&word) {
            if !at.told {
                let how = if at.window { How::Window } else { at.how.unwrap_or(How::Bare) };
                self.words.push(Word { word: word.into(), how, order: self.orders.len() - 1, after: at.after, dictated: at.dictated, spared: at.spares });
            }
            (at.how, at.window) = (None, false);
            at.after += 1;
        }
    }

    /// Whether something is closed before the order `at`: what comes after it is in another window.
    fn closes_before(&self, at: usize) -> bool {
        self.orders[..at].iter().any(Order::closes)
    }

    /// Whether the word at `at` may say a window.
    fn may_say(&self, at: usize) -> bool {
        let word = &self.words[at];
        let is = |words: &str| words.contains(&format!(" {} ", word.word));
        if word.how == How::Window {
            return true;
        }
        if is(EMPTY) {
            return false;
        }
        if word.dictated {
            // Where the text goes is the first thing after the order, or the last.
            return word.how == How::Place && (word.after == 0 || self.words.get(at + 1).is_none_or(|next| next.order != word.order));
        }
        word.how != How::Bare || word.after == 0 || !is(COMMON)
    }

    /// The windows that it is about. The request begins in `start`.
    pub fn windows(&self, wm: &WmState, start: Option<&str>) -> Windows {
        let mut found = Windows::default();
        let known: Vec<Known> = wm.windows.iter().map(Known::of).collect();
        let mut cited_in: Vec<HashSet<String>> = vec![HashSet::new(); self.orders.len()];
        for (at, said) in self.words.iter().enumerate() {
            let word = said.word.as_str();
            let order = &self.orders[said.order];
            // The name of a program is of its windows, whatever else is written in a title.
            let mut of: Vec<&Known> = known.iter().filter(|w| w.is_called(word)).collect();
            let by_app = !of.is_empty();
            if !by_app {
                of = known.iter().filter(|w| w.title.contains(word)).collect();
            }
            let ids = || of.iter().map(|w| w.id.to_string());
            if said.spared {
                found.spared.extend(ids());
                continue;
            }
            if of.is_empty() || !self.may_say(at) {
                continue;
            }
            found.heard.extend(ids());
            let after = self.closes_before(said.order);
            if of.len() > 1 {
                found.several.push(ids().collect());
                if by_app && of.iter().all(|w| w.of == of[0].of) {
                    found.programs.extend(ids().map(|id| (id, (capital(word), after))));
                    cited_in[said.order].extend(ids());
                }
                continue;
            }
            let id = of[0].id.to_string();
            let first_click = order.does == Some(Does::Clicks) && said.after == 0;
            let behind = !said.dictated && order.has(BEHIND);
            let sure = said.how == How::Window || behind || said.how == How::Place && of[0].app.contains(word) && !first_click;
            let button = (first_click && !sure).then(|| word.to_string());
            cited_in[said.order].insert(id.clone());
            let one = found.cited.entry(id).or_insert_with(|| Cited { button: button.clone(), ..Cited::default() });
            one.sure |= sure;
            one.after |= after;
            one.button = one.button.take().filter(|_| button.is_some());
        }
        for (at, order) in self.orders.iter().enumerate().filter(|(_, order)| order.closes()) {
            let objects: Vec<&Word> = self.words.iter().filter(|word| word.order == at && !word.spared && !EMPTY.contains(&format!(" {} ", word.word))).collect();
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
        found.closes.retain(|id| !found.spared.contains(id));
        found.then_closes.retain(|id| !found.spared.contains(id));
        found.cited.retain(|id, _| !found.spared.contains(id));
        found.programs.retain(|id, _| !found.spared.contains(id));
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
    /// else, as "salva tudo" or "fecha duas horas depois" do. Whoever is spared is taken out later.
    fn all_of(&self, known: &[Known], start: Option<&str>) -> Option<HashSet<String>> {
        let mut words = self.words.iter().map(String::as_str).filter(|word| !SKIPPED.contains(word)).peekable();
        let (mut all, mut others, mut count) = (false, false, None);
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

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// What a window goes by.
struct Known<'a> {
    id: &'a str,
    /// Its program, the names of that, and those that other things have as well.
    of: &'a str,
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
        let (common, own): (HashSet<String>, HashSet<String>) = of_app(&app).into_iter().partition(|name| COMMON.contains(&format!(" {name} ")));
        loose.extend(common);
        Self { id: &w.id, of: &w.app_id, app: own, loose, title: words_of(&w.title) }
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

    #[test]
    fn a_window_is_said_by_its_place_in_the_request_with_any_verb() {
        // `true`: nothing else is called that, and it counts without the Dive going there first
        for (prompt, expected) in [
            ("Na janela do bloco, clique na anotação e escreva: Comprar tinta.", &[("6", true)][..]),
            ("Clique no bloco que está atrás e, na anotação dele, escreva: Comprar tinta.", &[("6", true)]),
            ("Vá para a janela do mapa.", &[("2", true)]),
            ("Pegue o código do pedido no Chrome e resgate no Firefox.", &[("1", true), ("2", true)]),
            ("Clique na anotação que está aberta no Firefox e escreva: oi", &[("1", true)]),
            ("clica em Enviar no Chrome", &[("2", true)]),
            ("escreve oi no Telegram", &[("3", true)]),
            ("manda oi pelo Telegram", &[("3", true)]),
            ("Me abre o Telegram", &[("3", false)]),
            // R-JANELA-NOVA P2
            ("Manda oi no WhatsApp", &[("9", false)]),
            ("Escreve oi no diário", &[("1", false)]),
            ("Escreve no diário: comprar pão", &[("1", false)]),
            ("Pesquisa tênis na loja", &[("4", false)]),
            ("Digita 10 no orçamento", &[("8", false)]),
            ("Na loja, clica em Comprar", &[("4", false)]),
            ("No diário, clica em Salvar", &[("1", false)]),
            ("Entra na loja e clica em Comprar", &[("4", false)]),
            ("Anota no diário que amanhã tem jogo", &[("1", false)]),
            ("Traz a loja para frente", &[("4", false)]),
            ("Me mostra o mapa", &[("2", false)]),
            ("Me copia o preço da loja", &[("4", false)]),
            ("Põe isso no diário", &[("1", false)]),
            ("Abre a loja e clica em Comprar", &[("4", false)]),
            ("Copia o preço da loja e do mapa", &[("2", false), ("4", false)]),
            // and more of every day
            ("Soma a coluna B da planilha", &[("10", false)]),
            ("Marca a reunião de sexta na agenda", &[("5", false), ("7", false)]),
            ("Salva o relatório anual e fecha", &[("11", false)]),
            ("Clica no mapa e aumenta o zoom", &[("2", false)]),
            ("Dá uma olhada no orçamento", &[("8", false)]),
            ("Você pode conferir o orçamento?", &[("8", false)]),
            ("Responde na loja que sim", &[("4", false)]),
            ("cola no editor", &[("0", false)]),
        ] {
            let cited = read(prompt, OPEN).cited;
            assert_eq!(sorted(cited.keys()), sorted(&expected.iter().map(|(id, _)| (*id).to_string()).collect::<Vec<_>>()), "{prompt}");
            assert!(expected.iter().all(|(id, sure)| cited[*id].sure == *sure), "{prompt}: {cited:?}");
        }
        assert_eq!(read("Clica no mapa e aumenta o zoom", OPEN).cited["2"].button.as_deref(), Some("mapa"));
        assert_eq!(read("Marca isso na agenda", OPEN).cited["7"].button, None);
    }

    #[test]
    fn what_a_text_says_and_what_says_nothing_name_no_window() {
        for prompt in [
            "Escreve que fui na loja, salva e fecha", "Escreve: compra na loja e fecha", "responde que a reunião ficou para amanhã e fecha", "manda \"vi o mapa na loja\" e fecha",
            "escreve comprei na loja ontem e fecha", "escreve oi, tudo bem? e fecha", "Salva tudo e fecha", "salva isso, fecha e me diz como ficou", "clica em Salvar", "fecha isto", "rola até o final",
            "salva a nota", "copia o texto e a lista", "Exporta para Excel", "escreve o mapa da loja",
        ] {
            assert!(read(prompt, OPEN).cited.is_empty(), "{prompt}: {:?}", read(prompt, OPEN).cited);
        }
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
    }

    #[test]
    fn what_the_user_spares_is_neither_named_nor_closed() {
        let three = [("Rascunho", "org.lumeos.Edit"), ("Mapa", "firefox"), ("Loja", "google-chrome"), ("Conversas", "org.telegram.desktop")];
        for (prompt, closes, spared) in [
            ("Fecha tudo menos o mapa", &["0", "2", "3"][..], &["1"][..]), ("fecha tudo, exceto a loja", &["0", "1", "3"], &["2"]), ("fecha todas menos o Telegram e a loja", &["0", "1"], &["2", "3"]),
            ("fecha todas menos mapa e loja", &["0", "3"], &["1", "2"]), ("fecha tudo sem fechar o mapa", &["0", "2", "3"], &["1"]),
            ("Não fecha o Telegram", &[], &["3"]), ("Não usa o Telegram, manda no mapa", &[], &["3"]), ("clica em Salvar sem fechar a loja", &[], &["2"]), ("Não, fecha o mapa", &["1"], &[]),
        ] {
            let read = read(prompt, &three);
            assert_eq!((sorted(&read.closes), sorted(&read.spared)), (sorted(&closes.iter().map(|id| (*id).to_string()).collect::<Vec<_>>()), sorted(&spared.iter().map(|id| (*id).to_string()).collect::<Vec<_>>())), "{prompt}");
            assert!(spared.iter().all(|id| !read.cited.contains_key(*id)), "{prompt}");
        }
        assert!(read("Não usa o Telegram, manda no mapa", &three).cited.contains_key("1"));
    }

    #[test]
    fn what_is_closed_is_what_the_order_to_close_says() {
        let windows = [("Rascunho", "org.lumeos.Edit"), ("Mapa da cidade", "google-chrome"), ("Mapa do metrô", "google-chrome"), ("Receita", "firefox")];
        for (prompt, closes) in [
            ("fecha a receita", &["3"][..]), ("fecha o mapa do metrô", &["2"]), ("minimiza a receita e o rascunho", &["0", "3"]), ("fecha a janela da receita", &["3"]), ("feche o Firefox", &["3"]),
            ("fecha tudo", &["0", "1", "2", "3"]), ("Fecha todas as outras janelas", &["1", "2", "3"]), ("fecha as outras", &["1", "2", "3"]), ("Fecha todas as janelas do Chrome", &["1", "2"]), ("fecha as duas janelas do Chrome", &["1", "2"]),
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
    fn a_name_that_more_than_one_goes_by_is_a_question() {
        let twins = [("Agenda - Ana", "firefox"), ("Agenda - Bia", "firefox"), ("Mapa", "google-chrome"), ("Firefox: baixar", "vivaldi")];
        let read = |prompt| read(prompt, &twins);
        assert!(read("marca na agenda").cited.is_empty() && read("marca na agenda").several.len() == 1 && read("marca na agenda").programs.is_empty());
        // the windows of one program, and not a page that says its name
        let programs = read("feche isto e clica em Enviar no Firefox").programs;
        assert_eq!((sorted(programs.keys()), programs["0"].clone()), (vec!["0".to_string(), "1".to_string()], ("Firefox".to_string(), true)));
        // three programs that are a browser, and one that begins with a letter that is not of the alphabet of ASCII
        assert!(read("cola no navegador").programs.is_empty() && read("cola no navegador").several[0].len() == 4);
        let greek = [("A", "ωmega"), ("B", "ωmega")];
        assert_eq!(Said::of("cola no ωmega").windows(&screen(&greek), None).programs["0"].0, "Ωmega");
        assert!(super::Said::of("cola no navegador").windows(&screen(&[("A", "gimp"), ("B", "firefox")]), None).cited.contains_key("1"));
    }

    #[test]
    fn a_short_answer_says_a_window_and_an_order_does_not() {
        for (answer, expected) in [("na loja", Some("4")), ("Loja do Zé", Some("4")), ("Telegram", Some("3")), ("a do Telegram", Some("3")), ("\"Diário de Ana\"", Some("1")), ("continua na agenda", Some("7")), ("no xadrez", None)] {
            let cited = Said::answer(answer).expect(answer).windows(&screen(OPEN), Some("0")).cited;
            assert_eq!((sorted(cited.keys()), cited.values().all(|cited| cited.sure)), (expected.into_iter().map(String::from).collect(), true), "{answer}");
        }
        for request in ["na loja não", "clica na loja", "me mostra a loja", "a loja do Zé que eu abri hoje de manhã bem cedo", "", "sim"] {
            assert!(Said::answer(request).is_none(), "{request}");
        }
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
