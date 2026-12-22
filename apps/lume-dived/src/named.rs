// SPDX-License-Identifier: GPL-3.0-or-later
//! Which windows a request names, in the words of the user alone.
//!
//! The title of a window is written by whoever made it, a page for one, so a word of it counts only where the user
//! says a place ("no Diário", "na janela do mapa"), or two of them do. The name of a program counts by itself. A name
//! that two windows go by is of none, and neither is a word of the text the Dive is told to write.

use std::collections::{HashMap, HashSet};

use lume_wm::WmState;

use crate::router::fold_accents;

/// Words that say nothing of which window, wherever they stand.
const COMMON: &str = " abra abre abrir agora ainda algo algum alguma antes aperta aperte apertar aqui aquela aquele area assim botao cada \
     campo chama clica clicar clique coisa coloca coloque como confira conta copia copie depois desta deste dela dele digita digite digitar \
     dizer entao entra entre envia enviar envie escolha escreva escreve escrever essa esse esta este fale fecha fechar feche ficou hoje \
     inicio isso isto janela janelas lista mais manda mande mensagem mesma mesmo mostra mostre muito nada nela nele nome nossa nosso nova \
     novo onde outra outro pagina para pela pelo pesquisa porque preco preencha programa quando qual quem quero salva salvar salve sempre \
     site sobre tela tempo texto tipo toda todas todo todos troca troque tudo valor voce volta volte with window page home mail open new tab ";
/// What a name says of an app beyond which it is.
const OF_APPS: &str = " desktop browser stable client application ";
const PLACES: &[&str] = &["no", "na", "nos", "nas", "em", "ao", "para", "pra", "pro", "ate", "in", "on", "to", "into"];
const BETWEEN: &[&str] = &["o", "a", "os", "as", "do", "da", "dos", "das", "de", "janela", "aba", "app", "programa", "site", "pagina", "the", "window", "of", "tab"];
const WRITES: &[&str] = &["escreve", "escreva", "escrever", "digita", "digite", "digitar", "manda", "mande", "mandar", "envia", "envie", "enviar", "pesquisa", "pesquise", "busca", "busque", "responde", "responda", "write", "type", "send", "search"];
/// The names of the apps of LumeOS in Portuguese.
const LUME: &[(&str, &[&str])] = &[("calc", &["calculadora"]), ("files", &["arquivos"]), ("edit", &["editor"]), ("settings", &["configuracoes", "ajustes"]), ("term", &["terminal"])];

#[derive(Debug, PartialEq)]
struct Word {
    word: String,
    /// Where the user says a place.
    place: bool,
}

/// What a request says, without the text that it dictates.
#[derive(Debug)]
pub struct Said {
    words: Vec<Word>,
}

