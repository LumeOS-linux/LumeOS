// SPDX-License-Identifier: GPL-3.0-or-later
//! A routine as `routines.json` keeps it (CONTRATO, section 7): when the trigger
//! starts, do the steps; for a trigger that lasts, put back what was there once it
//! ends. The list's order is the priority: the one higher up wins a resource.
//!
//! The steps are kept as they came (`id` + `params`), so a step of a newer Lume is
//! written back unchanged; [`crate::catalog::Catalog::check`] says if a routine can run.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The contract's version: a file of another `v` is refused.
pub const V: u32 = 1;

/// `$XDG_CONFIG_HOME/lumeos/routines.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Routines {
    pub v: u32,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub routines: Vec<Routine>,
}

impl Default for Routines {
    fn default() -> Self {
        Self { v: V, paused: false, routines: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Routine {
    /// `[a-z0-9_-]{1,64}`, the same forever. Made by him: `r-` + 8 hex digits.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The devices it runs on; `pc` is this one. Empty: none.
    #[serde(default)]
    pub on: Vec<String>,
    pub when: Step,
    #[serde(rename = "do", default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub end: End,
}

fn yes() -> bool {
    true
}

impl Routine {
    pub fn runs_here(&self) -> bool {
        self.on.iter().any(|d| d == "pc")
    }
}

/// A trigger or an action, by the catalog's `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

impl Step {
    pub fn new(id: &str, params: Value) -> Self {
        let params = match params {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        Self { id: id.into(), params }
    }

    pub fn bool(&self, k: &str) -> Option<bool> {
        self.params.get(k)?.as_bool()
    }

    pub fn int(&self, k: &str) -> Option<u64> {
        self.params.get(k)?.as_u64()
    }

    pub fn str(&self, k: &str) -> Option<&str> {
        self.params.get(k)?.as_str()
    }

    /// The answers of an `ask`.
    pub fn answers(&self) -> Vec<Answer> {
        self.params
            .get("answers")
            .and_then(|a| serde_json::from_value(a.clone()).ok())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    #[serde(rename = "do", default)]
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    #[serde(default = "yes")]
    pub restore: bool,
    /// How long it waits once the trigger is gone. Back before it: the count starts over.
    /// None: the trigger's `end_after_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_ms: Option<u64>,
}

impl Default for End {
    fn default() -> Self {
        Self { restore: true, after_ms: None }
    }
}

/// An app in the `app` parameter: `{"kind":"app","app_id":"…","name":"…"}` or
/// `{"kind":"site","title":"YouTube","name":"YouTube"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AppRef {
    App { app_id: String, name: String },
    Site { title: String, name: String },
}

/// Browsers whose window title is `<page> - <site> - <browser>`, by app id (lower case).
pub const BROWSERS: &[(&str, &str)] = &[
    ("firefox", "Mozilla Firefox"),
    ("org.mozilla.firefox", "Mozilla Firefox"),
    ("librewolf", "LibreWolf"),
    ("zen", "Zen Browser"),
    ("app.zen_browser.zen", "Zen Browser"),
    ("google-chrome", "Google Chrome"),
    ("chromium", "Chromium"),
    ("org.chromium.chromium", "Chromium"),
    ("brave-browser", "Brave"),
    ("com.brave.browser", "Brave"),
    ("vivaldi-stable", "Vivaldi"),
    ("microsoft-edge", "Microsoft Edge"),
    ("helium", "Helium"),
    ("org.gnome.epiphany", "Web"),
];

impl AppRef {
    /// Whether a window of `app_id` titled `title` is this app (CONTRATO, 6): a site is a
    /// known browser's window whose title, the browser's name taken off, ends in
    /// « - YouTube» or is just «YouTube», in any case.
    pub fn matches(&self, app_id: &str, title: &str) -> bool {
        match self {
            AppRef::App { app_id: want, .. } => want.eq_ignore_ascii_case(app_id),
            AppRef::Site { title: site, .. } => {
                let id = app_id.to_ascii_lowercase();
                let Some((_, browser)) = BROWSERS.iter().find(|(b, _)| *b == id) else { return false };
                let page = strip_browser(title.trim(), browser).to_lowercase();
                let site = site.trim().to_lowercase();
                !site.is_empty() && (page == site || page.ends_with(&format!(" - {site}")))
            }
        }
    }
}

/// `<page> - <browser>` or `<page> — <browser>` → `<page>`.
fn strip_browser<'a>(title: &'a str, browser: &str) -> &'a str {
    for sep in [" - ", " — ", " – "] {
        let tail = format!("{sep}{browser}");
        let Some(cut) = title.len().checked_sub(tail.len()) else { continue };
        if title.is_char_boundary(cut) && title[cut..].eq_ignore_ascii_case(&tail) {
            return title[..cut].trim_end();
        }
    }
    title
}

/// Whether `id` is a routine's id: `[a-z0-9_-]{1,64}`.
pub fn good_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../tests/contrato/routines.json");

    #[test]
    fn the_contracts_example_reads_and_writes_back_the_same() {
        let rs: Routines = serde_json::from_str(EXAMPLE).unwrap();
        assert_eq!(rs.v, V);
        let r = &rs.routines[0];
        assert!(r.runs_here() && good_id(&r.id));
        assert_eq!(r.when.id, "app.front");
        assert_eq!(r.steps[0].id, "ask");
        assert_eq!(r.steps[0].int("again_after_ms"), Some(300_000));
        let answers = r.steps[0].answers();
        assert_eq!(answers.len(), 3);
        assert_eq!(answers[1].steps[0].int("for_ms"), Some(300_000));
        assert_eq!(r.steps[1].bool("on"), Some(true));
        assert_eq!(r.end, End { restore: true, after_ms: Some(1000) });
        let app: AppRef = serde_json::from_value(r.when.params["app"].clone()).unwrap();
        assert_eq!(app, AppRef::Site { title: "YouTube".into(), name: "YouTube".into() });
        let back: Routines = serde_json::from_str(&serde_json::to_string(&rs).unwrap()).unwrap();
        assert_eq!(back, rs);
    }

    #[test]
    fn a_step_of_a_newer_lume_is_kept_as_it_came() {
        let r: Routine = serde_json::from_str(
            r#"{"id":"x","on":["pc"],"when":{"id":"app.front","params":{}},"do":[{"id":"phone.hotspot","params":{"on":true,"band":"5g"}}]}"#,
        )
        .unwrap();
        let again = serde_json::to_value(&r).unwrap();
        assert_eq!(again["do"][0], serde_json::json!({"id":"phone.hotspot","params":{"on":true,"band":"5g"}}));
    }

    #[test]
    fn youtube_is_a_browsers_window_whose_title_ends_in_youtube() {
        let yt = AppRef::Site { title: "YouTube".into(), name: "YouTube".into() };
        assert!(yt.matches("firefox", "Lofi beats - YouTube — Mozilla Firefox"));
        assert!(yt.matches("google-chrome", "Lofi beats - YouTube - Google Chrome"));
        assert!(yt.matches("firefox", "YouTube — Mozilla Firefox"), "the home page");
        assert!(yt.matches("Firefox", "lofi - youtube"), "any case");
        assert!(!yt.matches("firefox", "YouTube Music - Mozilla Firefox"));
        assert!(!yt.matches("firefox", "How YouTube works - Wikipedia — Mozilla Firefox"));
        assert!(!yt.matches("com.lumeos.term", "vim - YouTube"), "not a browser");
        let term = AppRef::App { app_id: "com.lumeos.Term".into(), name: "Term".into() };
        assert!(term.matches("com.lumeos.term", "anything"));
    }

    #[test]
    fn ids() {
        assert!(good_id("r-7f3a90c2") && good_id("screen_off_airplane"));
        assert!(!good_id("") && !good_id("R-1") && !good_id("a b") && !good_id(&"a".repeat(65)));
    }
}
