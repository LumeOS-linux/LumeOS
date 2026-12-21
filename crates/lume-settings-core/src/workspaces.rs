//! How the compositor (lume-comp) switches workspaces: which way they slide
//! (`workspace_layout`) and whether the last one leads back to the first
//! (`workspace_wraparound`). Kept by cosmic-config under
//! `com.system76.CosmicComp`, v1, key `workspaces`, which lume-comp re-reads
//! live (no restart).
//!
//! The struct mirrors `cosmic_comp_config::workspace::WorkspaceConfig` field
//! for field, so a write keeps the fields Settings does not show
//! (`workspace_mode`, `action_on_typing`). A key that is there but cannot be
//! read is never written over.

use cosmic_config::{ConfigGet, ConfigSet};
use serde::{Deserialize, Serialize};

pub const COMP_CONFIG: &str = "com.system76.CosmicComp";
pub const COMP_CONFIG_VERSION: u64 = 1;
pub const KEY: &str = "workspaces";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceMode {
    #[default]
    OutputBound,
    Global,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceLayout {
    #[default]
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypingAction {
    #[default]
    None,
    OpenLauncher,
    OpenApplications,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceConfig {
    pub workspace_mode: WorkspaceMode,
    #[serde(default)]
    pub workspace_layout: WorkspaceLayout,
    #[serde(default)]
    pub action_on_typing: TypingAction,
    #[serde(default = "default_wraparound")]
    pub workspace_wraparound: bool,
}

fn default_wraparound() -> bool {
    true
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        WorkspaceConfig {
            workspace_mode: WorkspaceMode::default(),
            workspace_layout: WorkspaceLayout::default(),
            action_on_typing: TypingAction::default(),
            workspace_wraparound: default_wraparound(),
        }
    }
}

fn config() -> Result<cosmic_config::Config, String> {
    cosmic_config::Config::new(COMP_CONFIG, COMP_CONFIG_VERSION).map_err(|e| e.to_string())
}

fn read_from(c: &cosmic_config::Config) -> Result<WorkspaceConfig, String> {
    match c.get::<WorkspaceConfig>(KEY) {
        Ok(w) => Ok(w),
        // Not configured yet, nor by the system (the compositor's defaults).
        Err(cosmic_config::Error::NotFound | cosmic_config::Error::NoConfigDirectory) => Ok(WorkspaceConfig::default()),
        Err(e) => Err(format!("{COMP_CONFIG}/{KEY}: {e}")),
    }
}

/// The compositor's workspace settings (its defaults when none are kept).
pub fn read() -> Result<WorkspaceConfig, String> {
    read_from(&config()?)
}

/// Re-reads the key, changes it and writes it back whole; nothing is
/// written when it cannot be read or when nothing changed.
pub fn write_with(change: impl FnOnce(&mut WorkspaceConfig)) -> Result<WorkspaceConfig, String> {
    write_in(&config()?, change)
}

fn write_in(c: &cosmic_config::Config, change: impl FnOnce(&mut WorkspaceConfig)) -> Result<WorkspaceConfig, String> {
    let before = read_from(c)?;
    let mut after = before;
    change(&mut after);
    if after != before {
        c.set(KEY, after).map_err(|e| format!("{COMP_CONFIG}/{KEY}: {e}"))?;
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_compositor_writes() {
        // cosmic-config's form of lume-comp's own struct.
        let raw = "(workspace_mode: Global, workspace_layout: Horizontal, action_on_typing: OpenLauncher, workspace_wraparound: false)";
        let w: WorkspaceConfig = ron::from_str(raw).unwrap();
        assert_eq!(
            w,
            WorkspaceConfig {
                workspace_mode: WorkspaceMode::Global,
                workspace_layout: WorkspaceLayout::Horizontal,
                action_on_typing: TypingAction::OpenLauncher,
                workspace_wraparound: false,
            }
        );
        // An older file, with only the mode.
        let old: WorkspaceConfig = ron::from_str("(workspace_mode: Global)").unwrap();
        assert_eq!(old, WorkspaceConfig { workspace_mode: WorkspaceMode::Global, ..WorkspaceConfig::default() });
        // What is written reads back the same.
        assert_eq!(ron::from_str::<WorkspaceConfig>(&ron::to_string(&w).unwrap()).unwrap(), w);
    }

    #[test]
    fn writes_keep_the_fields_not_shown() {
        let d = std::env::temp_dir().join(format!("lume-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let c = cosmic_config::Config::with_custom_path(COMP_CONFIG, COMP_CONFIG_VERSION, d.clone()).unwrap();
        assert_eq!(read_from(&c).unwrap(), WorkspaceConfig::default());
        let file = d.join("cosmic").join(COMP_CONFIG).join("v1").join(KEY);
        std::fs::write(&file, "(workspace_mode: Global, action_on_typing: OpenApplications)").unwrap();
        let w = write_in(&c, |w| w.workspace_layout = WorkspaceLayout::Horizontal).unwrap();
        assert_eq!(w.workspace_mode, WorkspaceMode::Global);
        assert_eq!(w.action_on_typing, TypingAction::OpenApplications);
        let back = read_from(&c).unwrap();
        assert_eq!(back, WorkspaceConfig { workspace_layout: WorkspaceLayout::Horizontal, ..w });
        // Unreadable: left alone.
        std::fs::write(&file, "(workspace_mode: Sideways)").unwrap();
        assert!(write_in(&c, |w| w.workspace_wraparound = false).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "(workspace_mode: Sideways)");
        let _ = std::fs::remove_dir_all(&d);
    }
}
