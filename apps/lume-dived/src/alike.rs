//! Two things on a window with the same name. Only the words of the user tell which one is meant: what the model says of
//! it is a guess of its own, and so is what the eyes find.

use crate::risk::plain;
use crate::scene::{Element, Rect, Scene, SceneClient};

/// How it begins is what the user reads by, see `IN_PLAIN_WORDS`.
pub(crate) const TWO_TARGETS: &str = "more than one thing on this window has that name, and the request does not say which, so nothing \
     was done there. Do not choose one yourself. Ask the user: \"Há mais de um alvo com esse nome. Qual deles?\"";

/// More of one name than this are not looked into: only where they stand tells them apart.
const MOST: usize = 12;

/// Which one the user means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Told {
    One(usize),
    /// By a colour or a size, which only a picture shows.
    BySight,
    Unsaid,
}

/// All that has one name, at least two.
#[derive(Debug)]
pub(crate) struct Alike {
    pub all: Vec<Element>,
    pub told: Told,
}

impl Alike {
    /// Whether what is at a point is the one that the user means. `seen`: a picture was looked at with their words.
    pub fn allows(&self, (x, y): (f64, f64), under: Option<&Element>, seen: bool) -> bool {
        let at = self.all.iter().position(|e| match under {
            Some(under) => e.obj == under.obj || plain(&e.name) == plain(&under.name) && e.rect.contains(x, y),
            None => e.rect.contains(x, y),
        });
        match self.told {
            Told::One(meant) => at == Some(meant),
            Told::BySight => seen && at.is_some(),
            Told::Unsaid => false,
        }
    }
}

/// Whether `said` has all of `name` in it, as words of its own.
pub(crate) fn names(said: &str, name: &str) -> bool {
    let name = plain(name);
    name.trim().len() > 1 && plain(said).contains(&name)
}

/// What else has the name `name`, and which of them `asked` means. `None` when it is alone.
pub(crate) async fn of(client: &SceneClient, asked: &str, scene: &Scene, name: &str) -> Option<Alike> {
    let name = plain(name);
    let mut all: Vec<Element> = scene.elements.iter().filter(|e| !e.menu && !name.trim().is_empty() && plain(&e.name) == name).cloned().collect();
    if all.len() < 2 {
        return None;
    }
    let mut boxes = if all.len() <= MOST { client.boxes_of(scene, &all).await } else { None };
    if let Some(boxes) = &mut boxes {
        // The row of a list and the link in it are one thing.
        let holds: Vec<bool> = all.iter().map(|one| boxes.iter().any(|above| above.contains(&one.obj))).collect();
        let mut kept = holds.iter().map(|holds| !holds);
        all.retain(|_| kept.next().unwrap_or(true));
        let mut kept = holds.iter().map(|holds| !holds);
        boxes.retain(|_| kept.next().unwrap_or(true));
        if all.len() < 2 {
            return None;
        }
    }
    let told = match said_of(asked, &name) {
        Some(Said::Place(place)) => {
            let shown: Vec<(usize, Rect)> = all.iter().enumerate().filter(|(_, e)| !e.offscreen).map(|(i, e)| (i, e.rect)).collect();
            place.of(&shown, shown.len() < all.len()).map_or(Told::Unsaid, Told::One)
        }
        Some(Said::Sight) => Told::BySight,
        Some(Said::Around(words)) => match boxes {
            Some(boxes) => with_words(&words, &client.words_of_their_own(&all, &boxes).await).map_or(Told::Unsaid, Told::One),
            None => Told::Unsaid,
        },
        None => Told::Unsaid,
    };
    Some(Alike { all, told })
}

