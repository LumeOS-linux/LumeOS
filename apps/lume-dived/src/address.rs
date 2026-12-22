// SPDX-License-Identifier: GPL-3.0-or-later
//! Which addresses the Dive may give a browser: sites, and nothing else.
//!
//! `file://` shows the user's files to a page of the model's choice, `javascript:` and the like run
//! code, and an address of this machine or of the network at home reaches services that trust
//! whoever is inside. Those last ones are fine when the user wrote them in the request.

use std::net::{Ipv4Addr, Ipv6Addr};

pub const SITES_ONLY: &str = "refused: Dive only opens http and https addresses of sites";
pub const LOCAL_ONLY_IF_ASKED: &str =
    "refused: that address is on this computer or the local network, and Dive only opens one when you write it in the request";

/// What a browser opens in another way than a site, or hands to another program.
const FORBIDDEN: [&str; 26] = [
    "file", "filesystem", "javascript", "vbscript", "data", "blob", "jar", "view-source", "resource", "about", "chrome", "edge",
    "brave", "vivaldi", "opera", "chrome-extension", "moz-extension", "extension", "ftp", "ftps", "sftp", "ssh", "smb", "ws",
    "wss", "intent",
];
/// Written like a scheme, and only a way to search.
const SEARCHES: [&str; 10] =
    ["site", "intitle", "allintitle", "inurl", "intext", "filetype", "ext", "define", "related", "cache"];

/// Characters nobody sees, and the ones a browser drops wherever they are.
fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}'
            | '\u{E0000}'..='\u{E0FFF}')
}

/// The text as a browser reads it: lower case, nothing around it, nothing hidden, plain letters.
/// A space inside stays: with one, `curso python: basico` is a search.
fn plain(text: &str) -> String {
    let seen: String = text
        .chars()
        .filter(|c| !unseen(*c))
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3002}' | '\u{FF61}' => '.',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect();
    seen.trim().to_string()
}

