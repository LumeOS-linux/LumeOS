// SPDX-License-Identifier: GPL-3.0-or-later
//! The sources of Dive, for the tests that look for what no code of it may do.
//!
//! Such a test is only worth what it reads: one that stopped at the first `#[cfg(test)]` missed
//! almost all of `daemon.rs` when an import got that line. Every one of them reads through here.

use std::path::Path;

/// The code of every file under `dir` (from this crate), by its path there. Tests are left out.
pub(crate) fn code_in(dir: &str) -> Vec<(String, String)> {
    // Asked for when it runs, never `env!`: worktrees that share a target directory share this test
    // too, and it would read the one it was compiled in.
    let here = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
    let root = Path::new(&here).join(dir);
    // Straight to the log, past what the test runner keeps to itself.
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| drop(std::io::Write::write_all(&mut std::io::stderr(), format!("sources read in {}\n", root.display()).as_bytes())));
    let mut folders = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|end| end == "rs") {
                let name = path.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
                found.push((name, without_tests(&std::fs::read_to_string(&path).unwrap())));
            }
        }
    }
    assert!(!found.is_empty(), "no sources in {dir}");
    found
}

/// `text` without its test modules, wherever they are; what comes after one is still there. Any
/// other item that only tests have stays in. The lines keep their numbers.
pub(crate) fn without_tests(text: &str) -> String {
    let opens = |line: &&str| {
        let line = line.trim();
        let line = line.strip_prefix("pub(crate) ").or_else(|| line.strip_prefix("pub ")).unwrap_or(line);
        line.starts_with("mod ") && line.ends_with('{')
    };
    let mut code = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() != "#[cfg(test)]" || !lines.peek().is_some_and(opens) {
            code.push_str(line);
            code.push('\n');
            continue;
        }
        let end = line.replace("#[cfg(test)]", "}");
        code.push('\n');
        loop {
            let inside = lines.next().expect("a test module has an end");
            code.push('\n');
            if inside.trim_end() == end {
                break;
            }
        }
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_test_modules_are_left_out() {
        let text = "\
one
#[cfg(test)]
use two;
impl X {
    #[cfg(test)]
    fn three() {}
}
// mod tests {
#[cfg(test)]
mod tests {
    mod inner {
    }
    hidden
}
four
mod inline {
    #[cfg(test)]
    pub(crate) mod tests {
        hidden
    }
    five
}
#[cfg(test)]
mod elsewhere;
six
";
        let code = without_tests(text);
        for seen in ["one", "use two;", "fn three", "// mod tests {", "four", "five", "mod elsewhere;", "six"] {
            assert!(code.contains(seen), "{seen}");
        }
        assert!(!code.contains("hidden"), "{code}");
        assert_eq!(code.lines().count(), text.lines().count());
        assert_eq!(code.lines().position(|l| l == "six"), text.lines().position(|l| l == "six"));
    }

    #[test]
    fn every_file_is_read_to_its_end() {
        let all = code_in("src");
        // one thing near the end of the code of the files that have tests-only items in the middle
        for (file, last) in [("daemon.rs", "fn send_event("), ("voice.rs", "async fn speak_reply_elevenlabs("), ("main.rs", "fn print_scene(")] {
            let (_, code) = all.iter().find(|(name, _)| name == file).unwrap();
            assert!(code.contains(last), "{file} is cut before {last}");
        }
    }
}
