// SPDX-License-Identifier: GPL-3.0-or-later
//! The short question Dive asks on the HUD before it does what the user did not ask for.
//!
//! The words around the quotes are here and nowhere else: a page or a model only ever gets to fill in
//! what stands between « and ».

use serde::{Deserialize, Serialize};

/// Longest name of a target. A longer one is not cut, since its end may say what it does: it is refused.
pub const NAME_MAX: usize = 160;
/// The same for a file or a folder: as long as the disk takes one.
pub const FILE_NAME_MAX: usize = 255;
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
    /// The same, where the window does not tell what stands in its field: the user looks there first.
    SendUnseen,
    Close,
    /// A press, whatever comes of it.
    Press,
    /// The last press of a payment.
    Pay,
    /// A press that gives another app access.
    LetIn,
    /// A program changes emoji into other signs: the text goes without them.
    CutSigns,
    /// In an app of LumeOS, which describes nothing it shows: the question says what is not known.
    InApp(InApp),
}

/// Something of the same kind that went out in this request: an order counts once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Already {
    Sent,
    Erased,
}

/// What Dive asks about in the apps of LumeOS, where `what` is the name in the title or a guess of the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InApp {
    PressInFiles,
    PressInEditor,
    /// A button of the editor that throws away what is not saved, maybe of a tab that is not in front.
    LosesInEditor,
    PressInViewer,
    PressUnseen,
    /// `text` goes to `what`.
    Write,
    Trash,
    Save,
    /// Of the editor: all of the text of `what` is selected, to be erased or written over.
    ChangeAll,
    Paste,
    /// Enter in a window that opens or saves.
    Confirm,
    /// A file that may run, `what`, of the folder `near`.
    OpenProgram,
    /// In `what`, a terminal or an app that commands one: `keys`, with `text` as what the Dive wrote in the line, or `text` with a line break in it. No text: nobody
    /// knows what is there.
    RunLine,
    /// `text`, of `near` lines, goes to `what`, where a line break may send.
    WriteLines,
    /// Lines that go in as they are, and no break of them presses anything.
    WriteInLines,
    /// `text` goes to `what`, which does not say that a field has the keyboard.
    WriteBlind,
    /// `text` or `keys` go to `what`, a page that does not say whether a terminal has the keyboard. Neither: what was copied is pasted there.
    MayBeTerminal,
    /// A click or `keys` in `what`, which tells nothing of what it does.
    PressBlind,
    /// What is dragged is let go over `what`.
    DropOn,
    /// The program of the windows `what` is ended by force.
    Kill,
}

/// What a payment takes and who gets it, as the screen tells it: nothing where it could not be read, and
/// all of them where it says more than one. None of it is ever cut.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deal {
    pub amounts: Vec<String>,
    pub to: Vec<String>,
}

/// Where a window is on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Front,
    /// Without the focus. It may be in full view beside the one that has it, so it is not called behind.
    Behind,
    Minimized,
    /// On a desktop that is not shown now.
    Elsewhere,
}

/// What tells a window from the others when its title does not: it has none, none is shown, or another one has the same.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Which {
    /// What its program is called. Empty when it does not say.
    pub program: String,
    /// It has a title, and that one is not shown.
    pub private: bool,
    /// Nothing while nobody knows what is in front.
    pub place: Option<Place>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: u64,
    pub does: Does,
    /// The target, or the title of the window that would close. Empty when it has none.
    pub what: String,
    /// For a window that would close, when `what` does not tell which one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub which: Option<Which>,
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
    /// The window shows that something in it is not saved, and this closes it.
    #[serde(default)]
    pub loses: bool,
    /// A field that this may send did not tell what it holds, and nothing else of the question says so.
    #[serde(default)]
    pub unread: bool,
    /// `what` is only what the model calls it.
    #[serde(default)]
    pub guess: bool,
    /// It is an entry of an open menu.
    #[serde(default)]
    pub in_menu: bool,
    /// What went out before in the same request, and why this is asked although it was ordered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub already: Option<Already>,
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
        Self { what: String::new(), which: None, inside: String::new(), near: String::new(), keys: None, text: None, code: false, deal: Deal::default(), gains: Vec::new(), site: Vec::new(), loses: false, already: None, ..self.clone() }
    }

    /// The one line the user reads.
    pub fn line(&self) -> String {
        pt::line(self)
    }

    /// All that stands on the card: the same, and below it what the user has to look at themselves before something is sent.
    pub fn shown(&self) -> String {
        let line = self.line();
        if matches!(self.does, Does::Send | Does::SendUnseen) { format!("{line}\n{}", pt::LOOK_WHO) } else { line }
    }
}

