//! The font the emoji are drawn with. Named by its family: a text asked for in
//! any other font looks for the glyph through every font installed.

use std::path::PathBuf;
use std::sync::OnceLock;

/// Known color emoji font families in priority order.
const EMOJI_FAMILIES: [&str; 7] = [
    "Noto Color Emoji",
    "Twemoji",
    "Twitter Color Emoji",
    "Apple Color Emoji",
    "Segoe UI Emoji",
    "EmojiOne Color",
    "OpenMoji",
];

static EMOJI_FONT: OnceLock<Option<String>> = OnceLock::new();

fn pick_emoji_font_from(candidates: &[(&'static str, PathBuf)], fc_emoji_families: &str) -> Option<String> {
    if let Some((family, _)) = candidates.iter().find(|(_, p)| p.is_file()) {
        return Some((*family).to_string());
    }
    let mut first_other: Option<&str> = None;
    for line in fc_emoji_families.lines() {
        for part in line.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(&family) = EMOJI_FAMILIES.iter().find(|&&f| f.eq_ignore_ascii_case(trimmed)) {
                return Some(family.to_string());
            }
            if first_other.is_none() {
                first_other = Some(trimmed);
            }
        }
    }
    first_other.map(str::to_string)
}

/// The fast path, for the UI thread (only `stat` calls, zero subprocesses).
/// Whether the font is known now; when it is not, [`resolve`] is to run off
/// the UI thread.
pub fn resolve_fast() -> bool {
    if EMOJI_FONT.get().is_some() {
        return true;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let candidates = [
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/noto/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", home.join(".local/share/fonts/NotoColorEmoji.ttf")),
        ("Twemoji", PathBuf::from("/usr/share/fonts/twemoji/twemoji.ttf")),
        ("Twemoji", home.join(".local/share/fonts/twemoji.ttf")),
        ("Segoe UI Emoji", home.join(".local/share/fonts/microsoft/windows11/seguiemj.ttf")),
    ];
    if let Some(found) = pick_emoji_font_from(&candidates, "") {
        let _ = EMOJI_FONT.set(Some(found));
        return true;
    }
    false
}

/// Asks fontconfig (it forks `fc-list`: off the UI thread) for any installed color font covering
/// emoji (`U+1F600`), so systems with custom emoji fonts (e.g. JoyPixels) work
/// while systems without any emoji font still avoid the 664-font fallback scan.
pub fn resolve() {
    let fc = std::process::Command::new("fc-list")
        .args([":color=true:charset=1f600", "family"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let _ = EMOJI_FONT.set(pick_emoji_font_from(&[], &fc));
}

/// The family to draw emoji with, once it is known: never forks `fc-list`.
pub fn cached() -> Option<&'static str> {
    EMOJI_FONT.get().and_then(|f| f.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_font_resolution_avoids_fallback_scan_when_missing() {
        let dir = std::env::temp_dir().join(format!("lume-emoji-font-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Missing files + empty fc-list emoji output -> None (never falls through to 664-font scan).
        let missing = vec![("Noto Color Emoji", dir.join("NotoColorEmoji.ttf"))];
        assert_eq!(pick_emoji_font_from(&missing, ""), None);

        // Custom color emoji font outside the 7 known families (e.g. JoyPixels) still resolves.
        assert_eq!(pick_emoji_font_from(&missing, "JoyPixels\n"), Some("JoyPixels".to_string()));

        // Known family takes priority over an unlisted one when both are present.
        assert_eq!(
            pick_emoji_font_from(&missing, "JoyPixels\nTwemoji\n"),
            Some("Twemoji".to_string())
        );

        // Present file hits fast path directly.
        let present = dir.join("NotoColorEmoji.ttf");
        std::fs::write(&present, b"stub").unwrap();
        assert_eq!(
            pick_emoji_font_from(&[("Noto Color Emoji", present)], ""),
            Some("Noto Color Emoji".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
