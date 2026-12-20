"""bench/lib/common.py: VM transport, locking, caching, and runner helpers.

No hardcoded /tmp/lume-bench paths: all asset paths are resolved relative to bench/.
"""

import fcntl
import hashlib
import json
import os
import subprocess
import sys
import time
from contextlib import contextmanager
from datetime import datetime
from pathlib import Path

BENCH_DIR = Path(__file__).resolve().parent.parent
VM_FILES_DIR = BENCH_DIR / "vm"

DEFAULT_VM_NAME = os.environ.get("LUME_VM_NAME", "lumeos-dev")
DEFAULT_VM_USER = os.environ.get("LUME_VM_USER", "gabriel")
DEFAULT_SSH_KEY = os.environ.get("LUME_VM_SSH_KEY", str(Path.home() / ".ssh/id_ed25519"))
DEFAULT_VM_LOCK = os.environ.get("LUME_VM_LOCK", "/tmp/lume-vm.lock")
REMOTE_WORK_DIR = "/tmp/lume-bench-work"
REMOTE_BIN_CACHE = "/tmp/lume-bench-cache"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        while True:
            chunk = fh.read(1 << 20)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


@contextmanager
def vm_lock(lock_path: str = DEFAULT_VM_LOCK):
    """Hold the shared lumeos-dev flock while running a VM visit."""
    fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o666)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        finally:
            os.close(fd)


def resolve_vm_ip(vm_name: str = DEFAULT_VM_NAME) -> str:
    env_ip = os.environ.get("LUME_VM_IP")
    if env_ip:
        return env_ip
    for source in ("lease", "agent"):
        proc = subprocess.run(
            ["virsh", "-c", "qemu:///system", "domifaddr", vm_name, "--source", source],
            capture_output=True,
            text=True,
        )
        if proc.returncode != 0:
            continue
        for line in proc.stdout.splitlines():
            parts = line.split()
            if len(parts) >= 4 and parts[2] == "ipv4":
                ip = parts[3].split("/")[0]
                if not ip.startswith("127."):
                    return ip
    raise RuntimeError(f"VM '{vm_name}' has no DHCP/agent IPv4 address (is it running?)")


class VmClient:
    def __init__(self, ip: str | None = None, user: str = DEFAULT_VM_USER, ssh_key: str = DEFAULT_SSH_KEY):
        self.ip = ip or resolve_vm_ip()
        self.user = user
        self.ssh_key = ssh_key
        self.ssh_base = [
            "ssh",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "BatchMode=yes",
            "-i",
            self.ssh_key,
            f"{self.user}@{self.ip}",
        ]
        self.scp_base = [
            "scp",
            "-q",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "BatchMode=yes",
            "-i",
            self.ssh_key,
        ]

    def ssh(self, cmd: str, check: bool = True, capture: bool = True, input_bytes: bytes | None = None):
        return subprocess.run(
            self.ssh_base + [cmd],
            input=input_bytes,
            capture_output=capture,
            check=check,
        )

    def scp_to(self, local_paths: list[Path], remote_dir: str) -> None:
        subprocess.run(
            self.scp_base + [str(p) for p in local_paths] + [f"{self.user}@{self.ip}:{remote_dir}/"],
            check=True,
        )

    def upload_binary_cached(self, local_bin: Path, tag: str) -> str:
        """Upload a binary to REMOTE_BIN_CACHE/<tag>-<sha12> via zstd, skipping if already cached."""
        local_bin = local_bin.resolve()
        if not local_bin.is_file():
            raise FileNotFoundError(f"binary not found: {local_bin}")
        digest = sha256_file(local_bin)[:12]
        remote_path = f"{REMOTE_BIN_CACHE}/{tag}-{digest}"
        check = self.ssh(f"test -x '{remote_path}' && stat -c %s '{remote_path}'", check=False)
        local_size = str(local_bin.stat().st_size)
        if check.returncode == 0 and check.stdout.decode().strip() == local_size:
            return remote_path

        self.ssh(f"mkdir -p '{REMOTE_BIN_CACHE}'")
        # Stream zstd-compressed binary over SSH.
        zstd_p = subprocess.Popen(["zstd", "-q", "-1", "-c", str(local_bin)], stdout=subprocess.PIPE)
        assert zstd_p.stdout is not None
        ssh_p = subprocess.Popen(
            self.ssh_base
            + [f"zstd -dq > '{remote_path}.tmp' && chmod +x '{remote_path}.tmp' && mv -f '{remote_path}.tmp' '{remote_path}'"],
            stdin=zstd_p.stdout,
        )
        zstd_p.stdout.close()
        rc_ssh = ssh_p.wait()
        rc_zstd = zstd_p.wait()
        if rc_ssh != 0 or rc_zstd != 0:
            raise RuntimeError(f"failed to upload {local_bin} (zstd={rc_zstd}, ssh={rc_ssh})")
        return remote_path

    def sync_vm_helpers(self) -> None:
        """Copy bench/vm/* to REMOTE_WORK_DIR and rebuild C helpers if sources changed."""
        files = [
            VM_FILES_DIR / "build.sh",
            VM_FILES_DIR / "frames.c",
            VM_FILES_DIR / "window.c",
            VM_FILES_DIR / "page.c",
            VM_FILES_DIR / "heavy.html",
            VM_FILES_DIR / "type_app.py",
            VM_FILES_DIR / "uinput_mouse.py",
            VM_FILES_DIR / "vm_harness.py",
        ]
        src_hash = hashlib.sha256()
        for f in sorted(files):
            if f.suffix in (".c", ".sh"):
                src_hash.update(f.read_bytes())
        want_hash = src_hash.hexdigest()[:16]

        self.ssh(f"mkdir -p '{REMOTE_WORK_DIR}'")
        self.scp_to(files, REMOTE_WORK_DIR)
        self.ssh(f"chmod +x '{REMOTE_WORK_DIR}/build.sh' '{REMOTE_WORK_DIR}/uinput_mouse.py' '{REMOTE_WORK_DIR}/vm_harness.py'")

        chk = self.ssh(
            f"test -x '{REMOTE_WORK_DIR}/frames' -a -x '{REMOTE_WORK_DIR}/window' -a -x '{REMOTE_WORK_DIR}/page' "
            f"&& cat '{REMOTE_WORK_DIR}/.build-hash' 2>/dev/null || true",
            check=False,
        )
        if chk.stdout.decode().strip() != want_hash:
            res = self.ssh(
                f"bash '{REMOTE_WORK_DIR}/build.sh' '{REMOTE_WORK_DIR}' >/dev/null && printf '%s' '{want_hash}' > '{REMOTE_WORK_DIR}/.build-hash'",
                check=False,
            )
            if res.returncode != 0:
                raise RuntimeError(
                    f"build.sh failed on VM (rc={res.returncode}):\n"
                    f"{res.stderr.decode('utf-8', errors='replace')}"
                )


