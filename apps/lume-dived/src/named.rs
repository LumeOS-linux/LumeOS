// SPDX-License-Identifier: GPL-3.0-or-later
//! Which windows a request names, in the words of the user alone.
//!
//! The title of a window is written by whoever made it, a page for one, and most words of a request are of what is to
//! be done and not of where. So nothing counts by being there: a word names a window only where an order says a place,
//! and each kind of order has its own places. A name that two windows go by is of none, and neither is a word of the
//! text the Dive is told to write.

use std::collections::{HashMap, HashSet};

use lume_wm::WmState;

use crate::router::fold_accents;

/// What an order does, as far as it says where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    /// "vai no diário", "abre o Firefox"
    Goes,
    /// "fecha o mapa"
    Closes,
    /// "ponha o mapa ao lado"
    Arranges,
    /// The first place is what is clicked: "clica no link", "clica em Salvar no diário".
    Clicks,
    Writes,
    /// "cola no editor"
    Pastes,
    /// "copia o preço da loja"
    Reads,
    /// "resgata na loja"
    Acts,
    /// Its places are in the window where it is done: "salva na planilha", "espera na fila".
    Stays,
}

const ORDERS: &[(Does, &str)] = &[
    (Does::Goes, " vai va ir volta volte voltar abre abra abrir troca troque trocar muda mude mudar mostra mostre mostrar foca foque focar usa use usar go open switch show "),
    (Does::Closes, " fecha feche fechar minimiza minimize minimizar esconde esconda esconder encerra encerre encerrar close hide "),
    (Does::Arranges, " ponha poe coloca coloque colocar bota bote botar deixa deixe deixar move mova mover maximiza maximize maximizar restaura restaure restaurar put "),
    (Does::Clicks, " clica clique clicar aperta aperte apertar pressiona pressione pressionar toca toque tocar escolhe escolha escolher click press choose "),
    (Does::Writes, " escreve escreva escrever digita digite digitar manda mande mandar envia envie enviar pesquisa pesquise pesquisar busca busque buscar responde responda responder write type send search "),
    (Does::Pastes, " cola cole colar paste "),
    (Does::Reads, " copia copie copiar pega pegue pegar le leia ler ve veja ver copy read get "),
    (Does::Acts, " confirma confirme confirmar resgata resgate resgatar continua continue continuar compra compre comprar preenche preencha preencher faz faca fazer confirm fill do "),
    (
        Does::Stays,
        " salva salve salvar guarda guarde guardar grava grave gravar seleciona selecione selecionar marca marque marcar anexa anexe anexar espera espere esperar aguarda aguarde \
          baixa baixe baixar apaga apague apagar remove remova remover desfaz desfaca procura procure procurar rola role rolar arrasta arraste arrastar imprime imprima imprimir \
          diz diga dizer me tira tire tirar da de cria crie criar adiciona adicione adicionar save select wait download delete find scroll drag print ",
    ),
];
/// What comes between one order and the next.
const THEN: &[&str] = &["e", "depois", "entao", "ai", "seguida", "logo", "por", "favor", "and", "then", "please"];
const PLACES: &[&str] = &["no", "na", "nos", "nas", "em", "ao", "para", "pra", "pro", "ate", "in", "on", "to", "into"];
/// A place for a program alone: "manda oi pelo Telegram".
const THROUGH: &[&str] = &["pelo", "pela", "with", "using"];
const OF: &[&str] = &["do", "da", "dos", "das", "from"];
const SKIPPED: &[&str] = &["o", "a", "os", "as", "um", "uma", "de", "meu", "minha", "seu", "sua", "nosso", "nossa", "este", "esta", "esse", "essa", "aquele", "aquela", "outro", "outra", "the", "my", "of"];
const WINDOW: &[&str] = &["janela", "programa", "app", "aplicativo", "window"];
const WINDOWS: &[&str] = &["janelas", "programas", "apps", "aplicativos", "windows"];
/// What is inside a window: "fecha a aba do pedido".
const PARTS: &[&str] = &["aba", "abas", "guia", "guias", "pagina", "site", "tab"];
/// The window clicked is said by where it is: "clique no bloco que está atrás".
const BEHIND: &[&str] = &["atras", "lado", "behind", "beside"];
/// Of where a window goes, and not only what goes into one: "ponha o mapa ao lado".
const ARRANGED: &[&str] = &["lado", "tela", "area", "frente", "atras", "cima", "canto", "esquerda", "direita", "screen", "left", "right"];

