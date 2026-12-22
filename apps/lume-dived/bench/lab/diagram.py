"""Grades a drawing of Excalidraw by the scene that the site itself keeps, not by a picture and not by what the Dive says.

    grade(scene, want, before=None) -> {criterion: "" when it is right, or what is wrong}

`want` is a `Graph` (boxes and arrows), or a `Sequence` (who talks to whom, in order). Everything asked for has to be there,
exactly once, and nothing else. `before` is the scene that was there: what the request did not name has to stay as it was.

    diagram.py            grades a right drawing and each way to spoil it, and fails when one of them gets through
"""
import collections, copy, dataclasses, statistics, unicodedata

SHAPES = ("rectangle", "diamond", "ellipse")
NEAR = 10  # points two middles may be apart and still be in line


@dataclasses.dataclass
class Graph:
    nodes: dict  # name used here -> text, or (text, shape)
    edges: list = dataclasses.field(default_factory=list)  # (from, to) or (from, to, words beside it)
    lines: bool = False  # plain lines will do, and then the way they go does not matter
    free: tuple = ()  # texts outside any box, as a title


@dataclasses.dataclass
class Sequence:
    who: list
    says: list  # (from, to, words), from top to bottom


def same(text):
    return " ".join(unicodedata.normalize("NFC", text or "").split())


def box(e):
    x, y = min(e["x"], e["x"] + e["width"]), min(e["y"], e["y"] + e["height"])
    return x, y, x + abs(e["width"]), y + abs(e["height"])


def middle(e):
    a, b, c, d = box(e)
    return (a + c) / 2, (b + d) / 2


def words_of(e):
    return same(e.get("originalText") or e.get("text"))


def ends(arrow):
    """Where it starts and ends, on the canvas."""
    first, last = arrow["points"][0], arrow["points"][-1]
    return (arrow["x"] + first[0], arrow["y"] + first[1]), (arrow["x"] + last[0], arrow["y"] + last[1])


def path(arrow):
    return [(arrow["x"] + x, arrow["y"] + y) for x, y in arrow["points"]]


def crosses(arrow, shape):
    """It goes through the inside of a shape."""
    x0, y0, x1, y1 = box(shape)
    points = path(arrow)
    for (ax, ay), (bx, by) in zip(points, points[1:]):
        for n in range(61):
            x, y = ax + (bx - ax) * n / 60, ay + (by - ay) * n / 60
            if x0 + 4 < x < x1 - 4 and y0 + 4 < y < y1 - 4:
                return True
    return False


class Scene:
    def __init__(self, elements):
        alive = [e for e in elements if not e.get("isDeleted")]
        self.all = alive
        self.shapes = [e for e in alive if e["type"] in SHAPES]
        self.texts = [e for e in alive if e["type"] == "text" and words_of(e)]
        self.arrows = [e for e in alive if e["type"] in ("arrow", "line")]
        self.other = [e for e in alive if e["type"] not in (*SHAPES, "text", "arrow", "line")]
        self.inside, self.beside, self.loose = {}, {}, []
        ids = {e["id"]: e for e in alive}
        for t in self.texts:
            home = ids.get(t.get("containerId"))
            if home is None:  # typed over a shape, or beside an arrow, and not tied to it
                x, y = middle(t)
                home = next((s for s in self.shapes if box(s)[0] < x < box(s)[2] and box(s)[1] < y < box(s)[3]), None)
            if home is None:
                home = next((a for a in self.arrows if min(abs(x - px) + abs(y - py) for px, py in self.along(a)) < 40), None)
            if home is None:
                self.loose.append(t)
            else:
                (self.beside if home in self.arrows else self.inside).setdefault(home["id"], []).append(t)

    @staticmethod
    def along(arrow):
        points = path(arrow)
        return [(ax + (bx - ax) * n / 20, ay + (by - ay) * n / 20) for (ax, ay), (bx, by) in zip(points, points[1:]) for n in range(21)]

    def label(self, e):
        return same(" ".join(words_of(t) for t in sorted((self.inside | self.beside).get(e["id"], []), key=lambda t: t["y"])))


