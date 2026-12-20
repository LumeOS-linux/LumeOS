# Lume Universal Control

The desktop mouse and keyboard drive an Android phone or tablet on the USB
cable: push the pointer past the chosen edge of a desktop output and it shows
up on the device; push it back past the facing edge of the device and it comes
back at the same height. **Ctrl+Alt+Esc** takes it back at any time.

Unlike Sidecar (the device as a screen of the desktop), the device keeps
showing its own apps; it only gets a mouse and a keyboard.

## Pieces

```text
lume-comp (src/lume/universal.rs)
  └─ $XDG_RUNTIME_DIR/lume-universal.sock   binary frames, 0600, one client
lume-universal (crates/lume-universal, runs inside lumed)
  └─ adb -s <serial> shell -T hid -        one process per HID device
Android: /system/bin/hid (AOSP base system) → /dev/uhid → mouse + keyboard
```

- Only USB transports (`adb devices -l` with `usb:`); wireless debugging
  serials are refused. Keystrokes never travel over the Lume Connect WebSocket.
- Nothing is installed on the device: `hid` ships with Android and runs as
  uid 2000 through `adb shell`, which may open `/dev/uhid`.
- The mouse device lives while the device is linked and on the cable. The
  keyboard device lives from a visit until 10 s after it (Android hides the
  on-screen keyboard while a physical keyboard is present).

## Configuration

`~/.config/lume-connect/universal.json` (Settings > Displays will write it):

```json
{"devices":[{"serial":"R52T...","output":"DP-1","edge":"right","resist":24,"pointer_speed":0}]}
```

```bash
lume-universal devices                                  # USB devices
lume-universal link R52T... --output DP-1 --edge right  # then restart lumed or send SIGHUP
lume-universal run                                      # standalone, instead of inside lumed
```

`lumed` starts it only when that file exists (`LUME_UNIVERSAL=0` disables it).

## Compositor socket

Every frame: `u16 length (LE)`, then `length` bytes = `u8 kind` + payload,
little-endian. Golden vectors are tested on both sides.

| kind | direction | payload |
|---|---|---|
| `0x01` Arm | daemon → comp | `u8 link, u8 edge (0 left, 1 right, 2 top, 3 bottom), u16 resist_px, utf8 output` |
| `0x02` Disarm | daemon → comp | `u8 link` |
| `0x03` Return | daemon → comp | `u8 link, f32 frac` (0..1 along the edge) |
| `0x81` Enter | comp → daemon | `u8 link, f32 frac` |
| `0x82` Motion | comp → daemon | `f32 dx, dy (accelerated), f32 ux, uy (raw), u64 time_us` |
| `0x83` Button | comp → daemon | `u32 evdev BTN_*, u8 pressed` |
| `0x84` Axis | comp → daemon | `f32 v120_x, v120_y, px_x, px_y` (positive = right/down) |
| `0x85` Key | comp → daemon | `u32 evdev KEY_*, u8 pressed` |
| `0x86` Leave | comp → daemon | `u8 link, u8 reason` (1 returned, 2 Ctrl+Alt+Esc, 3 locked, 4 disarmed, 5 absolute pointer) |

The compositor leaves on its own when the session locks, an absolute pointer
moves, the link is disarmed, the daemon disconnects or stops reading (256 KiB
backlog). Releases of keys and buttons pressed during a visit never reach
desktop clients.

## The Android pointer

A UHID mouse is relative and Android accelerates it (Android 14
`VelocityControl`: gain 1 below 500 px/s, ×3 above 3000 px/s, scaled by the
pointer-speed setting; velocity forgotten after a 40 ms gap). So:

1. Between visits the pointer is parked in the top/left corner of the edge
   that faces the desktop, by a report larger than any screen.
2. On entry, one report moves it along that edge to the desktop pointer's
   height, at least 45 ms after the previous report: Android sees a lone
   sample, applies no acceleration, and the placement is exact.
3. During the visit raw motion is coalesced to one report per 4 ms and
   replayed through the same rule to estimate the position; pushing back past
   the facing edge by `resist` px (no button held) returns control.