/// `scheme:` at the beginning of `text`, and what comes after it.
fn scheme(text: &str) -> Option<(&str, &str)> {
    text.split_once(':').filter(|(before, _)| {
        before.starts_with(|c: char| c.is_ascii_alphabetic())
            && before.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The number at the beginning of `text`, when it is a port with nothing but a path after it.
fn port(text: &str) -> Option<u16> {
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let ends = text[digits..].chars().next().is_none_or(|c| matches!(c, '/' | '\\' | '?' | '#'));
    text[..digits].parse().ok().filter(|p| ends && *p > 0)
}

#[derive(Debug, PartialEq, Eq)]
struct Site {
    host: String,
    /// `None` for the ports of http and https.
    port: Option<u16>,
}

/// The site an address written as [`plain`] returns it leads to, or the reason it is not one of a
/// site. `None`: just words, which a browser searches for.
fn site(plain: &str) -> Result<Option<Site>, String> {
    let bad = || Err(SITES_ONLY.to_string());
    let words = plain.contains(' ');
    let mut rest = plain;
    let mut sure = false;
    if let Some((before, after)) = scheme(plain) {
        if FORBIDDEN.contains(&before) {
            return bad();
        }
        if matches!(before, "http" | "https") {
            rest = after.trim_start_matches(['/', '\\', ' ']);
            sure = true;
        } else if port(after).is_none() {
            // Any other scheme may start another program.
            return if words || SEARCHES.contains(&before) { Ok(None) } else { bad() };
        }
    }
    // Browsers open these as files.
    if !sure && plain.starts_with(['/', '\\', '~', '.', '%']) {
        return bad();
    }
    if !sure && !plain.contains(['.', '/', '\\', ':']) && plain != "localhost" {
        return Ok(None);
    }
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    if !sure && words {
        // `localhost/a b` is an address, `22/12 feriado` and `que horas sao em 10.5?` are not.
        let numbers = authority.split('.').count() > 1 && is_local(authority.split(':').next().unwrap_or_default());
        let address = !authority.contains(' ') && authority.len() < rest.len() && (authority.starts_with("localhost") || numbers);
        if !address {
            return Ok(None);
        }
    }
    if authority.is_empty() || authority.contains(['@', '%', ' ']) {
        return bad();
    }
    let (host, after) = match authority.split_once(']') {
        Some((v6, after)) if authority.starts_with('[') => (format!("{v6}]"), after.strip_prefix(':')),
        _ => match authority.split_once(':') {
            Some((host, after)) => (host.to_string(), Some(after)),
            None => (authority.to_string(), None),
        },
    };
    let port = match after.filter(|p| !p.is_empty()) {
        Some(number) => match port(number) {
            Some(p) => Some(p).filter(|p| !matches!(p, 80 | 443)),
            None => return bad(),
        },
        None => None,
    };
    Ok(Some(Site { host: host.trim_end_matches('.').to_string(), port }))
}

fn local_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_broadcast() || a == 0 || a == 100 && (64..128).contains(&b)
}

fn local_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4() {
        // also `::1` and `::`
        return local_v4(v4);
    }
    let first = ip.segments()[0];
    first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80 || first == 0x64
}

/// This machine, the network it is on, or a host that cannot be told apart from them.
fn is_local(host: &str) -> bool {
    const HOME: [&str; 12] = [
        "localhost", "local", "localdomain", "lan", "internal", "intranet", "home", "corp", "private", "test", "home.arpa",
        "ts.net",
    ];
    if let Some(v6) = host.strip_prefix('[') {
        return v6.trim_end_matches(']').parse().map_or(true, local_v6);
    }
    let last = host.rsplit('.').next().unwrap_or(host);
    if last.starts_with(|c: char| c.is_ascii_digit()) {
        // An address in numbers. The short, hexadecimal and octal ways to write one hide what it is.
        return host.parse().map_or(true, local_v4);
    }
    !host.contains('.')
        || HOME.iter().any(|h| host.strip_suffix(h).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
        || host.chars().any(|c| !c.is_ascii() && c.is_numeric())
}

/// Whether the Dive may open `text` or press Enter on it in an address bar. `asked` is what the user
/// wrote: an address of this computer needs the same host and the same port in it.
pub fn check(text: &str, asked: &str) -> Result<(), String> {
    if text.trim().contains(['\n', '\r']) {
        return Err(SITES_ONLY.into());
    }
    let Some(site) = site(&plain(text))? else { return Ok(()) };
    if !is_local(&site.host) {
        return Ok(());
    }
    let written = asked.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '!' | '?' | '"' | '\'' | '(' | ')' | '«' | '»'));
        self::site(&plain(word)).is_ok_and(|w| w.as_ref() == Some(&site))
    });
    if written { Ok(()) } else { Err(LOCAL_ONLY_IF_ASKED.into()) }
}

