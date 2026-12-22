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
/// How much is shown of one text: of a dialog, of a button, of a field that would be sent.
pub const TEXT_MAX: usize = 140;
/// And of all the fields of a form together, so that none hides another.
pub const FORM_MAX: usize = 240;

/// What the action does, as far as Dive can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Does {
    Send,
    Close,
    /// A press, whatever comes of it.
    Press,
    /// The last press of a payment.
    Pay,
    /// A press that gives another app access.
    LetIn,
    /// Typing until the end of the request, in a window that does not say where the cursor is.
    TypeBlind,
}

/// What a payment takes and who gets it, as the screen tells it: nothing where it could not be read, and
/// all of them where it says more than one. None of it is ever cut.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deal {
    pub amounts: Vec<String>,
    pub to: Vec<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: u64,
    pub does: Does,
    /// The target, or the title of the window that would close. Empty when it has none.
    pub what: String,
    /// What is written on the target, when that is not its name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub inside: String,
    /// What stands beside the target, when another one has the same name or that is why it is asked.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub near: String,
    /// `near` is what the dialog says that the target is in.
    #[serde(default)]
    pub dialog: bool,
    /// The keys, when it is not a click.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    /// The text that would be sent. Empty when it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A code would be sent too. It stays out of `text`.
    #[serde(default)]
    pub code: bool,
    /// For [`Does::Pay`].
    #[serde(default)]
    pub deal: Deal,
    /// For [`Does::LetIn`]: what the other app gets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gains: Vec<String>,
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
        Self { what: String::new(), inside: String::new(), near: String::new(), keys: None, text: None, code: false, deal: Deal::default(), gains: Vec::new(), site: Vec::new(), ..self.clone() }
    }

    /// The one line the user reads.
    pub fn line(&self) -> String {
        pt::line(self)
    }
}

/// All that the user reads of a question, in Portuguese. Another language is another module like this one.
pub mod pt {
    use super::{Deal, Does, FORM_MAX, NAME_MAX, Question, TEXT_MAX, TITLE_MAX, quoted};

    pub const YES: &str = "Sim";
    pub const NO: &str = "Não";
    pub const FIELD: &str = "sim ou não";
    pub const SAID_NO: &str = "Certo, não fiz.";
    pub const NO_ANSWER: &str = "Não fiz: faltou a sua resposta.";
    pub const NOT_ASKED: &str = "Não fiz: isso precisa do seu sim.";
    pub const NO_HUD: &str = "Não fiz: abra o Lume Dive para eu poder perguntar.";
    pub const ENOUGH: &str = "Parei: já perguntei duas vezes neste pedido. O resto fica com você.";
    pub const TOO_LONG: &str = "Não fiz: o nome é comprido demais para mostrar inteiro.";
    pub const PAGE_SILENT: &str = "Não fiz: a página não disse de que site é.";
    pub const TAKEN_BACK: &str = "Parei antes da sua resposta.";
    pub const CHANGED: &str = "Não fiz: a tela mudou depois do seu sim.";
    pub const WINDOW_GONE: &str = "Não fiz: a janela já fechou.";
    pub const ASKING: &str = "Estou esperando a sua resposta.";
    pub const NOTHING_TO_SHOW: &str = "Não fiz: não sei o que há nesse ponto da tela.";