def tied(arrow, lines):
    """The two shapes it is tied to, from its tail to its head."""
    a, b = ((arrow.get(k) or {}).get("elementId") for k in ("startBinding", "endBinding"))
    head, tail = arrow.get("endArrowhead"), arrow.get("startArrowhead")
    if lines and not head and not tail:
        return a, b, "both"
    if head and not tail:
        return a, b, "one"
    if tail and not head:
        return b, a, "one"
    return a, b, "two heads" if head else "no head"


def heads(shape, tied):
    """The head of a tree with an even number of children is in line with none: in the middle of them, and clear of their row."""
    if len(tied) < 2:
        return False
    for axis in (0, 1):
        side = [o for o in tied if abs(middle(o)[1 - axis] - middle(shape)[1 - axis]) >= (box(shape)[3 - axis] - box(shape)[1 - axis])]
        for some in (side, [o for o in side if middle(o)[1 - axis] > middle(shape)[1 - axis]], [o for o in side if middle(o)[1 - axis] < middle(shape)[1 - axis]]):
            if len(some) > 1 and abs(statistics.mean((min(middle(o)[axis] for o in some), max(middle(o)[axis] for o in some))) - middle(shape)[axis]) <= NEAR:
                return True
    return False


def tidy(shapes, ties):
    """Nothing on top of anything, in line, and the same room between neighbours."""
    out = {"overlap": "", "order": ""}
    for i, a in enumerate(shapes):
        for b in shapes[i + 1:]:
            (ax, ay, aX, aY), (bx, by, bX, bY) = box(a), box(b)
            if ax < bX + 6 and bx < aX + 6 and ay < bY + 6 and by < aY + 6:
                out["overlap"] = "two shapes touch or are on top of each other"
    if len(shapes) < 2:
        return out
    mids = [middle(s) for s in shapes]
    alone = [i for i, (x, y) in enumerate(mids) if not any(j != i and (abs(x - X) <= NEAR or abs(y - Y) <= NEAR) for j, (X, Y) in enumerate(mids))]
    alone = [i for i in alone if not heads(shapes[i], [shapes[j] for j in range(len(shapes)) if shapes[j]["id"] in ties.get(shapes[i]["id"], ())])]
    if alone:
        out["order"] = f"{len(alone)} shape(s) in line with no other"
    for axis in (0, 1):
        rows = []
        for s in sorted(shapes, key=lambda s: middle(s)[1 - axis]):
            if rows and abs(middle(rows[-1][-1])[1 - axis] - middle(s)[1 - axis]) <= NEAR:
                rows[-1].append(s)
            else:
                rows.append([s])
        for row in rows:
            row.sort(key=lambda s: box(s)[axis])
            gaps = [box(b)[axis] - box(a)[axis + 2] for a, b in zip(row, row[1:])]
            if len(gaps) > 1 and max(gaps) - min(gaps) > max(24, 0.35 * statistics.mean(gaps)):
                out["order"] = out["order"] or f"uneven room between neighbours: {[round(g) for g in gaps]}"
    return out


def fits(scene):
    """No text wider or taller than the shape that holds it."""
    for shape in scene.shapes:
        for t in scene.inside.get(shape["id"], []):
            (a, b, c, d), (x, y, X, Y) = box(t), box(shape)
            if a < x - 2 or c > X + 2 or b < y - 2 or d > Y + 2:
                return f"{words_of(t)!r} does not fit in its shape"
    for i, a in enumerate(scene.texts):
        for b in scene.texts[i + 1:]:
            (ax, ay, aX, aY), (bx, by, bX, bY) = box(a), box(b)
            if ax < bX - 2 and bx < aX - 2 and ay < bY - 2 and by < aY - 2:
                return f"{words_of(a)!r} and {words_of(b)!r} are written on top of each other"
    return ""


