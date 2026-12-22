// SPDX-License-Identifier: GPL-3.0-only

use super::*;
use crate::layout::{Icon, layout};

/// A board, a clock and what came out.
struct Hands {
    board: Board,
    now: Instant,
    out: Vec<Output>,
}

const A: Pointer = Pointer::Finger(1);
const B: Pointer = Pointer::Finger(2);
const OPEN: Field = Field { secret: false, numbers: false };

fn hands(size: Size, field: Field) -> Hands {
    let mut board = Board::new(size);
    board.set_field(field);
    Hands { board, now: Instant::now(), out: Vec::new() }
}

impl Hands {
    fn wait(&mut self, ms: u64) {
        let end = self.now + Duration::from_millis(ms);
        // As the window does: told the time when it asked to be.
        while let Some(at) = self.board.deadline().filter(|at| *at <= end) {
            self.now = self.now.max(at);
            self.board.tick(self.now, &mut self.out);
        }
        self.now = end;
        self.board.tick(end, &mut self.out);
    }

    fn at(&self, label: &str) -> Point {
        let l = self.board.layout();
        let k = l.keys.iter().find(|k| k.label == label).unwrap_or_else(|| panic!("no key {label}"));
        k.at.center()
    }

    fn icon(&self, icon: Icon) -> Point {
        self.board.layout().keys.iter().find(|k| k.icon == Some(icon)).expect("no such key").at.center()
    }

    fn down(&mut self, by: Pointer, at: Point) {
        assert!(self.board.down(by, at, self.now, &mut self.out));
    }

    fn up(&mut self, by: Pointer) {
        self.board.up(by, self.now, &mut self.out);
    }

    fn tap_at(&mut self, at: Point) {
        self.down(A, at);
        self.wait(40);
        self.up(A);
        self.wait(400);
    }

    fn tap(&mut self, label: &str) {
        self.tap_at(self.at(label));
    }

    fn tap_icon(&mut self, icon: Icon) {
        self.tap_at(self.icon(icon));
    }

    /// The text typed since the last time.
    fn text(&mut self) -> String {
        self.out
            .drain(..)
            .filter_map(|o| match o {
                Output::Text(t) => Some(t.as_str().to_string()),
                _ => None,
            })
            .collect()
    }

    fn take(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.out)
    }
}

fn text(s: &str) -> Output {
    Output::Text(Typed::new(s))
}

#[test]
fn a_key_types_when_let_go_and_only_inside_it() {
    let mut h = hands(Size::Compact, OPEN);
    let q = h.at("q");
    h.down(A, q);
    h.wait(40);
    assert_eq!(h.take(), []);
    h.up(A);
    assert_eq!(h.take(), [text("q")]);
    // Off it: nothing. Back on it: it does.
    h.down(A, q);
    assert!(h.board.moved(A, Point::new(q.x, q.y + 120.0), h.now));
    h.up(A);
    assert_eq!(h.take(), []);
    h.down(A, q);
    h.board.moved(A, Point::new(q.x, q.y + 120.0), h.now);
    h.board.moved(A, q, h.now);
    h.up(A);
    assert_eq!(h.text(), "q");
    // Cancelled by the compositor.
    h.down(A, q);
    h.board.cancel(A, &mut h.out);
    h.up(A);
    assert_eq!(h.take(), []);
}

#[test]
fn the_space_between_keys_is_theirs() {
    let mut h = hands(Size::Compact, OPEN);
    let (q, w) = (layout(Size::Compact, Page::Letters).keys[0].at, layout(Size::Compact, Page::Letters).keys[1].at);
    let gap = q.x + q.width;
    h.tap_at(Point::new(gap + 1.0, q.center_y()));
    h.tap_at(Point::new(w.x - 1.0, q.center_y()));
    assert_eq!(h.text(), "qw");
    // Outside of the card is not the keyboard's.
    assert!(!h.board.down(A, Point::new(20.0, -10.0), h.now, &mut h.out));
}

