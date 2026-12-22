// SPDX-License-Identifier: GPL-3.0-only

//! The layouts, as approved (F80): where each key is, in logical pixels from
//! the card's top-left corner, and what it does. Rounding to the pixels of
//! the screen is the drawing's.

use std::sync::OnceLock;

use cosmic::iced::{Point, Rectangle};

use crate::board::{KeyName, Modifier, Size};

/// What the keys show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Page {
    Letters,
    Symbols,
    MoreSymbols,
    Emoji,
}

/// The plate a key is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Letter,
    Function,
    /// The one in the accent's colour.
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Backspace,
    Shift,
    Caps,
    Enter,
    Tab,
    Emoji,
    Hide,
    Grow,
    Shrink,
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Does {
    /// Types its label, or its `shifted`.
    Type,
    Space,
    /// Taps a key that is no text.
    Tap(KeyName),
    Shift,
    Caps,
    Hold(Modifier),
    AltGr,
    Page(Page),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub at: Rectangle,
    pub kind: Kind,
    pub label: &'static str,
    /// What it types with Shift, shown over the label.
    pub shifted: Option<&'static str>,
    /// Both of its signs are dead keys.
    pub dead: bool,
    pub icon: Option<Icon>,
    pub does: Does,
}

impl Key {
    /// It acts when it goes down, and again while it is held: no other does.
    pub fn repeats(&self) -> bool {
        matches!(
            self.does,
            Does::Tap(KeyName::BackSpace | KeyName::Left | KeyName::Right | KeyName::Up | KeyName::Down)
        )
    }
}

/// Where the emoji are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub columns: usize,
    /// All of the grid that is seen.
    pub at: Rectangle,
    pub row: f32,
    /// A cell's height, of its row's.
    pub cell: f32,
    pub title: Point,
    /// The categories, along the bottom.
    pub tabs: Rectangle,
}

impl Grid {
    pub fn cell_width(&self) -> f32 {
        self.at.width / self.columns as f32
    }

    /// The cell of the `i`th emoji, scrolled by `scroll`.
    pub fn cell_at(&self, i: usize, scroll: f32) -> Rectangle {
        let width = self.cell_width();
        Rectangle {
            x: self.at.x + (i % self.columns) as f32 * width,
            y: self.at.y + (i / self.columns) as f32 * self.row - scroll,
            width,
            height: self.cell,
        }
    }

    /// The furthest `count` emoji scroll.
    pub fn most(&self, count: usize) -> f32 {
        (count.div_ceil(self.columns) as f32 * self.row - self.at.height).max(0.0)
    }

    pub fn tab_at(&self, i: usize) -> Rectangle {
        let width = self.tabs.width / TABS as f32;
        Rectangle { x: self.tabs.x + i as f32 * width, width, ..self.tabs }
    }
}

/// The recents and the nine categories.
pub const TABS: usize = 10;

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// The card's corners, and a key's.
    pub radius: f32,
    pub key_radius: f32,
    pub keys: Vec<Key>,
    pub grid: Option<Grid>,
    /// Puts the keyboard away.
    pub hide: Rectangle,
    /// From one size to the other.
    pub resize: Rectangle,
    /// The handle: the whole of the top but the two buttons.
    pub handle: Rectangle,
    /// Half the space between keys: a key takes what is touched up to there.
    pub gap: (f32, f32),
    /// The height of a key of one row.
    pub key_height: f32,
}

impl Layout {
    /// Where a key at `at` is drawn, in whole physical pixels of the card at
    /// `scale`: as wide as its edges fall, and every row as tall.
    pub fn on_grid(&self, at: Rectangle, scale: f32) -> Rectangle {
        let p = |v: f32| (v * scale).round_ties_even();
        let (x, y) = (p(at.x), p(at.y));
        let bottom = p(at.y + at.height - self.key_height) + p(self.key_height);
        Rectangle { x, y, width: p(at.x + at.width) - x, height: bottom - y }
    }
}

/// The two buttons on the top, and the handle's own height.
const BUTTON: f32 = 28.0;
const HANDLE: f32 = 38.0;

/// The accents of a key held. The first is right over the finger.
pub fn accents(label: &str) -> Option<&'static [&'static str]> {
    Some(match label {
        "a" => &["á", "à", "â", "ã", "ä", "å", "ª"],
        "e" => &["é", "è", "ê", "ë"],
        "i" => &["í", "ì", "î", "ï"],
        "o" => &["ó", "ò", "ô", "õ", "ö", "º"],
        "u" => &["ú", "ù", "û", "ü"],
        "c" => &["ç", "ć"],
        "n" => &["ñ", "ń"],
        "s" => &["ß", "š"],
        "ç" => &["ç", "c"],
        _ => return None,
    })
}

