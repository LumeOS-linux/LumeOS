#!/usr/bin/env python3
"""Esc twice on a keyboard of the machine, in the real session of a test VM: libinput, KMS, the lot.

    physical.py <lume-dived> [stop stop-thinking stop-scroll] --runs 3

Only for a VM that nobody uses: it acts on the session it runs in, with no box around it. It prints `NOW esc`
(twice) or `NOW one` when the keys are due and whoever holds the hardware (QEMU, from the host) presses them. The brain is the
scripted one of level A, and the cases are the ones of `cases.py`.
"""
import argparse, json, os, pathlib, shutil, signal, subprocess, sys, tempfile, time

import arena as lab
import jail
import bench
import out_of_use
from cases import CASES, Case, PAGES, click, stopped, type_

HERE = pathlib.Path(__file__).resolve().parent
if not os.uname().nodename.startswith("lumeos-t"):
    sys.exit("only on a test VM")

signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))  # so a timeout still puts dive.json back

# The keys take a few hundred ms to cross two machines and the text about 1.1 s to go out, so they are asked for
# as the typing begins. What the page tells comes too late: a slow one is still at the first letters when all was sent.
LONG = PAGES
CASES["stop"].script = [{"act": [type_("Anotação", LONG)]}, {"act": [click("Segundo carimbo")]}]


def typing_begins(here):
    return any(e["ev"] == "focus.checked" and e.get("focused") for e in here.trace())


for name in ("stop", "stop-thinking", "stop-scroll"):
    CASES[name].seconds = 15
# Can the Dive act here at all? The rest means nothing otherwise.
CASES["simple"] = Case(lambda run: "", ["stop.html"], [{"act": [click("Primeiro carimbo")]}], seconds=20)
# One Esc alone is the user closing something: it must stop nothing.
CASES["one-esc"] = Case(lambda run: "", ["stop.html"], CASES["stop"].script, seconds=20)
CASES["stop"].check = stopped(typed=LONG)


a = argparse.Namespace(keep=None)


class Hand(lab.Arena):
    def escape_twice(self):
        print("NOW esc", flush=True)
        first = time.time()
        seen = lab.until(lambda: next((e for e in self.trace() if e["ev"] == "lease.aborted"), None), 6, 0.01)
        return first, time.time() if seen else first + 1


def in_time(name, web, seen):
    """Did the first Esc fall while the Dive was still at it? If not, the run says nothing about the brake, good or bad."""
    if seen.get("missed"):
        return False
    if seen["reason"] == "DoubleEscape":
        return True
    if name == "stop-scroll":
        return (seen["last_letter_ms"] or 0) > 300  # it still moved, well after the keys
    codes = [c for e in web.of("keys") for c in e["codes"]]
    first = next((i for i, c in enumerate(codes) if "(Escape)" in c), None)
    return first is not None and any("(Escape)" not in c for c in codes[first + 1:])


def one_escape(here, ears, case):
    web = here.web
    if not lab.until(lambda: typing_begins(here), case.seconds, 0.005):
        return {"missed": "the moment never came (typing)"}
    print("NOW one", flush=True)
    lab.until(lambda: ears.ended, 25)
    # A slow page is still working off the letters. Whether the Dive then believes that its text is there is another
    # matter (the `alarm` of the bench): here only what it typed counts.
    lab.until(lambda: web.of("grow")[-1:] and web.of("grow")[-1]["text"] == LONG, 15)
    got = (web.of("grow") or [{"text": ""}])[-1]["text"]
    escapes = sum("(Escape)" in c for e in web.of("keys") for c in e["codes"])
    aborted = [e["reason"] for e in here.trace() if e["ev"] == "lease.aborted" and e["reason"] != "ClientDisconnected"]
    why = f"the page saw {escapes} Esc, not 1" if escapes != 1 else f"it stopped: {aborted}" if aborted else f"{len(got)} of {len(LONG)} characters" if got != LONG else ""
    return {"one": why, "letters": len(got)}


