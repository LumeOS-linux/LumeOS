// SPDX-License-Identifier: GPL-3.0-or-later
//! Two things on a window with the same name. Only the words of the user tell which one is meant: what the model says of
//! it is a guess of its own, and so is what the eyes find.
//!
//! Where the words do not tell for sure, the answer is a question. What this does not know is a limit that is told in
//! the report of it, and never a click.

use crate::risk::plain;
use crate::scene::{Element, ObjRef, Rect, Scene, SceneClient, UNNAMED_FIELD};

/// How it begins is what the user reads by, see `IN_PLAIN_WORDS`.
pub(crate) const TWO_TARGETS: &str = "more than one thing on this window has that name, and the request does not say which, so nothing \
     was done there. Do not choose one yourself. Ask the user: \"Há mais de um alvo com esse nome. Qual deles?\"";

/// Of more than these with one name the app is not asked what is around each: only where they stand tells them apart.
const MOST: usize = 60;

/// What the user said, and the names that the Dive had asked about right before.
#[derive(Debug, Clone, Default)]
pub(crate) struct Request {
    pub asked: String,
    pub answers: Vec<String>,
}

/// Which ones the user means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    These(Vec<usize>),
    /// By a colour or a size, which only a picture shows.
    BySight,
    Unsaid,
}

/// All that has one name, at least two.
#[derive(Debug)]
pub(crate) struct Alike {
    pub all: Vec<Element>,
    pub told: Told,
    /// The row of a list, and the link of the same name in it, which is the one in `all`.
    rows: Vec<(ObjRef, ObjRef)>,
}

impl Alike {
    pub fn name(&self) -> &str {
        &self.all[0].name
    }

    /// The only one that is meant, when no picture shows it.
    pub fn out_of_view(&self) -> Option<&Element> {
        match &self.told {
            Told::These(meant) if meant.len() == 1 => self.all.get(meant[0]).filter(|e| e.offscreen),
            _ => None,
        }
    }

    /// Whether what is at a point is what the user means. `seen`: a picture was looked at with their words.
    pub fn allows(&self, (x, y): (f64, f64), under: Option<&Element>, seen: bool) -> bool {
        let known = under.and_then(|under| {
            let obj = self.rows.iter().find(|(row, _)| *row == under.obj).map_or(&under.obj, |(_, link)| link);
            self.all.iter().position(|e| e.obj == *obj)
        });
        let at: Vec<usize> = match (known, under) {
            (Some(known), _) => vec![known],
            // The app gave it another number since, or nobody tells what is there.
            (None, under) if under.is_none_or(|under| plain(&under.name) == plain(self.name())) => (0..self.all.len()).filter(|&i| self.all[i].rect.contains(x, y)).collect(),
            _ => return false,
        };
        !at.is_empty()
            && match &self.told {
                Told::These(meant) => at.iter().all(|i| meant.contains(i)),
                Told::BySight => seen,
                Told::Unsaid => false,
            }
    }
}

/// Whether `said` has `name` in it as what it is about. "Ao lado de Início" is about something else.
pub(crate) fn names(said: &str, name: &str) -> bool {
    let (said, name) = (plain(said), plain(name));
    if name.trim().chars().count() < 2 {
        return false;
    }
    said.match_indices(&name).any(|(at, _)| {
        !matches!(said[..at].split_whitespace().next_back(), Some("de" | "do" | "da" | "ao" | "no" | "na" | "em" | "sob" | "sobre" | "of" | "to" | "in" | "on" | "under" | "over" | "near" | "by" | "beside" | "above" | "below"))
    })
}

/// [`of`] for the name that a description of the model is about: the longest one, for "Salvar como" is not "Salvar".
pub(crate) async fn described(client: &SceneClient, request: &Request, scene: &Scene, said: &str) -> Option<Alike> {
    let name = scene.elements.iter().filter(|e| !e.menu && (plain(&e.name) == plain(said) || names(said, &e.name))).map(|e| &e.name).max_by_key(|name| name.chars().count())?;
    of(client, request, scene, name, None).await
}

/// All that has the name `name`, and which of them the user means. `None` when it is alone. A field and the button beside
/// it that have one name are told apart by what they are: with `editable` only the ones of that kind count, and without
/// it there is nothing to say while there are both.
pub(crate) async fn of(client: &SceneClient, request: &Request, scene: &Scene, name: &str, editable: Option<bool>) -> Option<Alike> {
    if name == UNNAMED_FIELD {
        return None;
    }
    let name = plain(name);
    let mut all: Vec<Element> = scene.elements.iter().filter(|e| !e.menu && !name.trim().is_empty() && plain(&e.name) == name).cloned().collect();
    match editable {
        Some(editable) => all.retain(|e| e.is_editable() == editable),
        None if all.iter().any(Element::is_editable) && !all.iter().all(Element::is_editable) => return None,
        None => {}
    }
    if all.len() < 2 {
        return None;
    }
    let mut rows = Vec::new();
    let mut boxes = if all.len() <= MOST { client.boxes_of(scene, &all).await } else { None };
    if let Some(boxes) = &mut boxes {
        // The row of a list and the link in it are one thing.
        let holds = |obj: &ObjRef| boxes.iter().any(|above| above.contains(obj));
        let kept: Vec<bool> = all.iter().map(|e| !holds(&e.obj)).collect();
        for (row, _) in all.iter().zip(&kept).filter(|(_, kept)| !**kept) {
            let link = (0..all.len()).find(|&i| kept[i] && boxes[i].contains(&row.obj));
            rows.extend(link.map(|link| (row.obj.clone(), all[link].obj.clone())));
        }
        let mut keeps = kept.iter().copied();
        all.retain(|_| keeps.next().unwrap_or(true));
        let mut keeps = kept.iter().copied();
        boxes.retain(|_| keeps.next().unwrap_or(true));
        if all.len() < 2 {
            return None;
        }
    }
    let answers = request.answers.iter().any(|asked| plain(asked) == name);
    let said = said_of(&request.asked, &name, answers, all.iter().all(|e| e.role == "link"));
    let parts = match &boxes {
        Some(boxes) if said.iter().any(Said::needs_words) => client.words_of_their_own(&all, boxes).await,
        _ => vec![None; all.len()],
    };
    let told = told(&said, &all.iter().map(|e| (e.rect, !e.offscreen)).collect::<Vec<_>>(), &parts);
    Some(Alike { all, told, rows })
}

