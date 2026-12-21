// node docs/estudio/referencia.mjs > third_party/libcosmic/iced/widget/src/scroll_motion/reference.txt
// Runs «Suave B» (SuaveCurva in variantes.js, the page's own code) on the owner's recorded gestures and a few
// made-up ones, with frames every 16.667 ms, and writes every frame's position: the Rust engine
// (iced_widget::scroll_motion) must give the same ones (its tests read this file).
import fs from 'node:fs'; import vm from 'node:vm'; import path from 'node:path';
const dir = path.dirname(new URL(import.meta.url).pathname);
const html = fs.readFileSync(path.join(dir, 'scroll.html'), 'utf8');
const helpers = html.match(/const clamp=[\s\S]*?\n}\n/)[0];           // clamp + bezier
const ctx = { window: { VARIANTS: { hoje: {} } }, BAR_SPEC: [], Math, console };
vm.createContext(ctx);
vm.runInContext(helpers + '\nthis.clamp=clamp; this.bezier=bezier;', ctx);
vm.runInContext(fs.readFileSync(path.join(dir, 'gestos.js'), 'utf8'), ctx);
vm.runInContext(fs.readFileSync(path.join(dir, 'variantes.js'), 'utf8') + '\nthis.SuaveCurva=SuaveCurva;', ctx);
const P = ctx.window.VARIANTS.suaveB.p;
const FRAME = 16.667;
function run(name, events, max) {
  const eng = new ctx.SuaveCurva({ ...P }); const frames = [];
  const end = events[events.length - 1][0] + 600; let i = 0;
  for (let k = 0; k * FRAME <= end; k++) {
    const t = +(k * FRAME).toFixed(3);
    while (i < events.length && events[i][0] <= t) { eng.wheel(events[i][1], events[i][0], max); i++; }
    eng.frame(t, max); frames.push([t, +eng.off.toFixed(4)]);
  }
  return { name, max, events, frames };
}
const out = [];
const G = ctx.window.GESTOS; let all = [], t0 = 3.1;
for (const g of G) { for (const [t, v] of g) all.push([+(t0 + t).toFixed(3), -v / 120]); t0 += g[g.length - 1][0] + 1200; }
out.push(run('gestos reais do Gabriel', all, 100000));
out.push(run('1 degrau', [[5.2, 1]], 100000));
out.push(run('5 degraus lentos', [0, 1, 2, 3, 4].map(k => [5.2 + 220 * k, 1]), 100000));
out.push(run('giro rapido em pedacos', Array.from({ length: 40 }, (_, k) => [3 + 9.5 * k, 0.2667]), 100000));
out.push(run('volta no meio', [[4, 1], [4.5, 1], [90, -1]], 100000));
out.push(run('bate na borda', Array.from({ length: 12 }, (_, k) => [2 + 30 * k, 1]), 300));
out.push(run('inverte no caminho', [[4, 3], [60, -2]], 100000));
out.push(run('encurta logo depois', [[4, 5], [10, -3.5]], 100000));
out.push(run('inverte para tras do que mostra', [[0.2, 3], [5, -2.5]], 100000));
let txt = `# docs/estudio/variantes.js SuaveCurva, ${JSON.stringify(P)}\n# S <max> <name> | E <ms> <lines> | F <ms> <offset>\n`;
for (const s of out) {
  txt += `S ${s.max} ${s.name}\n`;
  const items = [...s.events.map(e => ['E', ...e]), ...s.frames.map(f => ['F', ...f])].sort((a, b) => a[1] - b[1] || (a[0] === 'E' ? -1 : 1));
  for (const [k, t, v] of items) txt += `${k} ${t} ${v}\n`;
}
process.stdout.write(txt);
