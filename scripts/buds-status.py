#!/usr/bin/env python3
"""Read Samsung Galaxy Buds' battery and noise mode, and set the mode (stdlib only).

BlueZ only exposes one battery value per device; the split comes from Samsung's own
protocol. The buds push a status frame right after the RFCOMM channel opens, so a plain
read sends NOTHING: it finds the channel over SDP, reads the first status frame and
closes. --noise also sends the mode after that frame. It prints one JSON object and exits
0, or exits 1 with {"error": ...}.

The buds report the case only when in it or recently out of it, and 0 otherwise. The
last real value is kept in ~/.cache/lumeos/buds.json with its time.

Protocol: SOM 0xFD | header LE (size = bits 0-9) | id | payload | CRC LE | EOM 0xDD, where
CRC-16/XMODEM covers id + payload. Offsets checked against a Buds 3 Pro (revision 4).

Usage: buds-status.py AA:BB:CC:DD:EE:FF [--noise 0|1|2]   (0 off, 1 reduction, 2 ambient)
       buds-status.py AA:BB:CC:DD:EE:FF --watch

--watch keeps the channel open: one JSON object per line, a full status on every status
frame (the same shape as a plain read, plus "event": "status") and {"event": "noise",
"noiseMode": N} the moment the mode changes on the buds themselves (message 0x77, payload
byte 0 — seen on a Buds 3 Pro switching by touch-and-hold). Lines "noise N" on stdin set
the mode through the SAME connection: while the watcher holds the channel, a second
connection fails with EBUSY. Exits 1 with {"error": ...} when the link drops.
"""

import json
import os
import select
import socket
import struct
import sys
import tempfile
import time
import uuid
from pathlib import Path

SERVICE_UUID = "2e73a4ad-332d-41fc-90e2-16bef06523f2"
ID_STATUS, ID_EXTENDED = 0x60, 0x61
ID_NOISE_SET = 0x78
ID_NOISE_UPDATE = 0x77
NOISE_OFFSET_EXTENDED = 12
SETTLE_AFTER_WRITE_S = 0.4
FRAGMENT_BIT = 0x2000
# Charging flags: byte 7 of 0x60, byte 42 of 0x61 on a Buds 3 Pro. Offsets and bits follow
# GalaxyBudsClient's decoders.
CHARGING_OFFSET = {ID_STATUS: 7, ID_EXTENDED: 42}
CHARGING_LEFT, CHARGING_RIGHT, CHARGING_CASE = 0x10, 0x04, 0x01
PLACEMENT_IN_CASE = (3, 4)
CONNECT_TIMEOUT_S = 8
READ_WINDOW_S = 6
CACHE = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "lumeos/buds.json"


def crc16(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x1021) if crc & 0x8000 else crc << 1
            crc &= 0xFFFF
    return crc


def parse_element(buf: bytes, i: int):
    """One SDP data element: returns ((kind, value), next index)."""
    descriptor = buf[i]
    kind, size = descriptor >> 3, descriptor & 7
    i += 1
    if size <= 4:
        length = 0 if kind == 0 else 1 << size
    else:
        width = {5: 1, 6: 2, 7: 4}[size]
        length = int.from_bytes(buf[i:i + width], "big")
        i += width
    raw = buf[i:i + length]
    if len(raw) != length:
        raise ValueError("truncated SDP element")
    end = i + length
    if kind in (6, 7):
        items, j = [], i
        while j < end:
            item, j = parse_element(buf, j)
            items.append(item)
        return ("seq", items), end
    if kind == 3:
        return ("uuid", raw), end
    if kind in (1, 2):
        return ("int", int.from_bytes(raw, "big")), end
    return ("other", raw), end


def find_rfcomm(node):
    """The channel is the integer next to UUID 0x0003 in the protocol descriptor list."""
    if node[0] != "seq":
        return None
    items = node[1]
    if (len(items) >= 2 and items[0][0] == "uuid"
            and int.from_bytes(items[0][1], "big") == 3 and items[1][0] == "int"):
        return items[1][1]
    for item in items:
        channel = find_rfcomm(item)
        if channel is not None:
            return channel
    return None


def _require_bluetooth() -> None:
    if not hasattr(socket, "AF_BLUETOOTH") or not hasattr(socket, "BTPROTO_RFCOMM"):
        raise ValueError("Bluetooth sockets not supported")