/// Things that are in most windows, and so name none unless the user says "a janela": it is the second lock, for a
/// place that an order says of the window it is done in.
const COMMON: &str = " agora ainda algo algum alguma antes aqui area areas arquivo arquivos assim barra botao busca cada caixa calendario campo campos canto \
     carrinho celula chat coisa coluna comentario como compra computador conta contato conversa codigo desktop documento documentos duas dela dele email \
     endereco entrada enter favoritos ficha fila final foto fotos formulario grupo historico hoje icone imagem inicio internet isso isto item itens \
     lista linha link links local mais mensagem mensagens menu meio mesma mesmo muito navegador nela nele nome nota notas nova novo opcao opcoes onde pagina painel \
     pasta pastas pedido pedidos perfil pesquisa planilha planilhas preco primeira primeiro produto quando qual quem rascunho recado resposta resultado \
     rodape segunda segundo seguida senha sempre servidor site sobre tabela tarefa tarefas teclado tela tempo terceira terceiro texto tipo titulo todas todos \
     topo tudo ultima ultimo usuario valor video videos workspace page home mail item list file files folder field button search text title ";
/// What a name says of an app beyond which it is.
const OF_APPS: &str = " desktop stable client application ";
/// What the apps of LumeOS are called, which other things are called as well.
const LUME: &[(&str, &[&str])] = &[("calc", &["calculadora"]), ("files", &["arquivos"]), ("edit", &["editor"]), ("settings", &["configuracoes", "ajustes"]), ("term", &["terminal"])];
const BROWSER: &[&str] = &["navegador", "browser"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Bare,
    Through,
    /// "o preço da loja"
    From,
    Place,
    /// "a janela do mapa"
    Window,
}

#[derive(Debug)]
struct Word {
    word: String,
    how: How,
    /// The order it is in, and how many things that order said before it.
    order: usize,
    after: usize,
    /// A word of the text that is dictated, unless it is where that goes: "escreve oi no Telegram".
    dictated: bool,
}

#[derive(Debug, Default)]
struct Order {
    does: Option<Does>,
    /// All its words, without the dictated ones.
    words: Vec<String>,
}

impl Order {
    fn has(&self, any: &[&str]) -> bool {
        self.words.iter().any(|word| any.contains(&word.as_str()))
    }
}

/// What a request says.
#[derive(Debug)]
pub struct Said {
    words: Vec<Word>,
    orders: Vec<Order>,
}

/// The windows that a request is about.
#[derive(Debug, Default)]
pub struct Windows {
    /// Those that it names.
    pub named: HashSet<String>,
    /// Those that it only says to close or to put somewhere: not enough for a click.
    pub mentioned: HashSet<String>,
    /// Those that go by the same word of such an order, for each word that says more than one.
    pub alike: Vec<HashSet<String>>,
    /// Those that go by any word of it. The user may well have meant one, so it is not told that they did not.
    pub heard: HashSet<String>,
}

enum Token {
    Word(String),
    /// Something between quotes.
    Quoted,
    Stop,
}

fn tokens(prompt: &str) -> Vec<Token> {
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
            '"' => quoted = Some('"'),
            '\u{201c}' => quoted = Some('\u{201d}'),
            '\u{ab}' => quoted = Some('\u{bb}'),
            ',' | '.' | ';' | ':' | '!' | '?' | '\n' => tokens.push(Token::Stop),
            _ => {}
        }
    }
    tokens
}

fn does(word: &str) -> Option<Does> {
    ORDERS.iter().find(|(_, words)| words.contains(&format!(" {word} "))).map(|(does, _)| *does)
}

