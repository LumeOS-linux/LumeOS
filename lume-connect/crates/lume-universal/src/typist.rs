//! Keys for a device that takes text and not a keyboard ([`crate::channel::Inject::Touch`]): the
//! desktop's own layout turns them into text here, dead keys and AltGr included, and a held key
//! repeats as on the desktop. Shortcuts and the keys that are no text go as keys.

use std::time::Duration;

use xkbcommon::xkb::{self, compose};

use crate::channel::{ToDevice, mods};

/// The keyboard of the desktop session, as the compositor gives it to every app.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layout {
    /// XKB keymap text; `None`: the system's default layout.
    pub keymap: Option<String>,
    /// Characters per second (0: no repeat) and delay before the first, if told.
    pub repeat: Option<(u32, Duration)>,
}

pub struct Typist {
    state: xkb::State,
    compose: Option<compose::State>,
    rate: u32,
    delay: Duration,
    /// Keys down that went as keys, with what they went with.
    down: Vec<u32>,
    /// The key that repeats: what it sends, and when again.
    held: Option<(u32, ToDevice, Duration)>,
}

// SAFETY: the libxkbcommon objects are reachable only through this struct (the context and the
// keymap they refer to have no other owner), so their plain reference counts are only ever
// touched by the thread that has it.
unsafe impl Send for Typist {}

/// Nothing pressed, Num Lock on: the keypad types digits, as on most desktops.
fn fresh(keymap: &xkb::Keymap) -> xkb::State {
    let mut state = xkb::State::new(keymap);
    let num = keymap.mod_get_index(xkb::MOD_NAME_NUM);
    if num < 32 {
        state.update_mask(0, 0, 1 << num, 0, 0, 0);
    }
    state
}

const CONTROL: [(&str, u8); 4] = [
    (xkb::MOD_NAME_SHIFT, mods::SHIFT),
    (xkb::MOD_NAME_CTRL, mods::CTRL),
    (xkb::MOD_NAME_ALT, mods::ALT),
    (xkb::MOD_NAME_LOGO, mods::META),
];

impl Typist {
    pub fn new(layout: &Layout) -> Option<Self> {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = layout
            .keymap
            .clone()
            .and_then(|k| xkb::Keymap::new_from_string(&ctx, k, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS))
            .or_else(|| xkb::Keymap::new_from_names(&ctx, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS))?;
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .find_map(|k| std::env::var_os(k).filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "en_US.UTF-8".into());
        let compose = compose::Table::new_from_locale(&ctx, &locale, compose::COMPILE_NO_FLAGS)
            .ok()
            .map(|t| compose::State::new(&t, compose::STATE_NO_FLAGS));
        let (rate, delay) = layout.repeat.unwrap_or((25, Duration::from_millis(600)));
        Some(Self {
            state: fresh(&keymap),
            compose,
            rate,
            delay,
            down: Vec::new(),
            held: None,
        })
    }

    fn mods(&self) -> u8 {
        CONTROL
            .iter()
            .filter(|(name, _)| self.state.mod_name_is_active(*name, xkb::STATE_MODS_EFFECTIVE))
            .fold(0, |m, (_, bit)| m | bit)
    }

    /// evdev key `code` went down or up.
    pub fn key(&mut self, code: u32, pressed: bool, now: Duration) -> Vec<ToDevice> {
        let kc = xkb::Keycode::new(code + 8);
        if !pressed {
            self.state.update_key(kc, xkb::KeyDirection::Up);
            if self.held.as_ref().is_some_and(|(c, ..)| *c == code) {
                self.held = None;
            }
            let was = self.down.len();
            self.down.retain(|c| *c != code);
            if self.down.len() == was {
                return Vec::new();
            }
            return vec![ToDevice::Key { code: code as u16, mods: self.mods(), pressed: false }];
        }
        let sent = self.press(code, kc);
        let repeats = self.state.get_keymap().key_repeats(kc);
        self.state.update_key(kc, xkb::KeyDirection::Down);
        if let Some(m) = &sent {
            if matches!(m, ToDevice::Key { .. }) && !self.down.contains(&code) {
                self.down.push(code);
            }
            self.held = (repeats && self.rate > 0).then(|| (code, m.clone(), now + self.delay));
        }
        sent.into_iter().collect()
    }

