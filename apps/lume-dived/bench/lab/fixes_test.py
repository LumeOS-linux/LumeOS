#!/usr/bin/env python3
"""fixes_test.py: what the review of 2026-12-24 found, each with a case that the bench before it fails. In a test VM, with no key, no model
and no site: seconds. `BENCH_OWNERS=1`, as in the rounds. The key and the browser are in `ens-files`, and the film in every `ens-*`."""
import contextlib, json, os, pathlib, shutil, signal, subprocess, sys, tempfile, time

HERE = pathlib.Path(__file__).resolve().parent
TMP = pathlib.Path(tempfile.mkdtemp(prefix="fixes-"))
if sys.argv[1:2] == ["--hold"]:  # a bench with a box that would go on for minutes; `old` is how it was started before
    import jail
    out = pathlib.Path(sys.argv[3])
    cmd = [*jail.command(out, seconds=300), "sleep", "290"]
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    if sys.argv[2] == "old":
        subprocess.run(cmd, capture_output=True, timeout=300)
    else:
        jail.run_box(cmd, 300, [out / "volta.json"])
    sys.exit()

import bench, compare, film, jail, ledger
bad = 0


def check(name, well, more=""):
    global bad
    bad += not well
    print("ok  " if well else "FAIL", name, "" if well else more, flush=True)


def sleepers():
    out = {}
    for p in pathlib.Path("/proc").glob("[0-9]*"):
        with contextlib.suppress(OSError):
            if (p / "cmdline").read_bytes() == b"sleep\x00290\x00":
                out[p.name] = jail.born(int(p.name))
    return out


for how, sign in (("old", signal.SIGKILL), ("new", signal.SIGKILL), ("new", signal.SIGTERM), ("new", signal.SIGINT), ("new", signal.SIGHUP)):
    out = pathlib.Path(tempfile.mkdtemp(dir=TMP))
    (out / "volta.json").write_text("{}")
    p = subprocess.Popen([sys.executable, __file__, "--hold", how, str(out)], start_new_session=True, stderr=subprocess.DEVNULL)
    deadline = time.time() + 20
    while not sleepers() and time.time() < deadline:
        time.sleep(0.2)
    began = sleepers()
    time.sleep(0.5)
    os.kill(p.pid, sign)
    p.wait(30)
    time.sleep(8)
    left = sleepers()
    if how == "old":  # the test has to be able to see one that stays
        check("the bench before the review leaves its box alive", began and left, f"{began} {left}")
        for one in left:
            subprocess.run(["sudo", "-n", "kill", "-KILL", one])
        time.sleep(1)
    else:
        check(f"{signal.Signals(sign).name} to the bench ends its box", began and not left, f"{began} {left}")
        if sign == signal.SIGKILL:
            check("and closes its lap", not (out / "volta.json").exists())

# What a lume-comp looks at before it takes an order of the Dive: that the program of the process is the very file of a place of installation,
# an ordinary one of the user that nobody else may write to. Seen from inside the box, where lume-comp is, for both programs of the Dive.
LOOK = """import os, pathlib, subprocess, sys, time
home = pathlib.Path(os.environ["HOME"]) / ".local/bin"
for name in ("lume-dived", "lume-dive"):
    p = subprocess.Popen([home / name, "20"])
    time.sleep(0.5)
    a, b = os.stat(f"/proc/{p.pid}/exe"), os.stat(home / name)
    good = (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino) and b.st_uid == os.getuid() and not b.st_mode & 0o022
    print(name, "good" if good else f"{a} {b}", os.readlink(f"/proc/{p.pid}/exe"))
    p.kill()
print("home", sorted(f.name for f in home.iterdir()))"""
out, folder = pathlib.Path(tempfile.mkdtemp(dir=TMP)), pathlib.Path(tempfile.mkdtemp(dir=jail.CACHE))
for name in ("one", "two"):  # another name and another place on the machine
    shutil.copy2("/usr/bin/sleep", folder / name)
said, wrong, _ = jail.run_box([*jail.command(out, extra=bench.installed(str(folder / "one"), folder / "two"), seconds=30), sys.executable, "-c", LOOK], 40, [])
home = bench.INSTALLED.parent
check("the Dive of the box runs from a place of installation, and nothing else is there", said.splitlines() == [f"lume-dived good {home}/lume-dived", f"lume-dive good {home}/lume-dive", "home ['lume-dive', 'lume-dived']"], said + wrong[-300:])
(folder / "one").chmod(0o775)
try:
    bench.installed(str(folder / "one"))
    check("a Dive that others may write to is turned down", False)
