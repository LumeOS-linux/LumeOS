//! Keyboard pointer (free mode of lume-hints, Super+Alt+H): speeds in
//! `~/.config/lumeos/tuning.toml`, section `[hints.free]`.
//!
//! The compositor reads the file again on the next key press after it changes, so nothing has to
//! be told. Only the keys of that section are touched; the rest of the file stays as it was.

use std::fs;
use std::path::PathBuf;

pub const SECTION: &str = "hints.free";

/// What the Settings show; the compositor has more keys (`start`, `smooth_ms`, `stop_ms`,
/// `scroll_speed`) that stay in the file only.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FreeTuning {
    /// Logical px/s with no speed key held.
    pub speed: f64,
    /// Factor while `A` is held.
    pub slow: f64,
    /// Factor for each of `S`, `D`, `F` held.
    pub multiplier: f64,
    /// Time to full speed, ms.
    pub ramp_ms: f64,
}

/// Same as the compositor's defaults (`hints_free::FreeConfig`).
impl Default for FreeTuning {
    fn default() -> Self {
        FreeTuning {
            speed: 1000.0,
            slow: 0.15,
            multiplier: 2.0,
            ramp_ms: 300.0,
        }
    }
}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config/lumeos/tuning.toml"))
}

fn section_name(line: &str) -> Option<&str> {
    let t = line.split('#').next().unwrap_or("").trim();
    (t.starts_with('[') && t.ends_with(']')).then(|| t.trim_start_matches('[').trim_end_matches(']').trim())
}

impl FreeTuning {
    pub fn parse(raw: &str) -> Self {
        let mut tuning = FreeTuning::default();
        let mut inside = false;
        for line in raw.lines() {
            if let Some(name) = section_name(line) {
                inside = name == SECTION;
                continue;
            }
            if !inside {
                continue;
            }
            let body = line.split('#').next().unwrap_or("");
            let Some((key, value)) = body.split_once('=') else {
                continue;
            };
            let Ok(value) = value.trim().replace('_', "").parse::<f64>() else {
                continue;
            };
            if !value.is_finite() {
                continue;
            }
            match key.trim() {
                "speed" => tuning.speed = value,
                "slow" => tuning.slow = value,
                "multiplier" => tuning.multiplier = value,
                "ramp_ms" => tuning.ramp_ms = value,
                _ => {}
            }
        }
        tuning
    }

    pub fn load() -> Self {
        path()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|raw| FreeTuning::parse(&raw))
            .unwrap_or_default()
    }

    fn entries(&self) -> [(&'static str, String); 4] {
        [
            ("speed", format!("{:.0}", self.speed)),
            ("slow", format!("{:.2}", self.slow)),
            ("multiplier", format!("{:.1}", self.multiplier)),
            ("ramp_ms", format!("{:.0}", self.ramp_ms)),
        ]
    }

    /// `raw` with our keys of `[hints.free]` set, everything else kept.
    pub fn apply_to(&self, raw: &str) -> String {
        let entries = self.entries();
        let mut written = [false; 4];
        let mut out: Vec<String> = Vec::new();
        let mut inside = false;
        let mut seen_section = false;
        let flush = |out: &mut Vec<String>, written: &mut [bool; 4]| {
            // Missing keys go right after the last line of the section.
            let at = out.iter().rposition(|l| !l.trim().is_empty()).map_or(out.len(), |i| i + 1);
            for (i, (key, value)) in entries.iter().enumerate() {
                if !written[i] {
                    out.insert(at + i, format!("{key} = {value}"));
                    written[i] = true;
                }
            }
        };
        for line in raw.lines() {
            if let Some(name) = section_name(line) {
                if inside {
                    flush(&mut out, &mut written);
                }
                inside = name == SECTION;
                seen_section |= inside;
                out.push(line.to_string());
                continue;
            }
            if inside {
                let key = line.split('#').next().unwrap_or("").split_once('=').map(|(k, _)| k.trim());
                if let Some(i) = key.and_then(|k| entries.iter().position(|(name, _)| *name == k)) {
                    let comment = line.find('#').map(|c| format!("  {}", &line[c..])).unwrap_or_default();
                    out.push(format!("{} = {}{}", entries[i].0, entries[i].1, comment));
                    written[i] = true;
                    continue;
                }
            }
            out.push(line.to_string());
        }
        if inside {
            flush(&mut out, &mut written);
        }
        if !seen_section {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("[{SECTION}]"));
            for (key, value) in entries {
                out.push(format!("{key} = {value}"));
            }
        }
        let mut text = out.join("\n");
        text.push('\n');
        text
    }

    /// Writes the file whole (temporary file, then rename), so the compositor never reads half of it.
    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = path() else {
            return Ok(());
        };
        let raw = fs::read_to_string(&path).unwrap_or_default();
        let text = self.apply_to(&raw);
        if text == raw {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, text)?;
        fs::rename(tmp, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_into_a_new_file() {
        let t = FreeTuning {
            speed: 1500.0,
            ..FreeTuning::default()
        };
        let text = t.apply_to("");
        assert_eq!(text, "[hints.free]\nspeed = 1500\nslow = 0.15\nmultiplier = 2.0\nramp_ms = 300\n");
        assert_eq!(FreeTuning::parse(&text), t);
    }

    #[test]
    fn keeps_other_sections_comments_and_unknown_keys() {
        let raw = "# mine\n[motion]\nspeed = 3\n\n[hints.free]\nspeed = 900 # fast enough\nstop_ms = 20\n\n[other]\nx = 1\n";
        let t = FreeTuning {
            speed: 1200.0,
            slow: 0.2,
            ..FreeTuning::default()
        };
        let text = t.apply_to(raw);
        assert!(text.starts_with("# mine\n[motion]\nspeed = 3\n"), "{text}");
        assert!(text.contains("speed = 1200  # fast enough\n"), "{text}");
        assert!(text.contains("stop_ms = 20\n"), "{text}");
        assert!(text.contains("slow = 0.20\n"), "{text}");
        assert!(text.ends_with("[other]\nx = 1\n"), "{text}");
        assert_eq!(FreeTuning::parse(&text), t);
        // Saving again changes nothing.
        assert_eq!(t.apply_to(&text), text);
    }

    #[test]
    fn appends_the_section_after_others() {
        let text = FreeTuning::default().apply_to("[motion]\nspeed = 3");
        assert_eq!(
            text,
            "[motion]\nspeed = 3\n\n[hints.free]\nspeed = 1000\nslow = 0.15\nmultiplier = 2.0\nramp_ms = 300\n"
        );
    }
}
