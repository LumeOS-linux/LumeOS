//! Kvantum's theme in the look's colours. Its shapes are drawings, and stay:
//! a colour in one is told by what it paints there, and the tables below name
//! the look's that takes its place. The colours here are the old drawing's,
//! to be found and thrown away; none of them is ever drawn.

use lume_tokens::Set;

use crate::files::MARK;
use crate::look::Look;

/// Kvantum's drawings, in the old look.
const SVG_LIGHT: &str = include_str!("../../../themes/Kvantum/KvLibadwaita/KvLibadwaita.svg");
const SVG_DARK: &str = include_str!("../../../themes/Kvantum/KvLibadwaita/KvLibadwaitaDark.svg");
const CONF_LIGHT: &str = include_str!("../../../themes/Kvantum/KvLibadwaita/KvLibadwaita.kvconfig");
const CONF_DARK: &str = include_str!("../../../themes/Kvantum/KvLibadwaita/KvLibadwaitaDark.kvconfig");

/// Its settings and its drawing, on dark or on light.
pub fn settings(set: &Set, look: &Look) -> Result<String, String> {
    conf(set, look, if look.dark { CONF_DARK } else { CONF_LIGHT })
}

pub fn drawing(look: &Look) -> Result<String, String> {
    let drawn = if look.dark { recolour(look, SVG_DARK, &DARK) } else { recolour(look, SVG_LIGHT, &LIGHT) }?;
    // Whose it is goes in a <desc>: the mark has a -- in it, which no comment may.
    let root = drawn.find("<svg").and_then(|at| drawn[at..].find('>').map(|end| at + end + 1)).ok_or("a drawing without its <svg>")?;
    Ok(format!("{}\n  <desc>{MARK}</desc>{}", &drawn[..root], &drawn[root..]))
}

/// Not a colour that shows (a hint, a shadow of black): as it is.
const KEEP: &str = "";

type Table = [(&'static str, &'static str)];

const LIGHT: [(&str, &str); 32] = [
    ("#000006", "ink"),
    ("#ebebed", "solid-fill"),
    ("#ffffff", "page"),
    ("#fff", "page"),
    ("#3584e4", "accent"),
    ("#4990e7", "accent-hover"),
    ("#4285f4", "accent"),
    ("#3c84f7", "accent"),
    ("#81abdf", "accent"),
    ("#f2ffff", "on-accent"),
    ("#e6e6e6", "solid-fill"),
    ("#bfbfbf", "solid-fill-2"),
    ("#fafafb", "page"),
    ("#f9ffff", "page"),
    ("#c1c1c1", "ink-3"),
    ("#989898", "ink-3"),
    ("#a6a6a6", "ink-3"),
    ("#5a5a5a", "ink-3"),
    ("#bdbdbd", "ink-3"),
    ("#b0b0b0", "ink-3"),
    ("#f04a50", "close-hover"),
    ("#cfcfcf", "solid-hover"),
    ("#a9a9a9", "solid-fill-2"),
    ("#b3b3b3", "solid-chosen"),
    ("#b6b6b6", "solid-line"),
    ("#444444", "ink"),
    ("#333333", "ink"),
    ("#333", "ink"),
    ("#1d1d20", "ink"),
    ("#212121", "ink"),
    ("#b74aff", KEEP),
    ("#090000", KEEP),
];

const DARK: [(&str, &str); 33] = [
    ("#ffffff", "ink"),
    ("#fff", "ink"),
    ("#dfdfdf", "ink"),
    ("#2e2e32", "page"),
    ("#1d1d20", "page"),
    ("#2c2c2c", "page"),
    ("#222226", "page"),
    ("#212121", "page"),
    ("#333", "page"),
    ("#3584e4", "accent"),
    ("#4990e7", "accent-hover"),
    ("#4285f4", "accent"),
    ("#587392", "accent"),
    ("#5a616e", "accent"),
    ("#f2ffff", "on-accent"),
    ("#4b4b4b", "solid-fill-2"),
    ("#444444", "solid-fill-2"),
    ("#616161", "solid-fill-2"),
    ("#797979", "solid-fill-2"),
    ("#414141", "solid-fill"),
    ("#3d3d3d", "solid-fill"),
    ("#4f4f4f", "solid-hover"),
    ("#6e6e6e", "solid-chosen"),
    ("#c1c1c1", "ink-3"),
    ("#989898", "ink-3"),
    ("#707070", "ink-3"),
    ("#5a5a5a", "ink-3"),
    ("#404040", "ink-3"),
    ("#acb1bc", "ink-3"),
    ("#646464", "ink-3"),
    ("#b6b6b6", "solid-line"),
    ("#f04a50", "close-hover"),
    ("#b74aff", KEEP),
];

