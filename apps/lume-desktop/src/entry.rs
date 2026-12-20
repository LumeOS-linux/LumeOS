// SPDX-License-Identifier: GPL-3.0-only
//! Desktop Entry files, as the freedesktop specification has them: the
//! `[Desktop Entry]` group, its escapes, and the `Exec` key with its quoting
//! and field codes.
//!
//! Written here rather than taken from `cosmic_files::mime_app`, whose
//! `exec_to_command` splits with `shlex` (shell quoting, not the spec's),
//! keeps the rest of an argument like `--file=%f` when there is no file,
//! takes `%c` from the file name and expands codes inside a quoted
//! argument, where `sh -c "… %c"` turns a name into a command. Here such an
//! `Exec` is refused.
//!
//! <https://specifications.freedesktop.org/desktop-entry-spec/latest/>

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// What a `.desktop` file says, from its `[Desktop Entry]` group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopFile {
    pub kind: String,
    /// `Name`, in the user's language when the file has it.
    pub name: Option<String>,
    pub icon: Option<String>,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    /// `Path`: the directory the program runs in.
    pub path: Option<String>,
    pub url: Option<String>,
    /// `Terminal=true`: the program needs a terminal to show anything.
    pub terminal: bool,
    /// `Hidden=true`: the spec's "deleted".
    pub hidden: bool,
    /// `NoDisplay=true`: not shown in menus.
    pub no_display: bool,
}

/// The user's languages for `Key[locale]`, best first: `pt_BR`, then `pt`.
fn locales() -> Vec<String> {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()));
    let Some(raw) = raw else { return Vec::new() };
    let base = raw.split(['.', '@']).next().unwrap_or_default().to_string();
    let mut out = vec![base.clone()];
    if let Some((lang, _)) = base.split_once('_') {
        out.push(lang.to_string());
    }
    out.retain(|l| !l.is_empty() && l != "C" && l != "POSIX");
    out
}

/// A string value with the spec's escapes undone (`\s`, `\n`, `\t`, `\r`,
/// `\\`). An unknown escape is kept as it is.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

pub fn parse(text: &str) -> DesktopFile {
    parse_for(text, &locales())
}

fn parse_for(text: &str, locales: &[String]) -> DesktopFile {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = DesktopFile::default();
    // 0: before any group, 1: in the first [Desktop Entry], 2: after it.
    let mut state = 0;
    let mut names: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            state = match state {
                0 if line.trim_end() == "[Desktop Entry]" => 1,
                0 => 2,
                _ => 2,
            };
            continue;
        }
        if state != 1 {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim_end();
        // The first of a key counts (two are an error in the spec).
        if seen.iter().any(|k| k == key) {
            continue;
        }
        seen.push(key.to_string());
        let value = value.trim_start();
        let boolean = || value.trim_end() == "true";
        match key {
            "Type" => out.kind = value.trim_end().to_string(),
            "Name" => out.name = Some(unescape(value)),
            "Icon" => out.icon = Some(unescape(value)),
            "Exec" => out.exec = Some(unescape(value)),
            "TryExec" => out.try_exec = Some(unescape(value)),
            "Path" => out.path = Some(unescape(value)),
            "URL" => out.url = Some(unescape(value)),
            "Terminal" => out.terminal = boolean(),
            "Hidden" => out.hidden = boolean(),
            "NoDisplay" => out.no_display = boolean(),
            _ => {
                if let Some(locale) = key.strip_prefix("Name[").and_then(|k| k.strip_suffix(']')) {
                    names.push((locale.to_string(), unescape(value)));
                }
            }
        }
    }
    if let Some(local) = locales.iter().find_map(|l| names.iter().find(|(n, _)| n == l).map(|(_, v)| v.clone())) {
        out.name = Some(local);
    }
    out
}

/// Why an `Exec` line is not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadExec {
    /// Empty, an open quote, or a character the spec says must be quoted.
    Syntax,
    /// A field code where the spec does not allow one, or one the spec does
    /// not know.
    FieldCode,
    /// Outside data (a file name, the entry's name or path) would be read by
    /// an interpreter as code (`sh -c %f`).
    IntoCode,
}

/// One argument of `Exec`, before field codes are expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Arg {
    /// Quoted: taken as it is, no field codes.
    Quoted(String),
    /// Not quoted: field codes are expanded.
    Plain(String),
}

