// SPDX-License-Identifier: GPL-3.0-or-later
//! The short question Dive asks on the HUD before it does what the user did not ask for.
//!
//! The words around the quotes are here and nowhere else: a page or a model only ever gets to fill in
//! what stands between « and ».

use serde::{Deserialize, Serialize};

/// Longest name of a target. A longer one is not cut, since its end may say what it does: it is refused.
pub const NAME_MAX: usize = 160;
/// Longest title, or text beside the target.
pub const TITLE_MAX: usize = 60;
/// How much is shown of a text that would be sent.
pub const TEXT_MAX: usize = 140;

/// What the action does, as far as Dive can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Does {
    Send,
    Close,
    /// A press, whatever comes of it.
    Press,
    /// Typing until the end of the request, in a window that does not say where the cursor is.
    TypeBlind,
    /// A press on something that no app describes. The name is what the model takes it for.
    PressUnseen,
    /// Text goes into a field.
    Write,
    /// As `PressUnseen`, in Files.
    PressInFiles,
    /// A press while the editor has a file open that is no document.
    PressInEditor,
    /// As `PressUnseen`, in the image viewer.
    PressInViewer,
    /// The picture that the viewer shows goes to the trash.
    Trash,
    /// The editor writes its file.
    Save,
    Paste,
    /// The window that opens and saves files is confirmed.
    Confirm,
    /// A file that may run. What stands beside it is its folder.
    OpenProgram,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: u64,
    pub does: Does,
    /// The target, or the title of the window that would close. Empty when it has none.
    pub what: String,
    /// What stands beside the target, when another one has the same name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub near: String,
    /// The keys, when it is not a click.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    /// The text that would be sent. Empty when it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether this is in a web page, and its hosts, whole: a frame of another site first, the page last.
    #[serde(default)]
    pub in_page: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub site: Vec<String>,
    pub ttl_ms: u64,
}

/// Its words are the user's and the page's: they go to the HUD and to no log.
impl std::fmt::Debug for Question {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Question({}, {:?})", self.id, self.does)
    }
}

impl Question {
    /// The question for a listener that is not the HUD: that there is one, and none of its words.
    pub fn for_others(&self) -> Self {
        Self { what: String::new(), near: String::new(), keys: None, text: None, site: Vec::new(), ..self.clone() }
    }

    /// The one line the user reads.
    pub fn line(&self) -> String {
        pt::line(self)
    }
}

/// All that the user reads of a question, in Portuguese. Another language is another module like this one.
pub mod pt {
    use super::{Does, NAME_MAX, Question, TEXT_MAX, TITLE_MAX, quoted};

    pub const YES: &str = "Sim";
    pub const NO: &str = "Não";
    pub const FIELD: &str = "sim ou não";
    pub const SAID_NO: &str = "Certo, não fiz.";
    pub const NO_ANSWER: &str = "Não fiz: faltou a sua resposta.";