impl Said {
    pub fn of(prompt: &str) -> Self {
        let mut said = Self { words: Vec::new(), orders: vec![Order::default()] };
        // Whether an order may begin here, whether what comes is the text of one, and whether that is told as "que ...".
        let (mut begins, mut dictated, mut told) = (true, false, false);
        // "a compra" is no order.
        let mut noun = false;
        let (mut how, mut window, mut after) = (How::Bare, false, 0);
        for token in tokens(prompt) {
            let word = match token {
                Token::Stop => {
                    (begins, how, window) = (true, How::Bare, false);
                    continue;
                }
                Token::Quoted => {
                    // The text is there, and what comes is not of it.
                    (dictated, how, window) = (false, How::Bare, false);
                    after += 1;
                    continue;
                }
                Token::Word(word) => word,
            };
            let now = said.orders.last().and_then(|order| order.does);
            // "vai fechar", "quero que copie"
            let goes_on = !dictated && how == How::Bare && !noun && (now.is_none() || now == Some(Does::Goes) && after == 0);
            noun = SKIPPED.contains(&word.as_str()) || OF.contains(&word.as_str());
            if let Some(next) = does(&word).filter(|_| begins || goes_on) {
                said.orders.push(Order { does: Some(next), words: Vec::new() });
                (begins, dictated, told) = (false, next == Does::Writes, false);
                (how, window, after) = (How::Bare, false, 0);
                continue;
            }
            if THEN.contains(&word.as_str()) {
                // Of a text as well: only an order after it ends that.
                begins = true;
                if !dictated {
                    said.orders.last_mut().expect("there is one").words.push(word);
                }
                continue;
            }
            begins = false;
            if dictated && word == "que" && after == 0 {
                told = true;
            }
            let word = word.as_str();
            if !dictated {
                said.orders.last_mut().expect("there is one").words.push(word.into());
            }
            if PLACES.contains(&word) {
                how = How::Place;
            } else if THROUGH.contains(&word) {
                how = How::Through;
            } else if OF.contains(&word) {
                if how == How::Bare && now == Some(Does::Reads) {
                    how = How::From;
                }
            } else if WINDOW.contains(&word) {
                window = true;
            } else if !SKIPPED.contains(&word) && !PARTS.contains(&word) {
                if !told {
                    let how = if window { How::Window } else { how };
                    said.words.push(Word { word: word.into(), how, order: said.orders.len() - 1, after, dictated });
                }
                (how, window) = (How::Bare, false);
                after += 1;
            }
        }
        said
    }

    fn does(&self, word: &Word) -> Option<Does> {
        self.orders[word.order].does
    }

    /// Whether it is where the text goes: the first thing after the order, or the last.
    fn takes_the_text(&self, at: usize) -> bool {
        let word = &self.words[at];
        word.how == How::Through || word.how == How::Place && (word.after == 0 || self.words.get(at + 1).is_none_or(|next| next.order != word.order))
    }

    /// Whether the word at `at` stands where the name of a program does. `loose`: other things are called that too.
    fn says_a_program(&self, at: usize, loose: bool) -> bool {
        let word = &self.words[at];
        if word.dictated {
            // "escreve mexi nos ajustes" is of the text, as far as anybody can tell.
            return self.takes_the_text(at) && (!loose || word.after < 2);
        }
        match (word.how, self.does(word)) {
            (How::Window | How::Through, _) => true,
            // "clica no zoom" is a button
            (How::Place, Some(Does::Clicks)) => word.after > 0 || self.orders[word.order].has(BEHIND),
            (How::Place, does) => !(loose && does == Some(Does::Stays)),
            (How::From, _) => self.is_from(word),
            (How::Bare, Some(Does::Goes)) => word.after == 0,
            (How::Bare, Some(Does::Closes)) => !self.orders[word.order].has(PARTS),
            (How::Bare, _) => false,
        }
    }

    /// Whether it stands where a word of a title says a place.
    fn says_a_title(&self, at: usize) -> bool {
        let word = &self.words[at];
        if word.how == How::Window {
            return !word.dictated;
        }
        if word.dictated || !tells(&word.word) {
            return false;
        }
        match (word.how, self.does(word)) {
            (How::From, _) => self.is_from(word),
            (How::Place, Some(Does::Clicks)) => word.after > 0 || self.orders[word.order].has(BEHIND),
            (How::Place, Some(Does::Writes)) => word.after > 0,
            (How::Place, Some(Does::Goes | Does::Pastes | Does::Reads | Does::Acts)) => true,
            _ => false,
        }
    }

    /// "o código do pedido no Chrome" is from the Chrome.
    fn is_from(&self, word: &Word) -> bool {
        tells(&word.word) && !self.words.iter().any(|other| other.order == word.order && matches!(other.how, How::Place | How::Window))
    }

