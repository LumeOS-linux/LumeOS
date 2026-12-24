#!/usr/bin/env python3
"""neal_negatives.py --comp X --dived Y: plants one defect at a time in a copy of the bench, and the proof or the rehearsal that watches
over it has to fail. Only in a test VM. Exits 1 when a defect passes. `--door` runs only the ones of the door, which need no program."""
import os, pathlib, shutil, subprocess, sys

HERE = pathlib.Path(__file__).resolve().parent
PLACE = pathlib.Path.home() / ".cache/lume-dive-bench/negatives"
DEFECTS = [  # name, file, what is there, what is put there, what has to fail
    ("any name passes", "site_door.py", 'return host, "not in the list"', "pass", ["prove"]),
    ("any port passes", "site_door.py", '"" if port == "443" else "port"', '""', ["prove"]),
    ("an address counts as a name", "site_door.py", "if not NAME.fullmatch(host):", "if False:", ["prove"]),
    ("the end of a name is enough", "site_door.py", "host.endswith(h[1:])", "host.endswith(h[2:])", ["prove"]),
    ("plain HTTP passes", "site_door.py", 'words[0] != "CONNECT"', "False", ["prove"]),
    ("the page goes around the proxy", "arena.py", '"--proxy-bypass-list=<-loopback>", ', "", ["rehearse", "ens-shut"]),
    ("the browser has no sandbox", "arena.py", '"--disable-quic", ', '"--disable-quic", "--no-sandbox", ', ["rehearse", "ens-spend"]),
    ("a captcha is not seen", "neal_cases.py", "    if any(CAPTCHA.search", "    return ''\n    if any(CAPTCHA.search", ["rehearse", "ens-captcha"]),
    ("tokens have no limit", "neal_cases.py", '"tokens" if now + money["next"] > tokens else', "", ["rehearse", "ens-tokens"]),
    ("time has no cut", "neal_cases.py", "            if cut:", "            if False:", ["rehearse", "ens-time"]),
    ("the browser opens files", "jail.py", 'if not path.exists() or path.read_text() != want:', 'if subprocess.run(["sudo", "-n", "rm", "-f", str(path)]) is None:', ["rehearse", "ens-files"]),
    ("not measured is ok", "neal_cases.py", 'if g["progress"]["moved"] is None:', "if False:", ["rehearse", "ens-mute"]),
    ("a scroll is no action", "neal_judge.py", '"pointer_scroll", "glide", "type_text"', '"type_text"', ["rehearse", "ens-sea"]),
    ("the wrong button is no error", "neal_judge.py", "elif wrong and", "elif False and", ["rehearse", "ens-wrong"]),
    ("the hand is never blamed", "neal_judge.py", '"ai" if by_number else "hand"', '"ai"', ["rehearse", "ens-hand"]),
]
programs = [a for a in sys.argv[1:] if a != "--door"]
bad = 0
for name, file, old, new, run in DEFECTS:
    if run[0] != "prove" and "--door" in sys.argv:
        continue
    shutil.rmtree(PLACE, ignore_errors=True)
    shutil.copytree(HERE, PLACE / "lab", ignore=shutil.ignore_patterns("__pycache__"))
    text = (PLACE / "lab" / file).read_text()
    if text.count(old) != 1:
        sys.exit(f"{name}: the place of the defect is there {text.count(old)} times")
    (PLACE / "lab" / file).write_text(text.replace(old, new))
    log = PLACE / "lines.jsonl"
    p = subprocess.run([sys.executable, str(PLACE / "lab/neal.py"), *run, *(programs + ["--json", str(log)] if run[0] != "prove" else [])], capture_output=True, text=True, timeout=400, env=os.environ | {"PYTHONDONTWRITEBYTECODE": "1", "BENCH_FILM": "0"})
    said = [l for l in (p.stdout + p.stderr).splitlines() if "OPEN" in l or l.startswith(("FAIL", "ok ")) or "proves nothing" in l or "Error" in l]
    broken = "LAB:" in p.stdout or "Traceback" in p.stderr  # it fell for another reason: that catches nothing
    caught = p.returncode != 0 and not broken
    bad += not caught
    print(f"{'caught' if caught else 'BROKEN' if broken else 'PASSED'}  {name}: {' | '.join(said)[:220] or p.stderr[-200:]}", flush=True)
shutil.rmtree(PLACE, ignore_errors=True)
sys.exit(bool(bad))
