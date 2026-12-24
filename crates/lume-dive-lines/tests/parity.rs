// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Freefall contributors
//
// From Freefall, clients/brain/lines/tests/parity.rs, commit 5b2430cd1ff8417cf43e6cdbc0bb0ecd66b7436e. The license is in LICENSE-MIT.
// Changed for LumeOS: only the cases of the commands that are here, at most 80 of each kind, and no sweeps.

//! The line parser against the results of the Python parser it was made from, written in `fixtures/lines_cases.json`. Any
//! difference fails: a command, a rejection with its reason, or none, the canonical line, every arg.

use lume_dive_lines::commands::{Elements, Parsed, parse_line};
use lume_dive_lines::keys::{normalize_key, parse_combo};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/lines_cases.json")).unwrap()
}

fn elements(e: &Value) -> Elements {
    let items = e["items"].as_object().unwrap().iter().map(|(k, v)| (k.parse().unwrap(), v.clone())).collect();
    Elements { table: e["table"].clone(), items }
}

/// An element command's args carry the table's element and id: check them, then replace them with the markers the fixture uses.
fn project(p: Option<Parsed>, e: Option<&Elements>) -> Value {
    let mut v = p.map_or(Value::Null, |p| p.to_json());
    if let Some(a) = v.get_mut("args").and_then(Value::as_object_mut)
        && a.contains_key("element")
    {
        let e = e.expect("element command without a table");
        let n = a["el"].as_i64().unwrap();
        assert_eq!(Some(&a["element"]), e.get(n), "element #{n} is the table's");
        assert_eq!(a["table"], e.table);
        a.insert("element".into(), json!("<el>"));
        a.insert("table".into(), json!("<table>"));
    }
    v
}

#[test]
fn every_line_parses_like_python() {
    let f = fixture();
    let lines = f["lines"].as_array().unwrap();
    let mut diffs = vec![];
    for c in lines {
        let e = c["e"].as_u64().map(|i| elements(&f["tables"][i as usize]));
        let (width, height) = (c["w"].as_i64(), c["h"].as_i64());
        let got = parse_line(c["l"].as_str().unwrap(), width, height, c["i"].as_i64().unwrap(), e.as_ref(), c["k"].as_bool().unwrap());
        let got = project(got, e.as_ref());
        if got != c["o"] {
            diffs.push(format!("{}\n  rust   {got}\n  python {}", c["l"], c["o"]));
        }
    }
    assert!(diffs.is_empty(), "{} of {}:\n{}", diffs.len(), lines.len(), diffs[..diffs.len().min(40)].join("\n"));
    assert!(lines.len() > 2_000, "only {}", lines.len());
}

#[test]
fn key_names_match_python() {
    let f = fixture();
    let mut diffs = vec![];
    for k in f["keys"].as_array().unwrap() {
        let s = k[1].as_str().unwrap();
        for (windows, want) in [(false, &k[2]), (true, &k[3])] {
            let got = if k[0] == "key" { json!(normalize_key(s, windows)) } else { json!(parse_combo(s, windows)) };
            if got != *want {
                diffs.push(format!("{} {s:?} windows={windows}: rust {got} python {want}", k[0]));
            }
        }
    }
    let single = f["single_keys"].as_object().unwrap();
    for ch in (0..=0x0010_FFFF_u32).filter_map(char::from_u32) {
        let got = normalize_key(&ch.to_string(), false);
        let want = single.get(&u32::from(ch).to_string()).and_then(Value::as_str);
        if got.as_deref() != want {
            diffs.push(format!("normalize_key {ch:?}: rust {got:?} python {want:?}"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs[..diffs.len().min(40)].join("\n"));
}

#[test]
fn the_tables_are_of_the_python_of_the_fixture() {
    assert_eq!(fixture()["unidata"], lume_dive_lines::pyclass::UNIDATA);
}
