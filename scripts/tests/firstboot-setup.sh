#!/usr/bin/env bash
# Sandboxed test suite for scripts/lume-firstboot-setup and data/xdg/lumeos-mimeapps*.list.
# Creates its own isolated temporary directories and stubs all external session
# tools (gsettings, xdg-user-dirs-update, lume-accent-sync, lume-cosmic-theme)
# so the live user session and real HOME are never touched.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="$REPO_ROOT/scripts/lume-firstboot-setup"
MIMEAPPS="$REPO_ROOT/data/xdg/lumeos-mimeapps.list"
MIMEAPPS_VIEWER="$REPO_ROOT/data/xdg/lumeos-mimeapps.viewer.list"

bash -n "$SCRIPT"
echo "[OK] bash -n scripts/lume-firstboot-setup"

bash -n "$0"
echo "[OK] bash -n scripts/tests/firstboot-setup.sh"

if command -v shellcheck >/dev/null 2>&1; then
    shellcheck -S warning "$SCRIPT" "$0"
    echo "[OK] shellcheck -S warning"
else
    echo "[SKIP] shellcheck not installed"
fi

WORK=$(mktemp -d "${TMPDIR:-/tmp}/lume-firstboot-test.XXXXXX")
cleanup() {
    chmod -R u+w "$WORK" 2>/dev/null || true
    rm -rf "$WORK"
}
trap cleanup EXIT

exec python3 - "$REPO_ROOT" "$SCRIPT" "$MIMEAPPS" "$MIMEAPPS_VIEWER" "$WORK" <<'PY'
import json
import os
import subprocess
import sys
from pathlib import Path

repo_root = Path(sys.argv[1])
script = Path(sys.argv[2])
mimeapps = Path(sys.argv[3])
mimeapps_viewer = Path(sys.argv[4])
work = Path(sys.argv[5])

assert os.access(script, os.X_OK), f"{script} must be executable"


def make_stub_bin(case_dir: Path, initial_gsettings: dict[str, str]) -> tuple[Path, Path, Path]:
    stub_dir = case_dir / "bin"
    stub_dir.mkdir(parents=True, exist_ok=True)
    gs_state = case_dir / "gsettings.json"
    gs_state.write_text(json.dumps(initial_gsettings), encoding="utf-8")
    calls_log = case_dir / "calls.log"

    gs_stub = stub_dir / "gsettings"
    gs_stub.write_text(
        f"""#!/usr/bin/env python3
import json, sys
from pathlib import Path
state_path = Path({str(gs_state)!r})
log_path = Path({str(calls_log)!r})
with log_path.open("a", encoding="utf-8") as lf:
    lf.write("gsettings " + " ".join(sys.argv[1:]) + "\\n")
data = json.loads(state_path.read_text(encoding="utf-8"))
cmd = sys.argv[1]
if cmd == "get":
    key = f"{{sys.argv[2]}} {{sys.argv[3]}}"
    val = data.get(key, "")
    if val:
        print(f"'{{val}}'")
    sys.exit(0)
if cmd == "set":
    key = f"{{sys.argv[2]}} {{sys.argv[3]}}"
    data[key] = sys.argv[4]
    state_path.write_text(json.dumps(data), encoding="utf-8")
    sys.exit(0)
sys.exit(1)
""",
        encoding="utf-8",
    )
    gs_stub.chmod(0o755)

    xdg_stub = stub_dir / "xdg-user-dirs-update"
    xdg_stub.write_text(
        f"""#!/usr/bin/env bash
set -euo pipefail
printf 'xdg-user-dirs-update\\n' >> {str(calls_log)!r}
for d in Desktop Downloads Templates Public Documents Music Pictures Videos; do
    mkdir -p "$HOME/$d"
done
mkdir -p "${{XDG_CONFIG_HOME:-$HOME/.config}}"
printf 'XDG_DOWNLOAD_DIR="$HOME/Downloads"\\n' > "${{XDG_CONFIG_HOME:-$HOME/.config}}/user-dirs.dirs"
""",
        encoding="utf-8",
    )
    xdg_stub.chmod(0o755)

    # lume-accent-sync logs the accent it sees in settings.json when invoked
    accent_stub = stub_dir / "lume-accent-sync"
    accent_stub.write_text(
        f"""#!/usr/bin/env python3
import json, os
from pathlib import Path
cfg = Path(os.environ.get("XDG_CONFIG_HOME", os.path.expanduser("~/.config"))) / "lumeos" / "settings.json"
acc = ""
try:
    acc = json.loads(cfg.read_text(encoding="utf-8")).get("accent", "")
except Exception:
    pass
with Path({str(calls_log)!r}).open("a", encoding="utf-8") as lf:
    lf.write(f"lume-accent-sync accent={{acc}}\\n")
""",
        encoding="utf-8",
    )
    accent_stub.chmod(0o755)

    cosmic_stub = stub_dir / "lume-cosmic-theme"
    cosmic_stub.write_text(
        f"""#!/usr/bin/env bash
printf 'lume-cosmic-theme\\n' >> {str(calls_log)!r}
""",
        encoding="utf-8",
    )
    cosmic_stub.chmod(0o755)

    return stub_dir, gs_state, calls_log


