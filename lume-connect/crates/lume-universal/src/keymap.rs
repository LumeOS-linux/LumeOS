//! evdev `KEY_*` codes (what libinput gives the compositor) to USB HID keyboard
//! usages: the inverse of Linux `hid_keyboard[]`, so the Android kernel turns
//! each usage back into the same evdev code and Android applies the physical
//! keyboard layout the user picked there (ABNT2 included).

use crate::hid::KeyboardReport;

/// Modifier bit for an evdev code (Ctrl, Shift, Alt, Meta; left then right).
pub fn modifier_bit(code: u32) -> Option<u8> {
    Some(match code {
        29 => 0x01,  // LEFTCTRL
        42 => 0x02,  // LEFTSHIFT
        56 => 0x04,  // LEFTALT
        125 => 0x08, // LEFTMETA
        97 => 0x10,  // RIGHTCTRL
        54 => 0x20,  // RIGHTSHIFT
        100 => 0x40, // RIGHTALT
        126 => 0x80, // RIGHTMETA
        _ => return None,
    })
}

/// HID usage (Keyboard page) for a non-modifier evdev code.
pub fn usage(code: u32) -> Option<u8> {
    const LETTERS: [(u32, u8); 26] = [
        (30, 0x04), // A
        (48, 0x05),
        (46, 0x06),
        (32, 0x07),
        (18, 0x08),
        (33, 0x09),
        (34, 0x0a),
        (35, 0x0b),
        (23, 0x0c),
        (36, 0x0d),
        (37, 0x0e),
        (38, 0x0f),
        (50, 0x10),
        (49, 0x11),
        (24, 0x12),
        (25, 0x13),
        (16, 0x14),
        (19, 0x15),
        (31, 0x16),
        (20, 0x17),
        (22, 0x18),
        (47, 0x19),
        (17, 0x1a),
        (45, 0x1b),
        (21, 0x1c),
        (44, 0x1d), // Z
    ];
    if let Some(&(_, u)) = LETTERS.iter().find(|(c, _)| *c == code) {
        return Some(u);
    }
    Some(match code {
        2..=10 => 0x1e + (code - 2) as u8, // 1..9
        11 => 0x27,                        // 0
        28 => 0x28,                        // ENTER
        1 => 0x29,                         // ESC
        14 => 0x2a,                        // BACKSPACE
        15 => 0x2b,                        // TAB
        57 => 0x2c,                        // SPACE
        12 => 0x2d,                        // MINUS
        13 => 0x2e,                        // EQUAL
        26 => 0x2f,                        // LEFTBRACE
        27 => 0x30,                        // RIGHTBRACE
        43 => 0x31,                        // BACKSLASH (also the non-US # key)
        39 => 0x33,                        // SEMICOLON
        40 => 0x34,                        // APOSTROPHE
        41 => 0x35,                        // GRAVE
        51 => 0x36,                        // COMMA
        52 => 0x37,                        // DOT
        53 => 0x38,                        // SLASH
        58 => 0x39,                        // CAPSLOCK
        59..=68 => 0x3a + (code - 59) as u8, // F1..F10
        87 => 0x44,                        // F11
        88 => 0x45,                        // F12
        99 => 0x46,                        // SYSRQ
        70 => 0x47,                        // SCROLLLOCK
        119 => 0x48,                       // PAUSE
        110 => 0x49,                       // INSERT
        102 => 0x4a,                       // HOME
        104 => 0x4b,                       // PAGEUP
        111 => 0x4c,                       // DELETE
        107 => 0x4d,                       // END
        109 => 0x4e,                       // PAGEDOWN
        106 => 0x4f,                       // RIGHT
        105 => 0x50,                       // LEFT
        108 => 0x51,                       // DOWN
        103 => 0x52,                       // UP
        69 => 0x53,                        // NUMLOCK
        98 => 0x54,                        // KPSLASH
        55 => 0x55,                        // KPASTERISK
        74 => 0x56,                        // KPMINUS
        78 => 0x57,                        // KPPLUS
        96 => 0x58,                        // KPENTER
        79 => 0x59,                        // KP1
        80 => 0x5a,
        81 => 0x5b,
        75 => 0x5c,
        76 => 0x5d,
        77 => 0x5e,
        71 => 0x5f,
        72 => 0x60,
        73 => 0x61, // KP9
        82 => 0x62, // KP0
        83 => 0x63, // KPDOT
        86 => 0x64, // 102ND (the extra key left of Z on ISO/ABNT2)
        127 => 0x65, // COMPOSE (menu)
        116 => 0x66, // POWER
        117 => 0x67, // KPEQUAL
        183..=194 => 0x68 + (code - 183) as u8, // F13..F24
        134 => 0x74, // OPEN
        138 => 0x75, // HELP
        130 => 0x76, // PROPS
        132 => 0x77, // FRONT
        128 => 0x78, // STOP
        129 => 0x79, // AGAIN
        131 => 0x7a, // UNDO
        137 => 0x7b, // CUT
        133 => 0x7c, // COPY
        135 => 0x7d, // PASTE
        136 => 0x7e, // FIND
        113 => 0x7f, // MUTE
        115 => 0x80, // VOLUMEUP
        114 => 0x81, // VOLUMEDOWN
        121 => 0x85, // KPCOMMA (ABNT2 keypad)
        89 => 0x87,  // RO (ABNT2 /? key)
        93 => 0x88,  // KATAKANAHIRAGANA
        124 => 0x89, // YEN
        92 => 0x8a,  // HENKAN
        94 => 0x8b,  // MUHENKAN
        95 => 0x8c,  // KPJPCOMMA
        122 => 0x90, // HANGEUL
        123 => 0x91, // HANJA
        _ => return None,
    })
}

