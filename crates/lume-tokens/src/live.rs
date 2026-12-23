//! Values tried out live: `[tokens]` of `tuning.toml` on top of the set
//! built in, read by the same reader as the build.

use crate::read::{Read, Value, read};
use crate::{Color, Pair, Paint, Set, TextStyle, Weight, values};

const FILE: &str = include_str!("../tokens.toml");

/// The tables a program reads from `now()`; the rest it takes from the
/// constants, built in, until its widgets are written again.
const FOLLOWED: [&str; 26] = [
    "palette.",
    "text.style.",
    "control.",
    "switch.",
    "slider.tahoe_",
    "select.",
    "stepper.",
    "field.",
    "segmented.",
    "window.",
    "tab.",
    "sheet.",
    "dialog.",
    "well.",
    "avatar.",
    "label.",
    "group.",
    "side.",
    "key.",
    "bar.",
    "wall.",
    "toast.",
    "glance.",
    "checkbox.",
    "level.",
    "tip.",
];

/// Agreed with the compositor, which was built with them too: never one side
/// alone.
const AGREED: &str = "popup_glass";

/// Who keeps the value built in of a token that the rest of the screen
/// follows. lume-ui's `tests/followed.rs` checks both lists against the code.
const EXCEPT: [(&str, &[&str]); 5] = [
    (
        "in the popups of the glass material, which have their own",
        &[
            "palette.fg", "palette.fg_subtle", "palette.pill", "palette.pill_edge", "palette.hover", "palette.plate",
            "palette.plate_hover", "palette.plate_pressed", "palette.button", "palette.button_hover", "palette.button_pressed",
            "palette.track_filled", "palette.chevron", "palette.chevron_pressed", "palette.notif_peek", "palette.link",
            "palette.selection", "palette.glyph_bg", "palette.separator", "palette.row_veil", "palette.row_veil_pressed",
            "palette.card.bg", "palette.card.edge", "palette.card.shadow", "palette.card.divider", "palette.card.track",
            "palette.card.row_hover", "palette.card.row_pressed", "palette.frame.line", "palette.frame.rim",
            "palette.control.top", "palette.control.base", "palette.control.hover", "palette.control.pressed",
            "palette.control.fill", "palette.control.fill_2", "palette.control.ink_3", "palette.control.row_on",
            "palette.control.row_on_hover", "palette.control.row_on_pressed", "palette.control.thumb",
            "palette.control.danger_soft", "palette.control.success_soft",
        ],
    ),
    ("in Settings", &["palette.fg"]),
    ("in Settings, the Calculator and the Editor", &["palette.fg_subtle"]),
    // It has `lume_ui::segmented`, of before `shell::segmented`.
    (
        "in the Terminal",
        &[
            "segmented.height", "segmented.inset", "segmented.item_pad_x", "segmented.track", "segmented.thumb_dark",
            "segmented.thumb_edge", "segmented.thumb_shadow", "segmented.thumb_shadow_y", "segmented.thumb_shadow_blur",
        ],
    ),
    // lume-cosmic-theme writes theirs, and lume-comp is told on a change of
    // settings.json.
    ("in the apps of COSMIC, GTK and Qt and on the windows' borders", &["palette.accent"]),
];

/// The same in the set `nevoa`: a popup there is drawn with all the others,
/// on a sheet whose gray is agreed with the compositor.
const ONLY_THE_SHEET: &[&str] = &["palette.frame.line", "palette.frame.rim", "palette.card.shadow"];

/// Where a token, changed live, still shows the value built in: everywhere,
/// in some places, or (None) nowhere.
pub fn kept(path: &str) -> Option<String> {
    if !FOLLOWED.iter().any(|f| path.starts_with(f)) {
        return Some(format!("{path} takes a build to show"));
    }
    let glass = if values::VISUAL == "hoje" { EXCEPT[0].1 } else { ONLY_THE_SHEET };
    let kept_in = |(i, (_, paths)): &(usize, &(&str, &[&str]))| if *i == 0 { glass.contains(&path) } else { paths.contains(&path) };
    let places: Vec<&str> = EXCEPT.iter().enumerate().filter(kept_in).map(|(_, (place, _))| *place).collect();
    (!places.is_empty()).then(|| format!("{path} takes a build to show {}", places.join(", and ")))
}

/// The name of every token.
pub fn paths() -> Vec<String> {
    read(FILE, Some(values::VISUAL), None).map(|r| r.values.into_keys().collect()).unwrap_or_default()
}

/// A set to install, and what of it takes a build to show.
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
    if over.contains_key(AGREED) {
        return Err(format!("{AGREED}: agreed with the compositor, it takes a build of both"));
    }
    let built = read(FILE, Some(values::VISUAL), None)?;
    let read = read(FILE, Some(values::VISUAL), Some(over))?;
    let not_followed = if read.visual == values::VISUAL {
        // By what changed, not by what was written: one raw colour of
        // `[base]` is in several tokens, some of them constants.
        let changed = read.values.iter().filter(|(path, value)| built.values.get(*path) != Some(value));
        changed.filter_map(|(path, _)| kept(path)).collect()
    } else {
        vec![format!("the set {:?} shows in part, colours and texts: the whole of it takes a build", read.visual)]
    };
    Ok(Tried { set: Set::of(&read)?, not_followed })
}

pub(crate) fn take<T: Take>(read: &Read, path: &str) -> Result<T, String> {
    read.values.get(path).and_then(T::of).ok_or(format!("{path}: not a value this program knows"))
}

/// `s` for as long as the program: the sets are never given back. A name
/// already kept is the same one, however many times the file is read.
pub(crate) fn forever(s: &str) -> &'static str {
    use std::collections::BTreeSet;
    use std::sync::{Mutex, PoisonError};
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(name) = names.get(s) {
        return name;
    }
    let name: &'static str = s.to_owned().leak();
    names.insert(name);
    name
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
    &'static str: Value::Text(s) => forever(s);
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
