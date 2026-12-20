//! HID devices created on the Android side through `/system/bin/hid -`, the
//! stock AOSP tool (`frameworks/base/cmds/hid`, in `base_system.mk`) that turns
//! JSON commands on stdin into `/dev/uhid` writes. Running it as `adb shell`
//! gives it uid 2000, which may open `/dev/uhid`, so nothing is installed on
//! the device.
//!
//! The tool parses numbers with `Integer.decode(nextString())`, so plain
//! decimal JSON numbers are accepted; one device per process, alive until
//! stdin closes.

use std::fmt::Write as _;

/// pid.codes test vendor: no Android key layout or IDC file matches it, so the
/// generic layouts apply (the user's chosen physical keyboard layout included).
pub const VENDOR_ID: u16 = 0x1209;
pub const MOUSE_PRODUCT_ID: u16 = 0x4c4d;
pub const KEYBOARD_PRODUCT_ID: u16 = 0x4c4b;

/// 5 buttons, 16-bit relative X/Y, wheel and horizontal pan (AC Pan).
/// Report (7 bytes): buttons, x lo, x hi, y lo, y hi, wheel, pan.
pub const MOUSE_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x02, // Usage (Mouse)
    0xa1, 0x01, // Collection (Application)
    0x09, 0x01, //   Usage (Pointer)
    0xa1, 0x00, //   Collection (Physical)
    0x05, 0x09, //     Usage Page (Button)
    0x19, 0x01, //     Usage Minimum (1)
    0x29, 0x05, //     Usage Maximum (5)
    0x15, 0x00, //     Logical Minimum (0)
    0x25, 0x01, //     Logical Maximum (1)
    0x95, 0x05, //     Report Count (5)
    0x75, 0x01, //     Report Size (1)
    0x81, 0x02, //     Input (Data, Var, Abs)
    0x95, 0x01, //     Report Count (1)
    0x75, 0x03, //     Report Size (3)
    0x81, 0x01, //     Input (Const)
    0x05, 0x01, //     Usage Page (Generic Desktop)
    0x09, 0x30, //     Usage (X)
    0x09, 0x31, //     Usage (Y)
    0x16, 0x01, 0x80, // Logical Minimum (-32767)
    0x26, 0xff, 0x7f, // Logical Maximum (32767)
    0x75, 0x10, //     Report Size (16)
    0x95, 0x02, //     Report Count (2)
    0x81, 0x06, //     Input (Data, Var, Rel)
    0x09, 0x38, //     Usage (Wheel)
    0x15, 0x81, //     Logical Minimum (-127)
    0x25, 0x7f, //     Logical Maximum (127)
    0x75, 0x08, //     Report Size (8)
    0x95, 0x01, //     Report Count (1)
    0x81, 0x06, //     Input (Data, Var, Rel)
    0x05, 0x0c, //     Usage Page (Consumer)
    0x0a, 0x38, 0x02, // Usage (AC Pan)
    0x15, 0x81, //     Logical Minimum (-127)
    0x25, 0x7f, //     Logical Maximum (127)
    0x75, 0x08, //     Report Size (8)
    0x95, 0x01, //     Report Count (1)
    0x81, 0x06, //     Input (Data, Var, Rel)
    0xc0, //   End Collection
    0xc0, // End Collection
];

/// Boot-style keyboard: modifier byte, reserved byte, 6 usages (0..=0xff, so
/// F13–F24 and the ABNT2/JIS keys fit). No LED output report: nothing to answer.
pub const KEYBOARD_DESCRIPTOR: &[u8] = &[
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x06, // Usage (Keyboard)
    0xa1, 0x01, // Collection (Application)
    0x05, 0x07, //   Usage Page (Keyboard)
    0x19, 0xe0, //   Usage Minimum (Left Control)
    0x29, 0xe7, //   Usage Maximum (Right GUI)
    0x15, 0x00, //   Logical Minimum (0)
    0x25, 0x01, //   Logical Maximum (1)
    0x75, 0x01, //   Report Size (1)
    0x95, 0x08, //   Report Count (8)
    0x81, 0x02, //   Input (Data, Var, Abs)
    0x95, 0x01, //   Report Count (1)
    0x75, 0x08, //   Report Size (8)
    0x81, 0x01, //   Input (Const)
    0x19, 0x00, //   Usage Minimum (0)
    0x2a, 0xff, 0x00, // Usage Maximum (255)
    0x15, 0x00, //   Logical Minimum (0)
    0x26, 0xff, 0x00, // Logical Maximum (255)
    0x75, 0x08, //   Report Size (8)
    0x95, 0x06, //   Report Count (6)
    0x81, 0x00, //   Input (Data, Array)
    0xc0, // End Collection
];

pub const MOUSE_BUTTONS: [u32; 5] = [0x110, 0x111, 0x112, 0x113, 0x114];