def base_env(
    case_dir: Path,
    stub_dir: Path,
    home_name: str = "home",
    extra: dict[str, str] | None = None,
) -> dict[str, str]:
    home = case_dir / home_name
    home.mkdir(parents=True, exist_ok=True)
    env = {
        "PATH": f"{stub_dir}:/usr/bin:/bin",
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "XDG_STATE_HOME": str(home / ".local" / "state"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "LUME_FIRSTBOOT_APP_DIRS": str(case_dir / "applications"),
        "LUME_FIRSTBOOT_ICON_DIRS": str(case_dir / "icons"),
    }
    if extra:
        env.update(extra)
    return env


def run_script(env: dict[str, str], *args: str) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(script), *args],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


def validate_touchpad_ron(text: str) -> None:
    """Validate RON matches cosmic_comp_config::input::InputConfig exactly."""
    stripped = text.strip()
    assert stripped.startswith("(") and stripped.endswith(")"), f"Not a RON struct: {text!r}"
    depth = 0
    for ch in stripped:
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            assert depth >= 0, "Unbalanced ')' in RON"
    assert depth == 0, "Unbalanced '(' in RON"

    required_tokens = [
        "state: Enabled,",
        "click_method: Some(Clickfinger),",
        "disable_while_typing: Some(true),",
        "scroll_config: Some((",
        "method: Some(TwoFinger),",
        "natural_scroll: Some(true),",
        "scroll_button: None,",
        "scroll_factor: None,",
        "tap_config: Some((",
        "enabled: true,",
        "button_map: Some(LeftRightMiddle),",
        "drag: true,",
        "drag_lock: false,",
    ]
    for tok in required_tokens:
        assert tok in stripped, f"Missing expected InputConfig RON token {tok!r} in:\n{stripped}"


def assert_no_tmp_files(directory: Path) -> None:
    if not directory.exists():
        return
    leftovers = [p.name for p in directory.iterdir() if ".tmp" in p.name or p.name.startswith(".firstboot")]
    assert not leftovers, f"Leftover temp files in {directory}: {leftovers}"


def desktop_mimes(rel_path: str) -> list[str]:
    p = repo_root / rel_path
    for line in p.read_text(encoding="utf-8").splitlines():
        if line.startswith("MimeType="):
            return [m.strip() for m in line.split("=", 1)[1].split(";") if m.strip()]
    raise AssertionError(f"No MimeType= in {p}")


def parse_mime_lines(text: str, require_header: bool) -> dict[str, str]:
    result: dict[str, str] = {}
    saw_header = False
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("["):
            assert require_header, f"Unexpected section header in fragment: {line!r}"
            assert line == "[Default Applications]", f"Unexpected section: {line!r}"
            assert not saw_header, "Duplicate [Default Applications] header"
            saw_header = True
            continue
        if require_header:
            assert saw_header, f"Entry before [Default Applications]: {line!r}"
        assert "=" in line, f"Malformed mimeapps line: {line!r}"
        k, v = line.split("=", 1)
        assert "/" in k, f"Invalid MIME type {k!r}"
        assert v.endswith(".desktop;"), f"Expected .desktop; target in {line!r}"
        assert k not in result, f"Duplicate MIME entry {k!r}"
        result[k] = v
    if require_header:
        assert saw_header, "Missing [Default Applications]"
    return result


# ---------------------------------------------------------------------------
# Test 0 (A5 + A7): lumeos-mimeapps.list + lumeos-mimeapps.viewer.list
# ---------------------------------------------------------------------------
assert mimeapps.is_file(), f"Missing {mimeapps}"
assert mimeapps_viewer.is_file(), f"Missing {mimeapps_viewer}"

main_text = mimeapps.read_text(encoding="utf-8")
viewer_text = mimeapps_viewer.read_text(encoding="utf-8")
assert "lumeos-mimeapps.viewer.list" in main_text
assert "/etc/xdg/lumeos-mimeapps.list" in main_text
assert "~/.config/lumeos-mimeapps.list" in main_text

main_map = parse_mime_lines(main_text, require_header=True)
viewer_map = parse_mime_lines(viewer_text, require_header=False)

