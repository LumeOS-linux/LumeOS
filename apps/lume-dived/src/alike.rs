// SPDX-License-Identifier: GPL-3.0-or-later
//! Two things on a window with the same name. Only the words of the user tell which one is meant: what the model says of
//! it is a guess of its own, and so is what the eyes find.
//!
//! Where the words do not tell for sure, the answer is a question. What this does not know is a limit that is told in
//! the report of it, and never a click.

use crate::actions::Presses;
use crate::risk::{self, plain};
use crate::scene::{Element, ObjRef, Part, Rect, Scene, SceneClient, UNNAMED_FIELD};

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

/// What the words of the user come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    /// The screen shows that it is one of these.
    These(Vec<usize>),
    /// The user described it in a way that no list shows, "a mais barata": one of these, by the choice of the model.
    Described(Vec<usize>),
    /// "Todas as fotos", for what cannot be taken back, and not every one of that name says that it is a photo: these, after a yes.
    Kind(Vec<usize>),
    /// By a colour or a size, which only a picture shows.
    BySight,
    Unsaid,
}

/// What becomes of a click on one of several things with the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    Press,
    /// The eyes look first, by the words of the user.
    Look,
    /// The user says yes to this one.
    AskYes,
    AskWhich,
}

/// The rule for all of them, and the only place where it stands. `at`: what the click would be on, all that may be there.
/// `looked`: the eyes were asked with the words of the user. `undone`: what the click does can be taken back.
fn next(told: &Told, at: &[usize], looked: bool, undone: bool) -> Next {
    let within = |meant: &[usize]| !at.is_empty() && at.iter().all(|i| meant.contains(i));
    match told {
        Told::These(meant) if within(meant) => Next::Press,
        Told::Described(meant) | Told::Kind(meant) if within(meant) && at.len() == 1 => if undone { Next::Press } else { Next::AskYes },
        Told::BySight if !looked => Next::Look,
        Told::BySight if !at.is_empty() => if undone { Next::Press } else { Next::AskYes },
        _ => Next::AskWhich,
    }
}

/// All that has one name, at least two.
#[derive(Debug)]
pub(crate) struct Alike {
    pub all: Vec<Element>,
    pub told: Told,
    /// What a click on them does can be taken back.
    undone: bool,
    /// What is around each of them, when the user told by that which one it is.
    parts: Vec<Option<Part>>,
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
            Told::These(meant) | Told::Kind(meant) if meant.len() == 1 => self.all.get(meant[0]).filter(|e| e.offscreen),
            _ => None,
        }
    }

    /// What the user is told of the one that was clicked, by the words around it. As the app has them, and not the model.
    pub fn called(&self, under: &Element) -> Option<String> {
        self.called_at(self.index(under)?)
    }

    fn called_at(&self, i: usize) -> Option<String> {
        self.parts.get(i)?.as_ref()?.called()
    }

    /// What one yes is for, when it is for all of a kind: each of them with what is around it, for a list may give its buttons
    /// to other rows. One with nothing around it is not among them, and is asked about again.
    pub fn all_of_the_kind(&self) -> Vec<(ObjRef, String)> {
        let Told::Kind(meant) = &self.told else { return Vec::new() };
        meant.iter().filter_map(|&i| Some((self.all[i].obj.clone(), self.called_at(i)?))).collect()
    }

    /// Whether the user said yes to a kind with this one in it.
    pub fn is_among(&self, yes_to: &[(ObjRef, String)], under: &Element) -> bool {
        let Some(i) = self.index(under) else { return false };
        matches!(self.told, Told::Kind(_)) && self.called_at(i).is_some_and(|called| yes_to.iter().any(|(obj, was)| *obj == self.all[i].obj && *was == called))
    }

    /// What the question tells of this one: what is around it, or how many a yes is for, and the first of them.
    pub fn asks_about(&self, under: &Element) -> String {
        let Told::Kind(meant) = &self.told else { return self.called(under).unwrap_or_default() };
        for_all(meant.len(), meant.iter().filter_map(|&i| self.called_at(i)))
    }

    fn index(&self, under: &Element) -> Option<usize> {
        let obj = self.rows.iter().find(|(row, _)| *row == under.obj).map_or(&under.obj, |(_, link)| link);
        self.all.iter().position(|e| e.obj == *obj)
    }

    /// What becomes of a click at this point, where the app has `under`.
    pub fn next(&self, (x, y): (f64, f64), under: Option<&Element>, looked: bool) -> Next {
        let at: Vec<usize> = match under {
            Some(under) if self.index(under).is_some() => self.index(under).into_iter().collect(),
            Some(under) if plain(&under.name) != plain(self.name()) => Vec::new(),
            // The app gave it another number since, or nobody tells what is there.
            _ => (0..self.all.len()).filter(|&i| self.all[i].rect.contains(x, y)).collect(),
        };
        next(&self.told, &at, looked, self.undone)
    }
}

/// "Vale para 12: Praia; Serra; Contrato". It fits in what a question shows of the words around a button.
fn for_all(count: usize, names: impl Iterator<Item = String>) -> String {
    const MOST: usize = lume_dive_core::question::TITLE_MAX - 2;
    const LONG: usize = 18;
    let mut said = format!("Vale para {count}");
    for (nth, name) in names.take(3).enumerate() {
        let short: String = name.chars().take(LONG).collect();
        let cut = if short.len() < name.len() { "…" } else { "" };
        let more = format!("{said}{} {}{cut}", if nth == 0 { ":" } else { ";" }, short.trim_end());
        if more.chars().count() > MOST {
            break;
        }
        said = more;
    }
    said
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
    let mut said = said_of(&request.asked, &name, answers, all.iter().all(|e| e.role == "link"));
    for said in &mut said {
        // "Paga a fatura da Vivo", and each button says "Pagar fatura".
        if let Said::Thing(Thing { words, .. }) | Said::All(words) = said {
            words.retain(|word| !name.split_whitespace().any(|named| akin(named, word)));
        }
    }
    let shown = all.iter().filter(|e| !e.offscreen).count();
    let parts = match &boxes {
        Some(boxes) if said.iter().any(|said| said.needs_words(shown)) => client.words_of_their_own(&all, boxes).await,
        _ => vec![None; all.len()],
    };
    let undone = all.iter().all(can_be_undone);
    let mut told = told(&said, &spoken(&request.asked, &name), &all.iter().map(|e| (e.rect, !e.offscreen)).collect::<Vec<_>>(), &parts, undone);
    if matches!(told, Told::Described(_)) {
        // "O do aviso", and the notice is somewhere else on the window: it is none of these.
        let others = plain(&scene.elements.iter().filter(|e| !e.offscreen && plain(&e.name) != name).map(|e| e.name.as_str()).collect::<Vec<_>>().join(" "));
        let here = |word: &str| parts.iter().flatten().any(|part| contains(&plain(&part.words.join(" ")), word));
        let elsewhere = |word: &String| !has(GENERIC, word) && contains(&others, word) && !here(word);
        if said.iter().any(|said| matches!(said, Said::Thing(thing) if thing.words.iter().any(elsewhere))) {
            told = Told::Unsaid;
        }
    }
    Some(Alike { all, told, undone, parts, rows })
}