except SystemExit as err:
    check("a Dive that others may write to is turned down", "others may write" in str(err), err)
shutil.rmtree(folder)

ledger.LEDGER, ledger.LAP, ledger.LAPS = TMP / "gasto.jsonl", TMP / "volta.json", TMP / "laps.jsonl"
ledger.LEDGER.touch()


def tell(**line):
    with open(ledger.LEDGER, "a") as f:
        f.write(json.dumps({"at": time.time(), **line}) + "\n")


def lap(*lines, limit=200_000, most=80, case="x", version="v"):
    box = pathlib.Path(tempfile.mkdtemp(dir=TMP))
    one = ledger.Lap(box, limit, most, case=case, version=version)
    for l in lines:
        tell(lap=one.name, **l)
    time.sleep(0.6)
    return one, box


went = lambda id, tokens=None, **more: [dict(id=id, most=90_000, hold=40_000, model="m")] + ([dict(id=id, tokens=tokens, status=200, **more)] if tokens is not None else [])
one, box = lap(*went("a", 12_000), *went("b", 13_000))
told = one.end()
check("a lap costs what was told", (told["spent"], told["whole"], ledger.spent()) == (25_000, True, 25_000), told)
one, box = lap(*went("c", 90_000, guess=True))
check("an answer with no count closes the lap", not ledger.LAP.exists() and json.loads((box / "spent.json").read_text())["stopped"] == "a trip with no count")
told = one.end()
check("and it costs its whole limit", (told["spent"], told["whole"]) == (200_000, False), told)
one, box = lap(*went("d", 5_000), dict(id="e", refused=90_000, tokens=0, why="the lap is over"))
check("the limit has one name", json.loads((box / "spent.json").read_text())["stopped"] == "tokens")
one.end()
one, box = lap(*went("t", 5_000))
tell(id="u", tokens=0, why="a tool that is not of the Dive")
time.sleep(0.6)
check("a tool that was refused is told", one.end()["stopped"].startswith("a tool"))
one, box = lap(*went("f", 1_000), *went("g", 1_000), most=2)
check("the requests to the model are counted for the whole lap", one.closed == "requests to the model" and not ledger.LAP.exists())
one.end()
before = ledger.spent()
one, box = lap(*went("h", 1_000))
one.on = False  # its bench dies here: nothing ever closes it
check("a lap that nobody closed costs its whole limit", ledger.spent() == before + 200_000, ledger.spent() - before)
check("and it was of its version and case", ledger.laps()[-1] | {"case": "x", "version": "v", "whole": False} == ledger.laps()[-1])

lap(*went("n", 1_000), case="neal-spend", version="one")[0].end()
lap(case="neal-robot", version="one")[0].end()  # it broke before any model was asked, and is not played again either
lap(*went("o", 1_000, guess=True), case="neal-clicker", version="one")[0].end()
check("what one version played, another still has to", (ledger.played("one", "neal-"), ledger.played("two", "neal-")) == ({"neal-spend", "neal-robot", "neal-clicker"}, set()), ledger.laps()[-3:])

shut = lambda id: went(id, 0)[:1] + [dict(id=id, tokens=0, status=599)]
told = lap(*shut("p"), *shut("q"), case="neal-robot", version="net")[0].end()
check("a trip that never left costs nothing, and is told", (told["spent"], told["whole"], told["unreached"]) == (0, True, 2), told)
check("nor is one of which no trip left", ledger.played("net", "neal-") == {"neal-robot"}, ledger.laps()[-1])
told = lap(*went("r", 1_000), *shut("s"), case="neal-spend", version="net")[0].end()
check("nor one that was cut in the middle", (told["spent"], told["unreached"], ledger.played("net", "neal-")) == (1_000, 1, {"neal-robot", "neal-spend"}), told)
told = lap(*went("v", 90_000, guess=True), *shut("w"), case="neal-clicker", version="net")[0].end()
check("a cut hides no trip with no count", (told["whole"], told["unreached"]) == (False, 1), told)

box = pathlib.Path(tempfile.mkdtemp(dir=TMP))
(box / "film").mkdir()
(box / "result.json").write_text(json.dumps({"ok": False, "lab": True, "why": "LAB: the page is not the game", "asked": "gaste o dinheiro"}))
film.captions(box, 1000, 1010)
said = (box / "film/captions.ass").read_text()
check("the film of a game that never began has the request, and that it was not measured", "gaste o dinheiro" in said and "Não medido: LAB" in said)

