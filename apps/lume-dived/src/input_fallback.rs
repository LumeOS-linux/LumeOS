// SPDX-License-Identifier: GPL-3.0-or-later
//! Pixel-perfect Linux `/dev/uinput` absolute pointer + `wtype` keyboard fallback.
//!
//! Used automatically when the running `lume-comp` session predates native `dive_input` IPC.
//! Unlike `ydotoold` (which has no `EV_ABS` capability and suffers mouse acceleration drift),
//! this creates a dedicated persistent `EV_ABS` virtual pointer (`ABS_X`/`ABS_Y` in `0..=65535`)
//! mapped directly to the active monitor's logical rectangle (`lume-comp` maps `EV_ABS` onto
//! `seat.active_output()`), delivering ±0.04 px accuracy at any HiDPI/fractional scale.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use lume_wm::{DiveInputOp, DiveMouseButton, WmState};
use tokio::process::Command;

// Linux input event constants (linux/input-event-codes.h & linux/uinput.h)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

const SYN_REPORT: u16 = 0x00;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;

const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;

const ABS_MAX: i32 = 65_535;

const BUS_VIRTUAL: u16 = 0x06;

// Linux x86_64 ioctl numbers for /dev/uinput (`'U' = 0x55`)
const UI_DEV_CREATE: libc_ulong = 0x5501;
const UI_DEV_DESTROY: libc_ulong = 0x5502;
const UI_SET_EVBIT: libc_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc_ulong = 0x4004_5566;
const UI_SET_ABSBIT: libc_ulong = 0x4004_5567;
const UI_DEV_SETUP: libc_ulong = 0x405c_5503; // _IOW('U', 3, struct uinput_setup [92 bytes])
const UI_ABS_SETUP: libc_ulong = 0x401c_5504; // _IOW('U', 4, struct uinput_abs_setup [28 bytes])

#[allow(non_camel_case_types)]
type libc_ulong = u64;

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct InputAbsinfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsinfo,
}

#[repr(C)]
struct InputEvent {
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: libc_ulong, ...) -> i32;
}

struct VirtualAbsPointer {
    file: File,
}

impl VirtualAbsPointer {
    fn open() -> Result<Self, String> {
        crate::session::reach("uinput")?;
        let file = OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .map_err(|e| format!("cannot open /dev/uinput: {e}"))?;
        let fd = file.as_raw_fd();

        unsafe {
            ioctl_int(fd, UI_SET_EVBIT, EV_KEY as i32)?;
            ioctl_int(fd, UI_SET_EVBIT, EV_ABS as i32)?;
            ioctl_int(fd, UI_SET_EVBIT, EV_REL as i32)?;
            ioctl_int(fd, UI_SET_EVBIT, EV_SYN as i32)?;

            ioctl_int(fd, UI_SET_KEYBIT, BTN_LEFT as i32)?;
            ioctl_int(fd, UI_SET_KEYBIT, BTN_RIGHT as i32)?;
            ioctl_int(fd, UI_SET_KEYBIT, BTN_MIDDLE as i32)?;

            ioctl_int(fd, UI_SET_ABSBIT, ABS_X as i32)?;
            ioctl_int(fd, UI_SET_ABSBIT, ABS_Y as i32)?;

            ioctl_int(fd, UI_SET_RELBIT, REL_WHEEL as i32)?;
            ioctl_int(fd, UI_SET_RELBIT, REL_HWHEEL as i32)?;

            for axis in [ABS_X, ABS_Y] {
                let abs = UinputAbsSetup {
                    code: axis,
                    _pad: 0,
                    absinfo: InputAbsinfo {
                        value: 0,
                        minimum: 0,
                        maximum: ABS_MAX,
                        fuzz: 0,
                        flat: 0,
                        resolution: 0,
                    },
                };
                if ioctl(fd, UI_ABS_SETUP, &abs as *const UinputAbsSetup) < 0 {
                    return Err(format!(
                        "UI_ABS_SETUP failed: {}",
                        io::Error::last_os_error()
                    ));
                }
            }

            let mut name = [0u8; 80];
            let label = b"lume-dive-virtual-pointer";
            name[..label.len()].copy_from_slice(label);
            let setup = UinputSetup {
                id: InputId {
                    bustype: BUS_VIRTUAL,
                    vendor: 0x1d6b,
                    product: 0x4c44,
                    version: 1,
                },
                name,
                ff_effects_max: 0,
            };
            if ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) < 0 {
                return Err(format!(
                    "UI_DEV_SETUP failed: {}",
                    io::Error::last_os_error()
                ));
            }
            if ioctl(fd, UI_DEV_CREATE) < 0 {
                return Err(format!(
                    "UI_DEV_CREATE failed: {}",
                    io::Error::last_os_error()
                ));
            }
        }