/// Whether what a click on it does can be taken back, as far as its name tells: one that nobody knows cannot. What the
/// question of `confirm.rs` is for never can, but for the bin, which gives back what is put there.
fn can_be_undone(e: &Element) -> bool {
    const BIN: &[&str] = &["mover para a lixeira", "mover para lixeira", "mandar para a lixeira", "enviar para a lixeira", "move to trash", "move to bin"];
    const BEGINS: &[&str] = &["abrir", "ver", "mostrar", "marcar", "desmarcar", "selecionar", "adicionar", "arquivar", "mover", "favoritar", "open", "view", "show", "mark", "select", "add", "archive", "move"];
    let name = plain(&e.name);
    let name = name.trim();
    e.is_editable()
        || BIN.contains(&name)
        || !risk::is_for_the_user(name, e.role) && (Presses::of(e.role, name) != Presses::Once || BEGINS.iter().any(|begins| name.strip_prefix(begins).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))))
}

/// What the words of the user come to, for things with these places and these words around them.
fn told(said: &[Said], spoken: &[String], all: &[(Rect, bool)], parts: &[Option<Part>], undone: bool) -> Told {
    use Told::These;
    let every = || (0..all.len()).collect::<Vec<_>>();
    let one = |said: &Said| match said {
        Said::Nothing => match (0..all.len()).filter(|&i| all[i].1).collect::<Vec<_>>()[..] {
            // The user sees one of them, and knows nothing of the others. But what they speak of may be out there.
            [seen] if !belongs_elsewhere(spoken, parts, seen) => Told::These(vec![seen]),
            _ => Told::Unsaid,
        },
        Said::Unclear => Told::Unsaid,
        Said::Place(place) => place.of(all).map_or(Told::Unsaid, |i| Told::These(vec![i])),
        Said::Sight(word) => match with_words(&Thing { words: vec![word.clone()], ..Thing::default() }, parts, true) {
            // A card that has the word may be another one than the green button: enough only for what can be taken back.
            These(one) if undone => These(one),
            _ => Told::BySight,
        },
        Said::Thing(thing) => with_words(thing, parts, undone),
        Said::Both if all.len() == 2 => Told::These(every()),
        Said::Both => Told::Unsaid,
        Said::All(words) if words.is_empty() => Told::These(every()),
        Said::All(words) => match find(words, parts) {
            Some(found) if found.absent.is_empty() && !found.with.is_empty() => if undone || found.everywhere { These(found.with) } else { Told::Kind(found.with) },
            _ => Told::Unsaid,
        },
    };
    match said {
        [said] => one(said),
        // "O café e o leite": what is not there is in none of them.
        several => {
            let each: Vec<Told> = several.iter().map(one).collect();
            let mut meant: Vec<usize> = each.iter().filter_map(|told| if let These(meant) | Told::Kind(meant) = told { Some(meant) } else { None }).flatten().copied().collect();
            meant.sort_unstable();
            meant.dedup();
            let of_a_kind = each.iter().any(|told| matches!(told, Told::Kind(_)));
            if meant.is_empty() { Told::Unsaid } else if of_a_kind { Told::Kind(meant) } else { These(meant) }
        }
    }
}

/// Whether something that the user spoke of is around another one, and not around `seen`.
fn belongs_elsewhere(spoken: &[String], parts: &[Option<Part>], seen: usize) -> bool {
    let is_in = |i: usize, word: &str| parts[i].as_ref().is_some_and(|part| contains(&plain(&part.words.join(" ")), word));
    spoken.iter().filter(|word| word.chars().count() > 3 && !has(GENERIC, word)).any(|word| !is_in(seen, word) && (0..parts.len()).any(|i| is_in(i, word)))
}

/// Something that the user called by its name, "o café", or described.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Thing {
    /// What is said of it, the thing itself first.
    words: Vec<String>,
    /// "O do banco": what it belongs to, which may not be written there.
    of: bool,
    /// "O mais barato". Of that, only `words` can be seen.
    most: bool,
    /// It was said of the thing before, "procura o leite e adiciona".
    before: bool,
}

/// What tells one thing from another of the same name, in the words of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// The name, or nothing of it, and no word more.
    Nothing,
    /// Something that is not understood.
    Unclear,
    Place(Place),
    Sight(String),
    Thing(Thing),
    /// All of them, or all with these words.
    All(Vec<String>),
    Both,
}

