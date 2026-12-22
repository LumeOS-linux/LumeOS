// SPDX-License-Identifier: GPL-3.0-only

//! What the fingers do on the keyboard and what comes of it. Pure: the
//! events, where they are on the card and the time come in; [`Output`]s come
//! out. Nothing here waits: [`Board::deadline`] is when it wants to be told
//! the time again ([`Board::tick`]), and none at rest.

use std::time::{Duration, Instant};

use cosmic::iced::{Point, Rectangle};

use crate::compose;
use crate::layout::{self, Does, Grid, Key, Layout, Page};
use crate::typed::Typed;

/// How long a key is held for its accents, or to repeat.
pub const HOLD: Duration = Duration::from_millis(350);
/// Between one repeat and the next.
pub const REPEAT: Duration = Duration::from_millis(60);
/// Two taps on Shift closer than this are Caps Lock.
const DOUBLE: Duration = Duration::from_millis(350);
/// How long a key takes to rise after it is let go.
pub const RISE: Duration = Duration::from_millis(90);
/// How far the finger goes before it picks another accent than the first.
const PICKS: f32 = 6.0;
/// How far out of the popover, and of its key, still picks an accent.
const NEAR: f32 = 14.0;
/// How far the finger goes on the emoji before it scrolls them.
const SCROLLS: f32 = 8.0;
/// The fling's own pace: what is left of its speed after this long is 1/e.
const FLING: f32 = 0.325;
/// The slowest fling, logical pixels a second.
const STILL: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Size {
    #[default]
    Compact,
    Expanded,
}

impl Size {
    pub fn other(self) -> Size {
        match self {
            Size::Compact => Size::Expanded,
            Size::Expanded => Size::Compact,
        }
    }
}

/// A key that is no text, or a character as part of a shortcut.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum KeyName {
    BackSpace,
    Return,
    Tab,
    Left,
    Right,
    Up,
    Down,
    /// With Ctrl, Alt or Super, never alone.
    Char(char),
}

impl KeyName {
    /// Its name for lume-comp (xkb's), or the character.
    pub fn name(self) -> String {
        match self {
            KeyName::BackSpace => "BackSpace".into(),
            KeyName::Return => "Return".into(),
            KeyName::Tab => "Tab".into(),
            KeyName::Left => "Left".into(),
            KeyName::Right => "Right".into(),
            KeyName::Up => "Up".into(),
            KeyName::Down => "Down".into(),
            KeyName::Char(c) => c.to_string(),
        }
    }
}

/// Which character it is stays unsaid.
impl std::fmt::Debug for KeyName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyName::Char(_) => f.write_str("Char(…)"),
            key => f.write_str(&key.name()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modifier {
    Ctrl,
    Alt,
    Super,
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
    pub shift: bool,
}

impl Modifiers {
    fn toggle(&mut self, m: Modifier) {
        let on = match m {
            Modifier::Ctrl => &mut self.ctrl,
            Modifier::Alt => &mut self.alt,
            Modifier::Super => &mut self.logo,
            Modifier::Shift => &mut self.shift,
        };
        *on = !*on;
    }

    pub fn has(self, m: Modifier) -> bool {
        match m {
            Modifier::Ctrl => self.ctrl,
            Modifier::Alt => self.alt,
            Modifier::Super => self.logo,
            Modifier::Shift => self.shift,
        }
    }

    /// One that makes a shortcut of a character is on.
    fn shortcut(self) -> bool {
        self.ctrl || self.alt || self.logo
    }

    /// The ones that are on.
    pub fn list(self) -> impl Iterator<Item = Modifier> {
        [Modifier::Ctrl, Modifier::Alt, Modifier::Super, Modifier::Shift].into_iter().filter(move |m| self.has(*m))
    }
}

/// What the keyboard says happened.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Text(Typed),
    Key(KeyName, Modifiers),
    /// An emoji was typed where it may be remembered: never in a secret field.
    Picked(Typed),
    /// The user put it away.
    Dismiss,
    /// The other size, please.
    ToggleSize,
    /// The handle was taken, by whom, and let go.
    DragStart(Pointer),
    DragEnd,
    /// A popover is over the card there (it may reach out of its top), or no
    /// more.
    Popover(Option<Rectangle>),
}

