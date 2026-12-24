#!/usr/bin/env python3
"""The one recorder of the bench, for any case, and the film with its caption.

    BENCH_FILM=1 bench.py ...        records the screen from before the request to after the end. The result does not depend on it.
    BENCH_FILM=apart bench.py ...    the same, and the caption says that this is a lap apart, and not the one that was measured
    BENCH_FILM_NOTE="..."            a line of its own in the caption, all along: what whoever watches has to know (120 letters)
    film.py --salvage                takes the films out of the cases that were killed in the middle
    film.py <kept folder> [out.mp4]  puts the caption on: the request, the versions, the clock, the end, and whether it failed

It looks at the outer desktop (sway), so lume-comp draws nothing more for it; the encoder still shares the processor (`film_weight.py`
says what that costs). Real speed, no cut: all there is goes in the film, also when the case failed or never began. With no
wf-recorder, pictures of grim take its place, each shown for as long as it lasted."""
import json, os, pathlib, signal, subprocess, sys, threading, time

import judgement

MODE = os.environ.get("BENCH_FILM", "0")
MOST = 400_000_000  # bytes: it is in memory until the case ends


class Recorder:
    def __init__(self, here, box):
        import shutil
        self.folder, self.p, self.on = pathlib.Path(box) / "film", None, True
        self.folder.mkdir(exist_ok=True)
        self.env = here.env | {"WAYLAND_DISPLAY": here.env["OUTER"], "LD_LIBRARY_PATH": f"{here.sway_lib}"}
        self.how, self.cut = "pictures", False
        if shutil.which("wf-recorder"):
            out = self.folder / "screen.mkv"
            self.p = subprocess.Popen(["nice", "-n19", "wf-recorder", "-y", "-D", "-r", "15", "-c", "libx264", "-p", "preset=ultrafast", "-p", "crf=28", "-x", "yuv420p", "-f", str(out)],
                                      env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=open(self.folder / "recorder.log", "wb"))
            deadline = time.time() + 4
            while time.time() < deadline and self.p.poll() is None and not (out.exists() and out.stat().st_size):
                time.sleep(0.02)
            if self.p.poll() is None and out.exists():
                self.how = "wf-recorder"
            else:
                self.p.kill()
                self.p.wait()
                self.p = None
                out.unlink(missing_ok=True)
        (self.folder / "start.txt").write_text(str(time.time()))
        threading.Thread(target=self.watch if self.p else self.pictures, daemon=True).start()

    def watch(self):
        while self.on and self.p.poll() is None:
            if (self.folder / "screen.mkv").stat().st_size > MOST:
                self.cut = True
                self.p.send_signal(signal.SIGINT)
            time.sleep(1)

    def pictures(self):
        size = 0
        while self.on and not self.cut:
            at = time.time()
            shot = self.folder / f"{at:.3f}.jpg"
            try:
                subprocess.run(["nice", "-n19", "grim", "-t", "jpeg", "-q", "60", str(shot)], env=self.env, timeout=8, capture_output=True)
                size += shot.stat().st_size
            except (OSError, subprocess.TimeoutExpired):
                pass
            self.cut = size > MOST
            time.sleep(max(0, at + 0.2 - time.time()))

    def stop(self):
        """What the line of the result says of the film."""
        time.sleep(2.5)  # the end stays on the screen long enough to be read
        died = bool(self.p and self.p.poll() is not None and not self.cut)
        self.on = False
        (self.folder / "end.txt").write_text(str(time.time()))
        if self.p and self.p.poll() is None:
            self.p.send_signal(signal.SIGINT)
            try:
                self.p.wait(10)
            except subprocess.TimeoutExpired:
                self.p.kill()
        time.sleep(0.3)
        size = sum(f.stat().st_size for f in self.folder.iterdir() if f.suffix in (".mkv", ".jpg"))
        return {"how": self.how, "bytes": size, "whole": bool(size and not died and not self.cut), "apart": MODE == "apart"}


def salvage(box, failures):
    """Of a case that was killed in the middle: takes out what was filmed, with what is known of it, and puts the caption on."""
    import shutil
    box = pathlib.Path(box)
    if not any((box / "film").glob("*.[mj][kp][vg]")):
        return None
    kept = pathlib.Path(failures) / f"{time.strftime('%m%d-%H%M%S')}-killed-{box.name}"
    kept.mkdir(parents=True)
    for f in box.iterdir():
        if f.is_file():
            shutil.copy(f, kept)
    shutil.copytree(box / "film", kept / "film")
    asked = json.loads((box / "versions.json").read_text()).get("asked", "") if (box / "versions.json").exists() else ""
    (kept / "result.json").write_text(json.dumps({"ok": False, "why": "a volta foi interrompida no meio", "asked": asked, "judgement": judgement.INVALID, "film": {"whole": False}}))
    subprocess.run([sys.executable, str(pathlib.Path(__file__).resolve()), str(kept)], capture_output=True, timeout=600)
    shutil.rmtree(box, ignore_errors=True)
    return kept


