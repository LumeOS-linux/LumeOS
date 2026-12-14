//! Storage (StoragePage.qml): local mounted filesystems (from `/proc/mounts`
//! and `statvfs`, avoiding a `df` fork) and removable block devices (from
//! `lsblk --json`), plus mount/unmount/eject via `udisksctl`.

use std::collections::HashMap;
use std::ffi::CString;
use std::process::{Command, Stdio};

use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StorageState {
    pub mounts: Vec<MountInfo>,
    pub removable: Vec<RemovableDevice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MountInfo {
    pub source: String,
    pub fstype: String,
    pub target: String,
    pub size: u64,
    pub used: u64,
    pub avail: u64,
    /// `used / size` in `[0.0, 1.0]`, or `0.0` when `size == 0`.
    pub pct: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovableDevice {
    pub name: String,
    pub device: String,
    pub size: String,
    pub model: String,
    pub mountpoint: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAction {
    Mount,
    Unmount,
    Eject,
}

impl DeviceAction {
    pub fn udisksctl_verb(self) -> &'static str {
        match self {
            DeviceAction::Mount => "mount",
            DeviceAction::Unmount => "unmount",
            DeviceAction::Eject => "power-off",
        }
    }
}

/// Pseudo-filesystems dropped in `StoragePage.qml` (`_pseudo`).
const PSEUDO_FSTYPES: &[&str] = &[
    "tmpfs",
    "devtmpfs",
    "ramfs",
    "squashfs",
    "overlay",
    "cgroup",
    "cgroup2",
    "proc",
    "sysfs",
    "configfs",
    "autofs",
    "mqueue",
    "hugetlbfs",
    "debugfs",
    "tracefs",
    "binfmt_misc",
    "rpc_pipefs",
    "securityfs",
    "pstore",
    "efivarfs",
    "bpf",
    "9p",
    "fdescfs",
    "devfs",
    "nsfs",
    "fuse",
    "devpts",
];

/// Network/remote filesystems skipped like `df -l` so `statvfs` never hangs.
const REMOTE_FSTYPES: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb3",
    "smbfs",
    "ncpfs",
    "afs",
    "coda",
    "ftpfs",
    "mfs",
    "sshfs",
    "davfs",
    "glusterfs",
    "ceph",
    "lustre",
    "ocfs2",
    "gfs",
    "gfs2",
    "vmhgfs",
    "vboxsf",
    "prl_fs",
    "acfs",
    "auristorfs",
    "fhgfs",
    "gpfs",
    "ibrix",
    "novell",
    "panfs",
    "pvfs2",
    "snfs",
    "vxfs",
];

pub fn read() -> StorageState {
    StorageState { mounts: read_mounts(), removable: read_removable() }
}

pub fn read_mounts() -> Vec<MountInfo> {
    let Ok(raw) = std::fs::read_to_string("/proc/mounts") else { return Vec::new() };
    collect_mounts(&raw, statvfs_space)
}

pub fn read_removable() -> Vec<RemovableDevice> {
    let Ok(out) = Command::new("lsblk")
        .args(["--json", "-o", "NAME,SIZE,TYPE,MOUNTPOINT,MODEL,RM"])
        .stdin(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_lsblk_removable(&String::from_utf8_lossy(&out.stdout))
}

pub fn run_device_action(action: DeviceAction, device: &str) -> Result<(), String> {
    let verb = action.udisksctl_verb();
    let out = Command::new("udisksctl")
        .args([verb, "-b", device])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("udisksctl {verb} {device}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("udisksctl {verb} {device} exited with {}", out.status)
        } else {
            format!("udisksctl {verb} {device}: {stderr}")
        })
    }
}

/// Returns `(size, used, avail)` in bytes matching `df -B1` (`used = (f_blocks - f_bfree) * f_frsize`).
fn statvfs_space(path: &str) -> Option<(u64, u64, u64)> {
    let cpath = CString::new(path).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    let frsize = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
    let blocks = st.f_blocks as u64;
    let bfree = st.f_bfree as u64;
    let bavail = st.f_bavail as u64;
    let size = blocks.saturating_mul(frsize);
    let used = blocks.saturating_sub(bfree).saturating_mul(frsize);
    let avail = bavail.saturating_mul(frsize);
    Some((size, used, avail))
}

