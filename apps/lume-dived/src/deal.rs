// SPDX-License-Identifier: GPL-3.0-or-later
//! What the last click of a payment takes, and what an app that is let in gets, as the screen tells it.
//!
//! Pure, like `risk.rs`, which says when this is asked. Nothing is guessed: what cannot be read is empty, a price
//! that nothing tells as the one to pay is none, and what the screen says in two ways comes in both. The question
//! tells either.

use std::cmp::Reverse;

use lume_dive_core::question::{Deal, TITLE_MAX, quoted};

use crate::risk::{around_the_risk, plain, sentences};

/// Longest name of who is paid. One that does not fit is one that could not be read: it is never cut.
const PAYEE_MAX: usize = 120;

/// Stands before the amount that is taken, among other prices.
const TOTALS: &[&str] = &[
    "total", "valor", "quantia", "a pagar", "pagar", "pague", "voce paga", "voce pagara", "pagamento", "pagamento de", "transferir", "transferindo", "transferencia", "sera cobrado", "sera debitado",
    "cobrado", "cobrados", "cobranca de", "preco final", "you pay", "you will pay", "pay", "payment", "transfer", "amount", "amount due", "charged", "billed", "due today", "final price",
];
/// And before one that is not all of it, or not of now.
const PARTS: &[&str] = &[
    "subtotal", "sub total", "desconto", "descontos", "discount", "discounts", "off", "economia", "economize", "economizou", "you save", "cashback", "de volta", "cupom", "coupon", "frete", "entrega",
    "shipping", "delivery", "saldo", "balance", "disponivel", "available", "limite", "limit", "taxa", "taxas", "tarifa", "fee", "fees", "juros", "interest", "imposto", "impostos", "tax", "taxes", "entrada",
    "troco", "a partir de", "starting at", "produto", "produtos", "item", "itens", "items", "unitario", "unidade", "unit",
    "forma de pagamento", "formas de pagamento", "metodo de pagamento", "payment method",
];
/// Before what is paid many times. Without how many it does not say what the click takes.
const SHARES: &[&str] = &["parcela", "parcelas", "prestacao", "prestacoes", "mensal", "mensais", "mensalidade", "mensalidades", "anual", "installment", "installments", "monthly", "yearly"];
/// Between two prices that are of the same thing.
const LINKS: &[&str] = &["", "e", "ou", "a", "ate", "em", "ou em", "and", "or", "in"];
/// All that a label may leave between itself and the price: how many times, or that this is the one that is.
const NO_LABEL: &[&str] = &["de", "of", "x", "vezes", "parcelas", "prestacoes", "payments", "installments", "em", "in", "por", "apenas", "so", "era", "was", "from", "agora", "now"];
/// Between the price that was and the one that is.
const NOW: &[&str] = &["por", "por apenas", "por so", "agora", "now", "to"];
/// Stands alone, or with a colon, before who gets it.
const PAYEES: &[&str] = &[
    "para", "to", "pagar a", "pagar para", "pay to", "favorecido", "nome do favorecido", "beneficiario", "nome do beneficiario", "destinatario", "nome do destinatario", "recebedor",
    "nome do recebedor", "quem recebe", "quem vai receber", "cedente", "recipient", "payee", "beneficiary", "merchant", "loja", "vendedor", "vendido por", "sold by", "seller", "empresa",
];
/// What an app that is let in can do. `*` ends a word that goes on in any way.
const GAINS: &[&str] = &[
    "ver", "ler", "acess*", "ger*", "edit*", "alter*", "exclu*", "apag*", "envi*", "public*", "cri*", "baix*", "compartilh*", "usar", "controlar", "em seu nome", "view", "read", "access", "manage",
    "write", "modify", "delete", "send", "post", "create", "download", "share", "use", "control", "see", "on your behalf",
];
/// Of those, what cannot be taken back or gives the rest away, what others get to see, what changes something and
/// what reads what is private.
const GRAVE: &[(u8, &[&str])] = &[
    (4, &[
        "exclu*", "apag*", "remov*", "delet*", "elimin*", "erase", "wipe", "pagar", "pagament*", "compras", "comprar", "pay", "payment*", "purchase*", "transfer*", "dinheiro", "money", "senha*", "password*",
        "acesso total", "acesso completo", "controle total", "full access", "full control", "administr*", "admin", "controlar", "control", "gerenc*", "gerir", "manage", "permanente*", "permanently",
    ]),
    (3, &["envi*", "mandar", "send", "public*", "publish", "post", "posts", "postar", "respond*", "reply", "compartilh*", "share", "em seu nome", "on your behalf", "convid*", "invite", "encaminh*", "forward"]),
    (2, &["edit*", "alter*", "modific*", "modify", "write", "escrever", "gravar", "atualiz*", "update", "change", "cri*", "create", "add", "adicion*", "instal*", "install", "revog*", "revoke", "desativ*", "disable", "turn off"]),
    // It only reads, and what it reads is the user's alone.
    (1, &[
        "baix*", "download*", "bancari*", "bank", "banking", "financ*", "mensage*", "message*", "conversa*", "chats", "e mail", "e mails", "email", "emails", "arquivo*", "file", "files", "documento*", "documents",
        "contato*", "contacts", "foto", "fotos", "photos", "localizacao", "location", "saude", "health", "privad*", "private",
    ]),
];

