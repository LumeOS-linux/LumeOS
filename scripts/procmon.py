#!/usr/bin/env python3
"""LumeOS resources panel sampler: runs only while the panel is open.

The shell starts it when the resources panel opens and closes its stdin when
the panel closes (the script then exits). Nothing here runs at idle.

stdout, one JSON object per line:
  {"ev": "sample", ...}  every --interval seconds; the first one comes about
                         0.4 s after start (CPU needs two readings)
  {"ev": "signal", ...}  the answer to a signal request (see below)
stdin, one JSON object per line:
  {"op": "signal", "id": N, "sig": "TERM"|"KILL", "targets": [[pid, start], ...]}
      `start` is the process start time this script reported. A pid whose
      start time changed was reused by a new process and is never signalled.
      Root-owned and session-critical processes are refused, and so is every
      process of a group that may not be ended (the session's, another user's).
  {"op": "signal", "id": N, "sig": ..., "group": key}  the group as it is now: TERM
      to its main process (and the programs below a wrapper), KILL to all of it
  {"op": "interval", "value": seconds}
  {"op": "sample"}       sample now (e.g. right after a kill)
  {"op": "pause", "value": true}  read nothing and wake for nothing until told otherwise (nobody
                         sees the window); false takes a new CPU baseline and samples 0.4 s later
  {"op": "full", "value": true}  every group, not just the top ones (searching)
  {"op": "watch", "v": N, "targets": [[pid, start], ...]}  what an End waits on:
      each sample lists the ones still running in "alive" ("pid:start") and the
      N it was taken with in "watchV"
--dry-run: signals are only logged to stderr and answered with "dry": true.
--top: one reading of the groups and memory (no CPU, no sensors), then exit: the RAM alarm.
--only TAG (benches that send real signals): a process is signalled only if TAG is in its own
  command line or its parent's; anything else is answered as protected.

What a "group" (a row of the panel) is:
  * every process below a launcher (systemd, the user manager, the compositor,
    this shell) starts an app group with its whole subtree: Chrome and all its
    renderers, a kitty window, a system service;
  * a job run from a shell inside a terminal window (claude, npm run dev, btop)
    is hoisted into its own group, so a session is one row, with the
    terminal named as its host (the panel shows that window's title);
  * the compositor, this shell and the service managers are their own groups,
    marked protected; kernel threads are one "Kernel" group.
Memory of a process = private resident RAM (RssAnon) + its private GPU memory
(amdgpu GTT, which is system RAM on an APU). Shared memory (tmpfs, shm), page
cache and kernel memory are reported once, system wide, in "mem".
CPU is a fraction of the whole machine (all cores = 1), like the bar.
"""
import json
import os
import re
import selectors
import signal
import sys
import time

CLK = os.sysconf("SC_CLK_TCK")
NCPU = os.cpu_count() or 1
MYUID = os.getuid()
SELF = os.getpid()
SHELL_PID = os.getppid()          # the parent process (shell or lume-monitor)
PF_KTHREAD = 0x00200000

TERMINALS = {
    "kitty", "foot", "alacritty", "wezterm-gui", "ghostty", "konsole", "gnome-terminal-",
    "xterm", "urxvt", "st", "tilix", "terminator", "kgx", "rio", "contour", "tmux: server",
    "zellij", "ptyxis-agent", "blackbox", "xfce4-terminal", "lxterminal", "qterminal",
}
SHELLS = {"zsh", "bash", "fish", "sh", "dash", "nu", "xonsh", "elvish", "ksh", "mksh", "tcsh", "csh"}
# A group named after one of these is named after its heaviest other process
WRAPPERS = SHELLS | {
    "env", "nohup", "setsid", "timeout", "nice", "ionice", "systemd-run", "flatpak-spawn", "bwrap",
    "uwsm", "uwsm-app", "app2unit", "sudo", "doas", "pkexec", "containerd-shim", "containerd-shim-runc-v2",
    "conmon", "catatonit", "tini", "dumb-init", "npm", "npx", "pnpm", "yarn", "uv", "uvx", "make",
    "start-hyprland", "lume-session-co", "lume-session-comp", "xdg-open", "gtk-launch",
    "dbus-run-session", "script", "watch",
}
INTERPRETERS = re.compile(r"^(node|nodejs|bun|deno|python[0-9.]*|pypy[0-9.]*|ruby|perl|php[0-9.]*|lua(jit)?|java|Rscript|dotnet|mono|gjs|osascript|tsx|ts-node)$")
CHROMIUMS = {"chrome", "chromium", "electron", "brave", "msedge", "vivaldi-bin", "opera", "thorium", "code", "slack", "discord", "obsidian", "spotify"}
# The pieces of the session: ending one takes the shell or the lock screen away, or cuts every app
# off its bus. Most run in scopes of their own (lume-ui.slice), so the unit does not tell. A script
# goes by its name without the extension. This is the one list: whoever greys a button reads it
# here. It is lume-comp's PIECES (src/lume/app_scope.rs) but for the compositor itself, found by
# its place in the tree, and for commands (systemd-run...); scripts/check-session-pieces.py tells
# when the two part.
SESSION_PIECES = set("""
lock
hyprlock
swaylock
gtklock
lume-lock
lume-lock-session
lume-greeter
lume-idle
swayidle
hypridle
lume-bar
lume-desktop
lume-hints
lume-dived
lume-launcherd
lume-session
lume-session-comp
lume-session-inner
lume-polkit-agent
polkit-gnome-authentication-agent-1
polkit-kde-authentication-agent-1
polkit-mate-authentication-agent-1
hyprpolkitagent
lxpolkit
Xwayland
dbus-broker
dbus-broker-launch
dbus-daemon
dbus-launch
swaybg
cosmic-bg
(sd-pam)
""".split())
# comm is the kernel's 15-character cut: "dbus-broker-lau"
SESSION_COMMS = {n[:15] for n in SESSION_PIECES}
# ...and the units (cgroup leaf) whose processes the session cannot lose: the user manager
# (init.scope: systemd --user, (sd-pam)), the login session's scope (uwsm's launcher and its
# signal handler), the buses, uwsm's session units (ending wayland-session-bindpid@ logs
# out). Not wayland-wm@ itself: the programs the compositor starts live there and are apps.
SESSION_UNIT = re.compile(r"^(?:init\.scope|session-[^/]+\.scope|dbus\.service|dbus-broker\.service"
                          r"|at-spi-dbus-bus\.service|wayland-(?!wm@).+)$")
# a Chromium build's main (browser) process, by its executable
BROWSER_NAMES = {"chrome": "Google Chrome", "chromium": "Chromium", "brave": "Brave", "msedge": "Microsoft Edge",
                 "vivaldi-bin": "Vivaldi", "opera": "Opera", "thorium": "Thorium"}
