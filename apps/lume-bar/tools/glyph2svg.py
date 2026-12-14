"""Exports icon-font glyphs (by ligature name, or name=U+XXXX) as SVGs in an em square
centered on the glyph, so drawing the SVG at N px matches the font at
pixelSize N. Usage: glyph2svg.py OUT_DIR FONT [axis=value ...] -- names"""
import sys, os
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.boundsPen import BoundsPen
out, path = sys.argv[1], sys.argv[2]
rest = sys.argv[3:]
sep = rest.index('--')
axes = dict(a.split('=') for a in rest[:sep]); names = rest[sep+1:]
f = TTFont(path)
if axes and 'fvar' in f:
    from fontTools.varLib import instancer
    f = instancer.instantiateVariableFont(f, {k: float(v) for k, v in axes.items()})
cmap = f.getBestCmap(); gs = f.getGlyphSet(); upm = f['head'].unitsPerEm
lig = {}
for lk in f['GSUB'].table.LookupList.Lookup:
    for st in lk.SubTable:
        if lk.LookupType == 7: st = st.ExtSubTable
        for first, ligs in getattr(st, 'ligatures', {}).items():
            for l in ligs: lig[(first, tuple(l.Component))] = l.LigGlyph
os.makedirs(out, exist_ok=True)
for n in names:
    # "name=U+efc5" takes a codepoint (Nerd Fonts) instead of a ligature.
    if '=U+' in n:
        n, cp = n.split('=U+')
        g = cmap.get(int(cp, 16))
    else:
        gl = [cmap.get(ord(c)) for c in n]
        g = lig.get((gl[0], tuple(gl[1:]))) if None not in gl else None
    if g is None: print('missing', n); continue
    bp = BoundsPen(gs); gs[g].draw(bp)
    x0, y0, x1, y1 = bp.bounds
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    pen = SVGPathPen(gs); gs[g].draw(pen)
    # y up in the font: flip around the em square centered on the glyph.
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {upm} {upm}">'
           f'<path transform="translate({upm/2 - cx} {upm/2 + cy}) scale(1 -1)" d="{pen.getCommands()}"/></svg>')
    open(os.path.join(out, n + '.svg'), 'w').write(svg)
    print('ok', n)