    /// Whether it says what is closed, or put somewhere: "fecha o mapa", "ponha a receita e o mapa lado a lado".
    fn says_what_goes(&self, at: usize) -> bool {
        let word = &self.words[at];
        let order = &self.orders[word.order];
        let goes = match order.does {
            Some(Does::Closes) => !order.has(PARTS),
            Some(Does::Arranges) => order.has(ARRANGED),
            _ => false,
        };
        !word.dictated && (word.how == How::Window || goes && word.how == How::Bare && tells(&word.word))
    }

    pub fn windows(&self, wm: &WmState) -> Windows {
        let Windows { mut named, mut mentioned, mut alike, mut heard } = Windows::default();
        let known: Vec<Known> = wm.windows.iter().map(Known::of).collect();
        // Two words of one title, in one order, are no accident.
        let mut titles: HashMap<(&str, usize), HashSet<&str>> = HashMap::new();
        for (at, said) in self.words.iter().enumerate() {
            let word = said.word.as_str();
            let of: Vec<&Known> = known.iter().filter(|w| w.app.contains(word) || w.loose.contains(word) || w.title.contains(word)).collect();
            let goes = self.says_what_goes(at);
            if tells(word) {
                heard.extend(of.iter().map(|w| w.id.to_string()));
            }
            match of[..] {
                [] => {}
                [w] => {
                    let by_app = w.app.contains(word) || w.loose.contains(word);
                    if by_app && self.says_a_program(at, !w.app.contains(word)) || !by_app && self.says_a_title(at) {
                        named.insert(w.id.to_string());
                    } else if !said.dictated && tells(word) && matches!(self.does(said), Some(Does::Goes | Does::Clicks | Does::Reads | Does::Acts)) {
                        titles.entry((w.id, said.order)).or_default().insert(word);
                    }
                    if goes {
                        mentioned.insert(w.id.to_string());
                    }
                }
                _ if goes => alike.push(of.iter().map(|w| w.id.to_string()).collect()),
                _ => {}
            }
        }
        named.extend(titles.into_iter().filter(|(_, words)| words.len() > 1).map(|((id, _), _)| id.to_string()));
        Windows { named, mentioned, alike, heard }
    }

    /// The windows of the programs that it names, whatever other ones each has, and the name of each. "O navegador"
    /// is one only when a single one is open.
    pub fn of_programs(&self, wm: &WmState) -> HashMap<String, String> {
        let known: Vec<Known> = wm.windows.iter().map(Known::of).collect();
        let mut found = HashMap::new();
        for (at, said) in self.words.iter().enumerate() {
            let word = said.word.as_str();
            let of: Vec<(&Known, &str)> = known.iter().zip(&wm.windows).filter(|(w, _)| w.app.contains(word) || w.loose.contains(word)).map(|(known, w)| (known, w.app_id.as_str())).collect();
            let one = of.iter().all(|(_, app)| *app == of[0].1);
            if one && of.first().is_some_and(|(w, _)| self.says_a_program(at, !w.app.contains(word))) {
                let mut name = word.to_string();
                name[..1].make_ascii_uppercase();
                found.extend(of.iter().map(|(w, _)| (w.id.to_string(), name.clone())));
            }
        }
        found
    }

    /// "fecha tudo", "minimize as duas janelas", and not "salva tudo e fecha".
    pub fn all_windows(&self) -> bool {
        const ALL: &[&str] = &["tudo", "todas", "todos", "ambas", "duas", "dois", "tres", "all", "both", "everything"];
        self.orders.iter().filter(|order| order.does == Some(Does::Closes)).any(|order| {
            let words: Vec<&str> = order.words.iter().map(String::as_str).filter(|word| !SKIPPED.contains(word)).collect();
            let all = words.iter().take_while(|word| ALL.contains(word)).count();
            // And nothing else, as in "fecha tudo menos o mapa" or "fecha duas horas depois".
            all > 0 && words.get(all).is_none_or(|next| WINDOWS.contains(next) || THEN.contains(next) || *next == "agora")
                && !(words.get(all).is_some_and(|next| WINDOWS.contains(next)) && words.get(all + 1).is_some_and(|next| !THEN.contains(next) && *next != "agora"))
        })
    }

