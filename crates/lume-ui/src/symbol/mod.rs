//! SF Symbols: the Mac's icons, as characters of SF Pro's private use area
//! (F12's map, `data/sf-symbols.json`; the table in `sym` is generated from
//! it by `scripts/gen-sf-symbols`).
//!
//! A symbol is drawn as the Mac draws one beside text: a `Text` in SF Pro,
//! at the text's size and weight, on the same line, in the text's colour
//! (`class` works as on any text). The family is named, never the theme's
//! UI font: the glyphs only exist in SF Pro (every static weight has all of
//! them), and leaving them to cosmic-text's fallback would be a guess.
//!
//! Monochrome only: the hierarchical and multicolour layers are not in the
//! font. There is no `bluetooth` (Apple keeps that logo out of SF Symbols).

use std::sync::OnceLock;

use cosmic::iced::font::{Family, Weight};
use cosmic::iced::Font;
use cosmic::iced::widget::Text;

#[path = "table.rs"]
pub mod sym;

/// From this size up, SF Pro Display (Apple's switch from Text to Display).
const DISPLAY_FROM: f32 = 20.0;
const SF_TEXT: &str = "SF Pro Text";
const SF_DISPLAY: &str = "SF Pro Display";
const SF_PRO: &str = "SF Pro";

/// Cached availability of Apple's SF Pro families in the loaded fontdb.
/// Checked once so `SF-Pro.ttf` (`"SF Pro"`) is used when the static Text or
/// Display families are absent.
fn installed_sf_families() -> (bool, bool, bool) {
    static INSTALLED: OnceLock<(bool, bool, bool)> = OnceLock::new();
    *INSTALLED.get_or_init(|| {
        let Ok(fs) = cosmic::iced::advanced::graphics::text::font_system().read() else {
            return (false, false, false);
        };
        let (mut text, mut display, mut pro) = (false, false, false);
        for face in fs.db().faces() {
            for (name, _) in &face.families {
                if name == SF_TEXT {
                    text = true;
                } else if name == SF_DISPLAY {
                    display = true;
                } else if name == SF_PRO {
                    pro = true;
                }
            }
        }
        (text, display, pro)
    })
}

fn resolve_family(size: f32, has_text: bool, has_display: bool, has_pro: bool) -> &'static str {
    if size >= DISPLAY_FROM {
        if has_display {
            SF_DISPLAY
        } else if has_pro {
            SF_PRO
        } else if has_text {
            SF_TEXT
        } else {
            SF_DISPLAY
        }
    } else if has_text {
        SF_TEXT
    } else if has_pro {
        SF_PRO
    } else if has_display {
        SF_DISPLAY
    } else {
        SF_TEXT
    }
}

/// An SF Symbol: one character of SF Pro's private use area.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Symbol(char);

impl Symbol {
    pub const fn char(self) -> char {
        self.0
    }

    /// The symbol by its SF Symbols name (`"gearshape.fill"`), if mapped.
    pub fn named(name: &str) -> Option<Symbol> {
        sym::ALL.binary_search_by(|(n, _)| (*n).cmp(name)).ok().map(|i| sym::ALL[i].1)
    }
}

/// AppKit's image scales over the text's size. The font's own small and
/// large variants are out of reach (only CoreText selects them), so the
/// medium glyph is scaled: a large one strokes a little heavier than the
/// Mac's (a weight lighter evens it out).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Scale {
    Small,
    #[default]
    Medium,
    Large,
}

impl Scale {
    pub fn factor(self) -> f32 {
        match self {
            Scale::Small => 0.78,
            Scale::Medium => 1.0,
            Scale::Large => 1.29,
        }
    }
}

/// SF Pro at `size` (logical) and `weight`: Text under 20, Display from 20.
pub fn font(size: f32, weight: Weight) -> Font {
    let (has_text, has_display, has_pro) = installed_sf_families();
    let family = resolve_family(size, has_text, has_display, has_pro);
    Font { family: Family::Name(family), weight, ..Font::DEFAULT }
}

/// The symbol at the size and weight of the text beside it (a Headline's
/// symbol is semibold, a Body's regular).
pub fn symbol<'a>(s: Symbol, size: f32, weight: Weight) -> Text<'a, cosmic::Theme, cosmic::Renderer> {
    scaled(s, size, weight, Scale::Medium)
}