/// One accent's cell in the popover, and the room around them.
pub const ACCENT: f32 = 40.0;
pub const POPOVER_PAD: f32 = 5.0;
pub const POPOVER_HEIGHT: f32 = 56.0;
/// How far over its key the popover is.
pub const POPOVER_GAP: f32 = 7.0;

/// Where the popover of `key` is: over it, its first accent over the key's
/// middle, never past the sides of the card. It may come out of the top.
pub fn popover(layout: &Layout, key: &Key, accents: usize) -> Rectangle {
    let width = accents as f32 * ACCENT + 2.0 * POPOVER_PAD;
    let x = key.at.x + key.at.width / 2.0 - ACCENT / 2.0 - POPOVER_PAD;
    Rectangle {
        x: x.max(4.0).min(layout.width - width - 4.0),
        y: key.at.y - POPOVER_HEIGHT - POPOVER_GAP,
        width,
        height: POPOVER_HEIGHT,
    }
}

/// The furthest over the card a popover reaches.
pub const POPOVER_OUT: f32 = POPOVER_HEIGHT + POPOVER_GAP - 40.0;

/// The words on the keyboard, in the layout's language.
pub const FREQUENT: &str = "Usados com frequência";
pub const NO_RECENTS: &str = "Nenhum emoji usado ainda";
pub const CATEGORIES: [&str; 9] = [
    "Rostos e emoções",
    "Pessoas e corpo",
    "Animais e natureza",
    "Comida e bebida",
    "Viagens e lugares",
    "Atividades",
    "Objetos",
    "Símbolos",
    "Bandeiras",
];

/// How a size is laid out: units of a key's width along a row.
struct Metrics {
    width: f32,
    side: f32,
    top: f32,
    key: f32,
    row_gap: f32,
    unit: f32,
    gap: f32,
    key_radius: f32,
    radius: f32,
    bottom: f32,
}

const COMPACT: Metrics = Metrics {
    width: 426.0,
    side: 10.0,
    top: 40.0,
    key: 43.0,
    row_gap: 8.0,
    unit: 35.2,
    gap: 6.0,
    key_radius: 10.0,
    radius: 30.0,
    bottom: 11.0,
};

const EXPANDED: Metrics = Metrics {
    width: 868.0,
    side: 12.0,
    top: 42.0,
    key: 44.0,
    row_gap: 7.0,
    unit: 49.6,
    gap: 6.67,
    key_radius: 11.0,
    radius: 32.0,
    bottom: 13.0,
};

/// A key before it is placed, as wide as so many units; None, a space.
type Cap = (f32, Option<Key>);

fn cap(units: f32, label: &'static str, kind: Kind, does: Does) -> Cap {
    let at = Rectangle::default();
    (units, Some(Key { at, kind, label, shifted: None, dead: false, icon: None, does }))
}

fn typed(label: &'static str) -> Cap {
    cap(1.0, label, Kind::Letter, Does::Type)
}

fn icon(units: f32, icon: Icon, does: Does) -> Cap {
    let (units, key) = cap(units, "", Kind::Function, does);
    (units, key.map(|k| Key { icon: Some(icon), ..k }))
}

fn two(units: f32, shifted: &'static str, label: &'static str) -> Cap {
    let (_, key) = typed(label);
    (units, key.map(|k| Key { shifted: Some(shifted), ..k }))
}

fn dead(shifted: &'static str, label: &'static str) -> Cap {
    let (units, key) = two(1.0, shifted, label);
    (units, key.map(|k| Key { dead: true, ..k }))
}

fn enter(units: f32) -> Cap {
    let (units, key) = icon(units, Icon::Enter, Does::Tap(KeyName::Return));
    (units, key.map(|k| Key { kind: Kind::Action, ..k }))
}

const SPACE: Cap = (0.15, None);

fn letters(s: &'static str) -> impl Iterator<Item = Cap> {
    s.char_indices().map(move |(i, c)| typed(&s[i..i + c.len_utf8()]))
}

fn backspace(units: f32) -> Cap {
    icon(units, Icon::Backspace, Does::Tap(KeyName::BackSpace))
}

/// The compact's last row.
fn compact_end(page: &'static str, to: Page) -> Vec<Cap> {
    vec![
        cap(1.35, page, Kind::Function, Does::Page(to)),
        icon(1.15, Icon::Emoji, Does::Page(Page::Emoji)),
        cap(5.0, "Português", Kind::Letter, Does::Space),
        typed("."),
        enter(1.5),
    ]
}

/// The compact's third row of symbols.
fn compact_marks(page: &'static str, to: Page) -> Vec<Cap> {
    let mut row = vec![cap(1.35, page, Kind::Function, Does::Page(to)), SPACE];
    row.extend(letters(".,?!'").map(|(_, key)| (1.4, key)));
    row.extend([SPACE, backspace(1.35)]);
    row
}

