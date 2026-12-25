//! What the picture spends of the relay each month. Both its uses pass through this computer (the
//! Sidecar and the phone's screen), so it is counted here, for all of them in one file, and the
//! relay has nothing to keep.
//!
//! `$XDG_STATE_HOME/lume-connect/relay-use.json` has the month and its bytes;
//! `~/.config/lume-connect/relay.json`, `{"gb_per_month": 300}`, the allowance.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const GB_PER_MONTH: u64 = 300;
const GB: u64 = 1_000_000_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    month: String,
    #[serde(default)]
    bytes: u64,
    /// What was said of this month already: 70, 100.
    #[serde(default)]
    told: u8,
}

/// The month of `now`, as `2026-12`: UTC, the same for every program that counts.
pub fn month(now: SystemTime) -> String {
    let days = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400);
    // Years begin in March, so the leap day is the last; eras of 400 of them.
    let z = days + 719_468;
    let (era, of_era) = (z / 146_097, z % 146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let from_march = (5 * of_year + 2) / 153;
    let month = if from_march < 10 { from_march + 3 } else { from_march - 9 };
    format!("{:04}-{month:02}", era * 400 + year + u64::from(month <= 2))
}

/// Where the month stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Month {
    pub bytes: u64,
    pub allowance: u64,
    /// To be said now, and only now: 70 or 100 per cent were reached.
    pub tell: Option<u8>,
}

impl Month {
    pub fn spent(&self) -> bool {
        self.bytes >= self.allowance
    }
}

pub struct RelayUse {
    file: PathBuf,
    settings: PathBuf,
}

impl RelayUse {
    pub fn at(state: &Path, config: &Path) -> Self {
        Self { file: state.join("relay-use.json"), settings: config.join("relay.json") }
    }

    /// The person's own folders.
    pub fn of_the_person() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let base = |var: &str, or: &str| {
            std::env::var_os(var).filter(|v| !v.is_empty()).map_or_else(|| home.join(or), PathBuf::from)
        };
        Some(Self::at(
            &base("XDG_STATE_HOME", ".local/state").join("lume-connect"),
            &base("XDG_CONFIG_HOME", ".config").join("lume-connect"),
        ))
    }

    /// The allowance, in bytes; [`GB_PER_MONTH`] where the settings say nothing that reads.
    pub fn allowance(&self) -> u64 {
        #[derive(Deserialize)]
        struct Settings {
            gb_per_month: u64,
        }
        let said = fs::read(&self.settings).ok().and_then(|raw| serde_json::from_slice::<Settings>(&raw).ok());
        said.map_or(GB_PER_MONTH, |s| s.gb_per_month).saturating_mul(GB)
    }

    /// Adds what went through this computer, `carried`, in `month` (`2026-12`). The relay takes it
    /// in and sends it out again: it is counted twice. More than one program may be at it.
    pub fn add(&self, month: &str, carried: u64) -> io::Result<Month> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        // Held by one at a time, and let go when it closes. The count itself is written beside and
        // put in place whole: a power cut leaves the one of before, never half of one.
        let lock = File::create(self.file.with_extension("lock"))?;
        lock.lock()?;
        let mut kept: Kept = match fs::read(&self.file) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Kept::default(),
            // It may say more than what would be written over it.
            Err(e) => return Err(e),
        };
        if kept.month != month {
            kept = Kept { month: month.into(), ..Kept::default() };
        }
        kept.bytes = kept.bytes.saturating_add(carried.saturating_mul(2));
        let allowance = self.allowance();
        let part = if kept.bytes >= allowance {
            100
        } else if kept.bytes >= allowance / 10 * 7 {
            70
        } else {
            0
        };
        let tell = (part > kept.told).then_some(part);
        kept.told = kept.told.max(part);
        let raw = serde_json::to_vec(&kept).map_err(io::Error::other)?;
        let next = self.file.with_extension("next");
        let mut file = File::create(&next)?;
        file.write_all(&raw)?;
        file.sync_all()?;
        fs::rename(&next, &self.file)?;
        Ok(Month { bytes: kept.bytes, allowance, tell })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here(name: &str) -> (PathBuf, RelayUse) {
        let dir = std::env::temp_dir().join(format!("lume-relay-use-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let relay_use = RelayUse::at(&dir.join("state"), &dir);
        (dir, relay_use)
    }

    #[test]
    fn each_mark_is_said_once_a_month() {
        let (dir, u) = here("marks");
        fs::write(dir.join("relay.json"), r#"{"gb_per_month": 10}"#).unwrap();
        let add = |month: &str, gb: u64| u.add(month, gb * GB).unwrap();
        assert_eq!(add("2026-12", 3), Month { bytes: 6 * GB, allowance: 10 * GB, tell: None });
        assert_eq!(add("2026-12", 1).tell, Some(70));
        let m = add("2026-12", 0);
        assert!(m.tell.is_none() && !m.spent());
        let m = add("2026-12", 1);
        assert!(m.spent() && m.tell == Some(100));
        assert_eq!(add("2026-12", 1).tell, None);
        assert_eq!(add("2027-01", 1), Month { bytes: 2 * GB, allowance: 10 * GB, tell: None });
        // All of it at once: only the last mark.
        assert_eq!(add("2027-02", 9).tell, Some(100));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_month_turns_when_it_does() {
        let at = |secs| month(UNIX_EPOCH + std::time::Duration::from_secs(secs));
        assert_eq!(at(0), "1970-01");
        assert_eq!(at(951_782_400), "2000-02"); // the 29th
        assert_eq!(at(951_868_800), "2000-03");
        assert_eq!(at(1_798_761_599), "2026-12");
        assert_eq!(at(1_798_761_600), "2027-01");
    }

    /// As after the computer starts again: nothing is kept but the file.
    #[test]
    fn the_count_goes_on_from_the_file() {
        let (dir, u) = here("again");
        u.add("2026-12", 150 * GB).unwrap();
        drop(u);
        let again = RelayUse::at(&dir.join("state"), &dir);
        let m = again.add("2026-12", 0).unwrap();
        assert!(m.spent() && m.bytes == 300 * GB && m.tell.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_does_not_read_begins_again() {
        let (dir, u) = here("broken");
        assert_eq!(u.allowance(), 300 * GB);
        fs::write(dir.join("relay.json"), "300").unwrap();
        assert_eq!(u.allowance(), 300 * GB);
        fs::create_dir_all(dir.join("state")).unwrap();
        fs::write(dir.join("state/relay-use.json"), "{ a long line that is no JSON at all, longer than what comes").unwrap();
        assert_eq!(u.add("2026-12", 5).unwrap().bytes, 10);
        assert_eq!(u.add("2026-12", 5).unwrap().bytes, 20);
        fs::remove_dir_all(dir).unwrap();
    }
}
