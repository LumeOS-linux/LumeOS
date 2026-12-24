#!/usr/bin/env python3
"""neal_film.py <kept folder of a game> [out.mp4]: joins the pictures of a game in a film, in the time they were taken, with a caption:
the game, the versions of the Dive and of the compositor, the request, the tokens, the clock, and each error as it was judged.
Needs ffmpeg with libass. `--only-captions` writes list.txt and captions.ass beside the pictures and stops."""
import json, pathlib, subprocess, sys

KIND = {"ai": "erro da IA", "hand": "erro da mão", "question": "pergunta à toa", "see": "a conferir no vídeo"}
words = [a for a in sys.argv[1:] if not a.startswith("--")]
box = pathlib.Path(words[0]).resolve()
out = pathlib.Path(words[1]).resolve() if len(words) > 1 else box / "film.mp4"
g, v = json.loads((box / "game.json").read_text()), json.loads((box / "versions.json").read_text())
shots = sorted((box / "film").glob("*.jpg"), key=lambda p: float(p.stem))
if len(shots) < 2:
    sys.exit("there are no pictures")
at = [float(p.stem) for p in shots]
began, end = at[0], at[-1] + 2
clock = lambda s: f"{int(s // 3600)}:{int(s // 60) % 60:02d}:{s % 60:05.2f}"
clean = lambda s: str(s).replace("\\", "/").replace("{", "(").replace("}", ")").replace("\n", " ")
line = lambda a, b, style, text: f"Dialogue: {clock(max(a - began, 0))},{clock(max(b - began, 0))},{style},{clean(text)}\n"
head = f"neal.fun, {g['game']}{' (ENSAIO: página local)' if g['mode'] == 'local' else ''}  |  Lume Dive {v['dived']}  |  compositor {v['comp']}  |  {'IA de verdade' if v['brain'] == 'model' else 'cérebro de ROTEIRO, não é a IA'}"
said = "[Script Info]\nPlayResX: 1600\nPlayResY: 1100\nWrapStyle: 0\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, Alignment, MarginL, MarginR, MarginV\n"
said += "Style: head,DejaVu Sans,17,&H00FFFFFF,7,14,14,6\nStyle: turn,DejaVu Sans,20,&H0000FFFF,7,14,240,30\nStyle: clock,DejaVu Sans Mono,20,&H0000FFFF,9,14,14,30\nStyle: err,DejaVu Sans,20,&H008080FF,7,14,14,60\n"
said += "[Events]\nFormat: Start, End, Style, Text\n" + line(began, end, "head", head)
total = 0
for i, t in enumerate(g["turns"]):
    until = g["turns"][i + 1]["at"] if i + 1 < len(g["turns"]) else end
    said += line(t["at"] if i else began, t["until"], "turn", f"pedido {t['n']}: «{t['say']}»  |  {total} tokens até aqui")
    total += t["tokens"]
    said += line(t["until"], until, "turn", f"pedido {t['n']} acabou  |  {total} tokens  |  resposta: {t['reply'][:110]}" + (f"  |  FIM: {g['why_it_ended']}" if i + 1 == len(g["turns"]) else ""))
for s in range(int(end - began)):
    said += line(began + s, began + s + 1, "clock", f"{int(s // 60)}:{s % 60:02d}")
for f in g["findings"]:
    t = g["began"] + f["s"]
    said += line(t, t + 3, "err", f"{KIND[f['kind']]}: {f.get('aimed') or ''} {'→ ' + f['hit'] if f.get('hit') else ''}")
(box / "film/captions.ass").write_text(said)
(box / "film/list.txt").write_text("".join(f"file '{p.name}'\nduration {b - a:.3f}\n" for p, a, b in zip(shots, at, [*at[1:], at[-1] + 2])) + f"file '{shots[-1].name}'\n")
if "--only-captions" not in sys.argv:
    subprocess.run(["nice", "-n19", "ffmpeg", "-y", "-v", "error", "-f", "concat", "-safe", "0", "-i", "list.txt", "-vf", "scale=1600:-2,pad=1600:ih+90:0:90:color=0x202020,ass=captions.ass,pad=ceil(iw/2)*2:ceil(ih/2)*2,fps=10",
                    "-threads", "2", "-c:v", "libx264", "-crf", "26", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(out)], cwd=box / "film", check=True)
    print(out, f"{len(shots)} pictures in {at[-1] - at[0]:.0f} s")
