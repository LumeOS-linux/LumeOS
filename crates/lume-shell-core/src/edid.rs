// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-subprocess DRM sysfs and raw EDID parser for deterministic display
//! fingerprinting and physical dimension extraction.
//!
//! Reads `/sys/class/drm/card*-<connector>/{edid,path,panel_orientation}`
//! directly via `std::fs` (no `edid-decode` or `modetest` subprocesses).

use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];

/// Parsed fields from a VESA EDID 1.x base block (128+ bytes).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EdidInfo {
    /// 3-letter PNP manufacturer ID (e.g. `"SAM"`, `"DEL"`, `"LEN"`, `"BOE"`).
    pub manufacturer: String,
    /// 16-bit little-endian product code (bytes 10..12).
    pub product_code: u16,
    /// 32-bit little-endian numeric serial (bytes 12..16).
    pub serial_number: u32,
    /// ASCII monitor name from descriptor tag `0xFC`, if present.
    pub monitor_name: Option<String>,
    /// ASCII serial string from descriptor tag `0xFF`, if present.
    pub serial_string: Option<String>,
    /// Physical width in millimeters (DTD bytes 66..68 falling back to header byte 21).
    pub physical_width_mm: u32,
    /// Physical height in millimeters (DTD bytes 67..68 falling back to header byte 22).
    pub physical_height_mm: u32,
    /// Deterministic lowercase SHA-256 hex digest of the raw EDID bytes.
    pub edid_hash: String,
}

/// Hardware identity and metadata read from `/sys/class/drm/card*-<connector>/`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DrmOutputInfo {
    pub connector: String,
    pub edid: Option<EdidInfo>,
    /// DisplayPort MST / dock topology path (`/sys/class/drm/.../path`), if present.
    pub dp_path: Option<String>,
    /// Kernel panel orientation hint (`"Normal"`, `"Left Side Up"`, etc.), if present.
    pub panel_orientation: Option<String>,
}

/// Pure-Rust SHA-256 digest (FIPS 180-4) returning a 64-character lowercase hex
/// string with zero external crate dependencies.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9 + 63) & !63);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

fn decode_pnp_manufacturer(b0: u8, b1: u8) -> String {
    let raw = u16::from_be_bytes([b0, b1]);
    let c1 = ((raw >> 10) & 0x1F) as u8;
    let c2 = ((raw >> 5) & 0x1F) as u8;
    let c3 = (raw & 0x1F) as u8;
    let mut s = String::with_capacity(3);
    for c in [c1, c2, c3] {
        if (1..=26).contains(&c) {
            s.push((b'@' + c) as char);
        } else {
            s.push('?');
        }
    }
    s
}