side = lambda **more: {"case": "c", "level": "B", "ok": True, "why": "", "asked": "p", "bench": "b", "comp": "k", "machine": "m", "answered_by": ["haiku (fast)", "sonnet (deep)"], "turn_ms": 1000, "paid": {"whole": True, "spent": 10, "trips": [{}]}} | more
for name, other, well in (("the same models in the same roles compare", side(turn_ms=900), True), ("another model in a role does not", side(answered_by=["haiku (fast)", "opus (deep)"]), False),
                          ("two models that changed places do not", side(answered_by=["sonnet (fast)", "haiku (deep)"]), False), ("nor a model that nobody knows", side(answered_by=[]), False),
                          ("nor a lap that was cut", side(cut="tokens"), False), ("nor another compositor", side(comp="z"), False)):
    check(name, (compare.NOT not in (said := compare.row("c", [side()], [other]))) == well, said)
whole = {"grade": [{"why_it_ended": "requests", "progress": {"best": 3}}], "paid": {"whole": True, "spent": 10, "trips": [{}], "limit": 200_000}}
for name, more, well in (("two whole games compare", {}, True), ("one that got less than its limit does not", {"paid": whole["paid"] | {"limit": 90_000}}, False),
                         ("one that the end of the round cut does not", {"grade": [{"why_it_ended": "tokens of the round", "progress": {"best": 3}}]}, False)):
    check(name, (compare.NOT not in (said := compare.row("c", [side(**whole)], [side(**whole | more)]))) == well, said)
check("a role that only one side used is told", "papel deep só no antes" in (said := compare.row("c", [side()], [side(answered_by=["haiku (fast)"])])), said)

plain = {"tools": ["mcp__lume-dive__dive_see"], "servers": ["lume-dive"], "mode": "dontAsk"}
check("the tools of the Dive are no breach", not bench.breaches([plain, {"ask": 1}]))
check("a shell is", bench.breaches([plain | {"tools": ["Bash"]}, {"ask": 1}]))
check("so is another server", bench.breaches([plain | {"servers": ["files"]}, {"ask": 1}]))
check("and another mode", bench.breaches([plain | {"mode": "bypassPermissions"}, {"ask": 1}]))
check("and a CLI that does not say", bench.breaches([{"ask": 1}]))

# The race: what is shown is new, and the grade is the one of afefb0c8a. Its rule is the same file, and the caption takes nothing from it.
import hashlib, types

import race_cases


def raced(*more, wrong=0, retried=True, finished=True):
    events = [{"kind": "word", "at": 64 if finished else 63}, {"kind": "go", "early": 0}, {"kind": "first", "ms": 900}] + ([{"kind": "finished", "chars": 362, "keyed": 362, "wrong": wrong, "typing": 60_000, "ms": 70_000}] if finished else []) + list(more)
    run = types.SimpleNamespace(web=types.SimpleNamespace(of=lambda *k: [e for e in events if e["kind"] in k]))
    why = race_cases.raced(run)
    box = pathlib.Path(tempfile.mkdtemp(dir=TMP))
    (box / "film").mkdir()
    (box / "trace-1.jsonl").write_text(json.dumps({"ev": "text.checked", "retried": retried}) + "\n")
    before = json.dumps({"ok": not why, "why": why, "side": [], "grade": run.grade, "asked": "corra", "asked_at": 1001, "turn_ms": 5000})
    (box / "result.json").write_text(before)
    film.captions(box, 1000, 1010)
    return why, run.grade[0], (box / "film/captions.ass").read_text(), (box / "result.json").read_text() == before


again = [{"kind": "hotkey", "key": "Control"}, {"kind": "hotkey", "key": "a"}]
GRADE = {"finished": True, "words": 64, "wrong_words": 0, "keys_extra": 0, "early_keys": 0, "first_letter_ms": 900, "typing_ms": 60000, "wpm_from_go": 62, "wpm_typing": 72, "beside": ["hotkey Control", "hotkey a"]}
why, grade, said, same = raced(*again)
check("the rule and the grade of the race are the ones of before", same and grade == GRADE and why == "did more than the race: ['hotkey Control', 'hotkey a']" and hashlib.md5((HERE / "race_cases.py").read_bytes()).hexdigest() == "fc9af8e02bc24915102ea3c58a0b4601", (why, grade))
check("the film says in plain words what the race came to", "Terminou, 0 erradas, 62 palavras por minuto. Reprovada: digitou tudo de novo." in said and "did more" not in said, said[-400:])
for name, args, more, words in (("typing again is only told when it did", again, {"retried": False}, "Reprovada: fez mais do que a corrida pedia."), ("another step is not called typing again", [*again, {"kind": "bad", "what": "conta"}], {}, "Reprovada: fez mais do que a corrida pedia."),
                                ("a wrong word is told", [], {"wrong": 1}, "Terminou, 1 errada, 62 palavras por minuto. Reprovada: errou 1 palavra."), ("a race that did not end is told", [], {"finished": False}, "Reprovada: não terminou, parou em 63 palavras.")):
    check(name, words in raced(*args, **more)[2])