        // Give udev / libinput a short moment on first-ever device creation to register the pointer.
        std::thread::sleep(Duration::from_millis(140));
        log::info!("lume-dived: created persistent /dev/uinput EV_ABS pointer (0..={ABS_MAX})");
        Ok(Self { file })
    }

    fn emit(&mut self, type_: u16, code: u16, value: i32) -> Result<(), String> {
        let ev = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&ev as *const InputEvent).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        self.file
            .write_all(bytes)
            .map_err(|e| format!("uinput write failed: {e}"))
    }

    fn sync(&mut self) -> Result<(), String> {
        self.emit(EV_SYN, SYN_REPORT, 0)
    }

    fn move_abs_normalized(&mut self, abs_x: i32, abs_y: i32) -> Result<(), String> {
        self.emit(EV_ABS, ABS_X, abs_x.clamp(0, ABS_MAX))?;
        self.emit(EV_ABS, ABS_Y, abs_y.clamp(0, ABS_MAX))?;
        self.sync()
    }

    fn button(&mut self, button: DiveMouseButton, pressed: bool) -> Result<(), String> {
        let code = match button {
            DiveMouseButton::Left => BTN_LEFT,
            DiveMouseButton::Right => BTN_RIGHT,
            DiveMouseButton::Middle => BTN_MIDDLE,
        };
        self.emit(EV_KEY, code, i32::from(pressed))?;
        self.sync()
    }

    fn wheel(&mut self, dx_notches: i32, dy_notches: i32) -> Result<(), String> {
        if dx_notches != 0 {
            self.emit(EV_REL, REL_HWHEEL, dx_notches)?;
        }
        if dy_notches != 0 {
            self.emit(EV_REL, REL_WHEEL, dy_notches)?;
        }
        self.sync()
    }
}

