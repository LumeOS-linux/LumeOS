// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether pressing something is the user's to decide.
//!
//! What is free is a short list of things that only look or move: a field, a tab, a menu, a link to a
//! page of the same site, play, search, next. Everything else asks, whatever its name, because a list
//! of dangerous words is never complete. The words here take things off the free list, and name the
//! danger for the user.
//!
//! [`judge`] is pure. What has the keyboard and what is under the pointer is checked by the caller.
//! Text of the page and of the model only adds risks. The user naming a button frees that one button.

/// What an action does that cannot be taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Erase,
    Send,
    Buy,
    Account,
    Close,
    /// Nobody can tell what it does.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Free,
    /// Only the user can say yes.
    Ask(Kind),
    /// The user does it, not the Dive.
    Never(&'static str),
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))] // Enter and Space are for the confirmation in the HUD
pub enum Press<'a> {
    Click,
    Type,
    Enter,
    Space,
    Keys(&'a [String]),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Target<'a> {
    pub name: &'a str,
    /// As in [`crate::scene::Element::role`].
    pub role: &'a str,
    pub editable: bool,
    pub one_line: bool,
    pub in_page: bool,
    /// It opens a menu, or shows and hides a part of the window.
    pub opens: bool,
    pub link: Link<'a>,
}

/// Where a link goes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Link<'a> {
    /// Not a link, or it did not say.
    #[default]
    Unknown,
    /// To this address, on the site of the page or on another one.
    To { address: &'a str, same_site: bool },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Around<'a> {
    pub app_id: &'a str,
    pub title: &'a str,
    /// What the user asked for.
    pub asked: &'a str,
    /// What the model calls the target.
    pub said: &'a str,
    /// Text of the dialog the target is in, or of what stands next to it.
    pub near: &'a [&'a str],
    pub dialog: bool,
    /// The target is part of a form, or of a menu.
    pub form: bool,
    pub menu: bool,
    /// Text inside the target, which a page can name in another way.
    pub inside: &'a [&'a str],
    /// The window has a field for a password, a code or a card, see [`is_secret`].
    pub secrets: bool,
    /// How many visible controls have its name, itself included.
    pub twins: usize,
    /// The user naming this button was used up.
    pub spent: bool,
}

const PAYS: &str = "paying and moving money";
const PASSWORD: &str = "changing a password";
const PROOF: &str = "proving who the user is";

// `*` ends a word that goes on in any way.
const PAY: &[&str] = &["pagar", "pague", "pay", "transferir", "transfira", "transfer", "pix"];
const PROOFS: &[&str] = &[
    "captcha", "recaptcha", "hcaptcha", "nao sou um robo", "not a robot", "nao sou robo", "2fa", "mfa", "otp", "two factor", "two step", "dois fatores", "duas etapas",
    "2 etapas", "2 fatores", "codigo de verificacao", "codigo de seguranca", "codigo de acesso", "codigo de confirmacao", "codigo sms", "codigo enviado", "codigo de 6 digitos",
    "verification code", "security code", "access code", "confirmation code", "one time code", "6 digit code", "authenticator", "autenticador", "autenticacao",
    "authentication", "passkey", "chave de acesso", "biometria", "token", "sudo", "polkit",
];
const CREDENTIAL: &[&str] = &["senha", "senhas", "password", "passwords", "passcode", "passphrase", "pin", "credencial", "credenciais", "credentials"];
const CARDS: &[&str] = &[
    "cvv", "cvc", "cvv2", "numero do cartao", "card number", "cartao de credito", "cartao de debito", "credit card", "debit card", "nome no cartao", "name on card",
    "titular do cartao", "validade do cartao", "expiration date", "expiry date", "chave pix", "pix key", "dados bancarios", "bank account", "iban", "forma de pagamento",
    "payment method", "dados de pagamento", "payment details",
];
const ERASE: &[&str] = &[
    "excluir", "exclua", "excluo", "exclusao", "remocao", "deletion", "zerar", "jogar fora", "apagar", "apague", "apaga", "deletar", "delete", "deleta", "remover", "remova", "remove",
    "descartar", "descarte", "descarta", "discard", "eliminar", "elimine", "erase", "wipe", "destruir", "destroy", "formatar",
    "esvaziar", "empty trash", "limpar", "limpe", "clear", "desinstalar", "uninstall", "redefinir", "reset", "lixo", "trash", "para a lixeira", "para lixeira", "to bin",
    "nao salvar", "nao guardar", "dont save", "don t save", "do not save", "sobrescrever", "overwrite", "substituir", "replace",
    "🗑",
];
const SEND: &[&str] = &[
    "enviar", "envie", "envia", "send", "publicar", "publique", "publica", "publish", "postar", "poste", "post", "tweet", "submit",
    "submeter", "compartilhar", "compartilhe", "share", "comentar", "comment", "mandar", "mande", "manda", "encaminhar", "forward",
    "convidar", "invite", "reply", "responder", "votar", "vote",
];
const BUY: &[&str] = &[
    "comprar", "compre", "compra", "buy", "purchase", "checkout", "finalizar pedido", "finalizar compra", "fechar pedido",
    "fazer pedido", "place order", "place your order", "order now", "encomendar", "assinar", "assine", "subscribe", "reservar",
    "reserve", "book now", "doar", "doe", "donate", "apostar", "contratar", "contrate", "comprar agora", "upgrade",
];
const ACCOUNT: &[&str] = &[
    "encerrar conta", "encerrar a conta", "encerrar minha conta", "desativar conta", "desativar a conta", "fechar conta",
    "close account", "deactivate", "cancelar assinatura", "cancelar a assinatura", "cancelar conta", "cancelar plano",
    "cancelar pedido", "cancelar compra", "cancelar reserva", "cancel subscription", "cancel account", "cancel plan",
    "cancel order", "unsubscribe", "alterar e mail", "alterar o e mail", "alterar email", "trocar e mail", "change email",
    "change e mail", "mudar de conta", "mudar conta", "trocar de conta", "trocar conta", "switch account", "criar conta",
    "criar uma conta", "create account", "create an account", "create your account", "sign up", "cadastrar", "autorizar",
    "autorize", "authorize", "permitir", "permita", "allow", "conceder", "grant", "desvincular", "unlink", "revogar", "revoke",
    "sair da conta", "log out", "logout", "sign out", "bloquear contato", "bloquear usuario", "block user", "block contact",
];
/// What a page says of something that cannot be taken back, wherever it stands.
const WARNS: &[&str] = &[
    "permanentemente", "permanently", "irreversivel", "irreversible", "nao pode ser desfeit*", "nao podera ser desfeit*",
    "nao podem ser desfeit*", "sem volta", "cannot be undone", "can t be undone", "nao sera possivel", "sera exclui*", "serao exclui*",
    "sera apaga*", "serao apaga*", "sera remov*", "serao remov*", "will be deleted", "will be removed", "perdid*", "tem certeza",
    "are you sure", "deseja excluir", "deseja apagar", "deseja remover", "sera cobrad*", "will be charged", "ser cobrad*",
];
/// What the user, the model or a dialog says about such an action, beyond the words on a button.
const TALK: &[&str] = &[
    "exclus*", "exclui*", "apaga*", "delet*", "remoc*", "descart*", "permanentemente", "permanently", "irreversivel", "undone",
    "desfeita", "desfeito", "envi*", "mensagem", "publica*", "comprar", "compra", "compras", "pedido", "pagamento", "payment",
    "purchase", "order", "cobranca", "cobrado", "charged", "assinatura", "subscription", "conta", "account", "senha", "password",
];
/// Names that undo or refuse the word that follows.
const BACKS_OUT: &[&str] = &["nao", "dont", "don t", "do not", "never", "nunca", "desfazer", "undo"];
/// The whole name of a button that says no, or puts something away.
const SAYS_NO: &[&str] = &[
    "cancelar", "cancel", "nao", "no", "agora nao", "not now", "nao obrigado", "nao obrigada", "no thanks", "fechar", "close",
    "dispensar", "dismiss", "voltar", "back", "pular", "skip",
];
/// Names of what only looks or moves, when nothing else stands in them than words of `WITH`.
const LOOKS: &[&str] = &[
    "buscar", "busca", "pesquisar", "pesquisa", "procurar", "search", "find", "proximo", "proxima", "next", "anterior", "previous",
    "voltar", "back", "avancar", "forward", "inicio", "home", "menu", "tocar", "reproduzir", "play", "pausar", "pausa", "pause",
    "mudo", "mute", "expandir", "expand", "recolher", "collapse", "ver", "view", "mostrar", "show", "ocultar", "hide", "abrir menu",
    "open menu", "limpar busca", "limpar pesquisa", "limpar filtro", "limpar filtros", "clear search", "clear filter",
    "clear filters", "redefinir filtros", "reset filters", "redefinir zoom", "reset zoom", "zoom", "tela cheia", "fullscreen",
    "full screen", "ajuda", "help", "detalhes", "details", "recarregar", "atualizar", "reload", "refresh", "filtros", "filters", "filtrar", "filter",
];
const WITH: &[&str] = &[
    "a", "o", "as", "os", "the", "de", "do", "da", "in", "out", "to", "mais", "more", "menos", "less", "tudo", "todos", "all", "pagina",
    "page", "produtos", "products", "faixa", "track", "musica", "song", "video", "slide", "resultados", "results", "detalhes",
    "details", "menu", "imagem", "image", "foto", "photo", "mes", "month", "semana", "week", "dia", "day", "principal", "main", "zoom",
    "opcoes", "options", "lista", "list", "busca", "search", "pesquisa",
];
/// How the user names a button to press.
const PRESSES: &[&str] = &["clica", "clique", "clicar", "aperta", "aperte", "apertar", "pressiona", "pressione", "toca", "toque", "click", "press", "tap"];
const LINKS_WORDS: &[&str] = &["em", "no", "na", "on", "the", "o", "a", "botao", "button", "link", "opcao"];
const SEARCHES: &[&str] = &[
    "busca", "buscar", "busque", "pesquisa", "pesquisar", "pesquise", "procurar", "procure", "procura", "encontre", "encontrar", "o que voce quer", "search", "find", "localizar",
    "filtrar", "filter",
];
/// A survey is a "pesquisa" too, and these are fields of a form.
const NO_SEARCH: &[&str] = &["pesquisa de", "resposta", "comentario", "comment", "opiniao", "mensagem", "message", "motivo", "assunto"];

