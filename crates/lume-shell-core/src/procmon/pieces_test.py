"""procmon.py on processes made up here, as a lume-comp session has them: run by procmon's tests."""
import importlib.util
import os
import sys

spec = importlib.util.spec_from_file_location("procmon", sys.argv[1])
pm = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pm)

SESSION, UI = "/user.slice/session-2.scope", "/user.slice/user@1000.service/lume.slice/lume-ui.slice/"
APPS = "/user.slice/user@1000.service/app.slice/"
# pid, parent, comm, unit, command line
TABLE = [
    (1, 0, "systemd", "/init.scope", "systemd"),
    (90, 1, "systemd", "/user.slice/user@1000.service/init.scope", "systemd --user"),
    (100, 1, "lume-comp", SESSION, "lume-comp"),
    (110, 100, "bash", SESSION, "bash /x/lume-session-inner"),
    (120, 110, "lume-bar", UI + "run-1.scope", "lume-bar"),
    (121, 120, "pactl", UI + "run-1.scope", "pactl subscribe"),
    (122, 120, "lume-settings", UI + "run-2.scope", "lume-settings"),
    (123, 120, "lume-monitor", UI + "run-3.scope", "lume-monitor"),
    (124, 122, "gjs", UI + "run-2.scope", "gjs x.js"),
    (130, 110, "bash", UI + "run-4.scope", "bash|-c|while :; do wait; done|_|setpriv|lume-desktop"),
    (131, 130, "lume-desktop", UI + "run-4.scope", "lume-desktop"),
    (132, 131, "lume-viewer", UI + "run-5.scope", "lume-viewer a.png"),
    (140, 1, "bash", UI + "run-6.scope", "bash /x/lume-lock-session --_supervise"),
    (141, 140, "python3", UI + "run-6.scope", "python3 - supervise"),
    (142, 141, "lume-lock", UI + "run-6.scope", "lume-lock"),
    (150, 1, "lume-lock-sessi", UI + "lume-lock.service", "/x/lume-lock-session"),
    (151, 1, "lume-polkit-age", APPS + "x.service", "/x/lume-polkit-agent"),
    (160, 100, "chrome", APPS + "app-chrome-160.scope", "/opt/google/chrome/chrome"),
    (161, 100, "bash", APPS + "app-x-161.scope", "bash /x/run.sh"),
    (162, 161, "game", APPS + "app-x-161.scope", "/x/game"),
    # a piece's helper, started by a program that is none
    (165, 90, "node", APPS + "chat.service", "node /x/chat.js"),
    (166, 165, "lume-dived", APPS + "chat.service", "lume-dived --mcp"),
    (170, 100, "kitty", APPS + "app-kitty-170.scope", "kitty"),
    (171, 170, "zsh", APPS + "app-kitty-170.scope", "zsh"),
    (172, 171, "claude", APPS + "app-kitty-170.scope", "claude"),
]
ENDS = {"lume-settings", "lume-monitor", "lume-viewer", "chrome", "game", "node", "kitty", "claude"}


class Fake(pm.Monitor):
    def __init__(self):
        self.compositor = -1

    def argv(self, p):
        return p.line.split("|") if "|" in p.line else p.line.split(" ")

    def cgroup(self, p):
        return p.where

    def pretty(self, p):
        return p.comm


class Proc:
    def __init__(self, pid, ppid, comm, where, line):
        self.__dict__.update(pid=pid, ppid=ppid, comm=comm, where=where, line=line, start=pid, root=None, kernel=False,
                             uid=0 if pid == 1 else pm.MYUID, threads=1, cpu=0, anon=0, swap=0, gpu=0, gpu_mem=0, gpu_vram=0)


os.environ.pop("HYPRLAND_INSTANCE_SIGNATURE", None)
pm.SHELL_PID = 9999
m = Fake()
procs = {row[0]: Proc(*row) for row in TABLE}
groups = {g["root"].pid: (g, m.describe(g, procs)) for g in m.group_all(procs).values()}
ends = {d["name"] for _, d in groups.values() if d["killable"]}
assert ends == ENDS, ends ^ ENDS
members = lambda pid: {p.pid for p in groups[pid][0]["members"]}
assert members(120) == {120, 121} and members(122) == {122, 124} and members(140) == {140, 141, 142}
# one process of a piece, asked for alone, is refused too
for pid in (120, 131, 142, 150, 151):
    assert m.untouchable(procs[pid], m.launchers), procs[pid].comm
# the bar's own sampler: what the bar opened may still be ended from the island
pm.SHELL_PID = 120
assert not m.describe(groups[120][0], procs)["killable"] and m.describe(groups[122][0], procs)["killable"]
print("ok")