/// Bit of an evdev `BTN_*` code in the mouse report (left, right, middle, side, extra).
pub fn mouse_button_bit(code: u32) -> Option<u8> {
    MOUSE_BUTTONS
        .iter()
        .position(|&c| c == code)
        .map(|i| 1u8 << i)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseReport {
    pub buttons: u8,
    pub dx: i16,
    pub dy: i16,
    pub wheel: i8,
    pub pan: i8,
}

impl MouseReport {
    pub fn bytes(&self) -> [u8; 7] {
        let x = self.dx.to_le_bytes();
        let y = self.dy.to_le_bytes();
        [
            self.buttons,
            x[0],
            x[1],
            y[0],
            y[1],
            self.wheel as u8,
            self.pan as u8,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyboardReport {
    pub modifiers: u8,
    pub keys: [u8; 6],
}

impl KeyboardReport {
    pub fn bytes(&self) -> [u8; 8] {
        let k = self.keys;
        [self.modifiers, 0, k[0], k[1], k[2], k[3], k[4], k[5]]
    }
}

fn push_array(out: &mut String, data: &[u8]) {
    out.push('[');
    for (i, b) in data.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{b}");
    }
    out.push(']');
}

/// `register` line for one device (`id` is local to its `hid` process).
pub fn register_line(id: u8, name: &str, product: u16, descriptor: &[u8]) -> String {
    let mut s = String::with_capacity(64 + descriptor.len() * 4);
    let _ = write!(
        s,
        "{{\"id\":{id},\"command\":\"register\",\"name\":{},\"vid\":{VENDOR_ID},\"pid\":{product},\"bus\":\"usb\",\"descriptor\":",
        serde_json::Value::String(name.to_string())
    );
    push_array(&mut s, descriptor);
    s.push_str("}\n");
    s
}

pub fn report_line(id: u8, report: &[u8]) -> String {
    let mut s = String::with_capacity(48 + report.len() * 4);
    let _ = write!(s, "{{\"id\":{id},\"command\":\"report\",\"report\":");
    push_array(&mut s, report);
    s.push_str("}\n");
    s
}

/// Holds back the following reports of this device by `ms` (the tool keeps a
/// per-device send time). Used once after `register`, so the first reports do
/// not reach the kernel before Android has opened the new input device.
pub fn delay_line(id: u8, ms: u32) -> String {
    format!("{{\"id\":{id},\"command\":\"delay\",\"duration\":{ms}}}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walks a report descriptor and sums the input bits, so a descriptor and
    /// its report struct can never disagree on size.
    fn input_report_bits(desc: &[u8]) -> usize {
        let (mut size, mut count, mut bits) = (0usize, 0usize, 0usize);
        let mut i = 0;
        while i < desc.len() {
            let prefix = desc[i];
            let len = match prefix & 0x03 {
                3 => 4,
                n => n as usize,
            };
            let data = &desc[i + 1..i + 1 + len];
            let value = data
                .iter()
                .rev()
                .fold(0usize, |acc, b| (acc << 8) | *b as usize);
            match prefix & 0xfc {
                0x74 => size = value,
                0x94 => count = value,
                0x80 => bits += size * count,
                _ => {}
            }
            i += 1 + len;
        }
        bits
    }

    #[test]
    fn descriptors_match_their_reports() {
        assert_eq!(input_report_bits(MOUSE_DESCRIPTOR), 7 * 8);
        assert_eq!(input_report_bits(KEYBOARD_DESCRIPTOR), 8 * 8);
        // Balanced collections.
        for d in [MOUSE_DESCRIPTOR, KEYBOARD_DESCRIPTOR] {
            let open = d.windows(2).filter(|w| w[0] == 0xa1).count();
            let close = d.iter().filter(|&&b| b == 0xc0).count();
            assert_eq!(open, close);
        }
    }

    #[test]
    fn mouse_report_is_little_endian_and_signed() {
        let r = MouseReport {
            buttons: 0b101,
            dx: -2,
            dy: 300,
            wheel: -1,
            pan: 1,
        };
        assert_eq!(r.bytes(), [5, 0xfe, 0xff, 0x2c, 0x01, 0xff, 1]);
        assert_eq!(mouse_button_bit(0x110), Some(1));
        assert_eq!(mouse_button_bit(0x114), Some(16));
        assert_eq!(mouse_button_bit(0x115), None);
    }

    #[test]
    fn json_lines_are_what_the_hid_tool_reads() {
        let reg = register_line(1, "Lume \"Mouse\"", MOUSE_PRODUCT_ID, &[5, 1]);
        assert_eq!(
            reg,
            "{\"id\":1,\"command\":\"register\",\"name\":\"Lume \\\"Mouse\\\"\",\"vid\":4617,\"pid\":19533,\"bus\":\"usb\",\"descriptor\":[5,1]}\n"
        );
        let v: serde_json::Value = serde_json::from_str(reg.trim()).unwrap();
        assert_eq!(v["descriptor"], serde_json::json!([5, 1]));
        assert_eq!(
            report_line(2, &[0, 0, 4, 0, 0, 0, 0, 0]),
            "{\"id\":2,\"command\":\"report\",\"report\":[0,0,4,0,0,0,0,0]}\n"
        );
        let d: serde_json::Value = serde_json::from_str(delay_line(1, 150).trim()).unwrap();
        assert_eq!(d["duration"], 150);
    }
}
