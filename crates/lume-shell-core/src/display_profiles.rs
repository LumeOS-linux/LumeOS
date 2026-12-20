// SPDX-License-Identifier: GPL-3.0-or-later
//! EDID-keyed display profile persistence (`~/.config/lumeos/display-profiles.json`).
//!
//! Profiles are keyed by the sorted set of connected display fingerprints plus
//! the laptop lid state (`lid_closed`), so docking at different desks or
//! switching Thunderbolt/USB-C ports restores the exact saved arrangement,
//! scales, resolutions, and primary output automatically.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::edid;
use crate::monitor_heuristics;
use crate::monitor_solver::{self, MonitorBox};
use crate::monitors::{self, Monitor, Spec};

const STORE_VERSION: u32 = 1;

/// Connector name paired with its deterministic hardware fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OutputFingerprint {
    pub connector: String,
    pub fingerprint: String,
}

/// Persisted configuration for one display inside a [`DisplayProfile`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputProfileEntry {
    pub connector: String,
    pub fingerprint: String,
    pub mode: String,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: u8,
    pub disabled: bool,
    pub mirror: Option<String>,
}

/// One saved multi-monitor topology profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayProfile {
    pub id: String,
    pub lid_closed: bool,
    /// Sorted list of display fingerprints forming the hardware topology key.
    pub fingerprints: Vec<String>,
    /// Preferred primary output's fingerprint (or connector name if legacy).
    pub primary: Option<String>,
    pub outputs: Vec<OutputProfileEntry>,
    pub updated_at_secs: u64,
}

/// On-disk store persisted atomically at `~/.config/lumeos/display-profiles.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayProfileStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<DisplayProfile>,
}

fn default_version() -> u32 {
    STORE_VERSION
}

impl Default for DisplayProfileStore {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            profiles: Vec::new(),
        }
    }
}

/// Default profile store path (`~/.config/lumeos/display-profiles.json`).
pub fn default_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".config/lumeos/display-profiles.json")
}

/// Builds sorted fingerprint keys from `fingerprints`, ignoring virtual outputs.
fn sorted_fingerprint_key(fingerprints: &[OutputFingerprint]) -> Vec<String> {
    let mut keys: Vec<String> = fingerprints
        .iter()
        .filter(|fp| !monitor_heuristics::is_virtual_connector(&fp.connector))
        .map(|fp| fp.fingerprint.clone())
        .collect();
    keys.sort();
    keys
}

fn profile_id(sorted_fps: &[String], lid_closed: bool) -> String {
    let mut payload = String::new();
    for fp in sorted_fps {
        payload.push_str(fp);
        payload.push('|');
    }
    payload.push_str(if lid_closed { "lid:closed" } else { "lid:open" });
    let hash = edid::sha256_hex(payload.as_bytes());
    hash[..16].to_string()
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Computes [`OutputFingerprint`] entries for all physical `monitors` by
/// reading `/sys/class/drm/card*-<connector>/edid` directly (zero subprocesses).
pub fn fingerprints_for_monitors(monitors: &[Monitor]) -> Vec<OutputFingerprint> {
    monitors
        .iter()
        .filter(|m| !monitor_heuristics::is_virtual_connector(&m.name))
        .map(|m| {
            let drm = edid::read_drm_output(&m.name);
            let fp = edid::fingerprint(&m.name, drm.edid.as_ref(), &m.make, &m.model, &m.serial);
            OutputFingerprint {
                connector: m.name.clone(),
                fingerprint: fp,
            }
        })
        .collect()
}

impl DisplayProfileStore {
    /// Loads `~/.config/lumeos/display-profiles.json`, returning an empty store
    /// if missing or unreadable.
    pub fn load() -> Self {
        Self::load_from(&default_path())
    }

    /// Loads a profile store from `path`, returning an empty store on missing
    /// file or parse error.
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Saves atomically to `~/.config/lumeos/display-profiles.json`.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&default_path())
    }

    /// Saves atomically to `path` via temp file + rename in the same directory.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize display profiles: {e}"))?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("display-profiles.json");
        let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, body)
            .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to rename {} -> {}: {err}", tmp.display(), path.display()));
        }
        Ok(())
    }

    /// Finds the saved profile matching the connected `fingerprints` set and
    /// `lid_closed` state.
    pub fn find_matching_profile(
        &self,
        fingerprints: &[OutputFingerprint],
        lid_closed: bool,
    ) -> Option<&DisplayProfile> {
        let key = sorted_fingerprint_key(fingerprints);
        if key.is_empty() {
            return None;
        }
        self.profiles
            .iter()
            .find(|p| p.lid_closed == lid_closed && p.fingerprints == key)
    }

    /// Inserts or updates the profile for `(fingerprints, lid_closed)` from the
    /// given `monitors` snapshot.
    pub fn save_profile(
        &mut self,
        monitors: &[Monitor],
        fingerprints: &[OutputFingerprint],
        lid_closed: bool,
        primary: Option<String>,
    ) {
        let key = sorted_fingerprint_key(fingerprints);
        if key.is_empty() {
            return;
        }
        let id = profile_id(&key, lid_closed);
        let fp_of = |connector: &str| -> String {
            fingerprints
                .iter()
                .find(|fp| fp.connector == connector)
                .map(|fp| fp.fingerprint.clone())
                .unwrap_or_else(|| format!("conn:{connector}"))
        };

        let outputs: Vec<OutputProfileEntry> = monitors
            .iter()
            .filter(|m| !monitor_heuristics::is_virtual_connector(&m.name))
            .map(|m| OutputProfileEntry {
                connector: m.name.clone(),
                fingerprint: fp_of(&m.name),
                mode: m.mode.clone(),
                x: m.x,
                y: m.y,
                scale: monitor_solver::snap_scale_exact(m.scale),
                transform: m.transform,
                disabled: m.disabled,
                mirror: m.mirror.clone(),
            })
            .collect();

        let profile = DisplayProfile {
            id: id.clone(),
            lid_closed,
            fingerprints: key.clone(),
            primary,
            outputs,
            updated_at_secs: now_epoch_secs(),
        };

        if let Some(existing) = self
            .profiles
            .iter_mut()
            .find(|p| p.lid_closed == lid_closed && p.fingerprints == key)
        {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }
}

