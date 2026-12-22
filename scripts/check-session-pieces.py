#!/usr/bin/env python3
"""Whether the pieces of the session are the same here (procmon.py SESSION_PIECES, what the Monitor
does not end) and in lume-comp (PIECES of src/lume/app_scope.rs, what gets no scope of its own).

    scripts/check-session-pieces.py [lume-comp's folder]

Without one, $LUME_COMP_SRC or the lume-comp beside this repository. Fails when they part, and when
there is no lume-comp to look at."""
import os
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
# lume-comp's that end like any program, and why
NOT_PIECES = {
    "lume-comp",                                    # the session's is known by its place in the tree
    "loginctl", "systemctl", "systemd-run",         # commands: they choose a unit by themselves
    "uwsm", "uwsm-app",
}
# ours that lume-comp never starts
OURS = {"(sd-pam)"}


def comp_folder():
    if len(sys.argv) > 1:
        return Path(sys.argv[1])
    if os.environ.get("LUME_COMP_SRC"):
        return Path(os.environ["LUME_COMP_SRC"])
    # a worktree's repository is where its git folder is
    git = subprocess.run(["git", "-C", str(HERE), "rev-parse", "--path-format=absolute", "--git-common-dir"],
                         capture_output=True, text=True).stdout.strip()
    return Path(git).parent.parent / "lume-comp" if git else HERE.parent.parent / "lume-comp"


def main():
    ours = re.search(r'SESSION_PIECES = set\("""(.*?)"""', (HERE / "procmon.py").read_text(), re.S)
    source = comp_folder() / "src/lume/app_scope.rs"
    if not source.is_file():
        sys.exit(f"no lume-comp at {source}")
    theirs = re.search(r"const PIECES: &\[&str\] = &\[(.*?)\];", source.read_text(), re.S)
    if not ours or not theirs:
        sys.exit("one of the lists is not where it was")
    ours = set(ours[1].split())
    theirs = set(re.findall(r'"([^"]+)"', theirs[1]))
    missing, extra = theirs - NOT_PIECES - ours, ours - OURS - theirs
    for name in sorted(missing):
        print(f"{name}: in lume-comp's PIECES, not in procmon.py's: the Monitor would end it")
    for name in sorted(extra):
        print(f"{name}: in procmon.py's SESSION_PIECES, not in lume-comp's")
    if missing or extra:
        sys.exit(1)
    print(f"{len(ours)} pieces, the same in both")


if __name__ == "__main__":
    main()
