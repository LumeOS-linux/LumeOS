#!/usr/bin/env python3
"""bench/vm/vm_harness.py: runs all LumeOS benchmark scenes inside the lumeos-dev VM.

Called by bench/run on the host over SSH. Sets up the dual-screen topology matching
Gabriel's real setup (1920x1200@1.0 + 3840x2160@1.5), runs the requested scenes,
emits one JSON document on stdout, and always restores the VM to its prior state.

Each scene executes in two short phases:
  1. Clean performance phase (no screen copy overhead): captures true compositor
     frame_stats (frames, late, worst_ms, average_ms, pointer) and per-process CPU/frame.
  2. Visual capture phase (ext_image_copy_capture_v1 on the active output): captures
     edge jitter, input-to-first-frame presentation latency, and #e5e5e5 fill pixels.
"""

import argparse
import glob
import json
import os
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

PERF_SCENES = [
    "dock",
    "island",
    "popover",
    "launcher",
    "tiling",
    "drag",
    "resize_fast",
    "resize_chromium",
    "workspace_switch",
]

ALL_SCENES = PERF_SCENES + ["leak", "quadros-a-toa"]

# Measurement validity floors for `quadros-a-toa`.
# - 40 key presses and 20 wheel notches are injected into bench.type-app on Virtual-1.
# - Each key press commits one SHM buffer (~60 ms apart); requiring >= 20 frames on
#   Virtual-1 (50% of key commits) proves type_app actually rendered on Virtual-1 while
#   tolerating occasional coalescing under VM load.
# - ffplay renders testsrc2 at 30 fps on Virtual-2 across both phases (~3.4 s -> ~100 frames);
#   requiring >= 15 fps (50% of nominal 30 fps, floor 15 frames total) and > 0 frames in each
#   phase catches dead, stalled, or misplaced video with generous margin for virtual-GPU jitter.
QUADROS_EXPECTED_KEYS = 40
QUADROS_EXPECTED_WHEEL_STEPS = 20
QUADROS_MIN_V1_FRAMES = 20
QUADROS_V2_MIN_FPS = 15.0
QUADROS_MIN_V2_FRAMES = 15

GABRIEL_OUTPUTS_RON = """(
    config: {
        [
            (
                connector: "Virtual-1",
                make: "Red Hat, Inc.",
                model: "QEMU Monitor",
            ),
            (
                connector: "Virtual-2",
                make: "Unknown",
                model: "Unknown",
            ),
        ]: [
            (
                mode: ((3840, 2160), Some(60000)),
                vrr: r#false,
                scale: 1.5,
                transform: Normal,
                position: (1920, 0),
                enabled: r#true,
                xwayland_primary: true,
            ),
            (
                mode: ((1920, 1200), Some(59885)),
                vrr: r#false,
                scale: 1.0,
                transform: Normal,
                position: (0, 0),
                enabled: r#true,
                xwayland_primary: false,
            ),
        ],
    },
)
"""

GABRIEL_MOTION_JSON = json.dumps(
    {
        "enabled": True,
        "global_speed": 1.0,
        "open": {"style": "popin 92%", "dur_ms": 250, "pts": [0.29, 0.92, 0.61, 1.08]},
        "spring": {"settle_ms": 220.0, "bounce_pct": 0.5},
        "genie": {"style": "genie", "duration_ms": 310, "curve": 0.95, "grid": 16},
    }
)


def now_ms() -> float:
    return time.monotonic() * 1000.0


def find_pids_canonical(aliases: dict[str, str], extra: set[str]) -> dict[str, set[int]]:
    """Map canonical process names to unique PID sets (never double-count a PID)."""
    targets = {"lume-comp", "lume-bar"} | set(aliases.values()) | {aliases.get(n, n) for n in extra}
    out: dict[str, set[int]] = {n: set() for n in targets}
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            comm = Path(f"/proc/{entry}/comm").read_text().strip()
        except OSError:
            continue
        pid = int(entry)
        canon = aliases.get(comm)
        if canon is None:
            if comm in targets:
                canon = comm
            elif comm.startswith("bar-") and "lume-bar" in targets:
                canon = "lume-bar"
            elif comm.startswith("comp-") and "lume-comp" in targets:
                canon = "lume-comp"
            elif comm.startswith("chrom") and "chromium" in targets:
                canon = "chromium"
        if canon and canon in out:
            out[canon].add(pid)
    return out


def read_vm_rss_mb(pid: int) -> float:
    """Read process VmRSS in MiB from /proc/<pid>/status."""
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            if line.startswith("VmRSS:"):
                kb = int(line.split()[1])
                return kb / 1024.0
    except (OSError, IndexError, ValueError):
        pass
    return 0.0


def _parse_drm_size_bytes(val: str) -> int:
    parts = val.strip().split()
    if not parts:
        return 0
    num = float(parts[0])
    unit = parts[1].lower() if len(parts) > 1 else "b"
    if unit.startswith("k"):
        return int(num * 1024)
    if unit.startswith("m"):
        return int(num * 1024 * 1024)
    if unit.startswith("g"):
        return int(num * 1024 * 1024 * 1024)
    return int(num)


def read_drm_fdinfo_vram(pid: int) -> dict:
    """Read deduplicated DRM VRAM counters from /proc/<pid>/fdinfo/*."""
    clients: dict[str, dict[str, int]] = {}
    fdinfo_dir = f"/proc/{pid}/fdinfo"
    try:
        entries = os.listdir(fdinfo_dir)
    except OSError:
        return {"available": False, "total_vram_bytes": 0, "shared_vram_bytes": 0, "comp_only_vram_bytes": 0}
    for name in entries:
        try:
            txt = Path(f"{fdinfo_dir}/{name}").read_text(errors="replace")
        except OSError:
            continue
        if "drm-total-vram" not in txt and "drm-memory-vram" not in txt:
            continue
        cid = name
        tot = 0
        shared = 0
        has_vram = False
        for line in txt.splitlines():
            if line.startswith("drm-client-id:"):
                cid = line.split(":", 1)[1].strip()
            elif line.startswith("drm-total-vram:"):
                tot = _parse_drm_size_bytes(line.split(":", 1)[1])
                has_vram = True
            elif line.startswith("drm-memory-vram:") and not has_vram:
                tot = _parse_drm_size_bytes(line.split(":", 1)[1])
                has_vram = True
            elif line.startswith("drm-shared-vram:"):
                shared = _parse_drm_size_bytes(line.split(":", 1)[1])
        if has_vram:
            clients[cid] = {"total": tot, "shared": shared}
    if not clients:
        return {"available": False, "total_vram_bytes": 0, "shared_vram_bytes": 0, "comp_only_vram_bytes": 0}
    total_b = sum(c["total"] for c in clients.values())
    shared_b = sum(c["shared"] for c in clients.values())
    return {
        "available": True,
        "total_vram_bytes": total_b,
        "shared_vram_bytes": shared_b,
        "comp_only_vram_bytes": max(0, total_b - shared_b),
    }


def read_proc_cpu_ms(pid: int) -> float:
    """Read total CPU runtime in ms for all threads of a PID (nanosecond schedstat)."""
    total_ns = 0
    task_dir = f"/proc/{pid}/task"
    try:
        tids = os.listdir(task_dir)
    except OSError:
        return 0.0
    used_schedstat = False
    for tid in tids:
        try:
            parts = Path(f"{task_dir}/{tid}/schedstat").read_text().split()
            total_ns += int(parts[0])
            used_schedstat = True
        except (OSError, IndexError, ValueError):
            pass
    if used_schedstat:
        return total_ns / 1e6
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1].split()
        ticks_hz = os.sysconf("SC_CLK_TCK")
        return (int(fields[11]) + int(fields[12])) * 1000.0 / ticks_hz
    except (OSError, IndexError, ValueError):
        return 0.0


def snapshot_cpu_ms(aliases: dict[str, str], extra: set[str]) -> dict[str, float]:
    pids_map = find_pids_canonical(aliases, extra)
    return {name: sum(read_proc_cpu_ms(p) for p in pids) for name, pids in pids_map.items()}


def diff_cpu_ms(before: dict[str, float], after: dict[str, float]) -> dict[str, float]:
    out: dict[str, float] = {}
    total = 0.0
    for name in sorted(set(before) | set(after)):
        d = max(0.0, after.get(name, 0.0) - before.get(name, 0.0))
        if d > 0.0 or name in ("lume-comp", "lume-bar"):
            out[name] = round(d, 3)
            total += d
    out["total"] = round(total, 3)
    return out