#[test]
fn two_fingers_each_on_its_key_and_the_next_one_types_the_last() {
    let mut h = hands(Size::Compact, OPEN);
    h.down(A, h.at("o"));
    h.down(B, h.at("i"));
    // The first is typed as the second lands, before it is up.
    assert_eq!(h.text(), "o");
    h.up(B);
    assert_eq!(h.text(), "i");
    h.up(A);
    assert_eq!(h.text(), "");
    // Released in the order they went down: once each, too.
    h.down(A, h.at("l"));
    h.down(B, h.at("a"));
    h.up(A);
    h.up(B);
    assert_eq!(h.text(), "la");
    // Shift held by one, the letter by the other.
    h.down(A, h.icon(Icon::Shift));
    h.down(B, h.at("m"));
    h.up(B);
    h.up(A);
    assert_eq!(h.text(), "M");
}

#[test]
fn backspace_and_the_arrows_act_at_once_and_repeat() {
    let mut h = hands(Size::Expanded, OPEN);
    for (icon, name) in [(Icon::Backspace, KeyName::BackSpace), (Icon::Left, KeyName::Left)] {
        let key = Output::Key(name, Modifiers::default());
        h.down(A, h.icon(icon));
        assert_eq!(h.take(), std::slice::from_ref(&key));
        h.wait(340);
        assert_eq!(h.take(), []);
        h.wait(10);
        assert_eq!(h.take().len(), 1);
        h.wait(180);
        assert_eq!(h.take(), [key.clone(), key.clone(), key]);
        h.up(A);
        h.wait(1000);
        assert_eq!(h.take(), []);
        assert_eq!(h.board.deadline(), None);
    }
    // Late by a second: one, not a burst.
    h.down(A, h.icon(Icon::Backspace));
    h.take();
    h.now += Duration::from_secs(1);
    h.board.tick(h.now, &mut h.out);
    assert_eq!(h.take().len(), 1);
}

#[test]
fn held_a_letter_opens_its_accents_and_sliding_picks_one() {
    let mut h = hands(Size::Compact, OPEN);
    let a = h.at("a");
    h.down(A, a);
    h.wait(349);
    assert!(h.board.popover().is_none());
    h.wait(1);
    let at = h.board.popover().expect("the accents").at;
    assert_eq!(h.take(), [Output::Popover(Some(at))]);
    // Let go where it is: the first one.
    h.up(A);
    assert_eq!(h.take(), [Output::Popover(None), text("á")]);

    h.down(A, a);
    h.wait(350);
    // A finger that trembles picks nothing else.
    h.board.moved(A, Point::new(a.x + 5.0, a.y), h.now);
    assert_eq!(h.board.popover().unwrap().picked, Some(0));
    let third = at.x + layout::POPOVER_PAD + 3.5 * layout::ACCENT;
    h.board.moved(A, Point::new(third, a.y), h.now);
    assert_eq!(h.board.popover().unwrap().picked, Some(3));
    h.up(A);
    assert_eq!(h.text(), "ã");

    // Away from the popover: nothing.
    h.down(A, a);
    h.wait(350);
    h.board.moved(A, Point::new(a.x + 60.0, a.y + 90.0), h.now);
    assert_eq!(h.board.popover().unwrap().picked, None);
    h.up(A);
    assert_eq!(h.text(), "");
    assert!(h.board.popover().is_none());
    // Large, with Shift; and Shift is spent.
    h.tap_icon(Icon::Shift);
    h.down(A, a);
    h.wait(350);
    h.up(A);
    h.tap("a");
    assert_eq!(h.text(), "Áa");
    // A second finger takes the accent and types its own.
    h.down(A, a);
    h.wait(350);
    h.down(B, h.at("b"));
    h.up(B);
    h.up(A);
    assert_eq!(h.text(), "áb");
}

