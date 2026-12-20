//! Virtual Linux `/dev/uinput` devices for Lume Sidecar:
//!
//! 1. **Lume Sidecar Touch** — 10-finger Type B multitouch screen (`INPUT_PROP_DIRECT`,
//!    `ABS_MT_SLOT`, `ABS_MT_TRACKING_ID`, `ABS_MT_POSITION_X/Y`, `ABS_MT_PRESSURE`,
//!    `ABS_MT_TOUCH_MAJOR`) mapped 1:1 to the virtual Hyprland output.
//! 2. **Lume Sidecar Stylus** — active pen / S-Pen digitizer (`BTN_TOOL_PEN`,
//!    `BTN_TOOL_RUBBER`, `BTN_TOUCH`, `BTN_STYLUS`, `BTN_STYLUS2`, `ABS_X/Y`,
//!    `ABS_PRESSURE`, `ABS_TILT_X/Y`, `ABS_DISTANCE`).
//! 3. **Lume Sidecar Input** — relative mouse + high-res scroll + full keyboard
//!    (powers Artemis-inspired Natural Trackpad mode and Sidecar modifier sidebar).
//!
//! All active contacts, pen proximity, buttons, and held keys are cleanly released
//! when the [`InputInjector`] is dropped so no stuck input state can ever persist.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;

use tracing::{debug, warn};

use crate::protocol::{
    KeyPacket, MAX_TOUCH_POINTS, PointerKind, PointerPacket, StylusAction, StylusPacket,
    StylusTool, TouchAction, TouchPoint,
};

pub const TOUCH_DEVICE_NAME: &str = "Lume Sidecar Touch";
pub const STYLUS_DEVICE_NAME: &str = "Lume Sidecar Stylus";
pub const POINTER_KBD_DEVICE_NAME: &str = "Lume Sidecar Input";

const ABS_MAX_COORD: i32 = 65535;
const ABS_MAX_PRESSURE: i32 = 4095;

// Linux input event types
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;

// Properties
const INPUT_PROP_DIRECT: libc::c_ulong = 0x01;
const INPUT_PROP_POINTER: libc::c_ulong = 0x00;

// Relative axes
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

// Absolute axes
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_PRESSURE: u16 = 0x18;
const ABS_DISTANCE: u16 = 0x19;
const ABS_TILT_X: u16 = 0x1a;
const ABS_TILT_Y: u16 = 0x1b;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_TOUCH_MAJOR: u16 = 0x30;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_PRESSURE: u16 = 0x3a;

// Buttons
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

const BTN_TOOL_PEN: u16 = 0x140;
const BTN_TOOL_RUBBER: u16 = 0x141;
const BTN_TOUCH: u16 = 0x14a;
const BTN_STYLUS: u16 = 0x14b;
const BTN_STYLUS2: u16 = 0x14c;

// uinput ioctl numbers (Linux x86_64 / aarch64 ABI: _IO('U', n), _IOW('U', n, T))
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503; // _IOW('U', 3, uinput_setup [92 bytes])
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504; // _IOW('U', 4, uinput_abs_setup [28 bytes])
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564; // _IOW('U', 100, int)
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565; // _IOW('U', 101, int)
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566; // _IOW('U', 102, int)
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567; // _IOW('U', 103, int)
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556e; // _IOW('U', 110, int)
const UI_SET_PHYS: libc::c_ulong = 0x4008_556c; // _IOW('U', 108, char*)

const BUS_VIRTUAL: u16 = 0x06;
const LUME_VENDOR_ID: u16 = 0x1d6b; // Linux Foundation virtual ID

#[repr(C)]
#[derive(Clone, Copy)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsinfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    ev_type: u16,
    code: u16,
    value: i32,
}