    fn press(&mut self, code: u32, kc: xkb::Keycode) -> Option<ToDevice> {
        let sym = self.state.key_get_one_sym(kc);
        let m = self.mods();
        let shortcut = m & (mods::CTRL | mods::ALT | mods::META) != 0;
        if !shortcut && let Some(c) = self.compose.as_mut() {
            c.feed(sym);
            match c.status() {
                compose::Status::Composing => return None,
                compose::Status::Composed => {
                    let text = c.utf8();
                    c.reset();
                    return text.filter(|t| !t.is_empty()).map(ToDevice::Text);
                }
                compose::Status::Cancelled => {
                    c.reset();
                    return None;
                }
                compose::Status::Nothing => {}
            }
        }
        // A modifier alone is only what the others go with.
        if sym.is_modifier_key() {
            return None;
        }
        let text = self.state.key_get_utf8(kc);
        if !shortcut && !text.is_empty() && !text.chars().any(char::is_control) {
            return Some(ToDevice::Text(text));
        }
        Some(ToDevice::Key { code: u16::try_from(code).ok()?, mods: m, pressed: true })
    }

    pub fn deadline(&self) -> Option<Duration> {
        self.held.as_ref().map(|(_, _, t)| *t)
    }

    /// What a held key sends again now.
    pub fn tick(&mut self, now: Duration) -> Option<ToDevice> {
        let (_, m, at) = self.held.as_mut()?;
        if now < *at {
            return None;
        }
        // From now, not from when it was due: a stall never comes out as a burst.
        *at = now + Duration::from_secs(1) / self.rate.max(1);
        Some(m.clone())
    }

    /// The visit is over: what went as keys comes up, and nothing is remembered.
    pub fn release(&mut self) -> Vec<ToDevice> {
        self.held = None;
        if let Some(c) = self.compose.as_mut() {
            c.reset();
        }
        let keymap = self.state.get_keymap();
        self.state = fresh(&keymap);
        std::mem::take(&mut self.down)
            .into_iter()
            .map(|c| ToDevice::Key { code: c as u16, mods: 0, pressed: false })
            .collect()
    }
}