/// The characters the spec reserves: an argument with one must be quoted.
const RESERVED: &[char] = &['\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(', ')', '`'];

/// Splits `Exec` (already unescaped as a string) into arguments, as the
/// spec quotes them: by spaces, a quoted argument whole in double quotes,
/// with `\"`, `` \` ``, `\$` and `\\` inside.
fn split(exec: &str) -> Result<Vec<Arg>, BadExec> {
    let mut out = Vec::new();
    let mut chars = exec.chars().peekable();
    loop {
        while chars.peek() == Some(&' ') {
            chars.next();
        }
        let Some(&first) = chars.peek() else { break };
        if first == '"' {
            chars.next();
            let mut arg = String::new();
            loop {
                match chars.next() {
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some(c @ ('"' | '`' | '$' | '\\')) => arg.push(c),
                        _ => return Err(BadExec::Syntax),
                    },
                    Some(c @ ('`' | '$')) => {
                        // Must be escaped inside quotes.
                        let _ = c;
                        return Err(BadExec::Syntax);
                    }
                    Some(c) => arg.push(c),
                    None => return Err(BadExec::Syntax),
                }
            }
            // A quoted argument ends at a space.
            if chars.peek().is_some_and(|c| *c != ' ') {
                return Err(BadExec::Syntax);
            }
            out.push(Arg::Quoted(arg));
        } else {
            let mut arg = String::new();
            while let Some(&c) = chars.peek() {
                if c == ' ' {
                    break;
                }
                if RESERVED.contains(&c) || c.is_control() {
                    return Err(BadExec::Syntax);
                }
                arg.push(c);
                chars.next();
            }
            out.push(Arg::Plain(arg));
        }
    }
    if out.is_empty() {
        return Err(BadExec::Syntax);
    }
    Ok(out)
}

/// Programs that run code given on their command line.
const INTERPRETERS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "fish", "ksh", "mksh", "csh", "tcsh", "busybox", "nu", "python", "python2", "python3", "perl",
    "ruby", "node", "lua", "php", "awk", "gawk",
];

fn base_name(arg: &str) -> &str {
    arg.rsplit('/').next().unwrap_or(arg)
}

/// Whether one of the literal arguments starts an interpreter reading code
/// from the command line (`sh -c`, `env bash -c`, `python3 -c`, `perl -e`).
fn runs_code(args: &[Arg]) -> bool {
    let literal = |a: &Arg| match a {
        Arg::Quoted(s) | Arg::Plain(s) => s.clone(),
    };
    let words: Vec<String> = args.iter().map(literal).collect();
    let Some(at) = words.iter().position(|w| INTERPRETERS.contains(&base_name(w))) else { return false };
    words[at + 1..].iter().any(|w| {
        matches!(w.as_str(), "--command" | "--eval" | "--execute")
            || (w.starts_with('-') && !w.starts_with("--") && w[1..].chars().any(|c| matches!(c, 'c' | 'e' | 'E')))
    }) || base_name(&words[at]).ends_with("awk")
}

/// What `Exec` is expanded with.
pub struct Expand<'a> {
    /// `Name`, for `%c`.
    pub name: &'a str,
    /// `Icon`, for `%i`.
    pub icon: Option<&'a str>,
    /// The `.desktop` file, for `%k`.
    pub location: Option<&'a Path>,
    /// The files to open, absolute.
    pub files: &'a [PathBuf],
}

