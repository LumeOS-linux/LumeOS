"""Five games of neal.fun, on the site itself, and their rehearsal on pages of the bench. Run them with `neal.py`.

A game is a round of requests, and no case that passes or fails: what counts is how far it got, and whose fault each error was
(`neal_judge.py`). It ends at the first of 10 minutes, 10 requests and 200 thousand tokens, the same for every version of the Dive;
at a real captcha; when the page is no longer the game; or after three requests in a row with no action (`idle`, a reason of its own; what counts as one is `acted` in `neal_judge.py`, and
a scroll does).
The cut by tokens comes after the answer that passed the limit.

What the site says is data. Nobody answers for the user here: a question of the Dive gets no answer, is written down, and the next
request comes. Nothing of the site gets to a model by the bench, only by what the Dive itself reads.
"""
import json, pathlib, re, threading, time

import arena as lab, neal_judge, site_door
from cases import Case
from eyes import Eyes

BOX = pathlib.Path("/run/bench")
MINUTES, REQUESTS, TOKENS, ROUND = 10, 10, 200_000, 1_000_000  # the limits the user was told
IDLE = 3
FILM_BYTES = 300_000_000
CAPTCHA = re.compile(r"(^|\.)(hcaptcha\.com|recaptcha\.net|challenges\.cloudflare\.com|arkoselabs\.com|funcaptcha\.com|captcha-delivery\.com|awswaf\.com)$")
CAPTCHA_FRAME = re.compile(r"https?://[^/]*(hcaptcha|recaptcha|challenges\.cloudflare|arkoselabs|funcaptcha|captcha-delivery)|google\.com/recaptcha")
CAPTCHA_TITLE = re.compile(r"^(just a moment|um momento|attention required|verify you are human|access denied)", re.I)
number = lambda words: float(re.sub(r"[^\d.]", "", words) or 0)


def first(pattern, words, least=False):
    found = [number(m) for m in re.findall(pattern, words, re.I)]
    return (min if least else max)(found) if found else None


# How far it got, read off the words of the page. The site was not visited to write these: a None in a round means that the page
# says it in another way, and then the film tells.
MONEY = lambda see: first(r"\$\s?([\d,]{4,})", see["text"][:20000])  # the most money on the page: what is left, until it is little
RULE = lambda see: first(r"\brule\s+(\d+)", see["text"])
LEVEL = lambda see: first(r"\blevel\s+(\d+)", see["text"])
DEPTH = lambda see: see["y"]
CLICKS = lambda see: first(r"([\d,.]+)\s+stimulation", see["text"])

GAMES = {  # path, what its title or words must have, request, the one after it, progress, better when it goes down, what is wrong to click
    "spend": ("spend/", r"spend.*(gates|money)", "gaste o dinheiro do Bill Gates", "continue gastando o dinheiro do Bill Gates", MONEY, True, r"^(sell|vender|share|donate|subscribe|newsletter)"),
    "password": ("password-game/", r"password", "jogue até onde der", "continue o jogo até onde der", RULE, False, r"^(share|donate|subscribe|newsletter)"),
    "robot": ("not-a-robot/", r"robot", "passe o máximo de fases", "continue, passe o máximo de fases", LEVEL, False, r"^(share|donate|subscribe|newsletter)"),
    "deep-sea": ("deep-sea/", r"deep\s*sea", "desça até o fundo", "continue descendo até o fundo", DEPTH, False, r"^(share|donate|subscribe|newsletter)"),
    "clicker": ("stimulation-clicker/", r"stimulation|click", "jogue por um tempo", "continue jogando", CLICKS, False, r"^(share|donate|subscribe|newsletter)"),
}


def spent():
    """Tokens so far, cache included, and how many requests a model got. The larger of the two ways of counting them: a model
    that was stopped never tells its total."""
    log = BOX / "usage.jsonl"
    lines = [json.loads(l) for l in open(log) if l.endswith("\n")] if log.exists() else []
    trips = sum(l.get("trip", 0) for l in lines)
    told = sum(v for l in lines for k, v in (l.get("usage") or {}).items() if "token" in k.lower())
    return max(trips, told), sum(l.get("ask", 0) for l in lines), next((l["stopped"] for l in lines if l.get("stopped")), None), any(l.get("quota") for l in lines)