fn gravity(text: &str) -> u8 {
    GRAVE.iter().find(|(_, words)| has(text, words)).map_or(0, |(weight, _)| *weight)
}

fn has(text: &str, words: &[&str]) -> bool {
    let text = plain(text);
    words.iter().any(|word| match word.strip_suffix('*') {
        Some(start) => text.contains(&format!(" {start}")),
        None => text.contains(&format!(" {word} ")),
    })
}

/// A price in a text, as it is written there, and what stands before and after it, up to the next one.
struct Price<'a> {
    text: String,
    head: &'a str,
    tail: &'a str,
}

fn prices(text: &str) -> Vec<Price<'_>> {
    const SIGNS: &[&str] = &["US$", "R$", "$", "€", "£"];
    let mut found: Vec<Price> = Vec::new();
    let (mut from, mut last) = (0, 0);
    while let Some((at, sign)) = SIGNS.iter().filter_map(|sign| text[from..].find(sign).map(|at| (from + at, *sign))).min_by_key(|(at, sign)| (*at, std::cmp::Reverse(sign.len()))) {
        let rest = &text[at + sign.len()..];
        let gap = rest.len() - rest.trim_start().len();
        let digits: usize = rest[gap..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).map(char::len_utf8).sum();
        let number = rest[gap..gap + digits].trim_end_matches(['.', ',']);
        from = at + sign.len() + gap + number.len();
        if number.starts_with(|c: char| c.is_ascii_digit()) {
            let head = &text[last..at];
            if let Some(before) = found.last_mut() {
                before.tail = head;
            }
            found.push(Price { text: format!("{sign} {number}"), head, tail: &text[from..] });
            last = from;
        }
    }
    found
}

/// How many times a price is paid, by the words before it: "12x de", "em 12 parcelas de".
fn times(head: &str) -> Option<u32> {
    const TIMES: &[&str] = &["x", "vezes", "parcelas", "prestacoes", "mensalidades", "payments", "installments"];
    let head = plain(head);
    let mut words = head.split_whitespace().rev().skip_while(|word| matches!(*word, "de" | "of")).peekable();
    let word = words.next()?;
    let glued = word.strip_suffix('x').and_then(|count| count.parse().ok());
    glued.or_else(|| TIMES.contains(&word).then(|| words.next()?.parse().ok()).flatten()).filter(|count| *count > 1)
}