def parse_frame_log(
    log_path: str,
    input_marks_ms: list[float],
    prefer_rgb: bool,
    diff_threshold: int = 200,
) -> dict:
    frames = []
    header = ""
    try:
        with open(log_path, "r", encoding="utf-8", errors="replace") as fh:
            for line in fh:
                line = line.strip()
                if not line:
                    continue
                if line.startswith("#"):
                    if not header:
                        header = line
                    continue
                parts = line.split()
                if len(parts) < 9:
                    continue
                idx = int(parts[0])
                pres_ms = float(parts[1])
                recv_ms = float(parts[2])
                rgbs = []
                for c in range(3):
                    tok = parts[3 + c]
                    if tok == "-":
                        rgbs.append(None)
                    else:
                        vals = [int(x) for x in tok.split(",")]
                        rgbs.append((vals[0], vals[1], vals[0] + vals[2], vals[1] + vals[3]))
                dtok = parts[6]
                dbox = None
                if dtok != "-":
                    dv = [int(x) for x in dtok.split(",")]
                    dbox = (dv[0], dv[1], dv[0] + dv[2], dv[1] + dv[3])
                diff_px = int(parts[7][1:])
                fill_px = int(parts[8][1:])
                frames.append(
                    {
                        "n": idx,
                        "pres_ms": pres_ms,
                        "recv_ms": recv_ms,
                        "rgbs": rgbs,
                        "dbox": dbox,
                        "diff_px": diff_px,
                        "fill_px": fill_px,
                    }
                )
    except OSError:
        pass

    def box_jitter(series_list: list[list[tuple[int, int, int, int] | None]]) -> dict:
        acc: list[int] = []
        reversals = 0
        for boxes in series_list:
            for edge in range(4):
                xs = [None if b is None else b[edge] for b in boxes]
                for i in range(1, len(xs) - 1):
                    a, b, c = xs[i - 1], xs[i], xs[i + 1]
                    if a is None or b is None or c is None:
                        continue
                    s0, s1 = b - a, c - b
                    if s0 != 0 or s1 != 0:
                        acc.append(abs(s1 - s0))
                    if s0 * s1 < 0:
                        reversals += 1
        acc.sort()
        n = len(acc)
        return {
            "mean_px": round(sum(acc) / n, 3) if n else 0.0,
            "p95_px": float(acc[int(n * 0.95)]) if n else 0.0,
            "max_px": float(acc[-1]) if n else 0.0,
            "reversals": reversals,
            "samples": n,
        }

    rgb_series = [[f["rgbs"][c] for f in frames] for c in range(3)]
    rgb_has_data = any(any(b is not None for b in s) for s in rgb_series)
    if prefer_rgb and rgb_has_data:
        jitter = box_jitter(rgb_series)
        jitter["source"] = "rgb"
    else:
        jitter = box_jitter([[f["dbox"] for f in frames]])
        jitter["source"] = "diff_bbox"

    # Input-to-first-frame latency: prefer presentation timestamp (excludes SHM copy delay).
    latencies: list[float] = []
    for t_in in input_marks_ms:
        for f in frames:
            if f["diff_px"] < diff_threshold:
                continue
            dt_pres = f["pres_ms"] - t_in
            dt_recv = f["recv_ms"] - t_in
            if 0.0 <= dt_pres <= 1000.0:
                latencies.append(dt_pres)
                break
            if 0.0 <= dt_recv <= 1000.0:
                latencies.append(dt_recv)
                break
    latency_ms = round(statistics.median(latencies), 2) if latencies else None

    fills = [f["fill_px"] for f in frames]
    max_fill = max(fills) if fills else 0
    total_fill = sum(fills)
    frames_with_fill = sum(1 for v in fills if v > 3000)

    dts = [
        frames[i]["pres_ms"] - frames[i - 1]["pres_ms"]
        for i in range(1, len(frames))
        if frames[i]["pres_ms"] > frames[i - 1]["pres_ms"]
    ]
    cap_late = sum(1 for dt in dts if dt > 25.0)
    cap_worst = round(max(dts), 2) if dts else 0.0
    cap_avg = round(sum(dts) / len(dts), 2) if dts else 0.0

    return {
        "header": header,
        "captured_frames": len(frames),
        "jitter": jitter,
        "input_to_first_frame_ms": latency_ms,
        "input_latencies_ms": [round(x, 2) for x in latencies],
        "fill_color_pixels": {
            "max_frame_px": int(max_fill),
            "total_px": int(total_fill),
            "frames_with_fill": int(frames_with_fill),
        },
        "capture_timing": {
            "frames": len(frames),
            "late": cap_late,
            "worst_ms": cap_worst,
            "average_ms": cap_avg,
        },
    }


