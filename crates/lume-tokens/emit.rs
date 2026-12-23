//! A set as Rust: `values.rs`, a constant by token, and `set.rs`, a struct
//! by table with the same values and how to fill it from a file read later.

use std::fmt::Write;

use crate::read::{Read, Value};

fn rust(v: &Value) -> String {
    match v {
        Value::Number(n) => format!("{n:?}"),
        Value::Icon(n) => n.to_string(),
        Value::Text(s) => format!("{s:?}"),
        Value::Numbers(n) => format!("{n:?}"),
        Value::Size(w, h) => format!("({w:?}, {h:?})"),
        Value::Pair(p) => format!("Pair {{ dark: {}, light: {} }}", rust(&p.dark), rust(&p.light)),
        Value::Weight(w) => format!("Weight::{w:?}"),
        // Their `{:?}` is Rust, once the names inside are in reach.
        Value::Color(c) => format!("{c:?}"),
        Value::Style(s) => format!("{s:?}").replace("weight: ", "weight: Weight::").replace("emphasized: ", "emphasized: Weight::"),
        Value::Paint(p) => {
            let p = format!("{p:?}").replace("ground: ", "ground: Ground::").replace("ink: ", "ink: Ink::");
            match p.strip_prefix("Color {") {
                Some(rest) => format!("Paint::Color {{{rest}"),
                None => format!("Paint::{p}"),
            }
        }
    }
}

/// `text.style` is the struct `TextStyle`, the root `Set`.
fn struct_name(path: &str) -> String {
    let word = |w: &str| w[..1].to_ascii_uppercase() + &w[1..];
    if path.is_empty() { "Set".into() } else { path.split(['.', '_']).map(word).collect() }
}

/// The tokens and the tables right under `path`.
fn under<'a>(read: &'a Read, path: &str) -> (Vec<(&'a str, &'a Value)>, Vec<&'a str>) {
    let prefix = if path.is_empty() { String::new() } else { format!("{path}.") };
    let (mut tokens, mut tables) = (Vec::new(), Vec::new());
    for (at, value) in &read.values {
        let Some(rest) = at.strip_prefix(&prefix) else { continue };
        match rest.split_once('.') {
            None => tokens.push((rest, value)),
            Some((table, _)) if !tables.contains(&table) => tables.push(table),
            Some(_) => {}
        }
    }
    (tokens, tables)
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

/// Of the values, not of the file: a comment changes nothing.
fn hash(rust: &str) -> u64 {
    rust.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn modules(out: &mut String, read: &Read, path: &str) {
    let (tokens, tables) = under(read, path);
    for (key, value) in tokens {
        writeln!(out, "pub const {}: {} = {};", key.to_ascii_uppercase(), value.ty(), rust(value)).unwrap();
    }
    for table in tables {
        writeln!(out, "pub mod {table} {{\nuse crate::*;").unwrap();
        let from = out.len();
        modules(out, read, &join(path, table));
        // Agreed with lume-comp, which says which values it draws by.
        if join(path, table) == "popup_glass" {
            let hash = hash(&out[from..]);
            writeln!(out, "/// The hash of these values, whatever the rest.\npub const STAMP: &str = \"{hash:016x}\";").unwrap();
        }
        writeln!(out, "}}").unwrap();
    }
}

pub fn values(read: &Read) -> String {
    let mut out = String::new();
    modules(&mut out, read, "");
    let hash = hash(&out);
    writeln!(out, "/// The set built in.\npub const VISUAL: &str = {:?};", read.visual).unwrap();
    writeln!(out, "/// The set and the hash of its values, as a program says which it was built with.").unwrap();
    writeln!(out, "pub const STAMP: &str = \"lume-tokens {} {hash:016x}\";", read.visual).unwrap();
    out
}

pub fn set(read: &Read) -> String {
    let mut out = String::new();
    structs(&mut out, read, "");
    writeln!(out, "/// The set built in.\npub static FACTORY: Set = {};", filled(read, "", "crate::values::VISUAL", &|_, at| {
        let mut path: Vec<&str> = at.split('.').collect();
        let name = path.pop().unwrap_or_default().to_ascii_uppercase();
        path.push(&name);
        format!("crate::values::{}", path.join("::"))
    }))
    .unwrap();
    writeln!(out, "#[cfg(feature = \"live\")]\nimpl Set {{").unwrap();
    writeln!(out, "pub(crate) fn of(read: &crate::read::Read) -> Result<Set, String> {{\nuse crate::live::take;").unwrap();
    writeln!(out, "Ok({})\n}}\n}}", filled(read, "", "crate::live::forever(&read.visual)", &|_, at| format!("take(read, {at:?})?"))).unwrap();
    out
}

fn structs(out: &mut String, read: &Read, path: &str) {
    let (tokens, tables) = under(read, path);
    match path {
        "" => writeln!(out, "/// `tokens.toml`.").unwrap(),
        _ => writeln!(out, "/// `[{path}]` of `tokens.toml`.").unwrap(),
    }
    writeln!(out, "#[derive(Clone, Debug, PartialEq)]\npub struct {} {{", struct_name(path)).unwrap();
    if path.is_empty() {
        writeln!(out, "/// Its name: `hoje`, `nevoa`.\npub visual: &'static str,").unwrap();
    }
    for (key, value) in tokens {
        writeln!(out, "pub {key}: {},", value.ty()).unwrap();
    }
    for table in &tables {
        writeln!(out, "pub {table}: {},", struct_name(&join(path, table))).unwrap();
    }
    writeln!(out, "}}").unwrap();
    for table in tables {
        structs(out, read, &join(path, table));
    }
}

fn filled(read: &Read, path: &str, visual: &str, value: &dyn Fn(&Value, &str) -> String) -> String {
    let (tokens, tables) = under(read, path);
    let mut out = format!("{} {{\n", struct_name(path));
    if path.is_empty() {
        writeln!(out, "visual: {visual},").unwrap();
    }
    for (key, v) in tokens {
        writeln!(out, "{key}: {},", value(v, &join(path, key))).unwrap();
    }
    for table in tables {
        writeln!(out, "{table}: {},", filled(read, &join(path, table), visual, value)).unwrap();
    }
    out + "}"
}