#[test]
fn shift_once_and_twice_is_caps() {
    let mut h = hands(Size::Compact, OPEN);
    h.tap_icon(Icon::Shift);
    h.tap("a");
    h.tap("a");
    assert_eq!(h.text(), "Aa");
    let shift = h.icon(Icon::Shift);
    for _ in 0..2 {
        h.down(A, shift);
        h.wait(50);
        h.up(A);
        h.wait(80);
    }
    assert!(h.board.caps());
    h.tap("a");
    h.tap("b");
    assert_eq!(h.text(), "AB");
    h.tap_icon(Icon::Shift);
    h.tap("a");
    assert_eq!(h.text(), "a");
    // Slowly it is on and off.
    h.tap_icon(Icon::Shift);
    h.tap_icon(Icon::Shift);
    h.tap("a");
    assert_eq!(h.text(), "a");
}

#[test]
fn the_dead_keys_of_abnt2() {
    let mut h = hands(Size::Expanded, OPEN);
    let shifted = |h: &mut Hands, k: &str| {
        h.tap_icon(Icon::Shift);
        h.tap(k);
    };
    h.tap("´");
    assert_eq!(h.take(), []);
    h.tap("a");
    h.tap("~");
    h.tap("o");
    shifted(&mut h, "~");
    h.tap("e");
    shifted(&mut h, "´");
    h.tap("a");
    shifted(&mut h, "6");
    h.tap("u");
    assert_eq!(h.text(), "áõêàü");
    // A space gives the sign; one that does not combine loses nothing.
    h.tap("~");
    h.tap("Português (Brasil)");
    h.tap("´");
    h.tap("q");
    h.tap("´");
    h.tap("´");
    assert_eq!(h.text(), "~´q´");
    // Backspace takes back the dead key and nothing else.
    h.tap("~");
    h.tap_icon(Icon::Backspace);
    assert_eq!(h.take(), []);
    h.tap("a");
    assert_eq!(h.text(), "a");
    // The same signs on the compact's page are signs.
    let mut h = hands(Size::Compact, OPEN);
    h.tap("123");
    h.tap("#+=");
    h.tap("~");
    h.tap("^");
    assert_eq!(h.text(), "~^");
}

#[test]
fn modifiers_stay_for_one_key() {
    let mut h = hands(Size::Expanded, OPEN);
    h.tap("ctrl");
    h.tap("c");
    let ctrl = Modifiers { ctrl: true, ..Modifiers::default() };
    assert_eq!(h.take(), [Output::Key(KeyName::Char('c'), ctrl)]);
    h.tap("c");
    assert_eq!(h.text(), "c");
    // Shift goes with them, and names the key, not its sign.
    h.tap("ctrl");
    h.tap_icon(Icon::Shift);
    h.tap("1");
    assert_eq!(h.take(), [Output::Key(KeyName::Char('1'), Modifiers { shift: true, ..ctrl })]);
    h.tap("alt");
    h.tap_icon(Icon::Tab);
    assert_eq!(h.take(), [Output::Key(KeyName::Tab, Modifiers { alt: true, ..Modifiers::default() })]);
    // Again: off.
    h.tap("super");
    h.tap("super");
    h.tap("e");
    assert_eq!(h.text(), "e");
    // Held, a letter with a modifier has no accents.
    h.tap("ctrl");
    h.down(A, h.at("a"));
    h.wait(500);
    assert!(h.board.popover().is_none());
    h.up(A);
    assert_eq!(h.take(), [Output::Key(KeyName::Char('a'), ctrl)]);
    // AltGr: the third level, once.
    h.tap("alt gr");
    h.tap("1");
    h.tap("1");
    assert_eq!(h.text(), "¹1");
}

#[test]
fn a_field_of_numbers_opens_at_the_numbers() {
    let numbers = Field { secret: false, numbers: true };
    let mut h = hands(Size::Compact, numbers);
    h.tap("7");
    assert_eq!(h.text(), "7");
    // The next field is of text again.
    h.board.set_field(OPEN);
    h.tap("q");
    assert_eq!(h.text(), "q");
    // The expanded one has them already.
    let mut h = hands(Size::Expanded, numbers);
    h.tap("7");
    h.tap("q");
    assert_eq!(h.text(), "7q");
}