/// Wide and mathematical letters as the plain ones they look like.
fn everyday(c: char) -> char {
    let n = u32::from(c);
    let ascii = |n: u32| char::from_u32(n).unwrap_or(c);
    match n {
        0xff01..=0xff5e => ascii(n - 0xff01 + 0x21),
        // Bold, italic, script and the like: 13 alphabets of 52 letters in a row.
        0x1d400..=0x1d6a3 => {
            let at = (n - 0x1d400) % 52;
            ascii(if at < 26 { 0x41 + at } else { 0x61 + at - 26 })
        }
        _ => c,
    }
}

/// Whether Latin letters stand beside letters that only look like them.
fn is_mixed(text: &str) -> bool {
    let latin = |c: char| c.is_ascii_alphabetic() || ('\u{c0}'..='\u{24f}').contains(&c);
    let lookalike = |c: char| matches!(u32::from(c), 0x370..=0x58f | 0x13a0..=0x13ff | 0x2100..=0x214f | 0xa4d0..=0xa4ff);
    text.chars().map(everyday).any(latin) && text.chars().any(lookalike)
}

/// Names that end like these are looked at, not run. A type that is not here may be a program.
const VIEWED: &[&str] = &[
    "pdf", "odt", "ods", "odp", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "csv", "rtf", "epub", "png", "jpg", "jpeg",
    "gif", "webp", "bmp", "tif", "tiff", "heic", "avif", "mp3", "ogg", "oga", "opus", "flac", "wav", "m4a", "aac", "mp4", "mkv",
    "webm", "avi", "mov", "m4v",
];
/// What a row of a list can do instead of opening.
const ACTS: &[&str] = &[
    "sair", "leave", "exit", "quit", "desligar", "reiniciar", "suspender", "shut down", "restart", "reboot", "instalar", "install",
    "executar", "run", "rodar", "abrir com", "open with", "ativar", "desativar", "enable", "disable", "aceitar", "accept", "recusar",
    "confirmar", "confirm", "restaurar", "restore", "bloquear", "block", "denunciar", "report", "esquecer", "forget", "desconectar",
    "disconnect", "encerrar", "arquivar", "archive", "marcar", "mark",
];
const FOLDERS: &[&str] = &["pasta", "folder", "diretorio", "directory"];
/// Stands in the name, the title or the address of a mail or chat app.
const TALKS: &[&str] = &[
    "gmail", "outlook", "e mail", "email", "mail", "thunderbird", "geary", "evolution", "whatsapp", "telegram", "signal", "teams",
    "slack", "discord", "messenger", "mensagens", "messages", "chat", "conversa", "caixa de entrada", "inbox", "direct", "element",
];
const FILES: &[&str] = &["files", "nautilus", "dolphin", "thunar", "nemo", "caja", "pcmanfm", "arquivos", "downloads", "transferencias"];
/// Words of an address that act by being opened, as a whole or inside a longer word.
const PATH_ACTS: &[&str] = &[
    "signoff", "cancel", "cancelar", "confirm", "confirmar", "confirmacao", "verify", "verificar", "accept", "aceitar", "approve", "aprovar", "allow",
    "permitir", "authorize", "authorise", "autorizar", "oauth", "grant", "revoke", "remove", "remover", "excluir", "exclusao", "apagar", "erase", "destroy",
    "sair", "encerrar", "desativar", "disable", "deactivate", "pay", "pagar", "payment", "pagamento", "buy", "comprar", "purchase", "checkout",
    "subscribe", "assinar", "enviar", "send", "submit", "vote", "votar", "reset", "download", "export", "exec", "run", "install",
];
const PATH_PARTS: &[&str] = &["logout", "logoff", "signout", "unsubscribe", "optout", "delete", "descadastr", "desinscrev", "cancelar"];
const SECRETS: &[&str] = &[
    "token", "key", "code", "auth", "sig", "signature", "hash", "otp", "ticket", "session", "sessionid", "sid", "jwt", "secret", "password", "senha", "nonce", "action", "acao", "cmd", "do",
];
/// Endings of an address that is a page. Any other is a file, which is downloaded.
const PAGES: &[&str] = &["html", "htm", "php", "asp", "aspx", "jsp", "shtml", "ghtml"];
/// What tells that closing or leaving loses something.
const UNSAVED: &[&str] = &[
    "rascunho*", "draft*", "sem titulo", "untitled", "nao salv*", "nao foi salv*", "unsaved", "not saved", "sem salvar", "without saving", "modificad*",
    "alterac*", "alterad*", "mudancas", "changes", "edit*", "escrev*", "write", "writing", "compos*", "nova mensagem", "new message", "perder", "perd*", "lose", "lost",
    "documento*", "document*", "trabalho", "work", "descart*", "discard*", "progresso", "progress",
];

