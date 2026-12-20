#!/usr/bin/env python3
"""bench/vm/type_app.py: pure-Python Wayland client for the `quadros-a-toa` scene.

Commits a new buffer on each key press (after 2 ms simulated redraw work), ignores
key releases, tracks ev->recv and ev->present latencies via wp_presentation, and
records pointer wheel events. Based on Z7's q1-vm-two-screens.sh test client.
"""

import array
import json
import mmap
import os
import select
import socket
import struct
import sys
import time

KEY_Q = 16


def pack_str(s: str) -> bytes:
    b = s.encode("utf-8") + b"\x00"
    return struct.pack("<I", len(b)) + b + b"\x00" * ((-len(b)) % 4)


def pack_msg(obj: int, op: int, payload: bytes = b"") -> bytes:
    return struct.pack("<II", obj, ((8 + len(payload)) << 16) | op) + payload


class TypeApp:
    def __init__(self, app_id: str = "bench.type-app"):
        rt, disp = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
        self.app_id = app_id
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(os.path.join(rt, disp))
        self.sock.setblocking(False)
        self.next_id = 2
        self.buf = b""
        self.globals: dict[str, tuple[int, int]] = {}
        self.clk_id: int | None = None
        self.configured = False
        self.registry_id = 0
        self.wl_compositor = self.wl_shm = self.xdg_wm_base = self.wl_seat = self.wp_presentation = None
        self.xdg_surface = self.toplevel = self.surface = self.wl_pointer = self.wl_keyboard = None
        self.pres_fbs: dict[int, dict] = {}
        self.sync_done: set[int] = set()
        self.done = False
        self.buf_idx = 0
        self.buf_ids: list[int] = []
        self.cur_w, self.cur_h = 800, 600
        self.pending_size: tuple[int, int] | None = None
        self.fd: int | None = None
        self.mm: mmap.mmap | None = None
        self.pool_id: int | None = None
        self.bsize = 0
        self.commit_seq = 0
        self.key_recv_ms: list[float] = []
        self.key_pres_ms: list[float] = []
        self.wheel_recv_ms: list[float] = []
        self.keys_pressed = 0
        self.keys_released = 0

    def now_ns(self) -> int:
        return time.clock_gettime_ns(self.clk_id if self.clk_id is not None else time.CLOCK_MONOTONIC)

    def _ev_ms_to_ns(self, t_ev_ms: int, now_ns: int) -> int:
        now_ms = now_ns // 1_000_000
        diff_ms = (now_ms - t_ev_ms) & 0xFFFFFFFF
        if diff_ms > 0x7FFFFFFF:
            diff_ms -= 0x100000000
        return (now_ms - diff_ms) * 1_000_000

    def alloc_id(self) -> int:
        i = self.next_id
        self.next_id += 1
        return i

    def send(self, data: bytes, fds: list[int] | None = None) -> None:
        if fds:
            self.sock.sendmsg([data], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", fds))])
        else:
            self.sock.sendall(data)

    def _rebuild_buffers(self, w: int, h: int) -> None:
        w, h = min(max(int(w), 64), 1920), min(max(int(h), 64), 1200)
        for bid in self.buf_ids:
            self.send(pack_msg(bid, 0))
        if self.pool_id is not None:
            self.send(pack_msg(self.pool_id, 1))
        if self.mm is not None:
            self.mm.close()
        if self.fd is not None:
            os.close(self.fd)
        self.buf_ids = []
        self.cur_w, self.cur_h = w, h
        stride = w * 4
        bsize = stride * h
        fd = os.memfd_create("bench-type-shm")
        os.ftruncate(fd, bsize * 2)
        self.mm = mmap.mmap(fd, bsize * 2)
        self.fd = fd
        self.bsize = bsize
        self.pool_id = self.alloc_id()
        self.send(pack_msg(self.wl_shm, 0, struct.pack("<Ii", self.pool_id, bsize * 2)), fds=[fd])
        for i in range(2):
            bid = self.alloc_id()
            self.send(pack_msg(self.pool_id, 0, struct.pack("<IiiiiI", bid, i * bsize, w, h, stride, 1)))
            self.buf_ids.append(bid)

    def read_events(self, timeout: float = 0.02) -> None:
        r, _, _ = select.select([self.sock], [], [], timeout)
        if not r:
            return
        now_ns = self.now_ns()
        try:
            data, ancdata, _, _ = self.sock.recvmsg(65536, socket.CMSG_SPACE(1024))
        except BlockingIOError:
            return
        for lvl, typ, cdata in ancdata:
            if lvl == socket.SOL_SOCKET and typ == socket.SCM_RIGHTS:
                fds = array.array("i")
                fds.frombytes(cdata[: len(cdata) - (len(cdata) % fds.itemsize)])
                for fd in fds:
                    try:
                        os.close(fd)
                    except OSError:
                        pass
        if not data:
            raise EOFError("disconnected")
        self.buf += data
        pos = 0
        blen = len(self.buf)
        while pos + 8 <= blen:
            obj, word = struct.unpack_from("<II", self.buf, pos)
            size, op = word >> 16, word & 0xFFFF
            if size < 8 or pos + size > blen:
                break
            payload = self.buf[pos + 8 : pos + size]
            pos += size
            self.dispatch(obj, op, payload, now_ns)
        self.buf = self.buf[pos:]

    def dispatch(self, obj: int, op: int, payload: bytes, now_ns: int) -> None:
        if obj == self.registry_id and op == 0:
            name, slen = struct.unpack_from("<II", payload, 0)
            iface = payload[8 : 8 + slen - 1].decode()
            off = 8 + slen + ((-slen) % 4)
            ver = struct.unpack_from("<I", payload, off)[0]
            self.globals[iface] = (name, ver)
        elif obj in self.sync_done and op == 0:
            self.sync_done.remove(obj)
        elif obj == self.xdg_wm_base and op == 0:
            serial = struct.unpack_from("<I", payload, 0)[0]
            self.send(pack_msg(self.xdg_wm_base, 3, struct.pack("<I", serial)))
        elif obj == self.toplevel and op == 0:
            w, h = struct.unpack_from("<ii", payload, 0)
            if w > 0 and h > 0:
                self.pending_size = (w, h)
        elif obj == self.xdg_surface and op == 0:
            serial = struct.unpack_from("<I", payload, 0)[0]
            self.send(pack_msg(self.xdg_surface, 4, struct.pack("<I", serial)))
            if self.pending_size and (self.pending_size != (self.cur_w, self.cur_h) or not self.buf_ids):
                self._rebuild_buffers(*self.pending_size)
                self.pending_size = None
            elif not self.buf_ids:
                self._rebuild_buffers(self.cur_w, self.cur_h)
            if not self.configured:
                self.configured = True
                self.commit_frame(tag=None)
        elif obj == self.wp_presentation and op == 0:
            self.clk_id = struct.unpack_from("<I", payload, 0)[0]
        elif obj == self.wl_keyboard and op == 3:
            serial, t_ev_ms, key, state = struct.unpack_from("<IIII", payload, 0)
            if state == 1:
                if key == KEY_Q:
                    self.done = True
                    return
                self.keys_pressed += 1
                ev_ns = self._ev_ms_to_ns(t_ev_ms, now_ns)
                self.key_recv_ms.append((now_ns - ev_ns) / 1e6)
                time.sleep(0.002)
                self.commit_frame(tag={"ev_ns": ev_ns})
            elif state == 0 and key != KEY_Q:
                self.keys_released += 1
        elif obj == self.wl_pointer and op == 4:
            t_ev_ms, axis, val = struct.unpack_from("<IIi", payload, 0)
            ev_ns = self._ev_ms_to_ns(t_ev_ms, now_ns)
            self.wheel_recv_ms.append((now_ns - ev_ns) / 1e6)
        elif obj in self.pres_fbs:
            meta = self.pres_fbs.pop(obj)
            if op == 1 and meta and "ev_ns" in meta:
                sec_hi, sec_lo, nsec, refresh, _, _, _ = struct.unpack_from("<IIIIIII", payload, 0)
                pres_ns = (((sec_hi << 32) | sec_lo) * 1_000_000_000) + nsec
                self.key_pres_ms.append((pres_ns - meta["ev_ns"]) / 1e6)

    def roundtrip(self) -> None:
        cb = self.alloc_id()
        self.sync_done.add(cb)
        self.send(pack_msg(1, 0, struct.pack("<I", cb)))
        t0 = time.monotonic()
        while cb in self.sync_done and time.monotonic() - t0 < 2.0:
            self.read_events(0.02)

    def bind(self, iface: str, max_ver: int) -> int | None:
        if iface not in self.globals:
            return None
        name, ver = self.globals[iface]
        oid = self.alloc_id()
        self.send(
            pack_msg(self.registry_id, 0, struct.pack("<I", name) + pack_str(iface) + struct.pack("<II", min(ver, max_ver), oid))
        )
        return oid

    def setup(self) -> None:
        self.registry_id = self.alloc_id()
        self.send(pack_msg(1, 1, struct.pack("<I", self.registry_id)))
        self.roundtrip()
        self.wl_compositor = self.bind("wl_compositor", 4)
        self.wl_shm = self.bind("wl_shm", 1)
        self.xdg_wm_base = self.bind("xdg_wm_base", 2)
        self.wl_seat = self.bind("wl_seat", 5)
        self.wp_presentation = self.bind("wp_presentation", 1)
        self.roundtrip()
        self.wl_pointer = self.alloc_id()
        self.send(pack_msg(self.wl_seat, 0, struct.pack("<I", self.wl_pointer)))
        self.wl_keyboard = self.alloc_id()
        self.send(pack_msg(self.wl_seat, 1, struct.pack("<I", self.wl_keyboard)))
        self.surface = self.alloc_id()
        self.send(pack_msg(self.wl_compositor, 0, struct.pack("<I", self.surface)))
        self.xdg_surface = self.alloc_id()
        self.send(pack_msg(self.xdg_wm_base, 2, struct.pack("<II", self.xdg_surface, self.surface)))
        self.toplevel = self.alloc_id()
        self.send(pack_msg(self.xdg_surface, 1, struct.pack("<I", self.toplevel)))
        self.send(pack_msg(self.toplevel, 2, pack_str(self.app_id)))
        self.send(pack_msg(self.toplevel, 3, pack_str(self.app_id)))
        self.send(pack_msg(self.surface, 6))
        self.roundtrip()
        t0 = time.monotonic()
        while not self.configured and time.monotonic() - t0 < 2.0:
            self.read_events(0.02)

    def commit_frame(self, tag: dict | None = None) -> None:
        assert self.mm is not None
        self.commit_seq += 1
        idx = self.buf_idx % 2
        self.buf_idx += 1
        col = bytes([(self.commit_seq * 41) & 255, (self.commit_seq * 83) & 255, 0x90, 0xFF]) * self.cur_w
        off = idx * self.bsize
        self.mm[off : off + len(col)] = col
        fb = self.alloc_id() if (self.wp_presentation and tag) else None
        msgs = pack_msg(self.surface, 1, struct.pack("<Iii", self.buf_ids[idx], 0, 0))
        msgs += pack_msg(self.surface, 9, struct.pack("<iiii", 0, 0, self.cur_w, self.cur_h))
        if fb:
            self.pres_fbs[fb] = dict(tag)
            msgs += pack_msg(self.wp_presentation, 1, struct.pack("<II", self.surface, fb))
        msgs += pack_msg(self.surface, 6)
        self.send(msgs)


def stats_summary(xs: list[float]) -> dict:
    if not xs:
        return {"n": 0}
    xs = sorted(xs)
    n = len(xs)
    return {"n": n, "med": round(xs[n // 2], 2), "p95": round(xs[min(n - 1, int(n * 0.95))], 2), "max": round(xs[-1], 2)}


def main() -> int:
    ready_path = sys.argv[1] if len(sys.argv) > 1 else "/tmp/bench-type-ready"
    out_path = sys.argv[2] if len(sys.argv) > 2 else ""
    app = TypeApp()
    app.setup()
    with open(ready_path, "w") as fh:
        fh.write(str(os.getpid()))
    deadline = time.monotonic() + 25.0
    while not app.done and time.monotonic() < deadline:
        app.read_events(0.02)
    t_drain = time.monotonic() + 0.12
    while time.monotonic() < t_drain:
        app.read_events(0.02)
    out = {
        "keys_pressed": app.keys_pressed,
        "keys_released": app.keys_released,
        "key_ev_recv_ms": stats_summary(app.key_recv_ms),
        "key_ev_pres_ms": stats_summary(app.key_pres_ms),
        "wheel_ev_recv_ms": stats_summary(app.wheel_recv_ms),
    }
    txt = json.dumps(out)
    if out_path:
        with open(out_path, "w") as fh:
            fh.write(txt + "\n")
    print("TYPE_APP_JSON:" + txt, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