fn parse_descriptor_ascii(slice: &[u8]) -> Option<String> {
    let end = slice
        .iter()
        .position(|&b| b == 0x0A || b == 0x00)
        .unwrap_or(slice.len());
    let s = String::from_utf8_lossy(&slice[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Parses raw EDID bytes (at least 128 bytes with a valid 8-byte VESA header).
pub fn parse_edid(bytes: &[u8]) -> Option<EdidInfo> {
    if bytes.len() < 128 || bytes[..8] != EDID_HEADER {
        return None;
    }

    let manufacturer = decode_pnp_manufacturer(bytes[8], bytes[9]);
    let product_code = u16::from_le_bytes([bytes[10], bytes[11]]);
    let serial_number = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    // Detailed Timing Descriptor 1 (bytes 54..72) holds exact mm dimensions in bytes 66..68
    // whenever its pixel clock (bytes 54..55) is non-zero.
    let (dtd_w, dtd_h) = if bytes[54] != 0 || bytes[55] != 0 {
        let w = u32::from(bytes[66]) | ((u32::from(bytes[68]) & 0xF0) << 4);
        let h = u32::from(bytes[67]) | ((u32::from(bytes[68]) & 0x0F) << 8);
        (w, h)
    } else {
        (0, 0)
    };

    // Header bytes 21..22 hold basic display dimensions in centimeters (0 = undefined/aspect ratio).
    let hdr_w = u32::from(bytes[21]) * 10;
    let hdr_h = u32::from(bytes[22]) * 10;

    let (physical_width_mm, physical_height_mm) = if dtd_w >= 50 && dtd_h >= 50 && dtd_w <= 4000 && dtd_h <= 4000 {
        (dtd_w, dtd_h)
    } else if hdr_w > 0 && hdr_h > 0 {
        (hdr_w, hdr_h)
    } else {
        (dtd_w, dtd_h)
    };

    let mut monitor_name = None;
    let mut serial_string = None;
    for offset in [54usize, 72, 90, 108] {
        let blk = &bytes[offset..offset + 18];
        if blk[0] == 0 && blk[1] == 0 && blk[2] == 0 {
            match blk[3] {
                0xFC if monitor_name.is_none() => monitor_name = parse_descriptor_ascii(&blk[5..18]),
                0xFF if serial_string.is_none() => serial_string = parse_descriptor_ascii(&blk[5..18]),
                _ => {}
            }
        }
    }

    Some(EdidInfo {
        manufacturer,
        product_code,
        serial_number,
        monitor_name,
        serial_string,
        physical_width_mm,
        physical_height_mm,
        edid_hash: sha256_hex(bytes),
    })
}

fn read_trimmed_sysfs(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn matches_drm_connector(dir_name: &str, connector: &str) -> bool {
    let Some(rest) = dir_name.strip_prefix("card") else {
        return false;
    };
    let Some((card_num, conn)) = rest.split_once('-') else {
        return false;
    };
    !card_num.is_empty() && card_num.bytes().all(|b| b.is_ascii_digit()) && conn == connector
}

/// Reads DRM sysfs metadata for `connector` from `drm_dir` (normally
/// `/sys/class/drm`) with zero subprocesses.
pub fn read_drm_output_in(drm_dir: &Path, connector: &str) -> DrmOutputInfo {
    let mut info = DrmOutputInfo {
        connector: connector.to_string(),
        ..Default::default()
    };

    let Ok(entries) = std::fs::read_dir(drm_dir) else {
        return info;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !matches_drm_connector(name_str, connector) {
            continue;
        }
        let dir = entry.path();
        if let Ok(raw_edid) = std::fs::read(dir.join("edid")) {
            info.edid = parse_edid(&raw_edid);
        }
        info.dp_path = read_trimmed_sysfs(&dir.join("path"));
        info.panel_orientation = read_trimmed_sysfs(&dir.join("panel_orientation"));
        break;
    }

    info
}

/// Reads `/sys/class/drm/card*-<connector>/{edid,path,panel_orientation}` with
/// zero subprocesses.
pub fn read_drm_output(connector: &str) -> DrmOutputInfo {
    read_drm_output_in(Path::new("/sys/class/drm"), connector)
}

/// Computes a deterministic display fingerprint string suitable as a profile key.
///
/// Prefers the parsed raw EDID hash (unique even across identical monitor models
/// when serial numbers differ, and stable across dock port renumbering), falling
/// back to Hyprland's `(make, model, serial)` metadata, and finally connector.
pub fn fingerprint(
    connector: &str,
    edid: Option<&EdidInfo>,
    make: &str,
    model: &str,
    serial: &str,
) -> String {
    if let Some(e) = edid
        && e.edid_hash.len() >= 16
    {
        return format!("edid:{}:{:04x}:{}", e.manufacturer, e.product_code, &e.edid_hash[..16]);
    }
    if !make.is_empty() || !model.is_empty() || !serial.is_empty() {
        let payload = format!("{make}\0{model}\0{serial}");
        let digest = sha256_hex(payload.as_bytes());
        return format!("meta:{}", &digest[..16]);
    }
    format!("conn:{connector}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_pnp(a: char, b: char, c: char) -> [u8; 2] {
        let v1 = u16::from((a as u8) - b'@') & 0x1F;
        let v2 = u16::from((b as u8) - b'@') & 0x1F;
        let v3 = u16::from((c as u8) - b'@') & 0x1F;
        ((v1 << 10) | (v2 << 5) | v3).to_be_bytes()
    }

    fn mock_edid(
        pnp: (char, char, char),
        product: u16,
        serial: u32,
        dtd_mm: Option<(u32, u32)>,
        hdr_cm: (u8, u8),
        name: Option<&str>,
        serial_str: Option<&str>,
    ) -> [u8; 128] {
        let mut buf = [0u8; 128];
        buf[..8].copy_from_slice(&EDID_HEADER);
        let [p0, p1] = encode_pnp(pnp.0, pnp.1, pnp.2);
        buf[8] = p0;
        buf[9] = p1;
        buf[10..12].copy_from_slice(&product.to_le_bytes());
        buf[12..16].copy_from_slice(&serial.to_le_bytes());
        buf[21] = hdr_cm.0;
        buf[22] = hdr_cm.1;

        if let Some((w, h)) = dtd_mm {
            // Non-zero pixel clock marks a Detailed Timing Descriptor.
            buf[54] = 0x02;
            buf[55] = 0x3A;
            buf[66] = (w & 0xFF) as u8;
            buf[67] = (h & 0xFF) as u8;
            buf[68] = ((((w >> 8) & 0x0F) << 4) | ((h >> 8) & 0x0F)) as u8;
        }

        if let Some(n) = name {
            let blk = &mut buf[72..90];
            blk[3] = 0xFC;
            let bytes = n.as_bytes();
            let len = bytes.len().min(13);
            blk[5..5 + len].copy_from_slice(&bytes[..len]);
            if len < 13 {
                blk[5 + len] = 0x0A;
            }
        }

        if let Some(s) = serial_str {
            let blk = &mut buf[90..108];
            blk[3] = 0xFF;
            let bytes = s.as_bytes();
            let len = bytes.len().min(13);
            blk[5..5 + len].copy_from_slice(&bytes[..len]);
            if len < 13 {
                blk[5 + len] = 0x0A;
            }
        }

        buf
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_edid_extracts_dtd_mm_and_descriptors() {
        let raw = mock_edid(
            ('S', 'A', 'M'),
            0x0D1A,
            0x0102_0304,
            Some((621, 341)),
            (62, 34),
            Some("U28E590"),
            Some("H4ZK500001"),
        );
        let info = parse_edid(&raw).expect("valid mock EDID");
        assert_eq!(info.manufacturer, "SAM");
        assert_eq!(info.product_code, 0x0D1A);
        assert_eq!(info.serial_number, 0x0102_0304);
        assert_eq!(info.physical_width_mm, 621);
        assert_eq!(info.physical_height_mm, 341);
        assert_eq!(info.monitor_name.as_deref(), Some("U28E590"));
        assert_eq!(info.serial_string.as_deref(), Some("H4ZK500001"));
        assert_eq!(info.edid_hash.len(), 64);

        let fp = fingerprint("HDMI-A-1", Some(&info), "", "", "");
        assert!(fp.starts_with("edid:SAM:0d1a:"));
    }

    #[test]
    fn parse_edid_falls_back_to_header_cm_when_dtd_missing() {
        let raw = mock_edid(('L', 'E', 'N'), 0x403D, 0, None, (30, 19), None, None);
        let info = parse_edid(&raw).expect("valid mock EDID");
        assert_eq!(info.manufacturer, "LEN");
        assert_eq!(info.physical_width_mm, 300);
        assert_eq!(info.physical_height_mm, 190);
    }

    #[test]
    fn parse_edid_rejects_short_or_bad_header() {
        assert_eq!(parse_edid(&[0u8; 64]), None);
        assert_eq!(parse_edid(&[0u8; 128]), None);
    }

    #[test]
    fn read_drm_output_in_reads_sysfs_files_without_subprocesses() {
        let dir = std::env::temp_dir().join(format!("lume-edid-test-{}", std::process::id()));
        let conn_dir = dir.join("card1-DP-2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conn_dir).unwrap();

        let raw = mock_edid(('D', 'E', 'L'), 0xA123, 42, Some((597, 336)), (60, 34), Some("DELL U2723QE"), None);
        std::fs::write(conn_dir.join("edid"), raw).unwrap();
        std::fs::write(conn_dir.join("path"), "mst:0-2-1\n").unwrap();
        std::fs::write(conn_dir.join("panel_orientation"), "Normal\n").unwrap();

        let drm = read_drm_output_in(&dir, "DP-2");
        assert_eq!(drm.connector, "DP-2");
        assert_eq!(drm.dp_path.as_deref(), Some("mst:0-2-1"));
        assert_eq!(drm.panel_orientation.as_deref(), Some("Normal"));
        let edid = drm.edid.expect("parsed edid");
        assert_eq!(edid.manufacturer, "DEL");
        assert_eq!(edid.physical_width_mm, 597);
        assert_eq!(edid.physical_height_mm, 336);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
