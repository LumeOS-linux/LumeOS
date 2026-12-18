#!/usr/bin/env bash
# hyprlock-gen.sh — generate ~/.config/hypr/hyprlock-widgets.conf with per-monitor
# scaled widgets and cached blurred glass crops.
#
# hyprlock does not apply display scaling to widget sizes/positions, so logical
# pixel values are scaled by each monitor's scale factor here.
#
# Usage:
#   hyprlock-gen.sh           fast path; queues background --build if cache misses
#   hyprlock-gen.sh --build   generate scaled backgrounds & blurred crops under flock
#   hyprlock-gen.sh --force   regenerate config even when signature matches

set -euo pipefail

OUT="${HOME}/.config/hypr/hyprlock-widgets.conf"
WALLCONF="${HOME}/.config/hypr/hyprlock-wallpaper.conf"
CACHE="${HOME}/.cache/hyprlock"
MODE="${1:-}"
[[ $0 == /* ]] && SELF=$0 || SELF="${PWD}/$0"

if [[ $MODE == --build ]]; then
    mkdir -p "$CACHE"
    exec 9>"${CACHE}/.build.lock"
    flock -w 120 9 || exit 0
fi

monitors=$(hyprctl monitors -j 2>/dev/null) || monitors='[]'

sig=""
while IFS= read -r line; do
    case $line in
        '    "name": '* | '    "width": '* | '    "height": '* | '    "scale": '* | '    "transform": '*)
            sig+=${line#    } ;;
    esac
done <<<"$monitors"
[[ -z $sig && $monitors == *'"name"'* ]] && MODE=--force

wall=""
if [[ -r $WALLCONF ]]; then
    while IFS= read -r line; do
        if [[ $line =~ ^[[:space:]]*\$lockwall[[:space:]]*=[[:space:]]*(.*[^[:space:]])[[:space:]]*$ ]]; then
            wall=${BASH_REMATCH[1]}
        fi
    done <"$WALLCONF"
fi
sig+="|${wall}"

up_to_date() {
    [[ $MODE != --force && -f $OUT && $OUT -nt $SELF ]] || return 1
    [[ -z $wall || ! -e $wall || $OUT -nt $wall ]] || return 1
    local line found=0
    while IFS= read -r line; do
        case $line in
            "# SIG ${sig}") found=1 ;;
            '# PENDING'*) return 1 ;;
            *'path = '*) [[ -f ${line#*path = } ]] || return 1 ;;
        esac
    done <"$OUT"
    ((found))
}
up_to_date && exit 0

python3 -I - "$OUT" "$monitors" "$sig" "$MODE" "$SELF" <<'PY'
import hashlib, json, os, pwd, re, shutil, subprocess, sys, tempfile

out, sig, mode, selfpath = sys.argv[1], sys.argv[3], sys.argv[4], sys.argv[5]
mons = json.loads(sys.argv[2] or "[]")
BUILD = mode == "--build"

def user_display_name():
    try:
        pw = pwd.getpwuid(os.getuid())
        gecos = (pw.pw_gecos or "").split(",")[0].strip()
        name = gecos or pw.pw_name
    except KeyError:
        name = os.environ.get("USER") or "User"
    return name[:1].upper() + name[1:] if name else "User"

DISPLAY_NAME = user_display_name()
USER_INITIAL = DISPLAY_NAME[:1].upper()

TEMPLATE = r"""
# BACKGROUND — pre-scaled and dimmed to monitor resolution when cached.
background {
    monitor = @MON@
    path = @BG@
    color = rgba(141824ff)
    blur_passes = 0
}
@DIM_SHAPE@
# DATE
label {
    monitor = @MON@
    text = cmd[update:60000] date +"%A, %B %-d"
    font_size = {24}
    font_family = $font Semibold
    color = $soft
    position = 0, -{130}
    halign = center
    valign = top
    zindex = 1
}

# CLOCK
label {
    monitor = @MON@
    text = $TIME
    font_size = {104}
    font_family = $font Bold
    color = $soft
    position = 0, -{160}
    halign = center
    valign = top
    zindex = 1
}

# AVATAR — frosted glass circle with user initial
image {
    monitor = @MON@
    path = @AVATAR_BLUR@
    size = {72}
    rounding = -1
    border_size = 0
    position = 0, {205}
    halign = center
    valign = bottom
    zindex = 1
}

shape {
    zindex = 2
    monitor = @MON@
    size = {72}, {72}
    rounding = -1
    color = $glass
    border_size = 0
    position = 0, {205}
    halign = center
    valign = bottom
}

label {
    monitor = @MON@
    text = @INITIAL@
    zindex = 3
    font_size = {30}
    font_family = $font Medium
    color = $text
    position = 0, {217}
    halign = center
    valign = bottom
}

# DISPLAY NAME
label {
    monitor = @MON@
    text = @NAME@
    font_size = {15}
    font_family = $font Semibold
    color = $text
    position = 0, {170}
    halign = center
    valign = bottom
    zindex = 1
}

# PASSWORD PILL
image {
    monitor = @MON@
    path = @PILL_BLUR@
    size = {34}
    rounding = -1
    border_size = 0
    position = 0, {120}
    halign = center
    valign = bottom
    zindex = 1
}

input-field {
    zindex = 2
    monitor = @MON@
    size = {200}, {34}
    rounding = -1
    outline_thickness = 0
    inner_color = $glass
    outer_color = rgba(00000000)
    check_color = rgba(ffffff55)
    fail_color  = $fail
    font_color  = $text
    font_family = $font
    placeholder_text = <span foreground="##ffffffaa">Enter Password</span>
    fail_text = <span foreground="##ffffff">Incorrect password</span>
    check_text = Checking…
    fade_on_empty = false
    dots_size = 0.22
    dots_spacing = 0.35
    dots_center = true
    shadow_passes = 0
    position = 0, {120}
    halign = center
    valign = bottom
}

# HINT
label {
    monitor = @MON@
    text = Enter password to unlock
    font_size = {11}
    font_family = $font
    color = rgba(ffffffaa)
    position = 0, {88}
    halign = center
    valign = bottom
    zindex = 1
}
"""

DIM_SHAPE = r"""
# DIM — fallback overlay when pre-dimmed cache image is not ready yet
shape {
    monitor = @MON@
    size = 100%, 100%
    color = rgba(0, 0, 0, @DIM@)
    rounding = 0
    border_size = 0
    position = 0, 0
    halign = center
    valign = center
    zindex = 0
}
"""

CACHE = os.path.expanduser("~/.cache/hyprlock")
BRIGHTNESS = 0.55
BLUR_SIGMA = 14

pending = False

def wallpaper():
    try:
        for line in open(os.path.expanduser("~/.config/hypr/hyprlock-wallpaper.conf")):
            if line.strip().startswith("$lockwall"):
                return line.split("=", 1)[1].strip()
    except OSError:
        pass
    return ""

def wall_key(wall):
    st = os.stat(wall)
    return hashlib.sha1(f"{wall}|{st.st_mtime_ns}".encode()).hexdigest()[:8]

def ensure(path, make):
    global pending
    if os.path.exists(path):
        return path
    if not BUILD:
        pending = True
        return ""
    os.makedirs(CACHE, exist_ok=True)
    tmp = path + ".tmp" + os.path.splitext(path)[1]
    make(tmp)
    os.replace(tmp, path)
    return path

def img_size(path):
    r = subprocess.run(["magick", "identify", "-format", "%w %h", path + "[0]"],
                       capture_output=True, text=True, check=True)
    return tuple(int(v) for v in r.stdout.split())

def blur_crop(wall, wk, W, H, scale, w, h, y_bottom, tag):
    key = hashlib.sha1(f"{W}x{H}|{scale}|{w}x{h}+{y_bottom}|{BLUR_SIGMA}|{BRIGHTNESS}".encode()).hexdigest()[:12]

    def make(tmp):
        iw, ih = img_size(wall)
        s = max(W / iw, H / ih)
        ox, oy = (iw * s - W) / 2, (ih * s - H) / 2
        sigma = max(1, round(BLUR_SIGMA * scale))
        m = sigma * 3
        x, y = (W - w) / 2, H - y_bottom - h
        cx, cy = round(x + ox) - m, round(y + oy) - m
        subprocess.run([
            "magick", wall + "[0]",
            "-resize", f"{round(iw * s)}x{round(ih * s)}!",
            "-crop", f"{w + 2*m}x{h + 2*m}+{cx}+{cy}", "+repage",
            "-blur", f"0x{sigma}",
            "-crop", f"{w}x{h}+{m}+{m}", "+repage",
            "-evaluate", "multiply", str(BRIGHTNESS),
            tmp], check=True, capture_output=True)

    return ensure(os.path.join(CACHE, f"{tag}-{wk}-{key}.png"), make)

def scaled_bg(wall, wk, W, H, name):
    key = hashlib.sha1(f"{W}x{H}|bg|{BRIGHTNESS}".encode()).hexdigest()[:12]

    def make(tmp):
        subprocess.run(["magick", wall + "[0]", "-resize", f"{W}x{H}^", "-gravity", "center",
                        "-extent", f"{W}x{H}", "-evaluate", "multiply", str(BRIGHTNESS),
                        "-quality", "92", tmp], check=True, capture_output=True)

    return ensure(os.path.join(CACHE, f"{name}-bg-{wk}-{key}.jpg"), make)

def render(name, scale, W=0, H=0):
    S = lambda n: round(n * scale)
    body = re.sub(r"\{(\d+)\}", lambda m: str(S(int(m.group(1)))), TEMPLATE)
    wall = wallpaper()
    bg = avatar = pill = ""
    if wall and os.path.isfile(wall) and W and shutil.which("magick"):
        wk = wall_key(wall)
        try:
            bg = scaled_bg(wall, wk, W, H, name)
        except (subprocess.CalledProcessError, ValueError, OSError) as e:
            print(f"hyprlock-gen: bg for {name} failed: {e}", file=sys.stderr)
        try:
            avatar = blur_crop(wall, wk, W, H, scale, S(72), S(72), S(205), f"{name}-avatar")
            pill   = blur_crop(wall, wk, W, H, scale, S(200), S(34), S(120), f"{name}-pill")
        except (subprocess.CalledProcessError, ValueError, OSError) as e:
            print(f"hyprlock-gen: blur for {name} failed: {e}", file=sys.stderr)
    if bg:
        body = body.replace("@DIM_SHAPE@", "")
    else:
        bg = "$lockwall"
        body = body.replace("@DIM_SHAPE@", DIM_SHAPE)
    body = body.replace("@DIM@", f"{1 - BRIGHTNESS:.2f}").replace("@BG@", bg)
    body = body.replace("@AVATAR_BLUR@", avatar).replace("@PILL_BLUR@", pill)
    body = body.replace("@INITIAL@", USER_INITIAL).replace("@NAME@", DISPLAY_NAME)
    if not (avatar and pill):
        body = re.sub(r"\nimage \{.*?\n\}\n", "\n", body, flags=re.S)
    return f"# ===== {name or 'default'} (scale {scale:g}) =====" + body.replace("@MON@", name)

def phys(m):
    W, H = int(m["width"]), int(m["height"])
    return (H, W) if int(m.get("transform", 0)) % 2 else (W, H)

if mons:
    blocks = [render(m["name"], float(m.get("scale") or 1), *phys(m)) for m in mons]
    # Keep a wildcard fallback block so monitors hotplugged while locked still render a lock prompt.
    blocks.append(render("", 1.0))
else:
    blocks = [render("", 1.0)]

head = ["# GENERATED by scripts/hyprlock-gen.sh — do not edit by hand.",
        f"# SIG {sig}"]
if pending:
    head.append("# PENDING — generating cached scaled/blurred crops in background")
text = "\n".join(head) + "\n\n" + "\n".join(blocks)

fd, tmp = tempfile.mkstemp(dir=os.path.dirname(out))
with os.fdopen(fd, "w") as f:
    f.write(text)
os.replace(tmp, out)

if pending and not BUILD:
    subprocess.Popen(["nice", "-n", "19", selfpath, "--build"], start_new_session=True,
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

if BUILD and os.path.isdir(CACHE):
    used = set(re.findall(r"path = (\S+)", text))
    # Preserve cached crops for BOTH light and dark wallpapers so Light <-> Dark switches are 100% cache hits.
    keep_keys = set()
    wall = wallpaper()
    if wall and os.path.isfile(wall):
        keep_keys.add(wall_key(wall))
    wconf = os.path.expanduser("~/.config/hypr/wallpaper.conf")
    if os.path.isfile(wconf):
        try:
            for line in open(wconf, encoding="utf-8", errors="ignore"):
                m_val = re.match(r"^\s*(?:wallpaper(?:_light|_dark)?)\s*=\s*(.+)$", line)
                if m_val:
                    wp = os.path.expanduser(m_val.group(1).strip().strip('"').strip("'"))
                    if wp and os.path.isfile(wp):
                        keep_keys.add(wall_key(wp))
        except OSError:
            pass
    for f in os.listdir(CACHE):
        p = os.path.join(CACHE, f)
        if f.startswith(".") or p in used:
            continue
        m = re.search(r"-([0-9a-f]{8})-[0-9a-f]{12}\.(?:jpg|png)$", f)
        if m and m.group(1) in keep_keys:
            continue
        try:
            os.remove(p)
        except OSError:
            pass
PY
