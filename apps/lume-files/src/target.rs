// SPDX-License-Identifier: GPL-3.0-only
//! What the command line and `org.lumeos.Files.Open` may name, as Nautilus
//! takes them: paths and `file://` URIs, its own places (`trash:///`,
//! `recent:///`, `starred:///`, `network:///` or `other-locations:///`),
//! and network places gvfs mounts (`sftp://host/`, `smb://`, `ftp://`,
//! `dav://`…), which open Other Locations and connect.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Path(PathBuf),
    Trash,
    Recent,
    Starred,
    /// Other Locations (Nautilus's `network:///` too).
    Network,
    /// A server to connect to, then open.
    Server(String),
}

/// The network schemes gvfs mounts.
const SERVER_SCHEMES: [&str; 11] = ["sftp", "ssh", "smb", "ftp", "ftps", "ftpis", "dav", "davs", "afp", "nfs", "afc"];

impl Target {
    /// `raw` as a target, made absolute if it is a relative path.
    pub fn parse(raw: &str) -> Option<Self> {
        let Ok(url) = url::Url::parse(raw) else {
            return std::path::absolute(raw).ok().map(Self::Path);
        };
        match url.scheme() {
            "file" => url.to_file_path().ok().map(Self::Path),
            "trash" => Some(Self::Trash),
            "recent" => Some(Self::Recent),
            "starred" => Some(Self::Starred),
            "network" | "other-locations" => Some(Self::Network),
            s if SERVER_SCHEMES.contains(&s) => Some(Self::Server(raw.to_string())),
            _ => None,
        }
    }

    /// As another instance is handed it (`org.lumeos.Files.Open`).
    pub fn to_arg(&self) -> String {
        match self {
            Self::Path(path) => path.to_string_lossy().into_owned(),
            Self::Trash => "trash:///".into(),
            Self::Recent => "recent:///".into(),
            Self::Starred => "starred:///".into(),
            Self::Network => "other-locations:///".into(),
            Self::Server(uri) => uri.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nautilus_places_and_servers_are_targets() {
        assert_eq!(Target::parse("file:///tmp/a%20b"), Some(Target::Path("/tmp/a b".into())));
        assert_eq!(Target::parse("/etc"), Some(Target::Path("/etc".into())));
        assert_eq!(Target::parse("trash:///"), Some(Target::Trash));
        assert_eq!(Target::parse("recent:///"), Some(Target::Recent));
        assert_eq!(Target::parse("starred:///"), Some(Target::Starred));
        assert_eq!(Target::parse("network:///"), Some(Target::Network));
        assert_eq!(Target::parse("sftp://me@host/srv"), Some(Target::Server("sftp://me@host/srv".into())));
        assert_eq!(Target::parse("https://example.org/x"), None);
        for t in [Target::Trash, Target::Server("smb://nas/share".into()), Target::Path("/etc".into())] {
            assert_eq!(Target::parse(&t.to_arg()), Some(t));
        }
    }
}