impl Drop for VirtualAbsPointer {
    fn drop(&mut self) {
        unsafe {
            let _ = ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

unsafe fn ioctl_int(fd: i32, req: libc_ulong, val: i32) -> Result<(), String> {
    if unsafe { ioctl(fd, req, val) } < 0 {
        Err(format!("ioctl 0x{req:x} failed: {}", io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

static UINPUT_PTR: OnceLock<Mutex<Option<VirtualAbsPointer>>> = OnceLock::new();

fn with_pointer<F>(f: F) -> Result<(), String>
where
    F: FnOnce(&mut VirtualAbsPointer) -> Result<(), String>,
{
    let lock = UINPUT_PTR.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().map_err(|_| "uinput mutex poisoned".to_string())?;
    if guard.is_none() {
        *guard = Some(VirtualAbsPointer::open()?);
    }
    let ptr = guard.as_mut().expect("pointer initialized");
    f(ptr)
}

/// Converts global logical coordinates `(x, y)` into `EV_ABS` (`0..=65535`) relative to
/// the focused output's logical rectangle (matching `lume-comp/src/input/mod.rs`). uinput only
/// reaches that output, so a point elsewhere is refused: clamped, it became a click on the edge.
pub fn global_to_active_output_abs(x: f64, y: f64, wm_state: &WmState) -> Result<(i32, i32), String> {
    let (ox, oy, ow, oh) = wm_state
        .focused_output_ref()
        .map(|o| {
            let (lw, lh) = o.logical_size();
            (f64::from(o.x), f64::from(o.y), lw.max(1.0), lh.max(1.0))
        })
        .unwrap_or((0.0, 0.0, 1920.0, 1080.0));

    let (nx, ny) = ((x - ox) / ow, (y - oy) / oh);
    if !(0.0..=1.0).contains(&nx) || !(0.0..=1.0).contains(&ny) {
        return Err(format!(
            "({x:.0},{y:.0}) is not on the focused monitor ({ox:.0},{oy:.0} {ow:.0}x{oh:.0}); without lume-comp only that one is reachable"
        ));
    }
    Ok((
        (nx * f64::from(ABS_MAX)).round() as i32,
        (ny * f64::from(ABS_MAX)).round() as i32,
    ))
}

/// Runs `wtype`. Typed text goes through its stdin (`-`), never its command line, where any
/// process of the session could read it.
async fn run_wtype(args: &[String], text: Option<&str>) -> Result<(), String> {
    crate::session::reach("wtype")?;
    let run = async {
        let mut child = Command::new("wtype")
            .args(args)
            .stdin(if text.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        if let (Some(text), Some(mut stdin)) = (text, child.stdin.take()) {
            use tokio::io::AsyncWriteExt;
            stdin.write_all(text.as_bytes()).await?;
        }
        child.wait_with_output().await
    };
    let out = tokio::time::timeout(Duration::from_secs(4), run)
        .await
        .map_err(|_| "wtype timed out".to_string())?
        .map_err(|e| format!("failed to run wtype: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("wtype failed: {}", stderr.trim()));
    }
    Ok(())
}

fn wtype_modifier(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "lctrl" | "control_l" => Some("ctrl"),
        "shift" | "lshift" | "shift_l" => Some("shift"),
        "alt" | "lalt" | "alt_l" | "option" => Some("alt"),
        "super" | "meta" | "logo" | "win" | "cmd" | "super_l" => Some("logo"),
        _ => None,
    }
}

fn wtype_key_name(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "enter" | "return" => "Return".into(),
        "esc" | "escape" => "Escape".into(),
        "tab" => "Tab".into(),
        "backspace" | "bksp" => "BackSpace".into(),
        "delete" | "del" => "Delete".into(),
        "space" => "space".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" | "pgup" | "page_up" => "Page_Up".into(),
        "pagedown" | "pgdn" | "page_down" => "Page_Down".into(),
        other => {
            if other.len() == 1 {
                other.to_string()
            } else {
                name.trim().to_string()
            }
        }
    }
}

fn is_keyboard(op: &DiveInputOp) -> bool {
    matches!(
        op,
        DiveInputOp::KeySym { .. } | DiveInputOp::KeyCombo { .. } | DiveInputOp::TypeText { .. }
    )
}

/// How many ops from the start of `ops` one `wtype` run takes: keyboard ops, up to and including
/// the first text (stdin carries one).
fn keyboard_run(ops: &[DiveInputOp]) -> usize {
    let keys = ops.iter().take_while(|op| is_keyboard(op)).count();
    match ops[..keys].iter().position(|op| matches!(op, DiveInputOp::TypeText { .. })) {
        Some(text) => text + 1,
        None => keys,
    }
}

/// Builds one `wtype` command line for a run of keyboard ops (see [`keyboard_run`]), with the
/// text for its stdin.
///
/// Every `wtype` process uploads its own keymap, and the compositor only switches to it on the
/// first key, dropping any modifier sent before that: `Ctrl+A` arrived as a plain `a`
/// (measured 0/4; with a leading bare Shift tap, 4/4 in both Firefox and Chrome).
fn wtype_args(ops: &[DiveInputOp]) -> (Vec<String>, Option<String>) {
    let mut args: Vec<String> = Vec::new();
    let mut text_in: Option<String> = None;
    let mut has_modifiers = false;
    let mut push = |parts: &[&str]| args.extend(parts.iter().map(|p| (*p).to_string()));
    for op in ops {
        match op {
            DiveInputOp::KeySym { keysym, pressed: true } => push(&["-k", &wtype_key_name(keysym)]),
            DiveInputOp::KeyCombo { keys } => {
                let mods: Vec<_> = keys.iter().filter_map(|k| wtype_modifier(k)).collect();
                has_modifiers |= !mods.is_empty();
                for m in &mods {
                    push(&["-M", m]);
                }
                for k in keys.iter().filter(|k| wtype_modifier(k).is_none()) {
                    push(&["-k", &wtype_key_name(k)]);
                }
                for m in mods.iter().rev() {
                    push(&["-m", m]);
                }
            }
            DiveInputOp::TypeText { text } if text_in.is_none() && !text.is_empty() => {
                push(&["-"]);
                text_in = Some(text.clone());
            }
            _ => {}
        }
    }
    if has_modifiers {
        args.splice(0..0, ["-k".to_string(), "Shift_L".to_string()]);
    }
    (args, text_in)
}

/// Executes a batch of [`DiveInputOp`] with pixel-perfect `/dev/uinput` `EV_ABS` pointer
/// and Wayland-native `wtype` keyboard injection.
pub async fn execute_fallback_batch(ops: &[DiveInputOp], wm_state: &WmState) -> Result<(), String> {
    let mut rest = ops;
    while let Some(op) = rest.first() {
        let keyboard = keyboard_run(rest);
        if keyboard > 0 {
            let (args, text) = wtype_args(&rest[..keyboard]);
            if !args.is_empty() {
                run_wtype(&args, text.as_deref()).await?;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            rest = &rest[keyboard..];
            continue;
        }
        rest = &rest[1..];
        match op {
            DiveInputOp::PointerMoveAbs { x, y } => {
                let (ax, ay) = global_to_active_output_abs(*x, *y, wm_state)?;
                with_pointer(|p| p.move_abs_normalized(ax, ay))?;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            DiveInputOp::PointerButton { button, pressed } => {
                let b = *button;
                let pr = *pressed;
                with_pointer(|p| p.button(b, pr))?;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            DiveInputOp::PointerClick {
                x,
                y,
                button,
                count,
            } => {
                if let (Some(cx), Some(cy)) = (*x, *y) {
                    let (ax, ay) = global_to_active_output_abs(cx, cy, wm_state)?;
                    with_pointer(|p| p.move_abs_normalized(ax, ay))?;
                    tokio::time::sleep(Duration::from_millis(35)).await;
                }
                let b = *button;
                let clicks = (*count).clamp(1, 3);
                for _ in 0..clicks {
                    with_pointer(|p| p.button(b, true))?;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    with_pointer(|p| p.button(b, false))?;
                    tokio::time::sleep(Duration::from_millis(35)).await;
                }
                // Let the clicked app settle keyboard focus before any subsequent `type_text`.
                tokio::time::sleep(Duration::from_millis(55)).await;
            }
            DiveInputOp::PointerScroll { dx, dy } => {
                // Positive `dy` scrolls down -> Linux `REL_WHEEL` uses negative for down.
                let notches_y = if dy.abs() < 0.01 {
                    0
                } else {
                    let mag = (dy.abs() / 40.0).round().clamp(1.0, 24.0) as i32;
                    if *dy > 0.0 { -mag } else { mag }
                };
                let notches_x = if dx.abs() < 0.01 {
                    0
                } else {
                    let mag = (dx.abs() / 40.0).round().clamp(1.0, 20.0) as i32;
                    if *dx > 0.0 { mag } else { -mag }
                };
                if notches_x != 0 || notches_y != 0 {
                    let steps = notches_y.abs().max(notches_x.abs()).clamp(1, 10);
                    let sy = if notches_y == 0 {
                        0
                    } else {
                        let v = (notches_y as f32 / steps as f32).round() as i32;
                        if v == 0 { notches_y.signum() } else { v }
                    };
                    let sx = if notches_x == 0 {
                        0
                    } else {
                        let v = (notches_x as f32 / steps as f32).round() as i32;
                        if v == 0 { notches_x.signum() } else { v }
                    };
                    for _ in 0..steps {
                        with_pointer(|p| p.wheel(sx, sy))?;
                        tokio::time::sleep(Duration::from_millis(22)).await;
                    }
                }
            }
            // Keyboard ops were merged into one `wtype` run above.
            DiveInputOp::KeySym { .. } | DiveInputOp::KeyCombo { .. } | DiveInputOp::TypeText { .. } => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_wm::WmOutput;

    #[test]
    fn uinput_struct_sizes_match_linux_x86_64_abi() {
        assert_eq!(std::mem::size_of::<UinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<UinputAbsSetup>(), 28);
        assert_eq!(std::mem::size_of::<InputEvent>(), 24);
    }

    #[test]
    fn shortcuts_start_with_a_key_that_loads_the_keymap() {
        let combo = |keys: &[&str]| DiveInputOp::KeyCombo {
            keys: keys.iter().map(|k| (*k).to_string()).collect(),
        };
        let text = |t: &str| DiveInputOp::TypeText { text: t.into() };
        let ops = [combo(&["ctrl", "a"]), text("webcam"), combo(&["Return"])];
        // the text ends a run: the Return goes in the next one
        assert_eq!(keyboard_run(&ops), 2);
        let (args, typed) = wtype_args(&ops[..2]);
        assert_eq!(args, ["-k", "Shift_L", "-M", "ctrl", "-k", "a", "-m", "ctrl", "-"]);
        assert_eq!(typed.as_deref(), Some("webcam"));
        assert_eq!(wtype_args(&ops[2..]), (vec!["-k".to_string(), "Return".to_string()], None));
    }

    #[test]
    fn typed_text_never_goes_on_the_command_line() {
        // B7: argv is readable by every process of the session
        let text = |t: &str| DiveInputOp::TypeText { text: t.into() };
        let (args, typed) = wtype_args(&[text("-s3nha secreta")]);
        assert_eq!(args, ["-"]);
        assert_eq!(typed.as_deref(), Some("-s3nha secreta"));
        assert!(!args.iter().any(|a| a.contains("s3nha")));
        assert_eq!(keyboard_run(&[text("a"), text("b")]), 1);
    }

    #[test]
    fn maps_global_logical_coords_onto_scaled_secondary_monitor() {
        // Matches Gabriel's HDMI-A-1: x=1920, y=0, 3840x2160 @ 1.5x -> logical 2560x1440.
        let wm = WmState {
            focused_output: "HDMI-A-1".into(),
            outputs: vec![WmOutput {
                name: "HDMI-A-1".into(),
                x: 1920,
                y: 0,
                width: 3840,
                height: 2160,
                scale: 1.5,
                focused: true,
                ..WmOutput::default()
            }],
            ..WmState::default()
        };
        // Exact center of HDMI-A-1 (1920 + 1280 = 3200, 720) -> ~(32768, 32768).
        let (ax, ay) = global_to_active_output_abs(3200.0, 720.0, &wm).unwrap();
        assert!((ax - 32_768).abs() <= 1, "ax={ax}");
        assert!((ay - 32_768).abs() <= 1, "ay={ay}");
        // B3: a point on the other monitor is refused, not clamped onto this one's edge
        assert!(global_to_active_output_abs(900.0, 500.0, &wm).is_err());
        assert!(global_to_active_output_abs(3200.0, 1500.0, &wm).is_err());
    }
}