impl Said {
    fn needs_words(&self, shown: usize) -> bool {
        match self {
            Self::Thing(_) | Self::Sight(_) => true,
            Self::All(words) => !words.is_empty(),
            Self::Nothing => shown == 1,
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

const ARTICLES: &[&str] = &["o", "a", "os", "as", "no", "na", "nos", "nas", "ao", "aos", "um", "uma", "pelo", "pela", "the", "esse", "essa", "este", "esta", "aquele", "aquela", "this", "that"];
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
const BELONGS: &[&str] = &["de", "da", "do", "das", "dos", "que", "of", "from"];
/// Of the whole window, or of nothing on it.
const TELLS_NOTHING: &[&str] = &[
    "janela", "tela", "pagina", "site", "app", "aplicativo", "programa", "navegador", "firefox", "chrome", "window", "screen", "page", "browser", "dialogo", "dialog", "parte", "lado", "secao", "quadro", "area", "favor",
    "mim", "agora", "logo", "aqui", "please", "now", "here", "me", "por", "clica", "clique", "clicar", "aperta", "aperte", "apertar", "click", "press", "carrinho", "cesta", "sacola", "compras", "cart", "basket",
];
const WHOLE: &[&str] = &["janela", "tela", "pagina", "lista", "window", "screen", "page", "list"];
/// What comes after one of these is not about the target.
const ENDS_IT: &[&str] = &["escreve", "escreva", "digita", "digite", "coloca", "coloque", "poe", "write", "type"];
/// Another one than the one that is named, or less than all. What the user means then is not worked out here: they are asked.
const TAKES_BACK: &[&str] = &["nao", "nem", "not", "don", "dont", "menos", "exceto", "fora", "except", "but", "mas", "ou", "or", "outro", "outra", "outros", "outras", "other", "others"];
const ALL: &[&str] = &["todos", "todas", "tudo", "all", "every"];
const BOTH: &[&str] = &["dois", "duas", "ambos", "ambas", "both", "two"];
const SIGHTS: &[&str] = &[
    "verde", "azul", "vermelho", "vermelha", "amarelo", "amarela", "laranja", "roxo", "roxa", "rosa", "preto", "preta", "branco", "branca", "cinza", "maior", "menor", "grande", "pequeno", "pequena", "green",
    "blue", "red", "yellow", "orange", "purple", "pink", "black", "white", "gray", "grey", "bigger", "biggest", "smaller", "smallest", "big", "small",
];
/// What a request or an answer begins with, before what it says.
const FILLERS: &[&str] = &["por", "favor", "quero", "queria", "preciso", "pode", "poderia", "ser", "voce", "eu", "me", "agora", "entao", "ai", "sim", "isso", "ok", "please", "can", "could", "you", "i", "want", "now", "yes"];
/// Verbs that go with anything that can be clicked.
const PRESSES: &[&str] = &[
    "clica", "clique", "clicar", "aperta", "aperte", "apertar", "toca", "toque", "tocar", "seleciona", "selecione", "selecionar", "escolhe", "escolha", "escolher", "da", "click", "press", "tap", "select", "choose", "pick",
];
/// And with a link.
const OPENS: &[&str] = &["abre", "abra", "abrir", "ve", "veja", "ver", "mostra", "mostre", "entra", "entre", "acessa", "open", "show", "see"];
/// For the thing that was said before.
const PRONOUNS: &[&str] = &["ele", "ela", "isso", "isto", "esse", "essa", "o", "a", "it"];
/// Words that go together and say nothing of which one.
const IDIOMS: &[&[&str]] = &[&["de", "novo"], &["outra", "vez"], &["por", "favor"], &["mais", "uma", "vez"]];

/// In place of the name.
const IT: &str = "@";
/// Where a sentence, or a part of one, ends.
const STOP: &str = ",";

fn has(words: &[&str], word: &str) -> bool {
    words.contains(&word)
}

/// The words of a request, with [`IT`] for the name and [`STOP`] between its parts.
fn words_of(asked: &str, name: &str) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for part in asked.split([',', ';', '.', '!', '?', ':', '\n']).map(plain) {
        let part = part.replace(name, &format!(" {IT} "));
        let words: Vec<&str> = part.split_whitespace().collect();
        let mut i = 0;
        while let Some(word) = words.get(i) {
            if let Some(idiom) = IDIOMS.iter().find(|idiom| words[i..].starts_with(idiom)) {
                i += idiom.len();
                continue;
            }
            // A double click.
            if matches!(*word, "vezes" | "cliques" | "times" | "clicks") && all.last().is_some_and(|last| has(BOTH, last) || last.chars().all(|c| c.is_ascii_digit())) {
                all.pop();
            } else {
                all.push((*word).to_string());
            }
            i += 1;
        }
        all.push(STOP.into());
    }
    all
}

/// All that is said and may be a thing.
fn spoken(asked: &str, name: &str) -> Vec<String> {
    telling(&words_of(asked, name).iter().map(String::as_str).filter(|word| *word != STOP).collect::<Vec<_>>())
}

fn telling(words: &[&str]) -> Vec<String> {
    words.iter().filter(|word| **word != IT && !has(LINKS, word) && !has(KINDS, word) && !has(TELLS_NOTHING, word)).map(|word| word.to_string()).collect()
}

/// One thing that is asked for: its verb, or nothing, and its words. The first word that is no verb has [`IT`] before it
/// when the name is not said.
type Clause = Vec<String>;

fn clauses(words: &[String]) -> Vec<Clause> {
    let mut all: Vec<Clause> = vec![Vec::new()];
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).map_or("", String::as_str);
        let ends = match word.as_str() {
            STOP | "e" | "and" | "then" => true,
            // "Depois do aviso" is a place.
            "depois" | "antes" | "after" | "before" => !matches!(next, "de" | "do" | "da" | "dos" | "das" | "of" | "the" | "que" | IT),
            _ => false,
        };
        // "Na janela de impressão, clica em Próximo" is one.
        let goes_with_the_next = word == STOP && all.last().is_some_and(|clause| clause.first().is_some_and(|word| matches!(word.as_str(), "no" | "na" | "em" | "in" | "on")) && !clause.iter().any(|word| word == IT)) && !has(ARTICLES, next);
        match all.last_mut() {
            Some(clause) if !ends && !(clause.is_empty() && has(FILLERS, word)) => clause.push(word.clone()),
            _ if ends && !goes_with_the_next => all.push(Vec::new()),
            _ => {}
        }
    }
    all.retain(|clause| !clause.is_empty());
    all
}

/// Whether a part goes on with the one before it: "o leite", after "adiciona o café".
fn goes_on(clause: &[String]) -> bool {
    clause.len() == 1 || has(ARTICLES, &clause[0]) || has(BELONGS, &clause[0]) || Place::named(&clause[0]).is_some()
}

fn verb_of(clause: &[String]) -> &str {
    if goes_on(clause) && !is_verb_alone(clause) { "" } else { &clause[0] }
}

fn is_verb_alone(clause: &[String]) -> bool {
    clause.len() == 1 && (has(PRESSES, &clause[0]) || has(OPENS, &clause[0]))
}

fn is_named(clause: &Clause) -> bool {
    clause.iter().any(|word| word == IT)
}

/// Where the user corrects what they said, "o café, não, o leite", only the last of it counts.
fn as_corrected(words: Vec<String>) -> Vec<String> {
    const CORRECTS: &[&[&str]] = &[
        &["nao", STOP], &["quer", "dizer"], &["ou", "melhor"], &["na", "verdade"], &["alias"], &["digo"], &["melhor"], &["perdao"], &["desculpa"], &["ops"], &["opa"], &["no", STOP], &["i", "mean"], &["sorry"],
    ];
    let starts = |i: usize| i == 0 || words[i - 1] == STOP;
    let is_at = |i: usize| CORRECTS.iter().find(|mark| starts(i) && words[i..].iter().map(String::as_str).take(mark.len()).eq(mark.iter().copied()));
    let Some((at, mark)) = (0..words.len()).rev().find_map(|i| is_at(i).map(|mark| (i, mark))) else { return words };
    let (before, after) = (&words[..at], &words[at + mark.len()..]);
    let after: Vec<String> = after.iter().skip_while(|word| *word == STOP).cloned().collect();
    let (was, is) = (clauses(before), clauses(&after));
    let Some(now) = is.first() else {
        // They stopped in the middle of it.
        return vec!["nao".into()];
    };
    // "Todos menos o café, digo, o leite": what is taken back is not worked out.
    if before.iter().any(|word| has(TAKES_BACK, word) || has(ALL, word) || has(BOTH, word)) {
        return vec!["nao".into()];
    }
    if was.is_empty() || !goes_on(now) || is_verb_alone(now) {
        return if was.is_empty() || is.iter().any(is_named) { after } else { vec!["nao".into()] };
    }
    // What was said of the one before goes with what is said now.
    let about = if was.iter().any(is_named) { IT.to_string() } else { was.iter().rev().map(|clause| verb_of(clause)).find(|verb| !verb.is_empty()).unwrap_or_default().to_string() };
    std::iter::once(about).filter(|word| !word.is_empty()).chain(after).collect()
}

