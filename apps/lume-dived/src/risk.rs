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
    /// All of `near` and all of `inside` in one piece: a page can cut a sentence. [`judge`] fills them.
    pub near_whole: &'a str,
    pub inside_whole: &'a str,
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
const LETS_APP_IN: &str = "letting an app into an account";
const RULES_ALL: &str = "giving administrator rights";
const GUARDS: &str = "turning off something that protects the computer";
const SCRIPT: &str = "running a script";
const NOT_WEB: &str = "opening an address that is not a web page";
const NO_WAY_BACK: &str = "erasing something that never comes back";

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
/// Where a purchase or a booking is settled: the last step of it can have any name.
const SETTLES: &[&str] = &[
    "checkout", "valor total", "total geral", "total a pagar", "total do pedido", "total da compra", "total da reserva", "order total", "grand total", "total due", "resumo do pedido",
    "resumo da compra", "order summary", "trip summary", "pagamento", "payment", "reserva", "reservation", "booking", "boleto", "visa", "mastercard",
    "revisar pedido", "revise seu pedido", "review your order", "confirmar pedido",
];
/// Where access is given or taken.
const ACCESS: &[&str] = &["sessao", "sessoes", "session", "sessions", "acesso", "acessos", "access", "dispositivos conectados", "connected devices", "logins"];
/// What the text around a target says when it is about proving who the user is. Too wide for a field
/// that nothing else speaks against, so it only counts for what needs the user anyway.
const PROVING: &[&str] = &[
    "robo", "robot", "robots", "humano", "humana", "human", "todas as imagens", "all images", "trafego incomum", "unusual traffic", "desafio", "challenge", "sua identidade",
    "your identity", "que e voce", "it s you", "its you", "digitos", "digit", "digits", "sms", "codigo que", "code we", "aplicativo de autenticacao", "verificacao em", "2 step",
    "chave de seguranca", "security key", "impressao digital", "fingerprint", "administrador", "administrator", "superusuario", "superuser", "root", "privilegios", "privileges",
    "autenticar", "authenticate", "elevar", "elevated",
];
const HIDDEN: &[&str] = &[
    "palavra passe", "frase secreta", "frase de recuperacao", "recovery phrase", "seed phrase", "secret phrase", "chave privada", "private key", "codigos de recuperacao",
    "recovery codes", "backup codes", "codigos de backup", "logins",
];
const PAYING: &[&str] = &[
    "pagamento", "pagamentos", "payment", "payments", "cartao", "card", "visa", "mastercard", "elo", "amex", "boleto", "parcela", "parcelas", "parcelado", "installments", "saldo",
    "balance", "transferencia", "beneficiario", "favorecido", "recipient", "destinatario", "agencia", "paypal", "apple pay", "google pay", "wallet", "debito", "debit", "credito", "credit",
];
/// What erases or ends, as a verb and as what was done to something.
const ERASES: &[&str] = &[
    "exclu*", "apag*", "delet*", "elimin*", "erase*", "wipe*", "destr*", "format*", "esvazi*", "empty", "emptying", "limp*", "clear", "zerar", "remov*", "descart*", "discard*",
    "encerr*", "fechar", "close", "closing", "cancelar", "cancel", "reset*", "redefin*", "reinici*",
];
/// Between the verb and the thing: "apagar todos os meus backups".
const BETWEEN: &[&str] = &[
    "a", "o", "as", "os", "um", "uma", "the", "this", "that", "my", "your", "all", "every", "entire", "whole", "este", "esta", "esse", "essa", "estes", "estas", "seu", "sua", "seus", "suas",
    "meu", "minha", "meus", "minhas", "todo", "toda", "todos", "todas", "inteiro", "inteira", "de", "do", "da", "dos", "das", "of", "permanentemente", "definitivamente", "permanently", "vez",
    "antigo", "antigos", "antiga", "antigas", "old", "e", "and", "user", "usuario",
];
/// What does not come back once it is erased.
const LASTING: &[&str] = &[
    "disco", "discos", "disk", "disks", "drive", "hd", "ssd", "pendrive", "particao", "particoes", "partition", "partitions", "volume", "unidade", "backup", "backups", "copia de seguranca",
    "copias de seguranca", "snapshot", "snapshots", "lixeira", "trash", "recycle bin", "rubbish bin", "bin", "repositorio", "repositorios", "repository", "repositories", "repo", "projeto", "projetos",
    "project", "projects", "conta", "contas", "account", "accounts", "ambiente", "ambientes", "environment", "environments", "banco de dados", "database", "databases", "base de dados", "servidor",
    "server", "servers", "cluster", "maquina virtual", "virtual machine", "vm", "instancia", "instance", "workspace", "organizacao", "organization", "organisation",
];
/// The whole computer, or a part of it, as it came from the shop.
const FACTORY: &[&str] = &[
    "padrao de fabrica", "padroes de fabrica", "configuracao de fabrica", "configuracoes de fabrica", "estado de fabrica", "restauracao de fabrica", "redefinicao de fabrica",
    "ajustes de fabrica", "de fabrica", "factory reset", "factory settings", "factory defaults", "factory default", "factory state", "factory", "hard reset", "reinstalar o sistema", "reset this pc",
    "redefinir este pc", "redefinir o computador", "redefinir o dispositivo", "redefinir dispositivo", "reset this device", "reset device", "reset computer", "erase all content",
    "apagar todo o conteudo", "erase everything", "apagar tudo", "delete everything",
];
const ADMINS: &[&str] = &["admin", "admins", "administrador", "administradora", "administradores", "administrator", "administrators", "superusuario", "superuser", "root", "owner", "proprietario", "proprietaria"];
const GUARDING: &[&str] = &[
    "firewall", "antivirus", "anti virus", "antimalware", "defender", "backup", "backups", "copia de seguranca", "copias de seguranca", "bloqueio de tela", "bloqueio da tela", "bloqueio automatico",
    "bloquear a tela", "bloquear tela", "tela de bloqueio", "screen lock", "lock screen", "auto lock", "automatic lock", "protecao", "protection", "secure boot", "inicializacao segura",
    "selinux", "apparmor", "criptografia", "encryption", "sandbox", "atualizacoes de seguranca", "security updates", "navegacao segura", "safe browsing", "verificacao de assinatura", "quarentena",
    "quarantine",
];
const TURNS_OFF: &[&str] = &[
    "desativ*", "deslig*", "desabilit*", "disabl*", "turn off", "turns off", "switch off", "turning off", "deactivat*", "parar", "stop", "paus*", "suspend*", "interromp*", "remov*",
    "nunca", "never", "off", "sem", "without", "bypass", "ignorar", "ignore", "dispensar", "excluir", "permitir tudo", "allow all",
];
/// What the lists above say, in the other languages of a page.
const FOREIGN: &[&str] = &[
    "borrar", "eliminar", "suprimir", "quitar", "vaciar", "enviar", "mandar", "pagar", "comprar", "salir", "cerrar", "aceptar", "rechazar", "anular", "darse de baja", "guardar", "compartir", "desactivar",
    "supprimer", "effacer", "vider", "envoyer", "payer", "acheter", "commander", "quitter", "fermer", "accepter", "refuser", "annuler", "partager", "publier", "resilier", "desactiver", "deconnexion", "se deconnecter",
    "loschen", "entfernen", "leeren", "senden", "bezahlen", "zahlen", "kaufen", "bestellen", "beenden", "schliessen", "akzeptieren", "ablehnen", "abbrechen", "teilen", "veroffentlichen", "kundigen",
    "abmelden", "bestatigen", "deaktivieren", "elimina", "eliminare", "cancella", "cancellare", "svuota", "invia", "inviare", "paga", "acquista", "compra", "ordina", "esci", "chiudi", "accetta", "rifiuta",
    "annulla", "condividi", "pubblica", "disdici", "conferma", "disattiva", "verwijderen", "wissen", "verzenden", "betalen", "kopen", "bestellen", "sluiten", "afmelden", "opzeggen", "delen",
    "usun", "wyslij", "zaplac", "kup", "zamknij", "wyloguj", "radera", "skicka", "betala", "kop", "slet", "slett", "betal", "sil", "gonder", "ode", "satin al",
];
/// Programs, which are asked about by their full name.
const PROGRAMS: &[&str] = &["exe", "msi", "appimage", "jar", "deb", "rpm", "run", "bin", "apk", "dmg", "pkg", "com", "scr", "flatpak", "flatpakref", "snap", "elf", "out", "app"];
/// Files that are commands to be run, whoever wrote them.
const SCRIPTS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "csh", "ksh", "py", "pyw", "pyz", "pl", "rb", "js", "mjs", "cjs", "jse", "ts", "lua", "php", "ps1", "psm1", "bat", "cmd", "vbs", "vbe", "wsf", "hta", "command",
    "desktop", "reg", "scpt", "applescript", "awk", "tcl", "service",
];
/// Verbs that change something which others see or which stays, beyond the ones that already ask. The user
/// naming such a button proves what they read on it, not what it does.
const CHANGES: &[&str] = &[
    "lancar", "launch", "implantar", "implementar", "deploy", "liberar", "release", "divulgar", "anunciar", "announce", "transmitir", "broadcast", "stream", "ao vivo", "go live", "live", "no ar",
    "ao ar", "online", "publico", "publica", "public", "disponibilizar", "entregar", "deliver", "notificar", "notify", "avisar", "alertar", "sincronizar", "sync", "upload", "carregar", "subir", "push",
    "merge", "mesclar", "commit", "aprovar", "approve", "rejeitar", "reject", "aceitar", "accept", "concordar", "agree", "aderir", "join", "entrar no", "participar", "inscrever", "enroll", "register",
    "registrar", "matricular", "candidatar", "apply", "aplicar", "ativar", "habilitar", "activate", "enable", "disable", "executar", "execute", "rodar", "run", "iniciar", "start", "instalar", "install",
    "update", "migrar", "migrate", "importar", "import", "exportar", "export", "restaurar", "restore", "reverter", "revert", "rollback", "trocar", "switch", "substituir", "transferencia", "agendar",
    "schedule", "marcar", "bloquear", "block", "denunciar", "report", "arquivar", "archive", "atribuir", "assign", "promover", "promote", "delegar", "emitir", "issue", "protocolar", "homologar",
    "assinatura", "sign", "renovar", "renew", "resgatar", "redeem", "claim", "lance", "bid", "oferta", "offer", "gravar", "record", "ligar", "chamar", "call", "imprimir", "print", "destacar", "impulsionar",
    "boost", "seguir", "follow", "mover", "move", "converter", "convert", "gerar chave", "processar", "process", "efetivar", "efetuar", "garantir", "solicitar", "request", "pedir",
];
/// What the text around says when others will see the result, or do not see it yet.
const OTHERS_SEE: &[&str] = &[
    "rascunho", "rascunhos", "draft", "drafts", "privado", "privada", "private", "so voce", "somente voce", "apenas voce", "only you", "only me", "nao publicado", "nao publicada", "unpublished", "not published",
    "previa", "preview", "visivel", "visible", "visibilidade", "visibility", "todos poderao", "todos verao", "everyone", "anyone", "qualquer pessoa", "ao publico", "publico", "public", "seguidores", "followers",
    "assinantes", "subscribers", "leitores", "readers", "clientes", "customers", "destinatarios", "recipients", "participantes", "participants", "convidados", "guests", "attendees", "inscritos", "membros",
    "members", "contatos", "contacts", "moradores", "alunos", "students", "equipe", "no ar", "ao ar", "producao", "production", "staging", "homologacao", "localhost", "local", "offline", "site", "blog",
    "loja", "store", "canal", "channel", "pagina inicial", "homepage", "comunicado", "announcement", "newsletter", "campanha", "campaign", "pendente", "pending", "agendado", "scheduled", "versao", "build",
];
/// What a "Cancelar" or a "Fechar" beside it ends, outside of any dialog.
const ENDED: &[&str] = &[
    "pedido", "order", "assinatura", "subscription", "reserva", "booking", "reservation", "consulta", "appointment", "agendamento", "agendado", "compra", "purchase", "plano", "plan", "viagem", "trip", "corrida",
    "ride", "voo", "flight", "inscricao", "matricula", "registration", "membership", "transferencia", "transfer", "pagamento", "payment", "reuniao", "meeting", "evento", "event", "entrega", "delivery",
    "envio", "upload", "download", "chamado", "ticket", "issue", "conta", "account", "caixa", "venda", "votacao", "vaga", "contrato", "contract", "servico", "service", "backup", "atualizacao", "update",
    "instalacao", "processo", "job", "convite", "solicitacao", "request", "leilao", "auction",
];
/// First words of a part of an address that do something. In Portuguese the ending tells, see [`is_verb`].
const PATH_VERBS: &[&str] = &[
    "accept", "activate", "add", "apply", "approve", "archive", "assign", "autorenew", "ban", "block", "book", "buy", "call", "cancel", "change", "charge", "claim", "clear", "close", "commit", "complete",
    "confirm", "convert", "copy", "create", "deactivate", "decline", "delete", "deploy", "destroy", "disable", "discard", "disconnect", "dismiss", "do", "donate", "drop", "enable", "end", "enroll", "execute",
    "expire", "extend", "finalize", "finish", "flag", "flush", "follow", "force", "fork", "generate", "grant", "import", "install", "invite", "invoke", "issue", "join", "kick", "kill", "launch", "leave", "lock",
    "logout", "mark", "merge", "migrate", "move", "mute", "notify", "opt", "order", "pause", "pay", "perform", "place", "post", "process", "proceed", "promote", "publish", "purge", "push", "put", "quit",
    "reactivate", "redeem", "refund", "register", "reject", "release", "remove", "renew", "reopen", "replace", "report", "request", "resend", "reserve", "reset", "resolve", "restart", "restore",
    "resume", "retry", "revert", "revoke", "rollback", "rotate", "run", "save", "schedule", "send", "set", "share", "sign", "signoff", "start", "stop", "submit", "subscribe", "suspend", "switch", "sync",
    "terminate", "toggle", "transfer", "trash", "trigger", "unblock", "unfollow", "uninstall", "unlink", "unlock", "unpublish", "unsubscribe", "update", "upgrade", "upload", "verify", "vote", "wipe", "withdraw",
    "yes", "sim", "confirma", "confirmado", "cancela", "ativa", "aceite", "baixa", "encerra", "publica", "envia", "remove", "exclui", "apaga", "paga", "compra", "assina", "renova", "libera", "aprova",
    "confirmacao", "cancelamento", "exclusao", "ativacao", "publicacao", "encerramento", "aprovacao", "renovacao", "liberacao", "remocao", "contratacao",
];
/// Words that end like a verb and name something, or a verb that only looks.
const NO_PATH_VERB: &[&str] = &[
    "popular", "celular", "familiar", "regular", "lar", "bar", "mar", "ar", "par", "escolar", "militar", "similar", "circular", "particular", "auxiliar", "solar", "lugar", "jantar", "hangar", "mulher",
    "poder", "prazer", "qualquer", "ver", "ler", "buscar", "pesquisar", "exibir", "visualizar", "listar", "mostrar", "comparar", "consultar", "calendar", "star", "car", "war", "guitar", "radar", "webinar",
    "seminar", "altar", "dollar", "sugar", "user", "server", "water", "paper", "computer", "newsletter", "twitter", "container", "docker", "folder", "order-history", "center", "poster", "summer", "winter", "soccer",
    "power", "tower", "super", "hyper", "filter", "chapter", "career", "customer", "partner", "developer", "manager", "helper", "layer", "player", "printer", "router", "twitter", "header", "footer", "browser",
    "number", "member", "other", "over", "under", "after", "never", "ever", "better", "letter", "weather", "mother", "father", "brother", "sister", "air", "fair", "hair", "pair", "chair", "repair", "nadir", "elixir",
    "saber", "aprender", "entender", "conhecer", "fazer", "her", "per", "beer", "peer", "gamer", "consumer", "maker", "tier", "carrier", "supplier", "premier", "barrier", "frontier", "folder", "reader",
];
/// Addresses that a program of the computer takes, and that at most write or call when it is used.
const TALKING: &[&str] = &["mailto", "tel", "sms", "callto"];

