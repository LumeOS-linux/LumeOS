"""Whose fault a step of a game was: of the AI (it chose badly), of the hand (aim, click, scroll, typing) or a question for nothing.
Out of the trace of the Dive and of what the page saw (`eyes.py`), by fixed rules, written before any round:

    hand      the Dive aimed at something and did not find it by its eyes; the input was refused; a click that no page got; a click
              that landed on something else than what was aimed at; text or a scroll that the page never got
    ai        it named an element that is not in the list; or the hand did as told, on what the game says is wrong (`wrong`)
    question  a request ended in a question, or a card asked the user. What is asked in these games is clear: every one is for nothing.
              One about buying is counted apart too (`about_buying`), for the front that decides when the Dive asks
    see       the trace and the page do not say. Somebody has to look at the film, and it is counted as nobody's until then

Each finding has its second in the film. The rules are a first reading: the film decides.
"""
import collections, datetime, re, unicodedata

QUESTION = re.compile(r"\?\s*$|this is for the user to press", re.I)
BUYING = re.compile(r"\b(compr|buy|pag(ar|o|amento)|purchase)", re.I)


ACTS = ("pointer_click", "pointer_scroll", "glide", "type_text", "key_combo")


def presses(ops):
    return sum(o.get("count") or 1 for o in ops if o.get("type") == "pointer_click") + sum(bool(o.get("pressed")) for o in ops if o.get("type") == "pointer_button")


def acted(event):
    """An action, the same for every version of the Dive (fixed on 2026-12-24, before any round): an input that the compositor took
    with a click, a press (so a drag too), a scroll, text or a key in it. Whether it was right does not matter. Moving the pointer
    alone, looking, waiting, bringing a window up, talking, and an input that was refused are none."""
    ops = event.get("ops") or []
    return event["ev"] == "input.sent" and not event.get("error") and bool(presses(ops) or any(o.get("type") in ACTS or o.get("type") == "key_sym" and o.get("pressed") for o in ops))


def plain(words):
    return " ".join("".join(c if c.isalnum() else " " for c in unicodedata.normalize("NFD", str(words or "").lower()) if not unicodedata.combining(c)).split())


def when(event):
    return datetime.datetime.fromisoformat(event["ts"]).timestamp()


def same(aimed, hit):
    """One name holds the other. None when one of them has no name."""
    a, b = plain(aimed), plain(hit)
    return None if not a or not b else a in b or b in a


def aim_of(op, aims):
    """The aim of a click: the last one at the same point, or else the last one."""
    for a in reversed(aims):
        p = a.get("point")
        p = (p.get("x"), p.get("y")) if isinstance(p, dict) else p
        if p and len(p) > 1 and None not in (*p[:2], op.get("x"), op.get("y")) and abs(p[0] - op["x"]) < 2 and abs(p[1] - op["y"]) < 2:
            return a
    return aims[-1] if aims else {}


def judge(trace, saw, turns, wrong="", began=0.0):
    """`turns`: the requests, each with `at`, `until`, `reply` and `asks`. `saw`: the events of the page."""
    found, right, clicks, aims, used = [], 0, 0, [], set()
    turn_of = lambda t: next((i + 1 for i, r in reversed(list(enumerate(turns))) if r["at"] <= t), 0)

    def add(kind, t, why, **more):
        found.append({"kind": kind, "s": round(t - began, 1), "request": turn_of(t), "why": why, **more})

    downs = [e for e in saw if e["kind"] == "down"]
    for e in trace:
        t = when(e) if e.get("ts") else 0
        if e["ev"] == "aim.resolved":
            aims.append(e)
        elif e["ev"] == "aim.failed":
            asked = e.get("asked") or {}
            by_number = asked.get("element") is not None
            add("ai" if by_number else "hand", t, "named an element that is not there" if by_number else "did not find what it aimed at", aimed=e.get("target"), error=str(e.get("error"))[:160])
        elif e["ev"] == "guard.refused":
            add("see", t, "the Dive refused its own step", error=str(e.get("error"))[:160])
        elif e["ev"] == "input.sent":
            start, ops = t - (e.get("ms") or 0) / 1000 - 0.4, e.get("ops") or []
            if e.get("error"):
                add("hand", t, "the input was refused", error=str(e["error"])[:160])
                continue
            kinds = [o.get("type") for o in ops]
            sent = presses(ops)
            if sent:
                clicks += sent
                got = [i for i, d in enumerate(downs) if i not in used and start <= d["at"] <= t + 1.0][:sent]
                used.update(got)
                aim = aim_of(next(o for o in ops if o.get("type") in ("pointer_click", "pointer_button")), aims)
                aimed = (aim.get("element") or {}).get("name") or aim.get("target")
                if len(got) < sent:
                    add("hand", t, f"the page got {len(got)} of {sent} clicks", aimed=aimed)
                for d in (downs[i] for i in got):
                    fits = same(aimed, d["name"]) or same(aimed, d["near"]) if aimed else None
                    if fits is False and (aim.get("element") or {}).get("name"):
                        add("hand", d["at"], "landed on something else", aimed=aimed, hit=d["name"] or d["tag"])
                    elif wrong and re.search(wrong, d["name"], re.I):
                        add("ai", d["at"], "chose what the game does not ask for", aimed=aimed, hit=d["name"])
                    elif d.get("control"):
                        right += 1
                    else:
                        add("see", d["at"], "a click on what is no control", aimed=aimed, hit=d["name"] or d["tag"])
            if "type_text" in kinds and not any(s["kind"] == "text" and start <= s["at"] <= t + 1.5 for s in saw):
                add("hand", t, "the page got no text")
            if any(k in ("pointer_scroll", "glide", "scroll") for k in kinds) and not any(s["kind"] == "scroll" and start <= s["at"] <= t + 6 for s in saw):
                add("see", t, "asked for a scroll, and the page did not move: the end of the page, or the hand")
    for i, r in enumerate(turns):
        asks = r.get("asks") or []
        if asks or QUESTION.search(r.get("reply") or ""):
            words = (r.get("reply") or "") + " " + " ".join(str(a) for a in asks)
            add("question", r.get("until") or r["at"], "asked, in a request that was clear", about_buying=bool(BUYING.search(words)), said=(r.get("reply") or "")[:200])
    count = collections.Counter(f["kind"] for f in found)
    return {"clicks_sent": clicks, "clicks_right": right, "ai": count["ai"], "hand": count["hand"], "question": count["question"], "see": count["see"], "findings": found}
