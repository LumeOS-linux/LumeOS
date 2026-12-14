#!/usr/bin/env python3
"""
normalize-theme-icons.py - put every app icon on MacTahoe's grid.

Builds two thin overlay icon themes in ~/.local/share/icons:

    lume-tahoe-dark    Inherits=MacTahoe-dark   (QS_ICON_THEME, GTK in dark mode)
    lume-tahoe-light   Inherits=MacTahoe-light  (GTK in light mode)

Both expose the SAME single directory (light's is a symlink to dark's) and it
holds nothing but fixes: every other lookup falls through to MacTahoe as if
the overlay were not there, so theme updates keep flowing. Re-run after
installing apps or updating the theme - the directory is rebuilt from
scratch on every run.

Every app icon name - the Icon= of each visible .desktop, plus any class icon
overrides in lume-shell-core - goes down a ladder, and the first rung that applies wins:

  0. pinned  The user picked the art: a file named after the icon in
             ~/.config/lumeos/icon-art/ (<name>.png or .svg). It beats
             even native MacTahoe art, and then takes rung 3 or 4 like any
             foreign art, so it lands on the same grid as its neighbours.
             Brand art stays out of the repo - that folder is the user's.
  1. native  The name resolves inside MacTahoe: left alone. Measured
             2026-10-17: MacTahoe's squircle is 224/256 (87.5%) on every
             icon, and the ones whose bounding box reads bigger (kitty 244,
             the Office set 236) are badges and whiskers that overhang the
             squircle ON PURPOSE. Normalizing their bounding box would
             shrink the squircle and create the very mismatch this fixes.
             (Native art that only exists in tiny sizes is the exception:
             it would be upscaled and blurry, so better art is looked for.)
  2. alias   MacTahoe ships the same app under another name (ALIASES): a
             symlink to the theme's own art.
  3. tile    The art already is a rounded-square tile (its body fills >= 90%
             of its box and the box is about square): scaled so the solid
             body is exactly the grid, recentred, clipped to MacTahoe's
             squircle and given the theme's drop shadow - unless it brings a
             shadow of its own, in which case it is only scaled. A
             hard-cornered square takes the same path; the clip is what
             rounds it.
  4. plate   Anything else (circles, loose logos): what macOS Tahoe itself
             does with a non-conforming icon - the logo, centred at 70%, on
             a white squircle plate with the theme's shadow.

"Solid body" means pixels with alpha >= 50%, which ignores soft shadows. The
squircle, the plate and the shadow are not drawn here: they are LIFTED from
MacTahoe (per-pixel median over its clean, overhang-free icons), so the plate
is the theme's own silhouette by construction.

Icon= values that are absolute paths into a hicolor directory (how Chrome
writes its PWAs) bypass every theme. --fix-desktop rewrites them to the bare
icon name, which resolves to the very same file without the overlay - so the
edit is neutral on its own and is what lets the overlay apply. "Neutral"
assumes a working hicolor index (see Theme), which is why it is a flag and
not a default. Only the user's own .desktop files are touched, and every
rewrite is printed. Chrome may write the absolute path back when it
refreshes a PWA; re-run then.

Usage:
    normalize-theme-icons.py                build/refresh both overlays
    normalize-theme-icons.py --check        print the plan, write nothing
    normalize-theme-icons.py --sheet F      also write a before/after sheet (PNG)
    normalize-theme-icons.py --fix-desktop  also point absolute Icon= at the overlay

Needs: python3 + Pillow (python-pillow), rsvg-convert (librsvg).
Activating the overlay is separate: QS_ICON_THEME for the shell (qs reads it
once per process, so it takes a qs restart) and the icon theme toggle-theme
publishes for GTK/KDE.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

try:
    from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont
except ImportError:
    sys.exit("error: Pillow is required (pacman -S python-pillow)")

HOME = Path.home()
REPO = Path(__file__).resolve().parent.parent

# --- configuration -----------------------------------------------------------
BASE = "MacTahoe-dark"            # theme the plan is resolved against
OVERLAYS = {"lume-tahoe-dark": "MacTahoe-dark", "lume-tahoe-light": "MacTahoe-light"}
OWNER = "lume-tahoe-dark"         # holds the real directory; the other links to it
# FOLDER icons come from Ubuntu's Yaru instead of MacTahoe (2026-11-03,
# "gnome" branch: only the folders, nothing else). Yaru ships them as fixed-size
# PNGs (no SVG), so the overlay mirrors each size dir. The art is Yaru-blue
# with the saturation cut to FOLDER_SATURATION ("a bluish colour with little
# saturation"; 0.55 still read loud, 0.28 read grey). Re-run after a Yaru
# update. Trash, network, sidebar symbolics and file types stay MacTahoe.
# Empty FOLDER_ICONS = pure MacTahoe; FOLDER_SATURATION = 1 = stock Yaru-blue.
FOLDER_SRC = Path("/usr/share/icons/Yaru-blue")
FOLDER_SATURATION = 0.40
FOLDER_ICONS = ["folder", "folder-open", "folder-documents", "folder-download", "folder-music",
                "folder-pictures", "folder-publicshare", "folder-remote",
                "folder-templates", "folder-videos", "user-home", "user-desktop", "inode-directory"]
FOLDER_SIZES = [16, 24, 32, 48, 256]
NATIVE_PREFIX = "MacTahoe"        # any theme of the family counts as native art
CANVAS = 512                      # size of the generated PNGs
WORK = 1024                       # working resolution for measuring and scaling
GRID = 224 / 256                  # MacTahoe's squircle = 87.5% of the canvas
TOLERANCE = 2 / 256               # a tile this close to the grid is left alone
SOLID = 128                       # alpha >= this is "body"; drops soft shadows
TILE_FILL = 0.90                  # body fills >= 90% of its box -> already a tile
SQUARE_FILL = 0.985               # ... >= 98.5% -> hard corners, must be clipped
MIN_ASPECT = 0.90                 # ... and the box is about square
PLATE_LOGO = 0.70                 # a plated logo spans 70% of the plate
SMALL_NATIVE = 96                 # native art only below this size is "too small"
TEMPLATE_SAMPLES = 40             # clean MacTahoe icons the template is lifted from

# .desktop Icon= -> the MacTahoe name carrying the same app's art. Curated by
# eye (2026-10-17): a fuzzy match would happily map "micro" to "antimicro".
# --check prints candidates for foreign names that are not listed yet.
ALIASES = {
    "spotify-launcher": "com.spotify.Client",
    "vesktop": "dev.vencord.Vesktop",
    "nordvpn-gui": "nordvpn",
    "disneyplus": "disney",
    "helium-browser": "helium",
    "org.cachyos.KernelManager": "cachyos-kernel-manager",
    "scrcpy": "guiscrcpy",
    "com.nvidia.geforcenow": "io.github.hmlendea.geforcenow-electron",
}
# -----------------------------------------------------------------------------

EXTS = ("svg", "png", "xpm")
HICOLOR_PATH = re.compile(r".*/icons/hicolor/[^/]+/apps/([^/]+)\.(?:png|svg|xpm)$")


def _data_dirs() -> list[Path]:
    home = Path(os.environ.get("XDG_DATA_HOME") or HOME / ".local/share")
    rest = os.environ.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share"
    out: list[Path] = []
    for p in [home] + [Path(s) for s in rest.split(":") if s]:
        if p not in out:
            out.append(p)
    return out


DATA_DIRS = _data_dirs()
ICON_BASES = [HOME / ".icons"] + [d / "icons" for d in DATA_DIRS]
PIXMAPS = [Path("/usr/share/pixmaps")]
USER_APPS = DATA_DIRS[0] / "applications"
OUT_ROOT = DATA_DIRS[0] / "icons"
PINNED_DIR = Path(os.environ.get("XDG_CONFIG_HOME") or HOME / ".config") / "lumeos" / "icon-art"


def pinned(icon: str) -> Path | None:
    for ext in ("png", "svg"):
        f = PINNED_DIR / f"{icon}.{ext}"
        if f.is_file():
            return f
    return None


# --- icon theme lookup (the freedesktop spec, as Qt and GTK walk it) ---------
class Theme:
    """Qt and GTK both read the FIRST index.theme found along the search path
    and stop. One without Directories= therefore hides every directory of the
    theme - found 2026-10-17: a 0-byte ~/.local/share/icons/hicolor/index.theme
    (installers `touch` it so gtk-update-icon-cache will run) left hicolor
    with no directories at all. This lookup skips such files, so the plan is
    made against what a sane setup resolves, and reports them (`broken`)."""

    def __init__(self, name: str):
        self.name = name
        self.inherits: list[str] = []
        self.dirs: list[str] = []
        self.broken: list[Path] = []
        self.exists = False
        for base in ICON_BASES:
            index = base / name / "index.theme"
            if not index.is_file():
                continue
            head = self._head(index)
            listed = head.get("Directories", "") + "," + head.get("ScaledDirectories", "")
            dirs = [s.strip() for s in listed.split(",") if s.strip()]
            if not dirs:
                self.broken.append(index)
                continue
            self.exists = True
            self.dirs = dirs
            self.inherits = [s.strip() for s in head.get("Inherits", "").split(",") if s.strip()]
            return

    @staticmethod
    def _head(index: Path) -> dict[str, str]:
        head: dict[str, str] = {}
        inside = False
        for raw in index.read_text(errors="replace").splitlines():
            line = raw.strip()
            if line.startswith("["):
                inside = line == "[Icon Theme]"
            elif inside and "=" in line and not line.startswith("#"):
                key, value = line.split("=", 1)
                head.setdefault(key.strip(), value.strip())
        return head


_themes: dict[str, Theme] = {}


def theme(name: str) -> Theme:
    if name not in _themes:
        _themes[name] = Theme(name)
    return _themes[name]


def chain(name: str) -> list[str]:
    """The theme, then its parents depth-first in Inherits order; hicolor last
    unless the chain already names it (MacTahoe lists it before breeze)."""
    order: list[str] = []

    def walk(n: str) -> None:
        if n in order or not theme(n).exists:
            return
        order.append(n)
        for parent in theme(n).inherits:
            walk(parent)

    walk(name)
    walk("hicolor")
    return order


def pixel_size(path: Path) -> int:
    if path.suffix == ".svg":
        return 10_000
    try:
        with Image.open(path) as im:
            return max(im.size)
    except OSError:
        return 0


def find_in(tname: str, icon: str) -> list[Path]:
    hits = []
    for base in ICON_BASES:
        root = base / tname
        if not root.is_dir():
            continue
        for sub in theme(tname).dirs:
            for ext in EXTS:
                p = root / sub / f"{icon}.{ext}"
                if p.is_file():
                    hits.append(p)
    return hits


def resolve(icon: str, skip_native: bool = False):
    """(theme, best file, pixel size) of the first theme that has the icon -
    lookup never mixes themes: the first one with ANY size wins."""
    for tname in chain(BASE):
        if skip_native and tname.startswith(NATIVE_PREFIX):
            continue
        hits = find_in(tname, icon)
        if hits:
            best = max(hits, key=pixel_size)
            return tname, best, pixel_size(best)
    for d in PIXMAPS:
        for ext in EXTS:
            p = d / f"{icon}.{ext}"
            if p.is_file():
                return "pixmaps", p, pixel_size(p)
    return None, None, 0


# --- which names to look at --------------------------------------------------
def _desktop_entry(path: Path) -> dict[str, str]:
    entry, inside = {}, False
    try:
        lines = path.read_text(errors="replace").splitlines()
    except OSError:
        return entry
    for raw in lines:
        line = raw.strip()
        if line.startswith("["):
            inside = line == "[Desktop Entry]"
            continue
        if inside and "=" in line and not line.startswith("#"):
            key, value = line.split("=", 1)
            entry.setdefault(key.strip(), value.strip())
    return entry


def desktop_icons() -> dict[str, list[Path]]:
    """Icon= -> desktop files, for visible apps. Desktop ids resolve like the
    spec says: the first data dir wins, so a user copy masks the system one
    (including a Hidden=true mask)."""
    by_id: dict[str, Path] = {}
    for d in DATA_DIRS:
        apps = d / "applications"
        if not apps.is_dir():
            continue
        for f in sorted(apps.rglob("*.desktop")):
            did = str(f.relative_to(apps)).replace("/", "-")
            by_id.setdefault(did, f)
    out: dict[str, list[Path]] = {}
    for f in by_id.values():
        e = _desktop_entry(f)
        if e.get("Type", "Application") != "Application":
            continue
        if e.get("NoDisplay", "").lower() == "true" or e.get("Hidden", "").lower() == "true":
            continue
        icon = e.get("Icon", "")
        if icon:
            out.setdefault(icon, []).append(f)
    return out


def bar_names() -> list[str]:
    """Theme names mapped in lume-shell-core's icon override table."""
    try:
        text = (REPO / "crates/lume-shell-core/src/icons.rs").read_text()
    except OSError:
        return []
    return sorted(set(re.findall(r'\(\s*"[^"]+"\s*,\s*"([a-zA-Z0-9._-]+)"\s*\)', text)))