/// The text field typed into. What is not known is a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// Nothing typed in it may be kept.
    pub secret: bool,
    /// It takes numbers.
    pub numbers: bool,
}

impl Field {
    pub const UNKNOWN: Field = Field { secret: true, numbers: false };
}

/// Who presses: a finger, or the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pointer {
    Mouse,
    Finger(u64),
}

/// What is under a finger.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Target {
    Key(usize),
    Hide,
    Resize,
    Handle,
    /// The emoji, on one of them or between.
    Grid(Option<usize>),
    Tab(usize),
    Nothing,
}

struct Touch {
    by: Pointer,
    on: Target,
    from: Point,
    at: Point,
    /// Still over what it pressed.
    inside: bool,
    /// It has done what it does.
    done: bool,
    /// When it is held long enough, or repeats.
    next: Option<Instant>,
    /// The modifiers it went down with, for its repeats.
    held: Modifiers,
    scroll: Option<Scroll>,
}

/// A finger that scrolls the emoji.
struct Scroll {
    /// The scroll where the finger went down.
    from: f32,
    at: Instant,
    speed: f32,
}

/// The accents of the key a finger holds.
#[derive(Clone, Copy)]
pub(crate) struct Popover {
    by: Pointer,
    pub key: usize,
    pub accents: &'static [&'static str],
    /// None: the finger is away, and letting go types nothing.
    pub picked: Option<usize>,
    pub at: Rectangle,
    from: f32,
    moved: bool,
}

/// The emoji's page.
struct Emoji {
    /// 0 the recents, then the categories.
    tab: usize,
    scroll: f32,
    fling: Option<(f32, Instant)>,
    /// The recents on the page, and the ones for the next time it opens (they
    /// never move under the finger).
    recents: Vec<String>,
    next: Option<Vec<String>>,
}

/// The state of the keyboard. No `Debug`: it knows which keys are down.
pub struct Board {
    size: Size,
    page: Page,
    field: Field,
    shift: bool,
    caps: bool,
    shift_at: Option<Instant>,
    mods: Modifiers,
    alt_gr: bool,
    /// The dead key that waits for its letter: the only thing typed that is
    /// ever kept, and only until the next key.
    dead: Option<char>,
    touches: Vec<Touch>,
    popover: Option<Popover>,
    /// Keys rising after they were let go, for the drawing. Never in a secret
    /// field.
    rising: Vec<(Target, Instant)>,
    emoji: Emoji,
    animated: bool,
}

impl Default for Board {
    fn default() -> Self {
        Board::new(Size::Compact)
    }
}

impl Board {
    pub fn new(size: Size) -> Board {
        Board {
            size,
            page: Page::Letters,
            field: Field::UNKNOWN,
            shift: false,
            caps: false,
            shift_at: None,
            mods: Modifiers::default(),
            alt_gr: false,
            dead: None,
            touches: Vec::new(),
            popover: None,
            rising: Vec::new(),
            emoji: Emoji { tab: 1, scroll: 0.0, fling: None, recents: Vec::new(), next: None },
            animated: true,
        }
    }

    /// Everything of the last use goes: what the shell calls when it closes.
    /// The size, the recents and whether it moves stay.
    pub fn clear(&mut self) {
        let recents = self.emoji.next.take().unwrap_or_else(|| std::mem::take(&mut self.emoji.recents));
        let mut new = Board::new(self.size);
        new.animated = self.animated;
        new.emoji.recents = recents;
        *self = new;
    }

    /// It leaves the screen: the fingers on it and what waits for a letter are
    /// forgotten at once, the page only by [`Board::clear`], when it is gone.
    pub fn let_go(&mut self) {
        self.touches.clear();
        self.popover = None;
        self.rising.clear();
        self.emoji.fling = None;
        self.dead = None;
        self.release_modifiers();
    }

    /// Another field: nothing of the last one is left, and one of numbers
    /// starts at the numbers.
    pub fn set_field(&mut self, field: Field) {
        if self.field == field {
            // Maybe the same one: the page and the fingers stay.
            self.dead = None;
            self.release_modifiers();
            return;
        }
        // Who drags it still does, and is still to let go.
        let handles: Vec<_> = self.touches.extract_if(.., |t| t.on == Target::Handle).collect();
        let (caps, kind) = (self.caps && !field.secret, self.field.numbers != field.numbers);
        let page = self.page;
        self.clear();
        self.touches = handles;
        self.field = field;
        self.caps = caps;
        self.page = if field.numbers {
            self.first_page()
        } else if kind {
            Page::Letters
        } else {
            page
        };
        if self.page == Page::Emoji {
            self.emoji.tab = self.first_tab();
        }
    }