KIND = {"ai": "erro da IA", "hand": "erro da mão", "question": "pergunta à toa", "see": "a conferir no vídeo"}
LIMITS = {"time": "10 minutos", "tokens": "tokens", "requests": "pedidos", "tokens of the round": "tokens da rodada", "requests to the model": "idas ao modelo"}


def race_told(box, r):
    """The end of a typing race in plain words, out of the grade it already has: nothing is judged here. Nothing, when it is no race or
    ended in some other way."""
    g, why = (r["grade"][0] if isinstance(r.get("grade"), list) and r["grade"] else {}), r.get("why") or ""
    if not isinstance(g, dict) or "wrong_words" not in g or not (r.get("ok") or why.startswith(("did more than the race", "did not finish")) or why.endswith(" wrong words")):
        return ""
    if not g["finished"]:
        return f"Reprovada: não terminou, parou em {g['words']} palavras."
    wrong = g["wrong_words"]
    told = f"Terminou, {wrong} {'errada' if wrong == 1 else 'erradas'}, {g['wpm_from_go']} palavras por minuto."
    if not g["beside"]:
        return told + (f" Reprovada: errou {wrong} {'palavra' if wrong == 1 else 'palavras'}." if wrong else "")
    # The keys alone do not tell why. The trace does: it read the field, did not find its text, and typed again.
    lines = [json.loads(l) for f in box.glob("trace-*.jsonl") for l in open(f) if l.endswith("\n")]
    if set(g["beside"]) == {"hotkey Control", "hotkey a"} and any(e.get("ev") == "text.checked" and e.get("retried") for e in lines):
        return told + " Reprovada: digitou tudo de novo."
    return told + " Reprovada: fez mais do que a corrida pedia."


def captions(box, began, end, short=""):
    read = lambda name: json.loads((box / name).read_text()) if (box / name).exists() else {}
    r, g, v = read("result.json"), read("game.json"), read("versions.json")
    clock = lambda s: f"{int(s // 3600)}:{int(s // 60) % 60:02d}:{s % 60:05.2f}"
    clean = lambda s: str(s).replace("\\", "/").replace("{", "(").replace("}", ")").replace("\n", " ")
    line = lambda a, b, style, text: f"Dialogue: {clock(max(a - began, 0))},{clock(max(b - began, 0.01))},{style},{clean(text)}\n"
    film = r.get("film") or {}
    head = "  |  ".join(filter(None, [f"neal.fun, {g['game']}" if g else v.get("case", ""), "ENSAIO: página local, não é o neal.fun" if v.get("site") == "local" else "", f"Lume Dive {v.get('dived', '?')}", f"compositor {v.get('comp', '?')}",
                                      "IA de verdade" if v.get("brain") == "model" else "cérebro de ROTEIRO, não é a IA" if v.get("brain") == "script" else "IA de MENTIRA (ensaio)",
                                      "volta à parte, só para o vídeo" if film.get("apart") else f"com gravação ligada, peso {'de ' + v['weight'] if v.get('weight') else 'não medido'}", short or ("VÍDEO INCOMPLETO" if film and not film["whole"] else "")]))
    over = judgement.said(r)  # what has no proof is never told as done
    if g and r.get("why", "").startswith("NOT MEASURED"):
        over = "Não medido: a página não disse até onde ele chegou"
    elif g and r.get("ok"):
        far = g["progress"]
        over += (f" (de {far['start']:g} a {far['best']:g})" if None not in (far["start"], far["best"]) else "") + ". Parou no limite de " + LIMITS.get(g["why_it_ended"].split(":")[0], g["why_it_ended"])
    if race := race_told(box, r):
        over = race if not r.get("ok") else ("Feito, e a página confirma: " if r.get("judgement") == judgement.DONE else "Não julgado: ") + race
    if r.get("asked") and not r.get("asked_at"):  # it never got to the request
        r |= {"asked_at": began, "total_ms": 0, "reply": "(não se sabe: a volta não chegou ao fim)" if "interrompida" in r.get("why", "") else "(o pedido não chegou a ser feito)"}
    turns = g.get("turns") or ([{"n": 1, "say": r["asked"], "at": r["asked_at"], "until": r["asked_at"] + (r.get("turn_ms") or r.get("total_ms") or 0) / 1000, "reply": r.get("reply") or "", "tokens": max(sum((r.get("tokens") or {}).values()), r.get("spent") or 0)}] if r.get("asked_at") else [])
    said = "[Script Info]\nPlayResX: 1600\nPlayResY: 1160\nWrapStyle: 0\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, Alignment, MarginL, MarginR, MarginV\n"
    said += "Style: head,DejaVu Sans,16,&H00C0C0C0,7,14,14,98\nStyle: turn,DejaVu Sans,28,&H00FFFFFF,7,14,130,8\nStyle: clock,DejaVu Sans Mono,26,&H0000FFFF,9,14,14,8\nStyle: err,DejaVu Sans,20,&H008080FF,7,14,14,50\nStyle: note,DejaVu Sans,22,&H0000A5FF,7,14,14,124\nStyle: over,DejaVu Sans,24,&H0000FFFF,7,14,14,48\n"
    said += "[Events]\nFormat: Start, End, Style, Text\n" + line(began, end, "head", head)
    if v.get("note"):
        said += line(began, end, "note", v["note"])
    for i, t in enumerate(turns):
        after = turns[i + 1]["at"] if i + 1 < len(turns) else end
        said += line(t["at"] if i else began, after, "turn", ("Pedido" if len(turns) == 1 else f"Pedido {t['n']}") + f": «{t['say']}»")
        said += line(t["until"], after if i + 1 < len(turns) else t["until"], "over", f"Resposta: {t['reply'][:110]}  |  {t['tokens']} tokens")
    said += line(turns[-1]["until"] if turns else began, end, "over", over[:170])
    for s in range(int(end - began) + 1):
        said += line(began + s, began + s + 1, "clock", f"{int(s // 60)}:{s % 60:02d}")
    for f in g.get("findings", []):
        t = g["began"] + f["s"]
        said += line(t, t + 3, "err", f"{KIND[f['kind']]}: {f.get('aimed') or ''} {'→ ' + f['hit'] if f.get('hit') else ''}")
    (box / "film/captions.ass").write_text(said)


