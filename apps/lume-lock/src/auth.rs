// SPDX-License-Identifier: GPL-3.0-only
//! PAM service choice, the PAM worker thread, and the wallpaper path.

use std::path::{Path, PathBuf};
use std::sync::Once;

use zeroize::Zeroizing;

use crate::{pam, wallpaper};

/// PAM services in order. `lume-lock` is installed by the package
/// (`auth` and `account` from login); without it the lock uses `login`
/// itself, so a missing file never leaves the session impossible to unlock.
/// Not swaylock's file: it has no `account` line (swaylock never checks the
/// account), and lume-lock does, so through it the right password would be
/// refused by /etc/pam.d/other.
pub const PAM_SERVICES: &[&str] = &["lume-lock", "login"];

/// The services to try, given what `/etc/pam.d` has.
pub fn services_in(pam_dir: &Path) -> Vec<String> {
    pam::select_pam_services(PAM_SERVICES, pam_dir)
}

/// Checks the password on a blocking worker: PAM's fail delay (2 s and
/// more after a wrong password) never stops the screen from drawing.
/// The password is wiped when the worker is done with it.
pub async fn authenticate(username: String, password: Zeroizing<String>) -> Result<(), String> {
    static WARN: Once = Once::new();
    let services = services_in(Path::new("/etc/pam.d"));
    if services.first().map(String::as_str) != Some("lume-lock") {
        WARN.call_once(|| {
            eprintln!(
                "lume-lock: /etc/pam.d/lume-lock is missing; using PAM service {:?}",
                services.first().map(String::as_str).unwrap_or("login")
            )
        });
    }
    tokio::task::spawn_blocking(move || {
        let refs: Vec<&str> = services.iter().map(String::as_str).collect();
        pam::authenticate_with_services(&username, &password, &refs)
    })
    .await
    .map_err(|e| format!("Authentication worker failed: {e}"))?
    .map_err(|e| friendly(&e))
}

/// PAM's texts for a wrong password vary by module; the lock screen says it
/// one way.
fn friendly(err: &str) -> String {
    let lower = err.to_lowercase();
    if lower.contains("authentication failure") || lower.contains("incorrect") || lower.contains("auth_err") {
        "Incorrect password".to_string()
    } else {
        err.to_string()
    }
}

/// The lock's background: `--wallpaper`, then the desktop's current one
/// (`~/.config/lumeos/wallpaper`, mirrored by Settings), then what the
/// greeter would show.
pub fn resolve_wallpaper(cli: Option<&Path>, home: &Path) -> Option<PathBuf> {
    if let Some(p) = cli
        && p.is_file()
    {
        return Some(p.to_path_buf());
    }
    if let Ok(raw) = std::fs::read_to_string(home.join(".config/lumeos/wallpaper")) {
        let line = raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
        let p = match line.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(line),
        };
        if !line.is_empty() && p.is_file() {
            return Some(p);
        }
    }
    wallpaper::resolve_wallpaper_path(None, Some(home))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-lock-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn prefers_own_pam_service_and_falls_back() {
        let d = tmp("pam");
        std::fs::write(d.join("login"), "auth include system-local-login\n").unwrap();
        assert_eq!(services_in(&d), vec!["login".to_string()]);
        // swaylock's file has no account stack: never used.
        std::fs::write(d.join("swaylock"), "auth include login\n").unwrap();
        assert_eq!(services_in(&d), vec!["login".to_string()]);
        std::fs::write(d.join("lume-lock"), "auth include login\n").unwrap();
        assert_eq!(services_in(&d)[0], "lume-lock");
        let empty = tmp("pam-empty");
        // Nothing at all: still try every name rather than none.
        assert_eq!(services_in(&empty).len(), PAM_SERVICES.len());
    }

    #[test]
    fn packaged_pam_file_matches_the_service_name() {
        let f = include_str!("../../../packaging/pam/lume-lock");
        let rules: Vec<Vec<&str>> =
            f.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| l.split_whitespace().collect()).collect();
        // pam_acct_mgmt runs after the password: without an account rule
        // PAM uses /etc/pam.d/other (pam_deny) and nothing ever unlocks.
        assert!(rules.contains(&vec!["auth", "include", "login"]), "{rules:?}");
        assert!(rules.contains(&vec!["account", "include", "login"]), "{rules:?}");
    }

    #[test]
    fn wallpaper_prefers_cli_then_lumeos_file() {
        let d = tmp("wall");
        let home = d.join("home");
        std::fs::create_dir_all(home.join(".config/lumeos")).unwrap();
        let a = d.join("a.png");
        let b = home.join("b.jpg");
        std::fs::write(&a, b"x").unwrap();
        std::fs::write(&b, b"x").unwrap();
        std::fs::write(home.join(".config/lumeos/wallpaper"), "~/b.jpg\n").unwrap();
        assert_eq!(resolve_wallpaper(Some(&a), &home), Some(a.clone()));
        assert_eq!(resolve_wallpaper(Some(&d.join("missing")), &home), Some(b.clone()));
        assert_eq!(resolve_wallpaper(None, &home), Some(b));
    }

    #[test]
    fn wrong_password_reads_the_same_everywhere() {
        assert_eq!(friendly("Authentication failure"), "Incorrect password");
        assert_eq!(friendly("Account expired"), "Account expired");
    }
}