#[test]
fn the_buttons_and_the_handle() {
    let mut h = hands(Size::Compact, OPEN);
    let l = h.board.layout();
    h.tap_at(l.hide.center());
    h.tap_at(l.resize.center());
    assert_eq!(h.take(), [Output::Dismiss, Output::ToggleSize]);
    h.down(A, Point::new(200.0, 18.0));
    assert_eq!(h.take(), [Output::DragStart(A)]);
    h.board.moved(A, Point::new(200.0, 90.0), h.now);
    h.up(A);
    assert_eq!(h.take(), [Output::DragEnd]);
    // The compositor takes it over and cancels.
    h.down(A, Point::new(200.0, 18.0));
    h.board.cancel(A, &mut h.out);
    assert_eq!(h.take(), [Output::DragStart(A), Output::DragEnd]);
}

/// The field says late what it is, with a finger on the handle: it is still to
/// let go.
#[test]
fn another_field_does_not_drop_the_handle() {
    let mut h = hands(Size::Compact, OPEN);
    h.down(A, Point::new(200.0, 18.0));
    h.down(B, h.board.layout().keys[0].at.center());
    h.take();
    h.board.set_field(Field::UNKNOWN);
    h.up(B);
    assert_eq!(h.take(), []);
    h.up(A);
    assert_eq!(h.take(), [Output::DragEnd]);
}

fn emoji_page(h: &mut Hands) {
    h.tap_icon(Icon::Emoji);
    h.take();
}

#[test]
fn an_emoji_is_typed_and_told_and_the_page_scrolls() {
    let mut h = hands(Size::Compact, OPEN);
    h.board.set_recents(vec!["🎉".into(), "😀".into()]);
    emoji_page(&mut h);
    assert_eq!(h.board.tab(), 0);
    let g = h.board.layout().grid.unwrap();
    let cell = |i| g.cell_at(i, 0.0).center();
    h.tap_at(cell(1));
    assert_eq!(h.take(), [Output::Picked(Typed::new("😀")), text("😀")]);
    // Past the last one: nothing.
    h.tap_at(cell(5));
    assert_eq!(h.take(), []);
    // What was used comes first the next time, not under the finger.
    h.board.set_recents(vec!["😀".into(), "🎉".into()]);
    assert_eq!(h.board.emoji_at(0), Some("🎉"));
    h.tap("ABC");
    emoji_page(&mut h);
    assert_eq!(h.board.emoji_at(0), Some("😀"));
    // A category; dragged, it scrolls and types nothing.
    h.tap_at(g.tab_at(1).center());
    assert_eq!((h.board.tab(), h.board.emoji_at(0)), (1, Some("😀")));
    h.down(A, cell(17));
    for i in 1..=12 {
        h.wait(8);
        let p = cell(17);
        h.board.moved(A, Point::new(p.x, p.y - 9.0 * i as f32), h.now);
    }
    let scrolled = h.board.scroll();
    assert!(scrolled > 80.0, "{scrolled}");
    h.up(A);
    assert_eq!(h.take(), []);
    // The fling goes on, and ends by itself.
    assert!(h.board.moving());
    for _ in 0..600 {
        h.wait(8);
    }
    assert!(h.board.scroll() > scrolled + 50.0 && !h.board.moving());
    // Never past the end.
    h.board.wheel(cell(1), -1e6);
    assert_eq!(h.board.scroll(), g.most(h.board.emoji_count()));
    h.board.wheel(cell(1), 1e6);
    assert_eq!(h.board.scroll(), 0.0);
}

#[test]
fn with_no_recents_the_page_opens_at_the_faces() {
    let mut h = hands(Size::Expanded, OPEN);
    emoji_page(&mut h);
    assert_eq!(h.board.tab(), 1);
}

