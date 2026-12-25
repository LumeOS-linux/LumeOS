// SPDX-License-Identifier: GPL-3.0-or-later
//! What the PC can notice and do (CONTRATO, section 6): `catalog.json`, built into
//! the program. The screen knows no action by its name, only by its parameters'
//! types; the engine checks a routine against it before running it.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::routine::{Routine, Step, good_id};

/// The catalog's own version: an entry `since` a later one is of a newer Lume.
pub const VERSION: u32 = 1;

/// The longest `end.after_ms`: as the longest wait. More would leave the change on for good.
pub const END_MAX_MS: u64 = 7_200_000;

pub const JSON: &str = include_str!("../catalog.json");

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub v: u32,
    pub groups: Vec<Group>,
    pub triggers: Vec<Entry>,
    pub actions: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: Words,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Words {
    pub en: String,
    pub pt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub since: u32,
    pub group: String,
    pub icon: String,
    pub on: Vec<String>,
    pub name: Words,
    pub phrase: Words,
    pub params: Vec<Param>,
    /// A trigger's: `while` lasts and puts back at its end; `once` is an instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_phrase: Option<Words>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_after_ms: Option<u64>,
    /// An action's: `routine` (in `do`) and/or `answer` (in an answer's `do`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#where: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// The parameter that splits the resource (one brightness per display).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u64>,
}

/// Why a routine cannot run, with the path of the field (`do[0].params.answers[2].text`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// `invalid` or `unsupported` (CONTRATO, 8).
    pub code: &'static str,
    pub at: String,
    pub why: String,
}

impl Fault {
    fn invalid(at: impl Into<String>, why: impl Into<String>) -> Self {
        Self { code: "invalid", at: at.into(), why: why.into() }
    }
    fn unsupported(at: impl Into<String>, why: impl Into<String>) -> Self {
        Self { code: "unsupported", at: at.into(), why: why.into() }
    }
}

/// The longest text of an answer's button.
pub const ANSWER_MAX: usize = 24;