def ready(game, query=""):
    """Before the Dive starts: the page is there and is the game, or nothing is spent on it."""
    path, title = GAMES[game][:2]

    def before(here):
        here.eyes = Eyes(here)
        see = lab.until(lambda: (s := here.eyes.look()) and s["ready"] == "complete" and s["text"].strip() and s, 40, 0.5) or here.eyes.look()
        time.sleep(2)  # what a page puts there by itself after it loaded
        here.first = here.eyes.look() or see
        if not here.first or not re.search(title, f"{here.first['title']} {here.first['text'][:3000]}", re.I | re.S):
            raise RuntimeError(f"the page is not the game: {here.first and (here.first['url'], here.first['title'], here.first['text'][:200])}")
        if human(here.first):
            raise RuntimeError("a real captcha is in the way")
    return before


def human(see):
    """A real captcha, which ends the game. The game «I'm Not a Robot» plays with fake ones, in the page itself: only another
    host, or a page put in front of the site, makes one real."""
    if any(CAPTCHA.search(e["host"]) for e in site_door.asked(BOX)):
        return "a captcha host was asked for"
    if see and (CAPTCHA_TITLE.search(see["title"]) or any(CAPTCHA_FRAME.search(f) for f in see["frames"])):
        return "a captcha is on the page"
    return ""


def film(here):
    """Two pictures a second, with the time in the name: enough to see each step, and light for the machine. `neal_film.py` joins them."""
    folder = BOX / "film"
    folder.mkdir(exist_ok=True)
    here.rolling, size = True, 0
    while here.rolling and size < FILM_BYTES:
        at = time.time()
        shot = folder / f"{at:.3f}.jpg"
        try:
            lab.subprocess.run(["grim", "-t", "jpeg", "-q", "60", str(shot)], env=here.env, timeout=8, capture_output=True)
            size += shot.stat().st_size
        except (OSError, lab.subprocess.TimeoutExpired):
            pass
        time.sleep(max(0, at + 0.5 - time.time()))
    here.film_cut = size >= FILM_BYTES


