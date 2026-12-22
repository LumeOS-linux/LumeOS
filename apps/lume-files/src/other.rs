// SPDX-License-Identifier: GPL-3.0-only
//! "Other Locations" view state and filesystem discovery.
//!
//! Collects local volumes ("On This Computer": `/` plus mounted mounter drives,
//! unmounted local volumes, and relevant entries from `/proc/self/mounts` with
//! pseudo-filesystems filtered out), network locations from the backend
//! mounters, and `statvfs` usage statistics via `rustix`. All disk and GIO
//! queries run off the UI thread on demand (mount/unmount and entering or
//! reloading Other Locations), never on a periodic timer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use cosmic::widget::{self, icon};
use cosmic_files::config::IconSizes;
use cosmic_files::location::Location;
use cosmic_files::mounter::{MounterItem, MounterItems, MounterKey};

/// Pseudo/virtual filesystem types ignored when reading `/proc/self/mounts`.
const IGNORED_FS_TYPES: &[&str] = &[
    "anon_inodefs",
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "fuse.gvfsd-fuse",
    "fuse.lxcfs",
    "fuse.portal",
    "fusectl",
    "hugetlbfs",
    "mqueue",
    "nfsd",
    "nsfs",
    "overlay",
    "pipefs",
    "proc",
    "pstore",
    "ramfs",
    "rpc_pipefs",
    "securityfs",
    "selinuxfs",
    "sockfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
];

/// Disk space statistics for a mounted filesystem, queried via `rustix::fs::statvfs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FsUsage {
    pub total: u64,
    pub available: u64,
}

impl FsUsage {
    /// Queries filesystem space for `path`. Returns `None` on I/O error or
    /// zero-sized virtual filesystems.
    pub fn stat(path: &Path) -> Option<Self> {
        let st = rustix::fs::statvfs(path).ok()?;
        let block = if st.f_frsize > 0 { st.f_frsize } else { st.f_bsize };
        let total = st.f_blocks.saturating_mul(block);
        if total == 0 {
            return None;
        }
        let available = st.f_bavail.saturating_mul(block).min(total);
        Some(Self { total, available })
    }

    pub fn used(self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// Fraction of space used, in `0.0..=1.0`.
    pub fn ratio(self) -> f32 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used() as f64 / self.total as f64).clamp(0.0, 1.0) as f32
    }

    /// Human-readable `"X GB free of Y GB"` summary for Other Locations rows.
    pub fn summary(self) -> String {
        format!(
            "{} free of {}",
            crate::units::size(self.available),
            crate::units::size(self.total),
        )
    }
}

