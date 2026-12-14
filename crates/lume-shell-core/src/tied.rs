// SPDX-License-Identifier: GPL-3.0-or-later
//! A service's long-lived child, ended with it and with this process: see
//! lume_settings_core::tied. Every watcher a service keeps running goes
//! through here; a one-shot command does not need it.

use std::io;

use lume_settings_core::tied;
use tokio::process::{Child, Command};

/// `command.spawn()` on the caller's runtime, `kill_on_drop`, the child tied
/// to this process.
pub fn spawn(mut command: Command) -> io::Result<Child> {
    let runtime = tokio::runtime::Handle::current();
    tied::on_maker(move || {
        let _in = runtime.enter();
        tied::tie(command.as_std_mut());
        command.kill_on_drop(true).spawn()
    })?
}
