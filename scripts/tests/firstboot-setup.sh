#!/usr/bin/env bash
# Sandboxed test suite for scripts/lume-firstboot-setup and data/xdg/lumeos-mimeapps.list.
# Creates its own isolated temporary directories and stubs all external session
# tools (gsettings, xdg-user-dirs-update, lume-accent-sync, lume-cosmic-theme)
# so the live user session and real HOME are never touched.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
SCRIPT="$REPO_ROOT/scripts/lume-firstboot-setup"
MIMEAPPS="$REPO_ROOT/data/xdg/lumeos-mimeapps.list"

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
trap 'rm -rf "$WORK"' EXIT

exec python3 - "$SCRIPT" "$MIMEAPPS" "$WORK" <<'PY'
import json
import os
import re
import stat
import subprocess
import sys
from pathlib import Path

script = Path(sys.argv[1])
mimeapps = Path(sys.argv[2])
work = Path(sys.argv[3])

assert os.access(script, os.X_OK), f"{script} must be executable"


def make_stub_bin(case_dir: Path, initial_gsettings: dict[str, str]) -> tuple[Path, Path, Path]:
    stub_dir = case_dir / "bin"
    stub_dir.mkdir(parents=True, exist_ok=True)
    gs_state = case_dir / "gsettings.json"
    gs_state.write_text(json.dumps(initial_gsettings), encoding="utf-8")
    calls_log = case_dir / "calls.log"

    # Stub gsettings backed by gs_state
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

    # Stub xdg-user-dirs-update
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

    for helper in ("lume-accent-sync", "lume-cosmic-theme"):
        h = stub_dir / helper
        h.write_text(
            f"""#!/usr/bin/env bash
printf '%s\\n' {helper!r} >> {str(calls_log)!r}
""",
            encoding="utf-8",
        )
        h.chmod(0o755)

    return stub_dir, gs_state, calls_log