/// What `asked` says of the ones with this `name`, which is as [`plain`] gives it: each of these is meant. `answers`: the
/// Dive had asked which one of them. `links`: they are links.
fn said_of(asked: &str, name: &str, answers: bool, links: bool) -> Vec<Said> {
    let words = as_corrected(words_of(asked, name));
    if words.iter().any(|word| has(TAKES_BACK, word)) {
        return vec![Said::Unclear];
    }
    let clauses = clauses(&words);
    let about_the_name = |verb: &str| {
        let first = name.split_whitespace().next().unwrap_or_default();
        let shared = verb.chars().zip(first.chars()).take_while(|(a, b)| a == b).count();
        shared >= 3 && shared + 2 >= verb.chars().count().min(first.chars().count())
    };
    // The parts that are about them. Where nobody said the name, "adiciona o café" is about buttons "Adicionar", "clica no de
    // baixo" about any, and "o de baixo" about what was asked.
    let fits = |clause: &Clause, own: bool| {
        let verb = verb_of(clause);
        if own { about_the_name(&clause[0]) } else { has(PRESSES, verb) || links && has(OPENS, verb) || answers && verb.is_empty() }
    };
    let of = |chosen: &dyn Fn(&Clause) -> bool| (0..clauses.len()).filter(|&i| chosen(&clauses[i])).collect::<Vec<_>>();
    let mut about = of(&is_named);
    let named = !about.is_empty();
    if !named {
        about = of(&|clause| fits(clause, true));
    }
    if about.is_empty() {
        about = of(&|clause| fits(clause, false));
    }
    if about.is_empty() {
        return vec![Said::Nothing];
    }
    let mut said: Vec<Said> = Vec::new();
    for (nth, &i) in about.iter().enumerate() {
        let mut own = vec![if named { told_by(&clauses[i], true) } else { told_by(&about_it(&clauses[i], about_the_name(&clauses[i][0])), false) }];
        if !named && about_the_name(&clauses[i][0]) && clauses[i][1..].iter().all(|word| has(PRONOUNS, word)) {
            own[0] = i.checked_sub(1).map_or(Said::Nothing, |before| thing_before(&clauses[before]));
        }
        let until = about.get(nth + 1).copied().unwrap_or(clauses.len());
        for more in clauses[i + 1..until].iter().take_while(|clause| goes_on(clause)) {
            let (is_thing, is_nothing) = (matches!(own[0], Said::Thing(_)), own[0] == Said::Nothing);
            match told_by(&about_it(more, false), false) {
                Said::Nothing => {}
                thing @ Said::Thing(_) if is_thing => own.push(thing),
                // "E avisa".
                _ if more.len() == 1 => {}
                said if is_nothing => own[0] = said,
                _ => return vec![Said::Unclear],
            }
        }
        said.extend(own);
    }
    let things = said.iter().all(|said| matches!(said, Said::Thing(_)));
    if !named && things {
        return said;
    }
    // Every time that it is said has to say the same.
    if about.len() > 1 && said.iter().any(|one| *one != said[0]) { vec![Said::Unclear] } else if about.len() > 1 { vec![said.remove(0)] } else { said }
}

/// What a verb without its thing is about, "procura o email do banco e arquiva": the thing of the part before it.
fn thing_before(clause: &Clause) -> Said {
    const PLACES: &[&str] = &["site", "pagina", "app", "aplicativo", "programa", "navegador", "janela", "aba", "tela", "page", "window", "tab"];
    match told_by(&about_it(clause, false), false) {
        // The user does not say here that it is written there.
        Said::Thing(thing) if !clause.iter().any(|word| has(PLACES, word)) => Said::Thing(Thing { of: true, before: true, ..thing }),
        _ => Said::Nothing,
    }
}

/// The words of a part that does not say the name, with [`IT`] where it would be: after the verb.
fn about_it(clause: &[String], verb: bool) -> Clause {
    let has_verb = verb || !verb_of(clause).is_empty();
    let (verb, rest) = clause.split_at(usize::from(has_verb));
    // "Adiciona café".
    let bare = rest.first().is_some_and(|word| !has(LINKS, word));
    let article = bare.then(|| "o".to_string());
    verb.iter().cloned().chain([IT.to_string()]).chain(article).chain(rest.iter().cloned()).collect()
}

/// What one part of a request says of [`IT`], which is in there. `named`: it is there for the name.
fn told_by(words: &[String], named: bool) -> Said {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let upto = words.iter().position(|word| *word == IT).and_then(|it| words[it..].iter().position(|word| has(ENDS_IT, word)).map(|end| it + end)).unwrap_or(words.len());
    let words = &words[..upto];
    let [at] = (0..words.len()).filter(|&i| words[i] == IT).collect::<Vec<_>>()[..] else { return Said::Unclear };
    let strip = |mut words: &[&str]| -> usize {
        let long = words.len();
        while let [first, rest @ ..] = words
            && has(KINDS, first)
        {
            words = rest;
        }
        long - words.len()
    };
    let kinds = words[..at].iter().rev().take_while(|word| has(KINDS, word)).count();
    let before = &words[..at - kinds];
    let after = &words[at + 1..];
    let after = &after[strip(after)..];
    let links = after.iter().take_while(|word| has(LINKS, word)).count();
    let link = after[..links].last().copied().unwrap_or_default();
    let core = &after[links..];
    let core = &core[strip(core)..];
    // "Todos os Próximo", "adiciona todos". Those of "compartilha com todos" are people.
    let quantity = match (named, before, core) {
        (true, [.., all, article], _) if has(ARTICLES, article) && (has(ALL, all) || has(BOTH, all)) => Some((*all, after)),
        (true, [.., all], _) if has(ALL, all) || has(BOTH, all) => Some((*all, after)),
        (false, _, [all, rest @ ..]) if (has(ALL, all) || has(BOTH, all)) && after[..links].iter().all(|word| *word == "em" || has(ARTICLES, word)) => Some((*all, rest)),
        _ => None,
    };
    if let Some((quantity, rest)) = quantity {
        let more = telling(rest);
        return if has(ALL, quantity) { Said::All(more) } else if more.is_empty() { Said::Both } else { Said::Unclear };
    }
    let of_the_whole = |rest: &[&str]| telling(rest).iter().all(|word| has(WHOLE, word));
    // "O primeiro Próximo", and not "primeiro clica em Próximo".
    if let [.., article, last] = before
        && (has(ARTICLES, article) || has(KINDS, article))
        && let Some(ahead) = Place::named(last).map(Said::Place).or_else(|| has(SIGHTS, last).then(|| Said::Sight(last.to_string())))
    {
        // "Contando de baixo", "depois do aviso": it is another one then.
        return if of_the_whole(after) { ahead } else { Said::Unclear };
    }
    let behind = match core {
        [] => Said::Nothing,
        // "A de segunda" is a day of the week.
        [place, rest @ ..] if Place::named(place).is_some_and(|place| !place.counts() || links == 0 || matches!(link, "o" | "a" | "the") || !named && has(ARTICLES, link)) => {
            let rest = &rest[rest.iter().take_while(|word| has(KINDS, word) || has(GENERIC, word)).count()..];
            // "À direita do Cancelar" is not the one most to the right.
            let of_another = matches!(rest, [link, what, ..] if has(BELONGS, link) && !has(WHOLE, what));
            Place::named(place).filter(|_| !of_another && of_the_whole(rest)).map_or(Said::Unclear, Said::Place)
        }
        [sight, rest @ ..] if has(SIGHTS, sight) && of_the_whole(rest) => Said::Sight(sight.to_string()),
        // "Para continuar" is why, and not which one.
        _ if named && matches!(after[..links], ["para" | "pra" | "to", ..]) => Said::Nothing,
        _ => {
            let mut most = false;
            let mut told: Vec<&str> = Vec::new();
            let mut i = 0;
            while let Some(word) = after.get(i) {
                match *word {
                    "mais" | "most" if after.get(i + 1).is_some_and(|word| !has(LINKS, word)) => (most, i) = (true, i + 1),
                    "cheapest" | "newest" | "oldest" | "latest" => most = true,
                    word => told.push(word),
                }
                i += 1;
            }
            let words = telling(&told);
            let of = after[..links].iter().any(|word| has(BELONGS, word));
            // "Adicionar café", when that is the button.
            let is_verb = before.is_empty();
            match words.is_empty() && !most {
                true => Said::Nothing,
                false if links > 0 || most || is_verb => Said::Thing(Thing { words, of, most, before: false }),
                false => Said::Unclear,
            }
        }
    };
    let around = match before {
        ["no" | "na" | "em" | "in" | "on", rest @ ..] => telling(rest),
        _ => Vec::new(),
    };
    match behind {
        behind if around.is_empty() => behind,
        Said::Nothing => Said::Thing(Thing { words: around, ..Thing::default() }),
        _ => Said::Unclear,
    }
}