impl Said {
    pub fn of(prompt: &str) -> Self {
        let mut words = Vec::new();
        let (mut quoted, mut dictated, mut place) = (None, false, false);
        let mut word = String::new();
        for c in fold_accents(prompt).chars().chain(['.']) {
            if let Some(end) = quoted {
                if c == end {
                    quoted = None;
                }
                continue;
            }
            if c.is_alphanumeric() {
                word.push(c);
                continue;
            }
            let said = std::mem::take(&mut word);
            if !said.is_empty() {
                if WRITES.contains(&said.as_str()) {
                    (dictated, place) = (true, false);
                } else if PLACES.contains(&said.as_str()) {
                    place = true;
                } else if !BETWEEN.contains(&said.as_str()) {
                    if place || !dictated {
                        words.push(Word { word: said, place });
                    }
                    place = false;
                }
            }
            if matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | '\n') {
                // The text after a colon is still what is written.
                (dictated, place) = (dictated && c == ':', false);
            }
            quoted = match c {
                '"' => Some('"'),
                '\u{201c}' => Some('\u{201d}'),
                '\u{ab}' => Some('\u{bb}'),
                _ => None,
            };
        }
        Self { words }
    }

    /// The windows that it names, and those that it says a word of, as in "fecha o mapa": enough to close it, and not
    /// for a click in it. Then the windows that go by the same word, for each one that says more than one.
    pub fn windows(&self, wm: &WmState) -> (HashSet<String>, HashSet<String>, Vec<HashSet<String>>) {
        let (mut named, mut mentioned, mut alike) = (HashSet::new(), HashSet::new(), Vec::new());
        let mut titles: HashMap<&str, HashSet<&str>> = HashMap::new();
        let known: Vec<(&str, HashSet<String>, HashSet<String>)> = wm.windows.iter().map(|w| (w.id.as_str(), of_app(&w.app_id), of_title(&w.title))).collect();
        for Word { word, place } in self.words.iter().filter(|said| tells(&said.word)) {
            let of: Vec<&str> = known.iter().filter(|(_, app, title)| app.contains(word) || title.contains(word)).map(|(id, ..)| *id).collect();
            if of.len() > 1 {
                alike.push(of.iter().map(|id| (*id).to_string()).collect());
            } else if let Some(id) = of.first().copied() {
                mentioned.insert(id.to_string());
                let of_the_app = known.iter().any(|(own, app, _)| *own == id && app.contains(word));
                if of_the_app || *place {
                    named.insert(id.to_string());
                } else {
                    titles.entry(id).or_default().insert(word);
                }
            }
        }
        named.extend(titles.into_iter().filter(|(_, words)| words.len() > 1).map(|(id, _)| id.to_string()));
        (named, mentioned, alike)
    }

    /// The windows of the programs that it names, whatever other ones each has.
    pub fn of_programs(&self, wm: &WmState) -> HashSet<String> {
        let named = |app: &str| of_app(app).iter().any(|name| self.words.iter().any(|said| said.word == *name));
        wm.windows.iter().filter(|w| named(&w.app_id)).map(|w| w.id.clone()).collect()
    }

    fn says(&self, any: &[&str]) -> bool {
        self.words.iter().any(|said| any.contains(&said.word.as_str()))
    }

    /// "fecha tudo", "minimize as duas janelas"
    pub fn all_windows(&self) -> bool {
        self.says(&["tudo", "todas", "todos", "ambas", "duas", "tres", "all", "both", "everything"])
    }

    /// Whether it says to go to a desktop, and the number of it if it says one.
    pub fn desktop(&self) -> Option<Option<i32>> {
        const NUMBERS: [&[&str]; 9] = [
            &["primeira", "um"], &["segunda", "dois"], &["terceira", "tres"], &["quarta", "quatro"], &["quinta", "cinco"], &["sexta", "seis"], &["setima", "sete"], &["oitava", "oito"], &["nona", "nove"],
        ];
        let at = self.words.iter().position(|said| ["area", "areas", "workspace", "desktop"].contains(&said.word.as_str()))?;
        let number = |word: &str| word.parse().ok().or_else(|| NUMBERS.iter().position(|names| names.contains(&word)).and_then(|at| i32::try_from(at + 1).ok()));
        let near = &self.words[at.saturating_sub(1)..(at + 4).min(self.words.len())];
        Some(near.iter().find_map(|said| number(&said.word)))
    }
}

fn tells(word: &str) -> bool {
    word.chars().count() > 3 && word.chars().any(char::is_alphabetic) && !COMMON.contains(&format!(" {word} "))
}

fn of_title(title: &str) -> HashSet<String> {
    fold_accents(title).split(|c: char| !c.is_alphanumeric()).filter(|word| tells(word)).map(String::from).collect()
}

/// "org.telegram.desktop", "google-chrome": the first parts of a name in dots are of who made it.
fn of_app(app_id: &str) -> HashSet<String> {
    let app = app_id.to_lowercase();
    let parts: Vec<&str> = app.split('.').collect();
    let own = if parts.len() > 2 { &parts[1..] } else { &parts[..] };
    let mut names: HashSet<String> = own
        .iter()
        .flat_map(|part| part.split(['-', '_']))
        .filter(|word| tells(word) && *word != "lumeos" && *word != "lume" && !OF_APPS.contains(&format!(" {word} ")))
        .map(String::from)
        .collect();
    if app.contains("lume") {
        let last = parts.last().copied().unwrap_or_default();
        names.extend(LUME.iter().filter(|(app, _)| last.trim_start_matches("lume-") == *app).flat_map(|(_, names)| names.iter().map(|name| (*name).to_string())));
    }
    names
}

