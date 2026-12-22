//! What an image says of itself in its first bytes: its format and its size in pixels, read
//! without decoding anything. A few KB can claim gigapixels, so what comes from another device
//! is measured here before a decoder (ours, or the shell's thumbnails) sees it.

/// The mime type and the width and height `bytes` claim; `None` when it is no image we know.
pub fn head(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return (bytes.get(12..16)? == b"IHDR").then_some(())
            .and_then(|()| Some(("image/png", be32(bytes, 16)?, be32(bytes, 20)?)));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(("image/gif", le16(bytes, 6)?, le16(bytes, 8)?));
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return jpeg(bytes).map(|(w, h)| ("image/jpeg", w, h));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        return webp(bytes).map(|(w, h)| ("image/webp", w, h));
    }
    if bytes.starts_with(b"BM") {
        // The height is negative when the rows go from the top.
        let (w, h) = (le32(bytes, 18)? as i32, le32(bytes, 22)? as i32);
        return Some(("image/bmp", w.unsigned_abs(), h.unsigned_abs()));
    }
    if bytes.get(4..8)? == b"ftyp" {
        let mime = match bytes.get(8..12)? {
            b"avif" | b"avis" => "image/avif",
            b"heic" | b"heix" | b"mif1" | b"msf1" | b"hevc" => "image/heic",
            _ => return None,
        };
        return ispe(bytes).map(|(w, h)| (mime, w, h));
    }
    None
}

fn be16(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn le16(b: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?).into())
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The start-of-frame segment, past the ones before it.
fn jpeg(b: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        if *b.get(at)? != 0xff {
            return None;
        }
        let marker = *b.get(at + 1)?;
        match marker {
            0xff => at += 1,
            0x01 | 0xd0..=0xd8 => at += 2,
            // The picture's data, or the end, with no frame before it.
            0xd9 | 0xda => return None,
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some((be16(b, at + 7)?, be16(b, at + 5)?));
            }
            _ => at += 2 + (be16(b, at + 2)? as usize).max(2),
        }
    }
}

fn webp(b: &[u8]) -> Option<(u32, u32)> {
    match b.get(12..16)? {
        b"VP8X" => {
            let le24 = |at: usize| Some(le16(b, at)? | u32::from(*b.get(at + 2)?) << 16);
            Some((le24(24)? + 1, le24(27)? + 1))
        }
        b"VP8L" => {
            let bits = le32(b, 21)?;
            Some(((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1))
        }
        b"VP8 " => Some((le16(b, 26)? & 0x3fff, le16(b, 28)? & 0x3fff)),
        _ => None,
    }
}

/// AVIF and HEIC: the largest `ispe` (a file has one for each tile and one for the whole).
fn ispe(b: &[u8]) -> Option<(u32, u32)> {
    b.windows(4)
        .enumerate()
        .filter(|(_, w)| w == b"ispe")
        .filter_map(|(at, _)| Some((be32(b, at + 8)?, be32(b, at + 12)?)))
        .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_says_its_size() {
        let png = [b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".as_slice(), &640u32.to_be_bytes(), &480u32.to_be_bytes()].concat();
        assert_eq!(head(&png), Some(("image/png", 640, 480)));
        let gif = [b"GIF89a".as_slice(), &320u16.to_le_bytes(), &200u16.to_le_bytes()].concat();
        assert_eq!(head(&gif), Some(("image/gif", 320, 200)));
        // An APP0 of 4 bytes, a fill byte, a Huffman table (0xc4 is no frame), then the frame.
        let jpeg = b"\xff\xd8\xff\xe0\0\x04ab\xff\xff\xc4\0\x03z\xff\xc2\0\x0b\x08\x01\xe0\x02\x80";
        assert_eq!(head(jpeg), Some(("image/jpeg", 640, 480)));
        let vp8x = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\0\0\0\0\x7f\x02\0\xdf\x01\0";
        assert_eq!(head(vp8x), Some(("image/webp", 640, 480)));
        let bits = 639u32 | 479 << 14;
        let vp8l = [b"RIFF\0\0\0\0WEBPVP8L\0\0\0\0\x2f".as_slice(), &bits.to_le_bytes()].concat();
        assert_eq!(head(&vp8l), Some(("image/webp", 640, 480)));
        let vp8 = b"RIFF\0\0\0\0WEBPVP8 \0\0\0\0\0\0\0\x9d\x01\x2a\x80\x02\xe0\x01";
        assert_eq!(head(vp8), Some(("image/webp", 640, 480)));
        let bmp = [b"BM".as_slice(), &[0; 16], &640i32.to_le_bytes(), &(-480i32).to_le_bytes()].concat();
        assert_eq!(head(&bmp), Some(("image/bmp", 640, 480)));
        let size = |w: u32, h: u32| [b"ispe\0\0\0\0".as_slice(), &w.to_be_bytes(), &h.to_be_bytes()].concat();
        let heic = [b"\0\0\0\x18ftypheic".as_slice(), &size(512, 512), &size(4000, 3000)].concat();
        assert_eq!(head(&heic), Some(("image/heic", 4000, 3000)));
    }

    #[test]
    fn what_is_cut_short_or_no_image_has_no_size() {
        for b in [
            b"".as_slice(), b"\x89PNG\r\n\x1a\n", b"GIF89a\x01", b"\xff\xd8\xff", b"\xff\xd8\xff\xe0\xff\xff",
            b"\xff\xd8\xff\xda\0\x02", b"RIFF\0\0\0\0WEBP", b"RIFF\0\0\0\0WEBPVP8L", b"BM", b"\0\0\0\x18ftypheic",
            b"%!PS-Adobe-3.0 EPSF-3.0", b"<svg xmlns='x'/>",
        ] {
            assert_eq!(head(b), None, "{b:?}");
        }
    }
}