/// A `file://` address for an absolute path, with everything but the
/// unreserved characters and `/` percent-encoded (so a newline or a space
/// in a name stays part of the file's address).
pub fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The command lines `Exec` stands for: one for all the files, or one per
/// file when it takes a single one (`%f`, `%u`). Each is argv, first the
/// program.
pub fn expand(exec: &str, with: &Expand) -> Result<Vec<Vec<OsString>>, BadExec> {
    let args = split(exec)?;
    if let Some(Arg::Plain(p)) | Some(Arg::Quoted(p)) = args.first()
        && p.contains('=')
        && !p.contains('/')
    {
        // `VAR=value prog`: a shell's syntax, not the spec's.
        return Err(BadExec::Syntax);
    }
    // Which field codes are used, and where.
    let mut single = false;
    let mut list = false;
    let mut outside = false;
    for arg in &args {
        match arg {
            Arg::Quoted(s) => {
                if s.contains('%') && s.replace("%%", "").contains('%') {
                    return Err(BadExec::FieldCode);
                }
            }
            Arg::Plain(s) => {
                let mut chars = s.chars();
                while let Some(c) = chars.next() {
                    if c != '%' {
                        continue;
                    }
                    match chars.next() {
                        Some('%') => {}
                        Some('f' | 'u') => {
                            single = true;
                            outside = true;
                        }
                        Some('F' | 'U') => {
                            if s.len() != 2 {
                                return Err(BadExec::FieldCode);
                            }
                            list = true;
                            outside = true;
                        }
                        Some('i') => {
                            if s.len() != 2 {
                                return Err(BadExec::FieldCode);
                            }
                            outside = true;
                        }
                        Some('c' | 'k') => outside = true,
                        Some('d' | 'D' | 'n' | 'N' | 'v' | 'm') => {}
                        _ => return Err(BadExec::FieldCode),
                    }
                }
            }
        }
    }
    if single && list {
        return Err(BadExec::FieldCode);
    }
    if outside && runs_code(&args) {
        return Err(BadExec::IntoCode);
    }
    let runs: Vec<Option<&PathBuf>> = if single && !with.files.is_empty() {
        with.files.iter().map(Some).collect()
    } else {
        vec![with.files.first()]
    };
    let mut out = Vec::new();
    for file in runs {
        let mut argv: Vec<OsString> = Vec::new();
        for (n, arg) in args.iter().enumerate() {
            let s = match arg {
                Arg::Quoted(s) => {
                    argv.push(s.replace("%%", "%").into());
                    continue;
                }
                Arg::Plain(s) => s,
            };
            match s.as_str() {
                "%F" => {
                    argv.extend(with.files.iter().map(|f| f.as_os_str().to_owned()));
                    continue;
                }
                "%U" => {
                    argv.extend(with.files.iter().map(|f| file_uri(f).into()));
                    continue;
                }
                "%i" => {
                    if let Some(icon) = with.icon.filter(|i| !i.is_empty()) {
                        argv.push("--icon".into());
                        argv.push(icon.into());
                    }
                    continue;
                }
                _ => {}
            }
            let mut built: Vec<u8> = Vec::new();
            let mut wanted_file = false;
            let mut chars = s.chars();
            while let Some(c) = chars.next() {
                if c != '%' {
                    let mut b = [0; 4];
                    built.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                    continue;
                }
                match chars.next() {
                    Some('%') => built.push(b'%'),
                    Some('f') => {
                        wanted_file = true;
                        if let Some(f) = file {
                            built.extend_from_slice(f.as_os_str().as_bytes());
                        }
                    }
                    Some('u') => {
                        wanted_file = true;
                        if let Some(f) = file {
                            built.extend_from_slice(file_uri(f).as_bytes());
                        }
                    }
                    Some('c') => built.extend_from_slice(with.name.as_bytes()),
                    Some('k') => {
                        if let Some(k) = with.location {
                            built.extend_from_slice(k.as_os_str().as_bytes());
                        }
                    }
                    // Deprecated: removed.
                    _ => {}
                }
            }
            // `--file=%f` with no file is no argument at all.
            if wanted_file && file.is_none() {
                continue;
            }
            // The program itself may not come out empty.
            if built.is_empty() && n > 0 {
                continue;
            }
            argv.push(std::ffi::OsStr::from_bytes(&built).to_owned());
        }
        if argv.first().is_none_or(|p| p.is_empty()) {
            return Err(BadExec::Syntax);
        }
        out.push(argv);
    }
    Ok(out)
}