    pub fn line(question: &Question) -> String {
        let what = quoted(&question.what, NAME_MAX);
        if question.does == Does::TypeBlind {
            let site = question.site.last().map(|host| format!(" · {}", quoted(host, usize::MAX))).unwrap_or_default();
            let place = if what.is_empty() { "nesta janela".into() } else { format!("em «{what}»") };
            return format!("Uso o teclado {place} até o fim deste pedido? Não consigo ver onde está o cursor.{site}");
        }
        let named = |none: &str| if what.is_empty() { none.to_string() } else { format!("«{what}»") };
        let keys = question.keys.as_deref().map(|keys| quoted(keys, TITLE_MAX));
        let act = match (question.does, &keys) {
            (Does::Pay, _) => pays(&question.deal),
            (Does::LetIn, keys) => {
                let press = keys.as_ref().map_or("Clico em".into(), |keys| format!("Aperto {keys} em"));
                format!("{press} {} e dou {}", named("algo que não sei o que é"), access(&question.gains))
            }
            (Does::Close, None) => format!("Fecho a janela {}", named("que está na frente")),
            (Does::Close, Some(keys)) => format!("Aperto {keys} e fecho {}", named("o que está na frente")),
            (Does::Send, Some(_)) => match question.text.as_deref().map(|text| quoted(text, FORM_MAX)) {
                Some(text) if !text.is_empty() => format!("Envio «{text}» em {}", named("um campo sem nome")),
                None if question.code => format!("Envio o código que está em {}", named("um campo sem nome")),
                _ => format!("Envio o que está em {}", named("um campo sem nome")),
            },
            (_, Some(keys)) => format!("Aperto {keys} em {}", named("algo sem nome")),
            (does, None) => {
                let inside = Some(quoted(&question.inside, TEXT_MAX)).filter(|inside| !inside.is_empty());
                let inside = inside.map(|inside| format!(", com o texto «{inside}»")).unwrap_or_default();
                let sends = match question.text.as_deref().filter(|_| does == Does::Send).map(|text| quoted(text, FORM_MAX)) {
                    Some(text) if text.is_empty() => " e envio um texto que não consegui ler".into(),
                    Some(text) => format!(" e envio «{text}»"),
                    None if question.code => " e envio".into(),
                    None => String::new(),
                };
                let code = match (question.code, question.text.is_some()) {
                    (true, true) => " e um código",
                    (true, false) => " um código",
                    _ => "",
                };
                format!("Clico em {}{inside}{sends}{code}", named("algo que não sei o que é"))
            }
        };
        let told = matches!(question.does, Does::Pay | Does::LetIn);
        let near = Some(quoted(&question.near, TEXT_MAX)).filter(|near| !near.is_empty() && !told);
        let beside = if question.dialog { " no aviso" } else { ", ao lado de" };
        let near = near.map(|near| format!("{beside} «{near}»")).unwrap_or_default();
        // The host is never cut: whoever has a domain chooses what stands before it.
        let host = |host: &String| quoted(host, usize::MAX);
        let site = match question.site.as_slice() {
            [] if question.in_page => " · site desconhecido".into(),
            [] => String::new(),
            [site] => format!(" · {}", host(site)),
            [frame, .., page] => format!(" · {}, dentro de {}", host(frame), host(page)),
        };
        format!("{act}{near}?{site}")
    }

    /// "Pago R$ 142,30 para «Energia Sul»". It never says a number that nobody read.
    fn pays(deal: &Deal) -> String {
        const MOST: usize = 3;
        let all = |of: &[String], quote: bool| {
            let shown: Vec<String> = of.iter().map(|one| quoted(one, usize::MAX)).map(|one| if quote { format!("«{one}»") } else { one }).collect();
            shown.join(" ou ")
        };
        let amount = match deal.amounts.len() {
            0 => "um valor que não consegui ler".into(),
            1 => all(&deal.amounts, false),
            2..=MOST => format!("um destes valores, e não sei qual: {}", all(&deal.amounts, false)),
            n => format!("um valor que não sei qual é, entre {n} na tela"),
        };
        match deal.to.len() {
            0 => format!("Pago {amount}, e não consegui ler para quem"),
            1..=MOST => format!("Pago {amount} para {}", all(&deal.to, true)),
            n => format!("Pago {amount}, e não sei para quem: há {n} nomes na tela"),
        }
    }

    /// "dou acesso: «Excluir seus e-mails · Ver sua foto» e mais 3". The gravest come first, and as many as fit.
    fn access(gains: &[String]) -> String {
        const BETWEEN: &str = " · ";
        if gains.is_empty() {
            return "acesso a outro programa, e não consegui ler ao quê".into();
        }
        let mut room = FORM_MAX + BETWEEN.len();
        let fits = |gain: &String| room.checked_sub(gain.chars().count() + BETWEEN.len()).inspect(|left| room = *left).is_some();
        let shown: Vec<String> = gains.iter().map(|gain| quoted(gain, TITLE_MAX)).take_while(fits).collect();
        let more = match gains.len() - shown.len() {
            0 => String::new(),
            n => format!(" e mais {n}"),
        };
        format!("acesso: «{}»{more}", shown.join(BETWEEN))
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
            inside: String::new(),
            near: String::new(),
            dialog: false,
            keys: None,
            text: None,
            code: false,
            deal: Deal::default(),
            gains: Vec::new(),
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
        assert_eq!(blind.line(), "Uso o teclado em «Conta» até o fim deste pedido? Não consigo ver onde está o cursor.");
        assert_eq!(Question { what: String::new(), ..blind }.line(), "Uso o teclado nesta janela até o fim deste pedido? Não consigo ver onde está o cursor.");
        let keys = Question { keys: Some("ctrl+w".into()), ..close };
        assert_eq!(keys.line(), "Aperto ctrl+w e fecho «Conta»?");
        assert_eq!(Question { what: String::new(), ..keys }.line(), "Aperto ctrl+w e fecho o que está na frente?");
    }