GENERIC_SCRIPTS = {"index", "main", "cli", "server", "app", "start", "bin", "run", "__main__", "entry", "launcher"}
SKIP_DIRS = {"dist", "build", "lib", "bin", "src", "out", "esm", "cjs", "node_modules", ".bin", "libexec", "share", "usr", "app", "resources", "app.asar"}
UTILITY_NAMES = {
    "network.mojom.NetworkService": "Network service",
    "storage.mojom.StorageService": "Storage service",
    "audio.mojom.AudioService": "Audio service",
    "video_capture.mojom.VideoCaptureService": "Video capture",
    "data_decoder.mojom.DataDecoderService": "Data decoder",
    "tracing.mojom.TracingService": "Tracing",
    "on_device_model.mojom.OnDeviceModelService": "On-device model",
    "chrome.mojom.UtilWin": "Utility",
    "proxy_resolver.mojom.ProxyResolverFactory": "Proxy resolver",
    "screen_ai.mojom.ScreenAIAnnotator": "Screen AI",
    "printing.mojom.PrintCompositor": "Print compositor",
    "media.mojom.CdmServiceBroker": "Media DRM",
    "media.mojom.MediaFoundationServiceBroker": "Media service",
}
SIGNALS = {"TERM": signal.SIGTERM, "KILL": signal.SIGKILL}

log = lambda *a: print("procmon:", *a, file=sys.stderr, flush=True)


def read(path, mode="r"):
    with open(path, mode) as f:
        return f.read()


def size_bytes(text):
    """'12 KiB' / '2 MiB' / '4096' -> bytes."""
    p = text.split()
    if not p:
        return 0
    try:
        v = int(p[0])
    except ValueError:
        return 0
    unit = p[1] if len(p) > 1 else ""
    return v * {"": 1, "B": 1, "KiB": 1024, "kB": 1024, "MiB": 1 << 20, "GiB": 1 << 30}.get(unit, 1)


def app_from_unit(unit):
    """systemd/uwsm app unit -> app id: app-com.google.Chrome-23881.scope ->
    com.google.Chrome, app-Hyprland-kitty@a1b2.service -> kitty."""
    m = re.match(r"^app-(.+)\.(?:scope|service)$", unit)
    if not m:
        return ""
    s = m.group(1).split("@", 1)[0]
    s = re.sub(r"-(?:\d+|[0-9a-f]{8,})$", "", s)
    for pre in ("Hyprland-", "hyprland-", "lume-comp-", "niri-", "sway-", "gnome-", "flatpak-", "kde-", "wayland-"):
        if s.startswith(pre) and len(s) > len(pre):
            s = s[len(pre):]
            break
    return s.replace("\\x2d", "-")


def uptime():
    return float(read("/proc/uptime").split()[0])


class Proc:
    __slots__ = ("pid", "ppid", "comm", "state", "flags", "ticks", "threads", "start", "uid",
                 "anon", "swap", "argv", "cpu", "gpu", "gpu_mem", "gpu_vram", "root", "kernel")


