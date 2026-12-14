// SPDX-License-Identifier: GPL-3.0-only
//! "Send to Phone": forwards selected regular files to the running lume-bar,
//! which runs the transfer (Taildrop, scp as the fallback) and shows the
//! result notification. The request is one line on the bar's socket,
//! `$XDG_RUNTIME_DIR/lume-bar.sock`, as `lume-bar msg phone send <path>…`
//! writes it: `phone send` then each path after a tab. Written here rather
//! than through `lume-bar msg`, which the session's PATH may not reach.

use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

fn socket_path() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("lume-bar.sock")
}

/// Sends `paths` to the phone through the bar. Does nothing if `paths` is
/// empty; paths with a tab or a newline in them cannot be sent and are left
/// out.
pub fn send(paths: &[PathBuf]) {
    let list: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| !p.contains(['\t', '\n']))
        .collect();
    if list.is_empty() {
        return;
    }
    let line = format!("phone send\t{}\n", list.join("\t"));
    let res = UnixStream::connect(socket_path()).and_then(|mut s| s.write_all(line.as_bytes()));
    if let Err(err) = res {
        log::warn!("Send to Phone: lume-bar did not answer: {err}");
    }
}