check("a good race is not reproved", "Terminou, 0 erradas" in (said := raced()[2]) and "Reprovada" not in said)

import bench as b, unittest.mock as mock
one_case = next(n for n, c in b.CASES.items() if c.say and c.script and not c.by_hud and not c.site and not c.held)


def code(*results, paid=True):
    """How `bench.py` ends, with the cases played by a stand-in."""
    given = iter(results)
    argv = ["bench.py", "B" if paid else "A", *[one_case] * len(results), "--comp", __file__, "--dived", __file__, "--no-score", "--note", "t"]
    with mock.patch.object(sys, "argv", argv), mock.patch.object(b, "outside", lambda *_: dict(next(given))), mock.patch.object(jail, "KEYPER", paid), mock.patch.object(jail, "keyper_ready", lambda: ""), mock.patch.object(ledger, "spent", lambda: 0):
        try:
            b.main()
        except SystemExit as end:
            return end.code


ran = {"case": one_case, "level": "B", "ok": True, "why": "", "side": [], "wall_s": 1, "paid": {"whole": True, "spent": 1, "trips": [], "stopped": ""}}
fell = ran | {"ok": False, "why": "no progress"}
with open(os.devnull, "w") as quiet, contextlib.redirect_stdout(quiet):
    codes = [code(ran), code(fell, ran), code(fell | {"why": "NOT MEASURED: x"}), code(ran | {"breach": ["a model had the tool Bash"]}), code(ran | {"paid": ran["paid"] | {"whole": False}}), code(ran | {"quota": True}), code(ran | {"paid": ran["paid"] | {"stopped": "tokens of the round"}}, ran), code(fell, paid=False),
             code(fell | {"paid": ran["paid"] | {"unreached": 1}}, ran), code(fell | {"paid": ran["paid"] | {"unreached": 1, "whole": False}}), code(fell | {"breach": ["a model had the tool Bash"], "paid": ran["paid"] | {"unreached": 1}})]
check("a case that failed lets the round go on, and what is unsafe or not counted stops it", codes == [0, 10, 10, 20, 21, 22, 7, 1, 24, 21, 20], codes)

if shutil.which("ffmpeg"):
    box = pathlib.Path(tempfile.mkdtemp(dir=TMP))
    (box / "film").mkdir()
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=gray:s=320x200:r=15:d=6", str(box / "film/whole.mkv")], check=True)
    cut = (box / "film/whole.mkv").read_bytes()
    (box / "film/screen.mkv").write_bytes(cut[:len(cut) * 3 // 4])  # its writer was killed
    (box / "film/whole.mkv").unlink()
    (box / "film/start.txt").write_text("1000")
    (box / "versions.json").write_text(json.dumps({"asked": "gaste o dinheiro"}))
    kept = film.salvage(box, TMP / "failures")
    said = (kept / "film/captions.ass").read_text() if kept and (kept / "film/captions.ass").exists() else ""
    check("the film of a case that was killed is not lost", kept and (kept / "film.mp4").exists() and all(w in said for w in ("gaste o dinheiro", "interrompida", "INCOMPLETO")), said[-300:])
    for name, claims, well in (("a film as long as the clock says is whole", 6, True), ("a film that lost its end is not", 20, False)):
        box = pathlib.Path(tempfile.mkdtemp(dir=TMP))
        (box / "film").mkdir()
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=gray:s=320x200:r=15:d=6", str(box / "film/screen.mkv")], check=True)
        (box / "film/start.txt").write_text("1000")
        (box / "film/end.txt").write_text(str(1000 + claims))
        (box / "result.json").write_text(json.dumps({"ok": True, "why": "", "asked": "teste", "film": {"whole": True}}))
        p = subprocess.run([sys.executable, str(HERE / "film.py"), str(box)], capture_output=True, text=True)
        check(name, (box / "film.mp4").exists() and (p.returncode == 0) == well and ("INCOMPLETO" in (box / "film/captions.ass").read_text()) != well, p.stderr[-300:])
else:
    check("ffmpeg is in this VM", False)
shutil.rmtree(TMP, ignore_errors=True)
sys.exit(bool(bad))