    /// The recents, once there are any.
    fn first_tab(&self) -> usize {
        usize::from(self.emoji.recents.is_empty())
    }

    fn first_page(&self) -> Page {
        // The expanded one has the numbers on its first row.
        if self.field.numbers && self.size == Size::Compact { Page::Symbols } else { Page::Letters }
    }

    pub fn field(&self) -> Field {
        self.field
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn set_size(&mut self, size: Size) {
        if self.size != size {
            let field = self.field;
            self.size = size;
            self.clear();
            self.field = field;
            self.page = self.first_page();
        }
    }

    /// Whether it may move by itself (Settings > animations).
    pub fn set_animated(&mut self, animated: bool) {
        self.animated = animated;
    }

    /// The emoji used of late, the latest first. Seen when the page of the
    /// emoji opens next.
    pub fn set_recents(&mut self, recents: Vec<String>) {
        if self.page == Page::Emoji {
            self.emoji.next = Some(recents);
        } else {
            self.emoji.recents = recents;
            self.emoji.next = None;
        }
    }

    pub fn layout(&self) -> &'static Layout {
        layout::layout(self.size, self.page)
    }

    // ===== events =====

    /// `by` went down at `at` on the card. False when that is not on it.
    pub fn down(&mut self, by: Pointer, at: Point, now: Instant, out: &mut Vec<Output>) -> bool {
        let layout = self.layout();
        let card = Rectangle { x: 0.0, y: 0.0, width: layout.width, height: layout.height };
        if !card.contains(at) {
            return false;
        }
        // Its last release never came.
        self.cancel(by, out);
        // Fast typing: the next finger lands before the last one is up.
        for i in 0..self.touches.len() {
            let (on, typed, page) = (self.touches[i].on, !self.touches[i].done, self.page);
            self.confirm(i, now, out);
            // Its key is not on another page.
            if typed && self.page == page && self.touches[i].done && self.touches[i].inside {
                self.rise(on, now);
            }
        }
        let on = self.hit(at);
        let mut touch = Touch {
            by,
            on,
            from: at,
            at,
            inside: true,
            done: false,
            next: None,
            held: self.mods,
            scroll: None,
        };
        match on {
            Target::Key(k) => {
                // The page may be another one now: `hit` was asked after.
                let key = &self.layout().keys[k];
                if key.repeats() {
                    touch.held = self.modifiers();
                    touch.done = true;
                    touch.next = Some(now + HOLD);
                    self.fire(k, None, now, out);
                } else if self.accents_of(key).is_some() {
                    touch.next = Some(now + HOLD);
                }
            }
            Target::Handle => out.push(Output::DragStart(by)),
            Target::Grid(_) => self.emoji.fling = None,
            _ => {}
        }
        self.rising.retain(|(t, _)| *t != on);
        self.touches.push(touch);
        true
    }

    /// `by` went to `at`. Whether that changes what is seen.
    pub fn moved(&mut self, by: Pointer, at: Point, now: Instant) -> bool {
        let Some(i) = self.touches.iter().position(|t| t.by == by) else { return false };
        let (on, inside) = (self.touches[i].on, self.holds(self.touches[i].on, at));
        let (layout, max, scroll) = (self.layout(), self.most_scroll(), self.emoji.scroll);
        let t = &mut self.touches[i];
        let last = std::mem::replace(&mut t.at, at);
        if let Some(p) = self.popover.as_mut().filter(|p| p.by == by) {
            p.moved |= (at.x - p.from).abs() > PICKS;
            let near = p.at.union(&layout.keys[p.key].at).expand(NEAR);
            let picked = near.contains(at).then(|| {
                let x = (at.x - p.at.x - layout::POPOVER_PAD) / layout::ACCENT;
                if p.moved { (x.max(0.0) as usize).min(p.accents.len() - 1) } else { 0 }
            });
            return std::mem::replace(&mut p.picked, picked) != picked;
        }
        if let Target::Grid(_) = on {
            if t.scroll.is_none() && (at.y - t.from.y).abs() > SCROLLS {
                t.done = true;
                // From here on, so that nothing jumps.
                t.from = at;
                t.scroll = Some(Scroll { from: scroll, at: now, speed: 0.0 });
            }
            if let Some(s) = &mut t.scroll {
                self.emoji.scroll = (s.from + t.from.y - at.y).clamp(0.0, max);
                let dt = now.saturating_duration_since(s.at).as_secs_f32();
                if dt > 0.0 {
                    let speed = (last.y - at.y) / dt;
                    s.speed += (speed - s.speed) * (1.0 - (-dt / 0.030).exp());
                    s.at = now;
                }
                return true;
            }
        }
        let was = std::mem::replace(&mut t.inside, inside);
        if !inside {
            // Off the key: neither its accents nor a repeat.
            t.next = None;
        }
        was != inside
    }