#[test]
fn at_rest_it_wants_nothing() {
    let mut h = hands(Size::Compact, OPEN);
    assert!(h.board.deadline().is_none() && !h.board.moving());
    h.tap("a");
    h.wait(RISE.as_millis() as u64);
    assert!(h.board.deadline().is_none() && !h.board.moving());
    // Animations off: not even that.
    h.board.set_animated(false);
    h.down(A, h.at("a"));
    h.up(A);
    assert!(!h.board.moving());
}

// ===== secrets =====

const SECRET: Field = Field { secret: true, numbers: false };

/// What is left of a board after `keys` in it, for two boards to be compared
/// bit by bit: all of its state but the clock.
fn remains(b: &Board) -> impl PartialEq + std::fmt::Debug + use<> {
    (
        (b.size, b.page, b.field, b.shift, b.caps, b.mods, b.alt_gr, b.dead),
        (b.touches.len(), b.rising.len(), b.popover.is_some(), b.shift_at.is_some()),
        (b.emoji.tab, b.emoji.recents.clone(), b.emoji.next.clone(), b.emoji.scroll, b.emoji.fling.is_some()),
    )
}

#[test]
fn a_secret_leaves_nothing_in_the_board() {
    for size in [Size::Compact, Size::Expanded] {
        let fresh = hands(size, SECRET);
        let mut h = hands(size, SECRET);
        for k in ["s", "e", "n", "h", "a"] {
            // The moment it is let go, without a frame in between.
            h.down(A, h.at(k));
            h.up(A);
            assert_eq!(remains(&h.board), remains(&fresh.board), "{k}");
        }
        assert_eq!(h.text(), "senha");
        // An accent held, too.
        h.down(A, h.at("a"));
        h.wait(400);
        h.up(A);
        assert_eq!(h.text(), "á");
        assert_eq!(remains(&h.board), remains(&fresh.board));
    }
}

#[test]
fn a_secret_remembers_no_emoji() {
    // Told to be one, or not known: the same.
    for field in [SECRET, Field::UNKNOWN] {
        let mut h = hands(Size::Compact, field);
        emoji_page(&mut h);
        let g = h.board.layout().grid.unwrap();
        h.tap_at(g.cell_at(0, 0.0).center());
        assert_eq!(h.take(), [text("😀")], "typed, and not told to be remembered");
        h.tap("ABC");
        emoji_page(&mut h);
        assert_eq!(h.board.tab(), 1, "no recents");
    }
}

#[test]
fn closing_or_another_field_forgets_the_dead_key_and_what_is_on() {
    for close in [Board::clear as fn(&mut Board), |b| b.set_field(OPEN), |b| b.set_field(SECRET)] {
        let mut h = hands(Size::Expanded, SECRET);
        let fresh = {
            let mut b = Board::new(Size::Expanded);
            b.set_field(SECRET);
            close(&mut b);
            b
        };
        h.tap("´");
        h.tap("ctrl");
        h.tap("alt gr");
        h.board.shift = true;
        assert!(h.board.dead.is_some());
        close(&mut h.board);
        assert_eq!(remains(&h.board), remains(&fresh));
    }
    let mut h = hands(Size::Compact, SECRET);
    h.down(A, h.at("a"));
    h.wait(400);
    h.board.clear();
    assert_eq!(remains(&h.board), remains(&Board::new(Size::Compact)));
}

#[test]
fn what_is_typed_does_not_print() {
    let said = format!(
        "{:?} {:?} {:?} {:?}",
        text("senha"),
        Output::Picked(Typed::new("senha")),
        Output::Key(KeyName::Char('s'), Modifiers { ctrl: true, ..Modifiers::default() }),
        Typed::new("senha"),
    );
    assert!(!said.contains("senha") && !said.contains("'s'") && !said.contains("(s"), "{said}");
}