    #[test]
    fn a_payment_says_how_much_and_for_whom_or_that_it_does_not_know() {
        let all = |of: &[&str]| of.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let pays = |amounts: &[&str], to: &[&str]| {
            let deal = Deal { amounts: all(amounts), to: all(to) };
            Question { does: Does::Pay, deal, near: "outra coisa".into(), site: vec!["banco.exemplo.com".into()], ..press("Confirmar") }.line()
        };
        assert_eq!(pays(&["R$ 142,30"], &["Energia Sul"]), "Pago R$ 142,30 para «Energia Sul»? · banco.exemplo.com");
        assert_eq!(pays(&[], &["Energia Sul"]), "Pago um valor que não consegui ler para «Energia Sul»? · banco.exemplo.com");
        assert_eq!(pays(&["R$ 142,30"], &[]), "Pago R$ 142,30, e não consegui ler para quem? · banco.exemplo.com");
        assert_eq!(pays(&["R$ 10,00", "R$ 99,00"], &["Ana"]), "Pago um destes valores, e não sei qual: R$ 10,00 ou R$ 99,00 para «Ana»? · banco.exemplo.com");
        assert_eq!(pays(&["1", "2", "3", "4"], &["Ana"]), "Pago um valor que não sei qual é, entre 4 na tela para «Ana»? · banco.exemplo.com");
        let long = "Companhia de Energia Elétrica do Extremo Sul e Associados ".repeat(4);
        assert!(pays(&["R$ 1.000.000.000,00"], &[&long]).contains(long.trim()), "neither is ever cut");
    }

    #[test]
    fn letting_an_app_in_says_what_it_gets() {
        let gains = |gains: &[&str]| Question { does: Does::LetIn, gains: gains.iter().map(|t| t.to_string()).collect(), ..press("Permitir") }.line();
        assert_eq!(gains(&["Ler seus e-mails", "Enviar em seu nome"]), "Clico em «Permitir» e dou acesso: «Ler seus e-mails · Enviar em seu nome»? · loja.exemplo.com");
        assert_eq!(gains(&["a", "b", "c", "d", "e", "f"]), "Clico em «Permitir» e dou acesso: «a · b · c · d · e · f»? · loja.exemplo.com");
        let long = "a".repeat(TITLE_MAX);
        assert_eq!(gains(&[long.as_str(); 6]), format!("Clico em «Permitir» e dou acesso: «{long} · {long} · {long}» e mais 3? · loja.exemplo.com"));
        assert_eq!(gains(&[]), "Clico em «Permitir» e dou acesso a outro programa, e não consegui ler ao quê? · loja.exemplo.com");
    }

    #[test]
    fn a_click_tells_what_makes_it_matter() {
        let notice = Question { near: "Deseja excluir sua conta?".into(), dialog: true, ..press("OK") };
        assert_eq!(notice.line(), "Clico em «OK» no aviso «Deseja excluir sua conta?»? · loja.exemplo.com");
        let other = Question { inside: "Assinar o plano".into(), ..press("OK") };
        assert_eq!(other.line(), "Clico em «OK», com o texto «Assinar o plano»? · loja.exemplo.com");
        let send = Question { does: Does::Send, text: Some("Mensagem: Chego às 8".into()), ..press("Enviar") };
        assert_eq!(send.line(), "Clico em «Enviar» e envio «Mensagem: Chego às 8»? · loja.exemplo.com");
        let unread = Question { text: Some(String::new()), ..send.clone() };
        assert_eq!(unread.line(), "Clico em «Enviar» e envio um texto que não consegui ler? · loja.exemplo.com");
        let code = Question { code: true, ..send.clone() };
        assert_eq!(code.line(), "Clico em «Enviar» e envio «Mensagem: Chego às 8» e um código? · loja.exemplo.com");
        assert_eq!(Question { text: None, ..code.clone() }.line(), "Clico em «Enviar» e envio um código? · loja.exemplo.com");
        let enter = Question { text: None, keys: Some("Return".into()), what: "Código".into(), ..code };
        assert_eq!(enter.line(), "Envio o código que está em «Código»? · loja.exemplo.com");
        assert_eq!(Question { text: None, ..send }.line(), "Clico em «Enviar»? · loja.exemplo.com");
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
        let send = Question { keys: Some("Return".into()), text: Some("segredo".into()), near: "segredo".into(), inside: "segredo".into(), gains: vec!["segredo".into()], deal: Deal { amounts: vec!["segredo".into()], to: vec!["segredo".into()] }, ..press("segredo") };
        assert!(!format!("{send:?}").contains("segredo"));
        let others = serde_json::to_string(&send.for_others()).unwrap();
        assert!(!others.contains("segredo") && !others.contains("exemplo"), "{others}");
        assert!(!Question { code: true, ..send }.for_others().code, "nor that there is a code");
    }
}