/// Asks the compositor for its keyboard, as any app does. Blocking: at most a moment, off the
/// main loop.
pub fn session_layout() -> Option<Layout> {
    use std::io::Read;
    use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

    #[derive(Default)]
    struct Got(Layout);
    impl Dispatch<wl_registry::WlRegistry, ()> for Got {
        fn event(_: &mut Self, reg: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, version } = e
                && interface == "wl_seat"
            {
                reg.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), q, ());
            }
        }
    }
    impl Dispatch<wl_seat::WlSeat, ()> for Got {
        fn event(_: &mut Self, seat: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, q: &QueueHandle<Self>) {
            if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e
                && c.contains(wl_seat::Capability::Keyboard)
            {
                seat.get_keyboard(q, ());
            }
        }
    }
    impl Dispatch<wl_keyboard::WlKeyboard, ()> for Got {
        fn event(me: &mut Self, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            match e {
                wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                    // Its own offset: the descriptor may be shared with the other apps'.
                    let mut raw = vec![0u8; (size as usize).min(1 << 20)];
                    let f = std::fs::File::from(fd);
                    let read = std::os::unix::fs::FileExt::read_at(&f, &mut raw, 0).or_else(|_| (&f).read(&mut raw));
                    if let Ok(n) = read {
                        raw.truncate(n);
                        raw.truncate(raw.iter().position(|b| *b == 0).unwrap_or(raw.len()));
                        me.0.keymap = String::from_utf8(raw).ok().filter(|k| !k.is_empty());
                    }
                }
                wl_keyboard::Event::RepeatInfo { rate, delay } => {
                    me.0.repeat = Some((rate.clamp(0, 100) as u32, Duration::from_millis(delay.clamp(100, 5000) as u64)));
                }
                _ => {}
            }
        }
    }
    let conn = Connection::connect_to_env().ok()?;
    let mut queue = conn.new_event_queue();
    conn.display().get_registry(&queue.handle(), ());
    let mut got = Got::default();
    // The registry, the seat, the keyboard: one round each.
    for _ in 0..4 {
        queue.roundtrip(&mut got).ok()?;
        if got.0.keymap.is_some() && got.0.repeat.is_some() {
            break;
        }
    }
    got.0.keymap.is_some().then_some(got.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    fn br() -> Typist {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let k = xkb::Keymap::new_from_names(&ctx, "", "pc105", "br", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS).unwrap();
        Typist::new(&Layout {
            keymap: Some(k.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)),
            repeat: Some((20, ms(300))),
        })
        .unwrap()
    }

    fn tap(t: &mut Typist, code: u32) -> Vec<ToDevice> {
        let mut out = t.key(code, true, ms(0));
        out.extend(t.key(code, false, ms(1)));
        out
    }

    fn text(s: &str) -> Vec<ToDevice> {
        vec![ToDevice::Text(s.into())]
    }

    #[test]
    fn the_desktops_layout_types_accents_and_capitals() {
        let mut t = br();
        assert_eq!(tap(&mut t, 30), text("a"));
        // KEY_SEMICOLON is ç on ABNT2; with Shift, Ç.
        assert_eq!(tap(&mut t, 39), text("ç"));
        assert!(t.key(42, true, ms(0)).is_empty());
        assert_eq!(tap(&mut t, 39), text("Ç"));
        assert!(t.key(42, false, ms(0)).is_empty());
        // KEY_LEFTBRACE is the dead acute.
        assert!(tap(&mut t, 26).is_empty());
        assert_eq!(tap(&mut t, 30), text("á"));
        assert_eq!(tap(&mut t, 57), text(" "));
        // KEY_KP1.
        assert_eq!(tap(&mut t, 79), text("1"));
    }

    #[test]
    fn shortcuts_and_keys_without_text_go_as_keys_and_come_up() {
        let mut t = br();
        let key = |code, mods, pressed| ToDevice::Key { code, mods, pressed };
        assert_eq!(tap(&mut t, 28), [key(28, 0, true), key(28, 0, false)]);
        assert_eq!(tap(&mut t, 14), [key(14, 0, true), key(14, 0, false)]);
        t.key(29, true, ms(0));
        assert_eq!(t.key(46, true, ms(0)), [key(46, mods::CTRL, true)]);
        // The visit ends with both down: C comes up, and Ctrl is forgotten.
        assert_eq!(t.release(), [key(46, 0, false)]);
        assert_eq!(tap(&mut t, 46), text("c"));
        assert!(t.release().is_empty());
    }

    #[test]
    fn a_held_key_repeats_until_it_comes_up() {
        let mut t = br();
        assert_eq!(t.key(30, true, ms(0)), text("a"));
        assert_eq!(t.deadline(), Some(ms(300)));
        assert_eq!(t.tick(ms(299)), None);
        assert_eq!(t.tick(ms(300)), Some(ToDevice::Text("a".into())));
        assert_eq!(t.deadline(), Some(ms(350)));
        // After a stall, one and not a burst.
        assert!(t.tick(ms(2000)).is_some());
        assert_eq!(t.tick(ms(2001)), None);
        // Shift held with it is no key of its own; another key takes the repeat over.
        t.key(42, true, ms(2002));
        assert!(t.deadline().is_some());
        t.key(30, false, ms(2003));
        assert_eq!(t.deadline(), None);
    }
}