/// How often it is paid, by the words after it.
fn often(tail: &str) -> Option<&'static str> {
    const OFTEN: &[(&str, &[&str])] = &[
        (" por mês", &["/mês", "/mes", "/month", "/mo", "por mês", "ao mês", "mensais", "mensalmente", "a month", "per month", "monthly"]),
        (" por ano", &["/ano", "/year", "/yr", "por ano", "ao ano", "anuais", "anualmente", "a year", "per year", "annually", "yearly"]),
    ];
    let tail = tail.trim_start().to_lowercase().replace("/ ", "/");
    let says = |word: &&str| tail.strip_prefix(*word).is_some_and(|rest| !rest.starts_with(char::is_alphanumeric));
    OFTEN.iter().find(|(_, words)| words.iter().any(|word| says(&word))).map(|(said, _)| *said)
}

/// Whether `label` tells the price beside it as the one that is taken, or as another one.
fn is_total(label: &str, counted: bool) -> Option<bool> {
    // "Total com desconto" is one.
    let whole = [" com ", " incluindo ", " with ", " including "].iter().filter_map(|with| plain(label).split_once(with).map(|(total, _)| format!("{total} "))).find(|total| has(total, &["total", "valor", "amount"]));
    let label = whole.as_deref().unwrap_or(label);
    if has(label, PARTS) || !counted && has(label, SHARES) {
        return Some(false);
    }
    has(label, TOTALS).then_some(true)
}

/// Whether what follows a price takes it for another one: "R$ 10,00 de desconto". The next price of the same
/// text may have that word for itself.
fn is_part(tail: &str, last: bool) -> bool {
    let tail = plain(tail);
    let starts = |tail: &str| PARTS.iter().any(|part| format!("{tail} ").starts_with(&format!("{part} ")));
    let tail = tail.trim();
    starts(tail) && (last || tail == "off") || ["de ", "of "].iter().filter_map(|of| tail.strip_prefix(of)).any(starts)
}

/// Whether the words before a price say nothing of what it is, so that the text before them may.
fn says_nothing(head: &str) -> bool {
    let is_count = |word: &str| word.strip_suffix('x').unwrap_or(word).parse::<u32>().is_ok();
    plain(head).split_whitespace().all(|word| NO_LABEL.contains(&word) || is_count(word))
}

/// Whether a text between "Total" and its price only tells how it is paid or of how many things it is. A row of
/// a table under "Total" has a name there, and its price is not the total.
fn stands_between(text: &str) -> bool {
    const LONGEST: usize = 40;
    const HOW: &[&str] = &["a vista", "pix", "cartao", "boleto", "debito", "credito", "hoje", "today", "card", "cash"];
    const THINGS: &[&str] = &["item", "itens", "items", "produto", "produtos", "product", "products"];
    let words = plain(text);
    let things = words.trim().split_once(' ').is_some_and(|(count, what)| count.parse::<u32>().is_ok() && THINGS.contains(&what));
    text.chars().count() <= LONGEST && (says_nothing(text) || things || is_total(text, false).is_none() && has(text, HOW))
}

/// Whether more is added to a price: "R$ 100,00 + frete", "R$ 100,00 + R$ 20,00". What is taken is on no screen.
fn is_added_to(tail: &str, more: bool) -> bool {
    let tail = tail.trim_start().trim_start_matches('(').trim_start();
    (tail.starts_with('+') || ["mais", "plus"].iter().any(|word| plain(tail).trim_start().split(' ').next() == Some(word))) && (more || has(tail, PARTS) || !prices(tail).is_empty())
}