class Monitor:
    def __init__(self, dry_run):
        self.dry_run = dry_run
        self.only = ""                # benches: signal only processes tagged with this (see --only)
        self.light = False            # --top: one reading of the groups, no sensors (the RAM alarm)
        self.watch = set()            # (pid, start) the panel waits on: an End in flight or stuck
        self.watch_v = 0
        self.prev_ticks = {}          # (pid, start) -> ticks
        self.prev_t = None            # uptime of the previous reading
        self.prev_engines = {}        # (pid, start, client) -> {engine: ns}
        self.argv_cache = {}          # (pid, start) -> argv list
        self.cgroup_cache = {}        # (pid, start) -> cgroup leaf
        self.name_cache = {}          # (pid, start) -> pretty name
        self.drm_fds = {}             # (pid, start) -> [fd names] with /dev/dri open
        self.drm_scanned_at = 0.0
        self.procs = {}
        self.full = False             # every group (the panel is searching), not just the top ones
        self.cpu_prev = None          # /proc/stat (total, idle)
        self.compositor = self.find_compositor()
        self.find_sensors()

    # ---------- discovery ----------
    def _has_compositor_ancestor_procfs(self, pid):
        """True when an ancestor of `pid` in /proc is already a Wayland compositor."""
        seen = {pid}
        cur = pid
        for _ in range(64):
            try:
                stat = read(f"/proc/{cur}/stat", "rb")
                ppid = int(stat[stat.rindex(b")") + 2:].split()[1])
            except (OSError, ValueError, IndexError):
                return False
            if ppid <= 1 or ppid in seen:
                return False
            seen.add(ppid)
            try:
                comm = read(f"/proc/{ppid}/comm").strip()
            except OSError:
                return False
            if comm in ("Hyprland", "lume-comp"):
                return True
            cur = ppid
        return False

    def _find_proc_by_comm(self, comm, skip_nested=False):
        """Earliest-started process owned by MYUID with the given /proc/<pid>/comm."""
        best = None
        try:
            entries = os.listdir("/proc")
        except OSError:
            return -1
        for name in entries:
            if not name.isdigit():
                continue
            pid = int(name)
            try:
                if read(f"/proc/{pid}/comm").strip() != comm:
                    continue
                st = read(f"/proc/{pid}/status", "rb")
                m = re.search(rb"\nUid:\s+\d+\s+(\d+)", st)
                if not m or int(m.group(1)) != MYUID:
                    continue
                stat = read(f"/proc/{pid}/stat", "rb")
                f = stat[stat.rindex(b")") + 2:].split()
                start = int(f[19])
            except (OSError, ValueError, IndexError):
                continue
            if skip_nested and self._has_compositor_ancestor_procfs(pid):
                continue
            if best is None or start < best[0]:
                best = (start, pid)
        return best[1] if best is not None else -1

    def find_compositor(self):
        # A live Hyprland session (lock + comm verified) always wins over a stale
        # LUME_COMP_SOCK or a nested lume-comp running inside Hyprland.
        run = os.environ.get("XDG_RUNTIME_DIR", "")
        sig = os.environ.get("HYPRLAND_INSTANCE_SIGNATURE", "")
        if sig and run:
            try:
                pid = int(read(f"{run}/hypr/{sig}/hyprland.lock").split()[0])
                if read(f"/proc/{pid}/comm").strip() == "Hyprland":
                    return pid
            except (OSError, ValueError, IndexError):
                pass
            pid = self._find_proc_by_comm("Hyprland", skip_nested=True)
            if pid > 0:
                return pid
        lume_sock = os.environ.get("LUME_COMP_SOCK", "")
        if (lume_sock and os.path.exists(lume_sock)) or (run and os.path.exists(f"{run}/lume-comp.sock")):
            pid = self._find_proc_by_comm("lume-comp", skip_nested=True)
            if pid > 0:
                return pid
        return -1

    def find_sensors(self):
        self.temps = []               # (id, label, path)
        self.fans = []                # (label, path, is_first)
        self.soc_power = None
        self.gpu_clock = None
        names = {}
        base = "/sys/class/hwmon"
        try:
            hw = sorted(os.listdir(base), key=lambda h: int(re.sub(r"\D", "", h) or 0))
        except OSError:
            hw = []
        for h in hw:
            d = f"{base}/{h}"
            try:
                name = read(f"{d}/name").strip()
            except OSError:
                continue
            names.setdefault(name, d)
        def temp_input(d, want_label=None):
            try:
                files = sorted(f for f in os.listdir(d) if re.fullmatch(r"temp\d+_input", f))
            except OSError:
                return None
            if want_label is None:
                return f"{d}/{files[0]}" if files else None
            for f in files:
                try:
                    if read(f"{d}/{f[:-6]}_label").strip() == want_label:
                        return f"{d}/{f}"
                except OSError:
                    pass
            return None
        cpu = None
        for name, label in (("k10temp", "Tctl"), ("k10temp", "Tdie"), ("zenpower", "Tdie"), ("coretemp", "Package id 0")):
            if name in names:
                cpu = temp_input(names[name], label) or temp_input(names[name])
                if cpu:
                    break
        if not cpu and "thinkpad" in names:
            cpu = temp_input(names["thinkpad"], "CPU")
        if not cpu and "acpitz" in names:
            cpu = temp_input(names["acpitz"])
        if cpu:
            self.temps.append(("cpu", "CPU", cpu))
        for name in ("amdgpu", "radeon", "nouveau", "i915", "xe"):
            if name in names:
                p = temp_input(names[name], "edge") or temp_input(names[name])
                if p:
                    self.temps.append(("gpu", "GPU", p))
                d = names[name]
                for f in ("power1_average", "power1_input"):
                    if os.path.exists(f"{d}/{f}"):
                        self.soc_power = f"{d}/{f}"
                        break
                if os.path.exists(f"{d}/freq1_input"):
                    self.gpu_clock = f"{d}/freq1_input"
                break
        if "nvme" in names:
            p = temp_input(names["nvme"], "Composite") or temp_input(names["nvme"])
            if p:
                self.temps.append(("ssd", "SSD", p))
        for name in names:
            if name.startswith(("mt79", "iwlwifi", "ath1", "rtw")):
                p = temp_input(names[name])
                if p:
                    self.temps.append(("wifi", "Wi-Fi", p))
                break
        if "acpitz" in names and not any(t[2].startswith(names["acpitz"]) for t in self.temps):
            p = temp_input(names["acpitz"])
            if p:
                self.temps.append(("board", "Board", p))
        for name in ("thinkpad", "asus", "dell_smm", "it87", "nct6775", "applesmc"):
            if name in names:
                d = names[name]
                try:
                    fans = sorted(f for f in os.listdir(d) if re.fullmatch(r"fan\d+_input", f))
                except OSError:
                    fans = []
                for i, f in enumerate(fans):
                    # a second ThinkPad fan input reads 0 on one-fan models: keep it only if it ever spins
                    self.fans.append(("Fan" if i == 0 else f"Fan {i + 1}", f"{d}/{f}", i == 0))
                break
        self.cpu_freqs = []
        try:
            for c in os.listdir("/sys/devices/system/cpu"):
                p = f"/sys/devices/system/cpu/{c}/cpufreq/scaling_cur_freq"
                if re.fullmatch(r"cpu\d+", c) and os.path.exists(p):
                    self.cpu_freqs.append(p)
        except OSError:
            pass
        self.cpu_max = 0
        try:
            self.cpu_max = int(read("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")) // 1000
        except (OSError, ValueError):
            pass
        self.gpu_dev = None
        try:
            for c in sorted(os.listdir("/sys/class/drm")):
                if re.fullmatch(r"card\d+", c) and os.path.exists(f"/sys/class/drm/{c}/device/gpu_busy_percent"):
                    self.gpu_dev = f"/sys/class/drm/{c}/device"
                    break
        except OSError:
            pass
        self.battery = None
        try:
            supplies = sorted(os.listdir("/sys/class/power_supply"))
        except OSError:
            supplies = []
        for b in supplies:
            d = f"/sys/class/power_supply/{b}"
            try:
                if read(f"{d}/type").strip() != "Battery":
                    continue
                if os.path.exists(f"{d}/scope") and read(f"{d}/scope").strip() == "Device":
                    continue
                if os.path.exists(f"{d}/status"):
                    self.battery = d
                    break
            except OSError:
                continue
        self.fan_seen = set()

    # ---------- per process ----------
    def read_proc(self, pid):
        s = read(f"/proc/{pid}/stat", "rb")
        l, r = s.index(b"("), s.rindex(b")")
        f = s[r + 2:].split()
        p = Proc()
        p.pid = pid
        p.comm = s[l + 1:r].decode("utf-8", "replace")
        p.state = f[0].decode()
        p.ppid = int(f[1])
        p.flags = int(f[6])
        p.ticks = int(f[11]) + int(f[12])
        p.threads = int(f[17])
        p.start = int(f[19])
        p.kernel = bool(p.flags & PF_KTHREAD) or pid == 2
        p.uid = -1
        p.anon = p.swap = 0
        p.cpu = p.gpu = 0.0
        p.gpu_mem = p.gpu_vram = 0
        p.argv = None
        p.root = None
        if not p.kernel:
            try:
                st = read(f"/proc/{pid}/status", "rb")
                m = re.search(rb"\nUid:\s+\d+\s+(\d+)", st)
                p.uid = int(m.group(1)) if m else -1
                m = re.search(rb"\nRssAnon:\s+(\d+)", st)
                p.anon = int(m.group(1)) * 1024 if m else 0
                m = re.search(rb"\nVmSwap:\s+(\d+)", st)
                p.swap = int(m.group(1)) * 1024 if m else 0
            except OSError:
                pass
        return p

    def argv(self, p):
        key = (p.pid, p.start)
        a = self.argv_cache.get(key)
        if a is None:
            try:
                raw = read(f"/proc/{p.pid}/cmdline", "rb")
                a = [x.decode("utf-8", "replace") for x in raw.split(b"\0") if x]
            except OSError:
                a = []
            # Chrome, Electron and others rewrite argv into one string: split it
            # back when it starts with a real path ("next-server (v15)" stays whole)
            if len(a) == 1 and " " in a[0]:
                head = a[0].split(" ", 1)[0]
                if head.startswith("/") and os.path.exists(head):
                    a = a[0].split(" ")
            self.argv_cache[key] = a
        return a

    def cgroup(self, p):
        key = (p.pid, p.start)
        c = self.cgroup_cache.get(key)
        if c is None:
            try:
                c = read(f"/proc/{p.pid}/cgroup").strip().split("\n")[-1].split("::", 1)[-1]
            except OSError:
                c = ""
            self.cgroup_cache[key] = c
        return c

    def pretty(self, p):
        key = (p.pid, p.start)
        n = self.name_cache.get(key)
        if n is None:
            n = self.name_cache[key] = self._pretty(p)
        return n

    def _pretty(self, p):
        """A readable name for one process."""
        if p.kernel:
            return p.comm
        a = self.argv(p)
        if not a:
            return p.comm
        a0 = a[0]
        base = os.path.basename(a0)
        # a process title rewritten in place ("next-server (v15.2.4)", "postgres: checkpointer")
        if len(a) == 1 and " " in a0:
            return a0[:60]
        if p.comm in CHROMIUMS or base in CHROMIUMS:
            t = next((x[7:] for x in a if x.startswith("--type=")), "")
            if t == "":
                return self.electron_app(a) if base == "electron" else BROWSER_NAMES.get(base, base)
            if t == "renderer":
                return "Extension" if "--extension-process" in a else "Renderer"
            if t == "gpu-process":
                return "GPU process"
            if t == "zygote":
                return "Zygote"
            if t == "crashpad-handler":
                return "Crash handler"
            if t == "utility":
                sub = next((x.split("=", 1)[1] for x in a if x.startswith("--utility-sub-type=")), "")
                return UTILITY_NAMES.get(sub, sub.split(".")[0].replace("_", " ").capitalize() or "Utility")
            return t.replace("-", " ").capitalize()
        if INTERPRETERS.match(base) or INTERPRETERS.match(p.comm):
            script = self.script_of(a)
            if script:
                return script
        if base in ("", "."):
            return p.comm
        return base[:60]

    def is_wrapper(self, p):
        a = self.argv(p)
        word = os.path.basename(a[0].split(" ", 1)[0]) if a else ""
        return p.comm in WRAPPERS or word in WRAPPERS

    def is_shell(self, p):
        a = self.argv(p)
        return p.comm in SHELLS or (bool(a) and os.path.basename(a[0].split(" ", 1)[0]) in SHELLS)

    def piece(self, p):
        """One of SESSION_PIECES, by its name or, run by a shell, by its script's."""
        if p.comm in SESSION_COMMS:
            return True
        a = self.argv(p)
        word = os.path.basename(a[0]) if a else ""
        if word in SHELLS and len(a) > 1:
            word = os.path.basename(a[1])
        return word.removesuffix(".sh") in SESSION_PIECES

    def session_part(self, p):
        """The session itself: ending it logs out, takes the shell or the lock screen away or
        cuts every app off its bus."""
        return self.piece(p) or SESSION_UNIT.match(self.unit(p)) is not None

    def unit(self, p):
        return self.cgroup(p).rsplit("/", 1)[-1]

    def electron_app(self, a):
        for x in a[1:]:
            if not x.startswith("-"):
                return self.script_label(x)
        return "Electron"

    def script_of(self, a):
        i = 1
        while i < len(a):
            x = a[i]
            if x == "-m" and i + 1 < len(a):
                return a[i + 1].split(".")[0][:60]
            if x == "-c" or x == "-e" or x == "--eval":
                return None
            if x.startswith("-"):
                # flags with a separate value
                if x in ("-r", "--require", "--import", "--loader", "-X", "-W", "--max-old-space-size", "--inspect-port", "-cp", "-classpath"):
                    i += 2
                    continue
                i += 1
                continue
            return self.script_label(x)
        return None

    def script_label(self, path):
        path = path.rstrip("/")
        base = os.path.basename(path)
        stem = re.sub(r"\.(m?js|cjs|ts|py|rb|pl|php|lua|jar|asar)$", "", base)
        if stem.lower() not in GENERIC_SCRIPTS and stem not in SKIP_DIRS:
            return stem[:60]
        parts = [x for x in path.split("/")[:-1] if x]
        for d in reversed(parts):
            if d not in SKIP_DIRS and not d.startswith("."):
                return d[:60]
        return stem[:60] or base[:60]

    # ---------- GPU (DRM fdinfo) ----------
    def scan_drm(self, procs, full):
        """Remember which fds of our own processes are DRM devices (a full
        rescan every 20 s; new processes in between)."""
        alive = set()
        for p in procs.values():
            if p.kernel or p.uid != MYUID:
                continue
            key = (p.pid, p.start)
            alive.add(key)
            if not full and key in self.drm_fds:
                continue
            fds = []
            try:
                for fd in os.listdir(f"/proc/{p.pid}/fd"):
                    try:
                        if os.readlink(f"/proc/{p.pid}/fd/{fd}").startswith("/dev/dri/"):
                            fds.append(fd)
                    except OSError:
                        pass
            except OSError:
                pass
            self.drm_fds[key] = fds
        for key in [k for k in self.drm_fds if k not in alive]:
            del self.drm_fds[key]

    def read_gpu(self, procs, dt):
        """Per process: GPU engine busy fraction over dt, private GTT / VRAM."""
        seen_clients = set()
        engines_now = {}
        for (pid, start), fds in self.drm_fds.items():
            p = procs.get(pid)
            if not fds or p is None or p.start != start:
                continue
            busy = 0.0
            for fd in fds:
                try:
                    info = read(f"/proc/{pid}/fdinfo/{fd}")
                except OSError:
                    continue
                kv = {}
                for line in info.split("\n"):
                    k, _, v = line.partition(":")
                    if k.startswith(("drm-", "amd-")):
                        kv[k] = v.strip()
                cid = kv.get("drm-client-id")
                if cid is None or cid in seen_clients:
                    continue
                seen_clients.add(cid)
                if "drm-total-gtt" in kv or "drm-total-vram" in kv:
                    gtt = size_bytes(kv.get("drm-total-gtt", "0")) - size_bytes(kv.get("drm-shared-gtt", "0"))
                    vram = size_bytes(kv.get("drm-total-vram", "0")) - size_bytes(kv.get("drm-shared-vram", "0"))
                else:
                    gtt = size_bytes(kv.get("drm-memory-gtt", "0"))
                    vram = size_bytes(kv.get("drm-memory-vram", "0"))
                p.gpu_mem += max(0, gtt)
                p.gpu_vram += max(0, vram)
                eng = {}
                for k, v in kv.items():
                    if k.startswith("drm-engine-") and not k.startswith("drm-engine-capacity"):
                        try:
                            eng[k[11:]] = int(v.split()[0])
                        except (ValueError, IndexError):
                            pass
                key = (pid, start, cid)
                engines_now[key] = eng
                prev = self.prev_engines.get(key)
                if prev and dt > 0:
                    frac = max(((ns - prev.get(e, ns)) / (dt * 1e9) for e, ns in eng.items()), default=0.0)
                    busy += max(0.0, frac)
            p.gpu = min(1.0, busy)
        self.prev_engines = engines_now

    # ---------- grouping ----------
    @staticmethod
    def _has_compositor_ancestor(p, procs):
        seen = {p.pid}
        cur = p
        while cur is not None:
            if cur.ppid <= 1 or cur.ppid in seen:
                return False
            par = procs.get(cur.ppid)
            if par is None:
                return False
            if par.comm in ("Hyprland", "lume-comp"):
                return True
            seen.add(par.pid)
            cur = par
        return False

    def group_all(self, procs):
        if self.compositor > 0 and self.compositor not in procs:
            self.compositor = -1
        launchers = {1, 2}
        if self.compositor > 0:
            launchers.add(self.compositor)
        lume_comps = []
        hyprlands = []
        for p in procs.values():
            if (p.comm == "systemd" and p.uid == MYUID) or p.comm in ("start-hyprland", "lume-session-co"):
                launchers.add(p.pid)
            if p.comm == "lume-comp" and p.uid == MYUID and not self._has_compositor_ancestor(p, procs):
                lume_comps.append(p)
            if p.comm == "Hyprland" and p.uid == MYUID and not self._has_compositor_ancestor(p, procs):
                hyprlands.append(p)
            # a session compositor, also when the lock file was not found
            if p.comm == "Hyprland" and procs.get(p.ppid) is not None and procs[p.ppid].comm == "start-hyprland":
                launchers.add(p.pid)
                if self.compositor <= 0:
                    self.compositor = p.pid
        if self.compositor <= 0:
            if hyprlands and os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
                primary = min(hyprlands, key=lambda q: q.start)
                self.compositor = primary.pid
                launchers.add(primary.pid)
            elif lume_comps:
                primary = min(lume_comps, key=lambda q: q.start)
                self.compositor = primary.pid
                launchers.add(primary.pid)
            elif hyprlands:
                primary = min(hyprlands, key=lambda q: q.start)
                self.compositor = primary.pid
                launchers.add(primary.pid)
        self.launchers = launchers

        def is_terminal_shell(q):
            par = procs.get(q.ppid)
            return q.comm in SHELLS and par is not None and par.comm in TERMINALS

        def root_of(p):
            chain, seen = [p], {p.pid}
            while chain[-1].pid not in launchers:
                par = procs.get(chain[-1].ppid)
                if par is None or par.pid in launchers or par.pid in seen \
                        or is_terminal_shell(par):       # a job run from a terminal's shell
                    break
                chain.append(par)
                seen.add(par.pid)
            # below a piece of the session a unit is an app of its own: Settings, which the bar
            # started, is no part of the bar, nor the bar of the script that starts them all
            if any(self.piece(q) for q in chain):
                same = 1
                while same < len(chain) and self.unit(chain[same]) == self.unit(p):
                    same += 1
                del chain[same:]
            p.root = chain[-1]
            return p.root

        groups = {}
        for p in procs.values():
            if p.kernel:
                key = "kernel"
            else:
                r = root_of(p)
                # the compositor's session wrapper belongs with the compositor
                if r.comm in ("start-hyprland", "lume-session-co") and self.compositor > 0:
                    c = procs.get(self.compositor)
                    if c is not None:
                        r = c
                key = f"{r.pid}:{r.start}"
            g = groups.get(key)
            if g is None:
                g = groups[key] = {"key": key, "root": None if key == "kernel" else r, "members": []}
            g["members"].append(p)
        return groups

    def describe(self, g, procs):
        r = g["root"]
        members = g["members"]
        out = {
            "key": g["key"], "pids": [m.pid for m in members if m.uid == MYUID], "count": len(members),
            "threads": sum(m.threads for m in members),
            "cpu": round(sum(m.cpu for m in members), 5),
            "mem": sum(m.anon + m.gpu_mem for m in members),
            "ram": sum(m.anon for m in members),
            "swap": sum(m.swap for m in members),
            "gpuMem": sum(m.gpu_mem for m in members),
            "gpuVram": sum(m.gpu_vram for m in members),
            "gpu": round(min(1.0, sum(m.gpu for m in members)), 5),
        }
        if r is None:
            out.update(name="Kernel", kind="kernel", appId="", unit="", host=0, rootPid=0, rootName="",
                       pids=[], killable=False, protected=True, reason="Kernel threads")
            return out
        cg = self.cgroup(r)
        unit = cg.rsplit("/", 1)[-1]
        name = self.pretty(r)
        if r.comm in ("Hyprland", "lume-comp") and r.pid != self.compositor:
            name = f"{r.comm} (nested)"
        heavy = None
        if self.is_wrapper(r):
            others = [m for m in members if m is not r and not self.is_wrapper(m)]
            if others:
                heavy = max(others, key=lambda m: (m.anon + m.gpu_mem, m.cpu))
                name = self.pretty(heavy)
        par = procs.get(r.ppid)
        host = 0
        if par is not None and par.comm in SHELLS:
            term = procs.get(par.ppid)
            if term is not None and term.comm in TERMINALS:
                host = term.pid
        if r.pid == self.compositor:
            kind = "session"
        elif r.pid == SHELL_PID:
            kind = "shell"
        elif r.pid == 1 or (r.comm == "systemd" and r.uid == MYUID):
            kind = "session"
        elif host:
            kind = "job"
        elif r.comm in TERMINALS:
            kind = "terminal"
        elif cg.startswith("/system.slice/") or (unit.endswith(".service") and not unit.startswith("app-")
                                                  and not unit.startswith("wayland-wm")):
            kind = "service"
        else:
            kind = "app"
        # the desktop app id the session launched it as (its app-*.scope / .service), else
        # nothing: a name guessed from argv matches the wrong desktop entry ("next-server" -> an arrow)
        app_id = app_from_unit(unit) if kind in ("app", "terminal") else ""
        # a service run by a shell script is named after its unit, not a child ("sleep", "pactl")
        if kind == "service" and self.is_shell(r):
            name = re.sub(r"(@[^.]*)?\.(service|scope)$", "", unit) or name
        # a shell that keeps a piece running is a part of it
        keeps = not host and self.is_wrapper(r) and any(m.ppid == r.pid and self.piece(m) for m in members)
        protected = r.pid in self.launchers or self.session_part(r) or keeps \
            or self.compositor in out["pids"] or SHELL_PID in out["pids"]
        # the main process decides: a job that runs sudo for a moment stays the user's (the root-owned
        # child is refused when signalled, like any process of another user)
        foreign = r.uid != MYUID
        if protected:
            reason = {"session": "Keeps your session running", "shell": "This shell"}.get(kind, "Keeps your session running")
        elif foreign:
            reason = "Owned by " + ("root" if r.uid == 0 else "another user")
        else:
            reason = ""
        out.update(name=name, kind=kind, appId=app_id, unit=unit, host=host, rootPid=r.pid,
                   rootName=self.pretty(r) if heavy is not None else "",
                   killable=not protected and not foreign, protected=protected, reason=reason)
        return out

    def proc_rows(self, members, limit, locked):
        """The heaviest processes by memory plus the busiest few: what an opened row lists,
        and every one the panel is ending (an End that did not work keeps its Force quit).
        A group that may not be ended (the session's, another user's) locks every one."""
        rows = sorted(members, key=lambda m: (m.anon + m.gpu_mem), reverse=True)
        keep = rows[:limit]
        busy = sorted((m for m in rows[limit:] if m.cpu > 0.004 or m.gpu > 0.01), key=lambda m: m.cpu + m.gpu, reverse=True)[:3]
        watched = [m for m in rows[limit:] if (m.pid, m.start) in self.watch and m not in busy]
        out = []
        for m in keep + busy + watched:
            out.append({
                "pid": m.pid, "start": m.start, "name": self.pretty(m), "comm": m.comm,
                "cpu": round(m.cpu, 5), "mem": m.anon + m.gpu_mem, "swap": m.swap,
                "gpu": round(m.gpu, 5), "gpuMem": m.gpu_mem, "threads": m.threads,
                "state": m.state, "mine": m.uid == MYUID,
                "protected": locked or self.untouchable(m, self.launchers),
            })
        return out

    def search_names(self, members, rows):
        """The names and commands of the processes the rows leave out, once each: the panel
        searches the rows and these (a big app lists only its heaviest few)."""
        listed = {r["pid"] for r in rows}
        seen = {r["name"] for r in rows} | {r["comm"] for r in rows}
        out = []
        for m in members:
            if m.pid in listed:
                continue
            for n in (self.pretty(m), m.comm):
                if n not in seen:
                    seen.add(n)
                    out.append(n)
        return " ".join(out)[:400]

    # ---------- system wide ----------
    def read_mem(self):
        mi = {}
        for line in read("/proc/meminfo").split("\n"):
            k, _, v = line.partition(":")
            if v:
                mi[k] = int(v.split()[0]) * 1024
        total = mi.get("MemTotal", 0)
        avail = mi.get("MemAvailable", 0)
        used = total - avail
        gpu = mi.get("GPUActive")
        gpu_pool = mi.get("GPUReclaim", 0)
        if gpu is None and self.gpu_dev:
            try:
                gpu = int(read(f"{self.gpu_dev}/mem_info_gtt_used"))
            except (OSError, ValueError):
                gpu = 0
        gpu = gpu or 0
        kernel = mi.get("SUnreclaim", 0) + mi.get("KernelStack", 0) + mi.get("PageTables", 0) \
            + mi.get("SecPageTables", 0) + mi.get("Percpu", 0)
        zram = 0
        try:
            for b in os.listdir("/sys/block"):
                if b.startswith("zram"):
                    st = read(f"/sys/block/{b}/mm_stat").split()
                    zram += int(st[2])
        except (OSError, ValueError, IndexError):
            pass
        apps = mi.get("AnonPages", 0)
        shmem = mi.get("Shmem", 0)
        other = max(0, used - apps - shmem - gpu - gpu_pool - kernel - zram)
        return {
            "total": total, "used": used, "available": avail, "apps": apps, "shared": shmem,
            "gpu": gpu, "gpuPool": gpu_pool, "kernel": kernel, "zram": zram, "cache": other,
            "swapTotal": mi.get("SwapTotal", 0), "swapUsed": mi.get("SwapTotal", 0) - mi.get("SwapFree", 0),
        }

    def read_cpu_total(self):
        """Whole-machine load and each core's, over the last interval."""
        now = {}
        for line in read("/proc/stat").split("\n"):
            if not line.startswith("cpu"):
                break
            f = line.split()
            vals = [int(x) for x in f[1:9]]
            now[f[0]] = (sum(vals), vals[3] + vals[4])
        prev = self.cpu_prev or {}
        def frac(k):
            if k not in prev or k not in now:
                return 0.0
            dt = now[k][0] - prev[k][0]
            return max(0.0, min(1.0, 1 - (now[k][1] - prev[k][1]) / dt)) if dt > 0 else 0.0
        self.cpu_prev = now
        cores = [round(frac(f"cpu{i}"), 3) for i in range(len(now) - 1)]
        return frac("cpu"), cores

    def read_sensors(self):
        temps = []
        for sid, label, path in self.temps:
            try:
                v = int(read(path)) / 1000
            except (OSError, ValueError):
                continue
            if v > 0:
                temps.append({"id": sid, "label": label, "temp": round(v, 1)})
        fans = []
        first_rpm = None
        for label, path, first in self.fans:
            try:
                rpm = int(read(path))
            except (OSError, ValueError):
                continue
            if first:
                first_rpm = rpm
            elif rpm > 0 and rpm != first_rpm:
                self.fan_seen.add(path)       # a real second fan (not a mirror of the first)
            if first or path in self.fan_seen:
                fans.append({"label": label, "rpm": rpm})
        power = {}
        if self.soc_power:
            try:
                power["soc"] = round(int(read(self.soc_power)) / 1e6, 2)
            except (OSError, ValueError):
                pass
        if self.battery:
            try:
                status = read(f"{self.battery}/status").strip()
                watts = None
                if os.path.exists(f"{self.battery}/power_now"):
                    watts = int(read(f"{self.battery}/power_now")) / 1e6
                elif os.path.exists(f"{self.battery}/current_now") and os.path.exists(f"{self.battery}/voltage_now"):
                    watts = int(read(f"{self.battery}/current_now")) * int(read(f"{self.battery}/voltage_now")) / 1e12
                power["battery"] = round(watts, 2) if watts is not None else None
                power["batteryStatus"] = status
            except (OSError, ValueError):
                pass
        clocks = {"cpuMax": self.cpu_max}
        if self.cpu_freqs:
            tot = n = 0
            for pth in self.cpu_freqs:
                try:
                    tot += int(read(pth))
                    n += 1
                except (OSError, ValueError):
                    pass
            if n:
                clocks["cpuAvg"] = round(tot / n / 1000)
        if self.gpu_clock:
            try:
                clocks["gpu"] = round(int(read(self.gpu_clock)) / 1e6)
            except (OSError, ValueError):
                pass
        gpu = {}
        if self.gpu_dev:
            for k, f in (("busy", "gpu_busy_percent"), ("gtt", "mem_info_gtt_used"), ("gttTotal", "mem_info_gtt_total"),
                         ("vram", "mem_info_vram_used"), ("vramTotal", "mem_info_vram_total")):
                try:
                    gpu[k] = int(read(f"{self.gpu_dev}/{f}"))
                except (OSError, ValueError):
                    pass
            if "busy" in gpu:
                gpu["busy"] = gpu["busy"] / 100
        return temps, fans, power, clocks, gpu

    # ---------- one sample ----------
    @staticmethod
    def dead(p):
        """A zombie: it has exited and only waits for its parent to reap it, so no signal can
        do anything to it. (A thread-group leader that exited while its other threads run is
        also shown as Z, but with more than one thread: that process still runs.)"""
        return p.state in ("Z", "X") and p.threads <= 1

    def snapshot(self):
        procs = {}
        for name in os.listdir("/proc"):
            if not name.isdigit():
                continue
            try:
                p = self.read_proc(int(name))
            except (OSError, ValueError, IndexError):
                continue
            if self.dead(p):
                continue                          # not listed, not counted; an End on it is done
            procs[p.pid] = p
        return procs

    def sample(self, emit=True):
        t = uptime()
        dt = (t - self.prev_t) if self.prev_t is not None else 0.0
        procs = self.snapshot()
        ticks_now = {}
        for p in procs.values():
            key = (p.pid, p.start)
            ticks_now[key] = p.ticks
            if dt > 0:
                prev = self.prev_ticks.get(key)
                if prev is None:
                    # started since the last reading: all its CPU time is new
                    prev = 0 if p.start / CLK > self.prev_t else p.ticks
                p.cpu = max(0.0, (p.ticks - prev) / (dt * CLK * NCPU))
        self.prev_ticks = ticks_now
        full = (t - self.drm_scanned_at) > 20
        if full:
            self.drm_scanned_at = t
        self.scan_drm(procs, full)
        self.read_gpu(procs, dt)
        # forget caches of processes that are gone
        alive = set(ticks_now)
        for cache in (self.argv_cache, self.cgroup_cache, self.name_cache):
            for key in [k for k in cache if k not in alive]:
                del cache[key]
        self.prev_t = t
        cpu_total, cores = self.read_cpu_total()
        self.procs = procs
        if not emit:
            return
        groups = self.group_all(procs)
        described = []
        for g in groups.values():
            d = self.describe(g, procs)
            d["_members"] = g["members"]
            described.append(d)
        by = lambda k: sorted(described, key=lambda d: d[k], reverse=True)
        chosen = {}
        for d in (described if self.full else by("cpu")[:40] + by("mem")[:40] + by("gpu")[:12]):
            chosen[d["key"]] = d
        for d in described:
            if (d["kind"] in ("kernel", "shell") or d["rootPid"] == self.compositor) and d["key"] not in chosen:
                chosen[d["key"]] = d
        out_groups = []
        for d in chosen.values():
            members = d.pop("_members")
            d["procs"] = self.proc_rows(members, 6 if d["kind"] == "kernel" else 8, not d["killable"])
            d["names"] = "" if d["kind"] == "kernel" else self.search_names(members, d["procs"])
            out_groups.append(d)
        for d in described:
            d.pop("_members", None)
        if self.light:
            print(json.dumps({"ev": "sample", "t": round(t, 2), "procCount": len(procs), "groupCount": len(described),
                              "mem": self.read_mem(), "groups": out_groups}, separators=(",", ":")), flush=True)
            return
        temps, fans, power, clocks, gpu = self.read_sensors()
        load = []
        try:
            load = [float(x) for x in read("/proc/loadavg").split()[:3]]
        except (OSError, ValueError):
            pass
        psi = {}
        for res_name in ("memory", "cpu"):
            try:
                for line in read(f"/proc/pressure/{res_name}").split("\n"):
                    f = line.split()
                    if f:
                        kv = dict(x.split("=") for x in f[1:])
                        psi[f"{res_name}{f[0].capitalize()}"] = float(kv.get("avg10", 0))
            except (OSError, ValueError):
                pass
        msg = {
            "ev": "sample", "t": round(t, 2), "dt": round(dt, 3), "ncpu": NCPU, "cpu": round(cpu_total, 4), "cores": cores,
            "procCount": len(procs), "groupCount": len(described),
            "mem": self.read_mem(), "gpu": gpu, "temps": temps, "fans": fans, "power": power, "clocks": clocks,
            "load": load, "psi": psi, "full": self.full,
            # the watched ends' targets still running (as of watch version watchV)
            "alive": [f"{pid}:{start}" for pid, start in self.watch if (pid, start) in alive], "watchV": self.watch_v,
            "groups": out_groups,
        }
        print(json.dumps(msg, separators=(",", ":")), flush=True)

    # ---------- signals ----------
    def tagged(self, p):
        """--only: the process or its parent has the tag in its command line."""
        q = p
        for _ in range(2):
            if q is None:
                return False
            if self.only in " ".join(self.argv(q)):
                return True
            try:
                q = self.read_proc(q.ppid) if q.ppid > 1 else None
            except (OSError, ValueError, IndexError):
                return False
        return False

    def untouchable(self, p, launchers):
        """Never signalled: the kernel's, the service managers, the compositor,
        this shell and this sampler, the session's own processes (see session_part)."""
        return p.pid <= 2 or p.pid in (SELF, SHELL_PID, self.compositor) or p.pid in launchers \
            or p.kernel or self.session_part(p)

    def send(self, pid, start, sig):
        """Signal pid only if it is still the process that started at `start`:
        a pidfd pins one process, so after the start time matches through it
        the signal cannot reach a newer process that reused the pid."""
        if hasattr(os, "pidfd_open") and hasattr(signal, "pidfd_send_signal"):
            fd = os.pidfd_open(pid)
            try:
                if self.read_proc(pid).start != start:
                    raise ProcessLookupError(pid)
                signal.pidfd_send_signal(fd, sig)
            except (OSError, ValueError, IndexError) as e:
                if isinstance(e, (ProcessLookupError, PermissionError)):
                    raise
                if not os.path.exists(f"/proc/{pid}"):
                    raise ProcessLookupError(pid)
                raise
            finally:
                os.close(fd)
        else:
            if self.read_proc(pid).start != start:
                raise ProcessLookupError(pid)
            os.kill(pid, sig)

    def signal(self, req):
        sig_name = str(req.get("sig", "TERM")).upper()
        sig = SIGNALS.get(sig_name)
        res = {"ev": "signal", "id": req.get("id"), "sig": sig_name, "sent": [], "gone": [], "denied": [],
               "protected": [], "failed": [], "dry": self.dry_run}
        if sig is None:
            res["failed"] = [{"pid": 0, "error": "unknown signal " + sig_name}]
            print(json.dumps(res), flush=True)
            return
        targets = req.get("targets") or []
        # the groups as they are now: a request is judged on them, not on what the panel drew
        fresh = self.snapshot()
        groups = self.group_all(fresh)
        launchers = self.launchers
        self.procs = fresh
        locked = set()                        # pids in a group that may not be ended
        if req.get("group"):
            res["group"] = req["group"]
            g = groups.get(req["group"])
            if g is None:                     # ended since the panel drew it
                try:
                    res["gone"] = [int(str(req["group"]).split(":")[0])]
                except ValueError:
                    res["gone"] = [0]
                print(json.dumps(res, separators=(",", ":")), flush=True)
                return
            members = g["members"]
            if not self.describe(g, fresh)["killable"]:
                res["protected"] = [m.pid for m in members]
                print(json.dumps(res, separators=(",", ":")), flush=True)
                return
            if sig == signal.SIGTERM and g["root"] is not None:
                # a polite stop goes to the app's main process only (Chrome saves its
                # session; its renderers would just crash). A launcher wrapper
                # (sh, npm, bwrap...) also passes it to the top real programs below it.
                root = g["root"]
                targets = [[root.pid, root.start]]
                if self.is_wrapper(root):
                    member_pids = {m.pid for m in members}
                    for m in members:
                        if m is root or self.is_wrapper(m):
                            continue
                        par, top = fresh.get(m.ppid), True
                        while par is not None and par.pid in member_pids and par is not root:
                            if not self.is_wrapper(par):
                                top = False
                                break
                            par = fresh.get(par.ppid)
                        if top:
                            targets.append([m.pid, m.start])
            else:
                targets = [[m.pid, m.start] for m in members]
        else:
            # single processes (an opened row): only inside a group that may be ended
            wanted = set()
            for t in targets:
                try:
                    wanted.add(int(t[0]))
                except (TypeError, ValueError, IndexError):
                    pass
            for g in groups.values():
                if any(m.pid in wanted for m in g["members"]) and not self.describe(g, fresh)["killable"]:
                    locked.update(m.pid for m in g["members"])
        # children before parents: a dying parent can take or re-parent its children mid-loop
        def depth(t):
            d, pid, seen = 0, t[0], set()
            while pid > 1 and pid not in seen:
                seen.add(pid)
                q = self.procs.get(pid)
                if q is None:
                    break
                pid = q.ppid
                d += 1
            return d
        try:
            targets = sorted(((int(t[0]), int(t[1])) for t in targets), key=depth, reverse=True)
        except (TypeError, ValueError, IndexError):
            targets = []
        for pid, start in targets:
            try:
                p = self.read_proc(pid)
            except (OSError, ValueError, IndexError):
                res["gone"].append(pid)
                continue
            if p.start != start or self.dead(p):
                res["gone"].append(pid)           # another process has the pid now, or it already exited
                continue
            if pid in locked or self.untouchable(p, launchers) or (self.only and not self.tagged(p)):
                res["protected"].append(pid)
                continue
            if p.uid != MYUID:
                res["denied"].append(pid)
                continue
            if self.dry_run:
                log(f"[dry-run] would send SIG{sig_name} to {pid} ({p.comm})")
                res["sent"].append(pid)
                continue
            try:
                self.send(pid, start, sig)
                res["sent"].append(pid)
            except ProcessLookupError:
                res["gone"].append(pid)
            except PermissionError:
                res["denied"].append(pid)
            except OSError as e:
                res["failed"].append({"pid": pid, "error": str(e)})
        print(json.dumps(res, separators=(",", ":")), flush=True)