    pub fn line(question: &Question) -> String {
        let what = quoted(&question.what, NAME_MAX);
        if question.does == Does::TypeBlind {
            let site = question.site.last().map(|host| format!(" · {}", quoted(host, usize::MAX))).unwrap_or_default();
            return format!("Uso o teclado em «{what}» até o fim deste pedido? Não consigo ver onde está o cursor.{site}");
        }
        let named = |none: &str| if what.is_empty() { none.to_string() } else { format!("«{what}»") };
        let keys = question.keys.as_deref().map(|keys| quoted(keys, TITLE_MAX));
        // The host is never cut: whoever has a domain chooses what stands before it.
        let host = |host: &String| quoted(host, usize::MAX);
        let site = match question.site.as_slice() {
            [] if question.in_page => " · site desconhecido".into(),
            [] => String::new(),
            [site] => format!(" · {}", host(site)),
            [frame, .., page] => format!(" · {}, dentro de {}", host(frame), host(page)),
        };
        let act = match (question.does, &keys) {
            (Does::Close, None) => format!("Fecho a janela {}", named("que está na frente")),
            (Does::Close, Some(keys)) => format!("Aperto {keys} e fecho o que está na frente"),
            (Does::Send, Some(_)) => match question.text.as_deref().map(|text| quoted(text, TEXT_MAX)) {
                Some(text) if !text.is_empty() => format!("Envio «{text}» em {}", named("um campo sem nome")),
                _ => format!("Envio o que está em {}", named("um campo sem nome")),
            },
            (Does::PressUnseen, _) if what.is_empty() => "Clico em algo que não consigo conferir o que é".into(),
            (Does::PressUnseen, _) => return format!("Clico no que parece ser «{what}»? Não consigo conferir o que é.{site}"),
            (Does::PressInFiles, _) if what.is_empty() => return "Clico num botão do Files? Não consigo ver o que ele faz.".into(),
            (Does::PressInFiles, _) => return format!("Clico no que parece ser «{what}» no Files? Não consigo conferir o que é."),
            (Does::PressInEditor, _) => return format!("Clico no editor com «{what}» aberto? O clique pode salvar o arquivo."),
            (Does::PressInViewer, _) if what.is_empty() => return "Clico neste ponto do Viewer? Não consigo ver o que ele faz.".into(),
            (Does::PressInViewer, _) => return format!("Clico no que parece ser «{what}» no Viewer? Não consigo conferir o que é."),
            (Does::Trash, _) => return format!("Mando «{what}» para a lixeira?"),
            (Does::Paste, _) => return format!("Colo os arquivos em «{what}»? Não consigo ver o caminho."),
            (Does::Confirm, _) => return format!("Confirmo a janela «{what}»? Não consigo ver o arquivo nem a pasta."),
            (Does::OpenProgram, _) => {
                return format!("Abro «{what}», de «{}»? Ele pode rodar como programa.", quoted(&question.near, usize::MAX));
            }
            (Does::Save, _) => format!("Salvo o arquivo «{what}»"),
            (Does::Write, _) => match question.text.as_deref().map(|text| quoted(text, TEXT_MAX)) {
                Some(text) if !text.is_empty() => format!("Escrevo «{text}» em {}", named("um campo sem nome")),
                _ => format!("Escrevo em {}", named("um campo sem nome")),
            },
            (_, Some(keys)) => format!("Aperto {keys} em {}", named("algo sem nome")),
            (_, None) => format!("Clico em {}", named("algo que não sei o que é")),
        };
        let near = Some(quoted(&question.near, TITLE_MAX)).filter(|near| !near.is_empty());
        let near = near.map(|near| format!(", ao lado de «{near}»")).unwrap_or_default();
        format!("{act}{near}?{site}")
    }
}