class MouseClient:
    def __init__(self, script_path: str):
        self.proc = subprocess.Popen(
            ["sudo", "python3", script_path, "--serve"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        line = self.proc.stdout.readline()
        if not line:
            err = self.proc.stderr.read()
            raise RuntimeError(f"uinput_mouse failed to start: {err}")
        info = json.loads(line)
        if not info.get("ready"):
            raise RuntimeError(f"uinput_mouse not ready: {info}")

    def send(self, payload: dict) -> dict:
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(json.dumps(payload) + "\n")
        self.proc.stdin.flush()
        line = self.proc.stdout.readline()
        if not line:
            raise RuntimeError("uinput_mouse closed unexpectedly")
        return json.loads(line)

    def close(self) -> None:
        try:
            self.send({"op": "quit"})
        except Exception:
            pass
        try:
            self.proc.wait(timeout=2)
        except Exception:
            self.proc.kill()


class VmHarness:
    def __init__(self, args: argparse.Namespace):
        self.work_dir = Path(args.work_dir)
        self.bar_bin = args.bar
        self.comp_bin = args.comp
        self.launcher_bin = args.launcher or str(Path.home() / ".local/bin/lume-launcher-ui")
        self.scenes = args.scenes.split(",") if args.scenes else list(PERF_SCENES)
        # Keep backups on persistent disk (~/.local/share/lume-bancada), NEVER in /tmp.
        self.backup_dir = Path.home() / ".local/share/lume-bancada/bench-backup"
        self.backup_dir.mkdir(parents=True, exist_ok=True)
        self.env: dict[str, str] = {}
        self.sock_path: str = ""
        self.mouse: MouseClient | None = None
        self.bg_proc: subprocess.Popen | None = None
        self.out_4k: dict = {}
        self.out_1080: dict = {}
        self.comp_log = Path("/tmp/lume-comp-tty1.log")
        self.comp_log_offset = 0
        self.bar_log = self.work_dir / "bar.log"

        # Process comm names (kernel truncates comm to 15 bytes).
        self.comp_comm = os.path.basename(self.comp_bin)[:15]
        self.bar_comm = os.path.basename(self.bar_bin)[:15]
        self.launcher_comm = os.path.basename(self.launcher_bin)[:15]
        self.comm_aliases = {
            self.comp_comm: "lume-comp",
            self.bar_comm: "lume-bar",
            self.launcher_comm: "lume-launcher-ui",
            "lume-launcher-u": "lume-launcher-ui",
        }

    def ipc(self, obj: dict, timeout: float = 3.0) -> dict:
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(timeout)
        s.connect(self.sock_path)
        s.sendall((json.dumps(obj) + "\n").encode())
        buf = b""
        while b"\n" not in buf:
            chunk = s.recv(65536)
            if not chunk:
                break
            buf += chunk
        s.close()
        return json.loads(buf.split(b"\n")[0])

    def frame_stats(self) -> dict | None:
        try:
            res = self.ipc({"op": "frame_stats"})
            if res.get("ok"):
                return res
        except Exception:
            pass
        return None

    def snapshot(self) -> dict:
        return self.ipc({"op": "snapshot"})["state"]

    def wayland_env(self) -> dict[str, str]:
        e = dict(os.environ)
        for k in (
            "XDG_RUNTIME_DIR",
            "WAYLAND_DISPLAY",
            "LUME_COMP_SOCK",
            "WGPU_BACKEND",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_CURRENT_DESKTOP",
            "HYPRLAND_INSTANCE_SIGNATURE",
        ):
            if k in self.env:
                e[k] = self.env[k]
        return e

    def kill_test_apps(self) -> None:
        for proc_name in ("window", "page", "chromium", "foot", "ffplay"):
            subprocess.run(["pkill", "-x", proc_name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if self.env:
            try:
                subprocess.run(
                    [self.launcher_bin, "quit"],
                    env=self.wayland_env(),
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    timeout=3,
                )
            except Exception:
                pass
        for name in (self.launcher_comm, "lume-launcher-u"):
            subprocess.run(["pkill", "-x", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(0.2)

    def read_bar_env(self) -> dict[str, str]:
        pids = []
        for cand in (self.bar_comm, "lume-bar"):
            res = subprocess.run(["pgrep", "-x", cand], capture_output=True, text=True)
            pids = res.stdout.strip().split()
            if pids:
                break
        if not pids:
            # Handle wrapper scripts that exec another cached bar-* binary.
            for entry in os.listdir("/proc"):
                if not entry.isdigit():
                    continue
                try:
                    if Path(f"/proc/{entry}/comm").read_text().strip().startswith("bar-"):
                        pids.append(entry)
                        break
                except OSError:
                    continue
        if not pids:
            raise RuntimeError("lume-bar process not found after session restart")
        raw = Path(f"/proc/{pids[0]}/environ").read_bytes().decode("utf-8", errors="replace")
        env = {}
        for item in raw.split("\0"):
            if "=" in item:
                k, v = item.split("=", 1)
                env[k] = v
        return env

    def setup(self) -> None:
        home = Path.home()
        comp_link = home / ".local/bin/lume-comp"
        bar_link = home / ".local/bin/lume-bar"
        outputs_ron = home / ".local/state/cosmic-comp/outputs.ron"
        motion_json = home / ".config/lumeos/motion.json"

        # 1. Check /tmp free space (>= 800 MiB) and back up VM state to persistent disk
        #    (~/.local/share/lume-bancada/bench-backup), verifying byte equality before touching anything.
        st_tmp = os.statvfs("/tmp")
        avail_mb = (st_tmp.f_bavail * st_tmp.f_frsize) // (1024 * 1024)
        if avail_mb < 800:
            raise RuntimeError(f"/tmp has only {avail_mb} MiB free (minimum 800 MiB required)")

        def safe_copy_verified(src: Path, dst: Path) -> None:
            tmp = dst.with_name(dst.name + ".tmp")
            shutil.copy2(src, tmp)
            if tmp.read_bytes() != src.read_bytes():
                tmp.unlink(missing_ok=True)
                raise RuntimeError(f"verified copy failed: {src} -> {dst}")
            os.replace(tmp, dst)

        def backup_if_real(src: Path, dst: Path) -> None:
            if not src.exists():
                return
            try:
                head = src.read_bytes()[:64]
                if b"# bench-wrapper" in head:
                    return
            except OSError:
                return
            safe_copy_verified(src, dst)

        backup_if_real(comp_link, self.backup_dir / "lume-comp.bak")
        backup_if_real(bar_link, self.backup_dir / "lume-bar.bak")
        if outputs_ron.exists() and not (self.backup_dir / "outputs.ron.bak").exists():
            txt_o = outputs_ron.read_text(errors="replace")
            if "mode: " not in txt_o:
                raise RuntimeError("outputs.ron is empty or invalid before benchmark start")
            safe_copy_verified(outputs_ron, self.backup_dir / "outputs.ron.bak")
        if motion_json.exists() and not (self.backup_dir / "motion.json.bak").exists():
            try:
                json.loads(motion_json.read_text())
            except Exception as exc:
                raise RuntimeError(f"motion.json is empty or invalid before benchmark start: {exc}") from exc
            safe_copy_verified(motion_json, self.backup_dir / "motion.json.bak")

        # 2. Apply Gabriel's approved motion config and deterministic dual-screen outputs.ron
        #    BEFORE restarting the session so lume-comp and lume-bar always anchor identically.
        motion_json.parent.mkdir(parents=True, exist_ok=True)
        motion_json.write_text(GABRIEL_MOTION_JSON)
        outputs_ron.parent.mkdir(parents=True, exist_ok=True)
        outputs_ron.write_text(GABRIEL_OUTPUTS_RON)

        # 3. Keep Virtual-2 OFF during initial session startup so lume-bar ALWAYS anchors
        #    deterministically to Virtual-1 (4K@1.5) instead of randomly binding to Virtual-2.
        v2_status = glob.glob("/sys/class/drm/card*-Virtual-2/status")
        if v2_status:
            subprocess.run(["sudo", "tee", v2_status[0]], input=b"off\n", stdout=subprocess.DEVNULL, check=True)
            subprocess.run(
                ["sudo", "udevadm", "trigger", "--subsystem-match=drm", "--action=change"],
                stdout=subprocess.DEVNULL,
                check=True,
            )
            time.sleep(0.5)

        # 4. Install temporary wrappers for BOTH lume-comp and lume-bar so the session
        #    supervises the exact binaries under test (zero duplicate bar processes!).
        comp_tmp = comp_link.with_name("lume-comp.bench-tmp")
        comp_tmp.write_text(
            "#!/usr/bin/env bash\n"
            "# bench-wrapper\n"
            "export COSMIC_SOFTWARE_OUTPUT_LIMITS=0\n"
            f'exec "{self.comp_bin}" "$@"\n'
        )
        os.chmod(comp_tmp, 0o755)
        os.replace(comp_tmp, comp_link)

        self.bar_log.write_bytes(b"")
        bar_tmp = bar_link.with_name("lume-bar.bench-tmp")
        bar_tmp.write_text(
            "#!/usr/bin/env bash\n"
            "# bench-wrapper\n"
            f'if [ $# -eq 0 ]; then exec "{self.bar_bin}" >>"{self.bar_log}" 2>&1; '
            f'else exec "{self.bar_bin}" "$@"; fi\n'
        )
        os.chmod(bar_tmp, 0o755)
        os.replace(bar_tmp, bar_link)

        if self.comp_log.exists():
            self.comp_log_offset = self.comp_log.stat().st_size

        # Restart compositor cleanly, resetting systemd getty@tty1 burst limit so repeated
        # alternating runs never hit start-limit-hit.
        subprocess.run(["sudo", "systemctl", "reset-failed", "getty@tty1.service"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for name in (self.comp_comm, "lume-comp", self.bar_comm, "lume-bar"):
            subprocess.run(["pkill", "-x", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(1.0)
        subprocess.run(["sudo", "systemctl", "reset-failed", "getty@tty1.service"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["sudo", "systemctl", "restart", "getty@tty1.service"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(2.5)
        for _ in range(40):
            found = (
                subprocess.run(["pgrep", "-x", self.bar_comm], stdout=subprocess.DEVNULL).returncode == 0
                or subprocess.run(["pgrep", "-x", "lume-bar"], stdout=subprocess.DEVNULL).returncode == 0
                or any(
                    Path(f"/proc/{e}/comm").read_text().strip().startswith("bar-")
                    for e in os.listdir("/proc")
                    if e.isdigit() and Path(f"/proc/{e}/comm").exists()
                )
            )
            if found:
                break
            time.sleep(0.25)
        time.sleep(1.2)

        self.env = self.read_bar_env()
        self.sock_path = self.env["LUME_COMP_SOCK"]

        # 5. Now enable Virtual-2 and wait for compositor to see both outputs, then configure
        #    Gabriel's exact dual-screen topology:
        #      Virtual-2: 1920x1200 @ scale 1.0 at (0, 0)
        #      Virtual-1: 3840x2160 @ scale 1.5 at (1920, 0)
        if v2_status:
            subprocess.run(["sudo", "tee", v2_status[0]], input=b"on\n", stdout=subprocess.DEVNULL, check=True)
            subprocess.run(
                ["sudo", "udevadm", "trigger", "--subsystem-match=drm", "--action=change"],
                stdout=subprocess.DEVNULL,
                check=True,
            )
            for _ in range(25):
                snap = self.snapshot()
                if any(o["name"] == "Virtual-2" for o in snap.get("outputs", [])):
                    break
                time.sleep(0.2)
        snap = self.snapshot()
        specs = []
        for o in snap["outputs"]:
            if o["name"] == "Virtual-2":
                hz = next(
                    (m["refresh_mhz"] for m in o.get("modes", []) if m["width"] == 1920 and m["height"] == 1200),
                    59885,
                )
                specs.append(
                    {
                        "name": "Virtual-2",
                        "x": 0,
                        "y": 0,
                        "width": 1920,
                        "height": 1200,
                        "refresh_mhz": hz,
                        "scale": 1.0,
                        "transform": 0,
                        "disabled": False,
                    }
                )
            elif o["name"] == "Virtual-1":
                hz = next(
                    (m["refresh_mhz"] for m in o.get("modes", []) if m["width"] == 3840 and m["height"] == 2160),
                    60000,
                )
                specs.append(
                    {
                        "name": "Virtual-1",
                        "x": 1920,
                        "y": 0,
                        "width": 3840,
                        "height": 2160,
                        "refresh_mhz": hz,
                        "scale": 1.5,
                        "transform": 0,
                        "disabled": False,
                    }
                )
        res = self.ipc({"op": "action", "action": {"type": "set_outputs", "outputs": specs}})
        if not res.get("ok"):
            raise RuntimeError(f"set_outputs failed: {res}")
        time.sleep(1.5)
        self._update_output_geometry(self.snapshot()["outputs"])

        # 6. Solid dark background so RGB and #e5e5e5 detection have zero false positives.
        subprocess.run(["pkill", "-x", "foot"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["pkill", "-x", "swaybg"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        swaybg = shutil.which("swaybg") or ("/tmp/g/swaybg" if os.path.exists("/tmp/g/swaybg") else None)
        if swaybg:
            self.bg_proc = subprocess.Popen(
                [swaybg, "-m", "solid_color", "-c", "#202830"],
                env=self.wayland_env(),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            time.sleep(0.4)

        # 7. Start persistent uinput helper and deterministically focus Virtual-1 (4K@1.5).
        self.mouse = MouseClient(str(self.work_dir / "uinput_mouse.py"))
        self.ensure_focus_virtual1()

    def ensure_focus_virtual1(self) -> None:
        """Ensure Virtual-1 (4K@1.5, at x=1920) is the focused output so uinput abs targets it."""
        assert self.mouse
        for attempt in range(5):
            snap = self.snapshot()
            if snap.get("focused_output") == "Virtual-1":
                self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
                time.sleep(0.15)
                if self.snapshot().get("focused_output") == "Virtual-1":
                    return
            # Push pointer far right via relative motion to cross from Virtual-2 (x=0..1920)
            # into Virtual-1 (x=1920..4480), then click to lock output focus.
            self.mouse.send({"op": "rel", "dx": 2800, "dy": 0, "steps": 14})
            time.sleep(0.12)
            self.mouse.send({"op": "btn", "button": "left", "down": True, "device": "rel"})
            time.sleep(0.04)
            self.mouse.send({"op": "btn", "button": "left", "down": False, "device": "rel"})
            time.sleep(0.18)
        snap = self.snapshot()
        if snap.get("focused_output") != "Virtual-1":
            raise RuntimeError(f"could not focus Virtual-1 (focused_output={snap.get('focused_output')})")

    def _update_output_geometry(self, outputs: list[dict]) -> None:
        for o in outputs:
            o = dict(o)
            o["lw"] = o["width"] / o["scale"]
            o["lh"] = o["height"] / o["scale"]
            if o["name"] == "Virtual-1":
                self.out_4k = o
            elif o["name"] == "Virtual-2":
                self.out_1080 = o
        if not self.out_4k and outputs:
            o = dict(outputs[0])
            o["lw"] = o["width"] / o["scale"]
            o["lh"] = o["height"] / o["scale"]
            self.out_4k = o

    def logical_to_out4k_abs(self, lx: float, ly: float) -> tuple[float, float]:
        """Convert logical coordinates on Virtual-1 into [0..1] uinput tablet coordinates."""
        return (
            (lx - self.out_4k["x"]) / max(self.out_4k["lw"], 1.0),
            (ly - self.out_4k["y"]) / max(self.out_4k["lh"], 1.0),
        )

    def teardown(self) -> None:
        if self.mouse:
            self.mouse.close()
            self.mouse = None
        try:
            self.kill_test_apps()
        except Exception:
            pass
        if self.bg_proc:
            try:
                self.bg_proc.terminate()
            except Exception:
                pass
        subprocess.run(["pkill", "-x", "swaybg"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        v2_status = glob.glob("/sys/class/drm/card*-Virtual-2/status")
        if v2_status:
            subprocess.run(["sudo", "tee", v2_status[0]], input=b"off\n", stdout=subprocess.DEVNULL)
            subprocess.run(["sudo", "udevadm", "trigger", "--subsystem-match=drm", "--action=change"], stdout=subprocess.DEVNULL)
            time.sleep(0.5)

        home = Path.home()

        def restore_verified(bak: Path, dst: Path, unlink_bak: bool = False) -> None:
            if not bak.exists() or bak.stat().st_size == 0:
                return
            tmp = dst.with_name(dst.name + ".restore")
            shutil.copy2(bak, tmp)
            if tmp.read_bytes() == bak.read_bytes():
                os.replace(tmp, dst)
                if unlink_bak:
                    bak.unlink(missing_ok=True)
            else:
                tmp.unlink(missing_ok=True)

        restore_verified(self.backup_dir / "motion.json.bak", home / ".config/lumeos/motion.json", unlink_bak=True)
        restore_verified(self.backup_dir / "outputs.ron.bak", home / ".local/state/cosmic-comp/outputs.ron", unlink_bak=True)
        restore_verified(self.backup_dir / "lume-bar.bak", home / ".local/bin/lume-bar")
        restore_verified(self.backup_dir / "lume-comp.bak", home / ".local/bin/lume-comp")
        for name in (self.comp_comm, "lume-comp", self.bar_comm, "lume-bar"):
            subprocess.run(["pkill", "-x", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(0.8)
        subprocess.run(["sudo", "systemctl", "reset-failed", "getty@tty1.service"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["sudo", "systemctl", "restart", "getty@tty1.service"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(1.8)

    def spawn_window(
        self,
        color_hex: str,
        delay_ms: int,
        title: str,
        w: int = 520,
        h: int = 380,
        change_content: bool = False,
    ) -> subprocess.Popen:
        env = self.wayland_env()
        if change_content:
            env["CHANGE_CONTENT"] = "1"
            env["MUDA"] = "1"
        return subprocess.Popen(
            [str(self.work_dir / "window"), color_hex, str(delay_ms), title, str(w), str(h)],
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )

    def wait_window(self, substr: str, timeout: float = 5.0) -> dict | None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for w in self.snapshot().get("windows", []):
                cid = (w.get("class") or w.get("app_id") or "") + " " + (w.get("title") or "")
                if substr in cid.lower():
                    return w
            time.sleep(0.1)
        return None

    def measure_scene(
        self,
        scene: str,
        clean_fn,
        visual_fn=None,
        prepare_visual_fn=None,
        visual_sec: float = 1.6,
        prefer_rgb: bool = False,
        extra_procs: set[str] | None = None,
        diff_threshold: int = 200,
        capture_output: str | None = None,
    ) -> dict:
        extra = extra_procs or set()

        # --- Phase 1: Clean performance measurement (no screen-copy overhead) ---
        self.frame_stats()
        cpu_before = snapshot_cpu_ms(self.comm_aliases, extra)
        t_start = time.monotonic()
        clean_fn()
        elapsed_s = round(time.monotonic() - t_start, 3)
        cpu_after = snapshot_cpu_ms(self.comm_aliases, extra)
        fstats = self.frame_stats()

        cpu_diff = diff_cpu_ms(cpu_before, cpu_after)
        outputs_stats = (fstats or {}).get("outputs", {})
        pointer_stats = (fstats or {}).get("pointer", {})

        # Pick the output that actually animated most (usually Virtual-1; Virtual-2 for bar popovers if anchored there).
        active_output = capture_output or "Virtual-1"
        if not capture_output and outputs_stats:
            best_name = max(outputs_stats.items(), key=lambda kv: int(kv[1].get("frames", 0)))[0]
            if outputs_stats.get("Virtual-1", {}).get("frames", 0) == 0 or outputs_stats[best_name]["frames"] > 1.5 * outputs_stats.get("Virtual-1", {}).get("frames", 0):
                active_output = best_name

        # --- Phase 2: Visual capture (jitter, input->first-frame latency, fill color pixels) ---
        if prepare_visual_fn is not None:
            prepare_visual_fn()
            time.sleep(0.15)
        log_file = str(self.work_dir / f"frames-{scene}.log")
        vis_runner = visual_fn or clean_fn
        cap_proc = subprocess.Popen(
            [str(self.work_dir / "frames"), f"{visual_sec:.2f}", log_file, "--output", active_output],
            env=self.wayland_env(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
        )
        # Wait for frame-0 SHM copy to complete so capture sits armed with zero backlog
        # when the first input event fires.
        time.sleep(0.28)
        marks = vis_runner()
        cap_proc.wait(timeout=visual_sec + 8.0)

        cap_info = parse_frame_log(log_file, marks or [], prefer_rgb=prefer_rgb, diff_threshold=diff_threshold)

        # Aggregate frame_stats from the active output (with fallback to capture timings).
        if outputs_stats and active_output in outputs_stats and int(outputs_stats[active_output].get("frames", 0)) > 0:
            ao = outputs_stats[active_output]
            frames_n = int(ao["frames"])
            late_n = int(ao["late"])
            worst_ms = round(float(ao["longest_ms"]), 3)
            avg_ms = round(float(ao["average_ms"]), 3)
            source = "ipc"
        elif outputs_stats:
            frames_n = sum(int(o["frames"]) for o in outputs_stats.values())
            late_n = sum(int(o["late"]) for o in outputs_stats.values())
            worst_ms = round(max((float(o["longest_ms"]) for o in outputs_stats.values()), default=0.0), 3)
            avg_ms = round(
                sum(float(o["average_ms"]) * int(o["frames"]) for o in outputs_stats.values()) / max(frames_n, 1), 3
            )
            source = "ipc"
        else:
            ct = cap_info["capture_timing"]
            frames_n = int(ct["frames"])
            late_n = int(ct["late"])
            worst_ms = float(ct["worst_ms"])
            avg_ms = float(ct["average_ms"])
            source = "capture"

        denom = max(frames_n, 1)
        cpu_per_frame = {k: round(v / denom, 4) for k, v in cpu_diff.items()}

        return {
            "scene": scene,
            "active_output": active_output,
            "duration_s": elapsed_s,
            "frame_stats_source": source,
            "frames": frames_n,
            "late_frames": late_n,
            "worst_frame_ms": worst_ms,
            "average_frame_ms": avg_ms,
            "cpu_ms": cpu_diff,
            "cpu_ms_per_frame": cpu_per_frame,
            "jitter": cap_info["jitter"],
            "input_to_first_frame_ms": cap_info["input_to_first_frame_ms"],
            "fill_color_pixels": cap_info["fill_color_pixels"],
            "captured_frames": cap_info["captured_frames"],
            "outputs": outputs_stats,
            "pointer": pointer_stats,
        }

    # --- Individual Scenes ---

    def scene_dock(self) -> dict:
        assert self.mouse
        # Reveal dock on Virtual-1 (4K) bottom center.
        for fx, fy in ((0.5, 0.5), (0.5, 0.90), (0.5, 0.998), (0.5, 0.965)):
            self.mouse.send({"op": "abs", "x": fx, "y": fy, "steps": 6, "step_ms": 10})
            time.sleep(0.12)
        time.sleep(0.35)

        def sweep_once(dur: float):
            r = self.mouse.send({"op": "sweep", "dx": 1.0, "dy": 0.0, "speed": 420.0, "duration": dur, "hold_left": False})
            return [r["t_first_ms"]] if r.get("t_first_ms") else []

        res = self.measure_scene(
            "dock",
            clean_fn=lambda: sweep_once(1.4),
            visual_fn=lambda: sweep_once(1.2),
            visual_sec=1.5,
            prefer_rgb=False,
            capture_output="Virtual-1",
        )
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.4, "steps": 6, "step_ms": 10})
        time.sleep(0.3)
        return res

    def scene_island(self) -> dict:
        self.ensure_focus_virtual1()
        env = self.wayland_env()
        # Warmup one cycle.
        for _ in range(2):
            subprocess.run([self.bar_bin, "msg", "toggle", "island"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.55)

        def toggle_cycles(n_cycles: int, pause_s: float):
            marks = []
            for _ in range(n_cycles):
                marks.append(now_ms())
                subprocess.run([self.bar_bin, "msg", "toggle", "island"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(pause_s)
                marks.append(now_ms())
                subprocess.run([self.bar_bin, "msg", "toggle", "island"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(pause_s)
            return marks

        return self.measure_scene(
            "island",
            clean_fn=lambda: toggle_cycles(2, 0.60),
            visual_fn=lambda: toggle_cycles(2, 0.68),
            visual_sec=3.1,
            prefer_rgb=False,
        )

    def scene_popover(self) -> dict:
        self.ensure_focus_virtual1()
        env = self.wayland_env()
        for _ in range(2):
            subprocess.run([self.bar_bin, "msg", "toggle", "sound"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.45)

        def toggle_cycles(n_cycles: int, pause_s: float):
            marks = []
            for _ in range(n_cycles):
                marks.append(now_ms())
                subprocess.run([self.bar_bin, "msg", "toggle", "sound"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(pause_s)
                marks.append(now_ms())
                subprocess.run([self.bar_bin, "msg", "toggle", "sound"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(pause_s)
            return marks

        return self.measure_scene(
            "popover",
            clean_fn=lambda: toggle_cycles(3, 0.38),
            visual_fn=lambda: toggle_cycles(2, 0.55),
            visual_sec=2.6,
            prefer_rgb=False,
        )

    def scene_launcher(self) -> dict:
        assert self.mouse
        env = self.wayland_env()
        subprocess.Popen([self.launcher_bin, "open"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        time.sleep(0.9)
        subprocess.run([self.launcher_bin, "close"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
        time.sleep(0.4)

        # Launcher panel top margin is ~16% of screen height (~260..720px on 1440p logical).
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.34, "steps": 4, "step_ms": 8})
        time.sleep(0.12)

        def open_and_scroll():
            marks = [now_ms()]
            subprocess.run([self.launcher_bin, "open"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
            time.sleep(0.4)
            r = self.mouse.send({"op": "scroll", "steps": 20, "delta": -1, "interval_ms": 20.0, "reverse": True})
            if r.get("t_first_ms"):
                marks.append(r["t_first_ms"])
            time.sleep(0.2)
            subprocess.run([self.launcher_bin, "close"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
            time.sleep(0.3)
            return marks

        res = self.measure_scene(
            "launcher",
            clean_fn=open_and_scroll,
            visual_fn=open_and_scroll,
            visual_sec=2.0,
            prefer_rgb=False,
            extra_procs={self.launcher_comm, "lume-launcher-u"},
            capture_output="Virtual-1",
        )
        subprocess.run([self.launcher_bin, "quit"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=3)
        time.sleep(0.2)
        return res

    def scene_tiling(self) -> dict:
        assert self.mouse
        self.kill_test_apps()
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
        self.mouse.send({"op": "click", "button": "left"})

        self.spawn_window("ff0000", 0, "a", 520, 380)
        wa = self.wait_window("bench.a")
        self.spawn_window("00ff00", 0, "b", 480, 360)
        wb = self.wait_window("bench.b")
        self.spawn_window("0000ff", 0, "c", 500, 340)
        wc = self.wait_window("bench.c")
        time.sleep(0.35)
        if not (wa and wb and wc):
            raise RuntimeError("tiling windows failed to appear")

        def clean_body():
            for wid in (wa["id"], wb["id"], wc["id"], wb["id"], wb["id"]):
                self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wid}})
                time.sleep(0.38)

        def visual_body():
            marks = []
            for wid in (wb["id"], wc["id"], wb["id"]):
                marks.append(now_ms())
                self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wid}})
                time.sleep(0.45)
            return marks

        res = self.measure_scene(
            "tiling",
            clean_fn=clean_body,
            visual_fn=visual_body,
            visual_sec=1.6,
            prefer_rgb=True,
            extra_procs={"window"},
            capture_output="Virtual-1",
        )
        self.kill_test_apps()
        return res

    def scene_drag(self) -> dict:
        assert self.mouse
        self.kill_test_apps()
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
        self.mouse.send({"op": "click", "button": "left"})

        self.spawn_window("ff0000", 0, "drag", 640, 420)
        w = self.wait_window("bench.drag")
        time.sleep(0.35)
        if not w:
            raise RuntimeError("drag window failed to appear")
        if not w.get("floating", True):
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": w["id"]}})
            time.sleep(0.35)
            w = self.wait_window("bench.drag")
        assert w

        def prepare_drag():
            cur = self.wait_window("bench.drag") or w
            gx, gy = self.logical_to_out4k_abs(cur["x"] + cur["width"] * 0.5, cur["y"] + 14.0)
            self.mouse.send({"op": "abs", "x": gx, "y": gy, "steps": 5, "step_ms": 8})
            time.sleep(0.08)

        def sweep_drag(dur: float):
            r = self.mouse.send(
                {"op": "sweep", "dx": 1.0, "dy": 0.25, "speed": 650.0, "duration": dur, "hold_left": True, "flip_period": 0.55}
            )
            return [r["t_first_ms"]] if r.get("t_first_ms") else []

        def clean_drag():
            prepare_drag()
            return sweep_drag(1.4)

        res = self.measure_scene(
            "drag",
            clean_fn=clean_drag,
            prepare_visual_fn=prepare_drag,
            visual_fn=lambda: sweep_drag(1.2),
            visual_sec=1.6,
            prefer_rgb=True,
            extra_procs={"window"},
            capture_output="Virtual-1",
        )
        self.kill_test_apps()
        return res

    def scene_resize_fast(self) -> dict:
        assert self.mouse
        self.kill_test_apps()
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
        self.mouse.send({"op": "click", "button": "left"})

        self.spawn_window("ff0000", 0, "fast", 640, 420)
        w = self.wait_window("bench.fast")
        time.sleep(0.35)
        if not w:
            raise RuntimeError("resize_fast window failed to appear")
        if not w.get("floating", True):
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": w["id"]}})
            time.sleep(0.35)
            w = self.wait_window("bench.fast")
        assert w

        def prepare_resize():
            cur = self.wait_window("bench.fast") or w
            rx, ry = self.logical_to_out4k_abs(cur["x"] + cur["width"] + 3.0, cur["y"] + cur["height"] + 3.0)
            self.mouse.send({"op": "abs", "x": rx, "y": ry, "steps": 5, "step_ms": 8})
            time.sleep(0.08)

        def sweep_resize(dur: float):
            r = self.mouse.send(
                {"op": "sweep", "dx": 1.0, "dy": 0.6, "speed": 450.0, "duration": dur, "hold_left": True, "flip_period": 0.55}
            )
            return [r["t_first_ms"]] if r.get("t_first_ms") else []

        def clean_resize():
            prepare_resize()
            return sweep_resize(1.4)

        res = self.measure_scene(
            "resize_fast",
            clean_fn=clean_resize,
            prepare_visual_fn=prepare_resize,
            visual_fn=lambda: sweep_resize(1.2),
            visual_sec=1.6,
            prefer_rgb=True,
            extra_procs={"window"},
            capture_output="Virtual-1",
        )
        self.kill_test_apps()
        return res

    def scene_resize_chromium(self) -> dict:
        assert self.mouse
        self.kill_test_apps()
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
        self.mouse.send({"op": "click", "button": "left"})

        prof_dir = self.work_dir / "chromium-profile"
        heavy_url = f"file://{self.work_dir / 'heavy.html'}#240"
        chrom_log = self.work_dir / "chromium.log"

        def launch_chromium():
            subprocess.run(["pkill", "-x", "chromium"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(0.2)
            shutil.rmtree(prof_dir, ignore_errors=True)
            with open(chrom_log, "wb") as clf:
                subprocess.Popen(
                    [
                        "chromium",
                        f"--user-data-dir={prof_dir}",
                        "--no-first-run",
                        "--no-default-browser-check",
                        "--disable-extensions",
                        "--disable-sync",
                        "--disable-background-networking",
                        "--ozone-platform=wayland",
                        f"--app={heavy_url}",
                    ],
                    env=self.wayland_env(),
                    stdin=subprocess.DEVNULL,
                    stdout=clf,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
            return self.wait_window("chrom", timeout=14.0) or self.wait_window("heavy", timeout=4.0)

        wc = launch_chromium() or launch_chromium()
        self.spawn_window("ff0000", 0, "mate", 520, 380)
        wm = self.wait_window("bench.mate")
        time.sleep(0.8)
        if not (wc and wm):
            wins = self.snapshot().get("windows", [])
            tail = chrom_log.read_text(errors="replace")[-600:] if chrom_log.exists() else ""
            raise RuntimeError(
                f"chromium or mate window failed to appear (wc={bool(wc)}, wm={bool(wm)}, wins={wins})\n"
                f"chromium.log:\n{tail}"
            )

        if wc.get("floating", True):
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wc["id"]}})
            time.sleep(0.6)
        if wm.get("floating", True):
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wm["id"]}})
            time.sleep(0.6)

        def divider_and_toggle():
            marks = []
            # Drag the tiling divider between Chromium and mate on Virtual-1.
            r = self.mouse.send(
                {"op": "drag_abs", "x0": 0.50, "y0": 0.55, "points": [[0.66, 0.55], [0.38, 0.55], [0.50, 0.55]], "duration": 1.1}
            )
            if r.get("t_first_ms"):
                marks.append(r["t_first_ms"])
            time.sleep(0.25)
            # Float and re-tile mate so Chromium expands and shrinks cleanly.
            marks.append(now_ms())
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wm["id"]}})
            time.sleep(0.6)
            marks.append(now_ms())
            self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wm["id"]}})
            time.sleep(0.6)
            return marks

        res = self.measure_scene(
            "resize_chromium",
            clean_fn=divider_and_toggle,
            visual_fn=divider_and_toggle,
            visual_sec=2.9,
            prefer_rgb=True,
            extra_procs={"chromium", "window"},
            capture_output="Virtual-1",
        )
        self.kill_test_apps()
        shutil.rmtree(prof_dir, ignore_errors=True)
        return res

    def scene_workspace_switch(self) -> dict:
        assert self.mouse
        self.kill_test_apps()
        self.mouse.send({"op": "abs", "x": 0.5, "y": 0.5, "steps": 4, "step_ms": 8})
        self.mouse.send({"op": "click", "button": "left"})

        self.ipc({"op": "action", "action": {"type": "focus_workspace", "id": 1}})
        time.sleep(0.25)
        self.spawn_window("ff0000", 0, "ws1", 640, 420)
        self.wait_window("bench.ws1")
        time.sleep(0.25)
        self.ipc({"op": "action", "action": {"type": "focus_workspace", "id": 2}})
        time.sleep(0.25)
        self.spawn_window("00ff00", 0, "ws2", 640, 420)
        self.wait_window("bench.ws2")
        time.sleep(0.25)
        self.ipc({"op": "action", "action": {"type": "focus_workspace", "id": 1}})
        time.sleep(0.35)

        def switch_seq(seq, pause_s: float):
            marks = []
            for ws_id in seq:
                marks.append(now_ms())
                self.ipc({"op": "action", "action": {"type": "focus_workspace", "id": ws_id}})
                time.sleep(pause_s)
            return marks

        res = self.measure_scene(
            "workspace_switch",
            clean_fn=lambda: switch_seq((2, 1, 2, 1), 0.40),
            visual_fn=lambda: switch_seq((2, 1, 2, 1), 0.50),
            visual_sec=2.4,
            prefer_rgb=True,
            extra_procs={"window"},
            capture_output="Virtual-1",
        )
        self.kill_test_apps()
        return res

    def scene_leak(self) -> dict:
        """Memory & GPU-texture leak gate scene (modeled on F2's vaza.sh + PLANO.md budget)."""
        self.ensure_focus_virtual1()
        self.kill_test_apps()
        time.sleep(0.6)

        pids_map = find_pids_canonical(self.comm_aliases, set())
        comp_pids = sorted(pids_map.get("lume-comp", set()))
        bar_pids = sorted(pids_map.get("lume-bar", set()))
        comp_pid = comp_pids[0] if comp_pids else 0
        bar_pid = bar_pids[0] if bar_pids else 0

        tr_dir = "/sys/kernel/tracing/events/virtio_gpu/virtio_gpu_cmd_queue"
        hist_expr = "hist:key=type,common_pid:size=4096"

        def sudo_sh(cmd: str) -> subprocess.CompletedProcess:
            return subprocess.run(["sudo", "-n", "sh", "-c", cmd], capture_output=True, text=True)

        # Reset and arm virtio_gpu kernel histogram (same counters as F2 vaza.py).
        sudo_sh(f"echo '!{hist_expr}' > {tr_dir}/trigger 2>/dev/null || true")
        arm_res = sudo_sh(f"echo '{hist_expr}' > {tr_dir}/trigger")
        virtio_available = arm_res.returncode == 0
        time.sleep(0.2)

        def read_virtio_textures() -> dict:
            if not virtio_available:
                return {"available": False}
            out = sudo_sh(f"cat {tr_dir}/hist").stdout
            created = 0
            destroyed = 0
            comp_created = 0
            by_type: dict[str, int] = {}
            for ty_s, pid_s, cnt_s in re.findall(r"type:\s*(\d+),\s*common_pid:\s*(\d+)\s*\}\s*hitcount:\s*(\d+)", out):
                ty, cnt = int(ty_s), int(cnt_s)
                if ty in (0x101, 0x102, 0x204, 0x10C):
                    by_type[hex(ty)] = by_type.get(hex(ty), 0) + cnt
                if ty == 0x102:
                    destroyed += cnt
                elif ty in (0x101, 0x204, 0x10C):
                    created += cnt
                    if comp_pid:
                        try:
                            for line in Path(f"/proc/{pid_s}/status").read_text().splitlines():
                                if line.startswith("Tgid:") and int(line.split()[1]) == comp_pid:
                                    comp_created += cnt
                                    break
                        except OSError:
                            pass
            return {
                "available": True,
                "created": created,
                "destroyed": destroyed,
                "comp_created": comp_created,
                "live_textures_delta": created - destroyed,
                "by_type": by_type,
            }

        def take_mem_snapshot() -> dict:
            comp_rss = sum(read_vm_rss_mb(p) for p in comp_pids)
            bar_rss = sum(read_vm_rss_mb(p) for p in bar_pids)
            comp_vram = read_drm_fdinfo_vram(comp_pid) if comp_pid else {"available": False, "comp_only_vram_bytes": 0}
            bar_vram = read_drm_fdinfo_vram(bar_pid) if bar_pid else {"available": False, "comp_only_vram_bytes": 0}
            vtex = read_virtio_textures()
            return {
                "comp_rss_mb": round(comp_rss, 2),
                "bar_rss_mb": round(bar_rss, 2),
                "comp_only_vram_bytes": comp_vram.get("comp_only_vram_bytes", 0),
                "comp_total_vram_bytes": comp_vram.get("total_vram_bytes", 0),
                "comp_shared_vram_bytes": comp_vram.get("shared_vram_bytes", 0),
                "bar_vram_bytes": bar_vram.get("comp_only_vram_bytes", 0),
                "drm_vram_available": comp_vram.get("available", False),
                "live_textures_delta": vtex.get("live_textures_delta") if vtex.get("available") else None,
                "virtio_created": vtex.get("created"),
                "virtio_destroyed": vtex.get("destroyed"),
                "virtio_comp_created": vtex.get("comp_created"),
            }

        t_start = time.monotonic()
        before = take_mem_snapshot()
        cp33 = cp50 = cp66 = cp100 = {}
        after_min = after_open = after_pop = after_idle = {}
        seen_sizes: set[tuple[int, int]] = set()
        qa = qb = qm = None

        try:
            # --- 1. 100 tiling resizes with changing content (window A changes color every size) ---
            qa = self.spawn_window("ff0000", 0, "la", 520, 380, change_content=True)
            wa = self.wait_window("bench.la", timeout=5.0)
            if not wa:
                raise RuntimeError("leak window A failed to appear")
            time.sleep(0.35)
            if wa.get("floating", True):
                self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wa["id"]}})
                time.sleep(0.45)

            qb = self.spawn_window("0000ff", 0, "lb", 520, 380, change_content=True)
            wb = self.wait_window("bench.lb", timeout=5.0)
            if not wb:
                raise RuntimeError("leak window B failed to appear")
            time.sleep(0.45)

            for i in range(1, 101):
                self.ipc({"op": "action", "action": {"type": "toggle_float", "id": wb["id"]}})
                time.sleep(0.25)
                if i in (1, 2, 49, 50, 99, 100):
                    cur_a = self.wait_window("bench.la", timeout=1.5)
                    if cur_a:
                        seen_sizes.add((int(cur_a["width"]), int(cur_a["height"])))
                if i == 33:
                    cp33 = take_mem_snapshot()
                elif i == 50:
                    cp50 = take_mem_snapshot()
                elif i == 66:
                    cp66 = take_mem_snapshot()
                elif i == 100:
                    cp100 = take_mem_snapshot()

            # Close A and B cleanly.
            self.ipc({"op": "action", "action": {"type": "close_window", "id": wb["id"]}})
            self.ipc({"op": "action", "action": {"type": "close_window", "id": wa["id"]}})
            time.sleep(0.4)
            for p in (qa, qb):
                if p and p.poll() is None:
                    p.kill()
            qa = qb = None
            time.sleep(0.3)

            # --- 2. 30 minimize and restore cycles ---
            qm = self.spawn_window("00ff00", 0, "lm", 520, 380, change_content=True)
            wm = self.wait_window("bench.lm", timeout=5.0)
            if not wm:
                raise RuntimeError("leak minimize window failed to appear")
            time.sleep(0.3)
            for _ in range(30):
                self.ipc({"op": "action", "action": {"type": "minimize_window", "id": wm["id"]}})
                time.sleep(0.10)
                self.ipc({"op": "action", "action": {"type": "restore_window", "id": wm["id"]}})
                time.sleep(0.12)
            self.ipc({"op": "action", "action": {"type": "close_window", "id": wm["id"]}})
            time.sleep(0.3)
            if qm.poll() is None:
                qm.kill()
            qm = None
            after_min = take_mem_snapshot()

            # --- 3. 30 window open and close cycles ---
            for i in range(30):
                qtmp = self.spawn_window("ff0000", 0, f"oc{i}", 500, 340, change_content=True)
                wtmp = self.wait_window(f"bench.oc{i}", timeout=3.0)
                if wtmp:
                    self.ipc({"op": "action", "action": {"type": "close_window", "id": wtmp["id"]}})
                time.sleep(0.12)
                if qtmp.poll() is None:
                    qtmp.kill()
            time.sleep(0.35)
            after_open = take_mem_snapshot()

            # --- 4. 30 bar popover open and close cycles ---
            env = self.wayland_env()
            for _ in range(30):
                subprocess.run([self.bar_bin, "msg", "toggle", "sound"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(0.14)
                subprocess.run([self.bar_bin, "msg", "toggle", "sound"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                time.sleep(0.14)
            after_pop = take_mem_snapshot()

            # --- 5. All closed + 2.5s idle settle ---
            self.kill_test_apps()
            self.ipc({"op": "action", "action": {"type": "focus_workspace", "id": 1}})
            time.sleep(2.5)
            after_idle = take_mem_snapshot()
        finally:
            for p in (qa, qb, qm):
                if p and p.poll() is None:
                    try:
                        p.kill()
                    except OSError:
                        pass
            self.kill_test_apps()
            if virtio_available:
                sudo_sh(f"echo '!{hist_expr}' > {tr_dir}/trigger 2>/dev/null || true")

        elapsed_s = round(time.monotonic() - t_start, 3)
        leak_raw = {
            "drm_vram_available": bool(before.get("drm_vram_available") or after_idle.get("drm_vram_available")),
            "virtio_textures_available": virtio_available,
            "window_a_sizes_seen": sorted([list(sz) for sz in seen_sizes]),
            "before": before,
            "at_33_resizes": cp33,
            "at_50_resizes": cp50,
            "at_66_resizes": cp66,
            "at_100_resizes": cp100,
            "blocks": [cp33, cp66, cp100],
            "after_minimize_restore": after_min,
            "after_open_close": after_open,
            "after_popover": after_pop,
            "after_idle_2s": after_idle,
        }
        return {
            "scene": "leak",
            "duration_s": elapsed_s,
            "leak_raw": leak_raw,
        }

    def scene_quadros_a_toa(self) -> dict:
        """Two-screen empty-frame scene (Q1): 30fps video on Virtual-2 + typing/wheel on Virtual-1.

        Counts empty frames (`frame_stats.outputs[name].empty`) per screen during typing
        (40 keys) and pointer wheel scrolling (20 notches). Limit in compare: 0 extra
        empty frames over baseline.
        """
        assert self.mouse
        self.kill_test_apps()
        time.sleep(0.3)

        snap0 = self.snapshot()
        outs0 = {o["name"]: o for o in snap0.get("outputs", [])}
        if "Virtual-1" not in outs0 or "Virtual-2" not in outs0:
            raise RuntimeError(f"quadros-a-toa: expected 2 outputs, got {sorted(outs0)}")

        # Clean Wayland-only env (matching Z7's q1-vm-two-screens.sh) so SDL2 uses Wayland cleanly.
        vid_env = {
            k: v
            for k, v in self.wayland_env().items()
            if k in ("HOME", "PATH", "USER", "XDG_RUNTIME_DIR", "WAYLAND_DISPLAY", "LUME_COMP_SOCK")
        }
        vid_env["SDL_VIDEODRIVER"] = "wayland"
        vid_env["SDL_VIDEO_DRIVER"] = "wayland"

        ff_log_path = self.work_dir / "ffplay.log"
        ready_path = self.work_dir / "type-app.ready"
        out_path = self.work_dir / "type-app.json"
        ready_path.unlink(missing_ok=True)
        out_path.unlink(missing_ok=True)

        ff_log = None
        ff_proc: subprocess.Popen | None = None
        app_proc: subprocess.Popen | None = None
        ff_rc_after_typing: int | None = None
        ff_rc_after_phases: int | None = None
        app_rc_before_quit: int | None = None
        app_exit_rc: int | None = None
        app_timed_out = False
        fs_typing: dict = {}
        fs_wheel: dict = {}
        elapsed_s = 0.0
        cpu_diff: dict[str, float] = {}

        try:
            # Spawn ffplay on Virtual-1 (where SDL2 maps its Wayland window reliably)
            # and drag its titlebar across to Virtual-2 (x=0..1920). Note: IPC
            # move_window_to_workspace only moves within the same output.
            self.ensure_focus_virtual1()
            ff_log = ff_log_path.open("wb")
            ff_proc = subprocess.Popen(
                [
                    "ffplay",
                    "-loglevel",
                    "info",
                    "-hide_banner",
                    "-an",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=1280x720:rate=30",
                ],
                env=vid_env,
                stdin=subprocess.DEVNULL,
                stdout=ff_log,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
            ff_win = self.wait_window("ffplay", timeout=6.0) or self.wait_window("testsrc", timeout=3.0)
            if not ff_win:
                rc = ff_proc.poll()
                ff_log.flush()
                raw_log = ff_log_path.read_text(errors="replace") if ff_log_path.exists() else ""
                cur = self.snapshot()
                wins = [(w.get("app_id"), w.get("title"), w.get("output")) for w in cur.get("windows", [])]
                raise RuntimeError(
                    f"quadros-a-toa: ffplay window did not appear (rc={rc}, foc={cur.get('focused_output')}, "
                    f"wd={vid_env.get('WAYLAND_DISPLAY')}, wins={wins})\nHEAD:\n{raw_log[:500]}\nTAIL:\n{raw_log[-300:]}"
                )
            if ff_win.get("output") != "Virtual-2":
                if not ff_win.get("floating", True):
                    self.ipc({"op": "action", "action": {"type": "toggle_float", "id": ff_win["id"]}})
                    time.sleep(0.25)
                    ff_win = self.wait_window("ffplay", timeout=3.0) or self.wait_window("testsrc", timeout=2.0) or ff_win
                gx, gy = self.logical_to_out4k_abs(
                    ff_win["x"] + ff_win["width"] * 0.5, ff_win["y"] + 14.0
                )
                self.mouse.send({"op": "abs", "x": gx, "y": gy, "steps": 5, "step_ms": 8})
                time.sleep(0.08)
                self.mouse.send({"op": "btn", "button": "left", "down": True, "device": "rel"})
                time.sleep(0.08)
                try:
                    self.mouse.send({"op": "rel", "dx": -2600, "dy": 0, "steps": 16})
                    time.sleep(0.1)
                finally:
                    self.mouse.send({"op": "btn", "button": "left", "down": False, "device": "rel"})
                time.sleep(0.25)
                ff_win = self.wait_window("ffplay", timeout=3.0) or self.wait_window("testsrc", timeout=2.0) or ff_win
            if ff_win.get("output") != "Virtual-2":
                raise RuntimeError(
                    f"quadros-a-toa: ffplay remained on {ff_win.get('output')!r} instead of 'Virtual-2'"
                )

            # Move pointer back to Virtual-1 (x=1920..4480) so seat.active_output() is
            # Virtual-1 when type_app maps (snapshot.focused_output stays on ffplay's
            # output until a window on Virtual-1 is focused).
            self.mouse.send({"op": "rel", "dx": 2800, "dy": 0, "steps": 14})
            time.sleep(0.12)
            self.mouse.send({"op": "btn", "button": "left", "down": True, "device": "rel"})
            time.sleep(0.04)
            self.mouse.send({"op": "btn", "button": "left", "down": False, "device": "rel"})
            time.sleep(0.18)

            app_proc = subprocess.Popen(
                ["python3", "-u", str(self.work_dir / "type_app.py"), str(ready_path), str(out_path)],
                env=self.wayland_env(),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            t_dead = time.monotonic() + 5.0
            while not ready_path.exists() and app_proc.poll() is None and time.monotonic() < t_dead:
                time.sleep(0.05)
            app_win = self.wait_window("bench.type-app", timeout=5.0)
            if not app_win:
                raise RuntimeError(
                    f"quadros-a-toa: bench.type-app window did not appear (rc={app_proc.poll()})"
                )
            if app_win.get("output") != "Virtual-1":
                raise RuntimeError(
                    f"quadros-a-toa: bench.type-app opened on {app_win.get('output')!r} instead of 'Virtual-1'"
                )
            self.ipc({"op": "action", "action": {"type": "focus_window", "id": app_win["id"]}})
            time.sleep(0.3)

            # Position pointer inside type_app on Virtual-1 for wheel test.
            ax, ay = self.logical_to_out4k_abs(
                app_win["x"] + app_win["width"] * 0.5, app_win["y"] + app_win["height"] * 0.5
            )
            self.mouse.send({"op": "abs", "x": ax, "y": ay, "steps": 4, "step_ms": 8})
            time.sleep(0.15)

            extra = {"ffplay"}
            # Phase A: 40 keystrokes in Virtual-1 while 30fps video plays on Virtual-2.
            self.frame_stats()
            cpu_before = snapshot_cpu_ms(self.comm_aliases, extra)
            t0 = time.monotonic()
            keycodes = [30, 48, 46, 32, 18, 33, 34, 35, 23, 36]  # a..j
            codes = [keycodes[i % len(keycodes)] for i in range(QUADROS_EXPECTED_KEYS)]
            self.mouse.send({"op": "type_keys", "codes": codes, "hold_ms": 12.0, "gap_ms": 48.0})
            time.sleep(0.18)
            fs_typing = self.frame_stats() or {}
            ff_rc_after_typing = ff_proc.poll()

            # Phase B: 20 wheel notches over Virtual-1 while 30fps video plays on Virtual-2.
            self.mouse.send(
                {
                    "op": "scroll",
                    "steps": QUADROS_EXPECTED_WHEEL_STEPS // 2,
                    "delta": -1,
                    "interval_ms": 30.0,
                    "reverse": True,
                }
            )
            time.sleep(0.18)
            fs_wheel = self.frame_stats() or {}
            ff_rc_after_phases = ff_proc.poll()
            app_rc_before_quit = app_proc.poll()

            elapsed_s = round(time.monotonic() - t0, 3)
            cpu_after = snapshot_cpu_ms(self.comm_aliases, extra)
            cpu_diff = diff_cpu_ms(cpu_before, cpu_after)

            # Quit type_app cleanly via 'q' (keycode 16) to collect wp_presentation latencies.
            if app_rc_before_quit is None:
                self.mouse.send({"op": "type_keys", "codes": [16], "hold_ms": 15.0, "gap_ms": 0.0})
                try:
                    app_exit_rc = app_proc.wait(timeout=3.0)
                except subprocess.TimeoutExpired:
                    app_timed_out = True
                    app_proc.kill()
                    try:
                        app_proc.wait(timeout=2.0)
                    except Exception:
                        pass
            else:
                app_exit_rc = app_rc_before_quit
        finally:
            for proc in (app_proc, ff_proc):
                if proc is None:
                    continue
                if proc.poll() is None:
                    try:
                        proc.terminate()
                        proc.wait(timeout=2.0)
                    except subprocess.TimeoutExpired:
                        try:
                            proc.kill()
                            proc.wait(timeout=2.0)
                        except Exception:
                            pass
                    except Exception:
                        try:
                            proc.kill()
                        except Exception:
                            pass
                else:
                    try:
                        proc.wait(timeout=0.5)
                    except Exception:
                        pass
            if ff_log is not None:
                try:
                    ff_log.close()
                except Exception:
                    pass
            self.kill_test_apps()

        type_info = {}
        if out_path.exists():
            try:
                type_info = json.loads(out_path.read_text())
            except Exception:
                pass

        t_outs = fs_typing.get("outputs", {})
        w_outs = fs_wheel.get("outputs", {})
        has_empty = any("empty" in o for o in list(t_outs.values()) + list(w_outs.values()))

        def get_stat(outs_d: dict, out_name: str, field: str) -> int:
            return int(outs_d.get(out_name, {}).get(field, 0))

        t_v1_frames = get_stat(t_outs, "Virtual-1", "frames")
        t_v2_frames = get_stat(t_outs, "Virtual-2", "frames")
        w_v1_frames = get_stat(w_outs, "Virtual-1", "frames")
        w_v2_frames = get_stat(w_outs, "Virtual-2", "frames")
        v1_frames = t_v1_frames + w_v1_frames
        v2_frames = t_v2_frames + w_v2_frames
        min_v2_frames = max(QUADROS_MIN_V2_FRAMES, int(elapsed_s * QUADROS_V2_MIN_FPS))

        keys_pressed = type_info.get("keys_pressed")
        wheel_steps = (type_info.get("wheel_ev_recv_ms") or {}).get("n") if isinstance(type_info, dict) else None

        failures: list[str] = []
        if ff_rc_after_typing is not None:
            failures.append(f"ffplay exited during typing phase (rc={ff_rc_after_typing})")
        elif ff_rc_after_phases is not None:
            failures.append(f"ffplay exited during wheel phase (rc={ff_rc_after_phases})")
        if app_rc_before_quit is not None:
            failures.append(f"bench.type-app exited before quit (rc={app_rc_before_quit})")
        elif app_timed_out:
            failures.append("bench.type-app did not exit on quit key (lost focus or hung)")
        elif app_exit_rc not in (None, 0):
            failures.append(f"bench.type-app exited with rc={app_exit_rc}")
        if not type_info:
            failures.append("bench.type-app produced no JSON output")
        if keys_pressed != QUADROS_EXPECTED_KEYS:
            failures.append(f"keys_pressed={keys_pressed} != {QUADROS_EXPECTED_KEYS}")
        if wheel_steps != QUADROS_EXPECTED_WHEEL_STEPS:
            failures.append(f"wheel_steps={wheel_steps} != {QUADROS_EXPECTED_WHEEL_STEPS}")
        if v1_frames < QUADROS_MIN_V1_FRAMES:
            failures.append(
                f"Virtual-1 frames={v1_frames} < {QUADROS_MIN_V1_FRAMES} "
                f"(typing={t_v1_frames}, wheel={w_v1_frames})"
            )
        if v2_frames < min_v2_frames:
            failures.append(
                f"Virtual-2 frames={v2_frames} < {min_v2_frames} "
                f"(typing={t_v2_frames}, wheel={w_v2_frames}, duration={elapsed_s:.3f}s, "
                f"min_fps={QUADROS_V2_MIN_FPS:g})"
            )
        elif t_v2_frames <= 0 or w_v2_frames <= 0:
            failures.append(
                f"Virtual-2 drew no frames in a phase (typing={t_v2_frames}, wheel={w_v2_frames})"
            )
        if failures:
            raise RuntimeError(
                "quadros-a-toa: invalid measurement: "
                + "; ".join(failures)
                + f" [keys={keys_pressed}/{QUADROS_EXPECTED_KEYS}, "
                + f"wheel={wheel_steps}/{QUADROS_EXPECTED_WHEEL_STEPS}, "
                + f"v1_frames={v1_frames} (typing={t_v1_frames}, wheel={w_v1_frames}), "
                + f"v2_frames={v2_frames} (typing={t_v2_frames}, wheel={w_v2_frames}, min={min_v2_frames}), "
                + f"duration={elapsed_s:.3f}s, ff_rc={ff_rc_after_phases}, app_rc={app_exit_rc}]"
            )

        t_v1_empty = get_stat(t_outs, "Virtual-1", "empty")
        t_v2_empty = get_stat(t_outs, "Virtual-2", "empty")
        w_v1_empty = get_stat(w_outs, "Virtual-1", "empty")
        w_v2_empty = get_stat(w_outs, "Virtual-2", "empty")
        v1_empty = t_v1_empty + w_v1_empty
        v2_empty = t_v2_empty + w_v2_empty

        all_outs = list(t_outs.values()) + list(w_outs.values())
        frames_tot = sum(int(o.get("frames", 0)) for o in all_outs)
        late_tot = sum(int(o.get("late", 0)) for o in all_outs)
        worst_ms = round(max((float(o.get("longest_ms", 0.0)) for o in all_outs), default=0.0), 3)
        denom = max(frames_tot, 1)
        cpu_per_frame = {k: round(v / denom, 4) for k, v in cpu_diff.items()}
        pres_med = type_info.get("key_ev_pres_ms", {}).get("med")

        return {
            "scene": "quadros-a-toa",
            "duration_s": elapsed_s,
            "frame_stats_source": "ipc" if all_outs else "missing",
            "empty_counter_available": has_empty,
            "frames": frames_tot,
            "late_frames": late_tot,
            "worst_frame_ms": worst_ms,
            "cpu_ms": cpu_diff,
            "cpu_ms_per_frame": cpu_per_frame,
            "input_to_first_frame_ms": pres_med,
            "empty_frames": {
                "typing_v1": t_v1_empty if has_empty else None,
                "typing_v2": t_v2_empty if has_empty else None,
                "wheel_v1": w_v1_empty if has_empty else None,
                "wheel_v2": w_v2_empty if has_empty else None,
                "per_output": {
                    "Virtual-1": v1_empty if has_empty else None,
                    "Virtual-2": v2_empty if has_empty else None,
                },
                "total": (v1_empty + v2_empty) if has_empty else None,
            },
            "typing_outputs": t_outs,
            "wheel_outputs": w_outs,
            "type_app": type_info,
        }

    def count_panics(self) -> dict[str, int]:
        bar_p = 0
        if self.bar_log.exists():
            txt = self.bar_log.read_text(errors="replace").lower()
            bar_p = txt.count("panicked at") + txt.count("panic:")
        comp_p = 0
        if self.comp_log.exists():
            with open(self.comp_log, "rb") as fh:
                fh.seek(self.comp_log_offset)
                txt = fh.read().decode("utf-8", errors="replace").lower()
            comp_p = txt.count("panicked at") + txt.count("panic:")
        return {"lume-comp": comp_p, "lume-bar": bar_p}

    def run_all(self) -> dict:
        dispatch = {
            "dock": self.scene_dock,
            "island": self.scene_island,
            "popover": self.scene_popover,
            "launcher": self.scene_launcher,
            "tiling": self.scene_tiling,
            "drag": self.scene_drag,
            "resize_fast": self.scene_resize_fast,
            "resize_chromium": self.scene_resize_chromium,
            "workspace_switch": self.scene_workspace_switch,
            "leak": self.scene_leak,
            "quadros-a-toa": self.scene_quadros_a_toa,
        }
        results = {}
        try:
            self.setup()
            for name in self.scenes:
                if name not in dispatch:
                    raise ValueError(f"unknown scene: {name}")
                results[name] = dispatch[name]()
            panics = self.count_panics()
            outputs_meta = [
                {
                    "name": o.get("name"),
                    "width": o.get("width"),
                    "height": o.get("height"),
                    "scale": o.get("scale"),
                    "x": o.get("x"),
                    "y": o.get("y"),
                }
                for o in (self.out_1080, self.out_4k)
                if o
            ]
        finally:
            self.teardown()

        try:
            aff = sorted(os.sched_getaffinity(0))
        except Exception:
            aff = []

        return {
            "schema_version": 2,
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "vm_meta": {
                "vm_cpus": os.cpu_count(),
                "vm_affinity": aff,
            },
            "outputs": outputs_meta,
            "panics": panics,
            "scenes": results,
        }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--work-dir", required=True)
    ap.add_argument("--bar", required=True)
    ap.add_argument("--comp", required=True)
    ap.add_argument("--launcher", default="")
    ap.add_argument("--scenes", default="")
    args = ap.parse_args()

    harness = VmHarness(args)

    def handle_sig(signum, frame):
        raise KeyboardInterrupt(f"signal {signum}")

    signal.signal(signal.SIGTERM, handle_sig)
    out = harness.run_all()
    print("__BENCH_JSON_START__")
    print(json.dumps(out, indent=2))
    print("__BENCH_JSON_END__")
    return 0


if __name__ == "__main__":
    sys.exit(main())