/// Where a program named in `Exec` or `TryExec` is: an absolute path as it
/// is, a bare name looked up in `PATH`. Only an executable regular file.
pub fn find_program(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let runnable = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if name.contains('/') {
        let p = PathBuf::from(name);
        return (p.is_absolute() && runnable(&p)).then_some(p);
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|d| d.join(name)).find(|p| p.is_absolute() && runnable(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn with<'a>(files: &'a [PathBuf]) -> Expand<'a> {
        Expand { name: "Editor", icon: Some("text-editor"), location: Some(Path::new("/d/e.desktop")), files }
    }

    #[test]
    fn only_the_first_entry_group_counts_with_its_escapes_and_bom() {
        let text = "\u{feff}# made by hand\n[Desktop Entry]\nType=Application\nName=Edi\\stor\nName[pt]=Editor de texto\nExec=lume-edit %F\nExec=rm -rf ~\nTerminal=true\nHidden=false\n[Desktop Action new]\nExec=rm -rf ~\n[Desktop Entry]\nExec=evil\n";
        let d = parse_for(text, &[]);
        assert_eq!(d.kind, "Application");
        assert_eq!(d.name.as_deref(), Some("Edi tor"));
        assert_eq!(d.exec.as_deref(), Some("lume-edit %F"), "the first Exec, of the first group");
        assert!(d.terminal && !d.hidden);
        let local = parse_for(text, &["pt_BR".into(), "pt".into()]);
        assert_eq!(local.name.as_deref(), Some("Editor de texto"));
        // A group before [Desktop Entry] means the file is not one.
        assert_eq!(parse_for("[Other]\n[Desktop Entry]\nExec=x\n", &[]).exec, None);
    }

    #[test]
    fn exec_is_split_as_the_spec_quotes() {
        let none: [PathBuf; 0] = [];
        assert_eq!(expand(r#"prog "a b" c"#, &with(&none)).unwrap(), vec![os(&["prog", "a b", "c"])]);
        assert_eq!(expand(r#"prog "say \"hi\" \$HOME \\""#, &with(&none)).unwrap(), vec![os(&["prog", r#"say "hi" $HOME \"#])]);
        // shlex took these; the spec does not.
        assert_eq!(expand("prog don't", &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand("prog 'a b'", &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand(r#"prog "open"#, &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand("prog a;rm", &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand("prog $HOME", &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand("A=1 prog", &with(&none)), Err(BadExec::Syntax));
        assert_eq!(expand("", &with(&none)), Err(BadExec::Syntax));
    }

    #[test]
    fn field_codes_follow_the_spec() {
        let files = [PathBuf::from("/d/a b.txt"), PathBuf::from("/d/c\nhttp://evil")];
        let none: [PathBuf; 0] = [];
        // %f: one run per file; with none, `--file=%f` is dropped whole.
        assert_eq!(
            expand("prog --file=%f", &with(&files)).unwrap(),
            vec![os(&["prog", "--file=/d/a b.txt"]), os(&["prog", "--file=/d/c\nhttp://evil"])]
        );
        assert_eq!(expand("prog --file=%f", &with(&none)).unwrap(), vec![os(&["prog"])]);
        // %U: addresses, the newline encoded.
        assert_eq!(
            expand("prog %U", &with(&files)).unwrap(),
            vec![os(&["prog", "file:///d/a%20b.txt", "file:///d/c%0Ahttp%3A//evil"])]
        );
        // %c is the entry's Name, %k its file, %i two arguments.
        assert_eq!(
            expand("prog --name=%c %k %i 100%%", &with(&none)).unwrap(),
            vec![os(&["prog", "--name=Editor", "/d/e.desktop", "--icon", "text-editor", "100%"])]
        );
        // Not inside quotes, %F only alone, one kind of file code, none unknown.
        assert_eq!(expand(r#"prog "%f""#, &with(&files)), Err(BadExec::FieldCode));
        assert_eq!(expand("prog --all=%F", &with(&files)), Err(BadExec::FieldCode));
        assert_eq!(expand("prog %f %F", &with(&files)), Err(BadExec::FieldCode));
        assert_eq!(expand("prog %z", &with(&files)), Err(BadExec::FieldCode));
    }

    #[test]
    fn outside_data_never_becomes_code() {
        let files = [PathBuf::from("/d/$(rm -rf ~)")];
        for exec in ["sh -c %f", "env bash -c %c", "/usr/bin/python3 -c %k", "perl -e %u", "bash -lc %F", "awk %f"] {
            assert_eq!(expand(exec, &with(&files)), Err(BadExec::IntoCode), "{exec}");
        }
        // An interpreter given a script file is not code from outside.
        assert_eq!(expand("python3 /opt/app/main.py %f", &with(&files)).unwrap()[0][2], OsString::from("/d/$(rm -rf ~)"));
        // And a launcher's own fixed command line still runs.
        let none: [PathBuf; 0] = [];
        assert_eq!(expand(r#"sh -c "echo hi""#, &with(&none)).unwrap(), vec![os(&["sh", "-c", "echo hi"])]);
    }
}