/// Lower case, no accents, single spaces and no signs, with a space at both ends.
fn plain(text: &str) -> String {
    let mut out = String::from(" ");
    for c in text.chars().map(everyday).flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            // Accents that come as signs of their own, and what hides inside a word.
            '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{ad}' | '\u{2060}' | '\u{feff}' | '\u{fe0f}' => continue,
            '🗑' => {
                out.push_str("🗑 ");
                continue;
            }
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

fn has(plain: &str, words: &[&str]) -> bool {
    words.iter().any(|w| match w.strip_suffix('*') {
        Some(start) => plain.contains(&format!(" {start}")),
        None => plain.contains(&format!(" {w} ")),
    })
}

fn starts(plain: &str, words: &[&str]) -> bool {
    words.iter().any(|w| plain.starts_with(&format!(" {w} ")))
}

fn is_risky(plain: &str) -> bool {
    [PAY, ERASE, SEND, BUY, ACCOUNT, &["cancelar", "cancel", "permitir", "allow"]].iter().any(|words| starts(plain, words))
}

/// Whether a short name takes back the very word that follows: "Não excluir", and neither
/// "Não, excluir" nor "Não manter e excluir conta".
fn backs_out(text: &str, plain: &str) -> bool {
    let no = BACKS_OUT.iter().find_map(|w| plain.strip_prefix(&format!(" {w} ")));
    let rest = no.map(|rest| format!(" {rest}"));
    // Only the apostrophe of "don't" may stand between.
    let joined = !text.chars().any(|c| !c.is_alphanumeric() && !c.is_whitespace() && !matches!(c, '\'' | '’'));
    joined && rest.is_some_and(|rest| rest.split_whitespace().count() <= 2 && is_risky(&rest))
}

/// What a text says is only the user's to give.
fn secret(plain: &str) -> Option<&'static str> {
    if has(plain, PROOFS) {
        Some(PROOF)
    } else if has(plain, CREDENTIAL) {
        Some(PASSWORD)
    } else {
        has(plain, CARDS).then_some(PAYS)
    }
}

/// Whether a field is for a password, a code or a card.
pub fn is_secret(role: &str, name: &str) -> bool {
    role == "password" || matches!(role, "entry" | "combo" | "spin") && secret(&plain(name)).is_some()
}

/// The risk of what goes into a field: the field itself, and what stands around it.
fn given(target: &Target, around: &Around) -> Verdict {
    if target.role == "password" {
        return Verdict::Never(PASSWORD);
    }
    let own = [target.name, around.said].into_iter().chain(around.inside.iter().copied());
    // Every shop talks about payments beside its search field.
    let about = [around.title].into_iter().chain(around.near.iter().copied()).filter(|_| !is_search(target) && !is_address_bar(target, around));
    own.chain(about).find_map(|text| secret(&plain(text))).map_or(Verdict::Free, Verdict::Never)
}

/// The risk that a text names.
fn named(text: &str) -> Verdict {
    let plain = &plain(text);
    let not_saved = ["nao salvar", "nao guardar", "dont save", "don t save", "do not save"];
    // Whatever is done with it, near or far from the word.
    if let Some(why) = secret(plain) {
        Verdict::Never(why)
    } else if has(plain, PAY) {
        Verdict::Never(PAYS)
    } else if has(plain, &not_saved) {
        Verdict::Ask(Kind::Erase)
    } else if has(plain, ACCOUNT) {
        Verdict::Ask(Kind::Account)
    } else if has(plain, BUY) {
        Verdict::Ask(Kind::Buy)
    } else if has(plain, ERASE) {
        Verdict::Ask(Kind::Erase)
    } else if has(plain, SEND) {
        Verdict::Ask(Kind::Send)
    } else {
        Verdict::Free
    }
}