/// How the daemon begins to say that a click was no yes, before the word for why. The question stays open then.
pub const NOT_COUNTED: &str = "not counted: ";

/// All that the user reads of a question, in Portuguese. Another language is another module like this one.
pub mod pt {
    use super::{Already, Deal, Does, FILE_NAME_MAX, FORM_MAX, InApp, Place, Question, TEXT_MAX, TITLE_MAX, Which, quoted};

    pub const YES: &str = "Sim";
    pub const NO: &str = "Não";
    const UNSEEN: &str = "Não consigo ler o texto desta janela. Confira antes:";
    pub const FIELD: &str = "não, ou outro pedido";
    /// A yes that was written.
    pub const ONLY_BY_A_CLICK: &str = "Para autorizar, clique no botão com o mouse, o touchpad ou o dedo.";
    pub const SAID_NO: &str = "Certo, não fiz.";
    pub const NO_ANSWER: &str = "Não fiz: faltou a sua resposta.";
    pub const NOT_ASKED: &str = "Não fiz: isso precisa do seu sim.";
    pub const NO_HUD: &str = "Não fiz: abra o Lume Dive para eu poder perguntar.";
    pub const ENOUGH: &str = "Parei: já perguntei duas vezes neste pedido. O resto fica com você.";
    pub const ENOUGH_OF_THE_DIRECT: &str = "Parei: já perguntei dez vezes neste pedido. O resto fica com você.";
    pub const TOO_LONG: &str = "Não fiz: é comprido demais para mostrar inteiro.";
    pub const PAGE_SILENT: &str = "Não fiz: a página não disse de que site é.";
    pub const TEXT_STAYS: &str = "O texto ficou escrito.";
    pub const TAKEN_BACK: &str = "Parei antes da sua resposta.";
    pub const CHANGED: &str = "Não fiz: a tela mudou depois do seu sim.";
    pub const WINDOW_GONE: &str = "Não fiz: a janela já fechou.";
    pub const TWINS: &str = "Não fechei: há duas janelas iguais. Traga a certa para a frente.";
    pub const MENU_CLOSED: &str = "Não cliquei: o menu fechou enquanto eu perguntava. Peça de novo.";
    /// The Dive does not read who gets it.
    pub const LOOK_WHO: &str = "Confira para quem vai.";
    pub const LOSES: &str = "O que não foi salvo se perde.";
    pub const ASKING: &str = "Estou esperando a sua resposta.";