/// True for pseudo-filesystems and remote/network mounts (matches `df -l` + QML `_pseudo`).
pub fn is_ignored_mount(source: &str, fstype: &str) -> bool {
    if PSEUDO_FSTYPES.contains(&fstype) || REMOTE_FSTYPES.contains(&fstype) {
        return true;
    }
    if fstype.starts_with("fuse") || fstype.starts_with("overlay") {
        return true;
    }
    source.contains(':') || source.starts_with("//")
}

/// Unescapes `/proc/mounts` octal escapes (e.g. `\040` -> space, `\134` -> `\`).
pub fn unescape_mount_field(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let (d0, d1, d2) = (bytes[i + 1], bytes[i + 2], bytes[i + 3]);
            if (b'0'..=b'3').contains(&d0) && (b'0'..=b'7').contains(&d1) && (b'0'..=b'7').contains(&d2) {
                let val = ((d0 - b'0') << 6) | ((d1 - b'0') << 3) | (d2 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parses `/proc/mounts`, queries `stat_fn` per unique device, deduplicates
/// subvolumes by device (preferring `/`), and sorts `/` first then by size.
pub fn collect_mounts(raw: &str, mut stat_fn: impl FnMut(&str) -> Option<(u64, u64, u64)>) -> Vec<MountInfo> {
    let mut by_dev: HashMap<String, MountInfo> = HashMap::new();
    for line in raw.lines() {
        let mut fields = line.split_whitespace();
        let (Some(src), Some(tgt), Some(fs)) = (fields.next(), fields.next(), fields.next()) else {
            continue;
        };
        let source = unescape_mount_field(src);
        let target = unescape_mount_field(tgt);
        let fstype = unescape_mount_field(fs);
        if is_ignored_mount(&source, &fstype) {
            continue;
        }
        if let Some(existing) = by_dev.get_mut(&source) {
            // Same pool (e.g. btrfs subvolumes): prefer "/" as the representative.
            if target == "/" {
                existing.target = target;
            }
            continue;
        }
        let Some((size, used, avail)) = stat_fn(&target) else { continue };
        if size == 0 {
            continue;
        }
        let pct = (used as f64 / size as f64).clamp(0.0, 1.0);
        by_dev.insert(source.clone(), MountInfo { source, fstype, target, size, used, avail, pct });
    }
    let mut out: Vec<MountInfo> = by_dev.into_values().collect();
    out.sort_by(|a, b| match (a.target == "/", b.target == "/") {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => b.size.cmp(&a.size).then_with(|| a.target.cmp(&b.target)),
    });
    out
}

fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn is_removable(dev: &Value) -> bool {
    match dev.get("rm") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => s == "1",
        _ => false,
    }
}

/// Parses `lsblk --json -o NAME,SIZE,TYPE,MOUNTPOINT,MODEL,RM` into removable devices.
pub fn parse_lsblk_removable(raw: &str) -> Vec<RemovableDevice> {
    let Ok(data) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    let Some(devs) = data.get("blockdevices").and_then(Value::as_array) else { return Vec::new() };
    let mut found = Vec::new();
    for dev in devs {
        if !is_removable(dev) {
            continue;
        }
        let dev_name = str_field(dev, "name");
        if dev_name.is_empty() {
            continue;
        }
        let model_raw = str_field(dev, "model");
        let model_trimmed = model_raw.trim();
        let model = if model_trimmed.is_empty() { dev_name.clone() } else { model_trimmed.to_string() };

        let children = dev.get("children").and_then(Value::as_array);
        if let Some(parts) = children.filter(|c| !c.is_empty()) {
            for part in parts {
                if str_field(part, "type") != "part" {
                    continue;
                }
                let name = str_field(part, "name");
                if name.is_empty() {
                    continue;
                }
                let size = str_field(part, "size");
                found.push(RemovableDevice {
                    device: format!("/dev/{name}"),
                    name,
                    size: if size.is_empty() { "?".into() } else { size },
                    model: model.clone(),
                    mountpoint: str_field(part, "mountpoint"),
                });
            }
        } else if str_field(dev, "type") == "disk" {
            // Disk without a partition table (e.g. raw ISO image).
            let size = str_field(dev, "size");
            found.push(RemovableDevice {
                device: format!("/dev/{dev_name}"),
                name: dev_name,
                size: if size.is_empty() { "?".into() } else { size },
                model,
                mountpoint: str_field(dev, "mountpoint"),
            });
        }
    }
    found
}

/// Formats bytes like `StoragePage.qml`'s `fmtBytes`: 1 decimal below 10,
/// integer at 10 and above, no decimals for raw bytes.
pub fn fmt_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut i = 0;
    let mut v = bytes as f64;
    while v >= 1024.0 && i + 1 < UNITS.len() {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else if v < 10.0 {
        format!("{v:.1} {}", UNITS[i])
    } else {
        format!("{} {}", v.round() as u64, UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_like_qml() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(1024), "1.0 KB");
        assert_eq!(fmt_bytes(1536), "1.5 KB");
        assert_eq!(fmt_bytes(10 * 1024), "10 KB");
        assert_eq!(fmt_bytes(4_286_570_496), "4.0 GB");
        assert_eq!(fmt_bytes(607_485_952), "579 MB");
        assert_eq!(fmt_bytes(1_019_923_279_872), "950 GB");
        assert_eq!(fmt_bytes(1024_u64.pow(4)), "1.0 TB");
    }

    #[test]
    fn unescapes_proc_mounts_fields() {
        assert_eq!(unescape_mount_field("/run/media/user/My\\040USB\\134Drive"), "/run/media/user/My USB\\Drive");
        assert_eq!(unescape_mount_field("/mnt/a\\011b"), "/mnt/a\tb");
        assert_eq!(unescape_mount_field("/plain/path"), "/plain/path");
    }

    #[test]
    fn filters_dedups_and_sorts_mounts() {
        let raw = "\
tmpfs /run tmpfs rw 0 0
overlay /var/lib/docker/overlay overlay rw 0 0
portal /run/user/1000/doc fuse.portal rw 0 0
server:/export /mnt/nfs nfs4 rw 0 0
//nas/share /mnt/smb cifs rw 0 0
/dev/nvme0n1p2 /home btrfs rw,subvol=/@home 0 0
/dev/nvme0n1p2 / btrfs rw,subvol=/@ 0 0
/dev/nvme0n1p1 /boot vfat rw 0 0
/dev/sda1 /mnt/Big\\040Disk ext4 rw 0 0
/dev/loop0 /mnt/empty ext4 ro 0 0
";
        let mounts = collect_mounts(raw, |target| match target {
            "/home" | "/" => Some((1000, 400, 550)),
            "/boot" => Some((500, 100, 400)),
            "/mnt/Big Disk" => Some((2000, 1850, 150)),
            "/mnt/empty" => Some((0, 0, 0)),
            _ => None,
        });
        assert_eq!(mounts.len(), 3);
        // "/" always first even though /mnt/Big Disk is larger.
        assert_eq!(mounts[0].target, "/");
        assert_eq!(mounts[0].source, "/dev/nvme0n1p2");
        assert!((mounts[0].pct - 0.4).abs() < 1e-9);
        // Remaining sorted by descending size.
        assert_eq!(mounts[1].target, "/mnt/Big Disk");
        assert_eq!(mounts[1].size, 2000);
        assert!(mounts[1].pct >= 0.90);
        assert_eq!(mounts[2].target, "/boot");
    }

    #[test]
    fn parses_lsblk_removable_bool_and_int() {
        let json = r#"{
            "blockdevices": [
                {
                    "name": "nvme0n1", "size": "476.9G", "type": "disk",
                    "mountpoint": null, "model": "SKHynix", "rm": false,
                    "children": [
                        { "name": "nvme0n1p1", "size": "4G", "type": "part", "mountpoint": "/boot", "model": null, "rm": false }
                    ]
                },
                {
                    "name": "sdb", "size": "29.3G", "type": "disk",
                    "mountpoint": null, "model": "SanDisk Ultra  ", "rm": true,
                    "children": [
                        { "name": "sdb1", "size": "29.3G", "type": "part", "mountpoint": "/run/media/u/USB", "model": null, "rm": true },
                        { "name": "sdb2", "size": "1M", "type": "lvm", "mountpoint": null, "model": null, "rm": true }
                    ]
                },
                {
                    "name": "sdc", "size": "4G", "type": "disk",
                    "mountpoint": null, "model": null, "rm": 1
                }
            ]
        }"#;
        let devs = parse_lsblk_removable(json);
        assert_eq!(
            devs,
            vec![
                RemovableDevice {
                    name: "sdb1".into(),
                    device: "/dev/sdb1".into(),
                    size: "29.3G".into(),
                    model: "SanDisk Ultra".into(),
                    mountpoint: "/run/media/u/USB".into(),
                },
                RemovableDevice {
                    name: "sdc".into(),
                    device: "/dev/sdc".into(),
                    size: "4G".into(),
                    model: "sdc".into(),
                    mountpoint: String::new(),
                },
            ]
        );
        assert!(parse_lsblk_removable("not json").is_empty());
    }
}
