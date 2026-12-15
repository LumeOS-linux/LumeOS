// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared core for Plume (LumeOS native meeting copilot):
//! - IPC wire protocol between `plumed` (daemon) and `plume` (Wayland overlay UI)
//! - Domain types (transcript, chat turns, queue, audio targets, providers, modes)
//! - Config persistence & secret key discovery (never logging or exposing key values)
//! - System prompts, quick actions, and sliding transcript context formatting

pub mod config;
pub mod paths;
pub mod prompts;
pub mod protocol;
pub mod types;

pub use config::{PlumeConfig, ProxyIdentity, ResolvedSecrets, resolve_secrets};
pub use protocol::{ClientCommand, ServerEvent, UiCommand};
pub use types::*;