def rfcomm_channel(mac: str) -> int:
    _require_bluetooth()
    sock = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_SEQPACKET, socket.BTPROTO_L2CAP)
    sock.settimeout(CONNECT_TIMEOUT_S)
    try:
        sock.connect((mac, 1))
        continuation, attributes, transaction = b"", b"", 1
        for _ in range(16):
            params = (b"\x35\x11\x1c" + uuid.UUID(SERVICE_UUID).bytes + struct.pack(">H", 0xFFFF)
                      + b"\x35\x03\x09\x00\x04" + bytes([len(continuation)]) + continuation)
            sock.send(struct.pack(">BHH", 0x06, transaction, len(params)) + params)
            reply = sock.recv(4096)
            if reply[0] != 0x07:
                raise ValueError("unexpected SDP reply")
            count = struct.unpack(">H", reply[5:7])[0]
            attributes += reply[7:7 + count]
            size = reply[7 + count]
            continuation = reply[8 + count:8 + count + size]
            transaction += 1
            if not continuation:
                break
    finally:
        sock.close()
    channel = find_rfcomm(parse_element(attributes, 0)[0]) if attributes else None
    if not channel:
        raise ValueError("no Samsung channel on this device")
    return channel


def frames(buffer: bytearray):
    """Pop every complete, CRC-valid frame; resyncs on the next 0xFD after a bad one."""
    while True:
        start = buffer.find(0xFD)
        if start < 0:
            buffer.clear()
            return
        del buffer[:start]
        if len(buffer) < 3:
            return
        header = buffer[1] | buffer[2] << 8
        size = header & 0x3FF
        total = size + 4
        if size < 3:
            del buffer[0]
            continue
        if len(buffer) < total:
            return
        frame = bytes(buffer[:total])
        body = frame[3:total - 3]
        if frame[-1] != 0xDD or crc16(body) != (frame[total - 3] | frame[total - 2] << 8):
            del buffer[0]
            continue
        del buffer[:total]
        yield header, body[0], body[1:]


def percent(value: int):
    return value if 1 <= value <= 100 else None


def build_frame(message: int, payload: bytes) -> bytes:
    body = bytes([message]) + payload
    return (b"\xfd" + struct.pack("<H", len(body) + 2) + body
            + struct.pack("<H", crc16(body)) + b"\xdd")


def parse_status(message: int, payload: bytes):
    # The extended frame has one more byte (ear type) before the batteries.
    base = 2 if message == ID_EXTENDED else 1
    if len(payload) < base + 6:
        return None
    placement = payload[base + 4]
    left_place, right_place = placement >> 4, placement & 0x0F
    offset = CHARGING_OFFSET[message]
    charging = payload[offset] if len(payload) > offset else 0
    return {
        # Placement 0 means that bud is not connected, so its byte says nothing.
        "left": percent(payload[base]) if left_place else None,
        "right": percent(payload[base + 1]) if right_place else None,
        "case": percent(payload[base + 5]),
        "placementLeft": left_place,
        "placementRight": right_place,
        # A bud only charges in the case, so a set flag anywhere else is not believed.
        "chargingLeft": bool(charging & CHARGING_LEFT) and left_place in PLACEMENT_IN_CASE,
        "chargingRight": bool(charging & CHARGING_RIGHT) and right_place in PLACEMENT_IN_CASE,
        "chargingCase": bool(charging & CHARGING_CASE),
        # Only the extended frame carries it; -1 means this read did not say.
        "noiseMode": payload[NOISE_OFFSET_EXTENDED]
                     if message == ID_EXTENDED and len(payload) > NOISE_OFFSET_EXTENDED else -1,
    }


def read_status(mac: str, noise: int | None = None):
    channel = rfcomm_channel(mac)
    sock = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_STREAM, socket.BTPROTO_RFCOMM)
    sock.settimeout(CONNECT_TIMEOUT_S)
    try:
        sock.connect((mac, channel))
        buffer = bytearray()
        deadline = time.monotonic() + READ_WINDOW_S
        while (remaining := deadline - time.monotonic()) > 0:
            sock.settimeout(remaining)
            try:
                data = sock.recv(4096)
            except TimeoutError:
                break
            if not data:
                raise ValueError("the buds closed the channel")
            buffer += data
            for header, message, payload in frames(buffer):
                if message in (ID_STATUS, ID_EXTENDED) and not header & FRAGMENT_BIT:
                    status = parse_status(message, payload)
                    if status:
                        if noise is not None:
                            sock.sendall(build_frame(ID_NOISE_SET, bytes([noise])))
                            status["noiseMode"] = noise
                            # Closing right away can drop the frame before it leaves.
                            time.sleep(SETTLE_AFTER_WRITE_S)
                        return status
    finally:
        sock.close()
    raise ValueError("no status from the buds")