def collect_host_vm_meta(vm_name: str = DEFAULT_VM_NAME) -> dict:
    """Record local timestamp and VM CPU count/affinity on the host."""
    local_iso = datetime.now().astimezone().isoformat(timespec="seconds")
    vcpus = 0
    affinities: list[str] = []
    try:
        proc = subprocess.run(
            ["virsh", "-c", "qemu:///system", "vcpuinfo", vm_name],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if proc.returncode == 0:
            for line in proc.stdout.splitlines():
                if line.startswith("VCPU:"):
                    vcpus += 1
                elif line.startswith("CPU Affinity:"):
                    aff = line.split(":", 1)[1].strip()
                    if aff not in affinities:
                        affinities.append(aff)
    except Exception:
        pass
    return {
        "host_local_time": local_iso,
        "host_vm_vcpus": vcpus or None,
        "host_cpu_affinity": ",".join(affinities) if affinities else "unknown",
    }


def run_vm_guard(phase: str, label: str) -> None:
    """Invoke bench/vm-guard.sh (pre/post health check) while holding the VM lock."""
    if os.environ.get("LUME_VM_SKIP_GUARD") == "1":
        return
    guard = BENCH_DIR / "vm-guard.sh"
    if not guard.is_file():
        return
    proc = subprocess.run([str(guard), phase, label], capture_output=False)
    if phase == "pre" and proc.returncode != 0:
        raise RuntimeError(f"vm-guard pre check refused to run '{label}' (rc={proc.returncode})")


def run_benchmark_once(
    bar_bin: Path,
    comp_bin: Path,
    launcher_bin: Path | None = None,
    scenes: list[str] | None = None,
    label: str = "bench/run",
) -> dict:
    """Acquire VM lock, run pre/post vm-guard, upload binaries, run vm_harness.py, return JSON."""
    host_meta = collect_host_vm_meta()
    with vm_lock():
        t_vm0 = time.monotonic()
        run_vm_guard("pre", label)
        try:
            vm = VmClient()
            vm.sync_vm_helpers()
            remote_bar = vm.upload_binary_cached(bar_bin, "bar")
            remote_comp = vm.upload_binary_cached(comp_bin, "comp")
            cmd_parts = [
                "python3",
                f"'{REMOTE_WORK_DIR}/vm_harness.py'",
                "--work-dir",
                f"'{REMOTE_WORK_DIR}'",
                "--bar",
                f"'{remote_bar}'",
                "--comp",
                f"'{remote_comp}'",
            ]
            if launcher_bin is not None:
                remote_lch = vm.upload_binary_cached(launcher_bin, "launcher")
                cmd_parts.extend(["--launcher", f"'{remote_lch}'"])
            if scenes:
                cmd_parts.extend(["--scenes", f"'{','.join(scenes)}'"])

            proc = vm.ssh(" ".join(cmd_parts), check=False, capture=True)
            stdout = proc.stdout.decode("utf-8", errors="replace")
            stderr = proc.stderr.decode("utf-8", errors="replace")
            if proc.returncode != 0:
                raise RuntimeError(f"vm_harness failed (rc={proc.returncode}):\nSTDOUT:\n{stdout[-1500:]}\nSTDERR:\n{stderr[-1500:]}")

            start_marker = "__BENCH_JSON_START__"
            end_marker = "__BENCH_JSON_END__"
            i0 = stdout.find(start_marker)
            i1 = stdout.find(end_marker)
            if i0 < 0 or i1 < 0 or i1 <= i0:
                raise RuntimeError(f"missing JSON markers in vm_harness output:\n{stdout[-1500:]}\nSTDERR:\n{stderr[-1500:]}")
            data = json.loads(stdout[i0 + len(start_marker) : i1].strip())
            data["local_time"] = host_meta["host_local_time"]
            vm_meta = data.setdefault("vm_meta", {})
            vm_meta.update(host_meta)
            data["vm_elapsed_s"] = round(time.monotonic() - t_vm0, 1)
            data["binaries"] = {
                "bar": str(bar_bin.resolve()),
                "comp": str(comp_bin.resolve()),
                "launcher": str(launcher_bin.resolve()) if launcher_bin else None,
            }
            return data
        finally:
            run_vm_guard("post", label)


def resolve_version_spec(spec: str) -> tuple[Path, Path, Path | None]:
    """Parse a version spec for bench/compare.

    Accepted formats:
      1. Directory containing `lume-bar` and `lume-comp` (and optional `lume-launcher-ui`)
      2. Colon-separated `bar_path:comp_path[:launcher_path]`
    """
    p = Path(spec).expanduser()
    if p.is_dir():
        bar = p / "lume-bar"
        comp = p / "lume-comp"
        lch = p / "lume-launcher-ui"
        if not bar.is_file() or not comp.is_file():
            raise ValueError(f"directory '{spec}' must contain 'lume-bar' and 'lume-comp'")
        return bar.resolve(), comp.resolve(), (lch.resolve() if lch.is_file() else None)
    if ":" in spec:
        parts = spec.split(":")
        if len(parts) not in (2, 3):
            raise ValueError(f"expected bar:comp[:launcher], got '{spec}'")
        bar = Path(parts[0]).expanduser().resolve()
        comp = Path(parts[1]).expanduser().resolve()
        lch = Path(parts[2]).expanduser().resolve() if len(parts) == 3 and parts[2] else None
        if not bar.is_file():
            raise FileNotFoundError(f"bar binary not found: {bar}")
        if not comp.is_file():
            raise FileNotFoundError(f"comp binary not found: {comp}")
        if lch and not lch.is_file():
            raise FileNotFoundError(f"launcher binary not found: {lch}")
        return bar, comp, lch
    raise ValueError(
        f"invalid version spec '{spec}': pass a directory with lume-bar & lume-comp, or 'bar_bin:comp_bin[:launcher_bin]'"
    )


def format_run_table(data: dict) -> str:
    lines = []
    outs = ", ".join(
        f"{o['name']} {o['width']}x{o['height']}@{o['scale']}" for o in data.get("outputs", [])
    )
    vm_meta = data.get("vm_meta", {})
    lines.append(
        f"Time: {data.get('local_time', data.get('timestamp', '?'))} | "
        f"VM CPUs: {vm_meta.get('vm_cpus', '?')} (host: {vm_meta.get('host_cpu_affinity', '?')}) | "
        f"Outputs: {outs} | Panics: {data.get('panics', {})}"
    )
    hdr = f"{'SCENE':16} {'FRAMES':>6} {'LATE':>5} {'WORST':>7} {'CPU/F':>7} {'JITTER95':>8} {'LAT_MS':>7} {'FILL_PX':>9}"
    lines.append(hdr)
    lines.append("-" * len(hdr))
    for name, sc in data.get("scenes", {}).items():
        if name == "leak":
            lr = sc.get("leak_raw", {})
            after = lr.get("after_idle_2s", {})
            tex = after.get("live_textures_delta")
            rss = after.get("comp_rss_mb", 0.0)
            lines.append(f"{'leak':16}  (live_textures_after={tex}, comp_rss_after={rss:.1f} MiB)")
            continue
        if name == "quadros-a-toa":
            ef = sc.get("empty_frames", {})
            po = ef.get("per_output", {})
            lat = f"{sc['input_to_first_frame_ms']:.1f}" if sc.get("input_to_first_frame_ms") is not None else "-"
            lines.append(
                f"{'quadros-a-toa':16} {sc.get('frames', 0):6d} {sc.get('late_frames', 0):5d} "
                f"{sc.get('worst_frame_ms', 0.0):7.1f}  empty: V1={po.get('Virtual-1')} V2={po.get('Virtual-2')} "
                f"tot={ef.get('total')}  lat={lat}ms"
            )
            continue
        lat = f"{sc['input_to_first_frame_ms']:.1f}" if sc.get("input_to_first_frame_ms") is not None else "-"
        cpu_tot = sc.get("cpu_ms_per_frame", {}).get("total", 0.0)
        jit = sc.get("jitter", {}).get("p95_px", 0.0)
        fill = sc.get("fill_color_pixels", {}).get("max_frame_px", 0)
        lines.append(
            f"{name:16} {sc['frames']:6d} {sc['late_frames']:5d} {sc['worst_frame_ms']:7.1f} "
            f"{cpu_tot:7.3f} {jit:8.1f} {lat:>7} {fill:9d}"
        )
    return "\n".join(lines)
