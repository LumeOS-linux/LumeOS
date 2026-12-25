// SPDX-License-Identifier: GPL-3.0-only
//! A routine is a sentence: «When YouTube is in front, turn the screen gray,
//! and when it leaves, put it back». What it says comes from the catalogue:
//! here no trigger and no action is known by name, only its parameters' types.

use std::collections::HashMap;

use lume_routines::catalog::{Catalog, Entry, Param};
use lume_routines::routine::{Routine, Step};
use lume_routines::texts;
use serde_json::Value;

use crate::link::Choice;

/// What each type of parameter may be, as the engine told it.
pub type Lists = HashMap<String, Vec<Choice>>;

/// What of the sentence is changed by pressing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// The trigger itself.
    When,
    /// The action in this place.
    Do(usize),
    /// What happens in the end.
    End,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Word(String),
    Part { part: Part, says: String, icon: Option<Icon> },
    /// Something still to be chosen.
    Blank { part: Part, says: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    /// One of the catalogue's.
    Drawn(String),
    /// The one of this value, of this type.
    Of(String, Value),
}

/// A duration, in words.
pub fn duration(ms: u64) -> String {
    let said = |n: u64, unit: &str| format!("{n} {unit}");
    match ms {
        0 => "Right away".into(),
        ms if ms % 3_600_000 == 0 => said(ms / 3_600_000, "h"),
        ms if ms % 60_000 == 0 => said(ms / 60_000, "min"),
        ms if ms > 60_000 => format!("{} min {} s", ms / 60_000, ms % 60_000 / 1000),
        ms => said(ms.div_ceil(1000), "s"),
    }
}

/// How `value` is said, in a sentence. A choice carries its own name, or it is
/// the one the engine gave it.
pub fn value(param: &Param, value: Option<&Value>, lists: &Lists) -> Option<String> {
    let value = value.or(param.default.as_ref())?;
    Some(match param.kind.as_str() {
        "bool" => if value.as_bool()? { "on" } else { "off" }.into(),
        "percent" => format!("{}%", value.as_u64()?),
        "duration" => duration(value.as_u64()?).to_lowercase(),
        "text" => format!("“{}”", text(value).filter(|text| !text.trim().is_empty())?),
        "display" if value == "all" => "all displays".into(),
        kind => named(kind, value, lists).or_else(|| value.get("name")?.as_str().map(str::to_string)).or_else(|| Some(value.as_str()?.to_string()))?,
    })
}

/// A text, or the one of it in English.
pub fn text(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get("en")?.as_str())
}

fn named(kind: &str, value: &Value, lists: &Lists) -> Option<String> {
    lists.get(kind)?.iter().find(|choice| choice.value == *value).map(|choice| choice.name.clone())
}

/// `phrase` cut at its `{param}`s: the words, and the names of those.
fn cut(phrase: &str) -> Vec<Result<&str, &str>> {
    let (mut rest, mut out) = (phrase, Vec::new());
    while let Some((before, after)) = rest.split_once('{') {
        let Some((name, after)) = after.split_once('}') else { break };
        if !before.is_empty() {
            out.push(Ok(before));
        }
        out.push(Err(name));
        rest = after;
    }
    if !rest.is_empty() {
        out.push(Ok(rest));
    }
    out
}

fn param<'a>(entry: &'a Entry, id: &str) -> Option<&'a Param> {
    entry.params.iter().find(|p| p.id == id)
}

/// `step` in words alone. What is not chosen yet is `…`.
pub fn line(entry: Option<&Entry>, step: &Step, lists: &Lists) -> String {
    let Some(entry) = entry else { return texts::error("unsupported").unwrap_or_default().into() };
    cut(&entry.phrase.en)
        .into_iter()
        .map(|piece| match piece {
            Ok(words) => words.to_string(),
            Err(id) => param(entry, id).and_then(|p| value(p, step.params.get(id), lists)).unwrap_or_else(|| "…".into()),
        })
        .collect()
}

/// Whether its trigger lasts, and something of it is put back at its end.
pub fn ends(routine: &Routine, catalog: &Catalog) -> bool {
    catalog.trigger(&routine.when.id).is_some_and(|t| t.mode.as_deref() == Some("while"))
        && routine.steps.iter().any(|step| catalog.action(&step.id).is_some_and(|a| a.undo.as_deref() == Some("restore")))
}

fn end_phrase(routine: &Routine, catalog: &Catalog) -> String {
    catalog.trigger(&routine.when.id).and_then(|t| t.end_phrase.as_ref()).map_or_else(|| "when it ends".into(), |words| words.en.clone())
}

/// All of it on one line, as the list has it.
pub fn whole(routine: &Routine, catalog: &Catalog, lists: &Lists) -> String {
    let when = line(catalog.trigger(&routine.when.id), &routine.when, lists);
    let does: Vec<String> = routine.steps.iter().map(|step| line(catalog.action(&step.id), step, lists)).collect();
    let end = if ends(routine, catalog) && routine.end.restore { format!("; {}, put it back", end_phrase(routine, catalog)) } else { String::new() };
    format!("When {when} → {}{end}", if does.is_empty() { "…".into() } else { does.join(", ") })
}

