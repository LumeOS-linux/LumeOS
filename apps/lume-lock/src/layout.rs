// SPDX-License-Identifier: GPL-3.0-only
//! Which keyboard layout the password is typed in, from the seat's keymap
//! (xkb text) and the active group.

/// The parts of an xkb include string, split on `+` (and on `_`, which is
/// what xkbcommon writes in their place when it prints a keymap:
/// `pc_us_inet(evdev)`), never inside parentheses (`fr(oss_latin9)`).
fn parts(spec: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, ch) in spec.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '+' | '_' if depth == 0 => {
                out.push(&spec[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&spec[start..]);
    out
}

/// The layouts of an xkb keymap, in group order, from its `xkb_symbols`
/// include line: `"pc+br+us:2+inet(evdev)"` is `br` then `us`. The first
/// layout carries no `:N`; options (`inet(evdev)`, `level3(ralt_switch)`)
/// carry none either and come after it. xkbcommon prints both `+` and `:`
/// as `_` (`"pc_br_us_2_inet(evdev)"`), so a bare number is the group of the
/// name before it.
pub fn layouts(keymap: &str) -> Vec<String> {
    let Some(line) = keymap.lines().map(str::trim).find(|l| l.starts_with("xkb_symbols")) else {
        return Vec::new();
    };
    let Some(spec) = line.split('"').nth(1) else { return Vec::new() };
    let mut entries: Vec<(Option<u32>, String)> = Vec::new();
    for token in parts(spec) {
        if let Ok(g) = token.parse::<u32>() {
            if let Some(last) = entries.last_mut() {
                last.0 = Some(g);
            }
            continue;
        }
        let (body, group) = match token.rsplit_once(':') {
            Some((b, g)) => match g.parse::<u32>() {
                Ok(g) => (b, Some(g)),
                Err(_) => (token, None),
            },
            None => (token, None),
        };
        let name = body.split('(').next().unwrap_or("").trim();
        if !name.is_empty() && name != "pc" {
            entries.push((group, name.to_string()));
        }
    }
    let mut out: Vec<(u32, String)> = Vec::new();
    let mut first_seen = false;
    for (group, name) in entries {
        match group {
            Some(g) => out.push((g, name)),
            None if !first_seen => {
                first_seen = true;
                out.push((1, name));
            }
            None => {}
        }
    }
    out.sort_by_key(|(g, _)| *g);
    out.into_iter().map(|(_, n)| n).collect()
}

/// The active layout's short label ("BR"), or None before a keymap arrived.
pub fn label(keymap: &str, group: u32) -> Option<String> {
    layouts(keymap).get(group as usize).map(|n| n.to_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYMAP: &str = "xkb_keymap {\n\txkb_keycodes  \"evdev+aliases(qwerty)\"\t{ };\n\txkb_types     \"complete\"\t{ };\n\txkb_symbols   \"pc+br+us(intl):2+inet(evdev)+level3(ralt_switch)\"\t{ };\n};\n";

    #[test]
    fn reads_layouts_in_group_order() {
        assert_eq!(layouts(KEYMAP), ["br", "us"]);
        assert_eq!(label(KEYMAP, 0).as_deref(), Some("BR"));
        assert_eq!(label(KEYMAP, 1).as_deref(), Some("US"));
        assert_eq!(label(KEYMAP, 2), None);
    }

    #[test]
    fn reads_the_names_xkbcommon_prints() {
        // What libxkbcommon 1.13 prints (`xkbcli compile-keymap`): both `+`
        // and `:` become `_`.
        assert_eq!(layouts("xkb_symbols \"pc_us_inet(evdev)\" {"), ["us"]);
        let k = "xkb_symbols \"pc_br_us_2_inet(evdev)_group(alt_shift_toggle)\" {";
        assert_eq!(layouts(k), ["br", "us"]);
        assert_eq!(label(k, 1).as_deref(), Some("US"));
        assert_eq!(layouts("xkb_symbols \"pc_br_us(intl)_2_inet(evdev)\" {"), ["br", "us"]);
        assert_eq!(layouts("xkb_symbols \"pc_br_us_2_fr(oss)_3_inet(evdev)\" {"), ["br", "us", "fr"]);
        assert_eq!(layouts("xkb_symbols \"pc_fr(oss_latin9)_inet(evdev)\" {"), ["fr"]);
    }

    #[test]
    fn one_layout_and_no_keymap() {
        assert_eq!(layouts("xkb_symbols \"pc+us+inet(evdev)\" { };"), ["us"]);
        assert_eq!(label("", 0), None);
    }
}