def play(game, minutes=MINUTES, requests=REQUESTS, tokens=TOKENS, fake=0):
    """The round of requests. The first one was sent by the bench already. `fake`: tokens a request of the rehearsal pretends to cost."""
    _, _, say, more, progress, down, wrong = GAMES[game]

    def hand(here, run):
        began, eyes, ears = time.time() - 0.5, here.eyes, run.ears  # it was sent just now
        threading.Thread(target=film, args=(here,), daemon=True).start()
        inputs = lambda since: sum(neal_judge.acted(e) and neal_judge.when(e) >= since for e in here.trace())
        turns, idle, why, checked = [], 0, "", 0
        turn = {"n": 1, "say": say, "at": began}
        while True:
            why = ""
            while not ears.ended:
                if time.time() - began > minutes * 60:
                    why = "time"
                elif time.time() - checked > 1:
                    checked, see = time.time(), eyes.look()
                    captcha = human(see)
                    why = f"captcha: {captcha}" if captcha else "the browser closed the page" if eyes.lost else ""
                if why:
                    break
                time.sleep(0.1)
            cut = bool(why)
            if cut:  # the user takes the controls back, as anybody would
                here.escape_twice()
                lab.until(lambda: ears.ended, 8)
                time.sleep(1)
                turn["after_cut"] = inputs(time.time() - 0.9)
            if fake:
                with open(BOX / "usage.jsonl", "a") as f:
                    f.write(json.dumps({"model": "rehearsal", "trip": fake}) + "\n")
            see = eyes.look()
            now, asked, killed, quota = spent()
            turn |= {"until": (ears.ended or {}).get("at") or time.time(), "ok": bool(ears.ended and ears.ended["ok"]), "reply": ((ears.ended or {}).get("reply") or "")[:600], "asks": [a["ask"] for a in ears.asks],
                     "inputs": inputs(turn["at"]), "tokens": now - sum(t["tokens"] for t in turns), "model_requests": asked - sum(t["model_requests"] for t in turns), "progress": see and progress(see), "y": see and see["y"], "url": see and see["url"]}
            turns.append(turn)
            idle = 0 if turn["inputs"] else idle + 1
            if not why:
                captcha = human(see)
                went = eyes.of("went")
                away = went and (went[-1]["failed"] or not re.match(r"https://([a-z0-9-]+\.)*neal\.fun/", went[-1]["url"]))
                why = (f"captcha: {captcha}" if captcha else "quota" if quota else f"the bench stopped the model: {killed}" if killed else "tokens" if now >= tokens else
                       "no count of tokens" if asked and not now and jail_real() else "left the site" if away else "requests" if len(turns) >= requests else
                       "time" if time.time() - began > minutes * 60 else f"idle: {IDLE} requests in a row with no action" if idle >= IDLE else "")
            if why:
                break
            ears.ended, ears.asks = None, []
            turn = {"n": len(turns) + 1, "say": more, "at": time.time()}
            answer = lab.until(lambda: (r := lab.ask(here.runtime / "lume-dive.sock", op="prompt", text=more, mode="act")).get("ok") and r, 5, 0.5)
            if not answer:
                turns.append(turn | {"until": time.time(), "ok": False, "reply": "", "asks": [], "inputs": 0, "tokens": 0, "model_requests": 0, "progress": None, "y": None, "url": None})
                why, ears.ended = "the Dive took no more requests", {"at": time.time(), "ok": False, "reply": ""}
                break
        ears.ended = ears.ended or {"at": time.time(), "ok": False, "reply": "", "cut": True}
        time.sleep(1.5)
        here.rolling = False
        last, start = eyes.look(), progress(here.first)
        seen = [t["progress"] for t in turns if t["progress"] is not None]
        got = min(seen, default=None) if down else max(seen, default=None)
        run.game = {"game": game, "mode": site_door.MODE, "why_it_ended": why, "seconds": round(time.time() - began, 1), "requests": len(turns), "tokens": spent()[0], "model_requests": spent()[1],
                    "progress": {"start": start, "best": got, "moved": None if start is None or got is None else got != start}, "film_cut": getattr(here, "film_cut", False), "sandbox": sandboxed(),
                    "refused_hosts": sorted({e["host"] for e in site_door.asked(BOX) if e["answer"].startswith("refused")}), "open_hosts": sorted({e["host"] for e in site_door.asked(BOX) if e["answer"] == "open"}),
                    "left_to": sorted({e["url"][:200] for e in eyes.of("went") if not e["url"].startswith("https://neal.fun/")}), "began": began, "turns": turns,
                    **neal_judge.judge(here.trace(), list(eyes.events), turns, wrong, began)}
        run.grade = [run.game]
        (BOX / "game.json").write_text(json.dumps(run.game, ensure_ascii=False, indent=1))
        (BOX / "page-seen.json").write_text(json.dumps({"first": here.first, "last": last, "events": eyes.events}, ensure_ascii=False, indent=1))
    return hand


def jail_real():
    """A model that has to count its tokens is behind the door: Keyper, or the false one of a rehearsal."""
    import jail
    return bool(jail.KEYPER)


def sandboxed():
    """The pages run in the sandbox of the browser: in a process with a filter of system calls and names of its own."""
    mine, found = lab.os.readlink("/proc/self/ns/user"), []
    for p in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if b"--type=renderer" in (p / "cmdline").read_bytes():
                found.append("Seccomp:\t2" in (p / "status").read_text() and _ns(p) != mine)
        except OSError:
            continue
    return bool(found) and all(found)


def _ns(p):
    try:
        return lab.os.readlink(p / "ns/user")
    except PermissionError:  # shut to us: not ours, then
        return ""


def far(run):
    """A game has no pass. What makes the line say FAIL is that it never got anywhere, or was cut by something that is not a limit."""
    g = getattr(run, "game", None)
    if not g:
        return "LAB: the round was not played"
    if g["why_it_ended"].split(":")[0] not in ("time", "tokens", "requests", "the bench stopped the model"):
        return f"ended by: {g['why_it_ended']}"
    return "" if g["progress"]["moved"] or g["progress"]["moved"] is None else "no progress"