/// Map an SF Symbol name to a crisp standard Unicode fallback glyph supported
/// by common Linux UI fonts (Inter, Adwaita Sans, DejaVu Sans).
pub fn fallback_glyph_for_name(name: &str) -> &'static str {
    match name {
        "a" => "A",
        "checkmark" => "✓",
        "chevron.down" => "⌄",
        "chevron.up" => "⌃",
        "chevron.left" => "‹",
        "chevron.right" => "›",
        "pin" | "pin.fill" => "◆",
        "pin.slash" => "◇",
        "plus" | "folder.badge.plus" | "plus.square.on.square" => "+",
        "plus.forwardslash.minus" => "±",
        "minus" => "−",
        "percent" => "%",
        "xmark" => "×",
        "xmark.circle.fill" | "xmark.octagon" => "⊗",
        "ellipsis" => "…",
        "magnifyingglass" | "magnifyingglass.circle" => "○",
        "magnifyingglass.circle.fill" => "●",
        "plus.magnifyingglass" => "⊕",
        "minus.magnifyingglass" => "⊖",
        "arrow.up" => "↑",
        "arrow.down" | "arrow.down.circle" | "square.and.arrow.down" | "square.and.arrow.down.on.square" => "↓",
        "arrow.left" | "arrow.uturn.left" => "←",
        "arrow.right" | "arrowshape.turn.up.right" => "→",
        "arrow.up.arrow.down" => "↕",
        "arrow.clockwise" | "rotate.right" | "repeat" | "repeat.1" => "↻",
        "arrow.counterclockwise" | "rotate.left" | "clock.arrow.circlepath" => "↺",
        "arrow.up.right.square" | "square.and.arrow.up" => "↗",
        "arrow.up.left.and.arrow.down.right" => "↔",
        "arrow.down.right.and.arrow.up.left" => "↙",
        "shuffle" | "switch.2" => "↔",
        "play" | "play.fill" => "▶",
        "pause" | "pause.fill" => "‖",
        "stop.fill" => "■",
        "backward.fill" => "◀",
        "forward.fill" => "▶",
        "backward.end.fill" => "⇤",
        "forward.end.fill" => "⇥",
        "star" => "☆",
        "star.fill" => "★",
        "heart" => "♡",
        "heart.fill" => "♥",
        "house" | "house.fill" => "⌂",
        "gearshape" | "gearshape.fill" => "⚙",
        "sun.max" | "sun.max.fill" => "☀",
        "sun.min" => "☼",
        "moon" | "moon.fill" => "☾",
        "circle.lefthalf.filled" | "gauge.with.dots.needle.67percent" => "◐",
        "speaker.wave.3" | "speaker.wave.3.fill" | "speaker.wave.2" | "speaker.wave.2.fill"
        | "speaker.wave.1" | "speaker.wave.1.fill" | "speaker.fill" | "airpods" | "airpodspro" => "♪",
        "speaker.slash" | "speaker.slash.fill" | "bell.slash" | "bolt.slash.fill" | "wifi.slash" => "⊘",
        "music.note" | "music.note.list" => "♫",
        "info.circle" => "ℹ",
        "questionmark.circle" => "?",
        "exclamationmark.triangle" => "⚠",
        "clock" | "clock.fill" => "◷",
        "trash" | "trash.fill" | "trash.slash" | "delete.left" => "⌫",
        "eject" | "eject.fill" => "⏏",
        "pencil" | "square.and.pencil" | "pencil.tip.crop.circle" | "eyedropper" => "✎",
        "eye" => "◉",
        "link" => "∞",
        "envelope" => "✉",
        "divide" => "÷",
        "multiply" => "×",
        "equal" => "=",
        "square.grid.2x2" | "paintpalette" => "❖",
        "rectangle.grid.1x2" | "rectangle.stack" | "menubar.dock.rectangle" | "dock.rectangle"
        | "rectangle.split.3x1" => "▤",
        "sidebar.left" => "◧",
        "sidebar.right" => "◨",
        "slider.horizontal.3" | "list.bullet" | "line.3.horizontal" | "captions.bubble" => "≡",
        "greaterthan.square" => ">_",
        "folder" | "archivebox" | "folder.badge.gearshape" | "folder.badge.person.crop"
        | "folder.badge.questionmark" => "▷",
        "folder.fill" => "▶",
        "doc" | "doc.fill" | "doc.text" | "doc.on.doc" | "doc.on.clipboard" | "doc.append"
        | "arrow.down.doc" => "▢",
        "photo" | "photo.on.rectangle" | "film" | "film.fill" | "camera" => "▣",
        "wifi" | "wifi.exclamationmark" | "network" => "◈",
        "icloud" => "☁",
        "bell" | "bell.badge" | "bell.badge.fill" => "●",
        "lock" | "lock.fill" | "lock.shield" | "network.badge.shield.half.filled" | "tag" => "◆",
        "leaf" | "tortoise" => "◇",
        "person.crop.circle" => "○",
        "person.crop.circle.fill" => "●",
        "battery.100percent" | "battery.75percent" | "battery.50percent" | "battery.25percent"
        | "battery.0percent" => "▮",
        "battery.100percent.bolt" | "hare" | "bolt" | "bolt.fill" => "⚡",
        "keyboard" | "computermouse" | "computermouse.fill" => "⌨",
        "desktopcomputer" | "display" | "laptopcomputer" | "iphone" | "iphone.homebutton" | "ipad"
        | "ipad.homebutton" | "laptopcomputer.and.iphone" | "printer" => "▭",
        "cpu" | "cpu.fill" | "memorychip" | "memorychip.fill" | "server.rack" | "app" => "■",
        "externaldrive" | "externaldrive.fill" => "⛁",
        _ => "•",
    }
}