    /// `by` was let go, where it was last.
    pub fn up(&mut self, by: Pointer, now: Instant, out: &mut Vec<Output>) {
        let Some(i) = self.touches.iter().position(|t| t.by == by) else { return };
        if let Some(s) = &self.touches[i].scroll
            && self.animated
            && now.saturating_duration_since(s.at) < Duration::from_millis(60)
            && s.speed.abs() > STILL
        {
            self.emoji.fling = Some((s.speed, now));
        }
        let on = self.touches[i].on;
        if self.touches[i].inside && self.is_down(&self.touches[i]) {
            self.rise(on, now);
        }
        self.confirm(i, now, out);
        let t = self.touches.swap_remove(i);
        if t.on == Target::Handle {
            out.push(Output::DragEnd);
        }
        match t.on {
            Target::Hide if t.inside => out.push(Output::Dismiss),
            Target::Resize if t.inside => out.push(Output::ToggleSize),
            _ => {}
        }
    }

    /// `on` goes up slowly, for the eye. In a secret field nothing remembers
    /// which key it was, not even for that long.
    fn rise(&mut self, on: Target, now: Instant) {
        if self.animated && !self.field.secret && !matches!(on, Target::Handle | Target::Nothing) {
            self.rising.push((on, now));
        }
    }

    /// `t` keeps what it is on down: it has yet to act, or repeats.
    fn is_down(&self, t: &Touch) -> bool {
        !t.done || matches!(t.on, Target::Key(k) if self.layout().keys[k].repeats())
    }

    /// `by` is gone without a release: what it held does nothing. Whether it
    /// held something.
    pub fn cancel(&mut self, by: Pointer, out: &mut Vec<Output>) -> bool {
        let Some(i) = self.touches.iter().position(|t| t.by == by) else { return false };
        let t = self.touches.swap_remove(i);
        if self.popover.is_some_and(|p| p.by == by) {
            self.popover = None;
            out.push(Output::Popover(None));
        }
        if t.on == Target::Handle {
            out.push(Output::DragEnd);
        }
        true
    }

    /// The wheel turned `by` logical pixels at `at`. Whether that is on the
    /// emoji.
    pub fn wheel(&mut self, at: Point, by: f32) -> bool {
        let on = self.layout().grid.is_some_and(|g| g.at.expand(8.0).contains(at));
        if on {
            self.emoji.fling = None;
            self.emoji.scroll = (self.emoji.scroll - by).clamp(0.0, self.most_scroll());
        }
        on
    }