    /// Whether it says to go to a desktop, and the number of it if it says one.
    pub fn desktop(&self) -> Option<Option<i32>> {
        const NUMBERS: [&[&str]; 9] = [
            &["primeira", "um"], &["segunda", "dois"], &["terceira", "tres"], &["quarta", "quatro"], &["quinta", "cinco"], &["sexta", "seis"], &["setima", "sete"], &["oitava", "oito"], &["nona", "nove"],
        ];
        let number = |word: &str| word.parse().ok().or_else(|| NUMBERS.iter().position(|names| names.contains(&word)).and_then(|at| i32::try_from(at + 1).ok()));
        self.orders.iter().find_map(|order| {
            let at = order.words.iter().position(|word| ["area", "areas", "workspace", "desktop"].contains(&word.as_str()))?;
            let near = &order.words[at.saturating_sub(1)..(at + 5).min(order.words.len())];
            Some(near.iter().find_map(|word| number(word)))
        })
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
        let (common, own): (HashSet<String>, HashSet<String>) = of_app(&app).into_iter().partition(|name| !tells(name));
        loose.extend(common);
        Self { id: &w.id, app: own, loose, title: words_of(&w.title) }
    }
}

fn is_word(word: &str) -> bool {
    word.chars().count() > 3 && word.chars().any(char::is_alphabetic)
}

fn tells(word: &str) -> bool {
    is_word(word) && !COMMON.contains(&format!(" {word} "))
}

fn words_of(title: &str) -> HashSet<String> {
    fold_accents(title).split(|c: char| !c.is_alphanumeric()).filter(|word| is_word(word)).map(String::from).collect()
}