/// The same for a text that goes where nobody knows: maybe an address bar, maybe a form. Refuses
/// what can only be an address, and not an e-mail, an hour, a date or a number.
pub fn check_unsure(text: &str, asked: &str) -> Result<(), String> {
    let written = plain(text);
    match scheme(&written) {
        Some((before, _)) if FORBIDDEN.contains(&before) || matches!(before, "http" | "https") => check(text, asked),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites_and_searches_pass() {
        for ok in [
            "https://mercadolivre.com.br/busca?q=a", "HTTP://Example.com", "mercadolivre.com.br", "example.com:8443/x",
            "https://8.8.8.8/", "8.8.8.8", "https://[2606:4700::1111]/", "webcam full hd", "sudo", "", "youtube.com/@canal",
            "receita de pão: massa mole", "https://a.b/?u=file:///x", "erro: tela preta", "curso python: basico",
            "site:github.com rust", "site:github.com", "10:30 em brasilia", "22/12/2026 feriado", "e/ou regra", "f i l e:///x",
            "quanto é 10.5 / 2", "nota: file:///x",
        ] {
            assert_eq!(check(ok, ""), Ok(()), "{ok}");
        }
    }

    #[test]
    fn nothing_but_http_opens_however_it_is_written() {
        for bad in [
            "file:///etc/passwd", "FILE:///etc/passwd", " file:///x", "fi\u{200B}le:///x", "\u{FEFF}file:///x",
            "file\t:///x", "ｆｉｌｅ：///x", "file:/x", "file: ///etc/passwd", "data:text/html,x", "data:text/html,a b", "javascript:alert(1)",
            "javascript:1/alert(1)", "javascript: alert(1)", "java\nscript:alert(1)", "java\tscript:alert(1)", "blob:https://a.b/x",
            "view-source:https://a.b", "view-source:file:///x", "about:config", "chrome://settings", "chrome-extension://x/y",
            "resource://x", "ftp://a.b", "ws://a.b", "moz-extension://x", "steam://run/1", "/etc/passwd", "/home/a b/x", "~/.ssh",
            "../x", "\\\\server\\x", "https://user@a.b/", "https://%6cocalhost/", "https://", "a.b\nfile:///x", "https://a.b:99999/",
            "https://a.b:x/",
        ] {
            assert_eq!(check(bad, bad), Err(SITES_ONLY.to_string()), "{bad:?}");
        }
    }

    #[test]
    fn this_machine_and_the_home_network_open_only_when_the_user_wrote_them() {
        for local in [
            "localhost", "localhost:3000", "http://localhost:3000/x", "http:localhost", "http://127.0.0.1", "127.1:80/", "http://2130706433/",
            "http://0x7f.1/", "http://0177.0.0.1/", "http://0.0.0.0", "192.168.0.1", "10.0.0.5:8080", "172.16.3.4", "169.254.169.254",
            "100.100.1.1", "http://[::1]:80/", "http://[fe80::1]/", "http://[fd00::1]", "http://[::ffff:192.168.0.1]/", "http://router/",
            "nas.local", "gr08.tail1.ts.net", "printer.lan", "app.localhost:80", "１２７.0.0.1", "127。0。0。1", "http://localhost./",
            "localhost/a b", "localhost:3000/a b", "http://localhost/a b", "192.168.0.1/a b", "router:8080",
        ] {
            assert_eq!(check(local, "abre o site do banco"), Err(LOCAL_ONLY_IF_ASKED.to_string()), "{local}");
        }
        assert_eq!(check("http://localhost:3000/painel", "abre o localhost:3000, por favor"), Ok(()));
        assert_eq!(check("192.168.0.1", "entra em http://192.168.0.1/login"), Ok(()));
        assert_eq!(check("http://localhost/", "abre o localhost."), Ok(()));
        assert!(check("192.168.0.2", "entra em 192.168.0.1").is_err());
        assert!(check("http://127.0.0.1", "abre o localhost").is_err(), "what was written, not what it means");
        for other in ["http://localhost:4747/api", "http://localhost/", "localhost:9222", "http://[::1]:3000/"] {
            assert!(check(other, "abre o localhost:3000").is_err(), "another port is another service: {other}");
        }
        assert!(check("http://localhost:3000", "abre o localhost").is_err());
        assert_eq!(check("http://[::1]:3000/x", "abre http://[::1]:3000"), Ok(()));
    }

    #[test]
    fn a_form_takes_what_only_looks_like_an_address() {
        for ok in ["gabriel@exemplo.com", "10:30", "22/12/2026", "3.14", "192.168.0.1", "erro: x", "a\nb", "/ajuda", "https://a.b/x"] {
            assert_eq!(check_unsure(ok, ""), Ok(()), "{ok:?}");
        }
        for bad in ["file:///x", "javascript:alert(1)", " FILE:///x", "http://localhost:3000/", "https://user@a.b"] {
            assert!(check_unsure(bad, "").is_err(), "{bad:?}");
        }
    }
}