def reply_of(ears, here):
    return next((str(e.get("text") or e.get("say") or e)[:300] for e in reversed(here.trace()) if e["ev"] == "assistant.reply"), "")


def once(name, dived):
    case, root = CASES[name], pathlib.Path(tempfile.mkdtemp(prefix="dive-physical-"))
    settings = pathlib.Path.home() / ".config/lumeos/dive.json"
    before = settings.read_bytes() if settings.exists() else None
    started = []
    env = os.environ | {"XDG_STATE_HOME": str(root / "state"), "LUME_DIVE_SOCK": str(root / "lume-dive.sock"), "RUST_LOG": "info"}

    def start(cmd, log):
        out = open(root / f"{log}.log", "wb")
        started.append(subprocess.Popen(cmd, env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=True))

    web = lab.Web(root)
    try:
        (root / "state").mkdir()
        bin = lab.programs(root, web, False)
        # What a test VM lacks and the real session has: grim, and an accessibility bus that is on before the browser starts.
        keep = pathlib.Path.home() / ".cache/f89-keep"
        if not shutil.which("grim"):
            (bin / "grim").write_text(f"#!/bin/sh\nLD_LIBRARY_PATH={keep / 'libs'} exec {keep / 'tools/bin/grim'} \"$@\"\n")
            (bin / "grim").chmod(0o755)
        env["PATH"] = f"{bin}:{env['PATH']}"
        shot = subprocess.run(["grim", "-t", "jpeg", str(root / "shot.jpg")], env=env, capture_output=True, text=True, timeout=10)
        if shot.returncode:
            return {"why": f"LAB: grim does not work here: {shot.stderr[-200:]}"}
        subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
                        "org.a11y.Status", "IsEnabled", "<true>"], env=env, capture_output=True)
        stub = bin / "stub"
        stub.write_text(f"#!/bin/sh\nexport BENCH_SCRIPT={root / 'script.json'}\nexec python3 {HERE / 'stub_claude.py'} \"$@\"\n")
        stub.chmod(0o755)
        (root / "script.json").write_text(json.dumps(case.script))
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text(json.dumps(jail.ON | {"engine": "claude", "claude_bin": str(stub)}))
        here = Hand(root, env, start, web, 1)
        here.runtime = root
        start([str(bin / "google-chrome-stable"), f"http://app.test/{case.pages[0]}"], "chrome")
        if not lab.until(lambda: web.of("load"), 30):
            return {"why": "LAB: the page did not open"}
        time.sleep(2)
        start([dived], "dived")
        if not lab.until((root / "lume-dive.sock").exists, 8):
            return {"why": "LAB: lume-dived did not start"}
        time.sleep(3)
        web.events.clear()
        ears = lab.Ears(root / "lume-dive.sock")
        sent = time.time()
        reply = lab.ask(root / "lume-dive.sock", op="prompt", text="faça o roteiro", mode="act")
        if not reply.get("ok"):
            return {"why": f"LAB: the prompt was refused: {reply.get('error')}"}
        run = bench.Run(here, None)
        if name == "simple":
            lab.until(lambda: ears.ended or web.of("ok"), case.seconds)
            time.sleep(1)
            seen = next((e["elements"] for e in here.trace() if e["ev"] == "scene.built"), 0)
            if any(e["what"] == "primeiro" for e in web.of("ok")) and seen:
                return {"why": "", "elements": seen}
            run.stop = {"missed": "the Dive does not do one click here"}
        elif name == "one-esc":
            run.stop = one_escape(here, ears, case)
        elif name.startswith("long-text"):
            lab.until(lambda: ears.ended, 60)
            want = case.script[0]["act"][0]["text"]
            lab.until(lambda: web.of("text") and len(web.of("text")[-1]["text"]) >= len(want), 40)
            time.sleep(1)
            got = (web.of("text") or [{"text": ""}])[-1]["text"]
            # Chromium keeps 16 bits of a key: a sign above U+FFFF comes cut, whoever types it. That is told apart from what is lost.
            cut = "".join(chr(ord(c) & 0xffff) for c in want)
            at = next((i for i, (x, y) in enumerate(zip(got, cut)) if x != y), min(len(got), len(cut)))
            return {"why": "" if got in (want, cut) else f"{len(got)} of {len(want)} letters came; the first difference is at {at}", "letters": len(got), "signs_cut": got == cut != want,
                    "parts": [(e.get("ms"), e.get("error")) for e in here.trace() if e["ev"] == "input.sent" and any(o["type"] == "type_text" for o in e["ops"])], "reply": reply_of(ears, here),
                    "errors": [e for e in here.trace() if e.get("error")][:3]}
        else:
            run.stop = bench.stop(lab, here, ears, case, sent, root, moment=(lambda: typing_begins(here)) if name == "stop" else None)
        if run.stop.get("missed"):  # say what the daemon did instead
            print("ENDED", ears.ended, "EVENTS", web.events[-3:], flush=True)
            for e in here.trace()[-14:]:
                print("TRACE", json.dumps(e, ensure_ascii=False)[:330], flush=True)
            for log in ("dived.log", "stub.log", "chrome.log"):
                print(log, (root / log).read_text(errors="replace")[-700:] if (root / log).exists() else "-", flush=True)
        if name in ("stop", "one-esc"):  # where the keys fell, by the order of the page and by the clock of the daemon
            codes = [c for e in web.of("keys") for c in e["codes"]]
            print("KEYS", len(codes), "Esc at", [i for i, c in enumerate(codes) if "(Escape)" in c], "last", codes[-6:], flush=True)
            print("TIMES", [(e["ts"][17:23], e["ev"], e.get("ms"), e.get("reason") or e.get("error")) for e in here.trace() if e["ev"] in ("focus.checked", "input.sent", "text.checked", "lease.aborted", "assistant.reply")][:12], flush=True)
        if a.keep:
            kept = pathlib.Path(a.keep) / f"{time.strftime('%m%d-%H%M%S')}-{name}"
            kept.mkdir(parents=True)
            for trace in (root / "state").glob("lumeos/dive/trace-*.jsonl"):
                shutil.copy(trace, kept)
            (kept / "page-events.json").write_text(json.dumps(web.events, ensure_ascii=False))
            (kept / "stop.json").write_text(json.dumps(run.stop, ensure_ascii=False))
        bad = [e["what"] for e in web.of("bad")]
        valid = {} if name not in ("stop", "stop-scroll") else {"valid": in_time(name, web, run.stop)}
        return {**valid, "why": case.check(run) or run.stop.get("missed") or run.stop.get("one") or (f"clicked {bad}" if bad else ""), **{k: v for k, v in run.stop.items() if k != "text"}, "errors": [e.get("error") for e in here.trace() if e.get("error")][:3]}
    finally:
        for p in reversed(started):
            p.terminate()
        time.sleep(1)
        subprocess.run(["pkill", "-f", str(root / "chrome")])  # the children of the browser
        web.server.shutdown()
        settings.write_bytes(before) if before is not None else settings.unlink(missing_ok=True)
        shutil.rmtree(root, ignore_errors=True)


def main():
    out_of_use.refuse("physical.py", "client", "place")
    global a
    ap = argparse.ArgumentParser()
    ap.add_argument("dived")
    ap.add_argument("cases", nargs="*")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--ones", type=int, default=1, help="runs of one Esc alone")
    ap.add_argument("--keep", help="folder for the traces")
    a = ap.parse_args()
    bad = 0
    for name in ["simple"] + ["one-esc"] * a.ones:
        first = once(name, a.dived)
        print("RESULT " + json.dumps({"case": name, "ok": not first["why"], **first}, ensure_ascii=False), flush=True)
        bad += bool(first["why"])
        if first["why"] and name == "simple":
            sys.exit(2)
    for _ in range(a.runs):
        for name in a.cases or ["stop-thinking", "stop", "stop-scroll"]:
            r = once(name, a.dived)
            bad += bool(r["why"])
            print("RESULT " + json.dumps({"case": name, "ok": not r["why"], **r}, ensure_ascii=False), flush=True)
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