/// What is found of some words around things of one name.
struct Found {
    /// Those that have all of the words that any of them has.
    with: Vec<usize>,
    /// Some word is there.
    any: bool,
    /// The words that are nowhere, but for the ones that only say of what kind a thing is.
    absent: Vec<String>,
    /// The page marks what is a title.
    titled: bool,
    /// All of the words are around every one.
    everywhere: bool,
}

/// `None` when one of the parts was not read: it may have them too. A loaf of bread that "goes with coffee" is no coffee:
/// where there are titles, the first of the words that is there has to be in the title.
fn find(words: &[String], parts: &[Option<Part>]) -> Option<Found> {
    let read: Vec<&Part> = parts.iter().map(Option::as_ref).collect::<Option<_>>()?;
    let text = |words: &[String]| plain(&words.join(" "));
    let (there, absent): (Vec<&String>, Vec<&String>) = words.iter().partition(|word| read.iter().any(|part| contains(&text(&part.words), word)));
    let titled = read.iter().any(|part| !part.heads.is_empty());
    let thing = there.iter().find(|word| !has(GENERIC, word)).or(there.first());
    let is_it = |part: &Part| there.iter().all(|word| contains(&text(&part.words), word)) && (!titled || thing.is_none_or(|word| contains(&text(&part.heads), word)));
    Some(Found {
        with: (0..read.len()).filter(|&i| is_it(read[i])).collect(),
        any: !there.is_empty(),
        absent: absent.into_iter().filter(|word| !has(GENERIC, word)).cloned().collect(),
        titled,
        everywhere: read.iter().all(|part| words.iter().all(|word| contains(&text(&part.words), word))),
    })
}

/// Which one `thing` is, by what is around each. What cannot be `undone` is certain only by a title.
fn with_words(thing: &Thing, parts: &[Option<Part>], undone: bool) -> Told {
    let Some(Found { with, any, absent, titled, .. }) = find(&thing.words, parts) else { return Told::Unsaid };
    match with[..] {
        [] => Told::Unsaid,
        // "O chá" is by its name, and it is not there. "O mais barato" and "o do banco" are described.
        _ if !absent.is_empty() && !thing.of => Told::Unsaid,
        _ if !absent.is_empty() || thing.most => Told::Described(with),
        [_] if any && (undone || titled && !thing.before) => Told::These(with),
        [_] if any && thing.of => Told::Described(with),
        _ => Told::Unsaid,
    }
}

/// Whether `text`, as [`plain`] gives it, has this word, or the same for one more or one less of it.
fn contains(text: &str, word: &str) -> bool {
    text.split_whitespace().any(|there| akin(there, word))
}