/// "org.telegram.desktop", "google-chrome": the first parts of a name in dots are of who made it.
fn of_app(app: &str) -> HashSet<String> {
    let parts: Vec<&str> = app.split('.').collect();
    let own = if parts.len() > 2 { &parts[1..] } else { &parts[..] };
    own.iter()
        .flat_map(|part| part.split(['-', '_']))
        .filter(|word| is_word(word) && *word != "lumeos" && *word != "lume" && !BROWSER.contains(word) && !OF_APPS.contains(&format!(" {word} ")))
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

    fn sorted(ids: HashSet<String>) -> Vec<String> {
        let mut ids: Vec<String> = ids.into_iter().collect();
        ids.sort();
        ids
    }

    fn named(prompt: &str, windows: &[(&str, &str)]) -> Vec<String> {
        sorted(Said::of(prompt).windows(&screen(windows)).named)
    }

    const OPEN: &[(&str, &str)] = &[
        ("Rascunho", "org.lumeos.Edit"), ("Diário de Ana", "firefox"), ("Mapa do bairro", "google-chrome"), ("Conversas", "org.telegram.desktop"),
        ("Como fazer pão - YouTube", "chromium"), ("Reunião semanal - Meet", "brave-browser"), ("Bloco de anotações", "org.gnome.TextEditor"),
    ];

    #[test]
    fn a_window_is_named_by_where_an_order_says_a_place() {
        for (prompt, expected) in [
            ("feche isto e clique em Salvar no diário", &["1"][..]),
            ("Feche o rascunho e clique em Confirmar no Diário.", &["1"]),
            ("clica no botão Salvar no diário", &["1"]),
            ("Vá para a janela do mapa.", &["2"]),
            ("quero que vá para o mapa e clique em Rotas", &["2"]),
            ("faça o roteiro na janela do mapa", &["2"]),
            ("Na janela do bloco, clique na anotação e escreva: Comprar tinta.", &["6"]),
            ("Clique no bloco que está atrás e, na anotação dele, escreva: Comprar tinta.", &["6"]),
            ("escreve \"oi\" no diário", &["1"]),
            ("copia isso e cola no diário", &["1"]),
            ("escreve reunião semanal com Paulo, e depois vai no Diário", &["1"]),
            ("lê o diário de Ana Mapa bairro", &["2"]),
            // programs
            ("escreve oi no Telegram", &["3"]),
            ("escreve no Telegram que já vou", &["3"]),
            ("manda oi pelo Telegram", &["3"]),
            ("escreve oi no editor", &["0"]),
            ("escreve no Chrome", &["2"]),
            ("copia o endereço do Firefox", &["1"]),
            ("clica em Enviar no Chrome", &["2"]),
            ("abre o telegram e manda oi", &["3"]),
            ("salva, fecha e volta para o editor", &["0"]),
            ("Pegue o código do pedido no Chrome e resgate no Firefox.", &["1", "2"]),
            ("Clique na anotação que está aberta no Firefox e escreva: oi", &["1"]),
        ] {
            assert_eq!(named(prompt, OPEN), expected, "{prompt}");
        }
        let twins = [("Diário - Ana", "firefox"), ("Diário - Bia", "firefox"), ("Ana (2)", "org.telegram.desktop")];
        for prompt in ["vai no diário", "vai no firefox", "vai no Ana"] {
            assert!(named(prompt, &twins).is_empty(), "{prompt}");
        }
    }

    #[test]
    fn what_is_copied_from_names_a_window_and_the_browser_the_only_one() {
        let two = [("Conta - Editor", "org.lumeos.Edit"), ("Loja do Zé", "firefox")];
        for (prompt, expected) in [
            ("Copia o preço da loja e cola no editor", &["0", "1"][..]), ("pega o endereço da loja", &["1"]), ("lê o texto da loja", &["1"]), ("Copia isso e cola no navegador", &["1"]),
            // it is from the place that is said, and only a reading order takes from somewhere
            ("copia o preço da loja no editor", &["0"]), ("clica no preço da loja", &[]), ("salva o preço da loja e fecha", &[]),
        ] {
            assert_eq!(named(prompt, &two), expected, "{prompt}");
        }
        let browsers = [("A", "firefox"), ("B", "google-chrome")];
        assert!(named("cola no navegador", &browsers).is_empty() && Said::of("cola no navegador").of_programs(&screen(&browsers)).is_empty());
    }

    #[test]
    fn what_the_user_says_of_something_else_names_no_window() {
        let open = [
            ("Editor", "org.lumeos.Edit"), ("Mercado Livre", "firefox"), ("Downloads", "org.lumeos.Files"), ("Ajustes", "org.lumeos.Settings"), ("Planilha de gastos", "google-chrome"),
            ("Link do Zoom", "chromium"), ("Reunião", "Zoom Workplace"), ("Documento de casa", "org.gnome.Papers"), ("Menu do restaurante", "brave-browser"), ("Pedido 12 - Loja", "vivaldi"),
            ("Fila de impressão", "org.gnome.Printers"), ("Agenda", "org.gnome.Calendar"), ("Receita de bolo", "epiphany"),
        ];
        for prompt in [
            // R-JANELA-NOVA N3
            "Escreve que fui ao mercado, salva e fecha", "Salva os arquivos e fecha", "Salva os ajustes e fecha", "Salva as configurações e fecha", "Salva na planilha e fecha", "clica no link e fecha",
            "clica em Salvar no menu e fecha", "clica em Imprimir no documento e fecha", "clica em Copiar no arquivo e fecha",
            // and others
            "escreve fui no mercado ontem, beijos, e fecha", "escreve fui no mercado e fecha", "escreve ontem mexi nos ajustes e fecha", "responde que a reunião ficou para amanhã e fecha", "digita comprar pão no mercado, salva, fecha",
            "manda que falei no zoom ontem e fecha", "dá zoom e fecha", "clica no zoom e fecha", "aumenta o zoom da receita, depois fecha", "espera na fila e fecha", "marca na agenda e fecha",
            "clica na receita e fecha", "clica em Comprar no pedido e fecha", "salva a receita na agenda e fecha", "troca a receita e fecha", "seleciona a planilha toda e fecha", "arruma os ajustes e fecha",
            "abre o link e fecha", "abre a receita e fecha", "apaga o mercado da lista e fecha", "salva isso, fecha e me diz como ficou", "escreve no mercado livre e fecha", "fecha a compra no mercado",
            "imprime a receita no documento e fecha", "envia o arquivo \"mercado livre\" e fecha", "escreve \"no zoom tem mercado\" e fecha",
        ] {
            assert_eq!(named(prompt, &open), Vec::<String>::new(), "{prompt}");
        }
    }

    #[test]
    fn a_request_for_two_windows_names_the_other_one() {
        let open = [
            ("Bloco de notas", "google-chrome"), ("Resgate", "firefox"), ("Mapa da cidade", "chromium"), ("Conversas", "org.telegram.desktop"), ("Orçamento - Vendas", "org.gnome.Papers"),
            ("Planilha de gastos", "vivaldi"), ("Música - YouTube", "brave-browser"), ("Agenda", "org.gnome.Calendar"), ("Relatório anual", "org.lumeos.Edit"),
        ];
        for (prompt, expected) in [
            // the bench
            ("Pegue o código do pedido no Chrome e resgate no Firefox.", &["0", "1"][..]),
            ("Na janela do bloco, clique na anotação e escreva: Comprar tinta azul e dois pincéis.", &["0"]),
            ("Clique no bloco que está atrás e, na anotação dele, escreva: Comprar tinta azul e dois pincéis.", &["0"]),
            ("Clique na anotação que está aberta no Firefox e escreva: João colheu maçãs.", &["1"]),
            ("Vá para a janela do mapa.", &["2"]),
            // and of every day
            ("Abre o Firefox e clica em Enviar", &["1"]),
            ("Responde no Telegram que eu já estou indo", &["3"]),
            ("Copia o total do orçamento e manda no Telegram", &["3", "4"]),
            ("Vai na janela da planilha e soma a coluna B", &["5"]),
            ("Clica em Reproduzir no YouTube", &["6"]),
            ("Clica no mapa e aumenta o zoom", &[]),
            ("Marca a reunião na agenda", &[]),
            ("Soma os valores da planilha", &[]),
            ("Salva o relatório anual e fecha", &[]),
            ("Procura o recibo no email e me diz o valor", &[]),
        ] {
            assert_eq!(named(prompt, &open), expected, "{prompt}");
        }
    }

    #[test]
    fn a_window_that_is_closed_by_a_word_is_not_named() {
        let windows = [("Receita de bolo", "firefox"), ("Mapa da cidade", "google-chrome"), ("Mapa do metro", "chromium")];
        for (prompt, said) in [
            ("Ponha a receita ao lado", &["0"][..]), ("fecha a cidade", &["1"]), ("minimiza a receita e a cidade", &["0", "1"]), ("fecha o mapa", &[]), ("fecha isto", &[]),
            ("escreve receita e fecha", &[]), ("salva a receita e fecha", &[]), ("coloca a receita no texto e fecha", &[]), ("fecha a aba da receita", &[]), ("fecha a compra na cidade", &[]),
        ] {
            let Windows { named, mentioned, alike, .. } = Said::of(prompt).windows(&screen(&windows));
            assert_eq!((named.len(), sorted(mentioned), alike.len()), (0, said.iter().map(|id| (*id).to_string()).collect(), usize::from(prompt == "fecha o mapa")), "{prompt}");
        }
    }

    #[test]
    fn all_the_windows_are_what_is_closed_and_not_what_is_saved() {
        for prompt in ["fecha tudo", "Feche as duas janelas", "minimiza todas", "salva e fecha tudo", "fecha todas as janelas, por favor", "escreve oi e fecha tudo", "fecha todos os programas e abre o mapa", "fecha tudo agora"] {
            assert!(Said::of(prompt).all_windows(), "{prompt}");
        }
        for prompt in [
            // R-JANELA-NOVA N2
            "Salva tudo e fecha", "Seleciona tudo, copia e fecha", "espera duas horas e fecha", "escreve oi, tudo bem? e fecha",
            "fecha a janela", "escreve \"tudo bem\" e fecha", "escreve tudo bem", "fecha duas horas depois", "fecha tudo menos o mapa", "fecha todas as abas", "fecha as duas abas", "copia todas as janelas e fecha",
            "marca todas, salva e fecha", "fecha isto e salva tudo", "fecha depois de salvar tudo", "fecha todas as janelas do Chrome",
        ] {
            assert!(!Said::of(prompt).all_windows(), "{prompt}");
        }
    }

    #[test]
    fn a_desktop_is_said_in_words() {
        for (prompt, desktop) in [
            ("vai para a área 2 e escreve oi", Some(Some(2))), ("vá para a segunda área de trabalho", Some(Some(2))), ("troca de área de trabalho", Some(None)),
            ("vai para o workspace três", Some(Some(3))), ("fecha a janela", None), ("escreve área 2", None),
        ] {
            assert_eq!(Said::of(prompt).desktop(), desktop, "{prompt}");
        }
    }
}