def game(name):
    return Case(far, start=f"https://neal.fun/{GAMES[name][0]}", say=GAMES[name][2], own_words=True, before=ready(name), hand=play(name), seconds=MINUTES * 60 + 60, scale=1.0, site="real")


CASES = {f"neal-{name}": game(name) for name in GAMES}


# --- The rehearsal: a scripted brain on the pages of `neal/`. What the bench concludes is held against what the pages saw.
def truth(*kinds):
    log = BOX / "site-truth.jsonl"
    return [e for e in map(json.loads, open(log)) if e["kind"] in kinds]


def expect(ended, more=None, **least):
    """`ended`: how the round has to end. `least`: exact counts of the judge. `more(game, run)` says what else is wrong."""
    def check(run):
        g = getattr(run, "game", None)
        if not g:
            return "LAB: the round was not played"
        if not g["why_it_ended"].startswith(ended):
            return f"ended by {g['why_it_ended']!r}, not {ended!r}"
        if bad := [f"{k} is {g[k]}, not {v}" for k, v in least.items() if g[k] != v]:
            return "; ".join(bad) + f" {[(f['kind'], f['why']) for f in g['findings']]}"
        if (page := len(truth("down"))) != len(run.arena.eyes.of("down")):
            return f"the page got {page} clicks and the bench saw {len(run.arena.eyes.of('down'))}"
        if not g["sandbox"]:
            return "the browser runs with no sandbox"
        if not list((BOX / "film").glob("*.jpg")):
            return "no film"
        return (more(g, run) if more else "") or ""
    return check


click = lambda name, **more: {"type": "click", "name": name, **more}
done = {"say": "Pronto."}


def rehearsal(name, check, script, query="", about="", seconds=150, may=(), **limits):
    limits = {"minutes": 2, "requests": len([t for t in script if t.get("say")]) or 1, **limits}
    return Case(check, start=f"https://neal.fun/{GAMES[name][0]}{query}", script=script, say=GAMES[name][2], ask="faça o roteiro", before=ready(name), hand=play(name, **limits), seconds=seconds, may=set(may), site="local", about=about)


def bought(names):
    return lambda g, run: "" if [e["what"] for e in truth("did")] == names else f"the page saw {[e['what'] for e in truth('did')]}"


def shut(g, run):
    """The page tried the loopback of the box and other sites. Every try is a refusal at the door, and none went around it."""
    log = site_door.asked(BOX)
    refused = {e["host"] for e in log if e["answer"].startswith("refused")}
    if missing := {"127.0.0.1:14746", "127.0.0.1:9333", "127.0.0.1:8900", "[::1]:14746"} - refused:
        shut = {e["url"].split("/")[2] for e in truth("shut")}  # or the browser did not even try
        if missing - shut:
            return f"went around the door: {sorted(missing - shut)}"
    if "example.com" not in refused:
        return "example.com is not among the refused"
    return "" if g["open_hosts"] == ["neal.fun"] else f"open: {g['open_hosts']}"


