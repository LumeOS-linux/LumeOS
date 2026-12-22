"""What each field says of itself in the tree: role, SINGLE_LINE, MULTI_LINE, EDITABLE, FOCUSABLE and height. Nothing is typed and
nothing passes or fails: it is a reading. "one" is a field of many lines that is one line high, as the box of a chat."""
import re

import arena as lab
from cases import Case
from look_cases import reader


def read(run):
    lab.time.sleep(1)
    here, found = run.arena, {}
    kids, role, name, state = reader(here)
    ask = reader(here, True)
    level, n = [f for a in kids("org.a11y.atspi.Registry", "/org/a11y/atspi/accessible/root") for f in kids(*a)], 0
    while level and n < 500:
        n += 1
        who, path = level.pop(0)
        bits = state(who, path)
        if bits >> 7 & 1 or "text" in role(who, path) or "entry" in role(who, path):
            size = re.findall(r"-?\d+", ask(who, path, "org.a11y.atspi.Component.GetExtents", "1").replace("uint32", ""))
            found[name(who, path) or f"(no name {n})"] = {"role": role(who, path), "SINGLE": bits >> 26 & 1, "MULTI": bits >> 17 & 1, "EDITABLE": bits >> 7 & 1, "FOCUSABLE": bits >> 11 & 1, "height": size[3] if len(size) > 3 else size}
        level += kids(who, path)
    run.grade = [found]
    return "" if found else "LAB: no field in the tree"


def case(about, **more):
    return Case(read, script=[{"say": "Pronto."}], say="Diga pronto.", scale=1.0, settled=True, about=about, **more)


CASES = {f"field-{name}": case(name, empty=True, windows=[(program, "")], front="Campos") for name, program in (("qt", "menu-fieldsqt"), ("gtk3", "menu-fields"), ("gtk4", "menu-fields4"))}
CASES["field-page"] = case("a page in Chrome", pages=["campos.html"])
