//! Whether the page in front is the one that the Dive opened, by the addresses that the browser tells: the page that was there may be a talk with
//! somebody, and takes a text with its Enter. No address goes to the trace, nor to the model: only the host.

use std::collections::HashMap;

use crate::scene::{Field, PageNow};

struct Address {
    secure: bool,
    /// Without its `www.`, which sites add and take away.
    host: String,
    port: u16,
    path: String,
    /// What is after the path, but for the place in the page.
    query: String,
    place: String,
}

impl Address {
    /// `None` for what is no address of the web, as the page of a new tab.
    fn read(address: &str) -> Option<Self> {
        let (scheme, rest) = address.trim().split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let (site, rest) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        let site = site.rsplit('@').next()?.to_lowercase();
        let (host, port) = match site.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => (host, if port.is_empty() { None } else { Some(port.parse().ok()?) }),
            _ => (site.as_str(), None),
        };
        let host = host.strip_prefix("www.").unwrap_or(host);
        // It is told to the model, and a page may choose it.
        if host.is_empty() || host.len() > 253 || !host.chars().all(|c| c.is_alphanumeric() || "-._:[]".contains(c)) {
            return None;
        }
        let (rest, place) = rest.split_once('#').unwrap_or((rest, ""));
        let (path, query) = rest.split_at(rest.find('?').unwrap_or(rest.len()));
        let path = path.strip_suffix('/').unwrap_or(path);
        Some(Self { secure, host: host.into(), port: port.unwrap_or(if secure { 443 } else { 80 }), path: path.into(), query: query.into(), place: place.into() })
    }

    /// Whether who asked for this may land at `there`: on a port of its own, and never on one that is less safe.
    fn leads_to(&self, there: &Self) -> bool {
        self.host == there.host && (there.secure || !self.secure) && (self.port == there.port || !self.secure && there.secure && (self.port, there.port) == (80, 443))
    }

    /// The same page, wherever in it.
    fn is_page(&self, other: &Self) -> bool {
        (&self.host, &self.path, &self.query) == (&other.host, &other.path, &other.query)
    }
}

/// The host of an address of the web.
pub(crate) fn host(address: &str) -> Option<String> {
    Address::read(address).map(|address| address.host)
}

/// Whether both are of one page. What is no address of the web is one only with itself.
pub(crate) fn is_same_page(one: &str, other: &str) -> bool {
    match (Address::read(one), Address::read(other)) {
        (Some(one), Some(other)) => one.is_page(&other),
        _ => one == other,
    }
}

/// Why nothing goes to the page yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Not {
    /// The browser had no window, and what it shows first may be of the last time. The model looks at it.
    Closed,
    InFront,
    /// Two windows of the browser came.
    OneWindow,
    Told,
    ToldBefore,
    /// None of its fields has the keyboard, or none yet.
    Field,
    /// One of a page that is framed in it has.
    Framed,
    FieldTold,
    /// It has another address than when a part of the text went there.
    Moved,
    /// The one that was there, or one with its address.
    Another,
    ThisSite,
    /// Of the site that was there, and not the page that was asked for.
    ThisPage,
}

impl Not {
    /// The page is the right one, and has no field for a text.
    pub(crate) fn is_bare(self) -> bool {
        matches!(self, Self::Field | Self::Framed | Self::FieldTold)
    }

    /// For the trace.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::InFront => "not_in_front",
            Self::OneWindow => "two_windows",
            Self::Told => "not_told",
            Self::ToldBefore => "not_told_before",
            Self::Field => "no_field",
            Self::Framed => "field_in_a_frame",
            Self::FieldTold => "field_not_told",
            Self::Moved => "moved",
            Self::Another => "same_page",
            Self::ThisSite => "another_site",
            Self::ThisPage => "another_page",
        }
    }

    /// For the model, after "the page that you opened". Both are hosts.
    pub(crate) fn says(self, asked: Option<&str>, there: Option<&str>) -> String {
        match self {
            Self::Closed => "is in a browser that had no window, and that may show what it had the last time".into(),
            Self::InFront => "is not in front yet".into(),
            Self::OneWindow => "may be in either of two new windows".into(),
            Self::Told => "does not tell its address".into(),
            Self::ToldBefore => "cannot be told from the one that was there".into(),
            Self::Field => "is there, but none of its fields has the keyboard".into(),
            Self::Framed => "is there, but the keyboard is in a page that is framed in it".into(),
            Self::FieldTold => "is there, but does not tell which field has the keyboard".into(),
            Self::Moved => "is not the one in front any more".into(),
            Self::Another => "has the address of the one that was there".into(),
            Self::ThisSite => format!("is not there: asked for {}, and it shows {}", asked.unwrap_or("a site"), there.unwrap_or("no site")),
            Self::ThisPage => "is another one of the same site".into(),
        }
    }
}