def main():
    if sys.argv[1:2] == ["--salvage"]:  # after a kill, with no case running and before anything is cleaned
        import tempfile
        for box in sorted(pathlib.Path(tempfile.gettempdir()).glob("dive-bench-*")):
            print(salvage(box, pathlib.Path.home() / ".cache/lume-dive-bench/failures") or f"{box}: nothing was filmed")
        return
    words = [a for a in sys.argv[1:] if not a.startswith("--")]
    if not words:
        sys.exit(__doc__)
    box = pathlib.Path(words[0]).resolve()
    out = pathlib.Path(words[1]).resolve() if len(words) > 1 else box / "film.mp4"
    folder = box / "film"
    shots = sorted(folder.glob("*.jpg"), key=lambda p: float(p.stem))
    if (folder / "screen.mkv").exists():
        began = float((folder / "start.txt").read_text())
        long = float(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=pts_time", "-of", "csv=p=0", "screen.mkv"], cwd=folder, capture_output=True, text=True, check=True).stdout.split()[-1].strip(","))
        end, source = began + long, ["-i", "screen.mkv"]
    elif len(shots) > 1:
        at = [float(p.stem) for p in shots]
        began, end = at[0], at[-1]
        (folder / "list.txt").write_text("".join(f"file '{p.name}'\nduration {b - a:.3f}\n" for p, a, b in zip(shots, at, at[1:])) + f"file '{shots[-1].name}'\n")
        source = ["-f", "concat", "-safe", "0", "-i", "list.txt"]
    else:
        sys.exit("nothing was recorded")
    # The clock of the machine against the one of the film: pictures that are missing in the middle or at the end show here.
    ran = float((folder / "end.txt").read_text()) - (float((folder / "start.txt").read_text())) if (folder / "end.txt").exists() else 0
    off = abs(ran - (end - began))
    short = "" if ran and off <= max(2, ran * 0.03) else f"VÍDEO INCOMPLETO: {end - began:.0f} s de {ran:.0f} s" if ran else "VÍDEO INCOMPLETO: a gravação foi interrompida"
    captions(box, began, end, short)
    # The strip with the words is above the screen and covers none of it.
    subprocess.run(["nice", "-n19", "ffmpeg", "-y", "-v", "error", *source, "-vf", "scale=1600:1000:force_original_aspect_ratio=decrease,pad=1600:1160:(ow-iw)/2:160:color=0x202020,ass=captions.ass,fps=15",
                    "-c:v", "libx264", "-preset", "veryfast", "-crf", "24", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(out)], cwd=folder, check=True)
    print(out, f"{end - began:.0f} s", short)
    if short:
        sys.exit(short)


if __name__ == "__main__":
    main()