def watch(mac: str) -> None:
    channel = rfcomm_channel(mac)
    sock = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_STREAM, socket.BTPROTO_RFCOMM)
    sock.settimeout(CONNECT_TIMEOUT_S)
    sock.connect((mac, channel))
    sock.setblocking(False)
    stdin = sys.stdin.fileno()
    inputs = [sock, stdin]
    buffer, pending = bytearray(), b""

    def emit(obj: dict) -> None:
        print(json.dumps(obj), flush=True)

    try:
        while True:
            ready, _, _ = select.select(inputs, [], [])
            if stdin in ready:
                chunk = os.read(stdin, 1024)
                if not chunk:
                    inputs.remove(stdin)   # the shell closed stdin: keep reading the buds
                pending += chunk
                while b"\n" in pending:
                    line, pending = pending.split(b"\n", 1)
                    parts = line.decode(errors="replace").split()
                    if len(parts) == 2 and parts[0] == "noise" and parts[1] in ("0", "1", "2"):
                        sock.setblocking(True)
                        sock.sendall(build_frame(ID_NOISE_SET, bytes([int(parts[1])])))
                        sock.setblocking(False)
                        emit({"event": "noise", "noiseMode": int(parts[1]), "source": "pc"})
            if sock in ready:
                data = sock.recv(4096)
                if not data:
                    raise ValueError("the buds closed the channel")
                buffer += data
                for header, message, payload in frames(buffer):
                    if header & FRAGMENT_BIT:
                        continue
                    if message in (ID_STATUS, ID_EXTENDED):
                        status = parse_status(message, payload)
                        if status:
                            emit({"event": "status", **merge_case(mac, status)})
                    elif message == ID_NOISE_UPDATE and payload:
                        emit({"event": "noise", "noiseMode": payload[0], "source": "buds"})
    finally:
        sock.close()


def save_cache(cache: dict) -> None:
    CACHE.parent.mkdir(parents=True, exist_ok=True)
    handle, temp = tempfile.mkstemp(dir=CACHE.parent, prefix=".buds-")
    try:
        with os.fdopen(handle, "w") as out:
            json.dump(cache, out)
        os.replace(temp, CACHE)
    except BaseException:
        Path(temp).unlink(missing_ok=True)
        raise


def merge_case(mac: str, status: dict) -> dict:
    """Attach the last known case value, and save a new one."""
    try:
        cache = json.loads(CACHE.read_text())
    except (OSError, ValueError):
        cache = {}
    if not isinstance(cache, dict):
        cache = {}
    entry = cache.get(mac)
    if not isinstance(entry, dict):
        entry = {}
    if status["case"] is not None:
        entry = {"case": status["case"], "caseAt": int(time.time() * 1000)}
        cache[mac] = entry
        # Only a convenience: failing to save must not lose a reading that succeeded.
        try:
            save_cache(cache)
        except OSError:
            pass
    status["case"] = entry.get("case")
    status["caseAt"] = entry.get("caseAt", 0)
    return status


def main() -> int:
    args = sys.argv[1:]
    noise = None
    if len(args) == 2 and args[1] == "--watch":
        try:
            watch(args[0])
        except ValueError as error:
            print(json.dumps({"error": str(error)}), flush=True)
        except (OSError, IndexError, struct.error) as error:
            print(json.dumps({"error": type(error).__name__}), flush=True)
        return 1
    if len(args) == 3 and args[1] == "--noise" and args[2] in ("0", "1", "2"):
        noise = int(args[2])
    elif len(args) != 1:
        print(json.dumps({"error": "usage: buds-status.py MAC [--noise 0|1|2]"}))
        return 1
    mac = args[0]
    try:
        print(json.dumps(merge_case(mac, read_status(mac, noise))))
        return 0
    except ValueError as error:
        print(json.dumps({"error": str(error)}))
        return 1
    except (OSError, IndexError, struct.error) as error:
        # A link dropping mid-exchange: empty or truncated replies land here too.
        print(json.dumps({"error": type(error).__name__}))
        return 1


if __name__ == "__main__":
    sys.exit(main())