assert "org.lumeos.Viewer.desktop;" not in main_map.values(), "Base mimeapps must not reference Viewer"
assert set(viewer_map.values()) == {"org.lumeos.Viewer.desktop;"}
assert not (set(main_map.keys()) & set(viewer_map.keys())), "Overlap between base and viewer fragment"

expected_main = {}
for target, rel in (
    ("org.lumeos.Files.desktop;", "apps/lume-files/data/org.lumeos.Files.desktop"),
    ("org.lumeos.Edit.desktop;", "apps/lume-edit/data/org.lumeos.Edit.desktop"),
    ("org.lumeos.Player.desktop;", "apps/lume-player/data/org.lumeos.Player.desktop"),
):
    for m in desktop_mimes(rel):
        expected_main[m] = target
assert main_map == expected_main, (
    f"Base mimeapps mismatch: missing={set(expected_main)-set(main_map)}, extra={set(main_map)-set(expected_main)}"
)

expected_viewer = {m: "org.lumeos.Viewer.desktop;" for m in desktop_mimes("apps/lume-viewer/data/org.lumeos.Viewer.desktop")}
assert viewer_map == expected_viewer, (
    f"Viewer fragment mismatch: missing={set(expected_viewer)-set(viewer_map)}, extra={set(viewer_map)-set(expected_viewer)}"
)

# Concatenating base + viewer fragment produces a valid single-section mimeapps file
combined_map = parse_mime_lines(main_text + viewer_text, require_header=True)
assert len(combined_map) == len(main_map) + len(viewer_map)
for forbidden in ("x-scheme-handler/http", "x-scheme-handler/https", "text/html"):
    assert forbidden not in combined_map, f"Must not hijack {forbidden}"
print(f"[OK] Test 0 (A5+A7): mimeapps base ({len(main_map)}) + viewer fragment ({len(viewer_map)}) 100% aligned with .desktop files")