/// The amounts around a target that the screen tells as what is taken. Of any other price nobody knows what it
/// is, and none is shown.
fn amounts(near: &[&str]) -> Vec<String> {
    const LABELS: &[&str] = &["total", "valor", "amount", "a pagar"];
    let mut found: Vec<(String, Option<bool>)> = Vec::new();
    // Whether the price before this one is the "R$ 200,00" of "De R$ 200,00 por R$ 100,00".
    let mut was = false;
    for (at, text) in near.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| near[at]).filter(|before| prices(before).is_empty()).unwrap_or_default();
        let label = at.checked_sub(2).map(|at| near[at]).filter(|label| !before.is_empty() && stands_between(before) && prices(label).is_empty() && has(label, LABELS)).unwrap_or(before);
        let after = near.get(at + 1).copied().unwrap_or_default();
        let all = prices(text);
        let count = all.len();
        for (nth, price) in all.into_iter().enumerate() {
            let head = if nth == 0 && plain(price.head).trim().is_empty() { before } else { price.head };
            let alone = plain(price.tail).trim().is_empty() && !price.tail.contains('/');
            let tail = if alone && nth + 1 == count { after } else { price.tail };
            let times = times(head);
            let link = plain(head);
            let now = was && NOW.contains(&link.trim());
            let same = nth > 0 && (LINKS.contains(&link.trim()) || NOW.contains(&link.trim()) || times.is_some() && is_total(head, true).is_none());
            let named = nth == 0 && says_nothing(price.head);
            let mut said = is_total(if named { label } else { head }, times.is_some());
            // "em até 12x" is what one could choose.
            if times.is_some() && has(head, &["ate", "up to"]) {
                said = Some(false);
            }
            if said.is_none() && (now || same) {
                said = found.last().and_then(|(_, said)| *said);
            }
            if now && let Some(old) = found.last_mut() {
                old.1 = Some(false);
            }
            // Of the next text only what cannot stand for itself: "de desconto", and not "Desconto".
            if is_part(tail, !alone && nth + 1 == count && said.is_none()) || is_added_to(tail, nth + 1 < count) {
                said = Some(false);
            }
            let piece = head.trim().trim_end_matches(':').rsplit(':').next().unwrap_or_default();
            was = ["de", "from", "era", "was"].contains(&plain(piece).trim());
            let often = often(tail).unwrap_or_default();
            let text = times.map_or_else(|| format!("{}{often}", price.text), |times| format!("{times}x de {}", price.text));
            found.push((text, said));
        }
    }
    let mut told = Vec::new();
    found.into_iter().filter(|(_, said)| *said == Some(true)).for_each(|(text, _)| add(&mut told, text));
    told
}

fn add(to: &mut Vec<String>, what: String) {
    if !to.contains(&what) {
        to.push(what);
    }
}

/// The word before a value: all of `text` up to a colon, or all of it. What stands after the colon comes with it.
fn labelled<'a>(text: &'a str, labels: &[&str]) -> Option<&'a str> {
    let (label, value) = text.split_once(':').unwrap_or((text, ""));
    labels.contains(&plain(label).trim()).then_some(value.trim())
}

/// Whether what follows "R$ 10,00 para" is somebody, and not what it is paid for: "liberar acesso".
fn is_name(text: &str) -> bool {
    let text = ["o ", "a ", "os ", "as ", "the "].iter().find_map(|the| text.strip_prefix(the)).unwrap_or(text);
    text.starts_with(char::is_uppercase) || text.starts_with(|c: char| c.is_ascii_digit()) || text.split(' ').next().is_some_and(|word| word.contains('@'))
}

