// SPDX-License-Identifier: GPL-3.0-only
//! Human user discovery from `/etc/passwd` and avatar lookup.

use std::fs;
use std::path::{Path, PathBuf};

/// Minimum UID considered a regular interactive human account.
pub const MIN_HUMAN_UID: u32 = 1000;
/// Maximum UID (exclusive) considered a regular interactive human account (`nobody` is 65534).
pub const MAX_HUMAN_UID: u32 = 65534;

/// A discovered login account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEntry {
    pub username: String,
    pub display_name: String,
    pub uid: u32,
    pub home: PathBuf,
    pub avatar: Option<PathBuf>,
    pub initials: String,
}

/// Discovers human users from `/etc/passwd`.
pub fn discover_users() -> Vec<UserEntry> {
    let raw = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let mut users = parse_passwd_str(&raw);
    for user in &mut users {
        user.avatar = resolve_avatar_path(&user.username, &user.home);
    }
    if users.is_empty() {
        users.push(fallback_current_user());
    }
    users
}

/// Resolves the currently running user (for `--lock` mode).
pub fn current_user() -> UserEntry {
    let uid = unsafe { libc::geteuid() };
    let raw = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let all = parse_passwd_all(&raw);

    if let Some(mut user) = all.into_iter().find(|u| u.uid == uid) {
        user.avatar = resolve_avatar_path(&user.username, &user.home);
        return user;
    }

    fallback_current_user()
}

fn fallback_current_user() -> UserEntry {
    let username = std::env::var("USER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "user".to_string());
    let home = std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(format!("/home/{username}")));
    let display_name = title_case_fallback(&username);
    let initials = compute_initials(&display_name, &username);
    let avatar = resolve_avatar_path(&username, &home);
    UserEntry {
        username,
        display_name,
        uid: unsafe { libc::geteuid() },
        home,
        avatar,
        initials,
    }
}

/// Parses `/etc/passwd` content and returns regular interactive human users.
pub fn parse_passwd_str(content: &str) -> Vec<UserEntry> {
    let mut users: Vec<UserEntry> = parse_passwd_all(content)
        .into_iter()
        .filter(|u| u.uid >= MIN_HUMAN_UID && u.uid < MAX_HUMAN_UID)
        .collect();
    users.sort_by(|a, b| a.uid.cmp(&b.uid).then_with(|| a.username.cmp(&b.username)));
    users
}

fn parse_passwd_all(content: &str) -> Vec<UserEntry> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = trimmed.split(':').collect();
        if fields.len() < 7 {
            continue;
        }
        let username = fields[0].trim();
        if username.is_empty() {
            continue;
        }
        let Ok(uid) = fields[2].trim().parse::<u32>() else {
            continue;
        };
        let gecos = fields[4].trim();
        let home = PathBuf::from(fields[5].trim());
        let shell = fields[6].trim();

        if is_non_interactive_shell(shell) {
            continue;
        }

        let display_name = parse_gecos_name(gecos)
            .unwrap_or_else(|| title_case_fallback(username));
        let initials = compute_initials(&display_name, username);

        out.push(UserEntry {
            username: username.to_string(),
            display_name,
            uid,
            home,
            avatar: None,
            initials,
        });
    }
    out
}

/// Returns true if the login shell indicates a non-interactive/service account.
pub fn is_non_interactive_shell(shell: &str) -> bool {
    let s = shell.trim();
    if s.is_empty() {
        return true;
    }
    let basename = Path::new(s)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(s);
    matches!(
        basename,
        "nologin" | "false" | "sync" | "halt" | "shutdown"
    )
}

fn parse_gecos_name(gecos: &str) -> Option<String> {
    let first = gecos.split(',').next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

fn title_case_fallback(username: &str) -> String {
    let mut chars = username.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(username.len());
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => "User".to_string(),
    }
}

/// Computes 1–2 uppercase initials for the fallback circular avatar.
pub fn compute_initials(display_name: &str, username: &str) -> String {
    let words: Vec<&str> = display_name
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 2 {
        let mut s = String::new();
        if let Some(c) = words[0].chars().next() {
            s.extend(c.to_uppercase());
        }
        if let Some(c) = words[words.len() - 1].chars().next() {
            s.extend(c.to_uppercase());
        }
        if !s.is_empty() {
            return s;
        }
    }
    let source = if !display_name.trim().is_empty() {
        display_name.trim()
    } else {
        username.trim()
    };
    let mut s = String::new();
    for ch in source.chars().take(2) {
        s.extend(ch.to_uppercase());
    }
    if s.is_empty() {
        "U".to_string()
    } else {
        s
    }
}

/// Looks up the user's face avatar in standard AccountsService and home locations.
pub fn resolve_avatar_path(username: &str, home: &Path) -> Option<PathBuf> {
    resolve_avatar_path_with_accounts_dir(
        username,
        home,
        Path::new("/var/lib/AccountsService/icons"),
    )
}

pub fn resolve_avatar_path_with_accounts_dir(
    username: &str,
    home: &Path,
    accounts_icons_dir: &Path,
) -> Option<PathBuf> {
    let candidates = [
        accounts_icons_dir.join(username),
        home.join(".face"),
        home.join(".face.icon"),
    ];
    for candidate in candidates {
        if candidate.is_file() && fs::File::open(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_users_and_filters_service_accounts() {
        let passwd = "\
root:x:0:0:root:/root:/bin/bash
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin
greeter:x:970:970:Greeter User:/var/lib/greeter:/usr/bin/nologin
gabriel:x:1000:1000:Gabriel Silva,Room 1,,:/home/gabriel:/bin/zsh
alice:x:1001:1001::/home/alice:/bin/bash
bot:x:1002:1002:Bot Account:/home/bot:/bin/false
nobody:x:65534:65534:Kernel Overflow User:/:/usr/bin/nologin
";
        let users = parse_passwd_str(passwd);
        assert_eq!(users.len(), 2);

        assert_eq!(users[0].username, "gabriel");
        assert_eq!(users[0].display_name, "Gabriel Silva");
        assert_eq!(users[0].initials, "GS");
        assert_eq!(users[0].uid, 1000);

        assert_eq!(users[1].username, "alice");
        assert_eq!(users[1].display_name, "Alice");
        assert_eq!(users[1].initials, "AL");
        assert_eq!(users[1].uid, 1001);
    }

    #[test]
    fn resolves_avatar_precedence() {
        let root = std::env::temp_dir().join(format!("lume-greeter-avatar-{}", std::process::id()));
        let accounts = root.join("accounts");
        let home = root.join("home");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&accounts).unwrap();
        fs::create_dir_all(&home).unwrap();

        fs::write(home.join(".face"), b"face-bytes").unwrap();
        assert_eq!(
            resolve_avatar_path_with_accounts_dir("gabriel", &home, &accounts),
            Some(home.join(".face"))
        );

        fs::write(accounts.join("gabriel"), b"acct-bytes").unwrap();
        assert_eq!(
            resolve_avatar_path_with_accounts_dir("gabriel", &home, &accounts),
            Some(accounts.join("gabriel"))
        );

        let _ = fs::remove_dir_all(&root);
    }
}