# ---------------------------------------------------------------------------
# Test 1 (E4 + A4 + A8): Fresh boot from real minimal install.sh seed {"theme": "dark"}
# ---------------------------------------------------------------------------
c1 = work / "case1-fresh-e4"
stub1, gs1, log1 = make_stub_bin(
    c1,
    {
        "org.gnome.desktop.interface color-scheme": "default",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env1 = base_env(c1, stub1)
home1 = Path(env1["HOME"])

(c1 / "icons" / "lume-tahoe-dark").mkdir(parents=True)
(c1 / "icons" / "lume-tahoe-dark" / "index.theme").write_text("[Icon Theme]\nName=lume-tahoe-dark\n", encoding="utf-8")

(c1 / "applications").mkdir(parents=True)
(c1 / "applications" / "firefox.desktop").write_text(
    "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nStartupWMClass=firefox\n",
    encoding="utf-8",
)

settings1 = home1 / ".config" / "lumeos" / "settings.json"
settings1.parent.mkdir(parents=True)
settings1.write_text('{\n  "theme": "dark"\n}\n', encoding="utf-8")

res1 = run_script(env1)
assert res1.returncode == 0, f"Case 1 failed: {res1.stderr}"

for d in ("Desktop", "Downloads", "Documents", "Music", "Pictures", "Videos"):
    assert (home1 / d).is_dir(), f"Missing XDG user dir {d}"

gs1_data = json.loads(gs1.read_text(encoding="utf-8"))
assert gs1_data["org.gnome.desktop.interface color-scheme"] == "prefer-dark"
assert gs1_data["org.gnome.desktop.interface icon-theme"] == "lume-tahoe-dark"

for ver in ("gtk-3.0", "gtk-4.0"):
    ini = home1 / ".config" / ver / "settings.ini"
    assert ini.is_file(), f"Missing {ini}"
    txt = ini.read_text(encoding="utf-8")
    assert "[Settings]" in txt
    assert "gtk-application-prefer-dark-theme=1" in txt
    assert "gtk-icon-theme-name=lume-tahoe-dark" in txt

assert (home1 / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1" / "is_dark").read_text() == "true"
# A1: never create ~/.cache/lumeos/color-scheme
assert not (home1 / ".cache" / "lumeos" / "color-scheme").exists(), "Must not create cache color-scheme"

calls1 = log1.read_text(encoding="utf-8").splitlines()
assert "xdg-user-dirs-update" in calls1
assert "lume-accent-sync accent=" in calls1, f"lume-accent-sync did not run on an account without an accent: {calls1}"
assert "lume-cosmic-theme" in calls1

# A3: xkb_config must NOT be written; input_touchpad MUST be valid RON
comp1 = home1 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1"
assert not (comp1 / "xkb_config").exists(), "A3 violation: xkb_config must not be written"
validate_touchpad_ron((comp1 / "input_touchpad").read_text(encoding="utf-8"))

# A4 + A8: full default dock + firefox + no accent, seeded from {"theme": "dark"}
s1_after = json.loads(settings1.read_text(encoding="utf-8"))
assert s1_after["theme"] == "dark"
assert "accent" not in s1_after, "the factory accent is never written"
assert s1_after["dock_favorites"] == [
    "org.lumeos.files",
    "firefox",
    "org.lumeos.term",
    "org.lumeos.settings",
    "org.lumeos.monitor",
], f"Unexpected dock_favorites: {s1_after['dock_favorites']}"
assert_no_tmp_files(settings1.parent)
assert_no_tmp_files(comp1)

stamp1 = home1 / ".local" / "state" / "lumeos" / "firstboot-v1.done"
assert stamp1.is_file() and "mode=seeded" in stamp1.read_text(encoding="utf-8")
assert_no_tmp_files(stamp1.parent)
print("[OK] Test 1 (E4+A4+A8): fresh boot from {\"theme\": \"dark\"} seeds dock+firefox, no accent, dark theme, touchpad, stamp")

# ---------------------------------------------------------------------------
# Test 2: Idempotency (second run exits immediately without running anything)
# ---------------------------------------------------------------------------
log1.write_text("", encoding="utf-8")
res2 = run_script(env1)
assert res2.returncode == 0, f"Case 2 failed: {res2.stderr}"
assert log1.read_text(encoding="utf-8") == "", f"Second run was not a no-op: {log1.read_text()!r}"
print("[OK] Test 2: idempotency (second run is an immediate no-op)")

# ---------------------------------------------------------------------------
# Test 3 (E1 — A1): Color-scheme precedence (gsettings -> CosmicTheme.Mode -> settings.json -> dark)
# ---------------------------------------------------------------------------
# E1a: gsettings=prefer-light, settings.json without "theme", no GTK settings.ini
c_e1a = work / "case3-e1a-light-gsettings"
stub_e1a, gs_e1a, _ = make_stub_bin(
    c_e1a,
    {
        "org.gnome.desktop.interface color-scheme": "prefer-light",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env_e1a = base_env(c_e1a, stub_e1a)
home_e1a = Path(env_e1a["HOME"])
for name in ("lume-tahoe-dark", "lume-tahoe-light"):
    (c_e1a / "icons" / name).mkdir(parents=True)
    (c_e1a / "icons" / name / "index.theme").write_text(f"[Icon Theme]\nName={name}\n", encoding="utf-8")
settings_e1a = home_e1a / ".config" / "lumeos" / "settings.json"
settings_e1a.parent.mkdir(parents=True)
settings_e1a.write_text("{}\n", encoding="utf-8")

res_e1a = run_script(env_e1a)
assert res_e1a.returncode == 0, f"E1a failed: {res_e1a.stderr}"
for ver in ("gtk-3.0", "gtk-4.0"):
    txt = (home_e1a / ".config" / ver / "settings.ini").read_text(encoding="utf-8")
    assert "gtk-application-prefer-dark-theme=0" in txt, f"E1a regression in {ver}: {txt}"
    assert "gtk-icon-theme-name=lume-tahoe-light" in txt, f"E1a dark icon regression in {ver}: {txt}"
assert (home_e1a / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1" / "is_dark").read_text() == "false"
assert not (home_e1a / ".cache" / "lumeos" / "color-scheme").exists()
gs_e1a_data = json.loads(gs_e1a.read_text(encoding="utf-8"))
assert gs_e1a_data["org.gnome.desktop.interface color-scheme"] == "prefer-light"
assert gs_e1a_data["org.gnome.desktop.interface icon-theme"] == "lume-tahoe-light"

# E1b: gsettings=default, CosmicTheme.Mode/v1/is_dark=false beats settings.json theme=dark
c_e1b = work / "case3-e1b-cosmic-mode"
stub_e1b, gs_e1b, _ = make_stub_bin(
    c_e1b,
    {
        "org.gnome.desktop.interface color-scheme": "default",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env_e1b = base_env(c_e1b, stub_e1b)
home_e1b = Path(env_e1b["HOME"])
mode_e1b = home_e1b / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1"
mode_e1b.mkdir(parents=True)
(mode_e1b / "is_dark").write_text("false\n", encoding="utf-8")
settings_e1b = home_e1b / ".config" / "lumeos" / "settings.json"
settings_e1b.parent.mkdir(parents=True)
settings_e1b.write_text('{"theme": "dark"}\n', encoding="utf-8")

res_e1b = run_script(env_e1b)
assert res_e1b.returncode == 0, f"E1b failed: {res_e1b.stderr}"
assert json.loads(gs_e1b.read_text(encoding="utf-8"))["org.gnome.desktop.interface color-scheme"] == "prefer-light"
assert "gtk-application-prefer-dark-theme=0" in (home_e1b / ".config" / "gtk-3.0" / "settings.ini").read_text()
assert not (home_e1b / ".cache" / "lumeos" / "color-scheme").exists()
print("[OK] Test 3 (E1/A1): gsettings -> CosmicTheme.Mode -> settings.json precedence, no cache color-scheme")

# ---------------------------------------------------------------------------
# Test 4 (E2 — A2): Existing account without stamp is ADOPTED (nothing seeded!)
# ---------------------------------------------------------------------------
for label, setup_fn in (
    ("cosmic-comp-file", lambda h: (h / ".config/cosmic/com.system76.CosmicComp/v1/outputs").write_text("[]\n")),
    ("settings-extra-key", lambda h: (h / ".config/lumeos/settings.json").write_text('{"blur_enabled": false}\n')),
    ("state-lumeos-content", lambda h: (h / ".local/state/lumeos/session.state").write_text("used\n")),
):
    c_e2 = work / f"case4-e2-{label}"
    stub_e2, gs_e2, log_e2 = make_stub_bin(
        c_e2,
        {
            "org.gnome.desktop.interface color-scheme": "default",
            "org.gnome.desktop.interface icon-theme": "Adwaita",
        },
    )
    env_e2 = base_env(c_e2, stub_e2)
    home_e2 = Path(env_e2["HOME"])
    (home_e2 / ".config/cosmic/com.system76.CosmicComp/v1").mkdir(parents=True)
    (home_e2 / ".config/lumeos").mkdir(parents=True)
    (home_e2 / ".local/state/lumeos").mkdir(parents=True)
    (c_e2 / "icons" / "lume-tahoe-dark").mkdir(parents=True)
    (c_e2 / "icons" / "lume-tahoe-dark" / "index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
    (c_e2 / "applications").mkdir(parents=True)
    (c_e2 / "applications" / "firefox.desktop").write_text("[Desktop Entry]\nName=Firefox\n", encoding="utf-8")

    setup_fn(home_e2)
    res_e2 = run_script(env_e2)
    assert res_e2.returncode == 0, f"E2 ({label}) failed: {res_e2.stderr}"
    # Must adopt only: stamp written, ZERO seeding!
    stamp_e2 = home_e2 / ".local/state/lumeos/firstboot-v1.done"
    assert stamp_e2.is_file() and "mode=adopted" in stamp_e2.read_text(encoding="utf-8")
    assert not (home_e2 / ".config/cosmic/com.system76.CosmicComp/v1/input_touchpad").exists(), f"E2 ({label}): created input_touchpad"
    assert not (home_e2 / ".config/gtk-3.0/settings.ini").exists(), f"E2 ({label}): created gtk-3.0"
    assert not (home_e2 / ".config/gtk-4.0/settings.ini").exists(), f"E2 ({label}): created gtk-4.0"
    assert not (home_e2 / ".config/cosmic/com.system76.CosmicTheme.Mode/v1/is_dark").exists(), f"E2 ({label}): created is_dark"
    assert not (home_e2 / ".cache/lumeos/color-scheme").exists()
    assert not log_e2.exists() or log_e2.read_text(encoding="utf-8") == "", f"E2 ({label}): ran tools during adoption"
    gs_e2_data = json.loads(gs_e2.read_text(encoding="utf-8"))
    assert gs_e2_data["org.gnome.desktop.interface color-scheme"] == "default"
    assert gs_e2_data["org.gnome.desktop.interface icon-theme"] == "Adwaita"

# Full gr08 simulation: preserved byte-for-byte on both normal run AND --force
c_gr = work / "case4-gr08"
stub_gr, gs_gr, log_gr = make_stub_bin(
    c_gr,
    {
        "org.gnome.desktop.interface color-scheme": "prefer-light",
        "org.gnome.desktop.interface icon-theme": "WhiteSur-yaru-dark",
    },
)
env_gr = base_env(c_gr, stub_gr)
home_gr = Path(env_gr["HOME"])
(c_gr / "icons" / "lume-tahoe-dark").mkdir(parents=True)
(c_gr / "icons" / "lume-tahoe-dark" / "index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
(c_gr / "applications").mkdir(parents=True)
(c_gr / "applications" / "firefox.desktop").write_text("[Desktop Entry]\nName=Firefox\n", encoding="utf-8")

comp_gr = home_gr / ".config/cosmic/com.system76.CosmicComp/v1"
comp_gr.mkdir(parents=True)
orig_xkb = '(\n    rules: "",\n    model: "pc105",\n    layout: "custom",\n    variant: "backslash_p",\n    options: None,\n    repeat_delay: 250,\n    repeat_rate: 35,\n)\n'
orig_tp = '(\n    state: Enabled,\n    tap_config: Some((\n        enabled: false,\n        button_map: Some(LeftRightMiddle),\n        drag: false,\n        drag_lock: false,\n    )),\n)\n'
(comp_gr / "xkb_config").write_text(orig_xkb, encoding="utf-8")
(comp_gr / "input_touchpad").write_text(orig_tp, encoding="utf-8")
mode_gr = home_gr / ".config/cosmic/com.system76.CosmicTheme.Mode/v1"
mode_gr.mkdir(parents=True)
(mode_gr / "is_dark").write_text("false", encoding="utf-8")
orig_gtk3 = "[Settings]\ngtk-theme-name=MacTahoe-Dark\ngtk-application-prefer-dark-theme=0\n"
orig_gtk4 = "[Settings]\ngtk-font-name=SF Pro Text 10\n"
(home_gr / ".config/gtk-3.0").mkdir(parents=True)
(home_gr / ".config/gtk-4.0").mkdir(parents=True)
(home_gr / ".config/gtk-3.0/settings.ini").write_text(orig_gtk3, encoding="utf-8")
(home_gr / ".config/gtk-4.0/settings.ini").write_text(orig_gtk4, encoding="utf-8")
(home_gr / ".config/user-dirs.dirs").write_text('XDG_DOWNLOAD_DIR="$HOME/Downloads"\n', encoding="utf-8")
orig_settings = (
    json.dumps(
        {
            "accent": "#3E86BE",
            "dock_favorites": ["asterly-pyxis", "google-chrome", "org.lumeos.term", "org.lumeos.files"],
        },
        indent=2,
    )
    + "\n"
)
settings_gr = home_gr / ".config/lumeos/settings.json"
settings_gr.parent.mkdir(parents=True)
settings_gr.write_text(orig_settings, encoding="utf-8")

for args in ((), ("--force",)):
    res_gr = run_script(env_gr, *args)
    assert res_gr.returncode == 0, f"gr08 ({args}) failed: {res_gr.stderr}"
    assert (comp_gr / "xkb_config").read_text(encoding="utf-8") == orig_xkb
    assert (comp_gr / "input_touchpad").read_text(encoding="utf-8") == orig_tp
    assert (mode_gr / "is_dark").read_text(encoding="utf-8") == "false"
    assert (home_gr / ".config/gtk-3.0/settings.ini").read_text(encoding="utf-8") == orig_gtk3
    assert (home_gr / ".config/gtk-4.0/settings.ini").read_text(encoding="utf-8") == orig_gtk4
    assert settings_gr.read_text(encoding="utf-8") == orig_settings
    assert not (home_gr / ".cache/lumeos/color-scheme").exists()
    gs_gr_data = json.loads(gs_gr.read_text(encoding="utf-8"))
    assert gs_gr_data["org.gnome.desktop.interface color-scheme"] == "prefer-light"
    assert gs_gr_data["org.gnome.desktop.interface icon-theme"] == "WhiteSur-yaru-dark"
    # A11: user-dirs.dirs existed so xdg-user-dirs-update was never run even with --force
    if log_gr.exists():
        assert "xdg-user-dirs-update" not in log_gr.read_text(encoding="utf-8").splitlines()
print("[OK] Test 4 (E2/A2+A11): existing accounts adopted without seeding (3 signals + gr08 & --force)")

# ---------------------------------------------------------------------------
# Test 5 (E3 — A3): xkb_config is NEVER created (lume-comp handles fallback dynamically)
# ---------------------------------------------------------------------------
c5 = work / "case5-e3-no-xkb"
stub5, _, _ = make_stub_bin(c5, {"org.gnome.desktop.interface color-scheme": "default"})
env5 = base_env(c5, stub5)
home5 = Path(env5["HOME"])
res5 = run_script(env5)
assert res5.returncode == 0, f"E3 failed: {res5.stderr}"
comp5 = home5 / ".config/cosmic/com.system76.CosmicComp/v1"
assert not (comp5 / "xkb_config").exists(), "E3/A3: xkb_config must never be seeded"
validate_touchpad_ron((comp5 / "input_touchpad").read_text(encoding="utf-8"))
# Brand-new account with no settings.json also gets settings.json created cleanly
s5 = json.loads((home5 / ".config/lumeos/settings.json").read_text(encoding="utf-8"))
assert s5["theme"] == "dark"
assert "accent" not in s5
assert s5["dock_favorites"] == [
    "org.lumeos.files",
    "org.lumeos.term",
    "org.lumeos.settings",
    "org.lumeos.monitor",
]
print("[OK] Test 5 (E3/A3): xkb_config never created; no-browser fresh account seeds 4-item dock")

# ---------------------------------------------------------------------------
# Test 6 (A4 browser priority, bc1a698 seed compatibility, Papirus-Dark & Cosmic fallbacks)
# ---------------------------------------------------------------------------
# 6a: Hidden firefox skipped, google-chrome wins over chromium; Papirus-Dark fallback
c6a = work / "case6a-browser-priority"
stub6a, gs6a, _ = make_stub_bin(
    c6a,
    {"org.gnome.desktop.interface color-scheme": "default", "org.gnome.desktop.interface icon-theme": "Adwaita"},
)
env6a = base_env(c6a, stub6a)
home6a = Path(env6a["HOME"])
(c6a / "icons/Papirus-Dark").mkdir(parents=True)
(c6a / "icons/Papirus-Dark/index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
(c6a / "applications").mkdir(parents=True)
(c6a / "applications/firefox.desktop").write_text("[Desktop Entry]\nName=Firefox\nHidden=true\n", encoding="utf-8")
(c6a / "applications/chromium.desktop").write_text("[Desktop Entry]\nName=Chromium\nStartupWMClass=chromium\n", encoding="utf-8")
(c6a / "applications/google-chrome.desktop").write_text("[Desktop Entry]\nName=Google Chrome\nStartupWMClass=Google-chrome\n", encoding="utf-8")
(home6a / ".config/lumeos").mkdir(parents=True)
(home6a / ".config/lumeos/settings.json").write_text('{"theme": "dark"}\n', encoding="utf-8")

res6a = run_script(env6a)
assert res6a.returncode == 0, f"Case 6a failed: {res6a.stderr}"
s6a = json.loads((home6a / ".config/lumeos/settings.json").read_text(encoding="utf-8"))
assert s6a["dock_favorites"] == [
    "org.lumeos.files",
    "google-chrome",
    "org.lumeos.term",
    "org.lumeos.settings",
    "org.lumeos.monitor",
]
assert json.loads(gs6a.read_text(encoding="utf-8"))["org.gnome.desktop.interface icon-theme"] == "Papirus-Dark"

# 6b: bc1a698 installer seed is recognized as fresh (not adopted) and gets browser and no accent; Cosmic fallback
c6b = work / "case6b-bc1a698-seed"
stub6b, gs6b, _ = make_stub_bin(
    c6b,
    {"org.gnome.desktop.interface color-scheme": "default", "org.gnome.desktop.interface icon-theme": "Adwaita"},
)
env6b = base_env(c6b, stub6b)
home6b = Path(env6b["HOME"])
(c6b / "icons/Cosmic").mkdir(parents=True)
(c6b / "icons/Cosmic/index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
(c6b / "applications").mkdir(parents=True)
(c6b / "applications/org.mozilla.firefox.desktop").write_text(
    "[Desktop Entry]\nName=Firefox\nStartupWMClass=firefox\n",
    encoding="utf-8",
)
(home6b / ".config/lumeos").mkdir(parents=True)
(home6b / ".config/lumeos/settings.json").write_text(
    json.dumps(
        {
            "theme": "dark",
            "blur_enabled": True,
            "dock_favorites": [
                "org.lumeos.files",
                "org.lumeos.term",
                "org.lumeos.settings",
                "org.lumeos.monitor",
                "org.lumeos.edit",
                "org.lumeos.calc",
            ],
        },
        indent=2,
    )
    + "\n",
    encoding="utf-8",
)

res6b = run_script(env6b)
assert res6b.returncode == 0, f"Case 6b failed: {res6b.stderr}"
s6b = json.loads((home6b / ".config/lumeos/settings.json").read_text(encoding="utf-8"))
assert s6b["dock_favorites"][:3] == ["org.lumeos.files", "firefox", "org.lumeos.term"]
assert "accent" not in s6b
assert json.loads(gs6b.read_text(encoding="utf-8"))["org.gnome.desktop.interface icon-theme"] == "Cosmic"
print("[OK] Test 6 (A4): browser priority (google-chrome > chromium, Flatpak firefox), bc1a698 seed & icon fallbacks")

# ---------------------------------------------------------------------------
# Test 7 (E5, E6/A10, E7/A9, resilience, CLI flags)
# ---------------------------------------------------------------------------
# E5: HOME with spaces and accents
c_e5 = work / "case7-e5-spaces"
stub_e5, _, _ = make_stub_bin(c_e5, {"org.gnome.desktop.interface color-scheme": "default"})
env_e5 = base_env(c_e5, stub_e5, home_name="usuário teste")
res_e5 = run_script(env_e5)
assert res_e5.returncode == 0, f"E5 failed: {res_e5.stderr}"
assert (Path(env_e5["HOME"]) / ".local/state/lumeos/firstboot-v1.done").is_file()

# E6 (A10): UTF-8 preserved literally without \uXXXX escaping
c_e6 = work / "case7-e6-utf8"
stub_e6, _, _ = make_stub_bin(c_e6, {"org.gnome.desktop.interface color-scheme": "default"})
env_e6 = base_env(c_e6, stub_e6)
home_e6 = Path(env_e6["HOME"])
(home_e6 / ".config/lumeos").mkdir(parents=True)
(home_e6 / ".config/lumeos/settings.json").write_text('{"label": "Área de Trabalho"}\n', encoding="utf-8")
res_e6 = run_script(env_e6, "--force")
assert res_e6.returncode == 0, f"E6 failed: {res_e6.stderr}"
raw_e6 = (home_e6 / ".config/lumeos/settings.json").read_text(encoding="utf-8")
assert '"Área de Trabalho"' in raw_e6, f"A10: UTF-8 was escaped: {raw_e6!r}"
assert "\\u00c1" not in raw_e6 and "\\u00e1" not in raw_e6

# E7 (A9): Read-only settings dir -> non-fatal warning, no traceback, stamp still written
c_e7 = work / "case7-e7-ro-settings"
stub_e7, _, _ = make_stub_bin(c_e7, {"org.gnome.desktop.interface color-scheme": "default"})
env_e7 = base_env(c_e7, stub_e7)
home_e7 = Path(env_e7["HOME"])
ro_dir = home_e7 / ".config/lumeos"
ro_dir.mkdir(parents=True)
(ro_dir / "settings.json").write_text('{"theme": "dark"}\n', encoding="utf-8")
ro_dir.chmod(0o555)
try:
    res_e7 = run_script(env_e7)
finally:
    ro_dir.chmod(0o755)
assert res_e7.returncode == 0, f"E7/A9 failed with rc={res_e7.returncode}: {res_e7.stderr}"
assert "Traceback" not in res_e7.stderr, f"E7/A9 leaked Python traceback: {res_e7.stderr}"
assert "warning:" in res_e7.stderr.lower(), f"Expected clean warning on stderr, got: {res_e7.stderr!r}"
assert (home_e7 / ".local/state/lumeos/firstboot-v1.done").is_file(), "E7/A9: stamp must still be written"

# Missing optional tools, malformed settings.json, trailing colon XDG_DATA_DIRS, HOME=/, unknown flag
c7m = work / "case7-minimal"
home7m = c7m / "home"
home7m.mkdir(parents=True)
min_bin = c7m / "minbin"
min_bin.mkdir()
for util in ("bash", "mkdir", "mktemp", "chmod", "mv", "rm", "dirname", "basename", "cat", "sed", "date", "tr", "python3"):
    for candidate in (f"/usr/bin/{util}", f"/bin/{util}"):
        if os.path.exists(candidate):
            os.symlink(candidate, min_bin / util)
            break

bad_settings = home7m / ".config/lumeos/settings.json"
bad_settings.parent.mkdir(parents=True)
bad_settings.write_text("{ broken json", encoding="utf-8")

env7m = {
    "PATH": str(min_bin),
    "HOME": str(home7m),
    "XDG_CONFIG_HOME": str(home7m / ".config"),
    "XDG_DATA_HOME": str(home7m / ".local/share"),
    "XDG_STATE_HOME": str(home7m / ".local/state"),
    "XDG_CACHE_HOME": str(home7m / ".cache"),
    "XDG_DATA_DIRS": f"{c7m}/share:",
    "LUME_FIRSTBOOT_ICON_DIRS": str(c7m / "empty-icons"),
}
res7m = run_script(env7m)
assert res7m.returncode == 0, f"Minimal env failed: {res7m.stderr}"
assert bad_settings.read_text(encoding="utf-8") == "{ broken json"
assert_no_tmp_files(bad_settings.parent)
validate_touchpad_ron((home7m / ".config/cosmic/com.system76.CosmicComp/v1/input_touchpad").read_text(encoding="utf-8"))
assert (home7m / ".local/state/lumeos/firstboot-v1.done").is_file()

assert run_script({**env7m, "HOME": "/"}).returncode == 0
assert run_script(env7m, "--bogus-flag").returncode == 2
print("[OK] Test 7 (E5, E6/A10, E7/A9): spaces/accents, UTF-8 JSON, read-only dir warning, minimal env & CLI flags")

print("ALL FIRSTBOOT SETUP TESTS PASSED")
PY
