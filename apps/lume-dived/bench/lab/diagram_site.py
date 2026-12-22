#!/usr/bin/env python3
"""Prepares the files of Excalidraw (its own build, unpacked) for the box: diagram_site.py <build> <folder>/web

Nothing of the site changes but one script at the top: the language, the drawing a case begins with, and the scene told
to the bench each time the site saves it. Its service worker stays out, or it would answer in place of the bench.
"""
import pathlib, shutil, sys

TOP = """<script>
localStorage.setItem('i18nextLng', 'pt-BR');
(() => {
  const seed = new URLSearchParams(location.search).get('seed');
  if (seed) {
    const ask = new XMLHttpRequest(); ask.open('GET', '/' + seed, false); ask.send();
    localStorage.setItem('excalidraw', ask.responseText);
    history.replaceState(null, '', '/');
  }
  const tell = (kind, data) => fetch('/_ev', {method: 'POST', keepalive: false, body: JSON.stringify({kind, page: location.host, ...data})});
  let last = null, up = false, at = 0;
  setInterval(() => {
    const now = localStorage.getItem('excalidraw');
    if (now !== last || Date.now() - at > 2000) { last = now; at = Date.now(); tell('scene', {elements: JSON.parse(now || '[]')}) }
    if (!up && document.querySelector('.excalidraw canvas')) { up = true; tell('drawing-ready', {}) }
  }, 250);
})();
</script>"""

build, out = map(pathlib.Path, sys.argv[1:])
shutil.rmtree(out, ignore_errors=True)
shutil.copytree(build, out, ignore=shutil.ignore_patterns("*.map", "sw.js", "service-worker.js", "workbox-*", "screenshots", "og-image*", "oss_promo*", "Xiaolai", "index.html", "sitemap.xml"))
page = (build / "index.html").read_text()
assert page.count("<head>") == 1
(out / "xc.html").write_text(page.replace("<head>", "<head>" + TOP, 1))
print(sum(f.stat().st_size for f in out.rglob("*") if f.is_file()) // 1024, "kB")
