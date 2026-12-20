# LumeOS Wallpapers

## `lume-default.jpg`

- **License:** CC0 1.0 Universal (Public Domain Dedication) — `SPDX-License-Identifier: CC0-1.0` (<https://creativecommons.org/publicdomain/zero/1.0/>)
- **Origin:** Procedurally generated from scratch for LumeOS (no third-party artwork, stock imagery, or photographs). Introduced in commit `b47518d`.
- **Format:** 2560×1440 progressive JPEG (JFIF 1.01, RGB, no EXIF metadata, 108,292 bytes)
- **SHA-256:** `e282977244d6664304ba1199819cbd259047ff0eed59c17810bb7a6b1fb32657`

### Generation method

Rendered as a smooth dark sapphire/teal/indigo Gaussian mesh gradient with a subtle sinusoidal horizon luminance band at 640×360, then upscaled to 2560×1440 with bicubic resampling and saved as a progressive JPEG using Python 3 and Pillow:

```bash
python3 - assets/wallpapers/lume-default.jpg <<'PYEOF'
import math
import sys
from PIL import Image

out = sys.argv[1]
W, H = 640, 360
img = Image.new("RGB", (W, H))
px = img.load()

blobs = [
    (0.18, 0.25, 0.55, (28, 72, 138)),   # deep sapphire top-left
    (0.78, 0.22, 0.50, (34, 108, 146)),  # arctic teal top-right
    (0.50, 0.62, 0.60, (44, 52, 118)),   # indigo center wave
    (0.85, 0.80, 0.52, (20, 42, 82)),    # midnight blue bottom-right
    (0.15, 0.85, 0.48, (18, 30, 56)),    # slate shadow bottom-left
    (0.48, 0.35, 0.35, (62, 134, 190)),  # soft luminous accent glow
]

for y in range(H):
    ny = y / (H - 1)
    wave = 0.06 * math.sin(ny * math.pi * 2.2)
    for x in range(W):
        nx = x / (W - 1)
        r, g, b = 10.0, 14.0, 26.0
        for bx, by, rad, (cr, cg, cb) in blobs:
            dx = (nx - bx + wave)
            dy = (ny - by) * 0.85
            d2 = (dx * dx + dy * dy) / (rad * rad)
            w = math.exp(-d2 * 1.9)
            r += cr * w * 0.62
            g += cg * w * 0.62
            b += cb * w * 0.62
        band = math.exp(-(((ny - (0.52 + 0.08 * math.sin(nx * math.pi * 1.6))) / 0.14) ** 2))
        r += 18.0 * band
        g += 34.0 * band
        b += 54.0 * band
        px[x, y] = (
            max(0, min(255, int(r))),
            max(0, min(255, int(g))),
            max(0, min(255, int(b))),
        )

img = img.resize((2560, 1440), Image.Resampling.BICUBIC)
img.save(out, "JPEG", quality=92, optimize=True, progressive=True)
PYEOF
```