/// Crisp standard Unicode fallback when Apple's proprietary SF Pro font is
/// not installed (clean Linux installs without SF Pro would otherwise render
/// Plane-16 Private Use Area codepoints as missing-glyph tofu boxes).
pub fn fallback_glyph(s: Symbol) -> &'static str {
    let name = sym::ALL.iter().find_map(|&(n, sym)| (sym == s).then_some(n)).unwrap_or("");
    fallback_glyph_for_name(name)
}

/// As [`symbol`], at one of the image scales.
pub fn scaled<'a>(s: Symbol, size: f32, weight: Weight, scale: Scale) -> Text<'a, cosmic::Theme, cosmic::Renderer> {
    let size = size * scale.factor();
    let (has_text, has_display, has_pro) = installed_sf_families();
    if has_text || has_display || has_pro {
        Text::new(s.char().to_string()).size(size).font(font(size, weight))
    } else {
        Text::new(fallback_glyph(s))
            .size(size)
            .font(Font { weight, ..Font::DEFAULT })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_the_map() {
        let map: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../data/sf-symbols.json")).unwrap();
        assert_eq!(sym::ALL.len(), map.len());
        // Sorted and without repeats: `named` searches it.
        assert!(sym::ALL.windows(2).all(|w| w[0].0 < w[1].0));
        for (name, v) in &map {
            let cp = u32::from_str_radix(v["codepoint"].as_str().unwrap().trim_start_matches("U+"), 16).unwrap();
            let s = Symbol::named(name).unwrap_or_else(|| panic!("{name} missing"));
            assert_eq!(s.char() as u32, cp, "{name}");
            assert_eq!(v["char"].as_str().unwrap().chars().next(), Some(s.char()), "{name}");
            // In SF Pro's private use area (planes 15-16).
            assert!(cp >= 0x10_0000, "{name}");
        }
        assert_eq!(Symbol::named("gearshape"), Some(sym::GEARSHAPE));
        assert_eq!(Symbol::named("bluetooth"), None);
    }

    #[test]
    fn fallback_glyph_never_returns_pua() {
        assert_eq!(fallback_glyph(sym::CHECKMARK), "✓");
        assert_eq!(fallback_glyph(sym::CHEVRON_DOWN), "⌄");
        assert_eq!(fallback_glyph(sym::CHEVRON_UP), "⌃");
        assert_eq!(fallback_glyph(sym::XMARK), "×");
        assert_eq!(fallback_glyph(sym::ELLIPSIS), "…");
        assert_eq!(fallback_glyph(sym::MAGNIFYINGGLASS), "○");
        assert_eq!(fallback_glyph(sym::LINK), "∞");
        assert_eq!(fallback_glyph(sym::GEARSHAPE), "⚙");
        assert_eq!(fallback_glyph_for_name("pin"), "◆");
        assert_eq!(fallback_glyph_for_name("pin.fill"), "◆");
        assert_eq!(fallback_glyph_for_name("pin.slash"), "◇");

        // Codepoints known to be missing in Inter/Adwaita/DejaVu or too tiny at 8.5 px.
        const AVOID: &[char] = &['\u{2315}', '\u{2922}', '\u{2921}', '\u{26D3}', '\u{25BE}', '\u{25B4}', '·'];
        for &(name, sym_val) in sym::ALL {
            let g = fallback_glyph(sym_val);
            assert!(!g.is_empty(), "{name} returned empty fallback");
            assert_ne!(g, "•", "{name} fell through to generic bullet");
            assert!(
                g.chars().all(|c| (c as u32) < 0xE000 || (c as u32) > 0x10_FFFF),
                "{name} fallback must not be a private-use codepoint: {g:?}"
            );
            assert!(
                g.chars().all(|c| !AVOID.contains(&c)),
                "{name} fallback uses avoided glyph: {g:?}"
            );
        }
    }

    #[test]
    fn text_up_to_20_then_display() {
        assert_eq!(resolve_family(13.0, true, true, true), SF_TEXT);
        assert_eq!(resolve_family(20.0, true, true, true), SF_DISPLAY);
        assert_eq!(resolve_family(13.0, false, false, true), SF_PRO);
        assert_eq!(resolve_family(20.0, false, false, true), SF_PRO);
        assert_eq!(resolve_family(20.0, true, false, false), SF_TEXT);
        assert_eq!(resolve_family(13.0, false, true, false), SF_DISPLAY);
        assert_eq!(resolve_family(13.0, false, false, false), SF_TEXT);
        assert_eq!(resolve_family(20.0, false, false, false), SF_DISPLAY);
        assert_eq!(font(13.0, Weight::Semibold).weight, Weight::Semibold);
        assert!((Scale::Small.factor() * 13.0 - 10.14).abs() < 1e-3 && Scale::Large.factor() > 1.0);
    }

    #[test]
    fn symbol_and_missing_pua_never_scan_system_fonts() {
        use cosmic::iced::advanced::graphics::text::{self, cosmic_text};

        let mut fs = cosmic_text::FontSystem::new();
        if fs.db().is_empty() {
            return;
        }
        let attrs = text::to_attributes(font(13.0, Weight::Medium));

        let mut buf = cosmic_text::Buffer::new(&mut fs, cosmic_text::Metrics::new(13.0, 16.0));
        let text_sym = sym::CHEVRON_DOWN.char().to_string();
        buf.set_text(&text_sym, &attrs, cosmic_text::Shaping::Advanced, None);
        buf.shape_until_scroll(&mut fs, false);
        let after_table = fs.loaded_font_count();
        assert!(
            after_table <= 1,
            "shaping a table SF Symbol opened {after_table} fonts instead of <= 1"
        );

        let (has_text, has_display, has_pro) = installed_sf_families();
        if has_text || has_display || has_pro {
            let g = buf
                .layout_runs()
                .flat_map(|r| r.glyphs.iter())
                .next()
                .expect("expected 1 shaped glyph");
            assert_ne!(g.glyph_id, 0, "SF Symbol must resolve when SF Pro is installed");
            let face = fs.db().face(g.font_id).expect("resolved face in db");
            assert!(
                face.families.iter().any(|(n, _)| n.starts_with("SF Pro")),
                "SF Symbol must come from SF Pro, got {:?}",
                face.families
            );
        }

        // Unmapped private-use codepoint must never trigger a full system scan.
        let mut buf_missing = cosmic_text::Buffer::new(&mut fs, cosmic_text::Metrics::new(13.0, 16.0));
        buf_missing.set_text("\u{10FF00}", &attrs, cosmic_text::Shaping::Advanced, None);
        buf_missing.shape_until_scroll(&mut fs, false);
        assert!(
            fs.loaded_font_count() <= 1,
            "missing PUA codepoint opened {} fonts instead of <= 1",
            fs.loaded_font_count()
        );
    }

    /// Minimal valid TrueType font in memory with a format-12 `cmap` mapping
    /// `codepoints` to glyph ID 1 (supports BMP + Plane 15/16 PUA).
    fn make_test_ttf(family: &str, weight: u16, is_mono: bool, codepoints: &[u32]) -> Vec<u8> {
        fn pad4(v: &mut Vec<u8>) {
            while v.len() % 4 != 0 {
                v.push(0);
            }
        }
        fn checksum(data: &[u8]) -> u32 {
            let mut sum = 0u32;
            for chunk in data.chunks(4) {
                let mut b = [0u8; 4];
                b[..chunk.len()].copy_from_slice(chunk);
                sum = sum.wrapping_add(u32::from_be_bytes(b));
            }
            sum
        }

        let mut sorted_cps = codepoints.to_vec();
        sorted_cps.sort_unstable();
        sorted_cps.dedup();
        let mut cmap = Vec::new();
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&1u16.to_be_bytes());
        cmap.extend_from_slice(&3u16.to_be_bytes()); // platform Windows
        cmap.extend_from_slice(&10u16.to_be_bytes()); // Unicode full
        cmap.extend_from_slice(&12u32.to_be_bytes());
        let sub_len = 16u32 + (sorted_cps.len() as u32) * 12;
        cmap.extend_from_slice(&12u16.to_be_bytes()); // format 12
        cmap.extend_from_slice(&0u16.to_be_bytes());
        cmap.extend_from_slice(&sub_len.to_be_bytes());
        cmap.extend_from_slice(&0u32.to_be_bytes());
        cmap.extend_from_slice(&(sorted_cps.len() as u32).to_be_bytes());
        for cp in sorted_cps {
            cmap.extend_from_slice(&cp.to_be_bytes());
            cmap.extend_from_slice(&cp.to_be_bytes());
            cmap.extend_from_slice(&1u32.to_be_bytes());
        }

        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        head[40..42].copy_from_slice(&500i16.to_be_bytes());
        head[42..44].copy_from_slice(&800i16.to_be_bytes());
        head[50..52].copy_from_slice(&0i16.to_be_bytes());

        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[10..12].copy_from_slice(&500u16.to_be_bytes());
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());

        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());

        let mut hmtx = Vec::new();
        for _ in 0..2 {
            hmtx.extend_from_slice(&500u16.to_be_bytes());
            hmtx.extend_from_slice(&0i16.to_be_bytes());
        }
        let loca = vec![0u8; 6];
        let glyf = vec![0u8; 4];

        let mut os2 = vec![0u8; 96];
        os2[0..2].copy_from_slice(&4u16.to_be_bytes());
        os2[2..4].copy_from_slice(&500i16.to_be_bytes());
        os2[4..6].copy_from_slice(&weight.to_be_bytes());
        os2[6..8].copy_from_slice(&5u16.to_be_bytes());
        os2[62..64].copy_from_slice(&0x0040u16.to_be_bytes());
        os2[64..66].copy_from_slice(&0x0020u16.to_be_bytes());
        os2[66..68].copy_from_slice(&0xFFFFu16.to_be_bytes());
        os2[68..70].copy_from_slice(&800i16.to_be_bytes());
        os2[70..72].copy_from_slice(&(-200i16).to_be_bytes());
        os2[74..76].copy_from_slice(&800u16.to_be_bytes());
        os2[76..78].copy_from_slice(&200u16.to_be_bytes());
        os2[86..88].copy_from_slice(&500i16.to_be_bytes());
        os2[88..90].copy_from_slice(&700i16.to_be_bytes());

        let mut post = vec![0u8; 32];
        post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());
        post[12..16].copy_from_slice(&(if is_mono { 1u32 } else { 0u32 }).to_be_bytes());

        let ps = family.replace(' ', "");
        let records: &[(u16, &str)] = &[(1, family), (2, "Regular"), (4, family), (6, &ps)];
        let mut strings = Vec::new();
        let mut name = Vec::new();
        name.extend_from_slice(&0u16.to_be_bytes());
        name.extend_from_slice(&(records.len() as u16).to_be_bytes());
        let str_off = 6u16 + (records.len() as u16) * 12;
        name.extend_from_slice(&str_off.to_be_bytes());
        for &(name_id, text) in records {
            let off = strings.len() as u16;
            for u in text.encode_utf16() {
                strings.extend_from_slice(&u.to_be_bytes());
            }
            let len = (strings.len() as u16) - off;
            name.extend_from_slice(&3u16.to_be_bytes());
            name.extend_from_slice(&1u16.to_be_bytes());
            name.extend_from_slice(&0x0409u16.to_be_bytes());
            name.extend_from_slice(&name_id.to_be_bytes());
            name.extend_from_slice(&len.to_be_bytes());
            name.extend_from_slice(&off.to_be_bytes());
        }
        name.extend_from_slice(&strings);

        let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
            (*b"OS/2", os2),
            (*b"cmap", cmap),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
            (*b"name", name),
            (*b"post", post),
        ];
        tables.sort_by_key(|(tag, _)| *tag);

        let num_tables = tables.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&128u16.to_be_bytes());
        out.extend_from_slice(&3u16.to_be_bytes());
        out.extend_from_slice(&((num_tables * 16).saturating_sub(128)).to_be_bytes());

        let mut offset = 12 + tables.len() * 16;
        let mut body = Vec::new();
        for (tag, mut data) in tables {
            let len = data.len() as u32;
            pad4(&mut data);
            let csum = checksum(&data);
            out.extend_from_slice(&tag);
            out.extend_from_slice(&csum.to_be_bytes());
            out.extend_from_slice(&(offset as u32).to_be_bytes());
            out.extend_from_slice(&len.to_be_bytes());
            offset += data.len();
            body.extend_from_slice(&data);
        }
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn hermetic_font_fallback_pua_static_weight_and_monospace() {
        use std::sync::Arc;
        use cosmic::iced::advanced::graphics::text::cosmic_text::{
            Attrs, Buffer, Family as CtFamily, FontSystem, Metrics, Shaping, fontdb,
        };

        let load = |db: &mut fontdb::Database, bytes: Vec<u8>| {
            db.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
        };
        let shape = |fs: &mut FontSystem, text: &str, attrs: &Attrs<'_>| -> Vec<(fontdb::ID, u16)> {
            let mut buf = Buffer::new(fs, Metrics::new(14.0, 18.0));
            buf.set_text(text, attrs, Shaping::Advanced, None);
            buf.shape_until_scroll(fs, false);
            buf.layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| (g.font_id, g.glyph_id)))
                .collect()
        };

        // 1) Mapped table symbol resolves in SF Pro Text opening 1 font; missing PUA opens 0 extra;
        //    absent SF Pro family opens <= 1 fallback font and never scans decoys.
        let mut db = fontdb::Database::new();
        let chevron = sym::CHEVRON_DOWN.char() as u32;
        load(&mut db, make_test_ttf(SF_TEXT, 500, false, &[chevron, 0x0041, 0x2026]));
        load(&mut db, make_test_ttf("Noto Sans", 400, false, &[0x0041, 0x2026]));
        for i in 0..30 {
            load(&mut db, make_test_ttf(&format!("Decoy {i}"), 500, false, &[0x0041]));
        }
        let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);

        let attrs = Attrs::new()
            .family(CtFamily::Name(SF_TEXT))
            .weight(fontdb::Weight(500));
        let g_ok = shape(&mut fs, &sym::CHEVRON_DOWN.char().to_string(), &attrs);
        assert_eq!(g_ok.len(), 1);
        assert_ne!(g_ok[0].1, 0, "mapped table symbol must produce a real glyph");
        assert_eq!(fs.loaded_font_count(), 1, "must open only SF Pro Text");

        let g_miss = shape(&mut fs, "\u{10FF00}", &attrs);
        assert_eq!(g_miss.len(), 1);
        assert_eq!(g_miss[0].1, 0);
        assert_eq!(fs.loaded_font_count(), 1, "missing PUA must not open fallback fonts");

        let attrs_absent = Attrs::new()
            .family(CtFamily::Name("Missing SF Pro"))
            .weight(fontdb::Weight(500));
        let g_absent = shape(&mut fs, &sym::CHEVRON_DOWN.char().to_string(), &attrs_absent);
        assert_eq!(g_absent.len(), 1);
        assert_eq!(g_absent[0].1, 0);
        assert!(
            fs.loaded_font_count() <= 2,
            "absent SF Pro family must not scan decoys, opened {}",
            fs.loaded_font_count()
        );

        // 2) Two-pass + emoji-first fallback:
        //    - At weight 500, exact-weight `Noto Sans Mono` (500) wins over
        //      static weight-400 `DejaVu Sans`.
        //    - At weight 500/600, `Noto Color Emoji` (400) wins over relaxed
        //      `DejaVu Sans` (400) so emojis stay color.
        //    - Missing glyph `U+2726` resolves from static weight-400
        //      `DejaVu Sans` at weight 600 without scanning weight-600 decoys.
        let mut db2 = fontdb::Database::new();
        load(&mut db2, make_test_ttf(SF_TEXT, 500, false, &[0x0041, 0x2026]));
        load(&mut db2, make_test_ttf(SF_TEXT, 600, false, &[0x0041, 0x2026]));
        load(&mut db2, make_test_ttf("Noto Sans Mono", 500, true, &[0x0041, 0x2026, 0x2500]));
        load(&mut db2, make_test_ttf("Noto Color Emoji", 400, false, &[0x1F600]));
        load(&mut db2, make_test_ttf("DejaVu Sans", 400, false, &[0x0041, 0x2026, 0x2500, 0x2726, 0x1F600]));
        for i in 0..30 {
            load(&mut db2, make_test_ttf(&format!("Decoy Semi {i}"), 600, false, &[0x0041]));
        }
        let mut fs2 = FontSystem::new_with_locale_and_db("en-US".into(), db2);

        let attrs_med = Attrs::new()
            .family(CtFamily::Name(SF_TEXT))
            .weight(fontdb::Weight(500));
        let g_box = shape(&mut fs2, "A\u{2500}", &attrs_med);
        assert_eq!(g_box.len(), 2);
        assert_ne!(g_box[1].1, 0);
        let box_fam = &fs2.db().face(g_box[1].0).unwrap().families[0].0;
        assert_eq!(box_fam, "Noto Sans Mono", "exact weight-500 fallback must beat relaxed DejaVu Sans 400");

        let g_emoji = shape(&mut fs2, "\u{1F600}", &attrs_med);
        assert_eq!(g_emoji.len(), 1);
        assert_ne!(g_emoji[0].1, 0);
        let emoji_fam = &fs2.db().face(g_emoji[0].0).unwrap().families[0].0;
        assert_eq!(emoji_fam, "Noto Color Emoji", "emoji face must beat relaxed DejaVu Sans at weight 500");

        let attrs_semi = Attrs::new()
            .family(CtFamily::Name(SF_TEXT))
            .weight(fontdb::Weight(600));
        let g_semi = shape(&mut fs2, "A\u{2726}", &attrs_semi);
        assert_eq!(g_semi.len(), 2);
        assert_ne!(g_semi[1].1, 0, "U+2726 must resolve from static weight-400 DejaVu Sans");
        let semi_fam = &fs2.db().face(g_semi[1].0).unwrap().families[0].0;
        assert_eq!(semi_fam, "DejaVu Sans");
        assert!(
            fs2.loaded_font_count() <= 6,
            "must not scan weight-600 decoys, opened {}",
            fs2.loaded_font_count()
        );

        // 3) Family::Monospace without `monospace_fallback` opens only the default mono font.
        let mut db3 = fontdb::Database::new();
        load(&mut db3, make_test_ttf("Noto Sans Mono", 400, true, &[0x0041, 0x2026]));
        for i in 0..25 {
            load(&mut db3, make_test_ttf(&format!("Decoy Mono {i}"), 400, true, &[0x0041]));
        }
        db3.set_monospace_family("Noto Sans Mono");
        let mut fs3 = FontSystem::new_with_locale_and_db("en-US".into(), db3);
        let g_mono = shape(&mut fs3, "A", &Attrs::new().family(CtFamily::Monospace));
        assert_eq!(g_mono.len(), 1);
        assert_ne!(g_mono[0].1, 0);
        assert_eq!(
            fs3.loaded_font_count(),
            1,
            "Monospace shaping must not open every installed monospace font"
        );

        // 4) BMP PUA (U+E0B0, Powerline) and Plane 15 PUA (U+F0001, Nerd Font)
        //    absent from the requested font MUST still resolve from a symbols font,
        //    and subsequent lookups reuse the per-char cache without rescanning.
        let mut db4 = fontdb::Database::new();
        load(&mut db4, make_test_ttf("SF Mono", 400, true, &[0x0041, 0x2026]));
        for i in 0..5 {
            load(&mut db4, make_test_ttf(&format!("Decoy Pre {i}"), 400, false, &[0x0041]));
        }
        load(&mut db4, make_test_ttf("Symbols Nerd Font", 400, false, &[0xE0B0, 0xF0001]));
        // Added AFTER Symbols Nerd Font so the first scan does not open it.
        load(&mut db4, make_test_ttf("Other Mono", 400, true, &[0x0041, 0x2026]));
        for i in 0..10 {
            load(&mut db4, make_test_ttf(&format!("Decoy Post {i}"), 400, false, &[0x0041]));
        }
        let mut fs4 = FontSystem::new_with_locale_and_db("en-US".into(), db4);
        let attrs_sfm = Attrs::new().family(CtFamily::Name("SF Mono")).weight(fontdb::Weight(400));
        let g_nerd = shape(&mut fs4, "A\u{E0B0}\u{F0001}", &attrs_sfm);
        assert_eq!(g_nerd.len(), 3);
        assert_ne!(g_nerd[1].1, 0, "U+E0B0 Powerline icon must resolve via fallback");
        assert_ne!(g_nerd[2].1, 0, "U+F0001 Nerd Font icon must resolve via fallback");
        assert_eq!(
            fs4.db().face(g_nerd[1].0).unwrap().families[0].0,
            "Symbols Nerd Font"
        );
        assert_eq!(
            fs4.db().face(g_nerd[2].0).unwrap().families[0].0,
            "Symbols Nerd Font"
        );
        let after_first_nerd = fs4.loaded_font_count();
        // Second lookup from another primary font missing the icons hits the cache
        // and opens only that new primary font (zero rescan of post-symbols decoys).
        let attrs_other = Attrs::new().family(CtFamily::Name("Other Mono")).weight(fontdb::Weight(400));
        let g_nerd2 = shape(&mut fs4, "\u{E0B0}\u{F0001}", &attrs_other);
        assert_eq!(g_nerd2.len(), 2);
        assert_ne!(g_nerd2[0].1, 0);
        assert_ne!(g_nerd2[1].1, 0);
        assert_eq!(
            fs4.loaded_font_count(),
            after_first_nerd + 1,
            "cached BMP/Plane-15 PUA lookup must not open extra fonts"
        );
        // Unmapped BMP PUA caches negative result after first full scan.
        let g_unmapped = shape(&mut fs4, "\u{E888}", &attrs_sfm);
        assert_eq!(g_unmapped.len(), 1);
        assert_eq!(g_unmapped[0].1, 0);
        let after_unmapped = fs4.loaded_font_count();
        let g_unmapped2 = shape(&mut fs4, "\u{E888}", &attrs_other);
        assert_eq!(g_unmapped2.len(), 1);
        assert_eq!(g_unmapped2[0].1, 0);
        assert_eq!(fs4.loaded_font_count(), after_unmapped);
    }

    #[test]
    fn hermetic_monospace_lazy_fallback_terminal_glyphs() {
        use std::sync::Arc;
        use cosmic::iced::advanced::graphics::text::cosmic_text::{
            Attrs, Buffer, Family as CtFamily, FontSystem, Metrics, Shaping, fontdb,
        };

        let load = |db: &mut fontdb::Database, bytes: Vec<u8>| {
            db.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
        };
        let shape = |fs: &mut FontSystem, text: &str, attrs: &Attrs<'_>| -> Vec<(fontdb::ID, u16)> {
            let mut buf = Buffer::new(fs, Metrics::new(14.0, 18.0));
            buf.set_text(text, attrs, Shaping::Advanced, None);
            buf.shape_until_scroll(fs, false);
            buf.layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| (g.font_id, g.glyph_id)))
                .collect()
        };

        let mut db = fontdb::Database::new();
        load(&mut db, make_test_ttf("SF Mono", 400, true, &[0x0020, 0x0041, 0x2026, 0x2500]));
        load(&mut db, make_test_ttf("DejaVu Sans", 400, false, &[0x0020, 0x0041, 0x2726, 0x28FF, 0x1F600]));
        load(&mut db, make_test_ttf("DejaVu Sans Mono", 400, true, &[0x0020, 0x0041, 0x2726]));
        load(&mut db, make_test_ttf("Noto Sans CJK SC", 400, false, &[0x0020, 0x4E2D]));
        load(&mut db, make_test_ttf("Adwaita Mono", 400, true, &[0x0020, 0x28FF, 0xE0B0]));
        load(&mut db, make_test_ttf("FantasqueSansM Nerd Font", 400, true, &[0x0020, 0xF0001]));
        load(&mut db, make_test_ttf("Noto Color Emoji", 400, false, &[0x0020, 0x1F600, 0x1F680]));
        for i in 0..20 {
            load(&mut db, make_test_ttf(&format!("Decoy Mono {i}"), 400, true, &[0x0020, 0x0041]));
        }
        db.set_monospace_family("SF Mono");

        let mut fs = FontSystem::new_with_locale_and_db("en-US".into(), db);
        let mono = Attrs::new().family(CtFamily::Monospace);
        let fam = |fs: &FontSystem, id: fontdb::ID| -> String {
            fs.db().face(id).unwrap().families[0].0.clone()
        };

        // ASCII + box drawing: default mono only (1 font opened).
        let g = shape(&mut fs, "A\u{2500}", &mono);
        assert_eq!(g.len(), 2);
        assert_ne!(g[0].1, 0);
        assert_ne!(g[1].1, 0);
        assert_eq!(fam(&fs, g[0].0), "SF Mono");
        assert_eq!(fam(&fs, g[1].0), "SF Mono");
        assert_eq!(fs.loaded_font_count(), 1);

        // When `monospace_fallback` is active (e.g. unified workspace build),
        // `monospace_em_width()` still populates even without GPOS/GSUB tables.
        if let Some(em_w) = fs.get_font(g[0].0, fontdb::Weight(400)).unwrap().monospace_em_width() {
            assert!((em_w - 0.5).abs() < 1e-4, "expected 0.5 em width, got {em_w}");
        }

        // CJK resolves via script_fallback without scanning decoy monospace fonts.
        let g_cjk = shape(&mut fs, "\u{4E2D}", &mono);
        assert_eq!(g_cjk.len(), 1);
        assert_ne!(g_cjk[0].1, 0);
        assert_eq!(fam(&fs, g_cjk[0].0), "Noto Sans CJK SC");
        assert_eq!(fs.loaded_font_count(), 2);

        // Symbol resolves via monospace fallback before proportional DejaVu Sans.
        let g_sym = shape(&mut fs, "\u{2726}", &mono);
        assert_eq!(g_sym.len(), 1);
        assert_ne!(g_sym[0].1, 0);
        assert_eq!(fam(&fs, g_sym[0].0), "DejaVu Sans Mono");
        assert_eq!(fs.loaded_font_count(), 3);

        // Braille stays monospace (Adwaita Mono beats proportional DejaVu Sans) and stops lazily.
        let g_br = shape(&mut fs, "\u{28FF}", &mono);
        assert_eq!(g_br.len(), 1);
        assert_ne!(g_br[0].1, 0);
        assert_eq!(fam(&fs, g_br[0].0), "Adwaita Mono");

        // Powerline and Nerd Font resolve lazily from monospace fonts without opening decoys.
        let g_pl = shape(&mut fs, "\u{E0B0}", &mono);
        assert_eq!(g_pl.len(), 1);
        assert_ne!(g_pl[0].1, 0);
        assert_eq!(fam(&fs, g_pl[0].0), "Adwaita Mono");

        let g_nf = shape(&mut fs, "\u{F0001}", &mono);
        assert_eq!(g_nf.len(), 1);
        assert_ne!(g_nf[0].1, 0);
        assert_eq!(fam(&fs, g_nf[0].0), "FantasqueSansM Nerd Font");

        // All 20 decoy monospace fonts remain unopened across ASCII, box, CJK, symbol,
        // Braille, Powerline and Nerd Font lookups.
        assert!(
            fs.loaded_font_count() <= 5,
            "lazy monospace fallback must not open decoy fonts, opened {}",
            fs.loaded_font_count()
        );

        // Emoji resolves via color emoji face before proportional DejaVu Sans (even for U+1F600).
        let g_emo = shape(&mut fs, "\u{1F600}\u{1F680}", &mono);
        assert_eq!(g_emo.len(), 2);
        assert_ne!(g_emo[0].1, 0);
        assert_ne!(g_emo[1].1, 0);
        assert_eq!(fam(&fs, g_emo[0].0), "Noto Color Emoji");
        assert_eq!(fam(&fs, g_emo[1].0), "Noto Color Emoji");
    }
}
