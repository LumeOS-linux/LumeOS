# Lume Universal Control

The desktop mouse and keyboard drive an Android phone or tablet, on the USB
cable or on the same Wi-Fi: push the pointer past the chosen edge of a desktop output and it shows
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

- Over `adb`, only USB transports (`adb devices -l` with `usb:`); wireless
  debugging serials are refused. Without the cable there is the sealed channel
  (below), and nothing else: keystrokes never travel over the Lume Connect
  WebSocket.
- On the cable nothing is installed on the device: `hid` ships with Android and runs as
  uid 2000 through `adb shell`, which may open `/dev/uhid`.
- The mouse device lives while the device is linked and on the cable. The
  keyboard device lives from a visit until 10 s after it (Android hides the
  on-screen keyboard while a physical keyboard is present).

## Without the cable

**Off for now.** It takes a key that only the desktop and the device know
(`net.pair_key`, `PairKey` in the app), and nothing makes one yet. `lumed`
listens for nobody and the app dials nobody. The pairing token will not do: the
relay has it too, and the announcement of where to dial may come through the
relay, so whoever took the relay over could be the desktop to the phone.

The Lume app of a paired device dials the daemon (`net.rs`, TCP 4786) and gets
the same visits through a sealed channel (`channel.rs`; `UniversalChannel.kt`).
The cable is preferred: a device that has both uses it, and a change of way
never happens under a visit that still works.

- **Listening.** Only while a device with a pairing id sits beyond an edge, only
  on the private addresses of the interfaces with a default route (never
  `0.0.0.0`, a container's or a VPN's). Each such device alone is told where, on
  the Lume Connect bus (`universal_hosts`). A connection that has not proved the
  pairing within 1 s is closed. So is one of a paired device that is not waited
  for, before the desktop proves anything back: the app takes that for a refusal
  and waits five minutes, or until the desktop or the network says something new.
- **Handshake.** Each side proves the key of the pair with an HMAC over all that
  was said, two ephemeral P-256 points included; the key is never sent. The
  keys (HKDF, one per direction) take the ECDH secret and that key, so one that
  leaks later opens nothing recorded before. It does not stop somebody who has it
  already.
- **Records.** AES-256-GCM, counted in order: one changed, replayed, dropped or
  moved ends the connection.
- **Gone.** During a visit the device answers four pings a second; after 1.2 s
  without a word the pointer comes back to the desktop, and after 1.5 s without
  one the device lets go of whatever was held.
- **At rest.** A ping every 25 s, every 10 min while the device is on its cable.
  The app dials only private IPv4 addresses (RFC 1918; no Tailscale, link-local,
  IPv6 or name), and only when it has Wi-Fi or a cabled network, or when the desktop
  has just said where it is.

What the device can do depends on what it is allowed, and Settings says which:

| | With Shizuku | Accessibility service only |
|---|---|---|
| What it is | `hid -` run by Shizuku: a real mouse and keyboard, as on the cable | a pointer the app draws, touches and text |
| Hover, right button | yes | no |
| Keys | all | in text fields (Android 13+); arrows, Enter and Esc move the focus and go back elsewhere |
| Layout | the one chosen in Android | the desktop's (the daemon reads it from the compositor and sends text) |

The service is turned on by the person only, in Android's settings. It asks for
no window content and no event. Files are dragged over the cable only.

**Who is who.** The configuration names a device by its `adb` serial, the channel
by its pairing id. `peers.rs` matches them without guessing: on the cable the app
answers `adb shell am broadcast` (`IdentityReceiver`, shell only); without it,
each paired device online that has Shizuku is asked for `ro.serialno` through
`lumed`. The answer is kept in `universal-peers.json`. It is asked five times over
five minutes, then not until the configuration or the cable changes or a device
comes online.

Test benches: `LUME_UNIVERSAL_NET_BIND`, `LUME_UNIVERSAL_NET_PORT`,
`LUME_UNIVERSAL_NET_ANNOUNCE`.

At the end of a visit the log of `lumed` says how long the device took to
answer: samples, median, 90th percentile and maximum, there and back
(`visit over: round trip`). On Wi-Fi these are the signs of life the visit
needs anyway. `hid -` answers nothing, so over the cable it takes an echo of
its own (`adb shell cat`, four short lines a second, for the visit only), and
that is off unless `LUME_UNIVERSAL_RTT_CABLE=1`. It is not the time until the
screen shows it: on Wi-Fi the app answers, on the cable `cat` does.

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
| `0x87` Carry | comp → daemon | `utf8 path` (absolute, ≤ 4096 bytes; one frame per file of a carried drag) |
| `0x88` CarryEnd | comp → daemon | `u32 evdev BTN_* holding the drag, u16 count` |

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

## Dragging files to the device

Files dragged on the desktop (any client whose drag offers `text/uri-list`)
follow the pointer past the edge, as on macOS:

