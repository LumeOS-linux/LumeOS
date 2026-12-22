#!/usr/bin/env python3
"""A `claude` that thinks by script, for the mechanics level: no model, no network, the same every time.

It speaks the stream-json of the real CLI, so the daemon runs its whole path. `BENCH_SCRIPT` is a file
with the turns: each one is a list of steps (`act`), or `say`, `open` or `window`; `think` is how many seconds it takes to answer. A step names its target
(`name`) and gets the element id from the list in the message; a name that is not there goes as a visual
`target`; with `element_of`, the number is the one of that other element. Asked about a picture, it has perfect eyes for one thing: the block painted in pure magenta.
That way what fails is the aim, the typing or the checks of the Dive, never the model.
"""
import base64, io, json, os, pathlib, re, sys, time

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


def fill(step, text):
    """Puts the element id, or the window id, of what the step names."""
    step = dict(step)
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
    turns = json.loads(SCRIPT.read_text())
    at = int(STATE.read_text()) if STATE.exists() else 0
    turn = turns[at] if at < len(turns) else {"say": "Pronto."}
    STATE.write_text(str(at + 1))
    if turn.get("think"):  # a slow model
        SCRIPT.with_suffix(".thinking").touch()
        time.sleep(turn["think"])
    more = at + 1 < len(turns)
    brain = "[USUÁRIO]" in text or "[RESULTADO" in text or "[ERRO]" in text
    act = [fill(s, text) for s in turn.get("act", [])]
    window = turn.get("window")
    if window and window["type"] != "focus_by_name":  # that one goes by the words of the user, with no id
        window = dict(window)
        title = window.pop("title", "")
        window["id"] = find_window(text, title, window.pop("app", ""))
    if brain:
        for key, value in (("act", act), ("open", turn.get("open")), ("window", window), ("search", turn.get("search"))):
            if value:
                return {key: value, **({"why": "roteiro"} if key == "act" else {})}
        return {"say": turn.get("say", "Pronto.")}
    plan = {"say": turn.get("say", ""), "reason": "roteiro", "ops": act, "continue_loop": more and "say" not in turn}
    if turn.get("open"):
        plan["open"] = {"app": turn["open"]}
    if window:
        plan["window"] = window
    if turn.get("search"):
        plan["search"] = turn["search"]
    return plan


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
    deciding = any(mark in text for mark in ("[USUÁRIO]", "[RESULTADO", "[ERRO]", "USER:"))
    if picture and not deciding:
        spot = magenta(picture)
        reply = {"found": bool(spot), "answer": "", "marks": []}
        if spot:
            reply |= {"x": spot[0], "y": spot[1], "marks": [{"label": "magenta", "x": spot[0], "y": spot[1]}]}
    else:
        reply = answer(text)
    if deciding:
        with open(SCRIPT.with_name("answered.txt"), "a") as answered:
            answered.write(f"{time.time()}\n")
    print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": json.dumps(reply, ensure_ascii=False), "usage": {}}), flush=True)
