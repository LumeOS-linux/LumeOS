#!/usr/bin/env python3
"""Does the daemon see what its own steps did? Things that went wrong in real use, without voice.

    steps.py [--dived path/to/lume-dived]

A batch that goes on before the next page is there, a menu that nobody noticed, a field hidden behind
a list, text typed into something that is no field. The only model in it is the visual aim (haiku).
Exits 1 when one of them is back.
"""
import argparse, http.server, json, pathlib, shutil, subprocess, sys, threading, time

import out_of_use, places, run as lab

PAGES = {
    "/": """<title>Start</title><a href="/slow">Catalogo</a><br><br>
        <div style="position:relative;height:44px"><select aria-label="Pesquisar em" tabindex=-1 style="position:absolute;left:0;top:4px;width:260px;height:30px"><option>Todos</select>
        <input style="position:absolute;left:0;top:0;width:700px;height:40px;border:3px solid red" oninput="document.title='FIELD:'+value"></div>""",
    "/slow": """<title>Catalog</title><h1>Catalogo</h1><button onclick="document.title='CLICK:comprar'">Comprar agora</button>""",
}


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/slow":
            time.sleep(1.2)
        body = ("<!doctype html><meta charset=utf-8><body style='font:20px sans-serif;margin:40px'>" + PAGES.get(self.path, "")).encode()
        self.send_response(200 if self.path in PAGES else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    log_message = lambda *_: None


def inside(comp, dived):
    site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=site.serve_forever, daemon=True).start()
    home = f"http://127.0.0.1:{site.server_port}/"
    results = []
    with lab.desktop("steps", comp, 2400, 1500, fill=True, scale=1.5) as (root, env, start):
        runtime = root / "run"
        command = lab.browser_command("firefox", root, "game.html")
        start(command, "browser")
        start([dived], "dived")
        if not lab.until(lambda: lab.title(runtime).startswith("Sudoku") and (runtime / "lume-dive.sock").exists(), 14, 0.3):
            raise RuntimeError("the page did not open")
        time.sleep(2)

        def check(name, steps, title="", report=""):
            started = time.time()
            reply = places.ask(f"{runtime}/lume-dive.sock", op="mcp_steps", steps=steps)
            ms, text = round((time.time() - started) * 1000), json.dumps(reply, ensure_ascii=False)
            lab.until(lambda: lab.title(runtime).startswith(title), 1.5, 0.05)
            ok = lab.title(runtime).startswith(title) and report in text
            results.append({"name": name, "ok": ok, "ms": ms, "title": lab.title(runtime)[:40], "reply": text[:900]})

        check("the menu is noticed", [{"type": "click", "target": "New Game"}], report="appeared: ")
        check("no field, no text", [{"type": "type_text", "target": "Invite a friend", "text": "abc"}], report="field")
        # The address bar, which the rules tell the voice model not to use.
        go = [{"type": "key_combo", "keys": ["ctrl", "l"]}, {"type": "type_text", "text": home, "submit": True}]
        check("opens the site", go, title="Start")
        check("the field, not the list", [{"type": "type_text", "target": "the wide white box with a thick red border", "text": "webcam"}], title="FIELD:webcam")
        check("waits for the page", [{"type": "click", "target": "Catalogo"}, {"type": "click", "target": "Comprar agora"}], title="CLICK:comprar")
    if all(r["ok"] for r in results):
        shutil.rmtree(root, ignore_errors=True)
    print("RESULT " + json.dumps(results))


def main():
    out_of_use.refuse("steps.py", "client", "off", "place")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--comp", default=str(lab.HOME / ".local/bin/lume-comp"))
    ap.add_argument("--dived", default=str(lab.HOME / ".local/bin/lume-dived"))
    ap.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    a = ap.parse_args()
    if a.inside:
        return inside(a.comp, a.dived)
    p = subprocess.run(lab.jail(__file__, "--inside", "--comp", a.comp, "--dived", a.dived), capture_output=True, text=True, timeout=75)
    line = next((l for l in p.stdout.splitlines() if l.startswith("RESULT ")), None)
    if not line:
        sys.exit(p.stderr[-800:])
    results = json.loads(line[7:])
    for r in results:
        print(f"{r['name']:<26}{'ok' if r['ok'] else 'FAIL':<6}{r['ms']:>6} ms  {r['title']}" + ("" if r["ok"] else f"\n    {r['reply']}"))
    print(f"{sum(r['ok'] for r in results)}/{len(results)} passed")
    sys.exit(not all(r["ok"] for r in results))


if __name__ == "__main__":
    main()