/// Queries `FsUsage` for every path off the UI thread.
pub async fn stat_paths(paths: Vec<PathBuf>) -> HashMap<PathBuf, FsUsage> {
    tokio::task::spawn_blocking(move || {
        let mut out = HashMap::with_capacity(paths.len());
        for path in paths {
            if let Some(usage) = FsUsage::stat(&path) {
                out.insert(path, usage);
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

/// Action performed when clicking an entry in Other Locations.
#[derive(Clone, Debug)]
pub enum EntryTarget {
    Go(Location),
    Mount(MounterKey, MounterItem),
}

/// One row under "On This Computer".
#[derive(Clone, Debug)]
pub struct ComputerEntry {
    pub name: String,
    pub subtitle: String,
    pub icon: icon::Handle,
    pub target: EntryTarget,
    pub usage: Option<FsUsage>,
    pub eject: Option<(MounterKey, MounterItem)>,
}

/// One row under "Networks".
#[derive(Clone, Debug)]
pub struct NetworkEntry {
    pub name: String,
    pub subtitle: String,
    pub icon: icon::Handle,
    pub target: EntryTarget,
    pub eject: Option<(MounterKey, MounterItem)>,
}

/// Results of a background Other Locations refresh.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub computer: Vec<ComputerEntry>,
    pub networks: Vec<NetworkEntry>,
}

/// App-level state for the "Other Locations" view.
pub struct OtherLocations {
    pub computer: Vec<ComputerEntry>,
    pub networks: Vec<NetworkEntry>,
    pub loading: bool,
    pub server_input: String,
    pub server_input_id: widget::Id,
    pub connecting: Option<(MounterKey, String)>,
    refresh_gen: u64,
}

impl OtherLocations {
    pub fn new() -> Self {
        Self {
            computer: Vec::new(),
            networks: Vec::new(),
            loading: false,
            server_input: String::new(),
            server_input_id: widget::Id::unique(),
            connecting: None,
            refresh_gen: 0,
        }
    }

    pub fn next_gen(&mut self) -> u64 {
        self.refresh_gen += 1;
        self.loading = true;
        self.refresh_gen
    }

    pub fn apply(&mut self, refresh_gen: u64, snapshot: Snapshot) {
        if refresh_gen != self.refresh_gen {
            return;
        }
        self.loading = false;
        self.computer = snapshot.computer;
        self.networks = snapshot.networks;
    }
}

fn named_icon(name: &str) -> icon::Handle {
    icon::from_name(name).size(24).handle()
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

pub fn normalize_uri(uri: &str) -> &str {
    uri.trim_end_matches('/')
}

/// Decodes `/proc/self/mounts` octal escape sequences (`\040`, `\011`, `\012`, `\134`).
pub fn unescape_mount_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(|b| matches!(b, b'0'..=b'7'))
        {
            let val = ((bytes[i + 1] - b'0') << 6)
                | ((bytes[i + 2] - b'0') << 3)
                | (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_ignored_mountpoint(path: &Path) -> bool {
    if same_path(path, Path::new("/")) {
        return false;
    }
    let s = path.to_string_lossy();
    if s.starts_with("/run/media/") {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "/proc",
        "/sys",
        "/dev",
        "/run",
        "/boot",
        "/efi",
        "/snap",
        "/var/lib/docker",
        "/var/lib/containers",
        "/var/lib/flatpak",
    ];
    PREFIXES.iter().any(|p| s == *p || s.starts_with(&format!("{p}/")))
}

/// Extracts non-pseudo mountpoints from `/proc/self/mounts` content.
pub fn parse_proc_mounts(content: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in content.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(_device) = fields.next() else { continue };
        let Some(raw_mount) = fields.next() else { continue };
        let Some(fstype) = fields.next() else { continue };
        if IGNORED_FS_TYPES.contains(&fstype) {
            continue;
        }
        let mountpoint = PathBuf::from(unescape_mount_field(raw_mount));
        if is_ignored_mountpoint(&mountpoint) {
            continue;
        }
        if !out.iter().any(|p: &PathBuf| same_path(p, &mountpoint)) {
            out.push(mountpoint);
        }
    }
    out
}

/// Builds a fresh `Snapshot` off the UI thread.
pub async fn scan(mounts: BTreeMap<MounterKey, MounterItems>, sizes: IconSizes) -> Snapshot {
    tokio::task::spawn_blocking(move || scan_blocking(&mounts, sizes))
        .await
        .unwrap_or_default()
}

fn scan_blocking(mounts: &BTreeMap<MounterKey, MounterItems>, sizes: IconSizes) -> Snapshot {
    let mut computer = Vec::new();
    let mut networks = Vec::new();
    let mut seen_paths: Vec<PathBuf> = Vec::new();
    let mut seen_uris: HashSet<String> = HashSet::new();

    // Root filesystem ("Computer") always comes first.
    let root = PathBuf::from("/");
    seen_paths.push(root.clone());
    computer.push(ComputerEntry {
        name: "Computer".into(),
        subtitle: "/".into(),
        icon: named_icon("drive-harddisk-symbolic"),
        target: EntryTarget::Go(Location::Path(root.clone())),
        usage: FsUsage::stat(&root),
        eject: None,
    });

    // Mounted and unmounted items reported by backend mounters (gvfs).
    for (key, items) in mounts {
        for item in items {
            if item.is_remote() {
                let uri = item.uri();
                if !uri.is_empty() {
                    seen_uris.insert(normalize_uri(&uri).to_string());
                }
                let icon = item.icon(true).unwrap_or_else(|| named_icon("network-server-symbolic"));
                let (target, eject) = if item.is_mounted() {
                    let loc = match item.path() {
                        Some(path) => Location::Path(path),
                        None => Location::Network(uri.clone(), item.name(), None),
                    };
                    (EntryTarget::Go(loc), Some((*key, item.clone())))
                } else {
                    (EntryTarget::Mount(*key, item.clone()), None)
                };
                networks.push(NetworkEntry {
                    name: item.name(),
                    subtitle: uri,
                    icon,
                    target,
                    eject,
                });
                continue;
            }

            let icon = item.icon(true).unwrap_or_else(|| named_icon("drive-harddisk-symbolic"));
            match item.path() {
                Some(path) if item.is_mounted() => {
                    if seen_paths.iter().any(|p| same_path(p, &path)) {
                        continue;
                    }
                    seen_paths.push(path.clone());
                    let subtitle = path.display().to_string();
                    let usage = FsUsage::stat(&path);
                    computer.push(ComputerEntry {
                        name: item.name(),
                        subtitle,
                        icon,
                        target: EntryTarget::Go(Location::Path(path)),
                        usage,
                        eject: Some((*key, item.clone())),
                    });
                }
                _ => {
                    computer.push(ComputerEntry {
                        name: item.name(),
                        subtitle: "Not mounted".into(),
                        icon,
                        target: EntryTarget::Mount(*key, item.clone()),
                        usage: None,
                        eject: None,
                    });
                }
            }
        }
    }

    // Additional relevant local filesystems from `/proc/self/mounts`.
    if let Ok(content) = std::fs::read_to_string("/proc/self/mounts") {
        for mountpoint in parse_proc_mounts(&content) {
            if seen_paths.iter().any(|p| same_path(p, &mountpoint)) {
                continue;
            }
            let Some(usage) = FsUsage::stat(&mountpoint) else {
                continue;
            };
            seen_paths.push(mountpoint.clone());
            let name = mountpoint
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| mountpoint.display().to_string());
            let subtitle = mountpoint.display().to_string();
            computer.push(ComputerEntry {
                name,
                subtitle,
                icon: named_icon("drive-harddisk-symbolic"),
                target: EntryTarget::Go(Location::Path(mountpoint)),
                usage: Some(usage),
                eject: None,
            });
        }
    }

    // Discovered network shares from the backend network mounter.
    for item in cosmic_files::scan::scan_network("network:///", sizes) {
        let Some(location) = item.location_opt else { continue };
        let subtitle = match &location {
            Location::Network(uri, ..) => {
                if !seen_uris.insert(normalize_uri(uri).to_string()) {
                    continue;
                }
                uri.clone()
            }
            other => other.to_string(),
        };
        networks.push(NetworkEntry {
            name: item.display_name,
            subtitle,
            icon: item.icon_handle_list,
            target: EntryTarget::Go(location),
            eject: None,
        });
    }

    Snapshot { computer, networks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_proc_mounts_octal() {
        assert_eq!(unescape_mount_field("/mnt/My\\040Drive"), "/mnt/My Drive");
        assert_eq!(unescape_mount_field("/mnt/a\\134b\\011c"), "/mnt/a\\b\tc");
        assert_eq!(unescape_mount_field("/plain/path"), "/plain/path");
    }

    #[test]
    fn filters_pseudo_and_system_mounts() {
        let sample = "\
proc /proc proc rw,nosuid 0 0
sysfs /sys sysfs rw 0 0
tmpfs /tmp tmpfs rw 0 0
devtmpfs /dev devtmpfs rw 0 0
cgroup2 /sys/fs/cgroup cgroup2 rw 0 0
overlay /var/lib/docker/overlay2/abc overlay rw 0 0
/dev/loop0 /snap/core/1 squashfs ro 0 0
/dev/nvme0n1p2 / ext4 rw 0 1
/dev/nvme0n1p1 /boot/efi vfat rw 0 2
/dev/nvme0n1p3 /home btrfs rw 0 0
/dev/sda1 /run/media/user/My\\040USB exfat rw 0 0
gvfsd-fuse /run/user/1000/gvfs fuse.gvfsd-fuse rw 0 0
/dev/sdb1 /mnt/data ext4 rw 0 0
";
        let mounts = parse_proc_mounts(sample);
        assert_eq!(
            mounts,
            vec![
                PathBuf::from("/"),
                PathBuf::from("/home"),
                PathBuf::from("/run/media/user/My USB"),
                PathBuf::from("/mnt/data"),
            ]
        );
    }

    #[test]
    fn fs_usage_ratio_and_summary() {
        let u = FsUsage { total: 500_000_000_000, available: 125_000_000_000 };
        assert!((u.ratio() - 0.75).abs() < 1e-4);
        // The machine's locale says which separator (`units`).
        assert_eq!(u.summary().replace(',', "."), "125.0 GB free of 500.0 GB");
    }
}