/// What the words of the user come to, for things with these places and these words around them.
fn told(said: &[Said], all: &[(Rect, bool)], parts: &[Option<Vec<String>>]) -> Told {
    let mut meant: Vec<usize> = Vec::new();
    for said in said.iter().filter(|one| said.len() == 1 || **one != Said::Nothing) {
        meant.extend(match said {
            Said::Nothing => {
                // The user sees one of them, and knows nothing of the others.
                let shown: Vec<usize> = (0..all.len()).filter(|&i| all[i].1).collect();
                if shown.len() == 1 { shown } else { Vec::new() }
            }
            Said::Unclear => return Told::Unsaid,
            Said::Place(place) => place.of(all).into_iter().collect(),
            Said::Sight(word) => match with_words(std::slice::from_ref(word), parts).as_deref() {
                Some([one]) => vec![*one],
                _ => return Told::BySight,
            },
            Said::Around(words) => with_words(words, parts).filter(|with| with.len() == 1).unwrap_or_default(),
            Said::All(words) if words.is_empty() => (0..all.len()).collect(),
            Said::All(words) if words.iter().all(|word| GENERIC.contains(&word.as_str())) && with_words(words, parts).is_none_or(|with| with.is_empty()) => (0..all.len()).collect(),
            Said::All(words) => with_words(words, parts).unwrap_or_default(),
            Said::Both if all.len() == 2 => vec![0, 1],
            Said::Both => Vec::new(),
        });
    }
    meant.sort_unstable();
    meant.dedup();
    if meant.is_empty() { Told::Unsaid } else { Told::These(meant) }
}

/// What tells one thing from another of the same name, in the words of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// The name, or nothing of it, and no word more.
    Nothing,
    /// Something that is not understood, or that takes back.
    Unclear,
    Place(Place),
    Sight(String),
    /// What is written in the part of the window that it is in.
    Around(Vec<String>),
    /// All of them, or all with these words.
    All(Vec<String>),
    Both,
}