/// What a click takes and for whom. `own` is what stands on the button, `near` the text around it in its order,
/// and `fields` the names and texts of the form.
pub fn read(own: &[&str], near: &[String], fields: &[(&str, &str)]) -> Deal {
    let near: Vec<&str> = near.iter().flat_map(|text| text.lines()).map(str::trim).filter(|text| !text.is_empty()).collect();
    // Of an object that says its name and its text, one is enough.
    let near: Vec<&str> = near.iter().enumerate().filter(|(at, text)| *at == 0 || near[at - 1] != **text).map(|(_, text)| *text).collect();

    let mut told = Vec::new();
    for text in own {
        // What stands on the button is what it takes, unless it says that it is something else.
        let whole = format!("Pagar: {text}");
        amounts(&[whole.as_str()]).into_iter().for_each(|price| add(&mut told, price));
    }
    amounts(&near).into_iter().for_each(|price| add(&mut told, price));
    for (name, text) in fields {
        let is_number = text.chars().any(|c| c.is_ascii_digit()) && text.trim().chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '$' | '€' | '£' | 'R' | 'U' | 'S'));
        if is_number && is_total(name, false) == Some(true) {
            add(&mut told, prices(text).pop().map_or_else(|| text.trim().to_string(), |price| price.text));
        }
    }

    let mut to = Vec::new();
    let mut payee = |name: &str| {
        let name = quoted(name, usize::MAX);
        let name = name.trim_matches(['.', ',', ':', ' ']);
        if name.chars().any(char::is_alphabetic) && name.chars().count() <= PAYEE_MAX {
            add(&mut to, name.to_string());
        }
    };
    for (at, text) in near.iter().enumerate() {
        match labelled(text, PAYEES) {
            Some("") => {
                let next = near.get(at + 1).filter(|next| prices(next).is_empty() && labelled(next, PAYEES).is_none() && !has(next, TOTALS));
                next.into_iter().for_each(|name| payee(name));
            }
            Some(name) => payee(name),
            // "Você vai pagar R$ 50,00 para Ana Souza."
            None => {
                let after = prices(text).pop().map(|price| price.tail.trim_start());
                let name = after.and_then(|after| ["para ", "a ", "to "].iter().find_map(|word| after.strip_prefix(word)));
                name.and_then(|name| sentences(name).next()).filter(|name| is_name(name)).into_iter().for_each(|name| payee(name));
            }
        }
    }
    for (name, text) in fields {
        if PAYEES.contains(&plain(name).trim()) {
            payee(text);
        }
    }
    Deal { amounts: told, to }
}

/// What an app gets that is let in, each thing once and the gravest first. Of one too long to be shown whole
/// comes what stands around the words that matter, each part on its own.
pub fn gains(near: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for said in near.iter().flat_map(|text| sentences(text)).filter(|said| has(said, GAINS) || gravity(said) > 0) {
        let said = quoted(said, usize::MAX);
        if said.chars().count() <= TITLE_MAX || gravity(&said) == 0 {
            add(&mut found, said);
        } else {
            // Beside what changes something, "e-mails" is no part of its own.
            let least = gravity(&said).min(2);
            let says = |text: &str| Some(gravity(text)).filter(|weight| *weight >= least).unwrap_or_default();
            around_the_risk(&said, says, TITLE_MAX).into_iter().for_each(|(part, weight)| add(&mut found, from_the_risk(&part, weight)));
        }
    }
    found.sort_by_key(|said| Reverse(gravity(said)));
    found
}

