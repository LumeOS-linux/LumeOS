# Lume Connect Protocol v1

## Transport

1. **Android ↔ Desktop / Relay:** WebSocket (UTF-8 JSON text frames per message; binary payloads such as clipboard images encoded in base64).
   - Connection priority on Android:
     1. **WSS Relay** (`wss://relay.example.com/ws`, port 443 — works across any Wi-Fi or mobile network; reconnecting immediately evicts stale sessions with the same `device_id`).
     2. **Direct LAN / Tailscale** (`ws://<desktop-ip>:4780/ws`).
     3. **Bluetooth PAN fallback** (resolves the desktop peer via `ip neigh` using the configured desktop Bluetooth MAC, port `4780`).
2. **Local desktop IPC (`lume-ctl` and desktop integrations):** Unix domain socket at `$XDG_RUNTIME_DIR/lume-connect.sock` (newline-delimited JSON: 1 request → 1 response).
3. **Android inter-app bridge (`lume-sdk`):** Bound AIDL service `com.lume.connect/.bridge.LumeBridgeService`, guarded by `<permission android:name="com.lume.connect.permission.BRIDGE" android:protectionLevel="signature" />`.

## Handshake & Keepalive

### Client → Server (`hello`)
```json
{
  "t": "hello",
  "token": "<shared-secret>",
  "device_id": "phone",
  "name": "Android Phone",
  "role": "android",
  "capabilities": ["shell", "clipboard", "bt", "phone_status", "bus"]
}
```

### Server → Client (`welcome`)
```json
{
  "t": "welcome",
  "peer_id": "desktop",
  "online": [
    {"device_id": "desktop", "name": "Desktop", "role": "desktop", "capabilities": ["clipboard", "bt", "bus"]},
    {"device_id": "phone", "name": "Android Phone", "role": "android", "capabilities": ["shell", "clipboard", "bt", "phone_status", "bus"]}
  ]
}
```

### Ping / Pong
- `{"t": "ping", "ts": 1765660000000}` ↔ `{"t": "pong", "ts": 1765660000000}` (every 25 s; timeout 75 s).

## Domain Messages

### 1. Presence (`devices`)
```json
{"t": "devices", "online": [...]}
```

### 2. ClipSync (`clip`, `clip_incoming`, `clip_ack`)
- `clip`:
  ```json
  {"t": "clip", "from": "phone", "to": null, "kind": "text", "text": "hello", "hash": "ab12...", "secret": false}
  ```
  For images: `"kind": "image"`, `"mime": "image/png"`, `"data_b64": "..."`.
- `clip_incoming`: notifies peers before sending a large image (`{"t": "clip_incoming", "from": "phone", "kind": "image", "size": 620000, "hash": "..."}`).
- `clip_ack`: `{"t": "clip_ack", "hash": "...", "delivered_to": ["desktop"], "reason": null}`. A clip that was left out has nobody in `delivered_to`, and the `reason`: `too-big`, `unsupported`, `invalid`, `no-display` or `not-copied`. An image that cannot be converted stays out too.

**Secrets stay where they were copied.** A copy its app marked as secret (`x-kde-passwordManagerHint` on the desktop, `IS_SENSITIVE` on Android), text or image, is not sent at all, by the relay or directly: the relay reads what it carries, and a direct peer only shows the token, which the relay has too. The person is told that it was not sent, and nothing about it. This holds until the two sides share a key the relay does not have. A clip with `"secret": true` from an older version is still applied, marked, and is not answered: its hash would be enough to find a short password.

**What comes in is measured first:** text up to 1 000 000 characters (100 000 on Android), images up to 10 MB and 64 megapixels, read from the image's head before anything decodes it.

### 3. Privileged Shell (`shell_req` / `shell_res`)
Executes a `uid=2000` shell command through the warm Shizuku `UserService` without SSH or Termux:
```json
{"t": "shell_req", "rid": "1", "to": "phone", "command": "dumpsys battery", "timeout_ms": 15000}
{"t": "shell_res", "rid": "1", "from": "phone", "ok": true, "exit_code": 0, "stdout": "...", "ms": 24}
```

### 4. Phone Status & Radios (`phone_status_req` / `phone_status_res`, `radio_set_req` / `radio_set_res`)
Reads battery, Wi-Fi, cellular, and radio state directly from Android system services in under 50 ms:
```json
{"t": "phone_status_req", "rid": "2", "to": "phone"}
{"t": "phone_status_res", "rid": "2", "from": "phone", "ok": true, "status": {"airplane": false, "mobile_data": true, "battery": {...}, "wifi": {...}, "cell": {...}}}
```
```json
{"t": "radio_set_req", "rid": "3", "to": "phone", "radio": "wifi", "enabled": false}
{"t": "radio_set_res", "rid": "3", "from": "phone", "ok": true, "error": null}
```

### 5. Bluetooth & Headset Switching (`bt_req` / `bt_res`, `headset_switch_req` / `headset_state`)
Controls bonded Bluetooth devices (`list`, `state`, `connect`, `disconnect`, `religa`) and orchestrates fast headset handoffs across Desktop, Phone, and Tablet:
```json
{"t": "bt_req", "rid": "4", "to": "phone", "op": "disconnect", "mac": "AA:BB:CC:DD:EE:FF", "wait_ms": 8000, "rounds": 3, "strong_ms": 2000, "hold": true}
{"t": "bt_res", "rid": "4", "from": "phone", "ok": true, "bredr": false, "audio": false, "free": true, "battery": 85, "ms": 2310}
```

### 6. Generic Satellite Event Bus (`bus`)
Any companion Android app built with `lume-sdk` (a custom automation satellite, for one) can publish and subscribe to events without changing the core protocol:
```json
{"t": "bus", "from": "phone", "to": "desktop", "topic": "notif.mirror", "payload": {"app": "com.example.chat", "title": "..."}}
```
