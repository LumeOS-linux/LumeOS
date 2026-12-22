"""One file with what proves the box after a change of it: a few cases of several others."""
from closed_cases import CASES as CLOSED
from long_cases import CASES as LONG
from place_cases import CASES as PLACE
from private_cases import CASES as PRIVATE

CASES = {**{k: PLACE[k] for k in ("place-files",)}, **{k: CLOSED[k] for k in ("closed-page", "closed-gtk-chosen")}, **{k: LONG[k] for k in ("long30-gtk3-02", "long30-qt-03", "long30-gtk4-05")}, **PRIVATE}