# --- rasters ------------------------------------------------------------------
def load(path: Path, size: int) -> Image.Image:
    """The art as a size x size RGBA, aspect kept, content centred."""
    if path.suffix == ".svg":
        with tempfile.NamedTemporaryFile(suffix=".png") as tmp:
            subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size),
                            "--keep-aspect-ratio", str(path), "-o", tmp.name],
                           check=True, capture_output=True)
            with Image.open(tmp.name) as src:
                im = src.convert("RGBA")
    else:
        with Image.open(path) as src:
            im = src.convert("RGBA")
    w, h = im.size
    if w != h:
        side = max(w, h)
        sq = Image.new("RGBA", (side, side))
        sq.paste(im, ((side - w) // 2, (side - h) // 2))
        im = sq
    return im if im.size[0] == size else im.resize((size, size), Image.LANCZOS)


def measure(im: Image.Image):
    alpha = im.getchannel("A")
    solid = alpha.point(lambda v: 255 if v >= SOLID else 0)
    box = solid.getbbox()
    if not box:
        return None
    x0, y0, x1, y1 = box
    w, h = x1 - x0, y1 - y0
    fill = solid.crop(box).histogram()[255] / (w * h)
    soft = alpha.point(lambda v: 255 if v > 8 else 0).getbbox()
    # Its own drop shadow = soft alpha reaching visibly below the body.
    shadow = soft is not None and (soft[3] - y1) > 0.015 * im.size[1]
    return {"box": box, "side": max(w, h), "fill": fill,
            "aspect": min(w, h) / max(w, h), "shadow": shadow}


def place(im: Image.Image, m: dict, side: float) -> Image.Image:
    """Scale so the solid body spans `side`, body centred on a CANVAS square."""
    k = side / m["side"]
    n = max(1, round(im.size[0] * k))
    scaled = im.resize((n, n), Image.LANCZOS)
    x0, y0, x1, y1 = m["box"]
    out = Image.new("RGBA", (CANVAS, CANVAS))
    out.paste(scaled, (round(CANVAS / 2 - (x0 + x1) / 2 * k),
                       round(CANVAS / 2 - (y0 + y1) / 2 * k)))
    return out


class Template:
    """MacTahoe's squircle (with its anti-aliasing) and drop shadow, lifted as
    the per-pixel median alpha of clean icons: body exactly on the grid (no
    overhang) and filled like a plain squircle (no cut-outs)."""

    def __init__(self):
        g0 = round((1 - GRID) / 2 * CANVAS)
        g1 = CANVAS - g0
        files: list[Path] = []
        for tname in chain(BASE):
            if tname.startswith(NATIVE_PREFIX):
                for b in ICON_BASES:
                    d = b / tname / "apps/scalable"
                    if d.is_dir():
                        files += sorted(d.glob("*.svg"))
            if files:
                break
        if not files:
            sys.exit(f"error: no scalable app icons found for {BASE}")
        stride = max(1, len(files) // (TEMPLATE_SAMPLES * 6))
        alphas: list[bytes] = []
        for f in files[::stride]:
            try:
                im = load(f, CANVAS)
            except (subprocess.CalledProcessError, OSError):
                continue
            m = measure(im)
            if (m and all(abs(a - b) <= 1 for a, b in zip(m["box"], (g0, g0, g1, g1)))
                    and m["fill"] >= 0.95 and m["shadow"]):
                alphas.append(im.getchannel("A").tobytes())
                if len(alphas) == TEMPLATE_SAMPLES:
                    break
        if len(alphas) < 8:
            sys.exit(f"error: only {len(alphas)} clean {BASE} icons to lift the squircle from")
        mid = len(alphas) // 2
        median = bytes(sorted(px)[mid] for px in zip(*alphas))
        alpha = Image.frombytes("L", (CANVAS, CANVAS), median)
        # Body = the solid squircle grown 2px so its anti-aliased rim stays
        # with the plate; everything outside it is shadow.
        body = alpha.point(lambda v: 255 if v >= SOLID else 0).filter(ImageFilter.MaxFilter(5))
        black = Image.new("L", (CANVAS, CANVAS), 0)
        self.squircle = Image.composite(alpha, black, body)
        shadow_a = Image.composite(black, alpha, body)
        self.shadow = Image.merge("RGBA", (black, black, black, shadow_a))
        white = Image.new("L", (CANVAS, CANVAS), 255)
        plate = Image.merge("RGBA", (white, white, white, self.squircle))
        self.plate = Image.alpha_composite(self.shadow, plate)
        self.samples = len(alphas)


# --- the ladder -----------------------------------------------------------------
def plan() -> list[dict]:
    names: dict[str, list] = {k: list(v) for k, v in desktop_icons().items()}
    for n in bar_names():
        names.setdefault(n, []).append("bar")
    items = []
    for icon, sources in sorted(names.items(), key=lambda kv: kv[0].lower()):
        it = {"icon": icon, "sources": sources, "note": ""}
        items.append(it)
        key = icon
        if icon.startswith("/"):
            mm = HICOLOR_PATH.match(icon)
            if not mm or not Path(icon).is_file():
                it.update(rule="skip", note="absolute path outside hicolor")
                continue
            key = mm.group(1)
            it["absolute"] = True
        it["key"] = key
        pin = pinned(key)
        if pin:
            it.update(theme="pinned", file=pin, note="pinned art")
        else:
            tname, f, px = resolve(key)
            if tname is None:
                it.update(rule="skip", note="no art anywhere")
                continue
            it.update(theme=tname, file=f)
            if tname.startswith(NATIVE_PREFIX):
                if px >= SMALL_NATIVE:
                    it["rule"] = "native"
                    continue
                t2, f2, px2 = resolve(key, skip_native=True)
                if t2 is None or px2 <= px:
                    it.update(rule="native", note=f"theme art is only {px}px")
                    continue
                it.update(theme=t2, file=f2, note=f"theme art is only {px}px")
        if key in ALIASES and not pin:
            at, af, _ = resolve(ALIASES[key])
            if at and at.startswith(NATIVE_PREFIX):
                it.update(rule="alias", target=af)
                continue
            it["note"] = f"alias {ALIASES[key]} not in theme"
        m = measure(load(it["file"], WORK))
        if m is None:
            it.update(rule="skip", note="art is empty")
            continue
        it["m"] = m
        tile = m["aspect"] >= MIN_ASPECT and m["fill"] >= TILE_FILL
        on_grid = abs(m["side"] / WORK - GRID) <= TOLERANCE
        # Pinned art is never "ok": unwritten, it would lose to the theme's own.
        if tile and on_grid and m["fill"] < SQUARE_FILL and not pin:
            it["rule"] = "ok"
        else:
            it["rule"] = "tile" if tile else "plate"
    return items


def alias_hints(key: str) -> list[str]:
    tokens = [t for t in re.split(r"[.\-_ ]+", key.lower()) if len(t) >= 4 and t not in
              ("desktop", "default", "launcher", "client", "chrome", "browser", "github", "linux")]
    if not tokens:
        return []
    found = []
    for tname in chain(BASE):
        if not tname.startswith(NATIVE_PREFIX):
            continue
        for b in ICON_BASES:
            d = b / tname / "apps/scalable"
            if d.is_dir():
                found += [p.stem for p in d.glob("*.svg")
                          if any(t in p.stem.lower() for t in tokens)]
        if found:
            break
    return sorted(set(found))[:4]


def render(it: dict, tpl: Template) -> Image.Image:
    im = load(it["file"], WORK)
    m = it["m"]
    if it["rule"] == "plate":
        return Image.alpha_composite(tpl.plate, place(im, m, PLATE_LOGO * GRID * CANVAS))
    out = place(im, m, GRID * CANVAS)
    if not m["shadow"]:
        out.putalpha(ImageChops.darker(out.getchannel("A"), tpl.squircle))
        out = Image.alpha_composite(tpl.shadow, out)
    return out


def detail(it: dict) -> str:
    m = it.get("m")
    size = f"body {m['side'] * 256 / WORK:.0f}/256 fill {m['fill']:.2f}" if m else ""
    return "  ".join(s for s in (size, it["note"]) if s)


# --- output -------------------------------------------------------------------
def folder_dirs() -> list[tuple[str, int, int]]:
    """(overlay dir, size, scale) for each Yaru size dir that exists."""
    out = []
    for size in FOLDER_SIZES:
        for scale in (1, 2):
            rel = f"{size}x{size}{'@2x' if scale == 2 else ''}/places"
            if FOLDER_ICONS and (FOLDER_SRC / rel).is_dir():
                out.append((f"folders/{rel}", size, scale))
    return out


def index_text(name: str, base: str) -> str:
    dirs, extra = ["apps/scalable"], ""
    for d, size, scale in folder_dirs():
        dirs.append(d)
        extra += f"\n[{d}]\nSize={size}\nScale={scale}\nContext=Places\nType=Fixed\n"
    return INDEX.format(name=name, base=base, dirs=",".join(dirs)) + extra


def tint_folder(src: Path) -> "Image.Image":
    """Scale the saturation of the art, keeping hue, value and alpha."""
    im = Image.open(src).convert("RGBA")
    alpha = im.getchannel("A")
    h, s, v = im.convert("RGB").convert("HSV").split()
    s = s.point(lambda x: round(x * FOLDER_SATURATION))
    out = Image.merge("HSV", (h, s, v)).convert("RGB")
    out.putalpha(alpha)
    return out


def build_folders(owner: Path) -> None:
    """folders/: Yaru-blue's folder PNGs desaturated, rebuilt from scratch;
    the other overlay links to the owner's copy."""
    root = owner / "folders"
    if root.is_symlink():
        root.unlink()
    elif root.exists():
        shutil.rmtree(root)  # generated, nothing hand-made lives here
    for d, _size, _scale in folder_dirs():
        dest = owner / d
        dest.mkdir(parents=True)
        src_dir = FOLDER_SRC / d.removeprefix("folders/")
        for name in FOLDER_ICONS:
            src = src_dir / f"{name}.png"
            if src.exists():
                tint_folder(src.resolve()).save(dest / src.name, optimize=True)
    for name in OVERLAYS:
        if name == OWNER:
            continue
        link = OUT_ROOT / name / "folders"
        if link.is_symlink() or link.is_file():
            link.unlink()
        elif link.exists():
            shutil.rmtree(link)
        link.symlink_to(Path("..") / OWNER / "folders")


INDEX = """[Icon Theme]
Name={name}
Comment={base} with app icons normalized to its grid (generated by LumeOS scripts/normalize-theme-icons.py - do not edit)
Inherits={base},hicolor
Directories={dirs}

[apps/scalable]
Size=256
MinSize=8
MaxSize=1024
Context=Applications
Type=Scalable
"""


def build(items: list[dict]) -> tuple[Path, dict]:
    owner = OUT_ROOT / OWNER
    appdir = owner / "apps" / "scalable"
    assert appdir.resolve().is_relative_to(OUT_ROOT.resolve()) or not appdir.exists()
    if appdir.is_symlink():
        appdir.unlink()
    elif appdir.exists():
        shutil.rmtree(appdir)
    appdir.mkdir(parents=True)
    for name, base in OVERLAYS.items():
        root = OUT_ROOT / name
        root.mkdir(parents=True, exist_ok=True)
        (root / "index.theme").write_text(index_text(name, base))
        (root / "icon-theme.cache").unlink(missing_ok=True)  # a stale cache would win
        if name != OWNER:
            link = root / "apps" / "scalable"
            link.parent.mkdir(exist_ok=True)
            if link.is_symlink() or link.is_file():
                link.unlink()
            elif link.exists():
                shutil.rmtree(link)
            link.symlink_to(Path("..") / ".." / OWNER / "apps" / "scalable")

    build_folders(owner)

    tpl = Template() if any(i["rule"] in ("tile", "plate") for i in items) else None
    outputs = {}
    manifest = ["# icon\trule\tsource"]
    for it in items:
        rule = it["rule"]
        if rule == "alias":
            dest = appdir / f"{it['key']}{it['target'].suffix}"
            dest.symlink_to(it["target"])
        elif rule in ("tile", "plate"):
            dest = appdir / f"{it['key']}.png"
            render(it, tpl).save(dest, optimize=True)
        else:
            continue
        outputs[it["icon"]] = dest
        manifest.append(f"{it['key']}\t{rule}\t{it.get('target') or it['file']}")
    (owner / "lume-manifest.tsv").write_text("\n".join(manifest) + "\n")
    return appdir, outputs


def rewrite_absolute(items: list[dict], outputs: dict, dry: bool) -> list[str]:
    done = []
    for it in items:
        if not it.get("absolute") or it["icon"] not in outputs:
            continue
        for f in it["sources"]:
            if f == "bar":
                continue
            if not Path(f).is_relative_to(USER_APPS):
                done.append(f"  ! {f}: system file, Icon= left absolute (overlay won't apply)")
                continue
            if not dry:
                text = Path(f).read_text()
                Path(f).write_text(text.replace(f"Icon={it['icon']}\n", f"Icon={it['key']}\n"))
            done.append(f"  {str(f).replace(str(HOME), '~')}: Icon=<absolute> -> Icon={it['key']}")
    return done


def _font(size: int):
    for path in ("/usr/share/fonts/inter/Inter.ttc", "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
                 "/usr/share/fonts/TTF/DejaVuSans.ttf"):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    return ImageFont.load_default()


def sheet(items: list[dict], outputs: dict, path: Path) -> None:
    """Before | after pairs on a neutral grey, under a strip of native MacTahoe
    icons for scale."""
    cell, gap, pad, label = 88, 6, 18, 30
    changed = [i for i in items if i["icon"] in outputs]
    natives = [i for i in items if i["rule"] == "native" and not i["note"]]
    prefer = ("kitty", "ms-word", "org.gnome.Nautilus", "firefox", "google-chrome", "code",
              "com.spotify.Client", "org.gnome.Loupe", "discord", "whatsapp")
    natives.sort(key=lambda i: (i["key"] not in prefer, i["key"]))
    natives = natives[:8]
    font, small = _font(13), _font(11)
    cols = 4
    pair_w = cell * 2 + gap
    rows = (len(changed) + cols - 1) // cols
    width = pad + cols * (pair_w + pad)
    top = pad + 20 + cell + pad + 20
    height = top + rows * (cell + label + pad) + pad
    bg = (142, 142, 147)
    img = Image.new("RGBA", (width, height), bg + (255,))
    draw = ImageDraw.Draw(img)
    draw.text((pad, pad), "MacTahoe (reference, untouched)", fill="white", font=font)
    x = pad
    for it in natives:
        img.alpha_composite(load(it["file"], cell), (x, pad + 20))
        x += cell + gap
    draw.text((pad, pad + 20 + cell + pad), "before  |  after", fill="white", font=font)
    for n, it in enumerate(changed):
        r, c = divmod(n, cols)
        x0 = pad + c * (pair_w + pad)
        y0 = top + r * (cell + label + pad)
        img.alpha_composite(load(it["file"], cell), (x0, y0))
        img.alpha_composite(load(outputs[it["icon"]].resolve(), cell), (x0 + cell + gap, y0))
        draw.text((x0, y0 + cell + 3), it["key"][:30], fill="white", font=small)
        draw.text((x0, y0 + cell + 16), it["rule"], fill=(225, 225, 230), font=small)
    img.convert("RGB").save(path)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--check", action="store_true", help="print the plan, write nothing")
    ap.add_argument("--sheet", type=Path, help="write a before/after contact sheet (PNG)")
    ap.add_argument("--fix-desktop", action="store_true",
                    help="rewrite absolute hicolor Icon= paths to the bare name")
    args = ap.parse_args()
    if not shutil.which("rsvg-convert"):
        sys.exit("error: rsvg-convert (librsvg) is required")
    if not theme(BASE).exists:
        sys.exit(f"error: base theme {BASE} not found")

    items = plan()
    for tname in chain(BASE):
        for bad in theme(tname).broken:
            print(f"warning: {str(bad).replace(str(HOME), '~')} has no Directories= and hides "
                  f"the real '{tname}' index from Qt and GTK - delete it\n")
    order = {"alias": 0, "tile": 1, "plate": 2, "ok": 3, "native": 4, "skip": 5}
    print(f"{'ICON':34} {'RULE':7} DETAIL")
    print("-" * 78)
    for it in sorted(items, key=lambda i: (order[i["rule"]], i["icon"].lower())):
        if it["rule"] == "native" and not it["note"]:
            continue
        name = it.get("key", it["icon"])
        line = f"{name[:34]:34} {it['rule']:7} {detail(it)}"
        if it["rule"] in ("tile", "plate") and it["key"] not in ALIASES and not pinned(it["key"]):
            hints = alias_hints(it["key"])
            if hints:
                line += f"  [alias? {', '.join(hints)}]"
        print(line)
    counts = {r: sum(1 for i in items if i["rule"] == r) for r in order}
    print("-" * 78)
    print("  ".join(f"{r} {n}" for r, n in counts.items()))

    if args.check:
        pending = {i["icon"]: None for i in items
                   if i.get("absolute") and i["rule"] in ("alias", "tile", "plate")}
        for line in rewrite_absolute(items, pending, dry=True):
            print("--fix-desktop would rewrite" + line[1:] if line.startswith("  ") else line)
        print("--check: nothing written.")
        return

    appdir, outputs = build(items)
    print(f"\nwrote {len(outputs)} icon(s) to {str(appdir).replace(str(HOME), '~')}")
    lines = rewrite_absolute(items, outputs, dry=not args.fix_desktop)
    if lines and not args.fix_desktop:
        print("absolute Icon= paths the overlay cannot reach (re-run with --fix-desktop):")
    for line in lines:
        print(line)
    if args.sheet:
        sheet(items, outputs, args.sheet)
        print(f"sheet: {args.sheet}")


if __name__ == "__main__":
    main()