/// Pressed-key state turned into boot keyboard reports. Keys beyond six are
/// kept and fill in as others are released (no phantom "rollover" report).
#[derive(Debug, Default, Clone)]
pub struct KeyState {
    modifiers: u8,
    pressed: Vec<u8>,
}

impl KeyState {
    /// Applies one evdev key event; returns the new report if it changed.
    pub fn apply(&mut self, code: u32, pressed: bool) -> Option<KeyboardReport> {
        let before = self.report();
        if let Some(bit) = modifier_bit(code) {
            if pressed {
                self.modifiers |= bit;
            } else {
                self.modifiers &= !bit;
            }
        } else if let Some(u) = usage(code) {
            self.pressed.retain(|&k| k != u);
            if pressed {
                self.pressed.push(u);
            }
        }
        let after = self.report();
        (after != before).then_some(after)
    }

    pub fn report(&self) -> KeyboardReport {
        let mut keys = [0u8; 6];
        for (slot, k) in keys.iter_mut().zip(self.pressed.iter()) {
            *slot = *k;
        }
        KeyboardReport {
            modifiers: self.modifiers,
            keys,
        }
    }

    pub fn any_down(&self) -> bool {
        self.modifiers != 0 || !self.pressed.is_empty()
    }

    pub fn clear(&mut self) {
        self.modifiers = 0;
        self.pressed.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn usages_are_unique_and_cover_the_main_block() {
        let mut seen = HashSet::new();
        for code in 0..256u32 {
            if let Some(u) = usage(code) {
                assert!(seen.insert(u), "usage {u:#x} mapped twice (code {code})");
                assert!(modifier_bit(code).is_none());
            }
        }
        // Every key of a 105-key ABNT2 board except the modifiers.
        for code in (1..=58).chain(59..=70).chain([86, 87, 88, 89, 121]) {
            if modifier_bit(code).is_none() {
                assert!(usage(code).is_some(), "evdev {code} has no usage");
            }
        }
        assert_eq!(usage(30), Some(0x04)); // A
        assert_eq!(usage(44), Some(0x1d)); // Z
        assert_eq!(usage(2), Some(0x1e)); // 1
        assert_eq!(usage(11), Some(0x27)); // 0
        assert_eq!(usage(68), Some(0x43)); // F10
        assert_eq!(usage(194), Some(0x73)); // F24
    }

    #[test]
    fn key_state_builds_reports_and_rolls_over() {
        let mut ks = KeyState::default();
        assert_eq!(ks.apply(42, true).unwrap().bytes(), [2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            ks.apply(30, true).unwrap().bytes(),
            [2, 0, 4, 0, 0, 0, 0, 0]
        );
        // Repeat press changes nothing.
        assert!(ks.apply(30, true).is_none());
        for code in [48, 46, 32, 18, 33, 34] {
            ks.apply(code, true);
        }
        // Seven letters down: the report holds the first six.
        assert_eq!(ks.report().keys, [4, 5, 6, 7, 8, 9]);
        ks.apply(30, false);
        assert_eq!(ks.report().keys, [5, 6, 7, 8, 9, 0x0a]);
        assert!(ks.any_down());
        ks.clear();
        assert_eq!(ks.report().bytes(), [0; 8]);
        assert!(ks.apply(999, true).is_none());
    }
}