fn compact(page: Page) -> Vec<Vec<Cap>> {
    match page {
        Page::Letters | Page::Emoji => {
            let mut third = vec![icon(1.35, Icon::Shift, Does::Shift), SPACE];
            third.extend(letters("zxcvbnm"));
            third.extend([SPACE, backspace(1.35)]);
            vec![
                letters("qwertyuiop").collect(),
                letters("asdfghjklç").collect(),
                third,
                compact_end("123", Page::Symbols),
            ]
        }
        Page::Symbols => vec![
            letters("1234567890").collect(),
            ["-", "/", ":", ";", "(", ")", "R$", "&", "@", "\""].map(typed).into(),
            compact_marks("#+=", Page::MoreSymbols),
            compact_end("ABC", Page::Letters),
        ],
        Page::MoreSymbols => vec![
            letters("[]{}#%^*+=").collect(),
            letters("_\\|~<>€£§°").collect(),
            compact_marks("123", Page::Symbols),
            compact_end("ABC", Page::Letters),
        ],
    }
}

fn expanded() -> Vec<Vec<Cap>> {
    let mut numbers = vec![two(1.0, "\"", "'")];
    numbers.extend(
        ["!", "@", "#", "$", "%", "¨", "&", "*", "(", ")", "_", "+"]
            .into_iter()
            .zip(["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "="])
            .map(|(shifted, label)| two(1.0, shifted, label)),
    );
    numbers.push(backspace(2.0));
    let mut first = vec![icon(1.5, Icon::Tab, Does::Tap(KeyName::Tab))];
    first.extend(letters("qwertyuiop"));
    first.extend([dead("`", "´"), two(1.25, "{", "["), enter(1.25)]);
    let mut second = vec![icon(1.75, Icon::Caps, Does::Caps)];
    second.extend(letters("asdfghjklç"));
    second.extend([dead("^", "~"), two(1.0, "}", "]")]);
    let mut third = vec![icon(1.25, Icon::Shift, Does::Shift), two(1.0, "|", "\\")];
    third.extend(letters("zxcvbnm"));
    third.extend([two(1.0, "<", ","), two(1.0, ">", "."), two(1.0, ":", ";"), two(1.0, "?", "/")]);
    third.push(icon(1.75, Icon::Shift, Does::Shift));
    let hold = |label, m| cap(1.25, label, Kind::Function, Does::Hold(m));
    let last = vec![
        hold("ctrl", Modifier::Ctrl),
        hold("super", Modifier::Super),
        hold("alt", Modifier::Alt),
        icon(1.25, Icon::Emoji, Does::Page(Page::Emoji)),
        cap(4.75, "Português (Brasil)", Kind::Letter, Does::Space),
        cap(1.25, "alt gr", Kind::Function, Does::AltGr),
        icon(1.0, Icon::Left, Does::Tap(KeyName::Left)),
        icon(1.0, Icon::Up, Does::Tap(KeyName::Up)),
        icon(1.0, Icon::Down, Does::Tap(KeyName::Down)),
        icon(1.0, Icon::Right, Does::Tap(KeyName::Right)),
    ];
    vec![numbers, first, second, third, last]
}

fn build(size: Size, page: Page) -> Layout {
    let (m, rows, emoji, columns, row_height, tabs) = match size {
        Size::Compact => (
            COMPACT,
            compact(page),
            vec![
                cap(1.35, "ABC", Kind::Function, Does::Page(Page::Letters)),
                (7.3, None),
                backspace(1.35),
            ],
            8,
            43.0,
            68.0,
        ),
        Size::Expanded => (
            EXPANDED,
            expanded(),
            vec![
                cap(1.5, "ABC", Kind::Function, Does::Page(Page::Letters)),
                (12.0, None),
                backspace(1.5),
            ],
            15,
            46.0,
            150.0,
        ),
    };
    let count = rows.len();
    let y = |row: usize| m.top + row as f32 * (m.key + m.row_gap);
    let rows: Vec<(usize, Vec<Cap>)> = if page == Page::Emoji {
        vec![(count - 1, emoji)]
    } else {
        rows.into_iter().enumerate().collect()
    };
    let mut keys = Vec::new();
    for (j, row) in rows {
        let mut units = 0.0;
        for (wide, key) in row {
            if let Some(mut key) = key {
                key.at = Rectangle {
                    x: m.side + units * (m.unit + m.gap),
                    y: y(j),
                    width: wide * (m.unit + m.gap) - m.gap,
                    height: m.key,
                };
                if size == Size::Expanded && key.kind == Kind::Action {
                    // ABNT2's Enter: two rows.
                    key.at.height = y(j + 1) + m.key - key.at.y;
                }
                keys.push(key);
            }
            units += wide;
        }
    }
    let grid = (page == Page::Emoji).then(|| {
        let seen = if size == Size::Compact { 3.0 } else { 4.0 };
        Grid {
            columns,
            at: Rectangle { x: 10.0, y: 59.0, width: m.width - 20.0, height: seen * row_height },
            row: row_height,
            cell: 42.0,
            title: Point::new(14.0, 41.0),
            tabs: Rectangle { x: tabs, y: y(count - 1), width: m.width - 2.0 * tabs, height: m.key },
        }
    });
    let button = |x| Rectangle { x, y: 7.0, width: BUTTON, height: BUTTON };
    Layout {
        width: m.width,
        height: y(count) - m.row_gap + m.bottom,
        radius: m.radius,
        key_radius: m.key_radius,
        keys,
        grid,
        hide: button(m.side),
        resize: button(m.width - m.side - BUTTON),
        handle: Rectangle { x: 0.0, y: 0.0, width: m.width, height: HANDLE },
        gap: (m.gap / 2.0, m.row_gap / 2.0),
        key_height: m.key,
    }
}

/// The layout of `size` with `page` on it. The expanded one has all its
/// symbols on the keys: it has no page of them.
pub fn layout(size: Size, page: Page) -> &'static Layout {
    static ALL: [OnceLock<Layout>; 6] = [const { OnceLock::new() }; 6];
    let i = match (size, page) {
        (Size::Compact, Page::Letters) => 0,
        (Size::Compact, Page::Symbols) => 1,
        (Size::Compact, Page::MoreSymbols) => 2,
        (Size::Compact, Page::Emoji) => 3,
        (Size::Expanded, Page::Emoji) => 4,
        (Size::Expanded, _) => 5,
    };
    ALL[i].get_or_init(|| build(size, page))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY: [(Size, Page); 6] = [
        (Size::Compact, Page::Letters),
        (Size::Compact, Page::Symbols),
        (Size::Compact, Page::MoreSymbols),
        (Size::Compact, Page::Emoji),
        (Size::Expanded, Page::Letters),
        (Size::Expanded, Page::Emoji),
    ];

    #[test]
    fn the_cards_are_the_approved_sizes() {
        for (size, page) in EVERY {
            let l = layout(size, page);
            let want = if size == Size::Compact { (426.0, 247.0) } else { (868.0, 303.0) };
            assert_eq!((l.width, l.height), want, "{page:?}");
        }
    }

    /// The physical pixels of the approved drawing at 1.6 (`dados.json`).
    #[test]
    fn the_keys_are_where_the_drawing_has_them() {
        let at = |size, page, label: &str, icon: Option<Icon>| {
            let l = layout(size, page);
            let k = l.keys.iter().find(|k| k.label == label && k.icon == icon).expect(label);
            let r = l.on_grid(k.at, 1.6);
            (r.x as i32, r.y as i32, r.width as i32, r.height as i32)
        };
        let c = |label, icon| at(Size::Compact, Page::Letters, label, icon);
        assert_eq!(c("q", None), (16, 64, 56, 69));
        assert_eq!(c("p", None), (609, 64, 57, 69));
        assert_eq!(c("Português", None), (181, 309, 320, 69));
        assert_eq!(c("", Some(Icon::Enter)), (576, 309, 90, 69));
        let e = |label, icon| at(Size::Expanded, Page::Letters, label, icon);
        assert_eq!(e("'", None), (19, 67, 80, 70));
        assert_eq!(e("p", None), (965, 149, 79, 70));
        assert_eq!(e("Português (Brasil)", None), (469, 394, 417, 70));
        assert_eq!(e("", Some(Icon::Enter)), (1257, 149, 102, 151));
    }

    #[test]
    fn keys_are_inside_the_card_and_never_over_each_other() {
        for (size, page) in EVERY {
            let l = layout(size, page);
            let card = Rectangle { x: 0.0, y: 0.0, width: l.width, height: l.height };
            for (i, k) in l.keys.iter().enumerate() {
                assert!(k.at.is_within(&card), "{size:?} {page:?} {k:?}");
                assert!(!l.keys[i + 1..].iter().any(|o| o.at.intersects(&k.at)), "{size:?} {page:?} {}", k.label);
            }
        }
    }

    #[test]
    fn a_popover_stays_between_the_sides() {
        for (size, page) in EVERY {
            let l = layout(size, page);
            for k in &l.keys {
                let Some(a) = accents(k.label) else { continue };
                let p = popover(l, k, a.len());
                assert!(p.x >= 4.0 && p.x + p.width <= l.width - 4.0, "{}", k.label);
                assert!(p.y >= -POPOVER_OUT, "{}", k.label);
            }
        }
    }
}
