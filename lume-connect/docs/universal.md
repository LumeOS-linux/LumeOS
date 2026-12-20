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
  └─ $XDG_RUNTIME_DIR/lume-universal.sock   binary frames, 0600, one vetted client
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
{"devices":[{"serial":"R52T...","output":"DP-1","edge":"right","resist":24}]}
```

`resist` is 8..=2000 px (default 24). `pointer_speed` (-7..=7) is optional:
unset, it is read from the device (`settings get system pointer_speed`).

```bash
lume-universal devices                                  # USB devices
lume-universal link R52T... --output DP-1 --edge right  # reloads the running lumed (SIGHUP)
lume-universal run                                      # standalone, instead of inside lumed
```

`lumed` always hosts it (`LUME_UNIVERSAL=0` disables it). Until a device is
linked it only waits for SIGHUP: no adb server, no compositor connection.

## Who may talk to whom

The socket carries every keystroke typed for the device, so:

- The compositor listens only while `universal.json` exists (inotify on the
  directory; no timer), and removes the socket when it goes away.
  `lume-universal unlink` of the last device removes the file.
- Only inside `$XDG_RUNTIME_DIR`, only if that directory is the user's and
  mode 0700; never a shared fallback such as `/tmp` (on either side). The
  socket is made 0600 right after it is bound (inside that 0700 directory
  nobody else can reach it meanwhile; no process-wide umask).
- One client. A second one is refused; it never replaces the first.
- Both ends check `SO_PEERCRED`: same uid, and the executable of the other
  end is `lumed`/`lume-universal` (compositor side) or `lume-comp` (daemon
  side). `LUME_UNIVERSAL_PEER_EXE` / `LUME_UNIVERSAL_COMP_EXE` add full paths
  for test benches. The executable is checked **by name only**: this keeps
  out other users (the uid) and stray programs of the same user, not the
  same user on purpose; a copy of any program named `lumed` passes. Against
  the same uid, what guards the keyboard is the rest of this list: one
  client that is never replaced, the opt-in file, and the bar.
- Every number is range-checked (link 1..=16, resist 8..=2000, frac finite
  in 0..=1, output name 1..=64 printable chars, at most 8 links). A bad frame
  drops the daemon.
- While a device has the keyboard, the compositor draws a 3 px bar in the
  accent colour along the armed edge; no client can draw or hide it.
- A screen lock, a VT switch (also Ctrl+Alt+F1..F12 typed while away) and a
  surface that takes the keyboard (a password prompt) bring control back at
  once; under a lock or a prompt the keyboard goes to it, never back to the
  app that had it.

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

The compositor leaves on its own, at once, when the session locks, the VT
switches, a layer surface with exclusive keyboard interactivity (a password
prompt, the launcher) or a keyboard grab appears, a touchscreen, pen or
absolute pointer is used on the desktop, the link is disarmed, or the daemon
disconnects, fails a write or stops reading (256 KiB backlog). Several devices
may share an output, one per edge. Releases of keys and buttons pressed during
a visit never reach desktop clients; a press seen first means the release was
missed, and nothing of the desktop's is eaten. Entering takes the keyboard
focus from desktop clients (no key repeat while away) and leaving gives it
back. While away, input events schedule no desktop frames.

## The Android pointer

A UHID mouse is relative and Android accelerates it (Android 14
`VelocityControl`: gain 1 below 500 px/s, ×3 above 3000 px/s, scaled by the
pointer-speed setting; velocity forgotten after a 40 ms gap). So:

1. Between visits the pointer is parked in the top/left corner of the edge
   that faces the desktop, by a report larger than any screen.
2. On entry it is parked there again (a touch or the screen going off may
   have moved it), and 45 ms later one report moves it along that edge to the
   desktop pointer's height: Android sees a lone sample, applies no
   acceleration, and the placement is exact. Clicks and scrolls that come
   before it wait for it.
3. During the visit raw motion is coalesced to one report per 4 ms and
   replayed through the same rule (slams included) to estimate the position.
   Pushing back past the facing edge by `resist` px (no button held) first
   slams the pointer against that edge along its normal only, so a drifted
   estimate is corrected at the same height; `resist` px more return control.
4. The screen size is read on link, on every entry and every exit; a rotation
   during a visit parks and places the pointer again. Only display 0 counts.