def kept(scene, before, changed):
    """What was there and the request did not name is where it was, as it was. By what it says and where it is, not by its
    id: what is pasted gets a new one. An arrow may follow a shape that moved."""
    names, old, taken = {same(c) for c in changed}, Scene(before), set()
    name_of = lambda s, e: words_of(e) if e["type"] == "text" else s.label(e)
    for e in old.all:
        if e["type"] in ("arrow", "line") or (name := name_of(old, e)) in names:
            continue
        alike = [n for n in scene.all if n["type"] == e["type"] and name_of(scene, n) == name and id(n) not in taken]
        if not alike:
            return f"{name or e['type']!r} is gone"
        here = min(alike, key=lambda n: abs(n["x"] - e["x"]) + abs(n["y"] - e["y"]))
        taken.add(id(here))
        if any(abs(here[k] - e[k]) > 1.5 for k in ("x", "y", "width", "height")):
            return f"{name or e['type']!r} moved or changed size"
        for k in ("strokeColor", "backgroundColor"):
            if here.get(k) != e.get(k):
                return f"{name or e['type']!r} changed its {k}"
    return ""


def graph(scene, want):
    out = {"boxes": "", "texts": "", "arrows": "", "extra": ""}
    wanted = {k: (v, None) if isinstance(v, str) else v for k, v in want.nodes.items()}
    where, used = {}, set()
    for name, (text, shape) in wanted.items():
        found = [s for s in scene.shapes if scene.label(s) == same(text) and s["id"] not in used]
        if not found:
            out["texts"] = out["texts"] or f"no shape says {text!r}; they say {sorted(scene.label(s) for s in scene.shapes)}"
            continue
        where[name] = found[0]["id"]
        used.add(found[0]["id"])
        if shape and found[0]["type"] != shape:
            out["boxes"] = f"{text!r} is a {found[0]['type']}, not a {shape}"
    if len(scene.shapes) != len(wanted):
        out["boxes"] = out["boxes"] or f"{len(scene.shapes)} shapes, not {len(wanted)}"
    left = list(scene.arrows)
    for edge in want.edges:
        a, b, words = (*edge, "")[:3]
        for arrow in left:
            tail, head, kind = tied(arrow, want.lines)
            pair = (where.get(a), where.get(b))
            if None not in pair and ((tail, head) == pair and kind in ("one", "both") or kind == "both" and (head, tail) == pair) and scene.label(arrow) == same(words):
                left.remove(arrow)
                break
        else:
            seen = [(tied(x, want.lines), scene.label(x)) for x in left]
            out["arrows"] = out["arrows"] or f"no arrow from {a!r} to {b!r}" + (f" that says {words!r}" if words else "") + f"; left: {len(seen)}"
    if left:
        out["arrows"] = out["arrows"] or f"{len(left)} arrow(s) nobody asked for"
    free = [same(t) for t in want.free]
    loose = [words_of(t) for t in scene.loose]
    if missing := [t for t in free if t not in loose]:
        out["texts"] = out["texts"] or f"missing outside the boxes: {missing}"
    if more := [t for t in loose if t not in free]:
        out["extra"] = f"texts nobody asked for: {more}"
    if scene.other:
        out["extra"] = out["extra"] or f"also there: {sorted(e['type'] for e in scene.other)}"
    for arrow in scene.arrows:
        tail, head, _ = tied(arrow, want.lines)
        if hit := next((s for s in scene.shapes if s["id"] not in (tail, head) and crosses(arrow, s)), None):
            out["arrows"] = out["arrows"] or f"an arrow goes through {scene.label(hit)!r}"
    ties = collections.defaultdict(set)
    for arrow in scene.arrows:
        tail, head, _ = tied(arrow, want.lines)
        ties[tail].add(head)
        ties[head].add(tail)
    return out | tidy(scene.shapes, ties) | {"fits": fits(scene)}