    /// It is `now`: what was held long enough opens its accents or repeats,
    /// and what moves by itself moves.
    pub fn tick(&mut self, now: Instant, out: &mut Vec<Output>) {
        for i in 0..self.touches.len() {
            let t = &mut self.touches[i];
            if t.next.is_none_or(|next| next > now) {
                continue;
            }
            t.next = None;
            let (Target::Key(k), true) = (t.on, t.inside) else { continue };
            let (by, x, done, held) = (t.by, t.at.x, t.done, t.held);
            let key = &self.layout().keys[k];
            if key.repeats() {
                // One at a time, however late: never a burst.
                self.touches[i].next = Some(now + REPEAT);
                self.fire(k, Some(held), now, out);
            } else if !done
                && self.popover.is_none()
                && let Some(accents) = self.accents_of(key)
            {
                let at = layout::popover(self.layout(), key, accents.len());
                self.popover = Some(Popover { by, key: k, accents, picked: Some(0), at, from: x, moved: false });
                out.push(Output::Popover(Some(at)));
            }
        }
        self.rising.retain(|(_, at)| now.saturating_duration_since(*at) < RISE);
        if let Some((speed, at)) = self.emoji.fling {
            let dt = now.saturating_duration_since(at).as_secs_f32().min(0.05);
            let left = speed * (-dt / FLING).exp();
            let to = self.emoji.scroll + (speed - left) * FLING;
            self.emoji.scroll = to.clamp(0.0, self.most_scroll());
            let stopped = left.abs() < STILL || self.emoji.scroll != to;
            self.emoji.fling = (!stopped).then_some((left, now));
        }
    }

    /// When [`Board::tick`] is to be told the time next. None at rest.
    pub fn deadline(&self) -> Option<Instant> {
        self.touches.iter().filter_map(|t| t.next).min()
    }

    /// It moves by itself now: a frame after the other, until it does not.
    pub fn moving(&self) -> bool {
        !self.rising.is_empty() || self.emoji.fling.is_some()
    }

    // ===== what a key does =====

    /// The touch `i` does what it does, unless it has: typed on release, or
    /// by the next finger.
    fn confirm(&mut self, i: usize, now: Instant, out: &mut Vec<Output>) {
        let Some(t) = self.touches.get_mut(i) else { return };
        if t.done {
            return;
        }
        let (by, on, inside) = (t.by, t.on, t.inside);
        match on {
            Target::Key(_) | Target::Grid(_) | Target::Tab(_) => {
                t.done = true;
                t.next = None;
            }
            // Those act when they are let go, and only then.
            _ => return,
        }
        if let Some(p) = self.popover.take_if(|p| p.by == by) {
            out.push(Output::Popover(None));
            if let Some(accent) = p.picked.map(|i| p.accents[i]) {
                let accent = if self.upper() { compose::upper(accent) } else { accent.to_string() };
                self.type_text(&accent, out);
            }
            return;
        }
        if !inside {
            return;
        }
        match on {
            Target::Key(k) => self.fire(k, None, now, out),
            Target::Grid(Some(e)) => {
                if let Some(e) = self.emoji_at(e).map(str::to_string) {
                    if !self.field.secret {
                        out.push(Output::Picked(Typed::new(e.as_str())));
                    }
                    self.type_text(&e, out);
                }
            }
            Target::Tab(tab) => {
                self.emoji.tab = tab;
                self.emoji.scroll = 0.0;
                self.emoji.fling = None;
            }
            _ => {}
        }
    }

    /// The modifiers for a key that is no text.
    fn modifiers(&self) -> Modifiers {
        Modifiers { shift: self.shift, ..self.mods }
    }

    fn release_modifiers(&mut self) {
        self.shift = false;
        self.shift_at = None;
        self.mods = Modifiers::default();
        self.alt_gr = false;
    }