/// It in pieces, as the maker writes it.
pub fn pieces(routine: &Routine, catalog: &Catalog, lists: &Lists) -> Vec<Piece> {
    let mut out = vec![Piece::Word("When".into())];
    match catalog.trigger(&routine.when.id) {
        Some(entry) => {
            for piece in cut(&entry.phrase.en) {
                match piece {
                    Ok(words) if words.trim().is_empty() => {}
                    Ok(words) => out.push(Piece::Word(words.trim().into())),
                    Err(id) => {
                        let Some(param) = param(entry, id) else { continue };
                        let given = routine.when.params.get(id);
                        out.push(match value(param, given, lists) {
                            Some(says) => Piece::Part { part: Part::When, says, icon: given.filter(|v| v.is_object()).map(|v| Icon::Of(param.kind.clone(), v.clone())) },
                            None => Piece::Blank { part: Part::When, says: format!("choose {}", with_article(&param.id)) },
                        });
                    }
                }
            }
            // All of it is pressed where nothing in it is.
            if !out.iter().any(|piece| !matches!(piece, Piece::Word(_))) {
                out = vec![Piece::Word("When".into()), Piece::Part { part: Part::When, says: entry.phrase.en.clone(), icon: Some(Icon::Drawn(entry.icon.clone())) }];
            }
        }
        None if routine.when.id.is_empty() => out.push(Piece::Blank { part: Part::When, says: "something happens".into() }),
        None => out.push(Piece::Part { part: Part::When, says: line(None, &routine.when, lists), icon: None }),
    }
    for (i, step) in routine.steps.iter().enumerate() {
        if i > 0 {
            out.push(Piece::Word("and".into()));
        }
        let entry = catalog.action(&step.id);
        out.push(Piece::Part { part: Part::Do(i), says: line(entry, step, lists), icon: entry.map(|e| Icon::Drawn(e.icon.clone())) });
    }
    if routine.steps.is_empty() {
        out.push(Piece::Blank { part: Part::Do(0), says: "do something".into() });
    } else if ends(routine, catalog) {
        out.push(Piece::Word(format!("and {},", end_phrase(routine, catalog))));
        let (says, icon) = if routine.end.restore { ("put it back", Some(Icon::Drawn("undo".into()))) } else { ("leave it so", None) };
        out.push(Piece::Part { part: Part::End, says: says.into(), icon });
    }
    out
}

fn with_article(word: &str) -> String {
    let an = word.starts_with(['a', 'e', 'i', 'o', 'u']);
    format!("{} {word}", if an { "an" } else { "a" })
}

/// A parameter's name, of its id: the catalogue has none for it.
pub fn label(param: &Param) -> String {
    let words = param.id.trim_end_matches("_ms").replace('_', " ");
    let mut letters = words.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// What it could be called.
pub fn suggested(routine: &Routine, catalog: &Catalog, lists: &Lists) -> String {
    let trigger = catalog.trigger(&routine.when.id);
    let what = trigger.and_then(|entry| {
        let of = entry.params.iter().find(|p| p.kind == "app")?;
        value(of, routine.when.params.get(&of.id), lists)
    });
    let what = what.or_else(|| trigger.map(|t| t.name.en.clone()));
    let does = routine.steps.first().and_then(|step| catalog.action(&step.id)).map(|a| a.name.en.clone());
    [what, does].into_iter().flatten().collect::<Vec<_>>().join(": ")
}

#[cfg(test)]
mod tests {
    use lume_routines::routine::Routines;
    use serde_json::json;

    use super::*;

    fn example() -> Routine {
        let all: Routines = serde_json::from_str(include_str!("../tests/contrato/routines.json")).unwrap();
        all.routines[0].clone()
    }

    #[test]
    fn the_contracts_routine_is_a_sentence() {
        let (routine, catalog, lists) = (example(), Catalog::get(), Lists::new());
        assert_eq!(
            whole(&routine, catalog, &lists),
            "When YouTube is in front → ask “Why are you opening it?”, turn the screen gray; when it leaves, put it back"
        );
        let words: Vec<String> = pieces(&routine, catalog, &lists)
            .into_iter()
            .map(|piece| match piece {
                Piece::Word(says) => says,
                Piece::Part { says, .. } => format!("[{says}]"),
                Piece::Blank { says, .. } => format!("<{says}>"),
            })
            .collect();
        assert_eq!(
            words.join(" "),
            "When [YouTube] is in front [ask “Why are you opening it?”] and [turn the screen gray] and when it leaves, [put it back]"
        );
        assert_eq!(suggested(&routine, catalog, &lists), "YouTube: Ask me something");
    }

    #[test]
    fn what_is_missing_and_what_is_newer_are_said() {
        let (catalog, lists) = (Catalog::get(), Lists::new());
        let mut routine = example();
        routine.when = Step::new("app.front", json!({}));
        routine.steps = vec![Step::new("phone.hotspot", json!({ "on": true }))];
        let pieces = pieces(&routine, catalog, &lists);
        assert!(pieces.contains(&Piece::Blank { part: Part::When, says: "choose an app".into() }));
        assert!(pieces.contains(&Piece::Part { part: Part::Do(0), says: "Update Lume to use this".into(), icon: None }));
        assert_eq!(whole(&routine, catalog, &lists), "When … is in front → Update Lume to use this");
    }

    #[test]
    fn a_value_not_given_is_the_catalogues() {
        let catalog = Catalog::get();
        let said = |id: &str, params: Value| line(catalog.action(id), &Step::new(id, params), &Lists::new());
        assert_eq!(said("screen.brightness", json!({})), "set the brightness of all displays to 30%");
        assert_eq!(said("wait", json!({ "for_ms": 90_000 })), "wait 1 min 30 s");
        assert_eq!(said("ask", json!({})), "ask “Why are you opening it?”");
        assert_eq!([duration(0), duration(10_000), duration(300_000), duration(7_200_000)], ["Right away", "10 s", "5 min", "2 h"]);
        let again = catalog.action("ask").unwrap().params.iter().find(|p| p.id == "again_after_ms").unwrap();
        assert_eq!(label(again), "Again after");
    }
}