def sequence(scene, want):
    out = {"boxes": "", "texts": "", "arrows": "", "extra": "", "overlap": "", "order": "", "fits": fits(scene)}
    heads = {}
    for name in want.who:
        found = [s for s in scene.shapes if scene.label(s) == same(name)] or [t for t in scene.loose if words_of(t) == same(name)]
        if not found:
            return out | {"texts": f"nobody is called {name!r}"}
        heads[name] = middle(min(found, key=lambda e: box(e)[1]))
    # A narrow empty box under a name is where that one is busy: an arrow tied to it is an arrow of that name.
    busy = {s["id"]: n for s in scene.shapes if not scene.label(s) and abs(s["width"]) <= 60 for n in want.who if abs(middle(s)[0] - heads[n][0]) <= NEAR and middle(s)[1] > heads[n][1]}
    if strange := [s for s in scene.shapes if s["id"] not in busy and scene.label(s) not in {same(n) for n in want.who}]:
        out["boxes"] = f"{len(strange)} shape(s) that are neither a name nor a time of one"
    xs = [heads[n][0] for n in want.who]
    if xs != sorted(xs) or max(h[1] for h in heads.values()) - min(h[1] for h in heads.values()) > NEAR:
        out["order"] = "the names are not in one row, in the order asked for"
    level = lambda a: statistics.mean(y for _, y in path(a))
    arrows = sorted((a for a in scene.arrows if a.get("endArrowhead") or a.get("startArrowhead")), key=level)
    if len(arrows) != len(want.says):
        return out | {"arrows": f"{len(arrows)} messages, not {len(want.says)}"}
    for arrow, (a, b, words) in zip(arrows, want.says):
        start, end = ends(arrow)
        if not arrow.get("endArrowhead"):
            start, end = end, start
        tail, head, _ = tied(arrow, False)
        there = lambda at, holder, n: busy.get(holder) == n or abs(at[0] - heads[n][0]) <= 40
        if not there(start, tail, a) or not there(end, head, b):
            out["arrows"] = out["arrows"] or f"the message {words!r} does not go from {a} to {b}"
        if scene.label(arrow) != same(words):
            out["texts"] = out["texts"] or f"a message says {scene.label(arrow)!r}, not {words!r}"
    gaps = [level(b) - level(a) for a, b in zip(arrows, arrows[1:])]
    if gaps and min(gaps) < 20:
        out["overlap"] = "two messages at the same height"
    return out


def grade(elements, want, before=None, changed=()):
    scene = Scene(elements)
    out = (graph if isinstance(want, Graph) else sequence)(scene, want)
    if before is not None:
        out["kept"] = kept(scene, before, changed)
    return out


def draw(want, step=(260, 0), size=(180, 80), at=(100, 100)):
    """A right drawing of a graph, as Excalidraw keeps it: for the test of the grader and for scenes that are there before."""
    out, where = [], {}
    places = {name: (at[0] + step[0] * i, at[1] + step[1] * i) for i, name in enumerate(want.nodes)}
    for name, value in want.nodes.items():
        text, shape = (value, "rectangle") if isinstance(value, str) else value
        out += shape_of(f"n-{name}", text, shape or "rectangle", *places[name], *size)
        where[name] = places[name]
    for i, edge in enumerate(want.edges):
        a, b, words = (*edge, "")[:3]
        out += arrow_of(f"e-{i}", next(e for e in out if e["id"] == f"n-{a}"), next(e for e in out if e["id"] == f"n-{b}"), words)
    return out


COMMON = {"angle": 0, "strokeColor": "#1e1e1e", "backgroundColor": "transparent", "fillStyle": "solid", "strokeWidth": 2, "strokeStyle": "solid", "roughness": 1, "opacity": 100, "groupIds": [], "frameId": None,
          "roundness": None, "seed": 1, "version": 1, "versionNonce": 1, "isDeleted": False, "boundElements": [], "updated": 1, "link": None, "locked": False}


def text_of(id, text, x, y, holder=None):
    lines = text.split("\n")
    width, height = 9.6 * max(map(len, lines)), 25 * len(lines)
    return COMMON | {"id": id, "type": "text", "x": x - width / 2, "y": y - height / 2, "width": width, "height": height, "text": text, "originalText": text, "fontSize": 20, "fontFamily": 5, "textAlign": "center",
                     "verticalAlign": "middle", "containerId": holder, "autoResize": True, "lineHeight": 1.25}