impl Said {
    fn needs_words(&self) -> bool {
        match self {
            Self::Around(_) | Self::Sight(_) => true,
            Self::All(words) => !words.is_empty(),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Top,
    Bottom,
    Left,
    Right,
    Middle,
    /// In the order of reading, from 1 on.
    Nth(usize),
    Last,
}

impl Place {
    fn named(word: &str) -> Option<Self> {
        Some(match word {
            "cima" | "acima" | "topo" | "alto" | "superior" | "top" | "upper" => Self::Top,
            "baixo" | "embaixo" | "abaixo" | "fundo" | "rodape" | "inferior" | "bottom" | "lower" => Self::Bottom,
            "esquerda" | "esquerdo" | "left" => Self::Left,
            "direita" | "direito" | "right" => Self::Right,
            "meio" | "centro" | "middle" => Self::Middle,
            "primeiro" | "primeira" | "first" => Self::Nth(1),
            "segundo" | "segunda" | "second" => Self::Nth(2),
            "terceiro" | "terceira" | "third" => Self::Nth(3),
            "quarto" | "quarta" | "fourth" => Self::Nth(4),
            "ultimo" | "ultima" | "last" => Self::Last,
            _ => return None,
        })
    }

    /// Whether it is a matter of how many there are.
    fn counts(self) -> bool {
        matches!(self, Self::Nth(_) | Self::Last)
    }

    /// The one that stands there, of all with their places and whether they are in view, if none of the others may be
    /// meant as well.
    fn of(self, all: &[(Rect, bool)]) -> Option<usize> {
        let every: Vec<(usize, Rect)> = all.iter().map(|(rect, _)| *rect).enumerate().collect();
        let shown: Vec<(usize, Rect)> = every.iter().copied().filter(|(i, _)| all[*i].1).collect();
        if shown.len() < 2 {
            return self.among(&every);
        }
        let seen = self.among(&shown);
        // "O primeiro" of a page that was scrolled may be the first that is seen, or the first of the page.
        let counts = matches!(self, Self::Nth(_) | Self::Last | Self::Middle);
        seen.filter(|_| !counts || shown.len() == every.len() || self.among(&every) == seen)
    }

    fn among(self, shown: &[(usize, Rect)]) -> Option<usize> {
        if shown.len() < 2 {
            return None;
        }
        // How far each one is on the way there, and how much of a lead is no chance.
        let far = |r: &Rect| {
            let (x, y) = r.center();
            match self {
                Self::Top => (-y, r.h / 2.0),
                Self::Bottom => (y, r.h / 2.0),
                Self::Left => (-x, r.w / 2.0),
                _ => (x, r.w / 2.0),
            }
        };
        if matches!(self, Self::Top | Self::Bottom | Self::Left | Self::Right) {
            let (best, rect) = shown.iter().max_by(|(_, a), (_, b)| far(a).0.total_cmp(&far(b).0))?;
            let (most, lead) = far(rect);
            return shown.iter().all(|(i, r)| i == best || most - far(r).0 > lead).then_some(*best);
        }
        let mut order = shown.to_vec();
        order.sort_by(|(_, a), (_, b)| a.center().1.total_cmp(&b.center().1));
        let mut rows: Vec<Vec<(usize, Rect)>> = Vec::new();
        for one in order {
            match rows.last_mut() {
                Some(row) if one.1.center().1 - row[0].1.center().1 <= row[0].1.h / 2.0 => row.push(one),
                _ => rows.push(vec![one]),
            }
        }
        rows.iter_mut().for_each(|row| row.sort_by(|(_, a), (_, b)| a.x.total_cmp(&b.x)));
        let order: Vec<usize> = rows.into_iter().flatten().map(|(i, _)| i).collect();
        match self {
            Self::Nth(n) => order.get(n - 1).copied(),
            Self::Last => order.last().copied(),
            _ => (order.len() % 2 == 1).then(|| order[order.len() / 2]),
        }
    }
}

const ARTICLES: &[&str] = &["o", "a", "os", "as", "no", "na", "nos", "nas", "ao", "aos", "um", "uma", "pelo", "pela", "the"];
/// What it is, which says nothing of which one.
const KINDS: &[&str] = &["botao", "botoes", "link", "links", "campo", "campos", "aba", "opcao", "icone", "caixa", "button", "buttons", "field", "tab", "option", "icon", "box", "one", "ones"];
/// The same for what it belongs to, unless it is written there.
const GENERIC: &[&str] = &[
    "item", "itens", "produto", "produtos", "resultado", "resultados", "video", "videos", "musica", "musicas", "foto", "fotos", "imagem", "arquivo", "arquivos", "mensagem", "mensagens", "email", "emails",
    "pedido", "pedidos", "noticia", "noticias", "artigo", "evento", "nota", "notas", "coisa", "coisas", "items", "product", "products", "result", "results", "song", "photo", "picture", "file", "message",
];
const LINKS: &[&str] = &[
    "o", "a", "os", "as", "de", "da", "do", "das", "dos", "no", "na", "nos", "nas", "em", "ao", "aos", "um", "uma", "que", "esta", "fica", "aparece", "la", "ali", "mais", "bem", "dentro", "com", "para", "pra", "the",
    "on", "at", "in", "of", "from", "that", "this", "is", "inside", "to", "with", "for", "esse", "essa", "este", "aquele", "aquela",
];
/// Of the whole window, or of nothing on it.
const TELLS_NOTHING: &[&str] = &[
    "janela", "tela", "pagina", "site", "app", "aplicativo", "programa", "navegador", "firefox", "chrome", "window", "screen", "page", "browser", "dialogo", "dialog", "parte", "lado", "secao", "quadro", "area", "favor",
    "mim", "agora", "logo", "aqui", "please", "now", "here", "me", "por", "clica", "clique", "clicar", "aperta", "aperte", "apertar", "click", "press", "carrinho", "cesta", "sacola", "compras", "cart", "basket",
];
const WHOLE: &[&str] = &["janela", "tela", "pagina", "lista", "window", "screen", "page", "list"];
/// What comes after one of these is not about the target.
const ENDS_IT: &[&str] = &["escreve", "escreva", "digita", "digite", "coloca", "coloque", "poe", "write", "type"];
/// Another one than the one that is named, or less than all.
const TAKES_BACK: &[&str] = &["nao", "nem", "not", "don", "dont", "menos", "exceto", "fora", "except", "but", "mas", "ou", "or", "outro", "outra", "outros", "outras", "other", "others"];
const ALL: &[&str] = &["todos", "todas", "tudo", "cada", "all", "each", "every"];
const BOTH: &[&str] = &["dois", "duas", "ambos", "ambas", "both", "two"];
const SIGHTS: &[&str] = &[
    "verde", "azul", "vermelho", "vermelha", "amarelo", "amarela", "laranja", "roxo", "roxa", "rosa", "preto", "preta", "branco", "branca", "cinza", "maior", "menor", "grande", "pequeno", "pequena", "green",
    "blue", "red", "yellow", "orange", "purple", "pink", "black", "white", "gray", "grey", "bigger", "biggest", "smaller", "smallest", "big", "small",
];
/// What a request begins with before its verb.
const FILLERS: &[&str] = &["por", "favor", "quero", "queria", "preciso", "pode", "poderia", "voce", "eu", "me", "agora", "entao", "ai", "please", "can", "could", "you", "i", "want", "now"];
/// Verbs that go with anything that can be clicked.
const PRESSES: &[&str] = &[
    "clica", "clique", "clicar", "aperta", "aperte", "apertar", "toca", "toque", "tocar", "seleciona", "selecione", "selecionar", "escolhe", "escolha", "escolher", "click", "press", "tap", "select", "choose", "pick", "vai",
];
/// And with a link.
const OPENS: &[&str] = &["abre", "abra", "abrir", "ve", "veja", "ver", "mostra", "mostre", "entra", "entre", "acessa", "open", "show", "see"];

/// In place of the name.
const IT: &str = "@";

fn has(words: &[&str], word: &str) -> bool {
    words.contains(&word)
}

/// `asked`, a list of words for each thing that it asks for, with [`IT`] for the name.
fn clauses(asked: &str, name: &str) -> Vec<Vec<String>> {
    let mut parts: Vec<String> = Vec::new();
    for part in asked.split([',', ';', '.', '!', '?', ':', '\n']).map(plain) {
        let mut words = part.split_whitespace();
        let (Some(first), second) = (words.next(), words.next()) else { continue };
        // "Próximo, o de baixo", and "na janela de impressão, clica em Próximo".
        let goes_on = has(ARTICLES, first) && second.is_some_and(|word| matches!(word, "de" | "da" | "do" | "que") || Place::named(word).is_some());
        match parts.last_mut() {
            Some(last) if goes_on || last.split_whitespace().next().is_some_and(|word| matches!(word, "no" | "na" | "em" | "in" | "on")) => {
                last.push(' ');
                last.push_str(part.trim_start());
            }
            _ => parts.push(part),
        }
    }
    let mut all = Vec::new();
    for part in parts {
        let part = part.replace(name, &format!(" {IT} "));
        let words: Vec<&str> = part.split_whitespace().collect();
        let mut clause: Vec<String> = Vec::new();
        for (i, word) in words.iter().enumerate() {
            let next = words.get(i + 1).copied().unwrap_or_default();
            let ends = match *word {
                "e" | "and" | "then" => true,
                // "Depois do aviso" is a place.
                "depois" | "antes" | "after" | "before" => !matches!(next, "de" | "do" | "da" | "dos" | "das" | "of" | "the" | "que" | IT),
                _ => false,
            };
            if ends {
                all.push(std::mem::take(&mut clause));
            } else if matches!(*word, "vezes" | "times") && clause.last().is_some_and(|last| has(BOTH, last) || last.chars().all(|c| c.is_ascii_digit())) {
                // A double click.
                clause.pop();
            } else {
                clause.push((*word).to_string());
            }
        }
        all.push(clause);
    }
    all.retain(|clause| !clause.is_empty());
    all
}

/// What `asked` says of the ones with this `name`, which is as [`plain`] gives it: each of these is meant. `answers`: the
/// Dive had asked which one of them. `links`: they are links.
fn said_of(asked: &str, name: &str, answers: bool, links: bool) -> Vec<Said> {
    let clauses = clauses(asked, name);
    // "O leite", after "adiciona o café".
    let goes_on = |clause: &[String]| clause.len() == 1 || has(ARTICLES, &clause[0]);
    let named = |clause: &Vec<String>| clause.iter().any(|word| word == IT);
    if let Some(first) = clauses.iter().position(named) {
        let own: Vec<Said> = clauses.iter().filter(|clause| named(clause)).map(|clause| told_by(clause, true)).collect();
        if own.iter().any(|said| *said != own[0]) {
            return vec![Said::Unclear];
        }
        let mut all = vec![own[0].clone()];
        if matches!(all[0], Said::Around(_)) && own.len() == 1 {
            all.extend(clauses[first + 1..].iter().take_while(|clause| goes_on(clause)).map(|clause| told_by(&about_it(clause).1, false)).filter(|said| matches!(said, Said::Around(_))));
        }
        return all;
    }
    // Nobody said the name: "adiciona o café", with a button "Adicionar" for each thing.
    let about_the_name = |verb: &str| {
        let first = name.split_whitespace().next().unwrap_or_default();
        let shared = verb.chars().zip(first.chars()).take_while(|(a, b)| a == b).count();
        shared >= 3 && shared + 2 >= verb.chars().count().min(first.chars().count())
    };
    let mut asks: Vec<(String, Vec<Said>)> = Vec::new();
    for clause in &clauses {
        let clause: Vec<String> = clause.iter().skip_while(|word| has(FILLERS, word)).cloned().collect();
        if clause.is_empty() {
            continue;
        }
        let (verb, words) = about_it(&clause);
        let bare = clause.len() == 1 && (about_the_name(&verb) || has(PRESSES, &verb) || has(OPENS, &verb));
        let said = if bare { Said::Nothing } else { told_by(&words, false) };
        match asks.last_mut() {
            Some((_, all)) if goes_on(&clause) => all.extend(Some(said).filter(|said| matches!(said, Said::Around(_)))),
            _ => asks.push((verb, vec![said])),
        }
    }
    asks.retain(|(_, said)| said.iter().any(|said| *said != Said::Nothing));
    if asks.iter().any(|(verb, _)| about_the_name(verb)) {
        asks.retain(|(verb, _)| about_the_name(verb));
    }
    match asks.as_slice() {
        [] => vec![Said::Nothing],
        [(verb, said)] => {
            // "Abre o primeiro" is not about two buttons "Aceitar", and "coloca o tênis no carrinho" does not say the button.
            let is_answer = verb.is_empty() || !has(TAKES_BACK, verb) && clauses.len() == 1 && clauses[0].len() == 1;
            let fits = about_the_name(verb) || has(PRESSES, verb) || links && has(OPENS, verb) || answers && is_answer;
            if has(TAKES_BACK, verb) {
                vec![Said::Unclear]
            } else if fits {
                said.clone()
            } else {
                vec![Said::Nothing]
            }
        }
        several if several.iter().any(|(verb, _)| has(TAKES_BACK, verb)) => vec![Said::Unclear],
        several if several.iter().all(|(verb, _)| about_the_name(verb)) => several.iter().flat_map(|(_, said)| said.clone()).collect(),
        _ => vec![Said::Nothing],
    }
}

/// The verb of a request that does not say the name, and the same words with [`IT`] where the name would be.
fn about_it(clause: &[String]) -> (String, Vec<String>) {
    let at = clause.iter().take(2).position(|word| has(ARTICLES, word));
    // "De baixo" and "segundo" answer without an article.
    let answer = at == Some(0) || matches!(clause[0].as_str(), "de" | "do" | "da" | "esse" | "essa" | "este" | "esta" | "aquele" | "aquela" | "this" | "that") || Place::named(&clause[0]).is_some();
    let verb = if answer { String::new() } else { clause[0].clone() };
    let mut words = clause.to_vec();
    match at {
        Some(at) => words.insert(at, IT.into()),
        None if clause.len() == 1 || answer => words.splice(..0, [IT.to_string(), "o".to_string()]).for_each(drop),
        None => words.splice(1..1, [IT.to_string(), "o".to_string()]).for_each(drop),
    }
    (verb, words)
}

/// What one part of a request says of [`IT`], which is in there. `named`: it is there for the name.
fn told_by(words: &[String], named: bool) -> Said {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let its: Vec<usize> = (0..words.len()).filter(|&i| words[i] == IT).collect();
    let [at] = its[..] else { return Said::Unclear };
    if words.iter().any(|word| has(TAKES_BACK, word)) {
        return Said::Unclear;
    }
    let telling = |words: &[&str]| -> Vec<String> {
        let upto = words.iter().take_while(|word| !has(ENDS_IT, word));
        upto.filter(|word| **word != IT && !has(LINKS, word) && !has(KINDS, word) && !has(TELLS_NOTHING, word)).map(|word| word.to_string()).collect()
    };
    if let Some(all) = words.iter().position(|word| has(ALL, word) || has(BOTH, word)) {
        let more = telling(&words[all + 1..]);
        return match has(ALL, words[all]) {
            true => Said::All(more),
            false if more.is_empty() => Said::Both,
            false => Said::Unclear,
        };
    }
    let (mut before, mut after) = (&words[..at], &words[at + 1..]);
    while let [rest @ .., last] = before
        && has(KINDS, last)
    {
        before = rest;
    }
    while let [first, rest @ ..] = after
        && has(KINDS, first)
    {
        after = rest;
    }
    // "O primeiro Próximo", and not "primeiro clica em Próximo".
    if let [.., article, last] = before
        && (has(ARTICLES, article) || has(KINDS, article))
    {
        let ahead = Place::named(last).map(Said::Place).or_else(|| has(SIGHTS, last).then(|| Said::Sight(last.to_string())));
        if let Some(ahead) = ahead {
            // "Contando de baixo", "depois do aviso": it is another one then.
            return if telling(after).is_empty() { ahead } else { Said::Unclear };
        }
    }
    // "Adicionar café", when that is the button.
    let is_verb = named && before.iter().all(|word| has(FILLERS, word));
    let links = after.iter().take_while(|word| has(LINKS, word)).count();
    let link = after[..links].last().copied().unwrap_or_default();
    let mut core = &after[links..];
    while let [first, rest @ ..] = core
        && has(KINDS, first)
        && !rest.is_empty()
    {
        core = rest;
    }
    let behind = match core {
        [] => Said::Nothing,
        [place, rest @ ..] if Place::named(place).is_some_and(|place| !place.counts() || matches!(link, "o" | "a" | "the") || !named && has(ARTICLES, link)) => {
            let mut rest = rest;
            while let [first, more @ ..] = rest
                && (has(KINDS, first) || has(GENERIC, first))
            {
                rest = more;
            }
            // "À direita do Cancelar" is not the one most to the right.
            let of_another = matches!(rest, [link, what, ..] if matches!(*link, "de" | "do" | "da" | "dos" | "das" | "of" | "to") && !has(WHOLE, what));
            let more: Vec<String> = telling(rest).into_iter().filter(|word| !has(WHOLE, word)).collect();
            match Place::named(place) {
                Some(place) if !of_another && more.is_empty() => Said::Place(place),
                _ => Said::Unclear,
            }
        }
        [sight, rest @ ..] if has(SIGHTS, sight) && telling(rest).is_empty() => Said::Sight(sight.to_string()),
        core => match telling(core) {
            words if words.is_empty() => Said::Nothing,
            words if links > 0 || is_verb => Said::Around(words),
            _ => Said::Unclear,
        },
    };
    let around = match before {
        ["no" | "na" | "em" | "in" | "on", rest @ ..] => telling(rest),
        _ => Vec::new(),
    };
    match behind {
        behind if around.is_empty() => behind,
        Said::Nothing => Said::Around(around),
        _ => Said::Unclear,
    }
}

/// Those whose own part of the window has all these words. `None` when one of the parts was not read: it may have them too.
fn with_words(words: &[String], parts: &[Option<Vec<String>>]) -> Option<Vec<usize>> {
    let parts: Vec<String> = parts.iter().map(|part| part.as_ref().map(|part| plain(&part.join(" ")))).collect::<Option<_>>()?;
    let with = |part: &str, word: &str, same: fn(&str, &str) -> bool| part.split_whitespace().any(|there| same(word, there));
    let words: Vec<&String> = words.iter().filter(|word| !has(GENERIC, word) || parts.iter().any(|part| with(part, word, akin))).collect();
    if words.is_empty() {
        return Some(Vec::new());
    }
    let find = |same: fn(&str, &str) -> bool| -> Vec<usize> { (0..parts.len()).filter(|&i| words.iter().all(|word| with(&parts[i], word, same))).collect() };
    let exact = find(|a, b| a == b);
    Some(if exact.is_empty() { find(akin) } else { exact })
}

/// Whether two words are one: the same, or more than one of it. "Contato" and "contrato" are not, however alike.
fn akin(a: &str, b: &str) -> bool {
    /// What a person calls the window that says the other.
    const PRINTS: &[&str] = &["impressao", "imprimir", "imprime", "print", "printing"];
    let many = |one: &str, many: &str| many.strip_prefix(one).is_some_and(|end| matches!(end, "s" | "es")) && one.len() > 2;
    a == b || many(a, b) || many(b, a) || has(PRINTS, a) && has(PRINTS, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of buttons that the Dive did not ask about.
    fn said(asked: &str, name: &str) -> Vec<Said> {
        said_of(asked, &plain(name), false, false)
    }

    fn around(words: &[&str]) -> Said {
        Said::Around(words.iter().map(|word| word.to_string()).collect())
    }

    fn parts(parts: &[&str]) -> Vec<Option<Vec<String>>> {
        parts.iter().map(|part| Some(vec![part.to_string()])).collect()
    }

    /// Which of the things in these rows, all of them in view, with these words around them.
    fn meant(asked: &str, name: &str, words: &[&str]) -> Told {
        let places: Vec<(Rect, bool)> = (0..words.len()).map(|row| (Rect { x: 100.0, y: 40.0 * row as f64, w: 100.0, h: 30.0 }, true)).collect();
        told(&said(asked, name), &places, &parts(words))
    }

    fn these(meant: &[usize]) -> Told {
        Told::These(meant.to_vec())
    }

    const SHOP: &[&str] = &["Café torrado 500 g R$ 20", "Leite integral R$ 6", "Pão de forma R$ 9"];

    #[test]
    fn a_request_that_tells_which_one() {
        for (asked, place) in [
            ("clica no Próximo de baixo", Place::Bottom),
            ("Clique no botão Próximo que está mais em cima, por favor.", Place::Top),
            ("clica no Próximo, o de baixo", Place::Bottom),
            ("clica no Próximo à direita da tela", Place::Right),
            ("clica duas vezes no Próximo de baixo", Place::Bottom),
            ("clica no primeiro botão Próximo", Place::Nth(1)),
            ("abre a página e clica no último Próximo", Place::Last),
            ("click the second Próximo button", Place::Nth(2)),
            ("clica no de baixo", Place::Bottom),
            ("clica no segundo", Place::Nth(2)),
            ("press the bottom one", Place::Bottom),
            ("clica na da esquerda", Place::Left),
        ] {
            assert_eq!(said(asked, "Próximo"), [Said::Place(place)], "{asked}");
        }
        for asked in ["clica no Próximo verde", "clica no botão verde Próximo", "clica no verde"] {
            assert_eq!(said(asked, "Próximo"), [Said::Sight("verde".into())], "{asked}");
        }
        for asked in ["clica no Próximo da janela de impressão", "na janela de impressão, clica em Próximo", "clica no da janela de impressão"] {
            assert_eq!(said(asked, "Próximo"), [around(&["impressao"])], "{asked}");
        }
        assert_eq!(said("no campo Próximo da entrega escreve pagamento", "Próximo"), [around(&["entrega"])]);
        assert_eq!(said("clica nos dois Próximo", "Próximo"), [Said::Both]);
        assert_eq!(said("clica em todos os Próximo", "Próximo"), [Said::All(vec![])]);
    }

    #[test]
    fn a_request_that_says_nothing_of_it() {
        for asked in [
            "",
            "clica em Próximo",
            "clica no botão Próximo da janela",
            "primeiro clica em Próximo",
            "primeiro, clica em Próximo",
            "abre a primeira aba e clica em Próximo",
            "vai no final da página e clica em Próximo",
            "imprime a conta e clica em Próximo",
            "clica em Próximo por favor",
            "escreve de baixo no campo Próximo",
        ] {
            assert_eq!(said(asked, "Próximo"), [Said::Nothing], "{asked}");
        }
    }

    #[test]
    fn a_request_that_is_not_understood_is_no_reason() {
        for asked in [
            "não clica no Próximo de baixo",
            "clica no Próximo que não é o de baixo",
            "clica no Próximo de cima ou de baixo",
            "clica no Próximo de cima e depois no Próximo de baixo",
            "clica no Próximo de baixo e depois em Próximo",
            "clica no Próximo à direita do Cancelar",
            "clica no primeiro Próximo da impressão",
            "clica no primeiro Próximo depois do aviso",
            "clica no Próximo antes do aviso",
            "clica no segundo Próximo contando de baixo",
            "clica no outro Próximo",
        ] {
            let told = told(&said(asked, "Próximo"), &[(Rect { x: 0.0, y: 0.0, w: 9.0, h: 9.0 }, true), (Rect { x: 0.0, y: 50.0, w: 9.0, h: 9.0 }, true)], &parts(&["Dados", "Pagamento"]));
            assert_eq!(told, Told::Unsaid, "{asked}");
        }
    }

    /// The table of what HAS to be clicked, see the report.
    #[test]
    fn in_a_shop_the_thing_that_was_asked_for_is_found() {
        for name in ["Adicionar", "Adicionar ao carrinho"] {
            for (asked, which) in [
                ("adiciona o café", &[0][..]),
                ("Adiciona o café no carrinho, por favor", &[0]),
                ("quero adicionar café torrado ao carrinho", &[0]),
                ("adiciona o café e o leite", &[0, 1]),
                ("adiciona café, leite e pão", &[0, 1, 2]),
                ("adiciona todos", &[0, 1, 2]),
                ("adiciona todos os produtos no carrinho", &[0, 1, 2]),
                ("adiciona o primeiro", &[0]),
                ("adiciona o último produto", &[2]),
                ("abre o site do mercado e adiciona o pão", &[2]),
            ] {
                assert_eq!(meant(asked, name, SHOP), these(which), "{name}: {asked}");
            }
        }
        assert_eq!(meant("clica no Adicionar do leite", "Adicionar", SHOP), these(&[1]));
        assert_eq!(meant("adicionar o café e o leite", "Adicionar", SHOP), these(&[0, 1]));
        for asked in ["coloca o leite no carrinho", "adiciona um produto", "adiciona o café descafeinado", "adiciona todos menos o pão", "adiciona o chá", "não adiciona o café", "abre o primeiro", "o primeiro", "abre o leite e paga o pão"] {
            assert_eq!(meant(asked, "Adicionar", SHOP), Told::Unsaid, "{asked}");
        }
        // the answers to the question
        for (asked, which) in [("o do leite", 1), ("o leite", 1), ("leite", 1), ("o do leite integral", 1), ("o do pão de forma", 2), ("de baixo", 2), ("esse de cima", 0), ("o segundo", 1)] {
            let places: Vec<(Rect, bool)> = (0..3).map(|row| (Rect { x: 0.0, y: 40.0 * f64::from(row), w: 100.0, h: 30.0 }, true)).collect();
            for name in [" adicionar ", " aceitar "] {
                assert_eq!(told(&said_of(asked, name, true, false), &places, &parts(SHOP)), these(&[which]), "{asked}");
                assert_eq!(told(&said_of(asked, name, false, false), &places, &parts(SHOP)), Told::Unsaid, "{asked}: nobody had asked about that");
            }
        }
        assert_eq!(meant("adiciona o café", "Adicionar", &["Café torrado", "Café moído", "Leite"]), Told::Unsaid, "two of them");
        assert_eq!(meant("adiciona o café", "Adicionar", &["Leite", "Pão", "Chá"]), Told::Unsaid, "none of them");
        assert_eq!(told(&said("adiciona o café", "Adicionar"), &[(Rect { x: 0.0, y: 0.0, w: 9.0, h: 9.0 }, true); 2], &[Some(vec!["Café torrado".into()]), None]), Told::Unsaid, "the other did not tell what it is");
        let one_in_view = [(Rect { x: 0.0, y: 0.0, w: 9.0, h: 9.0 }, true), (Rect { x: 0.0, y: 900.0, w: 9.0, h: 9.0 }, false)];
        assert_eq!(told(&said("adiciona o café", "Adicionar"), &one_in_view, &parts(&["Leite", "Pão"])), Told::Unsaid, "the only one in view is of something else");
        assert_eq!(meant("adiciona o café moído", "Adicionar", &["Café torrado", "Café moído", "Leite"]), these(&[1]));
    }

    #[test]
    fn the_first_of_a_list_goes_with_what_the_list_is() {
        let first = [Said::Place(Place::Nth(1))];
        assert_eq!(said_of("abre o primeiro resultado", " detalhes ", false, true), first);
        assert_eq!(said_of("abre o primeiro", " aceitar ", false, false), [Said::Nothing], "that is not about the notice");
        assert_eq!(said_of("aceita o primeiro", " aceitar ", false, false), first);
        // without a verb it is an answer, and only to what was asked
        assert_eq!(said_of("o primeiro", " aceitar ", true, false), first);
        assert_eq!(said_of("o primeiro", " aceitar ", false, false), [Said::Nothing]);
        assert_eq!(said_of("abre o primeiro", " aceitar ", true, false), [Said::Nothing]);
        assert_eq!(said_of("o verde", " aceitar ", true, false), [Said::Sight("verde".into())]);
        assert_eq!(said_of("a da esquerda", " aceitar ", true, false), [Said::Place(Place::Left)]);
    }

    #[test]
    fn a_day_of_the_week_is_no_order() {
        for asked in ["clica na Reunião de segunda", "clica na Reunião na segunda"] {
            assert_eq!(said(asked, "Reunião"), [around(&["segunda"])], "{asked}");
            assert_eq!(meant(asked, "Reunião", &["Segunda-feira 9h", "Quarta-feira 9h"]), these(&[0]), "{asked}");
            assert_eq!(meant(asked, "Reunião", &["Terça 9h", "Quarta 9h"]), Told::Unsaid, "{asked}");
        }
        assert_eq!(said_of("a de quarta", " reuniao ", true, false), [around(&["quarta"])]);
        assert_eq!(said("clica na segunda Reunião", "Reunião"), [Said::Place(Place::Nth(2))]);
    }

    #[test]
    fn a_place_is_told_only_when_one_stands_out() {
        let at = |x: f64, y: f64, shown: bool| (Rect { x, y, w: 100.0, h: 30.0 }, shown);
        // two in a row, and one under them
        let three = [at(300.0, 204.0, true), at(100.0, 200.0, true), at(100.0, 400.0, true)];
        assert_eq!(Place::Bottom.of(&three), Some(2));
        assert_eq!(Place::Top.of(&three), None, "two of them are at the top");
        assert_eq!((Place::Right.of(&three), Place::Left.of(&three)), (Some(0), None));
        assert_eq!([1, 2, 3, 4].map(|n| Place::Nth(n).of(&three)), [Some(1), Some(0), Some(2), None]);
        assert_eq!((Place::Last.of(&three), Place::Middle.of(&three), Place::Middle.of(&three[..2])), (Some(2), Some(0), None));
        // one more under what is seen
        let more = [three[0], three[1], three[2], at(100.0, 900.0, false)];
        assert_eq!((Place::Bottom.of(&more), Place::Nth(1).of(&more), Place::Last.of(&more)), (Some(2), Some(1), None));
        // one of them is seen: up and down are told by the page
        let one = [at(100.0, 200.0, true), at(100.0, 900.0, false)];
        assert_eq!((Place::Top.of(&one), Place::Bottom.of(&one)), (Some(0), Some(1)));
        let parts = [None, None];
        assert_eq!(told(&[Said::Nothing], &one, &parts), these(&[0]), "the user sees only that one");
        assert_eq!(told(&[Said::Nothing], &three[..2], &parts), Told::Unsaid);
        assert_eq!(told(&[Said::Unclear], &one, &parts), Told::Unsaid);
    }

    #[test]
    fn words_tell_only_when_one_part_has_them_all() {
        let with = |words: &[&str], there: &[Option<Vec<String>>]| with_words(&words.iter().map(|word| word.to_string()).collect::<Vec<_>>(), there);
        let two = parts(&["Dados da conta", "Imprimir a conta"]);
        for (words, which) in [(&["dados"][..], &[0][..]), (&["impressao"], &[1]), (&["impressao", "conta"], &[1]), (&["conta"], &[0, 1]), (&["contas"], &[0, 1]), (&["aviso"], &[]), (&["dados", "aviso"], &[]), (&["produto"], &[])] {
            assert_eq!(with(words, &two).as_deref(), Some(which), "{words:?}");
        }
        assert_eq!(with(&["dados"], &[two[0].clone(), None]), None, "the other may have it too");
        assert_eq!(with(&["entrega"], &parts(&["Entrada", "Pagamento"])), Some(vec![]));
        assert_eq!(with(&["contrato"], &parts(&["Contato", "Outros"])), Some(vec![]));
        assert_eq!(told(&[Said::Sight("azul".into())], &[(Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, true); 2], &parts(&["Linha Azul", "Linha Verde"])), these(&[0]));
    }

    #[test]
    fn a_name_counts_as_words_of_its_own() {
        assert!(names("o botão Próximo de baixo", "próximo") && names("Próximo", "próximo"));
        assert!(!names("aproximação", "próximo") && !names("o botão", "") && !names("x", "x"));
        assert!(!names("o campo de busca ao lado de Início", "Início"), "that is only where it is");
    }

    /// One over the other, at the same place: what the app says is there counts, and not the first that fits.
    #[test]
    fn of_two_at_one_place_the_one_on_top_is_the_one_there() {
        let mut all = vec![crate::scene::tests::element("Próximo", 0.0, 0.0, false), crate::scene::tests::element("Próximo", 0.0, 0.0, false)];
        for (i, one) in all.iter_mut().enumerate() {
            one.obj = ObjRef::for_test(":1.7", &format!("/{i}"));
        }
        let (page, dialog, at) = (all[0].clone(), all[1].clone(), all[0].rect.center());
        let alike = Alike { all, told: these(&[0]), rows: vec![(ObjRef::for_test(":1.7", "/row"), page.obj.clone())] };
        assert!(alike.allows(at, Some(&page), false) && !alike.allows(at, Some(&dialog), true));
        assert!(!alike.allows(at, None, true), "nobody tells which of them it is");
        assert!(alike.allows(at, Some(&Element { obj: ObjRef::for_test(":1.7", "/row"), ..page.clone() }), false), "the row is the link in it");
        assert!(!alike.allows(at, Some(&Element { obj: ObjRef::for_test(":1.7", "/x"), name: "Fechar".into(), ..page }), true));
    }
}