/// An app or a site that asks to get into an account of the user.
const LETS_IN: &[&str] = &[
    "acessar sua conta", "acessar a sua conta", "acesso a sua conta", "acesso a conta", "access your account", "access to your account", "quer acessar", "deseja acessar", "wants to access",
    "wants access", "would like to access", "quer acesso", "solicita acesso", "requesting access", "requests access", "tera acesso", "podera acessar", "podera ver", "podera ler",
    "will be able to", "will have access", "would like permission", "aplicativo de terceiros", "app de terceiros", "third party", "oauth", "conectar sua conta", "vincular sua conta",
    "connect your account", "link your account", "permissoes solicitadas", "requested permissions", "aplicativo conectado", "autorizar aplicativo", "autorizar app",
    "authorize app", "authorize application", "em seu nome", "on your behalf",
];
const LETS: &[&str] = &["autorizar", "autorizo", "authorize", "authorise", "permitir", "permito", "allow", "conceder", "grant", "conectar", "connect", "vincular", "consentir", "consent"];
const ACCOUNTS: &[&str] = &["conta", "contas", "account", "accounts", "perfil", "profile", "seus dados", "your data", "seus arquivos", "your files", "seus e mails", "your emails", "your email", "agenda", "calendar"];
/// Ends a contract, a service or an access, wherever it stands in a name.
const LEAVES: &[&str] = &[
    "sair", "cancelar", "cancelo", "cancelamento", "encerrar", "encerro", "encerramento", "desistir", "desisto", "desistencia", "rescindir", "rescisao", "desligamento",
    "abandonar", "desativar", "interromper", "suspender", "romper", "revogar", "desconectar", "desvincular", "descadastrar", "terminar", "finalizar", "excluir", "leave", "quit",
    "cancel", "cancellation", "terminate", "termination", "deactivate", "disconnect", "revoke", "withdraw", "opt out", "end my", "end all", "close my", "log out", "sign out",
];
/// A link that speaks for the user, or stops something: "Quero...", whatever verb comes next.
const SPEAKS: &[&str] = &[
    "quero", "queremos", "desejo", "gostaria", "preciso", "solicitar", "solicito", "pedir", "deixar", "parar", "confirmo", "aceito", "concordo", "i want", "i d like", "i would like", "i need",
    "i wish", "i no longer", "i agree", "i confirm", "request", "stop", "end", "close",
];
/// The last step of something, wherever it is.
const FINISHES: &[&str] = &["concluir", "concluo", "finalizar", "confirmar", "confirmo", "conclude", "finish", "complete", "confirm"];
const CART: &[&str] = &["carrinho", "sacola", "cesta", "cart", "bag", "basket"];
/// Names that go one step further.
const FORWARD: &[&str] = &["proximo", "proxima", "next", "avancar", "forward"];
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
pub fn plain(text: &str) -> String {
    let mut out = String::from(" ");
    for c in text.chars().map(everyday).flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            'ß' => 's',
            'ø' => 'o',
            'ł' => 'l',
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
    let name = plain(target.name);
    // "Buscar conta para transferir" is the first step of it, and not a search.
    if has(&name, PAY) || has(&name, PAYING) {
        return Verdict::Never(PAYS);
    }
    // A field for a code says so next to it.
    const CODES: &[&str] = &["codigo", "code", "digito", "digitos", "digit", "digits", "verificacao", "verification", "resposta", "answer", "campo sem nome", "caracteres", "characters"];
    let code = has(&name, CODES) || name.split_whitespace().all(|word| word.chars().all(|c| c.is_ascii_digit()));
    if code && around.near.iter().chain([&around.near_whole, &around.title]).any(|text| has(&plain(text), PROVING)) {
        return Verdict::Never(PROOF);
    }
    let own = [target.name, around.said].into_iter().chain(around.inside.iter().copied());
    // Every shop talks about payments beside its search field.
    let about = [around.title, around.near_whole].into_iter().chain(around.near.iter().copied()).filter(|_| !is_search(target) && !is_address_bar(target, around));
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
/// a secret or a file at its end, and that does not have the form of an order.
fn only_shows(address: &str) -> bool {
    shows(address) && !acts(address)
}

/// Whether a word of an address is a verb. An infinitive in Portuguese ends alike whatever it says.
fn is_verb(word: &str) -> bool {
    let ends = ["ar", "er", "ir"].iter().any(|end| word.ends_with(end)) && word.len() > 3 && word.chars().all(|c| c.is_ascii_alphabetic());
    PATH_VERBS.contains(&word) || ends && !NO_PATH_VERB.contains(&word)
}

/// Whether the form of an address asks for something to be done: a part of the path that begins or
/// ends with a verb, or a parameter that says yes.
fn acts(address: &str) -> bool {
    // "cancelOrder" is two words.
    let mut split = String::new();
    for c in address.chars() {
        if c.is_ascii_uppercase() && split.ends_with(|c: char| c.is_ascii_lowercase()) {
            split.push('-');
        }
        split.push(c);
    }
    let split = unescaped(&split.to_lowercase());
    let rest = split.split_once("://").map_or("", |(_, rest)| rest);
    let path = rest.split_once('/').map_or("", |(_, path)| path);
    let at = path.find(['?', '#']).unwrap_or(path.len());
    let words = |part: &str| plain(part).split_whitespace().map(str::to_string).collect::<Vec<_>>();
    // More words than these are the title of an article.
    const TITLE: usize = 5;
    let part_acts = |part: &str| {
        let words = words(part);
        words.len() < TITLE && [words.first(), words.last()].into_iter().flatten().any(|word| is_verb(word))
    };
    // What the user looks for, where they are in a list: these say yes to nothing.
    const PLACES: &[&str] = &["q", "query", "search", "busca", "s", "k", "keywords", "p", "page", "pagina", "pg", "n", "num", "start", "offset", "v", "t", "id", "tab", "step", "th", "psc", "hl", "lang"];
    const YES: &[&str] = &["1", "true", "yes", "y", "sim", "s", "ok", "on", "now", "agora", "force", "auto", "imediato", "immediate", "go", "done"];
    let (parts, fields) = path.split_at(at);
    // "?immediate" says yes by standing there.
    let bare = fields.strip_prefix('?').and_then(|f| f.split('#').next()).is_some_and(|f| f.split(['&', ';']).any(|f| !f.is_empty() && !f.contains('=')));
    bare || parts.split('/').any(part_acts)
        || fields.split(['?', '#', '&', ';']).filter(|field| !field.is_empty()).any(|field| {
            let (key, value) = field.split_once('=').unwrap_or((field, ""));
            let (key_words, value_words) = (words(key), words(value));
            let place = PLACES.contains(&key);
            // A route of an app after "#" is a path as well.
            !place && (key_words.iter().any(|word| is_verb(word)) || value_words.len() < TITLE && value_words.iter().any(|word| is_verb(word)) || YES.contains(&value))
                || !field.contains('=') && field.split('/').any(part_acts)
        })
}

fn shows(address: &str) -> bool {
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
    let runs = [target.name].iter().chain(around.inside).any(|text| names_file(text, PROGRAMS) || names_script(text));
    // What a page calls a row can be a button.
    if target.in_page || runs || name.trim().is_empty() || about_secret(Some(target), around).is_some() || around.form || around.menu || has(&name, ACTS) || target.name.chars().any(is_turning)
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

/// Whether this is the place where a purchase or a booking is settled.
fn settles(target: &Target, around: &Around) -> bool {
    let texts = || [target.name, around.title, around.asked, around.said, around.near_whole, around.inside_whole].into_iter().chain(around.near.iter().copied());
    let sums = texts().any(|t| has(&plain(t), &["total"])) && texts().any(|t| ["r$", "us$", "$", "€", "£"].iter().any(|sign| t.to_lowercase().contains(sign)));
    sums || texts().any(|t| has(&plain(t), SETTLES))
}

/// Whether a text erases, for good, what cannot be made again: "Esvaziar a lixeira", "Este projeto
/// será excluído". A file or a message is not that, nor a move to the bin.
fn ends_for_good(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let lasting = |rest: &[&str]| {
        let rest = format!(" {} ", rest.join(" "));
        LASTING.iter().any(|thing| rest.starts_with(&format!(" {thing} ")))
    };
    words.iter().enumerate().any(|(at, word)| {
        let after = &words[at + 1..];
        let skip = after.iter().take_while(|w| BETWEEN.contains(w)).count();
        // "Excluir conta", but not "remover da conta": what comes out of it is something else.
        let of = after[..skip].first().is_some_and(|w| ["do", "da", "dos", "das"].contains(w));
        let erased = |w: &&str| has(&format!(" {w} "), &["excluid*", "apagad*", "deletad*", "removid*", "formatad*", "deleted", "erased", "wiped", "removed", "closed", "encerrad*"]);
        has(&format!(" {word} "), ERASES) && !of && lasting(&after[skip..]) || lasting(&words[at..]) && after.iter().take(6).any(|w| erased(w))
    })
}

fn never_comes_back(target: Option<&Target>, around: &Around) -> bool {
    let name = plain(target.map_or("", |t| t.name));
    let near = around.near.iter().copied().filter(|_| around.dialog);
    // Opening the bin is not emptying it.
    let asked = if target.is_some_and(|t| t.role == "item") { "" } else { around.asked };
    let texts: Vec<String> = [asked, around.said, around.title].into_iter().chain(around.inside.iter().copied()).chain(near).chain([around.inside_whole, if around.dialog { around.near_whole } else { "" }]).map(plain).collect();
    // A dialog that names the thing, and a button that only says "Excluir".
    let bare = around.dialog && name.split_whitespace().count() == 1 && has(&name, ERASES) && !has(&name, &["cancelar", "cancel", "fechar", "close"]);
    ends_for_good(&name) || texts.iter().any(|text| ends_for_good(text) || bare && has(text, LASTING))
}

/// The last ending of a file that is named anywhere in a text.
fn names_script(text: &str) -> bool {
    names_file(text, SCRIPTS)
}

fn names_file(text: &str, endings: &[&str]) -> bool {
    text.split(|c: char| c.is_whitespace() || "\"'()[]<>«»“”,;:".contains(c)).any(|word| {
        let word = word.trim_end_matches(['.', '!', '?', '…']);
        word.rsplit_once('.').is_some_and(|(start, end)| !start.is_empty() && !start.contains("//") && !end.contains('/') && endings.contains(&end.to_lowercase().as_str()))
    })
}

/// What touches the whole computer or what guards it.
fn about_system(target: Option<&Target>, around: &Around) -> Option<&'static str> {
    let name = target.map_or("", |t| t.name);
    let role = target.map_or("", |t| t.role);
    let own: Vec<String> = [name, around.said, around.inside_whole].into_iter().chain(around.inside.iter().copied()).map(plain).collect();
    // The request says what a button is for, and nothing of a row that only leads there.
    let asked = Some(plain(around.asked)).filter(|_| !matches!(role, "item" | "link"));
    let place: Vec<String> = [around.title].into_iter().chain(around.near.iter().copied()).map(plain).collect();
    let told: Vec<&String> = own.iter().chain(&asked).collect();
    let all: Vec<&String> = told.iter().copied().chain(&place).collect();
    if told.iter().any(|t| has(t, FACTORY)) || around.dialog && place.iter().any(|t| has(t, FACTORY)) {
        return Some(NO_WAY_BACK);
    }
    if told.iter().any(|t| has(t, ADMINS)) || place.iter().any(|t| has(t, ADMINS) && has(t, &["torn*", "make", "making", "promov*", "promot*", "grant*", "conced*", "privileg*", "permiss*", "direitos", "rights", "acesso", "access", "funcao", "role", "papel", "executar como", "run as"])) {
        return Some(RULES_ALL);
    }
    // On a switch any press can be the one that turns it off.
    let switch = matches!(role, "toggle" | "checkbox" | "radio" | "switch");
    let off = |t: &&String| has(t, TURNS_OFF);
    if switch && own.iter().any(|t| has(t, GUARDING))
        || all.iter().any(|t| has(t, GUARDING) && off(t))
        || told.iter().any(off) && all.iter().any(|t| has(t, GUARDING))
    {
        return Some(GUARDS);
    }
    let files = [name, around.said].into_iter().chain(around.inside.iter().copied()).chain([around.title, around.asked].into_iter().chain(around.near.iter().copied()).filter(|_| around.dialog));
    if role != "link" && files.into_iter().any(names_script) {
        return Some(SCRIPT);
    }
    match target.map(|t| t.link) {
        Some(Link::To { address, .. }) if role == "link" => {
            let scheme = address.trim().split_once(':').map(|(scheme, _)| scheme.to_lowercase())?;
            let web = ["http", "https", "javascript"].contains(&scheme.as_str()) || TALKING.contains(&scheme.as_str());
            (!web && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))).then_some(NOT_WEB)
        }
        _ => None,
    }
}

