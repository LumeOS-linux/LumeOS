#!/usr/bin/env python3
"""Isolated tests for scripts/lume-dpms against a mock Wayland compositor and fake hyprctl."""

from __future__ import annotations

import shutil
import socket
import struct
import subprocess
import tempfile
import threading
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DPMS = REPO_ROOT / "scripts" / "lume-dpms"


def pack_str(text: str) -> bytes:
    raw = text.encode("utf-8") + b"\x00"
    return struct.pack("=I", len(raw)) + raw + b"\x00" * ((-len(raw)) % 4)


def unpack_str(buf: bytes, off: int) -> tuple[str, int]:
    (n,) = struct.unpack_from("=I", buf, off)
    off += 4
    return buf[off : off + n - 1].decode("utf-8"), off + ((n + 3) & ~3)


def pack_msg(oid: int, op: int, payload: bytes = b"") -> bytes:
    return struct.pack("=II", oid, ((8 + len(payload)) << 16) | op) + payload


def main() -> int:
    tdir = Path(tempfile.mkdtemp(prefix="lume-dpms-test-"))
    try:
        sock_path = tdir / "wayland-test"
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(sock_path))
        srv.listen(4)

        modes = {10: 1, 11: 1}
        names = {10: "eDP-1", 11: "HDMI-A-1"}
        stop = threading.Event()

        def serve() -> None:
            srv.settimeout(0.2)
            while not stop.is_set():
                try:
                    conn, _ = srv.accept()
                except socket.timeout:
                    continue
                with conn:
                    conn.settimeout(2.0)
                    buf = bytearray()
                    reg_id = None
                    mgr_id = None
                    out_map: dict[int, int] = {}
                    pwr_map: dict[int, int] = {}
                    while True:
                        try:
                            chunk = conn.recv(4096)
                        except OSError:
                            break
                        if not chunk:
                            break
                        buf.extend(chunk)
                        while len(buf) >= 8:
                            oid, word = struct.unpack_from("=II", buf, 0)
                            sz, op = word >> 16, word & 0xFFFF
                            if len(buf) < sz:
                                break
                            pl = bytes(buf[8:sz])
                            del buf[:sz]
                            if oid == 1 and op == 1:
                                reg_id = struct.unpack_from("=I", pl, 0)[0]
                                conn.sendall(
                                    pack_msg(
                                        reg_id,
                                        0,
                                        struct.pack("=I", 1)
                                        + pack_str("zwlr_output_power_manager_v1")
                                        + struct.pack("=I", 1),
                                    )
                                )
                                for gn in (10, 11):
                                    conn.sendall(
                                        pack_msg(
                                            reg_id,
                                            0,
                                            struct.pack("=I", gn)
                                            + pack_str("wl_output")
                                            + struct.pack("=I", 4),
                                        )
                                    )
                            elif oid == 1 and op == 0:
                                cb = struct.unpack_from("=I", pl, 0)[0]
                                conn.sendall(pack_msg(cb, 0, struct.pack("=I", 0)))
                            elif oid == reg_id and op == 0:
                                gn = struct.unpack_from("=I", pl, 0)[0]
                                iface, off = unpack_str(pl, 4)
                                _ver, new_id = struct.unpack_from("=II", pl, off)
                                if iface == "zwlr_output_power_manager_v1":
                                    mgr_id = new_id
                                elif iface == "wl_output":
                                    out_map[new_id] = gn
                                    conn.sendall(pack_msg(new_id, 4, pack_str(names[gn])))
                            elif oid == mgr_id and op == 0:
                                pwr_id, out_id = struct.unpack_from("=II", pl, 0)
                                gn = out_map[out_id]
                                pwr_map[pwr_id] = gn
                                conn.sendall(pack_msg(pwr_id, 0, struct.pack("=I", modes[gn])))
                            elif oid in pwr_map and op == 0:
                                m = struct.unpack_from("=I", pl, 0)[0]
                                gn = pwr_map[oid]
                                modes[gn] = m
                                conn.sendall(pack_msg(oid, 0, struct.pack("=I", m)))

        th = threading.Thread(target=serve, daemon=True)
        th.start()

        base_env = {
            "PATH": "/usr/bin:/bin",
            "XDG_RUNTIME_DIR": str(tdir),
            "WAYLAND_DISPLAY": "wayland-test",
        }

        res = subprocess.run([str(DPMS), "status"], env=base_env, capture_output=True, text=True, check=True)
        assert "eDP-1: on" in res.stdout and "HDMI-A-1: on" in res.stdout, res.stdout

        subprocess.run([str(DPMS), "off"], env=base_env, check=True)
        assert modes == {10: 0, 11: 0}, f"expected off, got {modes}"
        res = subprocess.run([str(DPMS), "status"], env=base_env, capture_output=True, text=True, check=True)
        assert "eDP-1: off" in res.stdout and "HDMI-A-1: off" in res.stdout, res.stdout

        subprocess.run([str(DPMS), "on"], env=base_env, check=True)
        assert modes == {10: 1, 11: 1}, f"expected on, got {modes}"

        fbin = tdir / "bin"
        fbin.mkdir()
        hlog = tdir / "hyprctl.log"
        hc = fbin / "hyprctl"
        hc.write_text(f'#!/bin/sh\necho "$*" >> "{hlog}"\nexit 0\n')
        hc.chmod(0o755)
        henv = dict(base_env, PATH=f"{fbin}:/usr/bin:/bin", HYPRLAND_INSTANCE_SIGNATURE="live-hypr")
        subprocess.run([str(DPMS), "off"], env=henv, check=True)
        assert hlog.read_text().strip() == "dispatch dpms off"
        assert modes == {10: 1, 11: 1}

        hc.write_text("#!/bin/sh\nexit 1\n")
        hc.chmod(0o755)
        subprocess.run([str(DPMS), "off"], env=henv, check=True)
        assert modes == {10: 0, 11: 0}, "stale Hyprland env must fall back to Wayland protocol"

        bad = subprocess.run([str(DPMS)], env=base_env, capture_output=True)
        assert bad.returncode == 2

        stop.set()
        th.join(timeout=2)
        srv.close()
        print("ALL LUME-DPMS TESTS PASSED")
        return 0
    finally:
        shutil.rmtree(tdir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