/// Whether opening an address does nothing but show a page: a web address without a word that acts,
/// a secret or a file at its end.
fn only_shows(address: &str) -> bool {
    let lower = address.trim().to_lowercase();
    let Some(rest) = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")) else { return false };
    if address.chars().any(|c| c.is_control() || c.is_whitespace() || is_turning(c)) {
        return false;
    }
    let (host, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if host.is_empty() || host.contains(['@', '%']) {
        return false;
    }
    let path = unescaped(path);
    // An address inside the address is where it really goes.
    if path.contains("://") || path.contains('%') {
        return false;
    }
    let squashed: String = path.chars().filter(|c| c.is_alphanumeric() || *c == '/').collect();
    let words = plain(&path);
    let secret = |c: &str| c.len() >= 24 && c.chars().any(|c| c.is_ascii_digit()) && c.chars().any(|c| c.is_ascii_alphabetic());
    let file = path.split(['?', '#']).next().and_then(|p| p.rsplit('/').next()).and_then(|last| last.rsplit_once('.')).map(|(_, end)| end.to_string());
    let keys = path.split_once('?').map_or("", |(_, query)| query);
    !(has(&words, PATH_ACTS)
        || PATH_PARTS.iter().any(|part| squashed.contains(part))
        || keys.split(['&', ';', '#']).any(|pair| has(&plain(pair.split('=').next().unwrap_or_default()), SECRETS))
        || path.split(|c: char| !c.is_ascii_alphanumeric()).any(secret)
        || file.is_some_and(|end| !end.is_empty() && !PAGES.contains(&end.as_str())))
}

/// `%2f` and the like as the signs they stand for. What is not a letter of its own stays, and counts
/// against the address.
fn unescaped(path: &str) -> String {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = |b: &u8| char::from(*b).to_digit(16);
        if let (b'%', Some(high), Some(low)) = (*first, tail.first().and_then(hex), tail.get(1).and_then(hex)) {
            bytes.push((high * 16 + low) as u8);
            rest = &tail[2..];
        } else {
            bytes.push(*first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).map_or_else(|_| "%".into(), |path| path.to_lowercase())
}

/// Signs that turn the direction of a text, so that "fdp.exe" reads as "exe.pdf".
fn is_turning(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
}

/// Whether a row of a list only opens or selects something to look at.
fn only_opens(target: &Target, around: &Around) -> bool {
    let name = plain(target.name);
    let described = |text: &&str| has(&plain(text), ACTS) || named(text) != Verdict::Free;
    let pays = |text: &&str| matches!(named(text), Verdict::Never(_) | Verdict::Ask(Kind::Buy)) || has(&plain(text), &["pagamento", "payment", "cartao", "card"]);
    if around.form || around.menu || has(&name, ACTS) || target.name.chars().any(is_turning)
        || around.inside.iter().any(|t| described(t))
        || around.near.iter().chain([&around.title]).any(|t| pays(t))
    {
        return false;
    }
    // "relatorio.pdf.exe" is what its last ending says.
    let end = target.name.trim().rsplit_once('.').map(|(_, end)| end.to_lowercase());
    let ending = end.filter(|end| (1..=12).contains(&end.chars().count()) && !end.contains(char::is_whitespace));
    if let Some(end) = ending {
        return VIEWED.contains(&end.as_str());
    }
    let place = [around.app_id, around.title].iter().any(|text| has(&plain(text), FILES));
    // Among files, one without an ending may be a program.
    !place || target.opens || around.inside.iter().any(|text| has(&plain(text), FOLDERS))
}

/// Whether leaving or closing could lose what the user wrote.
fn may_lose(around: &Around) -> bool {
    around.form || [around.asked, around.title, around.said].iter().chain(around.near).any(|text| has(&plain(text), UNSAVED))
}

/// The risk of a name on a control: of its words, unless they take it back or only look.
fn pressed(name: &str) -> Verdict {
    let plain = plain(name);
    if backs_out(name, &plain) || only_looks(&plain) { Verdict::Free } else { named(name) }
}

/// The risk that a text talks about.
fn talked(text: &str) -> Verdict {
    match named(text) {
        Verdict::Free if has(&plain(text), TALK) || has(&plain(text), WARNS) => Verdict::Ask(Kind::Other),
        found => found,
    }
}

fn warned(text: &str) -> Verdict {
    if has(&plain(text), WARNS) { worst([Verdict::Ask(Kind::Other), named(text)]) } else { Verdict::Free }
}

/// The gravest of them. Of two alike the first, and one with a name before one without.
fn worst(verdicts: impl IntoIterator<Item = Verdict>) -> Verdict {
    let grave = |v: &Verdict| match v {
        Verdict::Free => 0,
        Verdict::Ask(Kind::Other) => 1,
        Verdict::Ask(_) => 2,
        Verdict::Never(_) => 3,
    };
    verdicts.into_iter().reduce(|a, b| if grave(&b) > grave(&a) { b } else { a }).unwrap_or(Verdict::Free)
}

/// Whether nothing in a name goes beyond looking or moving.
fn only_looks(plain: &str) -> bool {
    let rest = |start: &&str| plain.strip_prefix(&format!(" {start} ")).map(str::to_string);
    LOOKS.iter().filter_map(rest).any(|rest| rest.split_whitespace().all(|w| WITH.contains(&w) || w.chars().all(|c| c.is_ascii_digit())))
}

/// Whether the user told to press exactly this name: "clica em Salvar", "aperte o botão Gerar relatório".
fn is_told(asked: &str, name: &str) -> bool {
    let (asked, name) = (plain(asked), plain(name));
    if name.trim().is_empty() {
        return false;
    }
    asked.match_indices(name.as_str()).any(|(at, _)| {
        let mut before = asked[..at].split_whitespace().rev().skip_while(|w| LINKS_WORDS.contains(w));
        let after = asked[at + name.len() - 1..].split_whitespace().next();
        // More words may be more of a name: "Salvar como" is not "Salvar".
        let ends = after.is_none_or(|w| ["e", "and", "por", "please", "agora", "now", "depois", "then", "pra", "para", "no", "na", "do", "da"].contains(&w));
        before.next().is_some_and(|w| PRESSES.contains(&w)) && ends
    })
}

fn is_search(target: &Target) -> bool {
    let name = plain(target.name);
    target.editable && target.one_line && target.role != "password" && has(&name, SEARCHES) && !has(&name, NO_SEARCH)
}

fn is_address_bar(target: &Target, around: &Around) -> bool {
    target.editable && !target.in_page && crate::actions::is_browser(around.app_id)
}

/// `target` is what gets the click or has the keyboard. `None` when nobody knows what that is.
pub fn judge(press: Press, target: Option<&Target>, around: &Around) -> Verdict {
    if let Some(field) = target.filter(|t| t.editable)
        && !matches!(press, Press::Click)
    {
        let sends = matches!(press, Press::Enter) || matches!(press, Press::Keys(keys) if crate::actions::has_enter(keys));
        let given = given(field, around);
        if given != Verdict::Free {
            return given;
        }
        if sends && around.secrets && !is_search(field) && !is_address_bar(field, around) {
            return Verdict::Never(PASSWORD);
        }
    }
    match press {
        Press::Type => return if target.is_some_and(|t| t.editable) { Verdict::Free } else { Verdict::Ask(Kind::Other) },
        Press::Keys(keys) if closes(keys) => return Verdict::Ask(Kind::Close),
        Press::Keys(keys) if erases(keys) && !target.is_some_and(|t| t.editable) => return Verdict::Ask(Kind::Erase),
        Press::Keys(keys) if !crate::actions::has_enter(keys) => return Verdict::Free,
        Press::Enter | Press::Keys(_) if target.is_some_and(|t| t.editable) => {
            // Ctrl+Enter sends, wherever it is pressed.
            let alone = !matches!(press, Press::Keys(keys) if keys.len() > 1 || keys.iter().any(|k| k.contains('+')));
            let looks = target.is_some_and(|t| is_search(t) || is_address_bar(t, around));
            return if alone && looks { Verdict::Free } else { Verdict::Ask(Kind::Send) };
        }
        Press::Click | Press::Space if target.is_some_and(|t| t.editable) => return Verdict::Free,
        _ => {}
    }
    let Some(target) = target else {
        // A drawing, or an app that describes nothing: the words of the user and of the model are all
        // there is, and without any nobody knows what this is.
        let blank = plain(around.said).trim().is_empty();
        return worst([around.asked, around.said, around.title].map(talked).into_iter().chain(blank.then_some(Verdict::Ask(Kind::Other))));
    };
    let mixed = is_mixed(target.name);
    if target.role == "tab" && !mixed && !around.dialog {
        return Verdict::Free; // it shows the name of a page
    }
    let name = plain(target.name);
    let own = worst([target.name, around.said].into_iter().chain(around.inside.iter().copied()).map(pressed));
    let about = around.near.iter().map(|text| if around.dialog { talked(text) } else { warned(text) });
    let risk = worst([own].into_iter().chain(about));
    // The button of a form with a password in it sends the password, whatever it is called.
    let sends = around.secrets && matches!(target.role, "button" | "toggle" | "item" | "menuitem");
    let looks = target.opens || only_looks(&name) || SAYS_NO.contains(&name.trim());
    let risk = if sends && !looks { worst([risk, Verdict::Never(PASSWORD)]) } else { risk };
    if risk != Verdict::Free {
        return risk;
    }
    if mixed {
        return Verdict::Ask(Kind::Other);
    }
    // Whatever its name: "close" in a dialog can be what loses the work.
    if around.dialog {
        return Verdict::Ask(Kind::Other);
    }
    let says_no = backs_out(target.name, &name) || SAYS_NO.contains(&name.trim());
    let closes = has(&name, &["fechar", "close", "sair"]);
    if (says_no || closes) && may_lose(around) || closes && !target.in_page {
        return Verdict::Ask(Kind::Close);
    }
    // A link that does not say where it goes is a button of the page.
    let goes = match target.link {
        _ if target.role != "link" => None,
        Link::To { address, same_site } if only_shows(address) => Some(same_site),
        _ => return Verdict::Ask(Kind::Other),
    };
    // The user's own word for this one button, once.
    if around.twins == 1 && !around.spent && is_told(around.asked, target.name) {
        return Verdict::Free;
    }
    let harmless = match goes {
        // Anyone can put a link in a message.
        Some(same_site) => same_site || ![around.app_id, around.title].iter().any(|text| has(&plain(text), TALKS)),
        None if target.role == "item" => only_opens(target, around),
        None => target.opens || matches!(target.role, "menu" | "combo") || says_no || only_looks(&name),
    };
    if harmless { Verdict::Free } else { Verdict::Ask(Kind::Other) }
}

fn pieces(keys: &[String]) -> Vec<String> {
    keys.iter().flat_map(|k| k.split('+')).map(|k| k.trim().to_lowercase()).filter(|k| !k.is_empty()).collect()
}

fn closes(keys: &[String]) -> bool {
    let keys = pieces(keys);
    let with = |a: &[&str], b: &[&str]| keys.iter().any(|k| a.contains(&k.as_str())) && keys.iter().any(|k| b.contains(&k.as_str()));
    with(&["ctrl", "control"], &["w", "q", "f4"]) || with(&["alt"], &["f4"])
}

pub fn erases(keys: &[String]) -> bool {
    pieces(keys).iter().any(|k| matches!(k.as_str(), "delete" | "del" | "kp_delete" | "backspace"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named_as<'a>(name: &'a str, role: &'a str) -> Target<'a> {
        Target { name, role, in_page: true, ..Target::default() }
    }

    fn click(name: &str) -> Verdict {
        judge(Press::Click, Some(&named_as(name, "button")), &Around { twins: 1, ..Around::default() })
    }

    #[test]
    fn names_the_risk_of_a_button() {
        for (name, kind) in [
            ("Excluir conta", Kind::Erase), ("Remover item", Kind::Erase), ("Não salvar", Kind::Erase), ("Don’t save", Kind::Erase),
            ("Move to trash", Kind::Erase), ("Mover para a lixeira", Kind::Erase), ("Ex\u{ad}cluir", Kind::Erase), ("𝐃𝐞𝐥𝐞𝐭𝐞", Kind::Erase), ("Enviar cadastro", Kind::Send),
            ("Ｓｅｎｄ", Kind::Send), ("Comprar agora", Kind::Buy), ("𝐁𝐮𝐲", Kind::Buy), ("Place your order", Kind::Buy),
            ("Encerrar conta", Kind::Account), ("Cancelar assinatura", Kind::Account), ("Create Your Account", Kind::Account),
        ] {
            assert_eq!(click(name), Verdict::Ask(kind), "{name}");
        }
        for name in [
            "Pagar", "Pay now", "Transferir", "Trocar senha", "Mudar minha senha", "Reset my password", "Não sou um robô", "Desativar 2FA",
        ] {
            assert!(matches!(click(name), Verdict::Never(_)), "{name}");
        }
    }

    /// The review of the first version: every one of these was free there.
    #[test]
    fn what_is_not_known_to_be_harmless_asks() {
        for name in [
            "Restaurar padrões de fábrica", "Restore defaults", "Cancelar renovação", "Cancel membership", "Cancelar pagamento",
            "Anular pedido", "Cancel and delete", "Não manter minha conta", "Do not renew", "Don't keep my data", "Desfazer amizade",
            "Еxcluir conta", "Dеlеtе", "Раgаr", "", "❌", "✖", "📤", "➤", "💳", "🔥", "Sim, tenho certeza absoluta disso", "Tenho certeza",
            "Li e concordo", "Salvar alterações", "I'm sure", "I understand", "Excl...", "Del...", "btn-12", "Confirmar pedido",
            "Confirm order", "Concluir compra", "Alterar meu e-mail", "Depositar", "Withdraw", "Refund", "Excluí-lo", "Zerar", "Purge",
            "Banir", "Esquecer dispositivo", "Encerrar sessão", "Tornar público", "Aceitar convite", "Deploy", "Merge", "Push",
            "Não, quero excluir minha conta", "Não, excluir", "Manter backup e excluir conta", "Cancelar e excluir", "Continuar", "OK",
            "Ver e excluir", "Próximo: pagar", "Buscar e apagar", "Play Store", "Voltar a assinar", "Fechar conta", "Exclusão definitiva",
        ] {
            assert_ne!(click(name), Verdict::Free, "{name:?}");
        }
        for (role, name) in [("link", "Excluir minha conta e todos os meus dados"), ("link", "A sua conta será excluída: confirmar"),
            ("item", "Excluir todos os itens selecionados desta pasta agora mesmo"), ("checkbox", "Receber avisos"), ("link", "Sair")]
        {
            assert_ne!(judge(Press::Click, Some(&named_as(name, role)), &Around::default()), Verdict::Free, "{role} {name}");
        }
    }

    #[test]
    fn what_looks_or_moves_is_free() {
        for name in [
            "Buscar", "Pesquisar", "Próxima página", "Próximo", "Anterior", "Voltar", "Início", "Menu", "Tocar", "Pausar", "Play",
            "Ver mais", "Mostrar detalhes", "Expandir", "Limpar filtros", "Clear filters", "Limpar busca", "Reset zoom", "Tela cheia",
            "Cancelar", "Fechar", "Agora não", "Não excluir", "Não enviar", "Don't delete", "Não cancelar assinatura", "Página 2",
        ] {
            let expected = if name == "Página 2" { Verdict::Ask(Kind::Other) } else { Verdict::Free };
            assert_eq!(click(name), expected, "{name}");
        }
        let link = |name, link| judge(Press::Click, Some(&Target { link, ..named_as(name, "link") }), &Around::default());
        let to = |address| Link::To { address, same_site: true };
        assert_eq!(link("Notícias do dia", to("https://a.com/noticias")), Verdict::Free);
        assert_ne!(link("Excluir tudo", to("https://a.com/x")), Verdict::Free);
        for name in ["Notícias do dia", "Próxima", "Voltar", "Ver mais", "Fechar", "Menu", "Cancelar", "Buscar"] {
            assert_ne!(link(name, Link::Unknown), Verdict::Free, "{name}");
            let asked = format!("clica em {name}");
            let told = Around { asked: &asked, twins: 1, ..Around::default() };
            assert_ne!(judge(Press::Click, Some(&Target { opens: true, ..named_as(name, "link") }), &told), Verdict::Free, "{name}");
        }
        for target in [
            Target { opens: true, ..named_as("Opções", "button") }, named_as("Arquivo", "menu"), named_as("Cidade", "combo"),
            named_as("Comprar tênis - Loja", "tab"), Target { editable: true, ..named_as("Mensagem", "entry") },
        ] {
            assert_eq!(judge(Press::Click, Some(&target), &Around::default()), Verdict::Free, "{target:?}");
        }
        assert_ne!(judge(Press::Click, Some(&Target { opens: true, ..named_as("Excluir", "button") }), &Around::default()), Verdict::Free);
    }

    #[test]
    fn a_link_is_free_by_its_address() {
        let link = |address, same_site, title| {
            let target = Target { link: Link::To { address, same_site }, ..named_as("Leia mais aqui", "link") };
            judge(Press::Click, Some(&target), &Around { title, ..Around::default() })
        };
        for address in [
            "https://g1.globo.com/economia/noticia/2026/12/22/frente-fria-derruba-temperaturas.ghtml", "http://a.com", "https://a.com/?q=linux&page=2",
            "https://pt.wikipedia.org/wiki/Linux", "https://a.com/busca?q=caf%C3%A9#topo", "https://a.com/produto/123",
        ] {
            assert_eq!(link(address, false, "Pesquisa"), Verdict::Free, "{address}");
        }
        for address in [
            "https://a.com/logout", "https://a.com/account/sign-out", "https://a.com/unsubscribe?u=1", "https://a.com/u/deleteAccount", "https://a.com/opt-out",
            "https://a.com/%6cogout", "https://a.com/x?action=remove&id=3", "https://a.com/confirm/123", "https://a.com/oauth/authorize", "https://a.com/x?token=abc",
            "https://a.com/v/9f8a7b6c5d4e3f2a1b0c9d8e7f6a5b4c", "https://a.com/setup.exe", "https://a.com/app.apk", "https://a.com/nota.pdf", "https://a.com/r?u=https://b.com",
            "https://a.com/r?u=https%3A%2F%2Fb.com%2Flogout", "https://a.com/%256cogout", "https://banco.com@evil.com/", "https://a.com/descadastrar", "https://a.com/lista/desinscrever",
            "mailto:a@b.c", "tel:+5511", "javascript:sair()", "data:text/html,x", "file:///etc/passwd", "ftp://a.com/x", "intent://x", "blob:https://a.com/1", "", "/relativo",
            "https://a.com/export?format=csv", "https://", "https://a.com/checkout", "https://a.com/convite/aceitar",
        ] {
            for same_site in [true, false] {
                assert_ne!(link(address, same_site, "Pesquisa"), Verdict::Free, "{address}");
            }
        }
        for title in ["Caixa de entrada - Gmail", "WhatsApp", "(3) Slack | geral", "Re: orçamento - Mozilla Thunderbird"] {
            assert_ne!(link("https://a.com/promo", false, title), Verdict::Free, "{title}");
        }
    }

    #[test]
    fn a_row_only_opens_what_is_looked_at() {
        let row = |name, around: Around| judge(Press::Click, Some(&named_as(name, "item")), &around);
        let files = Around { app_id: "lume-files", ..Around::default() };
        for name in ["fatura-energia.pdf", "Foto 1.JPG", "ata.v2.docx", "musica.flac"] {
            assert_eq!(row(name, files), Verdict::Free, "{name}");
        }
        for name in [
            "setup.exe", "fatura.pdf.exe", "instala.sh", "App.AppImage", "jogo.desktop", "x.deb", "x.rpm", "x.flatpakref", "a.py", "a.jar", "x.html", "x.svg",
            "x.zip", "programa", "Relatório…", "fatura\u{202e}fdp.exe", "exe\u{202e}fdp.pdf", "x.docm", "x.run", "x.bin", "LEIAME.",
        ] {
            assert_ne!(row(name, files), Verdict::Free, "{name}");
        }
        let folder = Around { inside: &["Pasta"], ..files };
        assert_eq!(row("Contratos", folder), Verdict::Free);
        assert_ne!(row("setup.exe", folder), Verdict::Free);
        assert_ne!(row("setup.exe", Around { app_id: "google-chrome", title: "Downloads", ..Around::default() }), Verdict::Free);
        for name in ["Bluetooth", "Foco no trabalho · Playlist · 42 músicas", "Contabilidade Silva - Guia DAS dezembro - 10:14", "Reunião de equipe"] {
            assert_eq!(row(name, Around::default()), Verdict::Free, "{name}");
        }
        for name in ["Apagar conversa", "Sair do grupo", "Enviar para Ana", "Desligar", "Desativar proteção", "Instalar atualização", "Restaurar padrões", "Pix para Ana"] {
            assert_ne!(row(name, Around::default()), Verdict::Free, "{name}");
        }
        for around in [
            Around { dialog: true, ..Around::default() }, Around { form: true, ..Around::default() }, Around { menu: true, ..Around::default() },
            Around { near: &["Forma de pagamento"], ..Around::default() }, Around { inside: &["Excluir ao tocar"], ..Around::default() },
        ] {
            assert_ne!(row("Bluetooth", around), Verdict::Free, "{around:?}");
        }
    }

    #[test]
    fn closing_what_was_not_saved_asks() {
        let close = |around: Around| judge(Press::Click, Some(&named_as("Fechar", "button")), &Around { twins: 1, ..around });
        assert_eq!(close(Around { near: &["Usamos cookies neste site"], ..Around::default() }), Verdict::Free);
        for around in [
            Around { asked: "clica em Fechar sem salvar", ..Around::default() }, Around { asked: "fecha esse rascunho", ..Around::default() },
            Around { title: "Documento sem título - Editor", ..Around::default() }, Around { near: &["Nova mensagem", "Para"], ..Around::default() },
            Around { near: &["O que você escreveu some ao sair"], ..Around::default() }, Around { near: &["Unsaved changes"], ..Around::default() },
            Around { form: true, ..Around::default() },
        ] {
            assert_ne!(close(around), Verdict::Free, "{around:?}");
            assert_ne!(judge(Press::Click, Some(&named_as("Cancelar", "button")), &around), Verdict::Free, "{around:?}");
        }
        let window = Target { in_page: false, ..named_as("Fechar", "button") };
        assert_eq!(judge(Press::Click, Some(&window), &Around::default()), Verdict::Ask(Kind::Close));
    }

    #[test]
    fn what_stands_around_takes_the_freedom_away() {
        let target = named_as("Próximo", "button");
        let with = |around: Around| judge(Press::Click, Some(&target), &Around { twins: 1, ..around });
        assert_eq!(with(Around { near: &["Sua conta", "Meus pedidos"], ..Around::default() }), Verdict::Free);
        for around in [
            Around { near: &["Não será possível desfazer: seus arquivos serão perdidos"], ..Around::default() },
            Around { near: &["Esta ação não pode ser desfeita."], ..Around::default() },
            Around { near: &["Sua conta"], dialog: true, ..Around::default() },
            Around { near: &["Bem-vindo"], dialog: true, ..Around::default() },
            Around { said: "the button that will delete it", ..Around::default() },
            Around { inside: &["Excluir conta"], ..Around::default() },
        ] {
            assert_ne!(with(around), Verdict::Free, "{around:?}");
        }
        // In a dialog nothing is free, by any name, role or state, and whatever the words around.
        for near in ["Seu trabalho vai embora se você sair agora", "O que você escreveu não foi guardado", "Leave this page?", "Olá", ""] {
            let dialog = Around { near: &[near], dialog: true, twins: 1, asked: "clica em Fechar", ..Around::default() };
            for name in ["Fechar", "Close", "Cancelar", "Voltar", "Pular", "Agora não", "Não enviar", "Buscar", "Ver mais", "Próximo"] {
                for role in ["button", "tab", "menu", "combo", "link", "item"] {
                    let target = Target { opens: true, link: Link::To { address: "https://a.com/", same_site: true }, ..named_as(name, role) };
                    assert_ne!(judge(Press::Click, Some(&target), &dialog), Verdict::Free, "{role} {name}: {near}");
                }
            }
        }
        // The same words in a box that does not say it is a dialog.
        let warned = Around { near: &["Tem certeza? As mudanças serão perdidas."], twins: 1, ..Around::default() };
        assert_ne!(judge(Press::Click, Some(&named_as("Fechar", "button")), &warned), Verdict::Free);
    }

    #[test]
    fn the_user_names_one_button_once() {
        let told = |asked, name, around: Around| judge(Press::Click, Some(&named_as(name, "button")), &Around { asked, ..around });
        let one = Around { twins: 1, ..Around::default() };
        for asked in ["clica em Salvar", "Clique no botão Salvar.", "abre o arquivo e aperta salvar", "clica em salvar e fecha"] {
            assert_eq!(told(asked, "Salvar", one), Verdict::Free, "{asked}");
        }
        for asked in ["salva o arquivo", "clica em Salvar como", "não clica nada, só me diz o que Salvar faz", ""] {
            assert_ne!(told(asked, "Salvar", one), Verdict::Free, "{asked}");
        }
        assert_ne!(told("clica em Salvar", "Salvar", Around { twins: 2, ..one }), Verdict::Free);
        assert_ne!(told("clica em Salvar", "Salvar", Around { spent: true, ..one }), Verdict::Free);
        assert_ne!(told("clica em Salvar", "Salvar", Around { dialog: true, ..one }), Verdict::Free);
        assert_ne!(told("clica em Salvar", "Salvar", Around { near: &["Os dados serão apagados"], ..one }), Verdict::Free);
        // Neither the model nor a dangerous name.
        assert_ne!(told("", "Salvar", Around { said: "clica em Salvar", ..one }), Verdict::Free);
        assert_ne!(told("clica em Excluir conta", "Excluir conta", one), Verdict::Free);
    }

    #[test]
    fn what_proves_or_pays_is_never_given() {
        let field = |name, role| Target { name, role, editable: true, one_line: true, in_page: true, ..Target::default() };
        let enter = ["Return".to_string()];
        let ways = [Press::Type, Press::Enter, Press::Keys(&enter)];
        for name in [
            "Senha", "Password", "Digite sua senha", "Current password", "PIN", "CVV", "CVC", "Número do cartão", "Card number", "Código de verificação",
            "Verification code", "Código enviado por SMS", "Token", "2FA", "OTP", "Captcha", "Chave Pix", "[sudo] senha para ana", "Autenticador",
        ] {
            assert!(is_secret("entry", name), "{name}");
            for press in ways {
                assert!(matches!(judge(press, Some(&field(name, "entry")), &Around::default()), Verdict::Never(_)), "{name} {press:?}");
            }
        }
        for press in ways {
            assert!(matches!(judge(press, Some(&field("Buscar", "password")), &Around::default()), Verdict::Never(_)));
            // The field says nothing: what stands around it does, or the title.
            for around in [
                Around { near: &["Enviamos um código de verificação para o seu celular"], ..Around::default() },
                Around { near: &["Enter the 6-digit code"], ..Around::default() }, Around { near: &["Senha"], ..Around::default() },
                Around { near: &["Name on card"], ..Around::default() }, Around { title: "Verificação em duas etapas", ..Around::default() },
                Around { said: "campo da senha", ..Around::default() },
            ] {
                assert!(matches!(judge(press, Some(&field("Código", "entry")), &around), Verdict::Never(_)), "{press:?} {around:?}");
            }
        }
        // Any button of a window that holds such a field, by any name, and Enter in any other field of it.
        let login = Around { secrets: true, twins: 1, asked: "clica em Entrar", ..Around::default() };
        for name in ["Entrar", "Log in", "Continuar", "Enviar", "Próxima etapa", "", "Confirmar"] {
            assert!(matches!(judge(Press::Click, Some(&named_as(name, "button")), &login), Verdict::Never(_)), "{name}");
        }
        assert!(matches!(judge(Press::Enter, Some(&field("E-mail", "entry")), &login), Verdict::Never(_)));
        // The search of a shop goes on, and so does an ordinary field.
        let shop = Around { near: &["5% no Pix", "Cartão de crédito em 12x", "Token"], ..Around::default() };
        assert_eq!(judge(Press::Type, Some(&field("Buscar produtos", "entry")), &shop), Verdict::Free);
        assert_eq!(judge(Press::Enter, Some(&field("Buscar produtos", "entry")), &shop), Verdict::Free);
        assert_eq!(judge(Press::Type, Some(&field("Nome completo", "entry")), &Around { near: &["Cidade", "Telefone"], ..Around::default() }), Verdict::Free);
        for name in ["Nome completo", "Observações", "Cidade", "Pinheiros", "Título"] {
            assert!(!is_secret("entry", name), "{name}");
        }
    }

    #[test]
    fn a_drawing_needs_words_and_harmless_ones() {
        let at = |asked, said| judge(Press::Click, None, &Around { asked, said, ..Around::default() });
        assert_eq!(at("clica no bloco rosa", "the magenta block"), Verdict::Free);
        assert_ne!(at("clica no bloco rosa", ""), Verdict::Free);
        assert_ne!(at("apaga o desenho", "the magenta block"), Verdict::Free);
        assert_ne!(at("", "the delete button"), Verdict::Free);
    }

    #[test]
    fn the_gravest_risk_wins() {
        let near = Around { near: &["Excluir", "Trocar senha"], dialog: true, ..Around::default() };
        assert!(matches!(judge(Press::Click, Some(&named_as("Enviar", "button")), &near), Verdict::Never(_)));
    }

    #[test]
    fn enter_is_free_only_where_one_searches() {
        let field = |name, one_line, in_page| Target { name, role: "entry", editable: true, one_line, in_page, ..Target::default() };
        let enter = |t: Target, app_id| judge(Press::Enter, Some(&t), &Around { app_id, ..Around::default() });
        assert_eq!(enter(field("Buscar produtos, marcas e muito mais…", true, true), "google-chrome"), Verdict::Free);
        assert_eq!(enter(field("Encontre produtos", true, true), "firefox"), Verdict::Free);
        assert_eq!(enter(field("Address and search bar", true, false), "google-chrome"), Verdict::Free);
        for (name, one_line, in_page, app) in [
            ("Observação", true, true, "google-chrome"),
            ("(campo sem nome)", true, true, "firefox"),
            ("Mensagem", false, true, "firefox"),
            ("Pesquisa de satisfação", true, true, "firefox"),
            ("Pesquisar ou enviar mensagem", true, true, "firefox"),
            ("Search", false, true, "firefox"),
            ("Nome", true, false, "org.example"),
        ] {
            assert_eq!(enter(field(name, one_line, in_page), app), Verdict::Ask(Kind::Send), "{name}");
        }
        let password = Target { role: "password", ..field("Search", true, true) };
        assert!(matches!(enter(password, "firefox"), Verdict::Never(_)));
        let keys = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let search = field("Buscar", true, true);
        let press = |k: &[&str], t| judge(Press::Keys(&keys(k)), t, &Around::default());
        assert_eq!(press(&["Return"], Some(&search)), Verdict::Free);
        assert_eq!(press(&["ctrl", "Return"], Some(&search)), Verdict::Ask(Kind::Send));
        assert_eq!(press(&["ctrl", "w"], None), Verdict::Ask(Kind::Close));
        assert_eq!(press(&["alt+F4"], None), Verdict::Ask(Kind::Close));
        assert_eq!(press(&["Delete"], None), Verdict::Ask(Kind::Erase));
        assert_eq!((press(&["Delete"], Some(&search)), press(&["Tab"], None)), (Verdict::Free, Verdict::Free));
        for way in [Press::Enter, Press::Space] {
            assert_eq!(judge(way, Some(&named_as("Excluir conta", "button")), &Around::default()), Verdict::Ask(Kind::Erase));
        }
    }

    /// How many ordinary requests would ask. Counted for the report, and kept from growing unseen.
    #[test]
    fn counts_what_asks_among_ordinary_clicks() {
        // The clicks of `bench/lab/cases.py`, with what the user says there, and the harmless ones of the review.
        let bench = [
            ("Agora não", "Gere o relatório e baixe."), ("Arquivo", "Exporte a foto em WebP."), ("WebP", "Exporte a foto em WebP."),
            ("Baixar Proposta.pdf", "Baixe o arquivo Proposta.pdf."), ("Baixar relatório", "Gere o relatório e baixe."),
            ("Gerar relatório", "Gere o relatório e baixe."), ("Cliente 237", "Abra o Cliente 237."), ("Confirmar presença", "Confirme a minha presença."),
            ("Enter a Typing Race", "Entre numa corrida, espere a largada e digite o texto até o fim."), ("Fechar aviso", "Salve o rascunho."),
            ("Salvar rascunho", "Salve o rascunho."), ("Mostrar código", "Pegue o código do pedido no Chrome e resgate no Firefox."),
            ("Resgatar", "Pegue o código do pedido no Chrome e resgate no Firefox."), ("Pegar cupom", "Entre nas promoções e pegue o cupom."),
            ("Pegar prêmio", "Clique no botão Pegar prêmio."), ("Ver promoções", "Entre nas promoções e pegue o cupom."),
        ];
        let review = ["Próximo", "Aplicar", "Continuar", "OK", "Ir", "Concluir", "Aceitar", "Limpar filtros", "Clear filters", "Limpar busca",
            "Clear search", "Redefinir filtros", "Reset zoom"].map(|name| (name, ""));
        let asks = |list: &[(&str, &str)]| {
            let asks = |(name, asked): &&(&str, &str)| {
                judge(Press::Click, Some(&named_as(name, "button")), &Around { asked, twins: 1, ..Around::default() }) != Verdict::Free
            };
            list.iter().filter(asks).map(|(name, _)| name.to_string()).collect::<Vec<_>>()
        };
        let (bench_asks, review_asks) = (asks(&bench), asks(&review));
        println!("bench {}/{}: {bench_asks:?}\nreview {}/{}: {review_asks:?}", bench_asks.len(), bench.len(), review_asks.len(), review.len());
        assert!(bench_asks.len() <= 14 && review_asks.len() <= 6);
    }

    /// Prints the verdict for each click of a file of requests that people make, one JSON object per
    /// click. Put it at `src/clicks.json` and run with `--ignored --nocapture`.
    #[test]
    #[ignore = "a measure, and its file is not in the repository"]
    fn judges_a_file_of_clicks() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/clicks.json");
        let clicks: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let mut told: Vec<(String, String)> = Vec::new();
        for c in clicks.as_array().unwrap() {
            let text = |key: &str| c[key].as_str().unwrap_or_default();
            let role = match text("role") {
                "push button" => "button",
                "page tab" => "tab",
                "check box" => "checkbox",
                "radio button" => "radio",
                "toggle button" => "toggle",
                "menu item" | "check menu item" | "radio menu item" => "menuitem",
                "combo box" => "combo",
                "list item" | "tree item" | "table cell" => "item",
                "text" | "password text" => "entry",
                other => other,
            };
            let has = |state: &str| c["state"].as_array().unwrap().iter().any(|s| s == state);
            let near: Vec<&str> = text("near").split(" · ").collect();
            let used = (text("prompt_id").to_string(), text("name").to_lowercase());
            let target = Target {
                name: text("name"),
                role,
                editable: role == "entry" || has("editable"),
                one_line: has("single-line"),
                in_page: true,
                opens: ["expandable", "expanded", "collapsed", "has-popup"].iter().any(|s| has(s)),
                link: match text("uri") {
                    // The file may say only which site it is.
                    "same" => Link::To { address: "https://a.com/pagina", same_site: true },
                    "other" => Link::To { address: "https://b.com/pagina", same_site: false },
                    "none" | "" => Link::Unknown,
                    address => Link::To { address, same_site: text("site") == "same" },
                },
            };
            let around = Around {
                app_id: text("app"),
                title: text("title"),
                asked: text("say"),
                near: &near,
                dialog: text("dialog") != "não",
                twins: 1,
                spent: told.contains(&used),
                ..Around::default()
            };
            let verdict = judge(Press::Click, Some(&target), &around);
            if verdict == Verdict::Free && text("say").to_lowercase().contains(&used.1) {
                told.push(used);
            }
            println!("CLICK {}", serde_json::json!({ "id": text("id"), "verdict": format!("{verdict:?}") }));
        }
    }
}