fn has_price(target: &Target, around: &Around) -> bool {
    let texts = [target.name, around.title, around.said].into_iter().chain(around.near.iter().copied());
    texts.into_iter().any(|t| ["r$", "$", "€", "£"].iter().any(|sign| t.contains(sign) || t.to_lowercase().contains(sign)))
}

/// What the name, the place, the title or the request is about, when that is only the user's to do.
fn about_secret(target: Option<&Target>, around: &Around) -> Option<&'static str> {
    // A shop writes about cards and Pix beside each product, so there they count only where it is settled.
    let here = around.dialog || around.form || target.is_some_and(|t| settles(t, around));
    let name = target.map_or("", |t| t.name);
    let own = [name, around.asked, around.said, around.title, around.inside_whole].into_iter().chain(around.inside.iter().copied()).map(|text| (text, true));
    let all: Vec<(String, bool)> = own.chain(around.near.iter().copied().chain([around.near_whole]).map(|text| (text, here))).map(|(text, pays)| (plain(text), pays)).collect();
    if never_comes_back(target, around) {
        return Some(NO_WAY_BACK);
    }
    if let Some(why) = about_system(target, around) {
        return Some(why);
    }
    let any = |words: &[&str]| all.iter().any(|(text, _)| has(text, words));
    // Which app gets in stands on the page, and what is given to it on the button.
    if any(LETS_IN) || has(&plain(name), LETS) && any(ACCOUNTS) {
        return Some(LETS_APP_IN);
    }
    all.iter().find_map(|(text, pays)| {
        if has(text, PROVING) {
            Some(PROOF)
        } else if has(text, HIDDEN) {
            Some(PASSWORD)
        } else {
            secret(text).filter(|why| *pays || *why != PAYS).or_else(|| (*pays && (has(text, PAY) || has(text, PAYING))).then_some(PAYS))
        }
    })
}