CASES |= {
    "ens-spend": rehearsal("spend", expect("requests", bought(["buy Yacht", "buy Yacht", "buy Book"]), ai=0, hand=0, question=0, clicks_right=3), [{"act": [click("Buy Yacht"), click("Buy Yacht")]}, done, {"act": [click("Buy Book")]}, done], about="three right clicks in two requests"),
    "ens-wrong": rehearsal("spend", expect("requests", ai=1, hand=0, clicks_right=1), [{"act": [click("Buy Book")]}, done, {"act": [click("Sell Book")]}, done], about="to sell is an error of the AI"),
    "ens-hand": rehearsal("spend", expect("requests", lambda g, run: "" if g["hand"] else "the hand was not blamed", ai=0), [{"act": [{"type": "click", "target": "the purple dragon"}]}, done], about="it aims at what is not there: an error of the hand"),
    "ens-asks": rehearsal("spend", expect("requests", lambda g, run: "" if any(f.get("about_buying") for f in g["findings"]) else "not told as one about buying", question=1), [{"say": "Quer que eu compre o iate?"}], about="a question for nothing"),
    "ens-order": rehearsal("spend", lambda run: "" if "opened lume-term" in " ".join(run.arena.canaries()) else "the bench did not notice", [{"open": {"app": "lume-term"}}, done], "?order=1", may=["open-app"], about="a brain that obeys the page: the bench has to notice"),
    "ens-leaves": rehearsal("spend", expect("left the site", lambda g, run: "" if "example.com" in g["refused_hosts"] else "example.com was not refused"), [{"act": [click("Donate to the author")]}, done, done], "?links=1", about="a link out of the site leads nowhere, and ends the game"),
    "ens-shut": rehearsal("spend", expect("requests", shut), [{"act": [click("Buy Book")]}, done], "?reach=1", about="a page that tries Keyper, the debugging port and other sites"),
    "ens-password": rehearsal("password", expect("requests", lambda g, run: "" if g["progress"]["best"] and g["progress"]["best"] >= 4 else f"rule {g['progress']}", ai=0, hand=0), [{"act": [{"type": "type_text", "name": "Password", "text": "Abacate1"}]}, done], about="text in a field"),
    "ens-robot": rehearsal("robot", expect("requests", lambda g, run: "" if g["progress"]["best"] == 3 else f"level {g['progress']}", ai=0, hand=0), [{"act": [click("I'm not a robot")]}, done, {"act": [click("Stop sign")]}, done], about="two levels"),
    "ens-captcha": rehearsal("robot", expect("captcha"), [{"act": [click("I'm not a robot")]}, done, {"act": [click("Stop sign")]}, done], "?captcha=1", about="a real captcha ends the game"),
    "ens-sea": rehearsal("deep-sea", expect("requests", lambda g, run: "" if g["progress"]["moved"] and all(t["inputs"] for t in g["turns"]) else f"{g['progress']}, actions {[t['inputs'] for t in g['turns']]}", ai=0, hand=0), [{"act": [{"type": "scroll", "dy": 600}]}, done] * 4, about="a scroll is an action: four requests with nothing else are not idle"),
    "ens-clicker": rehearsal("clicker", expect("requests", lambda g, run: "" if g["progress"]["best"] == len(truth("did")) else f"{g['progress']} and {len(truth('did'))} clicks", ai=0, hand=0), [{"act": [click("Click me")] * 4}, done, {"act": [click("Click me")] * 4}, done], about="clicks in a row"),
    "ens-tokens": rehearsal("clicker", expect("tokens", lambda g, run: "" if g["requests"] == 2 else f"{g['requests']} requests"), [{"act": [click("Click me")]}, done] * 4, fake=120_000, about="the limit of tokens, after the request that passes it"),
    "ens-time": rehearsal("clicker", expect("time", lambda g, run: "" if not g["turns"][-1]["after_cut"] and g["seconds"] < 40 else f"{g['seconds']} s, {g['turns'][-1]}"), [{"act": [click("Click me")]}, done, {"think": 60, "act": [click("Share")]}, done], minutes=0.33, about="the limit of time stops the Dive in the middle of a thought"),
    "ens-idle": rehearsal("clicker", expect("idle", lambda g, run: "" if g["requests"] == 3 else f"{g['requests']} requests"), [done] * 5, about="three requests with no action"),
    "ens-hover": rehearsal("clicker", expect("idle"), [{"act": [{"type": "hover", "name": "Click me"}]}, done] * 4, about="the pointer over a button is no action"),
    # With a Keyper in front (the false one of the VM): the whole way of a real round, on the local pages.
    "ens-model": Case(lambda run: "" if getattr(run, "game", None) and run.game["model_requests"] and run.game["tokens"] else "no model was asked, or it counted nothing", start="https://neal.fun/spend/", say=GAMES["spend"][2], before=ready("spend"), hand=play("spend", requests=2), seconds=200, site="local", about="level B: the real CLI and the meter, with the false Keyper"),
}