    /// The key `k` acts; `held`, with these modifiers (a repeat).
    fn fire(&mut self, k: usize, held: Option<Modifiers>, now: Instant, out: &mut Vec<Output>) {
        let key = &self.layout().keys[k];
        match key.does {
            Does::Type | Does::Space if self.mods.shortcut() => {
                let base = if key.does == Does::Space { " " } else { key.label };
                let mods = self.modifiers();
                self.dead = None;
                self.release_modifiers();
                let mut chars = base.chars();
                // `R$` is no key of any keyboard.
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    out.push(Output::Key(KeyName::Char(c), mods));
                }
            }
            Does::Space => self.type_text(" ", out),
            Does::Type => {
                let text = self.label_of(key);
                let mut chars = text.chars();
                let c = chars.next().filter(|_| chars.next().is_none());
                // `¨` is over the 6; the marks of the symbols' page are signs.
                match c.filter(|c| (key.dead || *c == '¨') && compose::is_dead(*c)) {
                    Some(c) => {
                        self.release_modifiers();
                        match self.dead.replace(c) {
                            // Twice: the sign itself.
                            Some(last) if last == c => {
                                self.dead = None;
                                out.push(Output::Text(Typed::new(c)));
                            }
                            Some(last) => out.push(Output::Text(Typed::new(last))),
                            None => {}
                        }
                    }
                    None => self.type_text(&text, out),
                }
            }
            Does::Tap(name) => {
                let waited = self.dead.take().is_some();
                let mods = held.unwrap_or_else(|| self.modifiers());
                self.release_modifiers();
                // It takes back the dead key that waits, not a letter.
                if !(waited && name == KeyName::BackSpace) {
                    out.push(Output::Key(name, mods));
                }
            }
            Does::Shift => {
                let twice = self.shift_at.is_some_and(|at| now.saturating_duration_since(at) < DOUBLE);
                self.shift_at = None;
                if twice {
                    self.caps = !self.caps;
                    self.shift = false;
                } else if self.caps && self.size == Size::Compact {
                    // There is no other key to turn it off with.
                    self.caps = false;
                } else {
                    self.shift = !self.shift;
                    self.shift_at = self.shift.then_some(now);
                }
            }
            Does::Caps => self.caps = !self.caps,
            Does::Hold(m) => self.mods.toggle(m),
            Does::AltGr => self.alt_gr = !self.alt_gr,
            Does::Page(page) => self.go(page, out),
        }
    }

    fn type_text(&mut self, text: &str, out: &mut Vec<Output>) {
        let typed = match self.dead.take() {
            Some(dead) => Typed::new(compose::after_dead(dead, text)),
            None => Typed::new(text),
        };
        self.release_modifiers();
        out.push(Output::Text(typed));
    }

    fn go(&mut self, page: Page, out: &mut Vec<Output>) {
        if self.page == page {
            return;
        }
        // The fingers that are down were on the other page.
        for t in &mut self.touches {
            t.done = true;
            t.next = None;
            if !matches!(t.on, Target::Handle | Target::Hide | Target::Resize) {
                t.on = Target::Nothing;
            }
        }
        self.rising.clear();
        if self.popover.take().is_some() {
            out.push(Output::Popover(None));
        }
        self.page = page;
        if let Some(next) = self.emoji.next.take() {
            self.emoji.recents = next;
        }
        self.emoji.scroll = 0.0;
        self.emoji.fling = None;
        if page == Page::Emoji {
            self.emoji.tab = self.first_tab();
        }
    }

    // ===== what is seen =====

    /// Shift or Caps Lock, not both: letters are large.
    pub(crate) fn upper(&self) -> bool {
        self.shift != self.caps
    }

    /// What `key` types now.
    pub(crate) fn label_of(&self, key: &Key) -> String {
        if key.does != Does::Type {
            return key.label.to_string();
        }
        if self.alt_gr
            && let Some(third) = compose::alt_gr(key.label)
        {
            return third.to_string();
        }
        match key.shifted {
            Some(shifted) if self.shift => shifted.to_string(),
            Some(_) => key.label.to_string(),
            None if self.upper() && key.label.chars().count() == 1 => compose::upper(key.label),
            None => key.label.to_string(),
        }
    }

    pub(crate) fn caps(&self) -> bool {
        self.caps
    }

    /// The key is on: one that stays down until the next, or a dead one that
    /// waits.
    pub(crate) fn is_on(&self, key: &Key) -> bool {
        match key.does {
            Does::Shift => self.shift || (self.caps && self.size == Size::Compact),
            Does::Caps => self.caps,
            Does::Hold(m) => self.mods.has(m),
            Does::AltGr => self.alt_gr,
            Does::Type => self.dead.is_some_and(|dead| {
                let is = |s: &str| s.chars().eq([dead]);
                (key.dead || dead == '¨') && (is(key.label) || key.shifted.is_some_and(is))
            }),
            _ => false,
        }
    }

    /// How far down `on` is: 1 pressed, on its way up after.
    pub(crate) fn pressed(&self, on: Target, now: Instant) -> f32 {
        if self.touches.iter().any(|t| t.on == on && t.inside && self.is_down(t)) {
            return 1.0;
        }
        self.rising.iter().find(|(t, _)| *t == on).map_or(0.0, |(_, at)| {
            let u = now.saturating_duration_since(*at).as_secs_f32() / RISE.as_secs_f32();
            1.0 - lume_ui::anim::ease::out_quad(u)
        })
    }

    pub(crate) fn popover(&self) -> Option<&Popover> {
        self.popover.as_ref()
    }

    pub(crate) fn tab(&self) -> usize {
        self.emoji.tab
    }

    pub(crate) fn scroll(&self) -> f32 {
        self.emoji.scroll
    }

    /// How many emoji the tab has.
    pub(crate) fn emoji_count(&self) -> usize {
        match self.emoji.tab {
            0 => self.emoji.recents.len(),
            tab => category(tab - 1).len(),
        }
    }

    pub(crate) fn emoji_at(&self, i: usize) -> Option<&str> {
        match self.emoji.tab {
            0 => self.emoji.recents.get(i).map(String::as_str),
            tab => category(tab - 1).get(i).copied(),
        }
    }

    fn most_scroll(&self) -> f32 {
        self.layout().grid.map_or(0.0, |g| g.most(self.emoji_count()))
    }

    fn accents_of(&self, key: &Key) -> Option<&'static [&'static str]> {
        (key.does == Does::Type && !self.mods.shortcut()).then(|| layout::accents(key.label))?
    }

    // ===== where =====

    /// The room a key takes what is touched in.
    fn room(&self, at: Rectangle) -> Rectangle {
        let (x, y) = self.layout().gap;
        Rectangle { x: at.x - x, y: at.y - y, width: at.width + 2.0 * x, height: at.height + 2.0 * y }
    }

    fn hit(&self, at: Point) -> Target {
        let l = self.layout();
        for (button, on) in [(l.hide, Target::Hide), (l.resize, Target::Resize)] {
            // A finger is larger than they are.
            let room = Rectangle { x: button.x - 10.0, y: 0.0, width: button.width + 20.0, height: l.handle.height };
            if room.contains(at) {
                return on;
            }
        }
        if l.handle.contains(at) {
            return Target::Handle;
        }
        if let Some(g) = &l.grid {
            if (0..layout::TABS).any(|i| g.tab_at(i).contains(at)) {
                return Target::Tab((((at.x - g.tabs.x) / g.tab_at(0).width) as usize).min(layout::TABS - 1));
            }
            if g.at.contains(at) {
                return Target::Grid(self.cell(g, at));
            }
        }
        // The nearest one: between two rows that do not line up, too.
        let near = |k: &Key| {
            let dx = (k.at.x - at.x).max(at.x - k.at.x - k.at.width).max(0.0);
            let dy = (k.at.y - at.y).max(at.y - k.at.y - k.at.height).max(0.0);
            dx.hypot(dy)
        };
        l.keys
            .iter()
            .enumerate()
            .map(|(i, k)| (i, near(k)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, d)| *d <= 12.0)
            .map_or(Target::Nothing, |(i, _)| Target::Key(i))
    }

    fn cell(&self, g: &Grid, at: Point) -> Option<usize> {
        let column = ((at.x - g.at.x) / g.cell_width()).max(0.0) as usize;
        let row = ((at.y - g.at.y + self.emoji.scroll) / g.row).max(0.0) as usize;
        let i = row * g.columns + column.min(g.columns - 1);
        (i < self.emoji_count()).then_some(i)
    }

    /// Whether `at` is still on `on`.
    fn holds(&self, on: Target, at: Point) -> bool {
        let l = self.layout();
        match on {
            // As far as it could have been taken from.
            Target::Key(k) => self.room(l.keys[k].at).contains(at) || self.hit(at) == on,
            Target::Hide | Target::Resize | Target::Tab(_) => self.hit(at) == on,
            Target::Grid(i) => l.grid.is_some_and(|g| g.at.contains(at) && self.cell(&g, at) == i),
            Target::Handle => true,
            Target::Nothing => false,
        }
    }
}

/// The emoji of a category.
fn category(i: usize) -> &'static [&'static str] {
    use std::sync::OnceLock;
    static ALL: OnceLock<Vec<Vec<&'static str>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let of = |c: usize| lume_emoji::EMOJIS.iter().filter(|e| e.3 as usize == c).map(|e| e.0).collect();
        (0..lume_emoji::CATEGORIES.len()).map(of).collect()
    });
    all.get(i).map_or(&[], Vec::as_slice)
}

#[cfg(test)]
mod tests;