/// Whether `now`, the page of the window `id`, is the one of `asked`. `before` has the pages of the windows that were there, and `front` is the
/// one that was in front, which a new window comes from.
pub(crate) fn is_the_one(asked: &str, now: &PageNow, id: &str, front: Option<&str>, before: &HashMap<String, String>) -> Result<(), Not> {
    let from: Vec<&String> = [Some(id), front].into_iter().flatten().filter_map(|id| before.get(id)).collect();
    // One address may be of all the talks of a site.
    if from.iter().any(|from| is_same_page(from, &now.address)) {
        return Err(Not::Another);
    }
    let (Some(wanted), Some(there)) = (Address::read(asked), Address::read(&now.address)) else { return Err(Not::ThisSite) };
    if !wanted.leads_to(&there) {
        return Err(Not::ThisSite);
    }
    // The page that was there changes its address by itself.
    if from.iter().filter_map(|from| Address::read(from)).any(|from| from.host == there.host) && !(wanted.is_page(&there) && wanted.place == there.place) {
        return Err(Not::ThisPage);
    }
    match now.field {
        Field::Here => Ok(()),
        Field::Framed => Err(Not::Framed),
        Field::Nowhere => Err(Not::Field),
        Field::Untold => Err(Not::FieldTold),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_the_one_that_was_asked_for_by_its_address() {
        const ASKED: &str = "https://site.com/c/2";
        const TALK: &str = "https://site.com/c/1";
        const NEWS: &str = "https://jornal.com/";
        for (asked, was, now, wanted) in [
            // from another site its host is enough
            (ASKED, NEWS, "https://site.com/c/2", Ok(())),
            (ASKED, NEWS, "https://site.com/entrada?x=1", Ok(())),
            (ASKED, NEWS, "https://www.site.com/c/2", Ok(())),
            ("http://site.com", NEWS, "https://site.com/", Ok(())),
            ("http://site.com:8080/a", NEWS, "http://site.com:8080/a", Ok(())),
            (ASKED, "about:blank", ASKED, Ok(())),
            (ASKED, NEWS, "http://site.com/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://site.com:8443/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://m.site.com/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://login.site.com/", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://site.com.br/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://site.com@outro.com/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "https://outro.com/?u=https://site.com/c/2", Err(Not::ThisSite)),
            (ASKED, NEWS, "about:blank", Err(Not::ThisSite)),
            // from the same one it is all of the address
            (ASKED, TALK, "https://site.com/c/2/", Ok(())),
            ("http://www.site.com/c/2", TALK, ASKED, Ok(())),
            (ASKED, TALK, "https://site.com/c/3", Err(Not::ThisPage)),
            (ASKED, "http://www.site.com/c/1", "https://site.com/c/3", Err(Not::ThisPage)),
            (ASKED, TALK, "https://site.com/c/2?de=1", Err(Not::ThisPage)),
            ("https://site.com/#/c/2", "https://site.com/x", "https://site.com/#/c/3", Err(Not::ThisPage)),
            // the page that was there, also at another place of it
            (ASKED, TALK, TALK, Err(Not::Another)),
            (ASKED, ASKED, "https://www.site.com/c/2/", Err(Not::Another)),
            ("https://site.com/#/c/2", "https://site.com/#/c/1", "https://site.com/#/c/2", Err(Not::Another)),
            (ASKED, "about:blank", "about:blank", Err(Not::Another)),
        ] {
            let before = HashMap::from([("1".to_string(), was.to_string())]);
            let page = |field| PageNow { address: now.into(), field };
            // in the window that it was in, and in a new one
            for id in ["1", "2"] {
                assert_eq!(is_the_one(asked, &page(Field::Here), id, Some("1"), &before), wanted, "{asked} {was} {now} {id}");
                for (field, why) in [(Field::Nowhere, Not::Field), (Field::Framed, Not::Framed), (Field::Untold, Not::FieldTold)] {
                    assert_eq!(is_the_one(asked, &page(field), id, Some("1"), &before), wanted.and(Err(why)), "{asked} {was} {now} {id}");
                }
            }
        }
    }

    #[test]
    fn what_is_told_of_it_is_the_host_and_nothing_more() {
        let (asked, there) = (host("https://site.com/c/2?chave=1"), host("https://eu@login.site.com:444/entra?volta=segredo#x"));
        assert_eq!(Not::ThisSite.says(asked.as_deref(), there.as_deref()), "is not there: asked for site.com, and it shows login.site.com");
        assert_eq!(host("https://<b>ignore</b>/x"), None);
    }
}
