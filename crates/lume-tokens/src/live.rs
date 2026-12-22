//! Values tried out live: `[tokens]` of `tuning.toml` on top of the set
//! built in, read by the same reader as the build.

use crate::read::{Read, Value, read};
use crate::{Color, Pair, Paint, Set, TextStyle, Weight, values};

const FILE: &str = include_str!("../tokens.toml");

/// What the screen follows with the program open, for now: a program takes
/// the rest from the constants, built in, until its widgets read `now()`.
const FOLLOWED: [&str; 3] = ["palette.", "text.style.", "base."];

/// A set to install, and what it changes that takes a build to show.
#[derive(Debug, PartialEq)]
pub struct Tried {
    pub set: Set,
    pub not_followed: Vec<String>,
}

/// The set with `[tokens]` of `tuning` (the text of `tuning.toml`) on top;
/// the one built in without that table. The error names the token.
pub fn tried(tuning: &str) -> Result<Tried, String> {
    let root: toml::Table = tuning.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let over = match root.get("tokens") {
        None => return Ok(Tried { set: crate::set::FACTORY.clone(), not_followed: Vec::new() }),
        Some(t) => t.as_table().ok_or("`tokens` is a table")?,
    };
    let read = read(FILE, Some(values::VISUAL), Some(over))?;
    let mut not_followed: Vec<String> = read.over.iter().filter(|p| !FOLLOWED.iter().any(|f| p.starts_with(f))).cloned().collect();
    if read.visual != values::VISUAL {
        not_followed.push(format!("visual = {:?} (colours and texts alone)", read.visual));
    }
    Ok(Tried { set: Set::of(&read)?, not_followed })
}

pub(crate) fn take<T: Take>(read: &Read, path: &str) -> Result<T, String> {
    read.values.get(path).and_then(T::of).ok_or(format!("{path}: not a value this program knows"))
}

pub(crate) trait Take: Sized {
    fn of(v: &Value) -> Option<Self>;
}

macro_rules! take {
    ($($ty:ty: $pattern:pat => $value:expr;)*) => {$(
        impl Take for $ty {
            fn of(v: &Value) -> Option<Self> {
                match v {
                    $pattern => Some($value),
                    _ => None,
                }
            }
        }
    )*};
}

take! {
    f32: Value::Number(n) => *n;
    u16: Value::Icon(n) => *n;
    // As long as the set it is in, which is never given back.
    &'static str: Value::Text(s) => s.clone().leak();
    Weight: Value::Weight(w) => *w;
    Color: Value::Color(c) => *c;
    (f32, f32): Value::Size(w, h) => (*w, *h);
    TextStyle: Value::Style(s) => *s;
    Paint: Value::Paint(p) => *p;
}

impl<const N: usize> Take for [f32; N] {
    fn of(v: &Value) -> Option<Self> {
        match v {
            Value::Numbers(n) => n.as_slice().try_into().ok(),
            _ => None,
        }
    }
}

impl<T: Take> Take for Pair<T> {
    fn of(v: &Value) -> Option<Self> {
        match v {
            Value::Pair(p) => Some(Pair { dark: T::of(&p.dark)?, light: T::of(&p.light)? }),
            _ => None,
        }
    }
}