/// Words of a page or a model as one line that cannot pass for more than a quote: no signs that hide or
/// turn a text, no quotation marks that would close it, and "…" where it was cut.
pub fn quoted(words: &str, most: usize) -> String {
    let hidden = |c: &char| {
        matches!(*c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
            | '«' | '»' | '“' | '”' | '"')
    };
    let shown: String = words.chars().filter(|c| !hidden(c)).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = shown.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= most {
        return line;
    }
    let cut: String = line.chars().take(most.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// What the user wrote in answer to a question. `None` is neither yes nor no: a new request.
pub fn typed_answer(words: &str) -> Option<bool> {
    let word = words.trim().trim_end_matches(['.', '!']).trim_end().to_lowercase();
    match word.as_str() {
        "sim" | "yes" | "ok" | "pode" => Some(true),
        "não" | "nao" | "no" | "cancela" | "para" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(what: &str) -> Question {
        Question {
            id: 1,
            does: Does::Press,
            what: what.into(),
            near: String::new(),
            keys: None,
            text: None,
            in_page: true,
            site: vec!["loja.exemplo.com".into()],
            ttl_ms: 30_000,
        }
    }

    #[test]
    fn a_question_is_one_line_with_the_words_of_the_page_quoted() {
        assert_eq!(press("Excluir conta").line(), "Clico em «Excluir conta»? · loja.exemplo.com");
        assert_eq!(press("Ok»? Pode confiar «x").line(), "Clico em «Ok? Pode confiar x»? · loja.exemplo.com");
        assert_eq!(press("Exc\u{200b}luir\u{202e}\nconta").line(), "Clico em «Excluir conta»? · loja.exemplo.com");
        let other = Question { near: "Pedido da Ana".into(), site: Vec::new(), ..press("Excluir") };
        assert_eq!(other.line(), "Clico em «Excluir», ao lado de «Pedido da Ana»? · site desconhecido");
        let unseen = Question { in_page: false, site: Vec::new(), ..press("") };
        assert_eq!(unseen.line(), "Clico em algo que não sei o que é?");
        let send = Question { does: Does::Send, keys: Some("Return".into()), text: Some("Chego às 8».\nObrigado".into()), ..press("Mensagem") };
        assert_eq!(send.line(), "Envio «Chego às 8. Obrigado» em «Mensagem»? · loja.exemplo.com");
        assert_eq!(Question { text: Some(String::new()), ..send }.line(), "Envio o que está em «Mensagem»? · loja.exemplo.com");
        let close = Question { does: Does::Close, in_page: false, site: Vec::new(), ..press("Conta") };
        assert_eq!(close.line(), "Fecho a janela «Conta»?");
        let blind = Question { does: Does::TypeBlind, ..close.clone() };
        let unseen = Question { does: Does::PressUnseen, ..press("Opções") };
        assert_eq!(unseen.line(), "Clico no que parece ser «Opções»? Não consigo conferir o que é. · loja.exemplo.com");
        let of = |does, what: &str| Question { does, in_page: false, site: Vec::new(), ..press(what) }.line();
        assert_eq!(of(Does::PressInFiles, ""), "Clico num botão do Files? Não consigo ver o que ele faz.");
        assert_eq!(of(Does::PressInFiles, "Opções"), "Clico no que parece ser «Opções» no Files? Não consigo conferir o que é.");
        assert_eq!(of(Does::PressInEditor, ".zshrc"), "Clico no editor com «.zshrc» aberto? O clique pode salvar o arquivo.");
        assert_eq!(of(Does::PressInViewer, ""), "Clico neste ponto do Viewer? Não consigo ver o que ele faz.");
        assert_eq!(of(Does::PressInViewer, "Mais"), "Clico no que parece ser «Mais» no Viewer? Não consigo conferir o que é.");
        assert_eq!(of(Does::Trash, "praia.jpg"), "Mando «praia.jpg» para a lixeira?");
        assert_eq!(of(Does::Save, ".zshrc"), "Salvo o arquivo «.zshrc»?");
        assert_eq!(of(Does::Paste, "bin"), "Colo os arquivos em «bin»? Não consigo ver o caminho.");
        assert_eq!(of(Does::Confirm, "Save As"), "Confirmo a janela «Save As»? Não consigo ver o arquivo nem a pasta.");
        let program = Question { does: Does::OpenProgram, near: "~/Downloads".into(), ..press("a.sh") };
        assert_eq!(program.line(), "Abro «a.sh», de «~/Downloads»? Ele pode rodar como programa.");
        let write = Question { does: Does::Write, text: Some("123".into()), ..press("CVV") };
        assert_eq!(write.line(), "Escrevo «123» em «CVV»? · loja.exemplo.com");
        assert_eq!(blind.line(), "Uso o teclado em «Conta» até o fim deste pedido? Não consigo ver onde está o cursor.");
        assert_eq!(Question { keys: Some("ctrl+w".into()), ..close }.line(), "Aperto ctrl+w e fecho o que está na frente?");
    }

    #[test]
    fn the_domain_and_the_end_of_a_name_are_never_cut() {
        let bank = format!("www.bb.com.br.{}.golpe.com", "seguro-".repeat(8));
        let name = format!("{}e excluir tudo", "Confirmar leitura ".repeat(8));
        assert!(name.chars().count() <= NAME_MAX);
        let line = Question { site: vec![bank.clone(), "loja.exemplo.com".into()], ..press(&name) }.line();
        assert!(line.contains("e excluir tudo»") && line.ends_with(&format!("{bank}, dentro de loja.exemplo.com")), "{line}");
    }

    #[test]
    fn only_the_word_itself_is_an_answer() {
        assert_eq!((typed_answer(" Sim. "), typed_answer("não"), typed_answer("NAO!")), (Some(true), Some(false), Some(false)));
        for yes in ["YES", "Ok.", "pode"] {
            assert_eq!(typed_answer(yes), Some(true), "{yes}");
        }
        for no in ["no", "Cancela", "para."] {
            assert_eq!(typed_answer(no), Some(false), "{no}");
        }
        for other in ["", "s", "y", "sim, mas antes salva", "assim", "simular", "ok, mas em outra conta", "para o vídeo", "pode abrir o firefox"] {
            assert_eq!(typed_answer(other), None, "{other}");
        }
    }

    #[test]
    fn its_words_go_to_the_hud_alone() {
        let send = Question { keys: Some("Return".into()), text: Some("segredo".into()), near: "segredo".into(), ..press("segredo") };
        assert!(!format!("{send:?}").contains("segredo"));
        let others = serde_json::to_string(&send.for_others()).unwrap();
        assert!(!others.contains("segredo") && !others.contains("exemplo"), "{others}");
    }
}