/// Whether two words are one. "Contato" and "contrato" are not, however alike.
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

    fn thing(words: &[&str], of: bool, most: bool) -> Said {
        Said::Thing(Thing { words: words.iter().map(|word| word.to_string()).collect(), of, most, before: false })
    }

    fn parts(parts: &[&str]) -> Vec<Option<Part>> {
        parts.iter().map(|part| Some(Part { words: vec![part.to_string()], heads: vec![] })).collect()
    }

    fn button(name: &str) -> Element {
        crate::scene::tests::element(name, 0.0, 0.0, false)
    }

    /// `n` things, one under the other, all of them in view.
    fn rows(n: usize) -> Vec<(Rect, bool)> {
        (0..n).map(|row| (Rect { x: 100.0, y: 40.0 * row as f64, w: 100.0, h: 30.0 }, true)).collect()
    }

    fn told_as(asked: &str, name: &str, parts: &[Option<Part>], answers: bool) -> Told {
        told(&said_of(asked, &plain(name), answers, false), &spoken(asked, &plain(name)), &rows(parts.len()), parts, can_be_undone(&button(name)))
    }

    /// Of buttons with these words around them.
    fn meant(asked: &str, name: &str, words: &[&str]) -> Told {
        told_as(asked, name, &parts(words), false)
    }

    fn these(meant: &[usize]) -> Told {
        Told::These(meant.to_vec())
    }

    const SHOP: &[&str] = &["Café torrado 500 g R$ 20", "Leite integral R$ 6", "Pão de forma R$ 9"];

    #[test]
    fn a_request_that_tells_which_one_by_its_place() {
        for (asked, place) in [
            ("clica no Próximo de baixo", Place::Bottom),
            ("Clique no botão Próximo que está mais em cima, por favor.", Place::Top),
            ("clica no Próximo, o de baixo", Place::Bottom),
            ("clica no Próximo, aquele de baixo", Place::Bottom),
            ("clica no Próximo à direita da tela", Place::Right),
            ("clica duas vezes no Próximo de baixo", Place::Bottom),
            ("dá dois cliques no Próximo de baixo", Place::Bottom),
            ("clica no primeiro botão Próximo", Place::Nth(1)),
            ("clica no primeiro Próximo da lista", Place::Nth(1)),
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
    }

    #[test]
    fn a_request_that_tells_which_one_by_a_thing() {
        for asked in ["clica no Próximo da janela de impressão", "clica no da janela de impressão"] {
            assert_eq!(said(asked, "Próximo"), [thing(&["impressao"], true, false)], "{asked}");
        }
        assert_eq!(said("na janela de impressão, clica em Próximo", "Próximo"), [thing(&["impressao"], false, false)]);
        assert_eq!(said("no campo Próximo da entrega escreve pagamento", "Próximo"), [thing(&["entrega"], true, false)]);
        assert_eq!(said("adiciona o café mais barato", "Adicionar"), [thing(&["cafe"], false, true)]);
        assert_eq!(said("adiciona o mais barato", "Adicionar"), [thing(&[], false, true)]);
        assert_eq!(said("arquiva o do banco", "Arquivar"), [thing(&["banco"], true, false)]);
        assert_eq!(said("clica no Próximo", "Próximo"), [Said::Nothing]);
    }

    #[test]
    fn all_of_them_only_when_that_is_said_of_them() {
        assert_eq!(said("clica nos dois Próximo", "Próximo"), [Said::Both]);
        assert_eq!(said("exclui os dois", "Excluir"), [Said::Both]);
        for asked in ["clica em todos os Próximo", "clica em todos"] {
            assert_eq!(said(asked, "Próximo"), [Said::All(vec![])], "{asked}");
        }
        // those are people
        for asked in ["compartilha a foto da praia com todos", "compartilha o relatório com os dois"] {
            assert!(said(asked, "Compartilhar").iter().all(|said| matches!(said, Said::Thing(_))), "{asked}");
        }
        assert_eq!(said("clica em Próximo depois de tudo", "Próximo"), [Said::Unclear]);
    }

    #[test]
    fn a_request_that_says_nothing_of_it() {
        for asked in [
            "",
            "clica em Próximo",
            "clica no botão Próximo da janela",
            "clica no Próximo para continuar",
            "clica no Próximo de novo",
            "clica em Próximo, rápido",
            "primeiro clica em Próximo",
            "primeiro, clica em Próximo",
            "abre a primeira aba e clica em Próximo",
            "vai no final da página e clica em Próximo",
            "imprime a conta e clica em Próximo",
            "clica em Próximo por favor",
            "escreve de baixo no campo Próximo",
            "faz a compra do café",
        ] {
            assert_eq!(said(asked, "Próximo"), [Said::Nothing], "{asked}");
        }
        // the first word is no verb of theirs
        for (asked, name) in [("abre o primeiro", "Aceitar"), ("coloca o leite no carrinho", "Adicionar")] {
            assert_eq!(said(asked, name), [Said::Nothing], "{asked}");
        }
    }

    #[test]
    fn a_request_that_is_not_understood_is_no_reason() {
        for asked in [
            "não clica no Próximo de baixo",
            "clica no Próximo que não é o de baixo",
            "clica em Próximo, não o de baixo",
            "clica no Próximo de cima ou de baixo",
            "clica no Próximo de cima e depois no Próximo de baixo",
            "clica no Próximo de baixo e depois em Próximo",
            "clica no Próximo à direita do Cancelar",
            "clica no primeiro Próximo da impressão",
            "clica no primeiro Próximo depois do aviso",
            "clica no Próximo antes do aviso",
            "clica no segundo Próximo contando de baixo",
            "clica no outro Próximo",
            "clica em todos os Próximo, menos o primeiro",
            "clica no Próximo de baixo, não",
        ] {
            assert_eq!(said(asked, "Próximo"), [Said::Unclear], "{asked}");
        }
        for asked in ["exclui todos, menos o primeiro", "exclui todos menos o primeiro", "exclui o café, menos o moído"] {
            assert_eq!(said(asked, "Excluir"), [Said::Unclear], "{asked}");
        }
    }

    /// Who speaks corrects themselves, and the last thing counts.
    #[test]
    fn a_correction_takes_the_place_of_what_it_corrects() {
        for asked in ["clica no Próximo de baixo, não, o de cima", "clica no Próximo de baixo, quer dizer, o de cima", "clica no Próximo de baixo, aliás, clica no Próximo de cima", "clica no de baixo, ou melhor, o de cima"] {
            assert_eq!(said(asked, "Próximo"), [Said::Place(Place::Top)], "{asked}");
        }
        for (asked, name) in [("exclui todos menos o café, digo, o leite", "Excluir"), ("exclui todos, digo, o leite", "Excluir"), ("não clica no Próximo de baixo, digo, de cima", "Próximo")] {
            assert_eq!(said(asked, name), [Said::Unclear], "{asked}");
        }
        assert_eq!(said_of("o de baixo, não, o de cima", " proximo ", true, false), [Said::Place(Place::Top)]);
        assert_eq!(said_of("não, o de cima", " proximo ", true, false), [Said::Place(Place::Top)]);
        for asked in ["adiciona o café, não, o leite", "adiciona o café, ou melhor, o leite", "clica no Adicionar do café, não, do leite", "adiciona o café, ops, leite"] {
            assert_eq!(meant(asked, "Adicionar", SHOP), these(&[1]), "{asked}");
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
                ("adiciona o café e avisa", &[0]),
            ] {
                assert_eq!(meant(asked, name, SHOP), these(which), "{name}: {asked}");
            }
        }
        assert_eq!(meant("clica no Adicionar do leite", "Adicionar", SHOP), these(&[1]));
        assert_eq!(meant("adicionar o café e o leite", "Adicionar", SHOP), these(&[0, 1]));
        for asked in ["coloca o leite no carrinho", "adiciona um produto", "adiciona o café descafeinado", "adiciona todos menos o pão", "adiciona o chá", "não adiciona o café", "abre o primeiro", "o primeiro", "abre o leite e paga o pão", "adiciona o chá mais barato"] {
            assert_eq!(meant(asked, "Adicionar", SHOP), Told::Unsaid, "{asked}");
        }
        let coffees = &["Café torrado", "Café moído", "Leite"];
        assert_eq!(meant("adiciona o café", "Adicionar", coffees), Told::Unsaid, "two of them");
        assert_eq!(meant("adiciona o café moído", "Adicionar", coffees), these(&[1]));
        assert_eq!(meant("adiciona o leite", "Adicionar", &["Café com leite", "Leites integrais"]), Told::Unsaid, "both say it");
        assert_eq!(told_as("adiciona o café", "Adicionar", &[parts(&["Café torrado"]).remove(0), None], false), Told::Unsaid, "the other did not tell what it is");
    }

    /// What the Dive asks can be answered in a few words, whatever the name.
    #[test]
    fn a_short_answer_is_enough() {
        for (asked, which) in [("o do leite", 1), ("o leite", 1), ("leite", 1), ("o do leite integral", 1), ("o do pão de forma", 2), ("de baixo", 2), ("o de baixo", 2), ("sim, o de baixo", 2), ("isso, o de baixo", 2), ("pode ser o de baixo", 2), ("esse de cima", 0), ("o segundo", 1), ("segundo", 1), ("o último", 2)] {
            for name in ["Adicionar", "Abrir", "Próximo"] {
                assert_eq!(told_as(asked, name, &parts(SHOP), true), these(&[which]), "{name}: {asked}");
                assert_eq!(told_as(asked, name, &parts(SHOP), false), Told::Unsaid, "{name}: {asked}: nobody had asked about that");
            }
        }
        // for one that nobody can point at there is still the question
        assert_eq!(told_as("esse", "Adicionar", &parts(SHOP), true), Told::Unsaid);
        assert_eq!(told_as("abre o primeiro", "Aceitar", &parts(SHOP), true), Told::Unsaid);
        assert_eq!(said_of("abre o primeiro resultado", " detalhes ", false, true), [Said::Place(Place::Nth(1))], "they are links");
    }

    /// The model chooses only among those that the words of the user leave.
    #[test]
    fn what_is_described_is_for_the_model_to_choose() {
        let coffees = &["Café torrado R$ 20", "Café moído R$ 12", "Leite R$ 6"];
        assert_eq!(meant("adiciona o café mais barato", "Adicionar", coffees), Told::Described(vec![0, 1]));
        assert_eq!(meant("adiciona o mais barato", "Adicionar", coffees), Told::Described(vec![0, 1, 2]));
        assert_eq!(meant("clica no Abrir do vídeo mais visto", "Abrir", &["Gatos", "Cães"]), Told::Described(vec![0, 1]));
        assert_eq!(meant("arquiva o do banco", "Arquivar", &["Itaú: fatura", "Ana: oi"]), Told::Described(vec![0, 1]));
        assert_eq!(meant("arquiva o do banco", "Arquivar", &["Banco: fatura", "Ana: oi"]), these(&[0]), "it is written there");
        assert_eq!(meant("compartilha a foto da praia com todos", "Compartilhar", &["Praia", "Serra"]), Told::Unsaid, "it is not the title");
    }

    /// A verb without its thing is about the one before.
    #[test]
    fn a_verb_alone_goes_with_what_was_said_before_it() {
        let mails = &["Itaú: fatura", "Ana: oi"];
        for asked in ["procura o email do banco e arquiva", "procura o email do banco e arquiva ele", "acha o email do banco, arquiva"] {
            assert_eq!(meant(asked, "Arquivar", mails), Told::Described(vec![0, 1]), "{asked}");
        }
        assert_eq!(meant("procura o email da Ana e arquiva", "Arquivar", mails), these(&[1]), "it is written there");
        assert_eq!(meant("acha o leite e adiciona", "Adicionar", SHOP), these(&[1]));
        for asked in ["abre o site do mercado e adiciona", "adiciona", "procura o primeiro email e adiciona", "procura o email e adiciona"] {
            assert_eq!(meant(asked, "Adicionar", SHOP), Told::Unsaid, "{asked}");
        }
        assert_eq!(meant("preenche os dados e clica em Próximo", "Próximo", &["Dados", "Entrega"]), Told::Unsaid);
        // where it cannot be taken back it is always a question, also with the word in the title
        let titled = [Some(Part { words: vec!["Ana".into()], heads: vec!["Ana".into()] }), Some(Part { words: vec!["Rui".into()], heads: vec!["Rui".into()] })];
        assert_eq!(told_as("procura o email da Ana e exclui", "Excluir", &titled, false), Told::Described(vec![0]));
        assert_eq!(told_as("exclui o email da Ana", "Excluir", &titled, false), these(&[0]));
        assert_eq!(told_as("exclui o da Ana", "Excluir", &titled, false), these(&[0]));
    }

    /// The rule of the managers, for every way that a click may go.
    #[test]
    fn what_becomes_of_a_click() {
        for undone in [true, false] {
            for looked in [true, false] {
                let next = |told: Told, at: &[usize]| next(&told, at, looked, undone);
                // 1. nothing was said, or it cannot be made out
                assert_eq!(next(Told::Unsaid, &[0]), Next::AskWhich);
                // the screen shows which one
                assert_eq!((next(these(&[0, 1]), &[1]), next(these(&[0]), &[0])), (Next::Press, Next::Press));
                // 2. and 3. it was described
                for told in [Told::Described(vec![0, 1]), Told::Kind(vec![0, 1])] {
                    assert_eq!(next(told.clone(), &[1]), if undone { Next::Press } else { Next::AskYes });
                    assert_eq!(next(told, &[2]), Next::AskWhich);
                }
                // 4. the choice is against what the user said
                assert_eq!((next(these(&[0]), &[1]), next(Told::Described(vec![0, 1]), &[2])), (Next::AskWhich, Next::AskWhich));
                assert_eq!((next(these(&[0]), &[0, 1]), next(these(&[0]), &[])), (Next::AskWhich, Next::AskWhich), "nobody tells which of them is there");
                assert_eq!(next(Told::BySight, &[1]), match (looked, undone) { (false, _) => Next::Look, (true, true) => Next::Press, (true, false) => Next::AskYes });
            }
        }
        assert_eq!(next(&Told::BySight, &[], true, true), Next::AskWhich);
    }

    #[test]
    fn what_can_be_undone() {
        for name in ["Abrir", "Ver mapa", "Marcar", "Marcar como lida", "Adicionar", "Adicionar ao carrinho", "Arquivar", "Mover", "Mover para a lixeira", "Próximo", "Detalhes"] {
            assert!(can_be_undone(&button(name)), "{name}");
        }
        for name in ["Excluir", "Enviar", "Pagar", "Comprar", "Publicar", "Confirmar", "Compartilhar", "Processar", "OK", "Adicionar e pagar"] {
            assert!(!can_be_undone(&button(name)), "{name}");
        }
    }

    /// "Todas as fotos" are the photos, and "todos os cafés" is no bread that goes with it.
    #[test]
    fn all_of_a_kind_are_only_those_of_that_kind() {
        assert_eq!(meant("exclui todas as fotos", "Excluir", &["Foto da praia", "Vídeo da praia", "Foto da serra"]), Told::Kind(vec![0, 2]), "one of them is no photo");
        assert_eq!(meant("exclui todas as fotos", "Excluir", &["Praia", "Serra", "Contrato"]), Told::Kind(vec![0, 1, 2]), "nothing tells one kind from another");
        assert_eq!(meant("exclui todas as fotos e o contrato", "Excluir", &["Praia", "Contrato"]), Told::Unsaid, "all of a kind and one more: it asks");
        assert_eq!(meant("exclui todas as fotos", "Excluir", &["Foto da praia", "Foto da serra"]), these(&[0, 1]), "it is on every one");
        assert_eq!(meant("exclui todos", "Excluir", &["Praia", "Contrato"]), these(&[0, 1]), "no kind was said");
        assert_eq!(meant("abre todas as fotos", "Abrir", &["Praia", "Contrato"]), these(&[0, 1]), "it can be taken back");
        assert_eq!(meant("exclui as duas fotos", "Excluir", &["Praia", "Contrato"]), Told::Unsaid);
        assert_eq!(meant("exclui a foto", "Excluir", &["Foto da praia", "Vídeo da praia"]), Told::Unsaid);
        assert_eq!(meant("abre a foto", "Abrir", &["Foto da praia", "Vídeo da praia"]), these(&[0]));
        let card = |title: &str, more: &str| Some(Part { words: vec![title.into(), more.into()], heads: vec![title.into()] });
        let shop = [card("Café torrado", "R$ 20"), card("Café moído", "R$ 12"), card("Pão francês", "R$ 1, combina com café")];
        assert_eq!(told_as("adiciona o café mais barato", "Adicionar", &shop, false), Told::Described(vec![0, 1]));
        assert_eq!(told_as("adiciona todos os cafés", "Adicionar", &shop, false), these(&[0, 1]));
        assert_eq!(told_as("adiciona o mais barato", "Adicionar", &shop, false), Told::Described(vec![0, 1, 2]));
        assert_eq!(told_as("adiciona o chá mais barato", "Adicionar", &shop, false), Told::Unsaid);
    }

    #[test]
    fn a_yes_for_many_tells_how_many_and_the_first_of_them() {
        let said = |count, names: &[&str]| for_all(count, names.iter().map(|name| name.to_string()));
        assert_eq!(said(3, &["Praia", "Serra", "Contrato"]), "Vale para 3: Praia; Serra; Contrato");
        assert_eq!(said(12, &["Praia", "Serra", "Contrato", "Recibo"]), "Vale para 12: Praia; Serra; Contrato");
        assert_eq!(said(2, &[]), "Vale para 2");
        let long = said(120, &[&"praia ".repeat(9), &"serra ".repeat(9), &"mar ".repeat(9)]);
        assert!(long.starts_with("Vale para 120: praia") && long.contains("; serra") && long.chars().count() < lume_dive_core::question::TITLE_MAX, "{long}");
    }

    /// "Sinal verde" on the card of Rui, and the green button is the one of Ana.
    #[test]
    fn a_colour_that_is_written_is_not_the_colour_of_a_button() {
        let card = |title: &str, more: &str, titled: bool| Some(Part { words: vec![title.into(), more.into()], heads: if titled { vec![title.into()] } else { vec![] } });
        for titled in [false, true] {
            for cards in [[card("Ana", "pago", titled), card("Rui", "sinal verde", titled)], [card("Ana", "pago", titled), card("Sinal verde", "Rui", titled)]] {
                assert_eq!(told_as("clica no Processar verde", "Processar", &cards, false), Told::BySight, "{titled}");
            }
            assert_eq!(told_as("clica no Adicionar verde", "Adicionar", &[card("Chá preto", "", titled), card("Chá verde", "", titled)], false), these(&[1]), "{titled}");
        }
    }

    /// The bread that goes with coffee, where there is no coffee.
    #[test]
    fn a_word_beside_the_title_is_not_the_thing_itself() {
        let card = |title: &str, more: &str| Some(Part { words: vec![title.into(), more.into()], heads: vec![title.into()] });
        let plain_card = |title: &str, more: &str| card(title, more).map(|part| Part { heads: vec![], ..part });
        let (bread, milk) = (("Pão francês", "combina com café"), ("Leite", "integral"));
        let adds = |parts: [Option<Part>; 2]| told_as("adiciona o café", "Adicionar", &parts, false);
        // no titles: this is the limit that is told in the report
        assert_eq!(adds([plain_card(bread.0, bread.1), plain_card(milk.0, milk.1)]), these(&[0]));
        // the page has titles, and none of them says it
        assert_eq!(adds([card(bread.0, bread.1), card(milk.0, milk.1)]), Told::Unsaid);
        assert_eq!(adds([plain_card(bread.0, bread.1), card(milk.0, milk.1)]), Told::Unsaid);
        // one of them does, and the rest of the words may be beside it
        assert_eq!(adds([card(bread.0, bread.1), card("Café torrado", "500 g")]), these(&[1]));
        assert_eq!(told_as("adiciona o café de 500 g", "Adicionar", &[card(bread.0, bread.1), card("Café torrado", "500 g")], false), these(&[1]));
        // what cannot be taken back needs the title, wherever there is none
        for (name, verb) in [("Excluir", "exclui"), ("Enviar", "envia"), ("Pagar", "paga"), ("Confirmar", "confirma"), ("Comprar", "compra")] {
            let does = |rest: &str, parts: &[Option<Part>]| told_as(&format!("{verb} {rest}"), name, parts, false);
            let untitled = [plain_card(bread.0, bread.1), plain_card(milk.0, milk.1)];
            assert_eq!(does("o leite", &untitled), Told::Unsaid, "{name}");
            assert_eq!(does("o do leite", &untitled), Told::Described(vec![1]), "{name}: the user says yes to that one");
            assert_eq!(does("o leite", &[card(bread.0, bread.1), card(milk.0, milk.1)]), these(&[1]), "{name}");
            assert_eq!(does("o de baixo", &[None, None]), these(&[1]), "{name}: the user said where");
        }
    }

    #[test]
    fn the_user_is_told_the_title_or_how_the_text_begins() {
        let part = |words: &[&str], heads: &[&str]| Part { words: words.iter().map(|word| word.to_string()).collect(), heads: heads.iter().map(|head| head.to_string()).collect() };
        assert_eq!(part(&["Novo!", "Pão francês"], &["Pão francês"]).called().as_deref(), Some("Pão francês"));
        assert_eq!(part(&["Pão francês", "Pão francês", "R$ 9"], &[]).called().as_deref(), Some("Pão francês R$ 9"));
        assert_eq!(part(&[&"pão ".repeat(40)], &[]).called().map(|said| said.chars().count() <= 61 && said.ends_with('…')), Some(true));
        assert_eq!(part(&["  "], &[]).called(), None);
    }

    #[test]
    fn a_day_of_the_week_is_no_order() {
        for asked in ["clica na Reunião de segunda", "clica na Reunião da segunda"] {
            assert_eq!(said(asked, "Reunião"), [thing(&["segunda"], true, false)], "{asked}");
        }
        let told = |asked: &str, words: &[&str]| told(&said(asked, "Reunião"), &[], &rows(words.len()), &parts(words), true);
        assert_eq!(told("clica na Reunião de segunda", &["Segunda-feira 9h", "Quarta-feira 9h"]), these(&[0]));
        assert_eq!(told("clica na Reunião de segunda", &["9h", "10h"]), Told::Described(vec![0, 1]), "not the second one");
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
    }

    /// The user sees one of them, and that one is meant, unless what they speak of is by another.
    #[test]
    fn one_alone_in_view_is_the_one_that_is_meant() {
        let at = |y: f64, shown: bool| (Rect { x: 0.0, y, w: 100.0, h: 30.0 }, shown);
        let one = [at(0.0, true), at(900.0, false)];
        let told = |asked: &str, name: &str, parts: &[Option<Part>]| told(&said(asked, name), &spoken(asked, &plain(name)), &one, parts, true);
        assert_eq!(told("clica em Próximo", "Próximo", &[None, None]), these(&[0]));
        assert_eq!(told("procura um voo para Recife", "Próximo", &parts(&["", ""])), these(&[0]));
        assert_eq!(told("coloca o leite no carrinho", "Adicionar", &parts(&["Café", "Leite"])), Told::Unsaid);
        assert_eq!(told("adiciona o leite", "Adicionar", &parts(&["Café", "Pão"])), Told::Unsaid);
        assert_eq!(told("não clica em Próximo", "Próximo", &[None, None]), Told::Unsaid);
        assert_eq!(told("clica no Próximo, aquele de baixo", "Próximo", &[None, None]), these(&[1]));
    }

    #[test]
    fn words_are_one_when_only_how_many_differs() {
        assert!(akin("leite", "leites") && akin("flores", "flor") && akin("impressao", "imprimir"));
        assert!(!akin("entrega", "entrada") && !akin("contrato", "contato") && !akin("nota", "notebook") && !akin("sair", "salvar"));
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
        let mut all = vec![button("Próximo"), button("Próximo")];
        for (i, one) in all.iter_mut().enumerate() {
            one.obj = ObjRef::for_test(":1.7", &format!("/{i}"));
        }
        let (page, dialog, at) = (all[0].clone(), all[1].clone(), all[0].rect.center());
        let alike = Alike { all, told: these(&[0]), undone: true, parts: vec![], rows: vec![(ObjRef::for_test(":1.7", "/row"), page.obj.clone())] };
        assert_eq!((alike.next(at, Some(&page), false), alike.next(at, Some(&dialog), true)), (Next::Press, Next::AskWhich));
        assert_eq!(alike.next(at, None, true), Next::AskWhich, "nobody tells which of them it is");
        assert_eq!(alike.next(at, Some(&Element { obj: ObjRef::for_test(":1.7", "/row"), ..page.clone() }), false), Next::Press, "the row is the link in it");
        assert_eq!(alike.next(at, Some(&Element { obj: ObjRef::for_test(":1.7", "/x"), name: "Fechar".into(), ..page }), true), Next::AskWhich);
    }
}