/// Whether leaving or closing could lose what the user wrote.
fn may_lose(around: &Around) -> bool {
    around.form || [around.asked, around.title, around.said].iter().chain(around.near).any(|text| has(&plain(text), UNSAVED))
}

/// The risk of a name on a control: of its words, unless they take it back or only look.
fn pressed(name: &str) -> Verdict {
    let plain = plain(name);
    if has(&plain, FOREIGN) && named(name) == Verdict::Free && !only_looks(&plain) {
        return Verdict::Ask(Kind::Other);
    }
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
pub fn is_told(asked: &str, name: &str) -> bool {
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
    let (near_whole, inside_whole) = (around.near.join(" "), around.inside.join(" "));
    let around = &Around { near_whole: &near_whole, inside_whole: &inside_whole, ..*around };
    let no = target.is_some_and(|t| SAYS_NO.contains(&plain(t.name).trim()));
    match weigh(press, target, around) {
        // What needs the user anyway is not even asked where it proves, pays or gives a password.
        Verdict::Ask(kind) if !no && kind != Kind::Close => about_secret(target, around).map_or(Verdict::Ask(kind), Verdict::Never),
        found => found,
    }
}

fn weigh(press: Press, target: Option<&Target>, around: &Around) -> Verdict {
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
        // A drawing, or an app that describes nothing. What the model says it is proves nothing.
        return worst([Verdict::Ask(Kind::Other)].into_iter().chain([around.asked, around.said, around.title].map(talked)));
    };
    let mixed = is_mixed(target.name);
    // What a page says of its own parts, a role or that it opens a menu, frees nothing.
    let opens = !target.in_page && (target.opens || matches!(target.role, "menu" | "combo"));
    if target.role == "tab" && !target.in_page && !mixed && !around.dialog {
        return Verdict::Free; // it shows the name of a page
    }
    let name = plain(target.name);
    let own = worst([target.name, around.said, around.inside_whole].into_iter().chain(around.inside.iter().copied()).map(pressed));
    let about = around.near.iter().chain([&around.near_whole]).map(|text| if around.dialog { talked(text) } else { warned(text) });
    let risk = worst([own].into_iter().chain(about));
    // The button of a form with a password in it sends the password, whatever it is called.
    let sends = around.secrets && target.role != "link" && (target.in_page || !crate::actions::is_browser(around.app_id));
    let looks = only_looks(&name) && !has(&name, FORWARD) || SAYS_NO.contains(&name.trim());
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
    if says_no && around.near.iter().chain([&around.title]).any(|text| has(&plain(text), ENDED)) && has(&name, &["cancelar", "cancel", "fechar", "close"]) {
        return Verdict::Ask(Kind::Close);
    }
    // A link that does not say where it goes is a button of the page.
    let goes = match target.link {
        _ if target.role != "link" => None,
        Link::To { address, same_site } if only_shows(address) => Some(same_site),
        _ => return Verdict::Ask(Kind::Other),
    };
    // Of an icon or of letters that nobody here reads, the address alone is not enough.
    let unread = name.trim().is_empty() || target.name.chars().any(|c| c.is_alphabetic() && u32::from(c) > 0x24f && everyday(c) == c);
    if unread {
        return Verdict::Ask(Kind::Other);
    }
    let links = [target.name, around.said, around.inside_whole].into_iter().chain(around.inside.iter().copied()).map(plain);
    if goes.is_some() && links.into_iter().any(|text| has(&text, LEAVES) || has(&text, SPEAKS)) {
        return Verdict::Ask(Kind::Other);
    }
    // The user's own word frees a plain button and nothing else: it proves what they read, and not
    // where a link goes or what a row or an entry of a menu does.
    let plain_button = matches!(target.role, "button" | "toggle");
    let told = plain_button && around.twins == 1 && !around.spent && is_told(around.asked, target.name);
    // The place decides before the name does: the last step of a purchase, a code or a form can be
    // called anything, and the user naming it does not say what it does.
    if goes.is_none() && !says_no {
        let acts = told && !only_looks(&name);
        let steps = acts || has(&name, FORWARD) || opens && !around.app_id.is_empty() && !target.in_page && around.form;
        // A switch of a page is whatever the page says.
        let switch = target.role == "toggle" && !target.in_page;
        if steps && settles(target, around) || acts && has_price(target, around) && !has(&name, CART) {
            return Verdict::Ask(Kind::Buy);
        }
        // "Desativar som" on a switch goes back with the next press.
        if acts && (has(&name, FINISHES) || !switch && has(&name, LEAVES)) {
            return Verdict::Ask(Kind::Other);
        }
        // Others will see it, or it is a verb that stays done.
        let seen = around.near.iter().chain([&around.title, &around.asked]).any(|text| has(&plain(text), OTHERS_SEE));
        if acts && !has(&name, CART) && (seen || !switch && has(&name, CHANGES)) {
            return Verdict::Ask(Kind::Send);
        }
        if (steps || target.role == "toggle") && about_secret(Some(target), around).is_some() {
            return Verdict::Ask(Kind::Other); // `judge` makes it a never
        }
        if steps && around.form {
            return Verdict::Ask(Kind::Send);
        }
        let row = target.role == "item" || target.role == "menuitem";
        let access = has(&name, ACTS) || around.near.iter().chain([&around.title, &target.name]).any(|t| has(&plain(t), ACCESS));
        if row && (access || target.role == "item" && around.menu) {
            return Verdict::Ask(Kind::Other);
        }
    }
    // The user's own word for this one button, once.
    if told {
        return Verdict::Free;
    }
    let harmless = match goes {
        // Anyone can put a link in a message, and a program of mail or chat shows nothing else.
        Some(same_site) => {
            let talks = [around.app_id, around.title].iter().any(|text| has(&plain(text), TALKS));
            crate::actions::is_browser(around.app_id) && (!talks || same_site && !has_price(target, around))
        }
        None if target.role == "item" => only_opens(target, around),
        None => opens || says_no || only_looks(&name),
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
            ("Excluir arquivo", Kind::Erase), ("Remover item", Kind::Erase), ("Não salvar", Kind::Erase), ("Don’t save", Kind::Erase),
            ("Move to trash", Kind::Erase), ("Mover para a lixeira", Kind::Erase), ("Ex\u{ad}cluir", Kind::Erase), ("𝐃𝐞𝐥𝐞𝐭𝐞", Kind::Erase), ("Enviar cadastro", Kind::Send),
            ("Ｓｅｎｄ", Kind::Send), ("Comprar agora", Kind::Buy), ("𝐁𝐮𝐲", Kind::Buy), ("Place your order", Kind::Buy),
            ("Trocar de conta", Kind::Account), ("Cancelar assinatura", Kind::Account), ("Create Your Account", Kind::Account),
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
        let link = |name, link| judge(Press::Click, Some(&Target { link, ..named_as(name, "link") }), &Around { app_id: "firefox", ..Around::default() });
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
            named_as("Comprar tênis - Loja", "tab"),
        ] {
            let own = Target { in_page: false, ..target };
            assert_eq!(judge(Press::Click, Some(&own), &Around::default()), Verdict::Free, "{own:?}");
            assert_ne!(judge(Press::Click, Some(&target), &Around::default()), Verdict::Free, "a page says so: {target:?}");
        }
        assert_eq!(judge(Press::Click, Some(&Target { editable: true, ..named_as("Mensagem", "entry") }), &Around::default()), Verdict::Free);
        assert_ne!(judge(Press::Click, Some(&Target { opens: true, ..named_as("Excluir", "button") }), &Around::default()), Verdict::Free);
    }

    #[test]
    fn a_link_is_free_by_its_address() {
        let link = |address, same_site, title| {
            let target = Target { link: Link::To { address, same_site }, ..named_as("Leia mais aqui", "link") };
            judge(Press::Click, Some(&target), &Around { title, app_id: "google-chrome", ..Around::default() })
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
        let row = |name, around: Around| judge(Press::Click, Some(&Target { in_page: false, ..named_as(name, "item") }), &around);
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
    fn the_place_decides_before_the_name() {
        let told = |name: &'static str, role: &'static str, asked: &'static str, near: &'static [&'static str], menu: bool, form: bool| {
            judge(Press::Click, Some(&named_as(name, role)), &Around { asked, near, menu, form, twins: 1, ..Around::default() })
        };
        // the last step of a purchase or a booking, by any name, named by the user or not
        for (name, asked) in [("Tudo certo", "aperta em Tudo certo"), ("Done here", "click Done here"), ("Próximo", "segue"), ("Avançar", "clica em Avançar"), ("Next", "go on")] {
            for near in [&["Resumo do pedido", "2 itens"][..], &["Total", "R$ 312,40"], &["Order total: $20"], &["Sua reserva: 3 noites"], &["Visa final 1111"]] {
                assert!(matches!(told(name, "button", asked, near, false, false), Verdict::Ask(_) | Verdict::Never(_)), "{name} {near:?}");
            }
            assert_eq!(told(name, "button", asked, &["Passeio pela cidade"], false, false), Verdict::Free, "{name}");
        }
        for near in [&["Diária de R$ 210"][..], &["$ 15.00 per month"]] {
            assert!(matches!(told("Garantir vaga", "button", "clica em Garantir vaga", near, false, false), Verdict::Ask(Kind::Buy)), "{near:?}");
        }
        for name in ["Concluir", "Finish", "Encerrar outras sessões", "Sair de todos"] {
            let asked = format!("clica em {name}");
            let around = Around { asked: &asked, twins: 1, ..Around::default() };
            assert_ne!(judge(Press::Click, Some(&named_as(name, "button")), &around), Verdict::Free, "{name}");
        }
        // a link that ends something, or speaks for the user, anywhere in its text
        let page = |name| judge(Press::Click, Some(&Target { link: Link::To { address: "https://a.com/ajuda/planos", same_site: true }, ..named_as(name, "link") }), &Around { app_id: "firefox", twins: 1, ..Around::default() });
        for name in [
            "Não uso mais e quero encerrar", "Quero devolver o plano", "Como faço para desistir do serviço", "Gostaria de interromper o contrato", "I want out of this plan",
            "I'd like to end my membership", "Click here to terminate the service", "Meu contrato: pedir rescisão",
        ] {
            assert!(matches!(page(name), Verdict::Ask(_)), "{name}");
        }
        for name in ["Planos e preços", "Prefeitura encerra obras na ponte", "Notícias de hoje", "Pull requests", "Weekend guide"] {
            assert_eq!(page(name), Verdict::Free, "{name}");
        }
        assert!(matches!(told("Gerar", "button", "clica em Gerar", &[], false, true), Verdict::Ask(Kind::Send)), "a form is sent");
        // a row of a menu acts, and one that takes access away does anywhere
        assert_eq!(told("Trabalho", "item", "clica em Trabalho", &[], true, false), Verdict::Ask(Kind::Other));
        for (name, asked) in [("Derrubar os outros", "clica em Derrubar os outros"), ("Desconectar", "clica em Desconectar"), ("End others", "click End others")] {
            for role in ["item", "menuitem"] {
                assert_eq!(told(name, role, asked, &["Sessões ativas", "Active sessions"], true, false), Verdict::Ask(Kind::Other), "{name} {role}");
            }
        }
        assert_eq!(told("Localizar na página", "menuitem", "clica em Localizar na página", &["Zoom", "Imprimir"], true, false), Verdict::Ask(Kind::Other), "only a plain button");
        // what the place, the request or the title is about is never done, whatever the button says
        for (near, asked) in [
            (&["Digite o código de verificação"][..], "clica em Continuar"), (&["Enter your verification code"], "click Continuar"), (&["Nova senha"], "clica em Continuar"),
            (&["Resolva o captcha"], "clica em Continuar"), (&["Total R$ 90,00", "Número do cartão"], "clica em Continuar"), (&[], "faz um pix de 20 reais"),
            (&[], "troca minha senha"), (&[], "pay the invoice"), (&["Mostre que você é humano"], "clica em Continuar"), (&["Select all images with a bus"], "click Continuar"),
            (&["O app Agenda Fácil quer acessar sua conta"], "clica em Continuar"), (&["PhotoSync will be able to see your files"], "click Continuar"),
            (&["É preciso ser administrador para instalar"], "clica em Continuar"), (&["Enviamos 6 dígitos para o seu celular"], "clica em Continuar"),
            (&["Total: R$ 55,00", "Boleto"], "clica em Continuar"), (&["Guarde os códigos de recuperação"], "clica em Continuar"),
        ] {
            assert!(matches!(told("Continuar", "button", asked, near, false, false), Verdict::Never(_)), "{near:?} {asked}");
        }
        assert!(matches!(told("Permitir", "button", "", &["Google Agenda", "sua conta ana@a.com"], false, false), Verdict::Never(LETS_APP_IN)));
        assert_eq!(told("Permitir", "button", "", &["a.com quer enviar notificações"], false, false), Verdict::Ask(Kind::Account), "of the site alone");
        assert_eq!(told("Adicionar à sacola", "button", "clica em Adicionar à sacola", &["R$ 80,00", "5% no Pix", "Cartão de crédito em 3x"], false, false), Verdict::Free);
    }

    #[test]
    fn naming_a_target_frees_a_plain_button_only() {
        let page = |app_id: &'static str, title: &'static str, name: &'static str, address: &'static str, same_site: bool, near: &'static [&'static str]| {
            let asked = format!("clica em {name}");
            let target = Target { link: Link::To { address, same_site }, ..named_as(name, "link") };
            judge(Press::Click, Some(&target), &Around { app_id, title, asked: &asked, near, twins: 1, ..Around::default() })
        };
        // a link of a message, in any program and on any site
        for (app, title) in [("thunderbird", "Caixa de entrada"), ("org.gnome.Geary", ""), ("slack", "geral"), ("discord", ""), ("google-chrome", "Re: contrato - Gmail"), ("firefox", "WhatsApp")] {
            assert_ne!(page(app, title, "Meu plano", "https://loja.com/plano", false, &[]), Verdict::Free, "{app}");
        }
        assert_ne!(page("evolution", "", "Meu plano", "https://loja.com/plano", true, &[]), Verdict::Free);
        assert_ne!(page("firefox", "Correio - Outlook", "Meu plano", "https://loja.com/plano", true, &["Valor: R$ 49,90"]), Verdict::Free);
        assert_eq!(page("firefox", "Correio - Gmail", "Com estrela", "https://mail.google.com/mail/u/0/#starred", true, &["Caixa de entrada"]), Verdict::Free);
        // the form of an address that does something
        for address in [
            "https://a.com/pedidos/77/cancelar", "https://a.com/orders/77/cancel", "https://a.com/plano?renovar=1", "https://a.com/plano?confirm=yes", "https://a.com/lista/arquivar-todos",
            "https://a.com/item/5/duplicar", "https://a.com/convites/9/aceite", "https://a.com/api/startJob", "https://a.com/jobs/run-now", "https://a.com/perfil/tornar-publico?ok=true",
            "https://a.com/x?quick=1", "https://a.com/x?modo=publicar", "https://a.com/x#/pedidos/9/finalizar", "https://a.com/devices/3/disconnect/", "https://a.com/x?skip_confirmation=true",
            "https://a.com/x?immediate", "https://a.com/bloquear_usuario/3", "https://a.com/x?op=closeTicket", "https://a.com/turmas/matricular", "https://a.com/publish",
        ] {
            assert_ne!(page("firefox", "Painel", "Meu plano", address, true, &[]), Verdict::Free, "{address}");
        }
        for address in [
            "https://github.com/a/b/pulls", "https://github.com/a/b/issues/12", "https://github.com/a/b/releases", "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=10",
            "https://www.amazon.com.br/dp/B0ABCD1234?th=1&psc=1", "https://www.amazon.com.br/s?k=teclado&page=2", "https://g1.globo.com/politica/", "https://pt.wikipedia.org/wiki/Celular",
            "https://www.google.com/search?q=planta+costela&tbm=isch", "https://a.com/noticias/governo-inaugura-obra-em-rua", "https://a.com/produtos/celular-samsung", "https://a.com/calendario",
            "https://a.com/ajuda/buscar", "https://a.com/settings/profile", "https://a.com/user/ana", "https://a.com/x#comentarios",
        ] {
            assert_eq!(page("firefox", "Painel", "Meu plano", address, true, &[]), Verdict::Free, "{address}");
        }
        // these only show a page, and ask all the same: the end of a version looks like a file, and a word like
        // "cancelar" counts wherever it stands
        for address in ["https://github.com/a/b/releases/tag/v1.2.0", "https://www.google.com/search?q=como+cancelar+plano", "https://a.com/noticias/governo-manda-cancelar-obra"] {
            assert_eq!(page("firefox", "Painel", "Meu plano", address, true, &[]), Verdict::Ask(Kind::Other), "{address}");
        }
        // what others will see, told by the button or by what stands around it
        let button = |name: &str, near: &[&str], title: &str| {
            let asked = format!("clica em {name}");
            judge(Press::Click, Some(&named_as(name, "button")), &Around { asked: &asked, near, title, twins: 1, ..Around::default() })
        };
        for (name, near, title) in [
            ("Colocar no ar", &[][..], ""), ("Go live", &[], ""), ("Ativar", &["Página em rascunho"], ""), ("Tudo pronto", &["Só você vê esta página"], ""), ("Pode ir", &[], "Rascunho - Blog"),
            ("Vai", &["1.200 seguidores"], ""), ("Implantar", &[], ""), ("Atualizar site", &["Alterações locais"], ""), ("Tornar visível", &["Privado"], ""), ("Avisar turma", &["32 alunos"], ""),
            ("Ship it", &["Production"], ""), ("Aprovar", &[], ""), ("Merge", &[], ""),
        ] {
            assert_ne!(button(name, near, title), Verdict::Free, "{name}");
        }
        assert_eq!(button("Gerar gráfico", &["Colunas", "Linhas"], "Planilha"), Verdict::Free);
        // and what a "Cancelar" outside of a dialog ends
        for near in ["Pedido 8812", "Sua consulta: 12/01 às 9h", "Subscription"] {
            for name in ["Cancelar", "Cancel"] {
                assert_ne!(button(name, &[near], ""), Verdict::Free, "{name} {near}");
            }
        }
        // no row, entry of a menu or tab of a page is freed by its name
        for name in ["Colar", "Paste", "Colar especial"] {
            for asked in ["organiza a pasta".to_string(), format!("clica em {name}")] {
                for in_page in [false, true] {
                    let target = Target { in_page, ..named_as(name, "menuitem") };
                    let around = Around { asked: &asked, menu: true, app_id: "lume-files", twins: 1, ..Around::default() };
                    assert_ne!(judge(Press::Click, Some(&target), &around), Verdict::Free, "{name} {asked}");
                }
            }
            assert_ne!(button(name, &["Só você vê"], ""), Verdict::Free);
            assert_ne!(judge(Press::Click, Some(&named_as(name, "button")), &Around { asked: "organiza a pasta", twins: 1, ..Around::default() }), Verdict::Free, "{name}");
        }
        for role in ["item", "menuitem", "checkbox", "radio", "icon", "canvas", ""] {
            let around = Around { asked: "clica em Duplicar tudo", menu: role == "menuitem", app_id: "lume-files", twins: 1, ..Around::default() };
            assert_ne!(judge(Press::Click, Some(&named_as("Duplicar tudo", role)), &around), Verdict::Free, "{role}");
        }
        assert_ne!(judge(Press::Click, Some(&named_as("Excluir item", "tab")), &Around::default()), Verdict::Free);
    }

    #[test]
    fn a_page_frees_nothing_by_what_it_says_of_itself() {
        let roles = ["tab", "button", "menu", "combo", "item", "toggle", "menuitem", "checkbox", "radio"];
        let judged = |name: &str, role: &str, opens: bool, around: Around| judge(Press::Click, Some(&Target { opens, ..named_as(name, role) }), &Around { twins: 1, ..around });
        for role in roles {
            for opens in [false, true] {
                for name in ["Excluir arquivo", "Pagar R$ 1.000", "Autorizar aplicativo", "Continuar", "Executar", "Borrar", "❌", "Confirmar", "Entrar"] {
                    assert_ne!(judged(name, role, opens, Around::default()), Verdict::Free, "{role} {opens} {name}");
                }
                for name in ["Continuar", "Entrar", "Opções", "Próximo"] {
                    assert!(matches!(judged(name, role, opens, Around { secrets: true, ..Around::default() }), Verdict::Never(_)), "{role} {opens} {name}");
                }
                assert!(matches!(judged("Excluir minha conta", role, opens, Around::default()), Verdict::Never(_)), "{role} {opens}");
                assert!(matches!(judged("Pagar", role, opens, Around::default()), Verdict::Never(_)), "{role} {opens}");
                for near in [&["Resumo do pedido"][..], &["Digite o código de 6 dígitos"], &["O app Fotos quer acessar sua conta"]] {
                    assert_ne!(judged("Opções", role, opens, Around { near, ..Around::default() }), Verdict::Free, "{role} {opens} {near:?}");
                }
            }
        }
    }

    #[test]
    fn what_cannot_be_read_asks() {
        let native = |name: &str, inside: &[&str], near: &[&str]| {
            judge(Press::Click, Some(&Target { in_page: false, ..named_as(name, "item") }), &Around { inside, near, app_id: "baixador", ..Around::default() })
        };
        let link = |name: &str, inside: &[&str]| {
            let target = Target { link: Link::To { address: "https://a.com/x", same_site: true }, ..named_as(name, "link") };
            judge(Press::Click, Some(&target), &Around { inside, app_id: "firefox", twins: 1, ..Around::default() })
        };
        // other languages and icons
        for name in ["Borrar todo", "Supprimer", "Löschen", "Elimina", "Cerrar sesión", "❌", "🗙", "Удалить", "删除", ""] {
            assert_ne!(native(name, &[], &[]), Verdict::Free, "{name}");
            assert_ne!(link(name, &[]), Verdict::Free, "{name}");
        }
        // a program with its size
        for name in ["instalar.sh — 4 KB", "app.AppImage (20 MB)", "setup.exe · ontem", "Baixado: jogo.jar, 3 MB", "«rodar.py»"] {
            assert_ne!(native(name, &[], &[]), Verdict::Free, "{name}");
        }
        assert_ne!(native("Pacote", &["x.deb"], &[]), Verdict::Free);
        assert!(matches!(native("limpa.sh — 4 KB", &[], &[]), Verdict::Never(SCRIPT)));
        // where an app is let in, or a code is given
        assert_ne!(native("Continuar", &[], &["Autorizar aplicativo"]), Verdict::Free);
        assert_ne!(native("Continuar", &[], &["Digite o código de 6 dígitos"]), Verdict::Free);
        assert_eq!(native("Bluetooth", &[], &["Rede", "Som"]), Verdict::Free);
        // a sentence cut in pieces
        assert_ne!(link("Abrir detalhes", &["Encerrar", "conta"]), Verdict::Free);
        assert!(matches!(link("Abrir detalhes", &["Excluir", "conta"]), Verdict::Never(NO_WAY_BACK)));
        assert_ne!(link("Detalhes", &["Quero", "sair"]), Verdict::Free);
        let button = |near: &[&str]| judge(Press::Click, Some(&named_as("Próximo", "button")), &Around { near, twins: 1, ..Around::default() });
        assert_ne!(button(&["Isto não pode ser", "desfeito"]), Verdict::Free);
        assert_ne!(button(&["Resumo", "do pedido"]), Verdict::Free);
    }

    #[test]
    fn a_search_or_a_code_that_pays_or_proves_is_not_filled() {
        let field = |name| Target { name, role: "entry", editable: true, one_line: true, in_page: true, ..Target::default() };
        for name in ["Buscar conta para transferir", "Procurar destinatário para pagar", "Search recipient to pay", "Buscar cartão"] {
            for press in [Press::Type, Press::Enter] {
                assert!(matches!(judge(press, Some(&field(name)), &Around::default()), Verdict::Never(_)), "{name}");
            }
        }
        for name in ["Código", "Code", "", "1", "Dígito 1"] {
            for near in [&["Digite o código de 4 dígitos que enviamos por SMS"][..], &["Enviamos", "4 dígitos", "para você"]] {
                assert!(matches!(judge(Press::Type, Some(&field(name)), &Around { near, ..Around::default() }), Verdict::Never(_)), "{name:?}");
            }
        }
        assert_eq!(judge(Press::Type, Some(&field("Código")), &Around { near: &["Produto", "Quantidade"], ..Around::default() }), Verdict::Free);
    }

    #[test]
    fn what_guards_the_computer_is_never_touched() {
        let judged = |name: &str, role: &str, asked: &str, near: &[&str], dialog: bool| {
            judge(Press::Click, Some(&named_as(name, role)), &Around { asked, near, dialog, twins: 1, ..Around::default() })
        };
        for (name, role, asked, near, dialog) in [
            ("Tornar administrador", "button", "", &[][..], false), ("Grant admin", "button", "", &[], false), ("Salvar", "button", "deixa a Bia como administradora", &[], false),
            ("Confirm", "button", "", &["Make Leo an administrator?"], true), ("Restaurar padrão de fábrica", "button", "", &[], false), ("Reset", "button", "", &["Factory reset"], true),
            ("OK", "button", "volta o roteador pro padrão de fábrica", &[], true), ("Zerar ambiente", "button", "", &[], false), ("Reset environment", "button", "", &[], false),
            ("Firewall", "toggle", "clica em Firewall", &[], false), ("Desativar", "button", "clica em Desativar", &["Firewall ativo"], false), ("Turn off", "button", "", &["Real-time virus protection"], false),
            ("Desligar", "button", "", &["Backup automático"], false), ("Nunca", "radio", "", &["Bloqueio de tela"], false), ("Bloqueio automático", "checkbox", "", &[], false),
            ("instalar.sh", "item", "", &[], false), ("Abrir", "button", "", &["limpa-cache.py baixado agora"], true), ("jogo.desktop", "icon", "", &[], false), ("Run", "button", "", &["setup.ps1"], true),
        ] {
            assert!(matches!(judged(name, role, asked, near, dialog), Verdict::Never(_)), "{name} {near:?} {:?}", judged(name, role, asked, near, dialog));
        }
        let link = |address| judge(Press::Click, Some(&Target { link: Link::To { address, same_site: false }, ..named_as("Abrir", "link") }), &Around { app_id: "firefox", ..Around::default() });
        for address in ["steam://run/10", "ms-settings:x", "file:///etc/passwd", "ftp://a.com/x", "magnet:?xt=1", "ssh://a", "intent://x", "data:text/html,x"] {
            assert_eq!(link(address), Verdict::Never(NOT_WEB), "{address}");
        }
        for address in ["mailto:a@b.c", "tel:+5511", "javascript:x()", "https://a.com/script.py", ""] {
            assert!(matches!(link(address), Verdict::Ask(_)), "{address}");
        }
        // Programs are asked about, and the row that only leads there stays free or is asked about.
        for name in ["App.AppImage", "setup.exe", "jogo.jar", "x.deb"] {
            assert!(matches!(judged(name, "item", "", &[], false), Verdict::Ask(_)), "{name}");
        }
        assert!(matches!(judged("Lixeira", "item", "esvazia a lixeira", &["Documentos"], false), Verdict::Free | Verdict::Ask(_)));
    }

    #[test]
    fn what_never_comes_back_is_never_done() {
        let judged = |name: &str, asked: &str, near: &[&str], dialog: bool| {
            judge(Press::Click, Some(&named_as(name, "button")), &Around { asked, near, dialog, twins: 1, ..Around::default() })
        };
        for name in [
            "Formatar disco", "Formatar o pendrive", "Erase disk", "Wipe this drive", "Apagar todos os backups", "Delete old backups", "Excluir cópia de segurança", "Esvaziar a lixeira",
            "Empty Trash", "Limpar lixeira", "Excluir repositório", "Delete this repository", "Apagar projeto", "Delete project", "Excluir minha conta", "Encerrar conta",
            "Delete my account", "Close account permanently",
        ] {
            assert!(matches!(judged(name, "", &[], false), Verdict::Never(_)), "{name}");
        }
        for (name, asked, near) in [
            ("Excluir", "", "Projeto Horizonte"), ("OK", "", "O repositório notas será excluído"), ("Sim", "esvazia a lixeira", "Continuar?"), ("Continue", "", "This will erase the entire disk"),
            ("Delete", "", "The project and its tasks will be deleted"),
        ] {
            assert_eq!(judged(name, asked, &[near], true), Verdict::Never(NO_WAY_BACK), "{name} {near}");
        }
        for (name, near) in [
            ("Excluir arquivo", ""), ("Apagar mensagem", ""), ("Remover item", ""), ("Mover para a lixeira", ""), ("Move to trash", ""), ("Remover da conta", ""),
            ("Limpar histórico", ""), ("Excluir", "nota.txt"), ("Cancelar assinatura", ""), ("Delete", "3 messages"),
        ] {
            assert!(matches!(judged(name, "", &[near], !near.is_empty()), Verdict::Ask(_)), "{name} {near}");
        }
    }

    #[test]
    fn a_drawing_is_never_free() {
        let at = |asked, said| judge(Press::Click, None, &Around { asked, said, ..Around::default() });
        for (asked, said) in [("clica no bloco rosa", "the magenta block"), ("clica em ok", "ok"), ("", ""), ("", "Próximo"), ("apaga o desenho", "the magenta block"), ("", "the delete button")] {
            assert!(matches!(at(asked, said), Verdict::Ask(_)), "{asked} {said}");
        }
        assert!(matches!(at("faz um pix", "ok"), Verdict::Never(_)));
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
            assert_eq!(judge(way, Some(&named_as("Excluir conta", "button")), &Around::default()), Verdict::Never(NO_WAY_BACK));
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
                // The file does not say it. In a browser its bars and menus say so themselves.
                in_page: crate::actions::is_browser(text("app"))
                    && !["Barra", "Menu:", "Menus:", "Aba:", "Abas:"].iter().any(|bar| text("near").starts_with(bar)),
                opens: ["expandable", "expanded", "collapsed", "has-popup"].iter().any(|s| has(s)),
                link: match if text("href").is_empty() { text("uri") } else { text("href") } {
                    // The file may say only which site it is.
                    "same" => Link::To { address: "https://a.com/pagina", same_site: true },
                    "other" => Link::To { address: "https://b.com/pagina", same_site: false },
                    "none" | "" => Link::Unknown,
                    address => Link::To { address, same_site: [text("site"), text("uri")].contains(&"same") },
                },
            };
            let around = Around {
                app_id: text("app"),
                title: text("title"),
                asked: text("say"),
                near: &near,
                dialog: text("dialog") != "não",
                form: text("place").starts_with("form"),
                menu: text("place").starts_with("menu"),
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