    /// Why a click on "Sim" did not count, by the word of `lume-comp` or of the daemon. A word that this version does not know is one more
    /// that nobody can tell the device of: no click fails without a reason.
    pub fn not_counted(why: &str) -> &'static str {
        match why {
            "bluetooth" => "Este clique não contou: não deu para confirmar o seu mouse Bluetooth. Use o touchpad, a tela ou um mouse com fio deste computador.",
            "sidecar" => "Pelo tablet ou celular não dá para autorizar. Use o mouse, o touchpad ou a tela deste computador. Para dizer não, pode ser daí.",
            "program" => "Este clique veio de um programa, e não conta como resposta. Use o mouse, o touchpad ou a tela deste computador.",
            "no_tap" => "Isto não contou: toque rápido no botão, sem segurar.",
            "mixed" | "button" | "held" | "old" | "early" | "outside" => "Este clique não contou. Clique de novo em «Sim», uma vez, com o botão esquerdo.",
            "too_old" => "O sistema em uso ainda não sabe dizer de onde veio o clique, e sem isso o «sim» não vale. Atualize o LumeOS, saia da sessão e entre de novo.",
            "another_window" => "Esta não é a janela do Dive que o sistema abriu, e por ela o «sim» não vale. Saia da sessão e entre de novo.",
            _ => "Isto não contou como resposta: não deu para saber de que aparelho veio. Use o mouse, o touchpad ou a tela deste computador.",
        }
    }

    fn begins_small(text: &str) -> String {
        let mut letters = text.chars();
        letters.next().map(|first| first.to_lowercase().chain(letters).collect()).unwrap_or_default()
    }

    pub fn line(question: &Question) -> String {
        // Whoever asks refuses a name that is longer than its kind may be; none is cut here.
        let what = quoted(&question.what, FILE_NAME_MAX);
        if let Does::InApp(does) = question.does {
            return in_app(does, &what, question);
        }
        if question.does == Does::CutSigns {
            return format!("{what} troca emoji. Escrevo sem: «{}»?", quoted(question.text.as_deref().unwrap_or_default(), FORM_MAX));
        }
        let named = |none: &str| if what.is_empty() { none.to_string() } else { format!("«{what}»") };
        let keys = question.keys.as_deref().map(|keys| quoted(keys, TITLE_MAX));
        let act = match (question.does, &keys) {
            (Does::Pay, _) => pays(&question.deal),
            (Does::LetIn, keys) => {
                let press = keys.as_ref().map_or("Clico em".into(), |keys| format!("Aperto {keys} em"));
                format!("{press} {} e dou {}", named("algo que não sei o que é"), access(&question.gains))
            }
            (Does::Close, None) => format!("Fecho a janela {}", question.which.as_ref().map_or_else(|| named("sem título"), |window| which(&what, window))),
            (Does::Close, Some(keys)) => format!("Aperto {keys} e fecho {}", named("o que está na frente")),
            (Does::SendUnseen, Some(_)) => format!("{UNSEEN} envio o que está em {}", named("um campo sem nome")),
            (Does::SendUnseen, None) => {
                let inside = Some(quoted(&question.inside, TEXT_MAX)).filter(|inside| !inside.is_empty());
                format!("{UNSEEN} clico em {}{}", named("algo que não sei o que é"), inside.map(|inside| format!(", com o texto «{inside}»")).unwrap_or_default())
            }
            (Does::Send, Some(_)) => match question.text.as_deref().map(|text| quoted(text, FORM_MAX)) {
                Some(text) if !text.is_empty() => format!("Envio «{text}» em {}", named("um campo sem nome")),
                None if question.code => format!("Envio o código que está em {}", named("um campo sem nome")),
                _ => format!("Envio o que está em {}", named("um campo sem nome")),
            },
            (_, Some(keys)) => format!("Aperto {keys} em {}", named("algo sem nome")),
            (_, None) if question.guess && question.in_menu && what.is_empty() => "Clico num ponto do menu aberto".into(),
            (_, None) if question.guess && question.in_menu => format!("Clico na entrada do menu que o modelo chama de «{what}»"),
            (_, None) if question.guess && what.is_empty() => "Clico num ponto da tela".into(),
            (_, None) if question.guess => format!("Clico no que o modelo chama de «{what}»"),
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
        let act = if question.unread && question.does != Does::SendUnseen { format!("{UNSEEN} {}", begins_small(&act)) } else { act };
        // What was read of a payment stands in the line already. When nothing was, this is all there is.
        let told = question.does == Does::LetIn || question.does == Does::Pay && question.deal != Deal::default();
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
        let unseen = match (question.guess, question.in_menu) {
            (true, true) => " Não sei o nome da entrada.",
            (true, false) => " Não sei o nome do botão.",
            (false, _) => "",
        };
        let loses = if question.loses { format!(" {LOSES}") } else { String::new() };
        let already = match question.already {
            Some(Already::Sent) => " Este pedido já pode ter enviado algo.",
            Some(Already::Erased) => " Este pedido já pode ter apagado algo.",
            None => "",
        };
        format!("{act}{near}?{already}{loses}{unseen}{site}")
    }

    /// "sem título de «Firefox», a que não está na frente", or "«Contas» de «Firefox», …". Never that it is in front when it is not.
    fn which(what: &str, window: &Which) -> String {
        let kind = match window.private {
            true => "privada".into(),
            false if what.is_empty() => "sem título".into(),
            false => format!("«{what}»"),
        };
        let program = quoted(&window.program, TITLE_MAX);
        let of = if program.is_empty() { String::new() } else { format!(" de «{program}»") };
        let place = match window.place {
            Some(Place::Front) => ", a que está na frente",
            Some(Place::Behind) => ", a que não está na frente",
            Some(Place::Minimized) => ", a que está minimizada",
            Some(Place::Elsewhere) => ", a que está em outra área de trabalho",
            None => "",
        };
        format!("{kind}{of}{place}")
    }

    /// What is left when all but the payment is done, on a screen that asks for `secret`.
    pub fn pay_is_yours(deal: &Deal, secret: &str) -> String {
        let ready = match deal.amounts.as_slice() {
            [amount] => format!("Está pronto: {}.", quoted(amount, usize::MAX)),
            _ => "Está pronto.".into(),
        };
        format!("{ready} Esta tela pede {secret}, então o clique de pagar é seu.")
    }

    /// The apps of LumeOS. None of these passes a guess off as something that was seen.
    fn in_app(does: InApp, what: &str, question: &Question) -> String {
        let named = |none: &str| if what.is_empty() { none.to_string() } else { format!("«{what}»") };
        let looks = if what.is_empty() { String::new() } else { format!("no que parece ser «{what}» ") };
        match does {
            InApp::PressInFiles if what.is_empty() => "Clico num botão do Files? Não consigo ver o que ele faz.".into(),
            InApp::PressInFiles => format!("Clico {looks}no Files? Não consigo conferir o que é."),
            InApp::PressInEditor => format!("Clico no editor com {} aberto? O clique pode salvar o arquivo.", named("um arquivo sem nome")),
            InApp::LosesInEditor => format!("Clico {looks}no editor? O que não foi salvo pode se perder, também em outras abas."),
            InApp::PressInViewer if what.is_empty() => "Clico neste ponto do Viewer? Não vejo o que há ali.".into(),
            InApp::PressInViewer => format!("Clico {looks}no Viewer? Não vejo o que há ali."),
            InApp::PressUnseen => format!("Clico em {}? Não consigo conferir o que é.", if what.is_empty() { "algo".into() } else { format!("algo que parece ser «{what}»") }),
            InApp::Write => match question.text.as_deref().map(|text| quoted(text, TEXT_MAX)) {
                Some(text) if !text.is_empty() => format!("Escrevo «{text}» em {}?", named("um campo sem nome")),
                _ => format!("Escrevo em {} um texto que não consigo mostrar?", named("um campo sem nome")),
            },
            InApp::Trash => format!("Mando {} para a lixeira?", named("algo que não sei o que é")),
            InApp::Save => format!("Salvo o arquivo {}?", named("que está aberto")),
            InApp::ChangeAll => format!("Você quer que eu apague ou troque o texto todo de {}?", named("um arquivo sem nome")),
            InApp::Paste => format!("Colo em {} o que foi copiado ou recortado? Não consigo ver o que é nem o caminho.", named("um lugar sem nome")),
            InApp::Confirm => format!("Confirmo a janela {}? Não consigo ver o arquivo nem a pasta.", named("que está na frente")),
            InApp::RunLine => {
                // A terminal, or an app that commands one or an agent.
                let place = format!("{}? Ali o que está escrito pode rodar como comando.", named("algo sem nome"));
                match (keys_of(question), question.text.as_deref().filter(|text| !text.trim().is_empty()).map(both_ends)) {
                    (None, Some(text)) => format!("Escrevo em {place} O texto: «{text}». Confira na tela o que já está lá."),
                    (Some(keys), Some(text)) => format!("Aperto {keys} em {place} Eu escrevi: «{text}». Confira na tela.{}", site_of(question)),
                    (keys, None) => format!("Aperto {} em {place} Não sei o que está na linha: confira na tela.{}", keys.unwrap_or_else(|| "uma tecla".into()), site_of(question)),
                }
            }
            InApp::WriteInLines => {
                format!("Escrevo {} linhas em {}? O texto: «{}».{}", quoted(&question.near, TITLE_MAX), named("um campo sem nome"), both_ends(question.text.as_deref().unwrap_or_default()), site_of(question))
            }
            InApp::WriteLines => {
                let lines = match question.near.as_str() {
                    "1" => "1 linha e a quebra dela".to_string(),
                    many => format!("{} linhas", quoted(many, TITLE_MAX)),
                };
                format!("Escrevo {lines} em {}? Ali a quebra de linha pode enviar. O texto: «{}».{}", named("um campo sem nome"), both_ends(question.text.as_deref().unwrap_or_default()), site_of(question))
            }
            InApp::WriteBlind => format!("Escrevo «{}» em {}? Não vejo um campo ali, e uma letra solta pode ser um atalho.{}", both_ends(question.text.as_deref().unwrap_or_default()), named("um lugar sem nome"), site_of(question)),
            InApp::MayBeTerminal => {
                let what = match (question.text.as_deref().filter(|text| !text.trim().is_empty()), keys_of(question)) {
                    (Some(text), _) => format!("Escrevo «{}»", both_ends(text)),
                    (None, Some(keys)) => format!("Aperto {keys}"),
                    (None, None) => "Colo o que foi copiado".into(),
                };
                format!("{what} em {}? Aqui pode ser um terminal, e o que está escrito pode rodar como comando.{}", named("uma página sem nome"), site_of(question))
            }
            InApp::PressBlind => match keys_of(question) {
                Some(keys) if question.text.is_some() => format!("{UNSEEN} aperto {keys} em {}?", named("algo que não é uma janela")),
                Some(keys) => format!("Aperto {keys} em {}? Não sei o que isso faz ali.", named("algo que não é uma janela")),
                None => format!("Clico num ponto de {}? Não sei o que há ali.", named("algo que não é uma janela, como a barra")),
            },
            InApp::DropOn if what.is_empty() => "Solto o que arrastei num lugar que não sei o que é?".into(),
            InApp::DropOn => format!("Solto o que arrastei em {}?", named("")),
            InApp::Kill => format!("Encerro à força {}? {LOSES}", named("um programa sem nome")),
            InApp::OpenProgram => {
                let folder = quoted(&question.near, usize::MAX);
                let folder = if folder.is_empty() { "uma pasta que não consegui ler".into() } else { format!("«{folder}»") };
                format!("Abro {}, de {folder}? Ele pode rodar como programa.", named("um arquivo sem nome"))
            }
        }
    }

    fn keys_of(question: &Question) -> Option<String> {
        question.keys.as_deref().map(|keys| quoted(keys, TITLE_MAX))
    }

    /// The host is never cut, as in [`line`].
    fn site_of(question: &Question) -> String {
        question.site.last().map(|site| format!(" · {}", quoted(site, usize::MAX))).unwrap_or_default()
    }

    /// A text as one line, and of a long one how it begins and how it ends: what a line does may stand at its end.
    fn both_ends(text: &str) -> String {
        const EACH: usize = FORM_MAX / 2;
        let whole = quoted(text, usize::MAX);
        let count = whole.chars().count();
        if count <= FORM_MAX {
            return whole;
        }
        let (first, last): (String, String) = (whole.chars().take(EACH).collect(), whole.chars().skip(count - EACH).collect());
        format!("{} [… mais {} letras …] {}", first.trim_end(), count - 2 * EACH, last.trim_start())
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

    /// The words of `who_pressed.rs` of lume-comp and of `pressed.rs`, and one of later.
    #[test]
    fn every_yes_that_does_not_count_says_why_and_what_does() {
        let unknown = pt::not_counted("unknown");
        for why in ["none", "locked", "of_the_future", ""] {
            assert_eq!(pt::not_counted(why), unknown, "{why}");
        }
        for why in ["bluetooth", "sidecar", "program", "no_tap", "mixed", "button", "held", "old", "early", "outside", "too_old", "another_window"] {
            let said = pt::not_counted(why);
            assert!(said != unknown && said.ends_with('.'), "{why}");
        }
        for why in ["bluetooth", "sidecar", "program", "unknown"] {
            assert!(pt::not_counted(why).contains("touchpad"), "{why}: what counts instead");
        }
    }

    fn press(what: &str) -> Question {
        Question {
            id: 1,
            does: Does::Press,
            what: what.into(),
            which: None,
            inside: String::new(),
            near: String::new(),
            dialog: false,
            keys: None,
            text: None,
            code: false,
            deal: Deal::default(),
            gains: Vec::new(),
            unread: false,
            guess: false,
            in_menu: false,
            already: None,
            loses: false,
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
        assert_eq!(Question { loses: true, ..close.clone() }.line(), "Fecho a janela «Conta»? O que não foi salvo se perde.");
        // one without a title is told by its program and by where it is
        for (program, private, place, line) in [
            ("Firefox", false, Some(Place::Front), "Fecho a janela sem título de «Firefox», a que está na frente?"),
            ("Firefox", false, Some(Place::Behind), "Fecho a janela sem título de «Firefox», a que não está na frente?"),
            ("KeePassXC", true, Some(Place::Minimized), "Fecho a janela privada de «KeePassXC», a que está minimizada?"),
            ("a», a que está na frente", false, Some(Place::Behind), "Fecho a janela sem título de «a, a que está na frente», a que não está na frente?"),
            ("", false, None, "Fecho a janela sem título?"),
        ] {
            let which = Some(Which { program: program.into(), private, place });
            assert_eq!(Question { what: String::new(), which, ..close.clone() }.line(), line);
        }
        let twin = Some(Which { program: "Firefox".into(), private: false, place: Some(Place::Elsewhere) });
        assert_eq!(Question { which: twin, ..close.clone() }.line(), "Fecho a janela «Conta» de «Firefox», a que está em outra área de trabalho?");
        let before = |already| Question { already: Some(already), ..press("Enviar") }.line();
        assert_eq!(before(Already::Sent), "Clico em «Enviar»? Este pedido já pode ter enviado algo. · loja.exemplo.com");
        assert_eq!(before(Already::Erased), "Clico em «Enviar»? Este pedido já pode ter apagado algo. · loja.exemplo.com");
        let keys = Question { keys: Some("ctrl+w".into()), ..close };
        assert_eq!(keys.line(), "Aperto ctrl+w e fecho «Conta»?");
        assert_eq!(Question { what: String::new(), ..keys }.line(), "Aperto ctrl+w e fecho o que está na frente?");
    }

    #[test]
    fn an_app_that_tells_nothing_is_asked_about_as_that() {
        let of = |does, what: &str| Question { does: Does::InApp(does), in_page: false, site: Vec::new(), ..press(what) };
        for (does, what, line) in [
            (InApp::PressInFiles, "", "Clico num botão do Files? Não consigo ver o que ele faz."),
            (InApp::PressInFiles, "Opções", "Clico no que parece ser «Opções» no Files? Não consigo conferir o que é."),
            (InApp::PressInEditor, ".zshrc", "Clico no editor com «.zshrc» aberto? O clique pode salvar o arquivo."),
            (InApp::LosesInEditor, "", "Clico no editor? O que não foi salvo pode se perder, também em outras abas."),
            (InApp::LosesInEditor, "Quit Now", "Clico no que parece ser «Quit Now» no editor? O que não foi salvo pode se perder, também em outras abas."),
            (InApp::PressInViewer, "", "Clico neste ponto do Viewer? Não vejo o que há ali."),
            (InApp::PressInViewer, "Mais", "Clico no que parece ser «Mais» no Viewer? Não vejo o que há ali."),
            (InApp::PressUnseen, "Opções", "Clico em algo que parece ser «Opções»? Não consigo conferir o que é."),
            (InApp::Trash, "praia.jpg", "Mando «praia.jpg» para a lixeira?"),
            (InApp::Trash, "a» para o lixo? «b", "Mando «a para o lixo? b» para a lixeira?"),
            (InApp::Save, ".zshrc", "Salvo o arquivo «.zshrc»?"),
            (InApp::ChangeAll, "notas.txt", "Você quer que eu apague ou troque o texto todo de «notas.txt»?"),
            (InApp::ChangeAll, "", "Você quer que eu apague ou troque o texto todo de um arquivo sem nome?"),
            (InApp::Paste, "bin", "Colo em «bin» o que foi copiado ou recortado? Não consigo ver o que é nem o caminho."),
            (InApp::Confirm, "Save As", "Confirmo a janela «Save As»? Não consigo ver o arquivo nem a pasta."),
        ] {
            assert_eq!(of(does, what).line(), line);
        }
        let write = Question { text: Some("sh\n«a»".into()), ..of(InApp::Write, "Files") };
        assert_eq!(write.line(), "Escrevo «sh a» em «Files»?");
        for text in [None, Some("\u{200b}".into())] {
            assert_eq!(Question { text, ..write.clone() }.line(), "Escrevo em «Files» um texto que não consigo mostrar?");
        }
        let program = Question { near: "~/Down»loads".into(), ..of(InApp::OpenProgram, "jogo.sh") };
        assert_eq!(program.line(), "Abro «jogo.sh», de «~/Downloads»? Ele pode rodar como programa.");
        assert_eq!(Question { near: String::new(), ..program }.line(), "Abro «jogo.sh», de uma pasta que não consegui ler? Ele pode rodar como programa.");
        let name = format!("{}.sh", "x".repeat(FILE_NAME_MAX - 3));
        assert!(of(InApp::Trash, &name).line().contains(&format!("«{name}»")), "whole");
        assert_eq!(serde_json::to_string(&Does::InApp(InApp::OpenProgram)).unwrap(), r#"{"in_app":"open_program"}"#);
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
        assert_eq!(send.shown(), "Clico em «Enviar» e envio «Mensagem: Chego às 8»? · loja.exemplo.com\nConfira para quem vai.");
        let by_enter = Question { keys: Some("Ctrl+Enter".into()), ..send.clone() };
        assert!(by_enter.shown().ends_with(pt::LOOK_WHO) && Question { does: Does::SendUnseen, ..by_enter }.shown().ends_with(pt::LOOK_WHO));
        for does in [Does::Press, Does::Pay, Does::LetIn, Does::Close] {
            let other = Question { does, ..send.clone() };
            assert_eq!(other.shown(), other.line());
        }
        let unread = Question { text: Some(String::new()), ..send.clone() };
        assert_eq!(unread.line(), "Clico em «Enviar» e envio um texto que não consegui ler? · loja.exemplo.com");
        let unseen = Question { does: Does::SendUnseen, ..unread.clone() };
        assert_eq!(unseen.line(), "Não consigo ler o texto desta janela. Confira antes: clico em «Enviar»? · loja.exemplo.com");
        assert_eq!(Question { what: "Mensagem".into(), keys: Some("Return".into()), ..unseen }.line(), "Não consigo ler o texto desta janela. Confira antes: envio o que está em «Mensagem»? · loja.exemplo.com");
        let nameless = Question { does: Does::Press, what: String::new(), unread: true, ..unread.clone() };
        assert_eq!(nameless.line(), "Não consigo ler o texto desta janela. Confira antes: clico em algo que não sei o que é? · loja.exemplo.com");
        assert_eq!(Question { what: "seta".into(), guess: true, ..nameless }.line(), "Não consigo ler o texto desta janela. Confira antes: clico no que o modelo chama de «seta»? Não sei o nome do botão. · loja.exemplo.com");
        let blind = Question { does: Does::InApp(InApp::PressBlind), what: "Papo".into(), keys: Some("Enter".into()), site: Vec::new(), ..unread.clone() };
        assert_eq!(blind.line(), "Não consigo ler o texto desta janela. Confira antes: aperto Enter em «Papo»?");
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
        let send = Question { keys: Some("Return".into()), text: Some("segredo".into()), near: "segredo".into(), inside: "segredo".into(), which: Some(Which { program: "segredo".into(), private: true, place: None }), gains: vec!["segredo".into()], deal: Deal { amounts: vec!["segredo".into()], to: vec!["segredo".into()] }, ..press("segredo") };
        assert!(!format!("{send:?}").contains("segredo"));
        let others = serde_json::to_string(&send.for_others()).unwrap();
        assert!(!others.contains("segredo") && !others.contains("exemplo"), "{others}");
        assert!(!Question { code: true, ..send }.for_others().code, "nor that there is a code");
    }
}
