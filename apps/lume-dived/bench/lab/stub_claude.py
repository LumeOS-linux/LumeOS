#!/usr/bin/env python3
"""A `claude` that thinks by script, for the mechanics level: no model, no network, the same every time.

It speaks the stream-json of the real CLI, so the daemon runs its whole path. `BENCH_SCRIPT` is a file
with the turns: each one is a list of steps (`act`), or `say`, `open` or `window`; `think` is how many seconds it takes to answer, `until` what it must read before it goes on, `while_listed` the name that has to leave the list first,
`looks_for` for how many seconds it only looks again,
and `go` the title of the window it goes to, once, when it is told to go there before it acts. A step names its target
(`name`) and gets the element id from the list in the message; a name that is not there goes as a visual
`target`; with `element_of`, the number is the one of that other element. Asked about a picture, it has perfect eyes for one thing: the block painted in pure magenta.
That way what fails is the aim, the typing or the checks of the Dive, never the model.
"""
import base64, io, json, os, pathlib, re, subprocess, sys, time

sys.stderr = open(pathlib.Path(os.environ["BENCH_SCRIPT"]).with_name("stub.log"), "a")
SCRIPT = pathlib.Path(os.environ["BENCH_SCRIPT"])
STATE = SCRIPT.with_suffix(".at")
LINE = re.compile(r'^(\d+) (\S+) "((?:[^"\\]|\\.)*)" @', re.M)
WINDOW = re.compile(r'^- id=(\S+) app=(\S*)(?: title="((?:[^"\\]|\\.)*)")?(.*)$', re.M)
ACTIVE = re.compile(r'^JANELA ATIVA: .*? — "((?:[^"\\]|\\.)*)"', re.M)


def find_window(text, title, app):
    """The id of a window, by what the message says of it: its title; for the one in front also the title of the screen;
    or its app, when it is the only one of it. A message that hides the titles leaves no other way, as for a real model."""
    front = ACTIVE.search(text)
    seen = [(i, a, t or (front[1] if front and "[FOCUSED]" in rest else "")) for i, a, t, rest in WINDOW.findall(text)]
    if found := next((i for i, _, t in seen if title.lower() in t.lower()), None):
        return found
    same = [i for i, a, _ in seen if app and app in a.lower()]
    return same[0] if len(same) == 1 else "none"



def magenta(data):
    """Middle of the magenta block of a picture, in its pixels."""
    from PIL import Image
    im = Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")
    px, spots = im.load(), []
    for y in range(0, im.height, 2):
        for x in range(0, im.width, 2):
            r, g, b = px[x, y]
            if r > 200 and g < 70 and b > 200:
                spots.append((x, y))
    if not spots:
        return None
    xs, ys = zip(*spots)
    return (min(xs) + max(xs)) // 2, (min(ys) + max(ys)) // 2


def plain(name):
    """A name as the daemon wrote it (Rust escapes, like \\u{200b})."""
    return json.loads('"' + re.sub(r"\\u\{([0-9a-f]+)\}", lambda m: json.dumps(chr(int(m[1], 16)))[1:-1], name).replace("\\'", "'").replace("\\0", "\\u0000") + '"')


def fill(step, text, size=None):
    """Puts the element id, or the window id, of what the step names. `share` is a place of the monitor, in parts of it, for
    a program that lists nothing: in pixels of the picture, or in thousandths for the slow model."""
    step = dict(step)
    if share := step.pop("share", None):
        wide, high = size or (1000, 1000)
        if to := step.pop("share_to", None):  # where a drag ends
            step |= {"to_x": round(to[0] * wide), "to_y": round(to[1] * high)}
        return step | {"x": round(share[0] * wide), "y": round(share[1] * high)}
    name = step.pop("name", None)
    if name is None:
        return step
    seen = [(int(i), role, plain(n)) for i, role, n in LINE.findall(text)]
    same = [e for e in seen if e[2] == name] or [e for e in seen if name.lower() in e[2].lower()]
    if "element_of" in step:  # a model that mixes two up: the number of one with the name of the other
        other = step.pop("element_of")
        step["element"], step["name"] = next((i for i, _, n in reversed(seen) if n == other), 0), name
    elif same:
        step["element"], step["name"] = same[-1][0], same[-1][2]
    else:
        step["target"] = name
    return step