/// Convenience wrapper for [`DisplayProfileStore::find_matching_profile`].
pub fn find_matching_profile<'a>(
    store: &'a DisplayProfileStore,
    fingerprints: &[OutputFingerprint],
    lid_closed: bool,
) -> Option<&'a DisplayProfile> {
    store.find_matching_profile(fingerprints, lid_closed)
}

/// Convenience wrapper for [`DisplayProfileStore::save_profile`].
pub fn save_profile(
    store: &mut DisplayProfileStore,
    monitors: &[Monitor],
    fingerprints: &[OutputFingerprint],
    lid_closed: bool,
    primary: Option<String>,
) {
    store.save_profile(monitors, fingerprints, lid_closed, primary);
}

/// Projects a saved [`DisplayProfile`] onto the currently connected `current`
/// monitors, matching outputs by EDID fingerprint first (handling dock port
/// renumbering) and falling back to connector name.
///
/// The resulting active standalone outputs are verified and packed through
/// [`monitor_solver::solve_layout`] whenever necessary so gaps or overlaps can
/// never be applied.
pub fn apply_profile_to_monitors(
    profile: &DisplayProfile,
    current: &[Monitor],
    fingerprints: &[OutputFingerprint],
) -> Vec<Spec> {
    let fp_of = |connector: &str| -> String {
        fingerprints
            .iter()
            .find(|fp| fp.connector == connector)
            .map(|fp| fp.fingerprint.clone())
            .unwrap_or_else(|| format!("conn:{connector}"))
    };

    // Match each current monitor to an entry in `profile.outputs`.
    let mut used_entries = HashSet::new();
    let mut matched_old_to_new_conn: Vec<(String, String)> = Vec::new();
    let mut matched: Vec<Option<usize>> = vec![None; current.len()];

    // Pass 1: exact (fingerprint, connector) match.
    for (ci, m) in current.iter().enumerate() {
        let fp = fp_of(&m.name);
        if let Some(ei) = profile
            .outputs
            .iter()
            .enumerate()
            .position(|(ei, e)| !used_entries.contains(&ei) && e.fingerprint == fp && e.connector == m.name)
        {
            used_entries.insert(ei);
            matched[ci] = Some(ei);
            matched_old_to_new_conn.push((profile.outputs[ei].connector.clone(), m.name.clone()));
        }
    }

    // Pass 2: fingerprint match even when connector changed (e.g. DP-3 -> DP-5 on a dock).
    for (ci, m) in current.iter().enumerate() {
        if matched[ci].is_some() {
            continue;
        }
        let fp = fp_of(&m.name);
        if let Some(ei) = profile
            .outputs
            .iter()
            .enumerate()
            .position(|(ei, e)| !used_entries.contains(&ei) && e.fingerprint == fp)
        {
            used_entries.insert(ei);
            matched[ci] = Some(ei);
            matched_old_to_new_conn.push((profile.outputs[ei].connector.clone(), m.name.clone()));
        }
    }

    // Pass 3: connector name fallback.
    for (ci, m) in current.iter().enumerate() {
        if matched[ci].is_some() {
            continue;
        }
        if let Some(ei) = profile
            .outputs
            .iter()
            .enumerate()
            .position(|(ei, e)| !used_entries.contains(&ei) && e.connector == m.name)
        {
            used_entries.insert(ei);
            matched[ci] = Some(ei);
            matched_old_to_new_conn.push((profile.outputs[ei].connector.clone(), m.name.clone()));
        }
    }

    let remap_mirror = |old_target: &str| -> Option<String> {
        matched_old_to_new_conn
            .iter()
            .find(|(old, _)| old == old_target)
            .map(|(_, new)| new.clone())
            .filter(|new| current.iter().any(|m| m.name == *new))
    };

    let mut specs: Vec<Spec> = Vec::with_capacity(current.len());
    for (ci, m) in current.iter().enumerate() {
        if let Some(ei) = matched[ci] {
            let e = &profile.outputs[ei];
            let mode = if m.modes.is_empty() || m.modes.contains(&e.mode) {
                e.mode.clone()
            } else if let Some(pm) = monitors::parse_mode(&e.mode) {
                monitors::match_mode(&m.modes, pm.width, pm.height, pm.refresh)
            } else {
                m.mode.clone()
            };
            let mirror = e
                .mirror
                .as_deref()
                .filter(|s| !s.is_empty())
                .and_then(&remap_mirror);
            specs.push(Spec {
                name: m.name.clone(),
                mode,
                x: e.x,
                y: e.y,
                scale: monitor_solver::snap_scale_exact(e.scale),
                transform: e.transform,
                disabled: e.disabled,
                mirror,
            });
        } else {
            specs.push(m.to_spec());
        }
    }

    // Guarantee zero gaps / zero overlaps across active standalone specs.
    let active_idx: Vec<usize> = specs
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.disabled && s.mirror.is_none() && !monitor_heuristics::is_virtual_connector(&s.name))
        .map(|(i, _)| i)
        .collect();

    if !active_idx.is_empty() {
        let boxes: Vec<MonitorBox> = active_idx
            .iter()
            .map(|&si| {
                let s = &specs[si];
                let (w, h) = monitors::parse_mode(&s.mode)
                    .map(|p| (p.width, p.height))
                    .or_else(|| {
                        current
                            .iter()
                            .find(|m| m.name == s.name && m.width > 0 && m.height > 0)
                            .map(|m| (m.width, m.height))
                    })
                    .unwrap_or((1920, 1080));
                let (lw, lh) = monitor_solver::logical_size(w, h, s.scale, s.transform);
                MonitorBox::new(s.x, s.y, lw.max(1), lh.max(1))
            })
            .collect();

        if monitor_solver::verify_invariants(&boxes).is_err() {
            let solved = monitor_solver::solve_layout(&boxes, 0);
            for (&si, (x, y)) in active_idx.iter().zip(solved) {
                specs[si].x = x;
                specs[si].y = y;
            }
        }
    }

    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_mon(name: &str, x: i32, y: i32, w: u32, h: u32, scale: f64) -> Monitor {
        Monitor {
            name: name.into(),
            description: name.into(),
            label: name.into(),
            make: String::new(),
            model: String::new(),
            serial: String::new(),
            physical_width: 0,
            physical_height: 0,
            x,
            y,
            scale,
            transform: 0,
            width: w,
            height: h,
            refresh: 60.0,
            mode: format!("{w}x{h}@60.00Hz"),
            modes: vec![format!("{w}x{h}@60.00Hz")],
            disabled: false,
            mirror: None,
        }
    }

    #[test]
    fn store_roundtrip_lid_state_and_port_renumbering() {
        let dir = std::env::temp_dir().join(format!("lume-profiles-test-{}", std::process::id()));
        let path = dir.join("display-profiles.json");
        let _ = std::fs::remove_dir_all(&dir);

        let mons = vec![
            mk_mon("eDP-1", 432, 1350, 1920, 1200, 1.25),
            mk_mon("DP-3", 0, 0, 3840, 2160, 1.6),
        ];
        let fps = vec![
            OutputFingerprint { connector: "eDP-1".into(), fingerprint: "edid:LEN:403d:aaaa1111bbbb2222".into() },
            OutputFingerprint { connector: "DP-3".into(), fingerprint: "edid:SAM:0d1a:cccc3333dddd4444".into() },
        ];

        let mut store = DisplayProfileStore::default();
        save_profile(&mut store, &mons, &fps, false, Some("edid:SAM:0d1a:cccc3333dddd4444".into()));
        store.save_to(&path).unwrap();

        let reloaded = DisplayProfileStore::load_from(&path);
        assert_eq!(reloaded.profiles.len(), 1);
        // Lid closed must NOT match the lid-open profile.
        assert!(find_matching_profile(&reloaded, &fps, true).is_none());

        // Same external display plugged into DP-5 instead of DP-3 must still match!
        let dock_swapped_mons = vec![
            mk_mon("eDP-1", 0, 0, 1920, 1200, 1.0),
            mk_mon("DP-5", 1920, 0, 3840, 2160, 1.0),
        ];
        let dock_swapped_fps = vec![
            OutputFingerprint { connector: "eDP-1".into(), fingerprint: "edid:LEN:403d:aaaa1111bbbb2222".into() },
            OutputFingerprint { connector: "DP-5".into(), fingerprint: "edid:SAM:0d1a:cccc3333dddd4444".into() },
        ];

        let prof = find_matching_profile(&reloaded, &dock_swapped_fps, false)
            .expect("matched by EDID fingerprint across connector change");
        let specs = apply_profile_to_monitors(prof, &dock_swapped_mons, &dock_swapped_fps);
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].name, "eDP-1");
        assert_eq!((specs[0].x, specs[0].y, specs[0].scale), (432, 1350, 1.25));
        assert_eq!(specs[1].name, "DP-5");
        assert_eq!((specs[1].x, specs[1].y, specs[1].scale), (0, 0, 1.6));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