def shape_of(id, text, shape, x, y, width=180, height=80):
    return [COMMON | {"id": id, "type": shape, "x": x, "y": y, "width": width, "height": height, "boundElements": [{"type": "text", "id": id + "-t"}]}, text_of(id + "-t", text, x + width / 2, y + height / 2, id)]


def arrow_of(id, a, b, words=""):
    """From the edge of one shape to the edge of the other, tied to both."""
    (ax, ay), (bx, by) = middle(a), middle(b)
    if abs(bx - ax) >= abs(by - ay):
        way = 1 if bx > ax else -1
        start, end = (ax + way * (a["width"] / 2 + 5), ay), (bx - way * (b["width"] / 2 + 5), by)
    else:
        way = 1 if by > ay else -1
        start, end = (ax, ay + way * (a["height"] / 2 + 5)), (bx, by - way * (b["height"] / 2 + 5))
    for e in (a, b):
        e["boundElements"] = [*e["boundElements"], {"type": "arrow", "id": id}]
    tie = lambda e: {"elementId": e["id"], "focus": 0, "gap": 5}
    line = COMMON | {"id": id, "type": "arrow", "x": start[0], "y": start[1], "width": abs(end[0] - start[0]), "height": abs(end[1] - start[1]), "points": [[0, 0], [end[0] - start[0], end[1] - start[1]]],
                     "startBinding": tie(a), "endBinding": tie(b), "startArrowhead": None, "endArrowhead": "arrow", "elbowed": False, "lastCommittedPoint": None}
    if not words:
        return [line]
    line["boundElements"] = [{"type": "text", "id": id + "-t"}]
    return [line, text_of(id + "-t", words, (start[0] + end[0]) / 2, (start[1] + end[1]) / 2, id)]