def answer(text):
    size = re.search(r"(?:IMAGE=|attached )(\d+)x(\d+)", text)
    size = size and (int(size[1]), int(size[2]))
    turns = json.loads(SCRIPT.read_text())
    at = int(STATE.read_text()) if STATE.exists() else 0
    before = turns[at - 1] if 0 < at <= len(turns) else {}
    went = SCRIPT.with_suffix(f".went{at}")
    refused = text.split("so nothing was sent: ", 1)[1][:300] if "so nothing was sent: " in text else ""
    if before.get("go") and refused and not went.exists():  # told to go to the window first, it goes and does that step again; told to look again, it does it again
        went.touch()
        STATE.write_text(str(at - 1))
        if "focus_window" not in refused:
            return answer(text)
        window = {"type": "focus_window", "id": find_window(text, before["go"], "")}
        brain = "[USUÁRIO]" in text or "[RESULTADO" in text or "[ERRO]" in text
        return {"window": window} if brain else {"say": "", "reason": "roteiro", "ops": [], "window": window, "continue_loop": True}
    turn = turns[at] if at < len(turns) else {"say": "Pronto."}
    listed = [plain(n) for _, _, n in LINE.findall(text)]
    if turn.get("until") and turn["until"] not in text or turn.get("while_listed") and any(turn["while_listed"] in n for n in listed):  # it looks again, as a model that waits for something to show
        time.sleep(turn.get("each", 1.5))
        return {"say": "", "reason": "roteiro", "ops": [], "continue_loop": True}
    if turn.get("looks_for"):  # it saw the start is not there yet, and looks again for so many seconds
        since = SCRIPT.with_suffix(f".since{at}")
        since.exists() or since.write_text(str(time.time()))
        if time.time() - float(since.read_text()) < turn["looks_for"]:
            time.sleep(turn.get("each", 1.5))
            return {"say": "", "reason": "roteiro", "ops": [], "continue_loop": True}
    STATE.write_text(str(at + 1))
    if turn.get("think"):  # a slow model
        SCRIPT.with_suffix(".thinking").touch()
        time.sleep(turn["think"])
    more = at + 1 < len(turns)
    brain = "[USUÁRIO]" in text or "[RESULTADO" in text or "[ERRO]" in text
    act = [fill(s, text, size) for s in turn.get("act", [])]
    window = turn.get("window")
    if window and window["type"] not in ("focus_by_name", "focus_workspace"):  # that one goes by the words of the user, with no id
        window = dict(window)
        title = window.pop("title", "")
        window["id"] = find_window(text, title, window.pop("app", ""))
    if brain:
        for key, value in (("act", act), ("open", turn.get("open")), ("window", window), ("search", turn.get("search"))):
            if value:
                return {key: value, **({"why": "roteiro"} if key == "act" else {})}
        return {"say": turn.get("say", "Pronto.")}
    plan = {"say": turn.get("say", ""), "reason": "roteiro", "ops": act, "continue_loop": (more or bool(turn.get("go"))) and "say" not in turn}
    if turn.get("open"):
        plan["open"] = turn["open"] if isinstance(turn["open"], dict) else {"app": turn["open"]}
    if window:
        plan["window"] = window
    if turn.get("search"):
        plan["search"] = turn["search"]
    return plan


