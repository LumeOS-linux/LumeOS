//! The page language, by the rule the rest of LumeOS already follows
//! (`power.rs`, lume-desktop): the first of LC_ALL, LC_MESSAGES and LANG
//! that is set decides, and Portuguese is any `pt*` locale. English
//! otherwise (the gr08 runs en_GB: the Settings are English there).

use std::sync::LazyLock;

static PT: LazyLock<bool> = LazyLock::new(|| {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
});

/// The harness's pictures pick a language whatever the build machine runs
/// (0: by the rule, 1: Portuguese, 2: English).
#[cfg(test)]
pub static FORCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn pt() -> bool {
    #[cfg(test)]
    match FORCE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    *PT
}

pub fn tr(pt: &'static str, en: &'static str) -> &'static str {
    if self::pt() { pt } else { en }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Words that only Portuguese writes, for the texts with no accent.
    const WORDS: [&str; 14] = [
        "senha", "rede", "cancelar", "fechar", "conectar", "copiar", "copiado", "salvar", "apagar", "tela", "janela", "barra", "ligar",
        "desligar",
    ];

    fn portuguese(text: &str) -> bool {
        text.split(|c: char| !c.is_alphabetic()).any(|w| {
            let w = w.to_lowercase();
            w != "bézier" && (w.contains(|c| "ãõçáéíóúâêôà".contains(c)) || WORDS.contains(&w.as_str()))
        })
    }

    /// The Portuguese literals of a source that a system in English would
    /// show: those outside `tr(…)`, a block under `pt()` or `pt`, the search's
    /// keywords and the tests. By line.
    fn loose(source: &str) -> Vec<(usize, String)> {
        let c: Vec<char> = source.chars().collect();
        let (mut found, mut line, mut i) = (Vec::new(), 1, 0);
        // Whether each open bracket excuses what it holds, and the code since the last statement.
        let (mut open, mut code) = (Vec::<bool>::new(), String::new());
        while i < c.len() {
            match c[i] {
                '\n' => line += 1,
                '/' if c.get(i + 1) == Some(&'/') => {
                    while i < c.len() && c[i] != '\n' {
                        i += 1;
                    }
                    continue;
                }
                // A character, not a lifetime.
                '\'' if c.get(i + 1) == Some(&'\\') => {
                    i += 3;
                    while c[i] != '\'' {
                        i += 1;
                    }
                }
                '\'' if c.get(i + 2) == Some(&'\'') => i += 2,
                '"' => {
                    let hashes = code.chars().rev().take_while(|h| *h == '#').count();
                    let raw = code.trim_end_matches('#').ends_with('r');
                    let (mut text, at) = (String::new(), line);
                    i += 1;
                    while c[i] != '"' || (raw && c[i + 1..].iter().take_while(|h| **h == '#').count() < hashes) {
                        if c[i] == '\\' && !raw {
                            // A letter that names the escape is not the word's.
                            text.push(' ');
                            i += 1;
                        } else {
                            text.push(c[i]);
                        }
                        line += usize::from(c[i] == '\n');
                        i += 1;
                    }
                    if portuguese(&text) && !open.contains(&true) {
                        found.push((at, text));
                    }
                    code.push('"');
                }
                b @ ('(' | '[' | '{') => {
                    let excused = match b {
                        '(' => code.strip_suffix("tr").is_some_and(|before| !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')),
                        '[' => code.ends_with("keywords: &"),
                        _ => code.contains("pt()") || code.trim_end().ends_with("if pt") || code.contains("*PT") || code.contains("#[cfg(test)]"),
                    };
                    open.push(excused);
                    code.push(b);
                    if b == '{' {
                        code.clear();
                    }
                }
                b @ (')' | ']' | '}') => {
                    open.pop();
                    code.push(b);
                    if b == '}' {
                        code.clear();
                    }
                }
                ';' => code.clear(),
                other => code.push(other),
            }
            i += 1;
        }
        found
    }

    fn sources(dir: &Path, into: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, into);
            // The harness is the tests' own.
            } else if path.extension().is_some_and(|e| e == "rs") && path.file_name().is_some_and(|n| n != "harness.rs") {
                into.push(path);
            }
        }
    }

    #[test]
    fn the_scan_tells_a_loose_text_from_a_translated_one() {
        let seen = |s: &str| loose(s).into_iter().map(|(at, _)| at).collect::<Vec<_>>();
        assert_eq!(seen("fn a<'a>() {\n b(\"Digite a senha\");\n}"), [2]);
        assert_eq!(seen("x(r#\"é \"sim\"\"#); y('\"', \"não\")"), [1, 1]);
        assert_eq!(seen("tr(\"não\", \"no\"); // não \"é\"\nif pt() { \"área\" } else { \"area\" }"), [] as [usize; 0]);
        assert_eq!(seen("if pt() { \"área\" } else { \"também\" }"), [1]);
        assert_eq!(seen("s.push_str(\"não\"); lang::tr(\"não\", \"no\")"), [1]);
        assert_eq!(seen("return if pt { \"área\" } else { \"área\" }"), [1]);
        assert_eq!(seen("Info { keywords: &[\"área\"], label: \"Bézier\" }\n#[cfg(test)]\nmod t { \"é\" }"), [] as [usize; 0]);
    }

    /// The Settings are in English where the system is.
    #[test]
    fn no_text_is_portuguese_outside_a_translation() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        for dir in ["src", "../../crates/lume-settings-core/src"] {
            sources(&here.join(dir), &mut files);
        }
        assert!(files.len() > 30, "{} sources read", files.len());
        let mut bad = Vec::new();
        for f in files {
            for (at, text) in loose(&std::fs::read_to_string(&f).unwrap()) {
                bad.push(format!("{}:{at}: {text}", f.strip_prefix(here).unwrap_or(&f).display()));
            }
        }
        assert!(bad.is_empty(), "Portuguese outside `tr`:\n{}", bad.join("\n"));
    }
}
