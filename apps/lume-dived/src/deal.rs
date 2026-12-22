// SPDX-License-Identifier: GPL-3.0-or-later
//! What the last click of a payment takes, and what an app that is let in gets, as the screen tells it.
//!
//! Pure, like `risk.rs`, which says when this is asked. Nothing is guessed: what cannot be read is empty, and
//! what the screen says in two ways comes in both. The question tells either.

use lume_dive_core::question::{Deal, quoted};

use crate::risk::{plain, sentences};

/// Longest name of who is paid. One that does not fit is one that could not be read: it is never cut.
const PAYEE_MAX: usize = 120;

/// Stands before the amount that is taken, among other prices.
const TOTALS: &[&str] = &[
    "total", "valor", "a pagar", "voce paga", "voce pagara", "sera cobrado", "sera debitado", "cobranca de", "you pay", "you will pay", "amount", "amount due", "will be charged", "charged today",
];
/// And before one that is not all of it, or not of now.
const PARTS: &[&str] = &["subtotal", "sub total", "desconto", "discount", "economia", "economize", "you save", "frete", "shipping", "saldo", "balance", "limite", "taxa", "fee", "de por"];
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

fn has(text: &str, words: &[&str]) -> bool {
    let text = plain(text);
    words.iter().any(|word| match word.strip_suffix('*') {
        Some(start) => text.contains(&format!(" {start}")),
        None => text.contains(&format!(" {word} ")),
    })
}

/// The prices in a text, as they are written there, and where each one ends.
fn prices(text: &str) -> Vec<(String, usize)> {
    const SIGNS: &[&str] = &["US$", "R$", "$", "€", "£"];
    let mut found: Vec<(String, usize)> = Vec::new();
    let mut from = 0;
    while let Some((at, sign)) = SIGNS.iter().filter_map(|sign| text[from..].find(sign).map(|at| (from + at, *sign))).min_by_key(|(at, sign)| (*at, std::cmp::Reverse(sign.len()))) {
        let rest = &text[at + sign.len()..];
        let gap = rest.len() - rest.trim_start().len();
        let digits: usize = rest[gap..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).map(char::len_utf8).sum();
        let number = rest[gap..gap + digits].trim_end_matches(['.', ',']);
        from = at + sign.len() + gap + number.len();
        if number.starts_with(|c: char| c.is_ascii_digit()) {
            found.push((format!("{sign} {number}"), from));
        }
    }
    found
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

/// What a click takes and for whom. `own` is what stands on the button, `near` the text around it in its order,
/// and `fields` the names and texts of the form.
pub fn read(own: &[&str], near: &[String], fields: &[(&str, &str)]) -> Deal {
    let near: Vec<&str> = near.iter().flat_map(|text| text.lines()).map(str::trim).filter(|text| !text.is_empty()).collect();
    // Of an object that says its name and its text, one is enough.
    let near: Vec<&str> = near.iter().enumerate().filter(|(at, text)| *at == 0 || near[at - 1] != **text).map(|(_, text)| *text).collect();

    // The amount that is told as the one to pay. Without it, any price around.
    let (mut told, mut any) = (Vec::new(), Vec::new());
    for text in own {
        prices(text).into_iter().for_each(|(price, _)| add(&mut told, price));
    }
    for (at, text) in near.iter().enumerate() {
        let before = at.checked_sub(1).map(|at| near[at]).filter(|before| prices(before).is_empty()).unwrap_or_default();
        let about = |words| has(text, words) || has(before, words);
        for (price, _) in prices(text) {
            if about(TOTALS) && !about(PARTS) {
                add(&mut told, price.clone());
            }
            add(&mut any, price);
        }
    }
    for (name, text) in fields {
        let is_number = text.chars().any(|c| c.is_ascii_digit()) && text.trim().chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | ' ' | '$' | '€' | '£' | 'R' | 'U' | 'S'));
        if is_number && has(name, &["valor", "quantia", "amount", "total"]) {
            add(&mut told, prices(text).pop().map_or_else(|| text.trim().to_string(), |(price, _)| price));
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
                let after = prices(text).pop().map(|(_, end)| text[end..].trim_start());
                let name = after.and_then(|after| ["para ", "a ", "to "].iter().find_map(|word| after.strip_prefix(word)));
                name.and_then(|name| sentences(name).next()).into_iter().for_each(|name| payee(name));
            }
        }
    }
    for (name, text) in fields {
        if PAYEES.contains(&plain(name).trim()) {
            payee(text);
        }
    }
    Deal { amounts: if told.is_empty() { any } else { told }, to }
}

/// What an app gets that is let in, each thing once, as the page lists it.
pub fn gains(near: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    near.iter().flat_map(|text| sentences(text)).filter(|said| has(said, GAINS)).for_each(|said| add(&mut found, quoted(said, usize::MAX)));
    found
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
        assert_eq!(deal(&["Pagar"], &["Camisa R$ 90,00", "Boné R$ 30,00"], &[]).0, ["R$ 90,00", "R$ 30,00"]);
    }

    #[test]
    fn nothing_is_made_up() {
        assert_eq!(deal(&["Pagar"], &["Para continuar, aceite os termos", "Preço em R$", "Para", "R$ 5,00"], &[]), is(&["R$ 5,00"], &[]));
        assert_eq!(deal(&["Pagar"], &["Confira"], &[("Valor", "a combinar"), ("Assunto", "Ana")]), is(&[], &[]));
        assert_eq!(deal(&["Pagar"], &[&format!("Favorecido: {}", "Energia ".repeat(30))], &[]).1, [""; 0], "it would have to be cut");
    }

    #[test]
    fn what_an_app_gets_is_listed() {
        let near = ["Agenda Fácil quer acessar sua conta", "Ver seus contatos. Enviar e-mails em seu nome.", "Termos do serviço", "Ver seus contatos."].map(String::from);
        assert_eq!(gains(&near), ["Agenda Fácil quer acessar sua conta", "Ver seus contatos.", "Enviar e-mails em seu nome."]);
        assert!(gains(&["Bem-vindo".into()]).is_empty());
    }
}