1. **Compositor.** A held button normally keeps the pointer on the desktop;
   one that holds such a drag crosses. Desktop targets see the drag leave and
   no drag icon is drawn while away. The compositor asks the source for its
   `text/uri-list`, keeps the local `file://` paths (this host, percent-decoded,
   UTF-8, at most 512) and sends them as `Carry` frames, then `CarryEnd`.
   When the button comes up on the device, the desktop drag ends with no
   target (cancelled for its source; no window takes the focus for it).
   Coming back with the button still held resumes the desktop drag.
2. **Daemon.** The button the desktop pressed is not pressed on the device
   yet. If Lume Connect is installed **and signed with its release
   certificate** (the SHA-256 of the certificate in its APK signature block,
   read over adb the way Android finds it, must match the expected one; the
   block is refused unless every v2, v3 and v3.1 scheme in it has one signer
   with that same certificate, a v2 or a v3 for the device's SDK level is
   there, and no scheme appears twice), the daemon
   opens a one-time token on its drag bridge (TCP, 127.0.0.1 only), maps a
   device port to it with `adb reverse` and starts
   `com.lume.connect/.universal.DragActivity` with `am start` (the activity
   requires `android.permission.DUMP`: the shell user can start it, apps
   cannot). Whoever answers that start gets the token, so a package under
   that name signed by anyone else is never started. The release
   certificate is built in (`LUME_UNIVERSAL_APK_CERT` overrides it); a Lume
   Connect built before this module has no drag activity, and its drops go
   to Download. "Lume Connect (dev)"
   (`com.lume.connect.dev`, the module alone, `android/universal-dev`) is
   only used on a test bench that opts in with
   `LUME_UNIVERSAL_DEV_APK=<SHA-256 of its certificate>`. The activity connects back, gets the
   names, sizes and types (never the desktop paths), and says it is ready;
   only then does the button go down on the device, on that invisible
   activity, which starts a global Android drag of `content://` URIs of its
   own provider. Its window then stops taking input, so the drag moves over
   the app below, and the release drops the files on whatever app takes
   them. The provider serves the copies the app fetches in the background
   (seekable; a read of one still coming waits for it). The drop URIs name
   the drag by an id of the app's own, never by the bridge token.
   The token lives as long as the app's control connection, which the app
   closes once the copies are complete (or on a cancel, a failure, its 8 s
   deadline); the daemon revokes it too when the drag is reset, cancelled or
   saved in Download. A drag that ended on the device is only let go by the
   daemon, never closed: its copies finish, and the app (which stays while
   it delivers or saves) closes the link. An unclaimed token expires in 20 s,
   any token (and its control connection) in 10 min,
   and a revoked one stops the reads in progress. The bridge serves 8
   connections at once (more are closed), drops a reader that takes nothing
   for 30 s, and a device with no token left loses its `adb reverse`.
   The copies (`cacheDir/universal/<id>`) go when the drag ends: at once if it
   was cancelled, failed, expired or saved in Download (fetching stops, half
   copies are deleted), two minutes after a drop an app took.
   Only absolute paths of regular files and folders are carried: never a
   symlink itself, nothing under `/proc`, `/sys` or `/dev` (also through a
   link among the parents), at most 4 GiB per file and 8 GiB per drag; a
   folder only if nothing inside is a symlink or a special file and it has
   at most 2000 entries (`adb push` would follow a link). The bridge serves
   the file described (same device and inode, a regular file) and no more
   than its size then. The app keeps its copies under fixed names.
3. **No app took them**, or Lume Connect is not there, or the drag has a
   folder or more than 1 GiB, or the button came up before the app was ready: they are saved in
   Download (the app through MediaStore; the daemon with `adb push`, never
   over an existing name, in any case, and not at all if Download cannot be
   listed, then a media scan and a notification from the shell).
4. **Going back to the desktop** with the button held, Ctrl+Alt+Esc, a lock:
   once the button went down on the app (it may be dragging before it says
   so), the daemon has it end its drag (`cancelDragAndDrop`, answered within
   400 ms) before the button comes up on the device, so nothing is dropped
   where the pointer happened to be; a press that arrives after the cancel
   starts nothing. A drop in that same window (button down on the app, no
   `dragging` yet) waits up to 2 s for the app: `dragging` makes it the
   app's, `failed`, the app going or the deadline send it to Download, never
   both.

`LUME_UNIVERSAL_APK=0` skips the app (everything goes to Download).
`LUME_UNIVERSAL_EXTRA_SERIALS` admits non-USB serials such as an emulator on
a test bench; network serials are refused even then.

Bridge lines are JSON, one per line. App → daemon: `hello {token}`, `get
{token, index}` (on its own connection; the bytes follow, then EOF),
`ready`, `dragging`, `failed {why}`, `ended {accepted}`, `cancelled`, `saved
{names}`. Daemon → app: `files {files:[{name,size,mime}]}`, `cancel`, `close`.