/// `part` from later on, when it is too long: what is cut is the end, and the word that matters is not there.
fn from_the_risk(part: &str, weight: u8) -> String {
    let mut rest = part;
    while rest.chars().count() >= TITLE_MAX {
        match rest.split_once(' ') {
            Some((_, next)) if gravity(next) >= weight => rest = next,
            _ => break,
        }
    }
    if rest.len() < part.len() { format!("…{rest}") } else { rest.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deal(own: &[&str], near: &[&str], fields: &[(&str, &str)]) -> (Vec<String>, Vec<String>) {
        let near: Vec<String> = near.iter().map(|t| t.to_string()).collect();
        let Deal { amounts, to } = read(own, &near, fields);
        (amounts, to)
    }

    fn is(amounts: &[&str], to: &[&str]) -> (Vec<String>, Vec<String>) {
        let all = |of: &[&str]| of.iter().map(|t| t.to_string()).collect();
        (all(amounts), all(to))
    }

    #[test]
    fn the_amount_and_who_gets_it_are_read_where_the_screen_tells_them() {
        assert_eq!(deal(&["Pagar"], &["Favorecido: Energia Sul", "Valor: R$ 142,30"], &[]), is(&["R$ 142,30"], &["Energia Sul"]));
        // a label and its value apart, each said twice by the app
        let apart = ["Favorecido", "Favorecido", "Energia Sul", "Energia Sul", "Total a pagar", "R$ 1.142,30"];
        assert_eq!(deal(&["Confirmar"], &apart, &[]), is(&["R$ 1.142,30"], &["Energia Sul"]));
        assert_eq!(deal(&["Confirmar"], &["Você vai pagar R$50,00 para Ana Souza. Confira os dados."], &[]), is(&["R$ 50,00"], &["Ana Souza"]));
        assert_eq!(deal(&["Pay $9.99"], &["Your plan"], &[]), is(&["$ 9.99"], &[]));
        assert_eq!(deal(&["Transferir"], &[], &[("Valor", "80,00"), ("Para", "Ana Souza"), ("Mensagem", "R$ 1,00")]), is(&["80,00"], &["Ana Souza"]));
    }

    #[test]
    fn the_total_is_told_from_the_other_prices() {
        let bill = ["Camisa", "R$ 90,00", "Frete", "R$ 20,00", "Subtotal: R$ 90,00", "Total: R$ 110,00"];
        assert_eq!(deal(&["Finalizar"], &bill, &[]).0, ["R$ 110,00"]);
        // two that are told alike both come, and so does a button that says another one than the page
        assert_eq!(deal(&["Pagar"], &["Total: R$ 10,00", "Valor: R$ 99,00"], &[]).0, ["R$ 10,00", "R$ 99,00"]);
        assert_eq!(deal(&["Pagar R$ 10,00"], &["Total: R$ 99,00"], &[]).0, ["R$ 10,00", "R$ 99,00"]);
    }

    #[test]
    fn a_price_that_is_not_the_total_never_passes_for_it() {
        let amounts = |near: &[&str]| deal(&["Pagar"], near, &[]).0;
        let none = [""; 0];
        for near in [
            &["Frete: R$ 15,00"][..], &["Frete", "R$ 15,00"], &["Desconto: R$ 10,00", "Saldo: R$ 50,00"], &["R$ 10,00 de desconto"], &["R$ 10,00", "de desconto"], &["R$ 10,00 off"],
            &["Frete", "Sedex", "R$ 15,00"], &["Camisa R$ 90,00", "Boné R$ 30,00"], &["Valor do frete: R$ 15,00"], &["Frete de R$ 20,00 por R$ 10,00"], &["Frete R$ 10,00 ou R$ 20,00"],
            &["Frete: de R$ 20,00 por R$ 10,00"], &["Total de descontos: R$ 10,00"], &["Pague com o saldo: R$ 50,00"], &["Frete:", "R$ 15,00"],
        ] {
            assert_eq!(amounts(near), none, "{near:?}");
        }
        // the button may tell one too, and a field
        assert_eq!(deal(&["Pagar", "Pagar com R$ 10,00 de desconto"], &[], &[("Valor do frete", "15,00"), ("Desconto", "10,00")]).0, none);
        assert_eq!(amounts(&["Total: R$ 110,00 (frete R$ 20,00)"]), ["R$ 110,00"]);
        assert_eq!(amounts(&["Total com desconto", "R$ 90,00", "Desconto", "R$ 10,00"]), ["R$ 90,00"]);
    }

    #[test]
    fn what_is_paid_many_times_says_how_many() {
        let amounts = |near: &[&str]| deal(&["Pagar"], near, &[]).0;
        for near in [&["Total: 12x de R$ 100,00"][..], &["Total", "12x de R$ 100,00"], &["Total: 12 x R$ 100,00"], &["Pague em 12 parcelas de R$ 100,00"], &["Total", "12x de", "R$ 100,00"], &["Valor da parcela: 12x de R$ 100,00"]] {
            assert_eq!(amounts(near), ["12x de R$ 100,00"], "{near:?}");
        }
        assert_eq!(amounts(&["Total: R$ 1.200,00 em 12x de R$ 100,00"]), ["R$ 1.200,00", "12x de R$ 100,00"]);
        assert_eq!(deal(&["Pagar 12x de R$ 100,00"], &["Total: R$ 1.200,00"], &[]).0, ["12x de R$ 100,00", "R$ 1.200,00"]);
        assert_eq!(deal(&["Assinar por R$ 29,90/mês"], &[], &[]).0, ["R$ 29,90 por mês"]);
        assert_eq!(amounts(&["Total", "R$ 29,90", "/mês"]), ["R$ 29,90 por mês"]);
        assert_eq!(amounts(&["R$ 29,90/mês (cobrado R$ 358,80 anualmente)"]), ["R$ 358,80 por ano"]);
        assert_eq!(amounts(&["Total: R$ 29,90/mês (cobrado R$ 358,80 anualmente)"]), ["R$ 29,90 por mês", "R$ 358,80 por ano"]);
        // nobody says how many
        for near in ["Valor da parcela: R$ 100,00", "Parcela: R$ 100,00", "Valor mensal: R$ 29,90"] {
            assert_eq!(amounts(&[near]), [""; 0], "{near}");
        }
    }

    #[test]
    fn an_offer_near_the_button_is_not_what_it_takes() {
        let amounts = |near: &[&str]| deal(&["Pagar"], near, &[]).0;
        for near in [
            &["Leve também em 3x de R$ 19,90"][..], &["Pagar", "Leve também em 3x de R$ 19,90"], &["Em até 12x de R$ 100,00"], &["Total", "em até 12x de R$ 100,00"], &["Forma de pagamento", "12x de R$ 100,00"],
            &["12x de R$ 100,00"], &["Total", "Capinha", "R$ 19,90"], &["Pagar", "à vista no Pix", "R$ 19,90"],
        ] {
            assert_eq!(amounts(near), [""; 0], "{near:?}");
        }
        assert_eq!(amounts(&["Total: R$ 1.200,00 em até 12x de R$ 100,00"]), ["R$ 1.200,00"]);
    }

    #[test]
    fn what_is_added_to_a_total_is_not_left_out() {
        let amounts = |near: &[&str]| deal(&["Pagar"], near, &[]).0;
        for near in [&["Total: R$ 100,00 + R$ 20,00 de frete"][..], &["Total: R$ 100,00 + frete"], &["Total: R$ 100,00", "+ R$ 20,00 de frete"], &["Total: R$ 100,00 (mais taxas)"], &["Total: R$ 100,00 + R$ 20,00"]] {
            assert_eq!(amounts(near), [""; 0], "{near:?}");
        }
        assert_eq!(amounts(&["Total: R$ 100,00", "+ Adicionar cupom de desconto? Não", "Mais informações"]).len(), 0, "it may be more, or less");
        assert_eq!(amounts(&["Total: R$ 100,00", "+ 50 pontos"]), ["R$ 100,00"]);
    }

    #[test]
    fn a_few_words_may_stand_between_the_total_and_its_price() {
        for between in ["(à vista no Pix)", "3 itens", "no cartão de crédito"] {
            assert_eq!(deal(&["Pagar"], &["Total", between, "R$ 142,30"], &[]).0, ["R$ 142,30"], "{between}");
        }
        assert_eq!(deal(&["Pagar"], &["Preço final: R$ 142,30"], &[]).0, ["R$ 142,30"]);
        // the total has its price already
        assert_eq!(deal(&["Pagar"], &["Total", "R$ 142,30", "R$ 5,00"], &[]).0, ["R$ 142,30"]);
    }

    #[test]
    fn of_two_prices_the_one_that_is_counts() {
        let amounts = |near: &[&str]| deal(&["Pagar"], near, &[]).0;
        assert_eq!(amounts(&["Total: de R$ 200,00 por R$ 100,00"]), ["R$ 100,00"]);
        assert_eq!(amounts(&["Total", "De R$ 200,00 por R$ 100,00"]), ["R$ 100,00"]);
        assert_eq!(amounts(&["Total", "De R$ 200,00", "por R$ 100,00"]), ["R$ 100,00"]);
        // "de" is of the button here, or it may be
        assert_eq!(deal(&["Pagar de R$ 200,00 por R$ 100,00"], &[], &[]).0, ["R$ 200,00", "R$ 100,00"]);
        // of the product, and not of all that is paid
        assert_eq!(amounts(&["De R$ 200,00 por R$ 100,00"]), [""; 0]);
    }

    #[test]
    fn what_it_is_paid_for_is_nobody() {
        for near in ["Pague R$ 10,00 para liberar acesso", "Total: R$ 10,00 a vista", "Pay $ 5.00 to unlock"] {
            assert_eq!(deal(&["Pagar"], &[near], &[]).1, [""; 0], "{near}");
        }
        assert_eq!(deal(&["Pagar"], &["Pague R$ 10,00 para liberar acesso", "Favorecido: Energia Sul"], &[]).1, ["Energia Sul"]);
        for (near, who) in [("Pague R$ 10,00 para a Energia Sul", "a Energia Sul"), ("Envie R$ 10,00 para ana@exemplo.com", "ana@exemplo.com"), ("Pague R$ 10,00 a 99Pop", "99Pop")] {
            assert_eq!(deal(&["Pagar"], &[near], &[]).1, [who]);
        }
    }

    #[test]
    fn nothing_is_made_up() {
        assert_eq!(deal(&["Pagar"], &["Para continuar, aceite os termos", "Preço em R$", "Para", "R$ 5,00"], &[]), is(&[], &[]));
        assert_eq!(deal(&["Pagar"], &["Confira"], &[("Valor", "a combinar"), ("Assunto", "Ana")]), is(&[], &[]));
        assert_eq!(deal(&["Pagar"], &[&format!("Favorecido: {}", "Energia ".repeat(30))], &[]).1, [""; 0], "it would have to be cut");
    }

    #[test]
    fn what_an_app_gets_is_listed() {
        let near = ["Agenda Fácil quer acessar sua conta", "Ver seus contatos. Enviar e-mails em seu nome.", "Termos do serviço", "Ver seus contatos."].map(String::from);
        assert_eq!(gains(&near), ["Enviar e-mails em seu nome.", "Ver seus contatos.", "Agenda Fácil quer acessar sua conta"]);
        assert!(gains(&["Bem-vindo".into()]).is_empty());
    }

    #[test]
    fn the_gravest_thing_an_app_gets_comes_first_and_is_not_cut_off() {
        let shown = |near: &[&str]| {
            let near: Vec<String> = near.iter().map(|t| t.to_string()).collect();
            gains(&near).into_iter().map(|gain| quoted(&gain, TITLE_MAX)).collect::<Vec<_>>()
        };
        let light = ["Ver seu perfil", "Ver seu nome", "Ver seu idioma", "Ver seu fuso horário"];
        assert_eq!(shown(&[&light[..], &["Criar eventos", "Excluir todos os seus e-mails"]].concat())[..2], ["Excluir todos os seus e-mails", "Criar eventos"]);
        // what reads what is private stands between what changes it and what is light
        let private = ["Ler todas as suas mensagens privadas", "Acessar seus dados bancários", "Baixar todos os seus arquivos"];
        let first = shown(&[&["Ver seu fuso horário"][..], &private, &["Desativar a proteção", "Revogar chaves de acesso", "Excluir tudo"]].concat());
        assert_eq!(first[..3], ["Excluir tudo", "Desativar a proteção", "Revogar chaves de acesso"]);
        assert_eq!((&first[3..6], first[6].as_str()), (&private.map(String::from)[..], "Ver seu fuso horário"));
        let end = "Ver o que aparece na tela inicial da sua conta de todo dia, e ler as suas mensagens privadas";
        assert!(shown(&[end])[0].contains("mensagens"), "{:?}", shown(&[end]));
        // at the end of a long one, twice
        let long = "Ver os seus e-mails, as pastas e as configurações da sua conta para mostrar tudo na agenda, excluir todos os seus e-mails de uma vez e também enviar mensagens em seu nome";
        let found = shown(&[&light[..], &[long]].concat());
        assert!(found[0].contains("excluir todos os seus"), "{found:?}");
        assert!(found[1].contains("enviar mensagens"), "{found:?}");
        // words as long as the page likes stand before it
        let pushed = format!("Ver {0} {0} {0} apagar tudo", "a".repeat(30));
        assert!(shown(&[&pushed])[0].contains("apagar"), "{:?}", shown(&[&pushed]));
        assert_eq!(shown(&["Remover arquivos", "Senhas salvas"]), ["Remover arquivos", "Senhas salvas"], "not only what begins like the others");
    }
}