#[cfg(test)]
mod tests {
    use lume_wm::WmWindow;

    use super::*;

    fn named(prompt: &str, windows: &[(&str, &str)]) -> Vec<String> {
        named_and_said(prompt, windows).0
    }

    fn named_and_said(prompt: &str, windows: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
        let window = |(at, (title, app)): (usize, &(&str, &str))| WmWindow { id: at.to_string(), title: (*title).into(), app_id: (*app).into(), ..WmWindow::default() };
        let (named, said, _) = Said::of(prompt).windows(&WmState { windows: windows.iter().enumerate().map(window).collect(), ..WmState::default() });
        let sorted = |ids: HashSet<String>| {
            let mut ids: Vec<String> = ids.into_iter().collect();
            ids.sort();
            ids
        };
        (sorted(named), sorted(said))
    }

    #[test]
    fn a_window_is_named_by_its_program_or_as_a_place() {
        let windows = [
            ("Rascunho", "org.lumeos.Edit"), ("Diário de Ana", "firefox"), ("Mapa do bairro", "google-chrome"), ("Conversas", "org.telegram.desktop"),
            ("Como fazer pão - YouTube", "chromium"), ("Reunião semanal - Meet", "brave-browser"),
        ];
        for (prompt, expected) in [
            ("Feche o rascunho e depois clique no terceiro carimbo do Diário.", &[][..]),
            ("feche isto e clique em Salvar no diário", &["1"]),
            ("Vá para a janela do mapa.", &["2"]),
            ("escreve oi no Telegram", &["3"]),
            ("abre o telegram e manda oi", &["3"]),
            ("salva, fecha e volta para o editor", &["0"]),
            ("fecha e mostra o diário de Ana Mapa bairro", &["2"]),
            // common words, and what is dictated
            ("salva isso, fecha e me diz como ficou", &[]),
            ("escreve \"no telegram tem mapa\" e fecha", &[]),
            ("escreve reunião semanal com Paulo e fecha", &[]),
            ("escreve reunião semanal com Paulo, e depois vai no Diário", &["1"]),
            ("fecha a reunião", &[]),
        ] {
            assert_eq!(named(prompt, &windows), expected, "{prompt}");
        }
        let twins = [("Diário - Ana", "firefox"), ("Diário - Bia", "firefox"), ("Ana (2)", "org.telegram.desktop")];
        assert!(named("clique no diário", &twins).is_empty() && named("clica no firefox", &twins).is_empty() && named("fala no Ana", &twins).is_empty());
    }

    #[test]
    fn a_word_of_a_title_says_a_window_without_naming_it() {
        let windows = [("Receita de bolo", "firefox"), ("Mapa da cidade", "google-chrome"), ("Mapa do metro", "chromium")];
        for (prompt, said) in [("Ponha a receita ao lado", &["0"][..]), ("fecha o mapa", &[]), ("fecha a cidade", &["1"]), ("escreve receita e fecha", &[]), ("fecha isto", &[])] {
            assert_eq!(named_and_said(prompt, &windows), (vec![], said.iter().map(|id| (*id).to_string()).collect()), "{prompt}");
        }
    }

    #[test]
    fn all_the_windows_and_a_desktop_are_said_in_words() {
        assert!(["fecha tudo", "Feche as duas janelas", "minimiza todas"].iter().all(|said| Said::of(said).all_windows()));
        assert!(["fecha a janela", "escreve \"tudo bem\" e fecha", "escreve tudo bem"].iter().all(|said| !Said::of(said).all_windows()));
        for (prompt, desktop) in [
            ("vai para a área 2 e escreve oi", Some(Some(2))), ("vá para a segunda área de trabalho", Some(Some(2))), ("troca de área de trabalho", Some(None)),
            ("vai para o workspace três", Some(Some(3))), ("fecha a janela", None), ("escreve área 2", None),
        ] {
            assert_eq!(Said::of(prompt).desktop(), desktop, "{prompt}");
        }
    }
}