/// What tells one thing from another of the same name, in the words of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    Place(Place),
    Sight,
    /// What is written in the part of the window that it is in.
    Around(Vec<String>),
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

    /// The one that stands there, if none of the others may be meant as well. `hidden`: there are more out of view,
    /// and nobody knows whether the user counts them.
    fn of(self, shown: &[(usize, Rect)], hidden: bool) -> Option<usize> {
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
        if hidden {
            return None;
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

const ARTICLES: &[&str] = &["o", "a", "no", "na", "ao", "pelo", "pela", "the"];
/// What it is, which says nothing of which one.
const KINDS: &[&str] = &["botao", "link", "campo", "aba", "opcao", "item", "icone", "caixa", "button", "field", "tab", "option", "icon", "box", "one"];
const LINKS: &[&str] = &[
    "o", "a", "os", "as", "de", "da", "do", "das", "dos", "no", "na", "nos", "nas", "em", "ao", "que", "esta", "fica", "aparece", "la", "ali", "mais", "bem", "dentro", "the", "on", "at", "in", "of",
    "from", "that", "is", "inside", "to",
];
/// Of the whole window, or of nothing on it.
const TELLS_NOTHING: &[&str] = &[
    "janela", "tela", "pagina", "site", "app", "aplicativo", "programa", "navegador", "firefox", "chrome", "window", "screen", "page", "browser", "dialogo", "dialog", "parte", "lado", "secao", "quadro", "area", "favor",
    "mim", "agora", "logo", "aqui", "please", "now", "here", "me", "por", "clica", "clique", "clicar", "aperta", "aperte", "apertar", "click", "press", "um", "uma",
];
/// What comes after one of these is not about the target.
const ENDS_IT: &[&str] = &["escreve", "escreva", "digita", "digite", "coloca", "coloque", "poe", "write", "type", "com", "with", "para", "pra"];
/// More than one is meant, or another one than the one that is named.
const NOT_ONE: &[&str] = &["nao", "nem", "not", "don", "menos", "exceto", "except", "ou", "or", "dois", "duas", "ambos", "ambas", "todos", "todas", "cada", "both", "all", "each", "every", "outro", "outra", "other"];
const SIGHTS: &[&str] = &[
    "verde", "azul", "vermelho", "vermelha", "amarelo", "amarela", "laranja", "roxo", "roxa", "rosa", "preto", "preta", "branco", "branca", "cinza", "maior", "menor", "grande", "pequeno", "pequena", "green",
    "blue", "red", "yellow", "orange", "purple", "pink", "black", "white", "gray", "grey", "bigger", "biggest", "smaller", "smallest", "big", "small",
];

/// In place of the name.
const IT: &str = "@";

/// What `asked` says of the one with this `name`, which is as [`plain`] gives it. Every time it is named has to say the
/// same.
fn said_of(asked: &str, name: &str) -> Option<Said> {
    let has = |words: &[&str], word: &str| words.contains(&word);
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
    let mut parts: Vec<Vec<String>> = parts
        .iter()
        .map(|part| part.replace(name, &format!(" {IT} ")))
        .flat_map(|part| {
            let mut ways = vec![Vec::new()];
            for word in part.split_whitespace() {
                match word {
                    "e" | "and" | "depois" | "then" | "after" | "antes" | "before" => ways.push(Vec::new()),
                    _ => ways.last_mut().unwrap().push(word.to_string()),
                }
            }
            ways
        })
        .filter(|words| !words.is_empty())
        .collect();
    if !parts.iter().flatten().any(|word| word == IT) {
        // "O de baixo", the answer to which one. Of anything longer nobody knows what it is about.
        let [only] = parts.as_mut_slice() else { return None };
        let at = (1..only.len()).find(|&i| {
            let ends = only.get(i + 1).is_none_or(|word| word == "one");
            has(ARTICLES, &only[i - 1]) && (matches!(only[i].as_str(), "de" | "da" | "do") || ends && (Place::named(&only[i]).is_some() || has(SIGHTS, &only[i])))
        })?;
        let after_it = if matches!(only[at].as_str(), "de" | "da" | "do") { at } else { at + 1 };
        only.insert(after_it, IT.into());
    }
    let mut found = None;
    for words in parts.iter().filter(|words| words.iter().any(|word| word == IT)) {
        let said = told_by(words)?;
        if found.as_ref().is_some_and(|found| *found != said) {
            return None;
        }
        found = Some(said);
    }
    found
}

/// What one part of a request says of [`IT`], which is in there.
fn told_by(words: &[String]) -> Option<Said> {
    let has = |list: &[&str], word: &str| list.contains(&word);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    if words.iter().filter(|word| **word == IT).count() != 1 || words.iter().any(|word| has(NOT_ONE, word)) {
        return None;
    }
    let at = words.iter().position(|word| *word == IT)?;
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
    let ahead = match before {
        [.., article, last] if has(ARTICLES, article) || has(KINDS, article) => Place::named(last).map(Said::Place).or_else(|| has(SIGHTS, last).then_some(Said::Sight)),
        _ => None,
    };
    let telling = |words: &[&str]| -> Vec<String> {
        let upto = words.iter().take_while(|word| !has(ENDS_IT, word));
        upto.filter(|word| word.len() > 2 && !has(LINKS, word) && !has(TELLS_NOTHING, word)).map(|word| word.to_string()).collect()
    };
    let linked = after.first().is_some_and(|word| has(LINKS, word));
    let links = after.iter().take_while(|word| has(LINKS, word)).count();
    let behind = match &after[links..] {
        [place, rest @ ..] if Place::named(place).is_some() => {
            // "À direita do Cancelar" is not the one most to the right.
            let of_another = matches!(rest, [link, what, ..] if matches!(*link, "de" | "do" | "da" | "dos" | "das" | "of" | "to") && !has(&["janela", "tela", "pagina", "window", "screen", "page"], what));
            if of_another || !telling(rest).is_empty() && !of_the_whole(rest) {
                return None;
            }
            Place::named(place).map(Said::Place)
        }
        [sight, ..] if has(SIGHTS, sight) => Some(Said::Sight),
        rest if linked => Some(telling(rest)).filter(|words| !words.is_empty()).map(Said::Around),
        _ => None,
    };
    let around = match before {
        ["no" | "na" | "em" | "in" | "on", rest @ ..] => Some(telling(rest)).filter(|words| !words.is_empty()).map(Said::Around),
        _ => None,
    };
    // Of two things that were said nobody knows how they go together.
    let mut said = [ahead, behind, around].into_iter().flatten();
    said.next().filter(|_| said.next().is_none())
}

/// Whether what follows a place only says of what, or is a courtesy.
fn of_the_whole(rest: &[&str]) -> bool {
    matches!(rest, [_, "janela" | "tela" | "pagina" | "window" | "screen" | "page"])
}

/// The only one whose own part of the window has all these words. `None` too when one of the parts was not read.
fn with_words(words: &[String], parts: &[Option<Vec<String>>]) -> Option<usize> {
    let parts: Vec<String> = parts.iter().map(|part| part.as_ref().map(|part| plain(&part.join(" ")))).collect::<Option<_>>()?;
    let only = |same: fn(&str, &str) -> bool| {
        let mut with = parts.iter().enumerate().filter(|(_, part)| words.iter().all(|word| part.split_whitespace().any(|there| same(word, there)))).map(|(i, _)| i);
        (with.next(), with.next())
    };
    match only(|a, b| a == b) {
        (Some(one), None) => Some(one),
        (Some(_), Some(_)) => None,
        // "Impressão" for "Imprimir".
        (None, _) => match only(akin) {
            (Some(one), None) => Some(one),
            _ => None,
        },
    }
}

/// Whether two words are of one family, as far as how they begin tells.
fn akin(a: &str, b: &str) -> bool {
    let shared = a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
    let shorter = a.chars().count().min(b.chars().count());
    a == b || shorter >= 7 && shared >= 4 || shorter >= 4 && shared == shorter && a.chars().count().abs_diff(b.chars().count()) <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(asked: &str) -> Option<Said> {
        said_of(asked, &plain("Próximo"))
    }

    fn around(words: &[&str]) -> Option<Said> {
        Some(Said::Around(words.iter().map(|word| word.to_string()).collect()))
    }

    #[test]
    fn a_request_that_tells_which_one() {
        for (asked, place) in [
            ("clica no Próximo de baixo", Place::Bottom),
            ("Clique no botão Próximo que está mais em cima, por favor.", Place::Top),
            ("clica no Próximo, o de baixo", Place::Bottom),
            ("clica no Próximo à direita da tela", Place::Right),
            ("clica no primeiro botão Próximo", Place::Nth(1)),
            ("abre a página e clica no último Próximo", Place::Last),
            ("click the second Próximo button", Place::Nth(2)),
            ("o de baixo", Place::Bottom),
            ("clica no segundo", Place::Nth(2)),
            ("the bottom one", Place::Bottom),
            ("a da esquerda", Place::Left),
        ] {
            assert_eq!(said(asked), Some(Said::Place(place)), "{asked}");
        }
        for asked in ["clica no Próximo verde", "clica no botão verde Próximo", "click the green Próximo", "o verde"] {
            assert_eq!(said(asked), Some(Said::Sight), "{asked}");
        }
        assert_eq!(said("clica no Próximo da janela de impressão"), around(&["impressao"]));
        assert_eq!(said("na janela de impressão, clica em Próximo"), around(&["impressao"]));
        assert_eq!(said("no campo Próximo da entrega escreve pagamento"), around(&["entrega"]));
        assert_eq!(said("o da janela de impressão"), around(&["impressao"]));
    }

    #[test]
    fn a_request_that_does_not() {
        for asked in [
            "",
            "clica em Próximo",
            "clica no botão Próximo da janela",
            "primeiro clica em Próximo",
            "primeiro, clica em Próximo",
            "abre a primeira aba e clica em Próximo",
            "vai no final da página e clica em Próximo",
            "imprime a conta e clica em Próximo",
            "não clica no Próximo de baixo",
            "clica no Próximo que não é o de baixo",
            "clica nos dois Próximo",
            "clica no Próximo de cima ou de baixo",
            "clica no Próximo de cima e depois no Próximo de baixo",
            "clica no Próximo de baixo e depois em Próximo",
            "clica no Próximo à direita do Cancelar",
            "clica no primeiro Próximo da impressão",
            "clica em Próximo por favor",
            "escreve de baixo no campo Próximo",
            "avança para a parte de baixo",
            "abre o segundo vídeo",
        ] {
            assert_eq!(said(asked), None, "{asked}");
        }
    }

    #[test]
    fn a_place_is_told_only_when_one_stands_out() {
        let at = |x: f64, y: f64| Rect { x, y, w: 100.0, h: 30.0 };
        let shown = |rects: &[Rect]| rects.iter().copied().enumerate().collect::<Vec<_>>();
        // two in a row, and one under them
        let three = shown(&[at(300.0, 204.0), at(100.0, 200.0), at(100.0, 400.0)]);
        assert_eq!(Place::Bottom.of(&three, false), Some(2));
        assert_eq!(Place::Bottom.of(&three, true), Some(2), "of what is seen");
        assert_eq!(Place::Top.of(&three, false), None, "two of them are at the top");
        assert_eq!(Place::Right.of(&three, false), Some(0));
        assert_eq!(Place::Left.of(&three, false), None);
        assert_eq!([1, 2, 3, 4].map(|n| Place::Nth(n).of(&three, false)), [Some(1), Some(0), Some(2), None]);
        assert_eq!((Place::Last.of(&three, false), Place::Middle.of(&three, false)), (Some(2), Some(0)));
        assert_eq!([Place::Nth(1), Place::Last, Place::Middle].map(|place| place.of(&three, true)), [None; 3]);
        assert_eq!(Place::Middle.of(&three[..2], false), None);
        assert_eq!(Place::Bottom.of(&three[..1], true), None, "the only one that is seen is not the lower one");
    }

    #[test]
    fn words_tell_only_when_one_part_has_them_all() {
        let parts = |parts: &[&str]| parts.iter().map(|part| Some(vec![part.to_string()])).collect::<Vec<_>>();
        let words = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let two = parts(&["Dados da conta", "Imprimir a conta"]);
        assert_eq!(with_words(&words(&["dados"]), &two), Some(0));
        assert_eq!(with_words(&words(&["impressao"]), &two), Some(1));
        assert_eq!(with_words(&words(&["impressao", "conta"]), &two), Some(1));
        assert_eq!(with_words(&words(&["conta"]), &two), None);
        assert_eq!(with_words(&words(&["aviso"]), &two), None);
        assert_eq!(with_words(&words(&["dados", "aviso"]), &two), None);
        assert_eq!(with_words(&words(&["dados"]), &[two[0].clone(), None]), None, "the other may have it too");
        assert!(akin("nota", "notas") && !akin("nota", "notebook") && !akin("conta", "contato2") && !akin("sair", "salvar"));
    }

    #[test]
    fn a_name_counts_as_words_of_its_own() {
        assert!(names("o botão Próximo de baixo", "próximo"));
        assert!(!names("aproximação", "próximo"));
        assert!(!names("o botão", "") && !names("x", "x"));
    }
}