def main():
    interval = 2.0
    dry = False
    only = ""
    args = sys.argv[1:]
    while args:
        a = args.pop(0)
        if a == "--interval" and args:
            interval = max(0.5, float(args.pop(0)))
        elif a == "--dry-run":
            dry = True
        elif a == "--only" and args:
            only = args.pop(0)
        elif a == "--bench":
            # test aid: average cost of N samples
            n = int(args.pop(0)) if args else 10
            m = Monitor(dry)
            m.sample(emit=False)
            out = sys.stdout
            sys.stdout = open(os.devnull, "w")
            c0, w0 = time.process_time(), time.perf_counter()
            for _ in range(n):
                time.sleep(0.05)
                m.sample()
            c1, w1 = time.process_time(), time.perf_counter()
            sys.stdout = out
            print(f"{n} samples: cpu {(c1 - c0) / n * 1000:.1f} ms/sample, wall {((w1 - w0) / n - 0.05) * 1000:.1f} ms/sample")
            return
        elif a == "--once":
            # test aid: one sample (after the CPU baseline) and exit
            m = Monitor(dry)
            try:
                m.sample(emit=False)
            except Exception as e:
                log("baseline sample failed:", repr(e))
            time.sleep(0.4)
            m.sample()
            return
        elif a == "--top":
            # the RAM alarm: the groups and memory now (no CPU baseline, no sensors)
            m = Monitor(dry)
            m.light = True
            m.sample()
            return
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    signal.signal(signal.SIGPIPE, signal.SIG_DFL)
    m = Monitor(dry)
    m.only = only
    try:
        m.sample(emit=False)                  # baseline for the CPU and GPU deltas
    except Exception as e:
        log("baseline sample failed:", repr(e))
    next_at = time.monotonic() + 0.4
    last_at = time.monotonic()
    paused = False
    sel = selectors.DefaultSelector()
    os.set_blocking(0, False)
    sel.register(0, selectors.EVENT_READ)
    buf = b""
    while True:
        if os.getppid() != SHELL_PID:
            return                            # the shell died: never outlive it
        # Paused, only stdin wakes it: a request, or its end when the parent goes.
        timeout = None if paused else max(0.0, min(2.0, next_at - time.monotonic()))
        for _key, _ev in sel.select(timeout):
            try:
                chunk = os.read(0, 65536)
            except BlockingIOError:
                continue
            if not chunk:
                return                        # stdin closed: the panel closed
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                try:
                    req = json.loads(line)
                except ValueError:
                    continue
                op = req.get("op") if isinstance(req, dict) else None
                try:
                    if op == "signal":
                        m.signal(req)
                    elif op == "interval":
                        interval = max(0.5, float(req.get("value", interval)))
                        next_at = min(next_at, time.monotonic() + interval)
                    elif op == "sample":
                        next_at = time.monotonic()
                    elif op == "pause":
                        was, paused = paused, bool(req.get("value"))
                        if was and not paused:
                            m.sample(emit=False)  # the time paused is no part of the next reading
                            last_at = time.monotonic()
                            next_at = last_at + 0.4
                    elif op == "full":
                        # every group from the next sample on; soon when asked for (a search, the
                        # pointer resting on the list), at most once a second however often it flips
                        m.full = bool(req.get("value"))
                        if m.full:
                            next_at = min(next_at, max(time.monotonic(), last_at + 1.0))
                    elif op == "watch":
                        m.watch = {(int(t[0]), int(t[1])) for t in req.get("targets") or []}
                        m.watch_v = int(req.get("v", 0))
                except Exception as e:        # never die on one bad request
                    log("request failed:", repr(e))
        if not paused and time.monotonic() >= next_at:
            try:
                m.sample()
            except Exception as e:
                log("sample failed:", repr(e))
            last_at = time.monotonic()
            next_at = last_at + interval


if __name__ == "__main__":
    try:
        main()
    except (KeyboardInterrupt, BrokenPipeError):
        pass