/// Parts where a colour (any, when none is said) means something else than
/// elsewhere in the drawing.
const PARTS: [(&str, &str, &str); 9] = [
    ("itemview-toggled", "", "solid-chosen"),
    ("itemview-pressed", "", "solid-chosen"),
    ("scrollbarslider", "", "ink-3"),
    ("tooltip-normal", "", "page"),
    ("mdi-close-pressed", "", "close-pressed"),
    // What is typed in, and the panel of the tabs, on the dark drawing.
    ("lineedit", "#2e2e32", "solid-fill"),
    ("combo", "#2e2e32", "solid-fill"),
    ("tabframe", "#2e2e32", "card"),
    ("tabframe", "#ffffff", "card"),
];

/// A drawing in the look's colours. A colour that no table knows is an error:
/// it would be left out of the look without anyone noticing.
fn recolour(look: &Look, svg: &str, table: &Table) -> Result<String, String> {
    let mut out = String::with_capacity(svg.len());
    // The elements that are open, with the name of the part each is of.
    let mut open: Vec<Option<&str>> = Vec::new();
    let mut rest = svg;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let len = if rest.starts_with("<!--") { rest.find("-->").map(|e| e + 3) } else { rest.find('>').map(|e| e + 1) };
        let len = len.ok_or("a tag that does not end")?;
        let (tag, after) = rest.split_at(len);
        rest = after;
        if tag.starts_with("<!") || tag.starts_with("<?") {
            out.push_str(tag);
            continue;
        }
        if tag.starts_with("</") {
            open.pop();
            out.push_str(tag);
            continue;
        }
        // Inkscape's own window, with a colour for its desk.
        if tag.starts_with("<sodipodi:") {
            if !tag.ends_with("/>") {
                open.push(None);
            }
            out.push_str(tag);
            continue;
        }
        let part = id(tag).or(open.last().copied().flatten());
        colours(look, tag, part, table, &mut out)?;
        if !tag.ends_with("/>") {
            open.push(part);
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// The element's id, if it is a part of Kvantum's and not Inkscape's number.
fn id(tag: &str) -> Option<&str> {
    let at = tag.find(" id=\"").or(tag.find("\nid=\""))? + 5;
    let id = &tag[at..at + tag[at..].find('"')?];
    let numbered = id.trim_end_matches(|c: char| c.is_ascii_digit() || c == '-');
    let drawn = ["path", "rect", "g", "circle", "use", "stop", "linearGradient", "radialGradient", "svg", "defs", "layer", "image", "ellipse"];
    (!drawn.contains(&numbered)).then_some(id)
}

fn colours(look: &Look, tag: &str, part: Option<&str>, table: &Table, out: &mut String) -> Result<(), String> {
    let mut rest = tag;
    while let Some(at) = rest.find('#') {
        let digits = rest[at + 1..].bytes().take_while(u8::is_ascii_hexdigit).count();
        let paints = [":", "\"", ": "].iter().any(|b| rest[..at].ends_with(b));
        let end = at + 1 + digits;
        if !paints || !(digits == 3 || digits == 6) || rest[..at].ends_with("href=\"") {
            out.push_str(&rest[..at + 1]);
            rest = &rest[at + 1..];
            continue;
        }
        let old = rest[at..end].to_lowercase();
        let known = table.iter().find(|(c, _)| *c == old).map(|(_, name)| *name);
        // Black on the dark theme is only ever a shadow or a rim.
        let known = known.or((look.dark && (old == "#000006" || old == "#090000")).then_some(KEEP));
        let special = part.and_then(|p| PARTS.iter().find(|(name, of, _)| p.starts_with(name) && (of.is_empty() || *of == old))).map(|(.., name)| *name);
        let name = special.or(known).ok_or(format!("{old} ({}): no colour of the look stands for it", part.unwrap_or("?")))?;
        out.push_str(&rest[..at]);
        match look.color(name) {
            Some(c) => out.push_str(&c.hex().to_lowercase()),
            None if name == KEEP => out.push_str(&rest[at..end]),
            None => return Err(format!("no colour is called {name}")),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    Ok(())
}

/// What is typed in or picked from: Kvantum rounds these by itself, from the
/// same drawing, up to half of `frame.expansion`. Not the buttons: theirs it
/// makes a pill or leaves as drawn, and those of two lines come out squarer.
const ROUND: [&str; 3] = ["LineEdit", "ComboBox", "IndicatorSpinBox"];

/// Kvantum's settings: every line of a colour is the look's, and the corners
/// of the fields.
fn conf(set: &Set, look: &Look, text: &str) -> Result<String, String> {
    let mut out = format!("; {MARK}\n");
    for line in text.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')).filter(|n| ROUND.contains(n)) {
            out += &format!("[{name}]\nframe.expansion={}\n", set.control.radius * 2.0);
            continue;
        }
        let Some((key, _)) = line.split_once('=').filter(|(key, _)| key.ends_with(".color")) else {
            out += line;
            out.push('\n');
            continue;
        };
        let name = match key {
            "window.color" | "base.color" => "page",
            "alt.base.color" => "card",
            "button.color" => "solid-base",
            "light.color" => "solid-top",
            "mid.light.color" => "solid-fill",
            "mid.color" => "solid-fill-2",
            "dark.color" => "solid-line",
            "highlight.color" | "inactive.highlight.color" => "accent",
            "link.color" | "link.visited.color" => "accent-text",
            "highlight.text.color" => "on-accent",
            "text.color" | "window.text.color" | "button.text.color" | "tooltip.text.color" | "progress.indicator.text.color" => "ink",
            "disabled.text.color" | "text.disabled.color" => "",
            "text.normal.color" | "text.focus.color" | "text.press.color" | "text.toggle.color" => "ink",
            _ => return Err(format!("{key}: no colour of the look stands for it")),
        };
        let ink = look.color("ink").ok_or("no ink")?;
        let value = match look.color(name) {
            Some(c) => c.hex(),
            None => format!("{}{:02X}", ink.hex(), (set.control.disabled * 255.0).round() as u8),
        };
        out += &format!("{key}={value}\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_colours_change() {
        let set = lume_tokens::now();
        for (dark, old) in [(false, SVG_LIGHT), (true, SVG_DARK)] {
            let look = Look::new(set, dark, lume_tokens::accent(None, dark));
            let svg = drawing(&look).unwrap();
            let shape = |svg: &str| svg.lines().map(|l| l.split('#').next().unwrap().to_string()).collect::<Vec<_>>();
            // One line more, which draws nothing: whose it is.
            let whose = format!("\n  <desc>{MARK}</desc>");
            assert_eq!(svg.matches(&whose).count(), 1, "dark {dark}: whose it is");
            assert_eq!(shape(&svg.replace(&whose, "")), shape(old), "dark {dark}: the drawing itself changed");
            let drawn: String = svg.lines().filter(|l| !["pagecolor", "bordercolor", "deskcolor"].iter().any(|k| l.contains(k))).collect();
            for color in ["#3584e4", "#4990e7", "#ebebed", "#2e2e32"] {
                // The colours of the old look, unless a token is the same.
                let ours = look.colors().iter().any(|(_, c)| c.hex().eq_ignore_ascii_case(color));
                assert!(ours || !drawn.contains(color), "dark {dark}: {color} was left");
            }
        }
    }

    #[test]
    fn the_fields_corners_are_the_tokens() {
        let set = lume_tokens::now();
        for dark in [false, true] {
            let text = settings(set, &Look::new(set, dark, lume_tokens::accent(None, dark))).unwrap();
            for name in ROUND {
                let section = text.split("\n[").find(|s| s.starts_with(&format!("{name}]"))).unwrap();
                let said: Vec<&str> = section.lines().filter_map(|l| l.strip_prefix("frame.expansion=")).collect();
                assert_eq!(said, [format!("{}", set.control.radius * 2.0)], "{name}");
            }
        }
    }

    #[test]
    fn an_unknown_colour_is_said() {
        let look = Look::new(lume_tokens::now(), true, lume_tokens::accent(None, true));
        assert!(recolour(&look, "<svg><rect id=\"menu\" style=\"fill:#123456\"/></svg>", &DARK).unwrap_err().contains("#123456"));
        let kept = "<svg><use href=\"#abc\"/><g id=\"menu-shadow-top\"><path style=\"fill:#000006\"/></g></svg>";
        assert_eq!(recolour(&look, kept, &DARK).unwrap(), kept, "a reference, or a shadow, is not repainted");
    }
}
