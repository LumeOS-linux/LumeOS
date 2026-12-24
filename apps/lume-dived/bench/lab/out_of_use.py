"""Labs of before the Dive that only its own window may give orders to. They would say "it did not act" of a Dive that is well."""
import sys

WHY = {
    "client": "it asks as a program from outside, and the Dive acts only for its own window (`peer.rs`)",
    "off": "it turns the Dive on without saying for which safety version, and the Dive comes up off where the settings it copies do not say it either",
    "voice": "it speaks, and the voice of the Dive is off (`VOICE_READY`)",
    "place": "it may run a lume-dived that is not the installed one, and a lume-comp may turn that one down",
}


def refuse(lab, *why):
    """Call it as the lab begins, not as it is imported: `hud.py` and `monitors.py` use what `run.py` has."""
    said = "; ".join(WHY[w] for w in why)
    sys.exit(f"NOT RUN: {lab} does not fit the Dive of now, and what it would say proves nothing: {said}. Nothing was started. Use bench.py, which asks as the window does.")