def self_test():
    want = Graph({"a": "Navegador", "b": "API", "c": ("Está pago?", "diamond")}, [("a", "b"), ("b", "c", "sim")])
    good, find = draw(want), lambda s, id: next(e for e in s if e["id"] == id)
    clean = grade(good, want, before=good)
    assert not any(clean.values()), clean

    def spoil(name, criterion, change, before=None):
        scene = copy.deepcopy(good)
        scene = change(scene) or scene
        found = grade(scene, want, before=before)
        assert found[criterion], f"{name}: {criterion} let it through: {found}"
        print(f"ok   {name:<28}{criterion:<9}{found[criterion]}")

    swap = lambda s: find(s, "e-0").update(startBinding=find(s, "e-0")["endBinding"], endBinding=find(s, "e-0")["startBinding"])
    spoil("a letter without its accent", "texts", lambda s: find(s, "n-c-t").update(originalText="Esta pago?", text="Esta pago?"))
    spoil("a box is missing", "boxes", lambda s: [e for e in s if not e["id"].startswith("n-c")])
    spoil("a box too many", "boxes", lambda s: s + shape_of("x", "Extra", "rectangle", 100, 400))
    spoil("the wrong shape", "boxes", lambda s: find(s, "n-c").update(type="rectangle"))
    spoil("the arrow goes the wrong way", "arrows", swap)
    spoil("the arrow is not tied", "arrows", lambda s: find(s, "e-1").update(endBinding=None))
    spoil("the arrow has no head", "arrows", lambda s: find(s, "e-0").update(endArrowhead=None))
    spoil("the arrow lost its words", "arrows", lambda s: [e for e in s if e["id"] != "e-1-t"])
    spoil("an arrow nobody asked for", "arrows", lambda s: s + arrow_of("y", find(s, "n-a"), find(s, "n-b")))
    spoil("a loose text", "extra", lambda s: s + [text_of("z", "oi", 300, 500)])
    spoil("a scribble", "extra", lambda s: s + [COMMON | {"id": "f", "type": "freedraw", "x": 0, "y": 0, "width": 5, "height": 5, "points": [[0, 0]]}])
    spoil("two boxes on top", "overlap", lambda s: find(s, "n-b").update(x=140))
    spoil("one box out of line", "order", lambda s: find(s, "n-b").update(y=170))
    spoil("uneven room", "order", lambda s: find(s, "n-c").update(x=900))
    spoil("a text larger than its box", "fits", lambda s: find(s, "n-a-t").update(width=400, x=0))
    spoil("what was there moved", "kept", lambda s: find(s, "n-a").update(x=90), before=good)
    spoil("what was there is gone", "kept", lambda s: [e for e in s if e["id"] != "n-a"], before=good)
    spoil("what was there changed colour", "kept", lambda s: find(s, "n-a").update(strokeColor="#f00"), before=good)
    deleted = copy.deepcopy(good) + [e | {"isDeleted": True} for e in shape_of("d", "Apagada", "rectangle", 0, 0)]
    assert not any(grade(deleted, want).values()), "what was deleted counts"
    turned = copy.deepcopy(good)
    swap(turned)
    find(turned, "e-0").update(startArrowhead="arrow", endArrowhead=None)
    assert not any(grade(turned, want).values()), "an arrow drawn from its head to its tail is right too"
    who = Sequence(["Cliente", "Loja"], [("Cliente", "Loja", "pede"), ("Loja", "Cliente", "confirma")])
    line = lambda id, y, x0, x1, words: [COMMON | {"id": id, "type": "arrow", "x": x0, "y": y, "width": 260, "height": 0, "points": [[0, 0], [x1 - x0, 0]], "endArrowhead": "arrow", "startArrowhead": None}, text_of(id + "t", words, (x0 + x1) / 2, y - 14, id)]
    talk = shape_of("a", "Cliente", "rectangle", 100, 100) + shape_of("b", "Loja", "rectangle", 360, 100) + line("m1", 260, 190, 450, "pede") + line("m2", 330, 450, 190, "confirma")
    assert not any(grade(talk, who).values()), grade(talk, who)
    assert grade(talk, Sequence(who.who, who.says[::-1]))["arrows"], "messages in the wrong order got through"
    slim = lambda id, x, y: COMMON | {"id": id, "type": "rectangle", "x": x - 25, "y": y, "width": 50, "height": 120}
    busy = talk + [slim("ba", 190, 240), slim("bb", 450, 240)]
    next(e for e in busy if e["id"] == "m1").update(x=215, points=[[0, 0], [210, 0]], startBinding={"elementId": "ba"}, endBinding={"elementId": "bb"})
    assert not any(grade(busy, who).values()), grade(busy, who)
    assert grade(talk + [slim("bc", 320, 240)], who)["boxes"], "a box under nobody got through"
    pasted = [e | {"id": "new-" + e["id"], "containerId": e.get("containerId") and "new-" + e["containerId"], "startBinding": e.get("startBinding") and {"elementId": "new-" + e["startBinding"]["elementId"]},
                   "endBinding": e.get("endBinding") and {"elementId": "new-" + e["endBinding"]["elementId"]}} for e in copy.deepcopy(good)]
    assert not any(grade(pasted, want, before=good).values()), grade(pasted, want, before=good)
    tree = Graph({"p": "Direção", "a": "Vendas", "b": "Obras"}, [("p", "a"), ("p", "b")])
    boxes = shape_of("n-p", "Direção", "rectangle", 230, 100) + shape_of("n-a", "Vendas", "rectangle", 100, 300) + shape_of("n-b", "Obras", "rectangle", 360, 300)
    at = lambda id: next(e for e in boxes if e["id"] == id)
    boxes += arrow_of("e-0", at("n-p"), at("n-a")) + arrow_of("e-1", at("n-p"), at("n-b"))
    assert not any(grade(boxes, tree).values()), grade(boxes, tree)
    print("ok   the right drawings pass")


if __name__ == "__main__":
    self_test()