impl Catalog {
    /// The built-in one.
    pub fn get() -> &'static Catalog {
        static C: OnceLock<Catalog> = OnceLock::new();
        C.get_or_init(|| serde_json::from_str(JSON).expect("catalog.json is the contract's"))
    }

    pub fn trigger(&self, id: &str) -> Option<&Entry> {
        self.triggers.iter().find(|e| e.id == id)
    }

    pub fn action(&self, id: &str) -> Option<&Entry> {
        self.actions.iter().find(|e| e.id == id)
    }

    /// A parameter's value, or its default.
    pub fn value<'a>(&'a self, entry: &'a Entry, step: &'a Step, param: &str) -> Option<&'a Value> {
        step.params.get(param).or_else(|| entry.params.iter().find(|p| p.id == param)?.default.as_ref())
    }

    /// Whether `r` can run here: every step known, in its place, with good values.
    pub fn check(&self, r: &Routine) -> Result<(), Fault> {
        if !good_id(&r.id) {
            return Err(Fault::invalid("id", "not [a-z0-9_-]{1,64}"));
        }
        let t = self.known(&r.when, "when", self.trigger(&r.when.id))?;
        self.params("when.params", t, &r.when)?;
        for (i, s) in r.steps.iter().enumerate() {
            self.step(&format!("do[{i}]"), s, "routine")?;
        }
        if r.end.after_ms.is_some_and(|ms| ms > END_MAX_MS) {
            return Err(Fault::invalid("end.after_ms", "too long"));
        }
        Ok(())
    }

    fn known<'a>(&self, s: &Step, at: &str, e: Option<&'a Entry>) -> Result<&'a Entry, Fault> {
        let e = e.ok_or_else(|| Fault::unsupported(at, format!("unknown {}", s.id)))?;
        if e.since > VERSION {
            return Err(Fault::unsupported(at, format!("{} is of a newer Lume", s.id)));
        }
        if !e.on.iter().any(|d| d == "pc") {
            return Err(Fault::unsupported(at, format!("{} does not run on the PC", s.id)));
        }
        Ok(e)
    }

    fn step(&self, at: &str, s: &Step, place: &str) -> Result<(), Fault> {
        let a = self.known(s, at, self.action(&s.id))?;
        if !a.r#where.iter().any(|w| w == place) {
            return Err(Fault::invalid(at, format!("{} is not for {place}", s.id)));
        }
        self.params(&format!("{at}.params"), a, s)
    }

    fn params(&self, at: &str, e: &Entry, s: &Step) -> Result<(), Fault> {
        if let Some(k) = s.params.keys().find(|k| !e.params.iter().any(|p| &p.id == *k)) {
            return Err(Fault::invalid(format!("{at}.{k}"), "unknown parameter"));
        }
        for p in &e.params {
            let at = format!("{at}.{}", p.id);
            match s.params.get(&p.id) {
                Some(v) => self.param(&at, p, v)?,
                None if p.required => return Err(Fault::invalid(at, "missing")),
                None => {}
            }
        }
        Ok(())
    }

    fn param(&self, at: &str, p: &Param, v: &Value) -> Result<(), Fault> {
        let range = |n: u64| p.min.is_none_or(|m| n >= m) && p.max.is_none_or(|m| n <= m);
        let ok = match p.kind.as_str() {
            "bool" => v.is_boolean(),
            "percent" | "duration" => v.as_u64().is_some_and(range),
            "text" => v.as_str().is_some_and(|t| !t.trim().is_empty() && p.max.is_none_or(|m| t.chars().count() as u64 <= m)),
            "display" => v.is_string(),
            "app" => serde_json::from_value::<crate::routine::AppRef>(v.clone()).is_ok_and(|a| match a {
                crate::routine::AppRef::App { app_id, name } => !app_id.is_empty() && !name.is_empty(),
                crate::routine::AppRef::Site { title, name } => !title.is_empty() && !name.is_empty(),
            }),
            "answers" => {
                let Some(list) = v.as_array() else { return Err(Fault::invalid(at, "not a list")) };
                if !range(list.len() as u64) {
                    return Err(Fault::invalid(at, "how many answers"));
                }
                for (i, a) in list.iter().enumerate() {
                    let at = format!("{at}[{i}]");
                    let a: crate::routine::Answer =
                        serde_json::from_value(a.clone()).map_err(|e| Fault::invalid(&at, e.to_string()))?;
                    let n = a.text.trim().chars().count();
                    if n == 0 || n > ANSWER_MAX {
                        return Err(Fault::invalid(format!("{at}.text"), "answer text"));
                    }
                    for (j, s) in a.steps.iter().enumerate() {
                        self.step(&format!("{at}.do[{j}]"), s, "answer")?;
                    }
                }
                true
            }
            other => return Err(Fault::unsupported(at, format!("type {other} is of a newer Lume"))),
        };
        if ok { Ok(()) } else { Err(Fault::invalid(at, format!("not a good {}", p.kind))) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routine::Routines;

    fn example() -> Routine {
        let rs: Routines = serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap();
        rs.routines[0].clone()
    }

    #[test]
    fn the_catalog_reads_and_the_example_passes() {
        let c = Catalog::get();
        assert_eq!(c.v, 1);
        for id in ["ask", "screen.gray", "screen.brightness", "sound.volume", "app.leave", "wait", "ask.again"] {
            assert!(c.action(id).is_some(), "{id}");
        }
        assert_eq!(c.trigger("app.front").and_then(|t| t.end_after_ms), Some(1000));
        assert_eq!(c.check(&example()), Ok(()));
    }

    #[test]
    fn a_newer_step_is_unsupported_and_a_bad_value_is_invalid_with_its_place() {
        let c = Catalog::get();
        let mut r = example();
        r.steps.push(Step::new("phone.hotspot", serde_json::json!({"on": true})));
        assert_eq!(c.check(&r).unwrap_err().code, "unsupported");

        let mut r = example();
        r.steps[1].params.insert("on".into(), serde_json::json!("yes"));
        assert_eq!(c.check(&r).unwrap_err(), Fault::invalid("do[1].params.on", "not a good bool"));

        let mut r = example();
        r.steps[0].params["answers"][2]["do"][0] = serde_json::json!({"id": "screen.gray", "params": {"on": 3}});
        assert_eq!(c.check(&r).unwrap_err().at, "do[0].params.answers[2].do[0].params.on");

        let mut r = example();
        r.steps.push(Step::new("wait", serde_json::json!({"for_ms": 5000})));
        assert_eq!(c.check(&r).unwrap_err(), Fault::invalid("do[2]", "wait is not for routine"));

        let mut r = example();
        r.steps.push(Step::new("sound.volume", serde_json::json!({"level": 140})));
        assert_eq!(c.check(&r).unwrap_err().at, "do[2].params.level");

        let mut r = example();
        r.end.after_ms = Some(END_MAX_MS);
        assert_eq!(c.check(&r), Ok(()));
        r.end.after_ms = Some(END_MAX_MS + 1);
        assert_eq!(c.check(&r).unwrap_err().at, "end.after_ms");
    }

    #[test]
    fn defaults_come_from_the_catalog() {
        let c = Catalog::get();
        let gray = c.action("screen.gray").unwrap();
        let s = Step::new("screen.gray", serde_json::json!({}));
        assert_eq!(c.value(gray, &s, "on"), Some(&serde_json::json!(true)));
    }
}