fn ioctl_int(fd: i32, req: libc::c_ulong, val: i32) -> std::io::Result<()> {
    // SAFETY: valid open /dev/uinput file descriptor and standard Linux uinput ioctl.
    let rc = unsafe { libc::ioctl(fd, req, val) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn ioctl_abs(fd: i32, code: u16, min: i32, max: i32, resolution: i32) -> std::io::Result<()> {
    ioctl_int(fd, UI_SET_ABSBIT, code as i32)?;
    let setup = UinputAbsSetup {
        code,
        _pad: 0,
        absinfo: InputAbsinfo {
            value: 0,
            minimum: min,
            maximum: max,
            fuzz: 0,
            flat: 0,
            resolution,
        },
    };
    // SAFETY: setup matches Linux kernel `struct uinput_abs_setup` (28 bytes).
    let rc = unsafe { libc::ioctl(fd, UI_ABS_SETUP, &setup as *const UinputAbsSetup) };
    if rc < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The names, product id and `phys` of the touch and pen devices of a session.
///
/// `lume-comp` sends a Sidecar session's touch and pen to its output by their names, and libinput
/// pairs a pen with its touch screen (palm rejection) only when both have the same vendor, product
/// and `phys`. Two sessions need two `phys`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceNames {
    pub touch: String,
    pub pen: String,
    pub touch_product: u16,
    pub pen_product: u16,
    pub phys: Option<String>,
}

impl Default for DeviceNames {
    fn default() -> Self {
        Self {
            touch: TOUCH_DEVICE_NAME.into(),
            pen: STYLUS_DEVICE_NAME.into(),
            touch_product: 0x5101,
            pen_product: 0x5102,
            phys: None,
        }
    }
}

impl DeviceNames {
    /// The devices `lume-comp` asked for in session `id`.
    pub fn for_session(id: u32, touch: &str, pen: &str) -> Self {
        Self {
            touch: touch.into(),
            pen: pen.into(),
            touch_product: 0x5101,
            pen_product: 0x5101,
            phys: Some(format!("lume-sidecar/session{id}")),
        }
    }
}

fn set_phys(fd: i32, phys: &str) -> std::io::Result<()> {
    let c = std::ffi::CString::new(phys)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "phys has a NUL"))?;
    // SAFETY: UI_SET_PHYS takes a NUL-terminated string, read before the call returns.
    let rc = unsafe { libc::ioctl(fd, UI_SET_PHYS, c.as_ptr()) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn finish_uinput_setup(fd: i32, name: &str, product_id: u16) -> std::io::Result<()> {
    let mut name_buf = [0u8; 80];
    let bytes = name.as_bytes();
    let n = bytes.len().min(79);
    name_buf[..n].copy_from_slice(&bytes[..n]);

    let setup = UinputSetup {
        id: InputId {
            bustype: BUS_VIRTUAL,
            vendor: LUME_VENDOR_ID,
            product: product_id,
            version: 1,
        },
        name: name_buf,
        ff_effects_max: 0,
    };
    // SAFETY: setup matches Linux kernel `struct uinput_setup` (92 bytes).
    let rc = unsafe { libc::ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let rc = unsafe { libc::ioctl(fd, UI_DEV_CREATE) };
    if rc < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

struct RawUinput {
    file: File,
}

impl RawUinput {
    fn open() -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open("/dev/uinput")?;
        Ok(Self { file })
    }

    fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    fn emit_batch(&mut self, events: &[(u16, u16, i32)]) -> std::io::Result<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut raw = Vec::with_capacity(events.len() * std::mem::size_of::<InputEvent>());
        for &(ev_type, code, value) in events {
            let ev = InputEvent {
                tv_sec: 0,
                tv_usec: 0,
                ev_type,
                code,
                value,
            };
            // SAFETY: InputEvent is plain-old-data (`#[repr(C)]`).
            let slice = unsafe {
                std::slice::from_raw_parts(
                    (&ev as *const InputEvent).cast::<u8>(),
                    std::mem::size_of::<InputEvent>(),
                )
            };
            raw.extend_from_slice(slice);
        }
        self.file.write_all(&raw)
    }
}

impl Drop for RawUinput {
    fn drop(&mut self) {
        // SAFETY: valid open /dev/uinput fd; ignore error on shutdown.
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

/// Manages all three virtual input devices for an active Sidecar session.
pub struct InputInjector {
    touch: RawUinput,
    stylus: RawUinput,
    pointer_kbd: RawUinput,
    active_slots: [bool; MAX_TOUCH_POINTS],
    stylus_in_range: bool,
    stylus_tool: StylusTool,
    stylus_down: bool,
    stylus_buttons: u8,
    pressed_keys: HashSet<u16>,
    pressed_buttons: HashSet<u16>,
}

impl InputInjector {
    /// Creates the three `/dev/uinput` virtual devices.
    pub fn new() -> std::io::Result<Self> {
        Self::with_names(&DeviceNames::default())
    }

    /// Creates the devices with the names a compositor asked for.
    pub fn with_names(names: &DeviceNames) -> std::io::Result<Self> {
        let touch = create_touch_device(names)?;
        let stylus = create_stylus_device(names)?;
        let pointer_kbd = create_pointer_kbd_device()?;
        debug!("created uinput devices: Touch, Stylus, Pointer+Keyboard");
        Ok(Self {
            touch,
            stylus,
            pointer_kbd,
            active_slots: [false; MAX_TOUCH_POINTS],
            stylus_in_range: false,
            stylus_tool: StylusTool::Pen,
            stylus_down: false,
            stylus_buttons: 0,
            pressed_keys: HashSet::new(),
            pressed_buttons: HashSet::new(),
        })
    }

    /// Brings the pen in and out of range once. libinput forces a pen that never left out of
    /// range after ~50 ms without events, and stops rejecting the palm while it is held still in
    /// the air; a real proximity out avoids that. Call it once libinput has opened the device.
    pub fn announce_pen(&mut self) -> std::io::Result<()> {
        if self.stylus_in_range {
            return Ok(());
        }
        self.stylus.emit_batch(&[
            (EV_KEY, BTN_TOOL_PEN, 1),
            (EV_SYN, SYN_REPORT, 0),
            (EV_KEY, BTN_TOOL_PEN, 0),
            (EV_SYN, SYN_REPORT, 0),
        ])
    }

    /// Injects a multi-finger Type B touch frame (up to 10 simultaneous fingers).
    pub fn inject_touch(&mut self, points: &[TouchPoint]) -> std::io::Result<()> {
        let mut evs = Vec::with_capacity(points.len() * 8 + 4);
        let mut primary_xy: Option<(i32, i32)> = None;

        for p in points {
            let slot = p.slot as usize;
            if slot >= MAX_TOUCH_POINTS {
                continue;
            }
            evs.push((EV_ABS, ABS_MT_SLOT, slot as i32));
            match p.action {
                TouchAction::Down | TouchAction::Move => {
                    if !self.active_slots[slot] {
                        let tid = (p.tracking_id & 0x7fff_ffff) as i32;
                        evs.push((EV_ABS, ABS_MT_TRACKING_ID, tid.max(1)));
                        self.active_slots[slot] = true;
                    }
                    let x = (p.x as i32).clamp(0, ABS_MAX_COORD);
                    let y = (p.y as i32).clamp(0, ABS_MAX_COORD);
                    let pressure = (p.pressure as i32).clamp(0, ABS_MAX_PRESSURE);
                    let major = (p.major as i32).clamp(0, 255);
                    evs.push((EV_ABS, ABS_MT_POSITION_X, x));
                    evs.push((EV_ABS, ABS_MT_POSITION_Y, y));
                    evs.push((EV_ABS, ABS_MT_PRESSURE, pressure));
                    evs.push((EV_ABS, ABS_MT_TOUCH_MAJOR, major));
                    if primary_xy.is_none() {
                        primary_xy = Some((x, y));
                    }
                }
                TouchAction::Up | TouchAction::Cancel => {
                    if self.active_slots[slot] {
                        evs.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
                        self.active_slots[slot] = false;
                    }
                }
            }
        }

        let any_active = self.active_slots.iter().any(|&a| a);
        evs.push((EV_KEY, BTN_TOUCH, i32::from(any_active)));
        if let Some((x, y)) = primary_xy {
            evs.push((EV_ABS, ABS_X, x));
            evs.push((EV_ABS, ABS_Y, y));
        }
        evs.push((EV_SYN, SYN_REPORT, 0));
        self.touch.emit_batch(&evs)
    }

    /// Injects an active stylus / S-Pen event with pressure, tilt, hover, and barrel buttons.
    pub fn inject_stylus(&mut self, p: &StylusPacket) -> std::io::Result<()> {
        let mut evs = Vec::with_capacity(14);
        let tool_btn = match p.tool {
            StylusTool::Pen => BTN_TOOL_PEN,
            StylusTool::Eraser => BTN_TOOL_RUBBER,
        };

        // Switch tool cleanly if pen <-> eraser changed mid-proximity.
        if self.stylus_in_range && self.stylus_tool != p.tool {
            let old_btn = match self.stylus_tool {
                StylusTool::Pen => BTN_TOOL_PEN,
                StylusTool::Eraser => BTN_TOOL_RUBBER,
            };
            evs.push((EV_KEY, old_btn, 0));
            evs.push((EV_KEY, tool_btn, 1));
            self.stylus_tool = p.tool;
        }

        let x = (p.x as i32).clamp(0, ABS_MAX_COORD);
        let y = (p.y as i32).clamp(0, ABS_MAX_COORD);
        let pressure = (p.pressure as i32).clamp(0, ABS_MAX_PRESSURE);
        let tilt_x = (p.tilt_x as i32).clamp(-90, 90);
        let tilt_y = (p.tilt_y as i32).clamp(-90, 90);
        let distance = (p.distance as i32).clamp(0, 1024);

        match p.action {
            StylusAction::HoverEnter | StylusAction::HoverMove => {
                if !self.stylus_in_range {
                    evs.push((EV_KEY, tool_btn, 1));
                    self.stylus_in_range = true;
                    self.stylus_tool = p.tool;
                }
                if self.stylus_down {
                    evs.push((EV_KEY, BTN_TOUCH, 0));
                    self.stylus_down = false;
                }
                evs.push((EV_ABS, ABS_X, x));
                evs.push((EV_ABS, ABS_Y, y));
                evs.push((EV_ABS, ABS_PRESSURE, 0));
                evs.push((EV_ABS, ABS_TILT_X, tilt_x));
                evs.push((EV_ABS, ABS_TILT_Y, tilt_y));
                evs.push((EV_ABS, ABS_DISTANCE, distance.max(1)));
            }
            StylusAction::Down | StylusAction::Move => {
                if !self.stylus_in_range {
                    evs.push((EV_KEY, tool_btn, 1));
                    self.stylus_in_range = true;
                    self.stylus_tool = p.tool;
                }
                evs.push((EV_ABS, ABS_X, x));
                evs.push((EV_ABS, ABS_Y, y));
                evs.push((EV_ABS, ABS_PRESSURE, pressure.max(1)));
                evs.push((EV_ABS, ABS_TILT_X, tilt_x));
                evs.push((EV_ABS, ABS_TILT_Y, tilt_y));
                evs.push((EV_ABS, ABS_DISTANCE, 0));
                if !self.stylus_down {
                    evs.push((EV_KEY, BTN_TOUCH, 1));
                    self.stylus_down = true;
                }
            }
            StylusAction::Up => {
                evs.push((EV_ABS, ABS_X, x));
                evs.push((EV_ABS, ABS_Y, y));
                evs.push((EV_ABS, ABS_PRESSURE, 0));
                if self.stylus_down {
                    evs.push((EV_KEY, BTN_TOUCH, 0));
                    self.stylus_down = false;
                }
            }
            StylusAction::HoverExit => {
                if self.stylus_down {
                    evs.push((EV_KEY, BTN_TOUCH, 0));
                    self.stylus_down = false;
                }
                if self.stylus_in_range {
                    evs.push((EV_KEY, tool_btn, 0));
                    self.stylus_in_range = false;
                }
                evs.push((EV_ABS, ABS_PRESSURE, 0));
                evs.push((EV_ABS, ABS_DISTANCE, 0));
            }
        }

        if p.buttons != self.stylus_buttons {
            let b1 = (p.buttons & 0x01) != 0;
            let b2 = (p.buttons & 0x02) != 0;
            evs.push((EV_KEY, BTN_STYLUS, i32::from(b1)));
            evs.push((EV_KEY, BTN_STYLUS2, i32::from(b2)));
            self.stylus_buttons = p.buttons;
        }

        evs.push((EV_SYN, SYN_REPORT, 0));
        self.stylus.emit_batch(&evs)
    }

    /// Injects pointer movement, mouse buttons, or smooth high-res scroll.
    pub fn inject_pointer(&mut self, p: &PointerPacket) -> std::io::Result<()> {
        let mut evs = Vec::with_capacity(6);
        match p.kind {
            PointerKind::RelMove => {
                if p.x != 0 {
                    evs.push((EV_REL, REL_X, p.x as i32));
                }
                if p.y != 0 {
                    evs.push((EV_REL, REL_Y, p.y as i32));
                }
            }
            PointerKind::AbsMove => {
                // Absolute direct mouse uses the touch device's mapped output coordinates
                // without pressing BTN_TOUCH, or falls back to stylus hover for cursor positioning.
                let x = (p.x as u16) as i32;
                let y = (p.y as u16) as i32;
                let hover_evs = [
                    (EV_KEY, BTN_TOOL_PEN, 1),
                    (EV_ABS, ABS_X, x),
                    (EV_ABS, ABS_Y, y),
                    (EV_SYN, SYN_REPORT, 0),
                ];
                self.stylus_in_range = true;
                self.stylus_tool = StylusTool::Pen;
                return self.stylus.emit_batch(&hover_evs);
            }
            PointerKind::ButtonDown | PointerKind::ButtonUp => {
                let code = match p.button {
                    1 => BTN_LEFT,
                    2 => BTN_RIGHT,
                    3 => BTN_MIDDLE,
                    4 => BTN_SIDE,
                    5 => BTN_EXTRA,
                    _ => return Ok(()),
                };
                let down = p.kind == PointerKind::ButtonDown;
                if down {
                    self.pressed_buttons.insert(code);
                } else {
                    self.pressed_buttons.remove(&code);
                }
                evs.push((EV_KEY, code, i32::from(down)));
            }
            PointerKind::Scroll => {
                if p.scroll_y != 0 {
                    evs.push((EV_REL, REL_WHEEL_HI_RES, p.scroll_y as i32));
                    let detents = p.scroll_y / 120;
                    if detents != 0 {
                        evs.push((EV_REL, REL_WHEEL, detents as i32));
                    }
                }
                if p.scroll_x != 0 {
                    evs.push((EV_REL, REL_HWHEEL_HI_RES, p.scroll_x as i32));
                    let detents = p.scroll_x / 120;
                    if detents != 0 {
                        evs.push((EV_REL, REL_HWHEEL, detents as i32));
                    }
                }
            }
        }
        if evs.is_empty() {
            return Ok(());
        }
        evs.push((EV_SYN, SYN_REPORT, 0));
        self.pointer_kbd.emit_batch(&evs)
    }

    /// Injects a Linux evdev key press or release.
    pub fn inject_key(&mut self, k: &KeyPacket) -> std::io::Result<()> {
        if k.keycode == 0 || k.keycode > 248 {
            return Ok(());
        }
        if k.pressed {
            self.pressed_keys.insert(k.keycode);
        } else {
            self.pressed_keys.remove(&k.keycode);
        }
        let evs = [
            (EV_KEY, k.keycode, i32::from(k.pressed)),
            (EV_SYN, SYN_REPORT, 0),
        ];
        self.pointer_kbd.emit_batch(&evs)
    }

    /// Releases every active finger, stylus contact, mouse button, and held key.
    pub fn release_all(&mut self) {
        let mut touch_evs = Vec::new();
        for (slot, active) in self.active_slots.iter_mut().enumerate() {
            if *active {
                touch_evs.push((EV_ABS, ABS_MT_SLOT, slot as i32));
                touch_evs.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
                *active = false;
            }
        }
        if !touch_evs.is_empty() {
            touch_evs.push((EV_KEY, BTN_TOUCH, 0));
            touch_evs.push((EV_SYN, SYN_REPORT, 0));
            let _ = self.touch.emit_batch(&touch_evs);
        }

        if self.stylus_in_range || self.stylus_down || self.stylus_buttons != 0 {
            let tool_btn = match self.stylus_tool {
                StylusTool::Pen => BTN_TOOL_PEN,
                StylusTool::Eraser => BTN_TOOL_RUBBER,
            };
            let _ = self.stylus.emit_batch(&[
                (EV_KEY, BTN_TOUCH, 0),
                (EV_KEY, BTN_STYLUS, 0),
                (EV_KEY, BTN_STYLUS2, 0),
                (EV_KEY, tool_btn, 0),
                (EV_SYN, SYN_REPORT, 0),
            ]);
            self.stylus_in_range = false;
            self.stylus_down = false;
            self.stylus_buttons = 0;
        }

        let mut pk_evs = Vec::new();
        for btn in self.pressed_buttons.drain() {
            pk_evs.push((EV_KEY, btn, 0));
        }
        for key in self.pressed_keys.drain() {
            pk_evs.push((EV_KEY, key, 0));
        }
        if !pk_evs.is_empty() {
            pk_evs.push((EV_SYN, SYN_REPORT, 0));
            if let Err(e) = self.pointer_kbd.emit_batch(&pk_evs) {
                warn!(error = %e, "failed releasing pointer/key state on shutdown");
            }
        }
    }
}

impl Drop for InputInjector {
    fn drop(&mut self) {
        self.release_all();
    }
}

fn create_touch_device(names: &DeviceNames) -> std::io::Result<RawUinput> {
    let dev = RawUinput::open()?;
    let fd = dev.fd();
    ioctl_int(fd, UI_SET_EVBIT, EV_SYN as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_ABS as i32)?;
    ioctl_int(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT as i32)?;
    ioctl_int(fd, UI_SET_KEYBIT, BTN_TOUCH as i32)?;

    ioctl_abs(fd, ABS_X, 0, ABS_MAX_COORD, 100)?;
    ioctl_abs(fd, ABS_Y, 0, ABS_MAX_COORD, 100)?;
    ioctl_abs(fd, ABS_MT_SLOT, 0, (MAX_TOUCH_POINTS - 1) as i32, 0)?;
    ioctl_abs(fd, ABS_MT_TRACKING_ID, 0, 65535, 0)?;
    ioctl_abs(fd, ABS_MT_POSITION_X, 0, ABS_MAX_COORD, 100)?;
    ioctl_abs(fd, ABS_MT_POSITION_Y, 0, ABS_MAX_COORD, 100)?;
    ioctl_abs(fd, ABS_MT_TOUCH_MAJOR, 0, 255, 0)?;
    ioctl_abs(fd, ABS_MT_PRESSURE, 0, ABS_MAX_PRESSURE, 0)?;

    if let Some(phys) = &names.phys {
        set_phys(fd, phys)?;
    }
    finish_uinput_setup(fd, &names.touch, names.touch_product)?;
    Ok(dev)
}

fn create_stylus_device(names: &DeviceNames) -> std::io::Result<RawUinput> {
    let dev = RawUinput::open()?;
    let fd = dev.fd();
    ioctl_int(fd, UI_SET_EVBIT, EV_SYN as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_ABS as i32)?;
    ioctl_int(fd, UI_SET_PROPBIT, INPUT_PROP_DIRECT as i32)?;

    for btn in [BTN_TOOL_PEN, BTN_TOOL_RUBBER, BTN_TOUCH, BTN_STYLUS, BTN_STYLUS2] {
        ioctl_int(fd, UI_SET_KEYBIT, btn as i32)?;
    }

    ioctl_abs(fd, ABS_X, 0, ABS_MAX_COORD, 200)?;
    ioctl_abs(fd, ABS_Y, 0, ABS_MAX_COORD, 200)?;
    ioctl_abs(fd, ABS_PRESSURE, 0, ABS_MAX_PRESSURE, 0)?;
    ioctl_abs(fd, ABS_TILT_X, -90, 90, 1)?;
    ioctl_abs(fd, ABS_TILT_Y, -90, 90, 1)?;
    ioctl_abs(fd, ABS_DISTANCE, 0, 1024, 0)?;

    if let Some(phys) = &names.phys {
        set_phys(fd, phys)?;
    }
    finish_uinput_setup(fd, &names.pen, names.pen_product)?;
    Ok(dev)
}

fn create_pointer_kbd_device() -> std::io::Result<RawUinput> {
    let dev = RawUinput::open()?;
    let fd = dev.fd();
    ioctl_int(fd, UI_SET_EVBIT, EV_SYN as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_KEY as i32)?;
    ioctl_int(fd, UI_SET_EVBIT, EV_REL as i32)?;
    ioctl_int(fd, UI_SET_PROPBIT, INPUT_PROP_POINTER as i32)?;

    for rel in [
        REL_X,
        REL_Y,
        REL_WHEEL,
        REL_HWHEEL,
        REL_WHEEL_HI_RES,
        REL_HWHEEL_HI_RES,
    ] {
        ioctl_int(fd, UI_SET_RELBIT, rel as i32)?;
    }
    for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
        ioctl_int(fd, UI_SET_KEYBIT, btn as i32)?;
    }
    for key in 1u16..=248u16 {
        ioctl_int(fd, UI_SET_KEYBIT, key as i32)?;
    }

    finish_uinput_setup(fd, POINTER_KBD_DEVICE_NAME, 0x5103)?;
    Ok(dev)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_devices_pair_touch_and_pen() {
        let names = DeviceNames::for_session(4, "Lume Sidecar Touch 4", "Lume Sidecar Pen 4");
        assert_eq!(names.touch_product, names.pen_product);
        assert_eq!(names.phys.as_deref(), Some("lume-sidecar/session4"));
        let other = DeviceNames::for_session(5, "Lume Sidecar Touch 5", "Lume Sidecar Pen 5");
        assert_ne!(names.phys, other.phys);
        assert_eq!(UI_SET_PHYS, (1 << 30) | (8 << 16) | (0x55 << 8) | 108);
    }

    #[test]
    fn uinput_struct_sizes_match_linux_abi() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<UinputAbsSetup>(), 28);
        assert_eq!(std::mem::size_of::<InputAbsinfo>(), 24);
    }
}