class Tools:
    """The tools of the Dive, as the slow model reaches them: the MCP server that its options name."""

    def __init__(self):
        config = json.loads(sys.argv[sys.argv.index("--mcp-config") + 1])["mcpServers"]["lume-dive"]
        self.p = subprocess.Popen([config["command"], *config["args"]], env=os.environ | config.get("env", {}), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        self.n = 0
        self.ask("initialize", protocolVersion="2024-11-05", capabilities={}, clientInfo={"name": "bench", "version": "1"})
        self.p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')

    def ask(self, method, **params):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n")
        self.p.stdin.flush()
        for line in self.p.stdout:
            reply = json.loads(line)
            if reply.get("id") == self.n:
                return reply

    def use(self, name, **arguments):
        """What the tool said, and whether it went well."""
        reply = self.ask("tools/call", name=name, arguments=arguments)
        done = reply.get("result") or {}
        words = " ".join(c.get("text", "") for c in done.get("content", [])) or json.dumps(reply.get("error"))
        with open(SCRIPT.with_name("told.txt"), "a") as told:
            told.write(words + "\n")
        return words, not (done.get("isError") or "error" in reply)


def slow():
    """The whole script through the tools, as the slow model would. What the last thing that failed said, or that it is done."""
    tools = Tools()
    for turn in json.loads(SCRIPT.read_text()):
        time.sleep(turn.get("think", 0))
        if turn.get("say") and not (turn.get("act") or turn.get("open") or turn.get("window")):
            return turn["say"]
        words, _ = tools.use("dive_context", include_a11y=True)
        try:
            seen = json.loads(words)
        except ValueError:
            return words[:300]
        listed = (seen.get("a11y") or {}).get("text") or ""
        if turn.get("open"):
            words, well = tools.use("dive_open", **(turn["open"] if isinstance(turn["open"], dict) else {"app": turn["open"]}))
        elif turn.get("window"):
            want = dict(turn["window"])
            lines = "".join(f'- id={w["id"]} app={w["app_id"]} title={json.dumps(w.get("title") or "", ensure_ascii=False)}{" [FOCUSED]" if w.get("focused") else ""}\n' for w in seen.get("windows", []))
            want["id"] = find_window(lines, want.pop("title", ""), want.pop("app", ""))
            words, well = tools.use("dive_window_action", action=want)
        else:
            if any("share" in s for s in turn.get("act", [])):  # thousandths are of the last picture
                tools.use("dive_see")
            words, well = tools.use("dive_act_batch", ops=[fill(s, listed) for s in turn.get("act", [])], reason="roteiro", **({"coord_space": "norm1000"} if any("share" in s for s in turn.get("act", [])) else {}))
        if not well:
            return words[:300]
    return "Pronto."


SLOW = any("mcp__lume-dive" in a for a in sys.argv)
for line in sys.stdin:
    try:
        content = json.loads(line)["message"]["content"]
    except (ValueError, LookupError):
        continue
    parts = content if isinstance(content, list) else [{"type": "text", "text": content}]
    text = "".join(p.get("text", "") for p in parts if p["type"] == "text")
    picture = next((p["source"]["data"] for p in parts if p["type"] == "image"), None)
    with open(SCRIPT.with_name("told.txt"), "a") as told:
        told.write(text + "\n")
    if SLOW or "USER:" in text:
        with open(SCRIPT.with_name("route.txt"), "a") as route:
            route.write("slow\n" if SLOW else "quick\n")
    if SLOW:
        print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": slow(), "usage": {}}, ensure_ascii=False), flush=True)
        continue
    deciding = any(mark in text for mark in ("[USUÁRIO]", "[RESULTADO", "[ERRO]", "USER:"))
    if picture and not deciding:
        eyes = re.search(r"ponto ([\d.]+) ([\d.]+)", text)  # what a script says that good eyes would see, in parts of the picture
        if eyes:
            from PIL import Image
            wide, high = Image.open(io.BytesIO(base64.b64decode(picture))).size
        spot = (round(float(eyes[1]) * wide), round(float(eyes[2]) * high)) if eyes else magenta(picture)
        reply = {"found": bool(spot), "answer": "", "marks": []}
        if spot:
            reply |= {"x": spot[0], "y": spot[1], "marks": [{"label": "magenta", "x": spot[0], "y": spot[1]}]}
    else:
        reply = answer(text)
    if deciding:
        with open(SCRIPT.with_name("answered.txt"), "a") as answered:
            answered.write(f"{time.time()}\n")
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": json.dumps(reply, ensure_ascii=False), "usage": {}}), flush=True)