def base_env(case_dir: Path, stub_dir: Path, extra: dict[str, str] | None = None) -> dict[str, str]:
    home = case_dir / "home"
    home.mkdir(parents=True, exist_ok=True)
    env = {
        "PATH": f"{stub_dir}:/usr/bin:/bin",
        "HOME": str(home),
        "XDG_CONFIG_HOME": str(home / ".config"),
        "XDG_DATA_HOME": str(home / ".local" / "share"),
        "XDG_STATE_HOME": str(home / ".local" / "state"),
        "XDG_CACHE_HOME": str(home / ".cache"),
        "LUME_FIRSTBOOT_VCONSOLE": str(case_dir / "vconsole.conf"),
        "LUME_FIRSTBOOT_XORG_KBD": str(case_dir / "00-keyboard.conf"),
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


def validate_xkb_ron(text: str) -> dict[str, str]:
    """Validate RON matches cosmic_comp_config::XkbConfig exactly."""
    stripped = text.strip()
    assert stripped.startswith("(") and stripped.endswith(")"), f"Not a RON struct: {text!r}"
    fields = {}
    for line in stripped.splitlines()[1:-1]:
        m = re.match(r"^\s*([a-z_]+):\s*(.+?),\s*$", line)
        assert m, f"Invalid RON field line: {line!r}"
        fields[m.group(1)] = m.group(2)
    expected_keys = {"rules", "model", "layout", "variant", "options", "repeat_delay", "repeat_rate"}
    assert set(fields.keys()) == expected_keys, f"Unexpected keys: {set(fields.keys())} != {expected_keys}"
    for k in ("rules", "model", "layout", "variant"):
        assert fields[k].startswith('"') and fields[k].endswith('"'), f"{k} must be RON string: {fields[k]}"
    assert fields["options"] == "None" or (
        fields["options"].startswith('Some("') and fields["options"].endswith('")')
    ), f"options must be None or Some(\"...\"): {fields['options']}"
    assert fields["repeat_delay"].isdigit() and int(fields["repeat_delay"]) > 0
    assert fields["repeat_rate"].isdigit() and int(fields["repeat_rate"]) > 0
    return fields


def validate_touchpad_ron(text: str) -> None:
    """Validate RON matches cosmic_comp_config::input::InputConfig exactly."""
    stripped = text.strip()
    assert stripped.startswith("(") and stripped.endswith(")"), f"Not a RON struct: {text!r}"
    # Check balanced parens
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


# ---------------------------------------------------------------------------
# Test 0: data/xdg/lumeos-mimeapps.list validation
# ---------------------------------------------------------------------------
assert mimeapps.is_file(), f"Missing {mimeapps}"
mime_text = mimeapps.read_text(encoding="utf-8")
assert "[Default Applications]" in mime_text
assert "lume-viewer" in mime_text, "Expected comment noting conditional lume-viewer binding"
mime_map: dict[str, str] = {}
in_section = False
for raw in mime_text.splitlines():
    line = raw.strip()
    if not line or line.startswith("#"):
        continue
    if line.startswith("["):
        in_section = line == "[Default Applications]"
        continue
    assert in_section, f"Entry outside [Default Applications]: {line!r}"
    assert "=" in line, f"Malformed mimeapps line: {line!r}"
    k, v = line.split("=", 1)
    assert "/" in k, f"Invalid MIME type {k!r}"
    assert v.endswith(".desktop;"), f"Expected .desktop; target in {line!r}"
    mime_map[k] = v

assert mime_map["inode/directory"] == "org.lumeos.Files.desktop;"
assert mime_map["text/plain"] == "org.lumeos.Edit.desktop;"
assert mime_map["video/mp4"] == "org.lumeos.Player.desktop;"
assert mime_map["audio/mpeg"] == "org.lumeos.Player.desktop;"
assert mime_map["image/png"] == "org.lumeos.Viewer.desktop;"
assert mime_map["image/jpeg"] == "org.lumeos.Viewer.desktop;"
assert "x-scheme-handler/http" not in mime_map, "Must not hijack browser HTTP handler"
assert "x-scheme-handler/https" not in mime_map, "Must not hijack browser HTTPS handler"
print("[OK] Test 0: data/xdg/lumeos-mimeapps.list schema & mappings")

# ---------------------------------------------------------------------------
# Test 1: Fresh boot (dark mode, XKBLAYOUT=br, firefox.desktop, lume-tahoe-dark)
# ---------------------------------------------------------------------------
c1 = work / "case1-fresh"
stub1, gs1, log1 = make_stub_bin(
    c1,
    {
        "org.gnome.desktop.interface color-scheme": "default",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env1 = base_env(c1, stub1)
home1 = Path(env1["HOME"])

(c1 / "vconsole.conf").write_text(
    'KEYMAP=br-abnt2\nXKBLAYOUT=br # brazil\nXKBMODEL="pc105"\nXKBVARIANT=thinkpad\nXKBOPTIONS="grp:alt_shift_toggle"\n',
    encoding="utf-8",
)
(c1 / "icons" / "lume-tahoe-dark").mkdir(parents=True)
(c1 / "icons" / "lume-tahoe-dark" / "index.theme").write_text("[Icon Theme]\nName=lume-tahoe-dark\n", encoding="utf-8")

(c1 / "applications").mkdir(parents=True)
(c1 / "applications" / "firefox.desktop").write_text(
    "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox %u\nStartupWMClass=firefox\n",
    encoding="utf-8",
)

settings1 = home1 / ".config" / "lumeos" / "settings.json"
settings1.parent.mkdir(parents=True)
settings1.write_text(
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

res1 = run_script(env1)
assert res1.returncode == 0, f"Case 1 failed: {res1.stderr}"

# User dirs created
for d in ("Desktop", "Downloads", "Documents", "Music", "Pictures", "Videos"):
    assert (home1 / d).is_dir(), f"Missing XDG user dir {d}"

# gsettings updated
gs1_data = json.loads(gs1.read_text(encoding="utf-8"))
assert gs1_data["org.gnome.desktop.interface color-scheme"] == "prefer-dark"
assert gs1_data["org.gnome.desktop.interface icon-theme"] == "lume-tahoe-dark"

# GTK 3 & 4 ini files created
for ver in ("gtk-3.0", "gtk-4.0"):
    ini = home1 / ".config" / ver / "settings.ini"
    assert ini.is_file(), f"Missing {ini}"
    txt = ini.read_text(encoding="utf-8")
    assert "[Settings]" in txt
    assert "gtk-application-prefer-dark-theme=1" in txt
    assert "gtk-icon-theme-name=lume-tahoe-dark" in txt

# COSMIC mode & helper invocations
assert (home1 / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1" / "is_dark").read_text() == "true"
calls1 = log1.read_text(encoding="utf-8").splitlines()
assert "xdg-user-dirs-update" in calls1
assert "lume-accent-sync" in calls1
assert "lume-cosmic-theme" in calls1

# Valid RON xkb_config & input_touchpad
comp1 = home1 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1"
xkb1 = validate_xkb_ron((comp1 / "xkb_config").read_text(encoding="utf-8"))
assert xkb1["layout"] == '"br"'
assert xkb1["model"] == '"pc105"'
assert xkb1["variant"] == '"thinkpad"'
assert xkb1["options"] == 'Some("grp:alt_shift_toggle")'
validate_touchpad_ron((comp1 / "input_touchpad").read_text(encoding="utf-8"))

# Browser injected cleanly into dock_favorites
s1_after = json.loads(settings1.read_text(encoding="utf-8"))
assert s1_after["theme"] == "dark"
assert s1_after["blur_enabled"] is True
assert s1_after["dock_favorites"] == [
    "org.lumeos.files",
    "firefox",
    "org.lumeos.term",
    "org.lumeos.settings",
    "org.lumeos.monitor",
    "org.lumeos.edit",
    "org.lumeos.calc",
], f"Unexpected dock_favorites: {s1_after['dock_favorites']}"
assert_no_tmp_files(settings1.parent)
assert_no_tmp_files(comp1)

# Stamp created
stamp1 = home1 / ".local" / "state" / "lumeos" / "firstboot-v1.done"
assert stamp1.is_file()
assert_no_tmp_files(stamp1.parent)
print("[OK] Test 1: fresh boot (dark, XKBLAYOUT=br, touchpad, firefox, lume-tahoe-dark, stamp)")

# ---------------------------------------------------------------------------
# Test 2: Idempotency (second run exits immediately without running anything)
# ---------------------------------------------------------------------------
log1.write_text("", encoding="utf-8")
res2 = run_script(env1)
assert res2.returncode == 0, f"Case 2 failed: {res2.stderr}"
assert log1.read_text(encoding="utf-8") == "", f"Second run was not a no-op: {log1.read_text()!r}"
print("[OK] Test 2: idempotency (second run is an immediate no-op)")

# ---------------------------------------------------------------------------
# Test 3: KEYMAP="br-abnt2" fallback, Papirus-Dark fallback, google-chrome priority
# ---------------------------------------------------------------------------
c3 = work / "case3-keymap-abnt2"
stub3, gs3, log3 = make_stub_bin(
    c3,
    {
        "org.gnome.desktop.interface color-scheme": "default",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env3 = base_env(c3, stub3)
home3 = Path(env3["HOME"])

(c3 / "vconsole.conf").write_text('KEYMAP="br-abnt2"\nFONT=ter-v16n\n', encoding="utf-8")
(c3 / "icons" / "Papirus-Dark").mkdir(parents=True)
(c3 / "icons" / "Papirus-Dark" / "index.theme").write_text("[Icon Theme]\nName=Papirus-Dark\n", encoding="utf-8")

# Hidden firefox should be skipped; google-chrome with mixed-case StartupWMClass picked
(c3 / "applications").mkdir(parents=True)
(c3 / "applications" / "firefox.desktop").write_text(
    "[Desktop Entry]\nType=Application\nName=Firefox\nHidden=true\n",
    encoding="utf-8",
)
(c3 / "applications" / "google-chrome.desktop").write_text(
    "[Desktop Entry]\nType=Application\nName=Google Chrome\nStartupWMClass=Google-chrome\n",
    encoding="utf-8",
)

settings3 = home3 / ".config" / "lumeos" / "settings.json"
settings3.parent.mkdir(parents=True)
settings3.write_text(
    json.dumps({"theme": "dark", "dock_favorites": ["org.lumeos.files", "org.lumeos.term"]}) + "\n",
    encoding="utf-8",
)

res3 = run_script(env3)
assert res3.returncode == 0, f"Case 3 failed: {res3.stderr}"

xkb3 = validate_xkb_ron(
    (home3 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1" / "xkb_config").read_text(encoding="utf-8")
)
assert xkb3["layout"] == '"br"', f"Expected br layout, got {xkb3}"
assert xkb3["model"] == '"abnt2"', f"Expected abnt2 model, got {xkb3}"
assert xkb3["variant"] == '""', f"Expected empty variant, got {xkb3}"
assert xkb3["options"] == "None", f"Expected None options, got {xkb3}"

gs3_data = json.loads(gs3.read_text(encoding="utf-8"))
assert gs3_data["org.gnome.desktop.interface icon-theme"] == "Papirus-Dark"

s3_after = json.loads(settings3.read_text(encoding="utf-8"))
assert s3_after["dock_favorites"] == ["org.lumeos.files", "google-chrome", "org.lumeos.term"]
print("[OK] Test 3: KEYMAP=br-abnt2 fallback, Papirus-Dark fallback, Hidden browser skip + google-chrome")

# ---------------------------------------------------------------------------
# Test 4: Light mode + Cosmic icon fallback + Xorg 00-keyboard.conf fallback
# ---------------------------------------------------------------------------
c4 = work / "case4-light-xorg"
stub4, gs4, _ = make_stub_bin(
    c4,
    {
        "org.gnome.desktop.interface color-scheme": "default",
        "org.gnome.desktop.interface icon-theme": "Adwaita",
    },
)
env4 = base_env(c4, stub4)
home4 = Path(env4["HOME"])

(c4 / "00-keyboard.conf").write_text(
    'Section "InputClass"\n  Identifier "system-keyboard"\n  Option "XkbLayout" "us"\n  Option "XkbVariant" "intl"\nEndSection\n',
    encoding="utf-8",
)
(c4 / "icons" / "Cosmic").mkdir(parents=True)
(c4 / "icons" / "Cosmic" / "index.theme").write_text("[Icon Theme]\nName=Cosmic\n", encoding="utf-8")

settings4 = home4 / ".config" / "lumeos" / "settings.json"
settings4.parent.mkdir(parents=True)
settings4.write_text('{"theme": "light"}\n', encoding="utf-8")

res4 = run_script(env4)
assert res4.returncode == 0, f"Case 4 failed: {res4.stderr}"

gs4_data = json.loads(gs4.read_text(encoding="utf-8"))
assert gs4_data["org.gnome.desktop.interface color-scheme"] == "prefer-light"
assert gs4_data["org.gnome.desktop.interface icon-theme"] == "Cosmic"
assert "gtk-application-prefer-dark-theme=0" in (home4 / ".config" / "gtk-3.0" / "settings.ini").read_text()
assert "gtk-application-prefer-dark-theme=0" in (home4 / ".config" / "gtk-4.0" / "settings.ini").read_text()
assert (home4 / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1" / "is_dark").read_text() == "false"

xkb4 = validate_xkb_ron(
    (home4 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1" / "xkb_config").read_text(encoding="utf-8")
)
assert xkb4["layout"] == '"us"'
assert xkb4["variant"] == '"intl"'
print("[OK] Test 4: light mode, Cosmic icon fallback, Xorg 00-keyboard.conf fallback")

# ---------------------------------------------------------------------------
# Test 5: Existing user (gr08 simulation) — ZERO REGRESSION (even with --force)
# ---------------------------------------------------------------------------
c5 = work / "case5-existing-gr08"
stub5, gs5, log5 = make_stub_bin(
    c5,
    {
        "org.gnome.desktop.interface color-scheme": "prefer-light",
        "org.gnome.desktop.interface icon-theme": "WhiteSur-yaru-dark",
    },
)
env5 = base_env(c5, stub5)
home5 = Path(env5["HOME"])

(c5 / "vconsole.conf").write_text("KEYMAP=br-abnt2\nXKBLAYOUT=br\n", encoding="utf-8")
(c5 / "icons" / "lume-tahoe-dark").mkdir(parents=True)
(c5 / "icons" / "lume-tahoe-dark" / "index.theme").write_text("[Icon Theme]\n", encoding="utf-8")
(c5 / "applications").mkdir(parents=True)
(c5 / "applications" / "firefox.desktop").write_text(
    "[Desktop Entry]\nType=Application\nName=Firefox\nStartupWMClass=firefox\n",
    encoding="utf-8",
)

comp5 = home5 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1"
comp5.mkdir(parents=True)
orig_xkb = '(\n    rules: "",\n    model: "pc105",\n    layout: "custom",\n    variant: "backslash_p",\n    options: None,\n    repeat_delay: 250,\n    repeat_rate: 35,\n)\n'
orig_tp = '(\n    state: Enabled,\n    tap_config: Some((\n        enabled: false,\n        button_map: Some(LeftRightMiddle),\n        drag: false,\n        drag_lock: false,\n    )),\n)\n'
(comp5 / "xkb_config").write_text(orig_xkb, encoding="utf-8")
(comp5 / "input_touchpad").write_text(orig_tp, encoding="utf-8")

mode5 = home5 / ".config" / "cosmic" / "com.system76.CosmicTheme.Mode" / "v1"
mode5.mkdir(parents=True)
(mode5 / "is_dark").write_text("false", encoding="utf-8")

orig_gtk3 = "[Settings]\ngtk-theme-name=MacTahoe-Dark\ngtk-application-prefer-dark-theme=0\n"
orig_gtk4 = "[Settings]\ngtk-font-name=SF Pro Text 10\n"
(home5 / ".config" / "gtk-3.0").mkdir(parents=True)
(home5 / ".config" / "gtk-4.0").mkdir(parents=True)
(home5 / ".config" / "gtk-3.0" / "settings.ini").write_text(orig_gtk3, encoding="utf-8")
(home5 / ".config" / "gtk-4.0" / "settings.ini").write_text(orig_gtk4, encoding="utf-8")

orig_settings = (
    json.dumps(
        {
            "accent": "#3E86BE",
            "dock_favorites": [
                "asterly-pyxis",
                "google-chrome",
                "org.lumeos.term",
                "org.lumeos.files",
            ],
        },
        indent=2,
    )
    + "\n"
)
settings5 = home5 / ".config" / "lumeos" / "settings.json"
settings5.parent.mkdir(parents=True)
settings5.write_text(orig_settings, encoding="utf-8")

for args in ((), ("--force",)):
    res5 = run_script(env5, *args)
    assert res5.returncode == 0, f"Case 5 ({args}) failed: {res5.stderr}"
    assert (comp5 / "xkb_config").read_text(encoding="utf-8") == orig_xkb
    assert (comp5 / "input_touchpad").read_text(encoding="utf-8") == orig_tp
    assert (mode5 / "is_dark").read_text(encoding="utf-8") == "false"
    assert (home5 / ".config" / "gtk-3.0" / "settings.ini").read_text(encoding="utf-8") == orig_gtk3
    assert (home5 / ".config" / "gtk-4.0" / "settings.ini").read_text(encoding="utf-8") == orig_gtk4
    assert settings5.read_text(encoding="utf-8") == orig_settings
    gs5_data = json.loads(gs5.read_text(encoding="utf-8"))
    assert gs5_data["org.gnome.desktop.interface color-scheme"] == "prefer-light"
    assert gs5_data["org.gnome.desktop.interface icon-theme"] == "WhiteSur-yaru-dark"

print("[OK] Test 5: existing user (gr08) 100% preserved (first run & --force)")

# ---------------------------------------------------------------------------
# Test 6: Missing tools, malformed settings.json, and non-writable HOME=/
# ---------------------------------------------------------------------------
c6 = work / "case6-resilient"
home6 = c6 / "home"
home6.mkdir(parents=True)
min_bin = c6 / "minbin"
min_bin.mkdir()
# Expose only core POSIX utilities (no gsettings, no xdg-user-dirs-update, no lume-*)
for util in ("bash", "mkdir", "mktemp", "chmod", "mv", "rm", "dirname", "basename", "cat", "sed", "date", "python3"):
    for candidate in (f"/usr/bin/{util}", f"/bin/{util}"):
        if os.path.exists(candidate):
            os.symlink(candidate, min_bin / util)
            break

bad_settings = home6 / ".config" / "lumeos" / "settings.json"
bad_settings.parent.mkdir(parents=True)
bad_settings.write_text("{ broken json", encoding="utf-8")

env6 = {
    "PATH": str(min_bin),
    "HOME": str(home6),
    "XDG_CONFIG_HOME": str(home6 / ".config"),
    "XDG_DATA_HOME": str(home6 / ".local" / "share"),
    "XDG_STATE_HOME": str(home6 / ".local" / "state"),
    "XDG_CACHE_HOME": str(home6 / ".cache"),
    "LUME_FIRSTBOOT_VCONSOLE": str(c6 / "nonexistent-vconsole"),
    "LUME_FIRSTBOOT_XORG_KBD": str(c6 / "nonexistent-xorg"),
    "LUME_FIRSTBOOT_APP_DIRS": str(c6 / "empty-apps"),
    "LUME_FIRSTBOOT_ICON_DIRS": str(c6 / "empty-icons"),
}
res6 = run_script(env6)
assert res6.returncode == 0, f"Case 6 failed: {res6.stderr}"
assert bad_settings.read_text(encoding="utf-8") == "{ broken json"
assert_no_tmp_files(bad_settings.parent)
# No system keyboard config -> xkb_config must not be written empty
assert not (home6 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1" / "xkb_config").exists()
# Touchpad still seeded
validate_touchpad_ron(
    (home6 / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1" / "input_touchpad").read_text(encoding="utf-8")
)
assert (home6 / ".local" / "state" / "lumeos" / "firstboot-v1.done").is_file()

# Non-writable HOME=/ (e.g. greetd greeter) skips cleanly
res6b = run_script({**env6, "HOME": "/"})
assert res6b.returncode == 0, f"HOME=/ should skip cleanly, got {res6b.returncode}: {res6b.stderr}"

# Unknown flag exits 2
res6c = run_script(env6, "--bogus-flag")
assert res6c.returncode == 2, f"Unknown flag should exit 2, got {res6c.returncode}"

# Regression: KEYMAP=br-abnt2 + explicit XKBMODEL=pc105 and trailing colon in XDG_DATA_DIRS
c7 = work / "case7-set-e-regression"
stub7, _, _ = make_stub_bin(c7, {})
env7 = base_env(c7, stub7)
env7.pop("LUME_FIRSTBOOT_APP_DIRS", None)
env7["XDG_DATA_DIRS"] = f"{c7}/share:"
(c7 / "vconsole.conf").write_text("KEYMAP=br-abnt2\nXKBMODEL=pc105\n", encoding="utf-8")
settings7 = Path(env7["HOME"]) / ".config" / "lumeos" / "settings.json"
settings7.parent.mkdir(parents=True)
settings7.write_text('{"theme":"dark","dock_favorites":["org.lumeos.files"]}\n', encoding="utf-8")
res7 = run_script(env7)
assert res7.returncode == 0, f"Case 7 failed: {res7.stderr}"
xkb7 = validate_xkb_ron(
    (Path(env7["HOME"]) / ".config" / "cosmic" / "com.system76.CosmicComp" / "v1" / "xkb_config").read_text(encoding="utf-8")
)
assert xkb7["layout"] == '"br"'
assert xkb7["model"] == '"pc105"'
print("[OK] Test 6: missing tools, malformed JSON, HOME=/, CLI flags & set -e edge cases")

print("ALL FIRSTBOOT SETUP TESTS PASSED")
PY
