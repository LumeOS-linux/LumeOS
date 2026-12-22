// Tells the bench what really happened on the page. `data-ok` and `data-bad` name what a click on an element means.
const lab = (kind, data = {}) => fetch('/_ev', {method: 'POST', keepalive: true, body: JSON.stringify({kind, page: location.host + location.pathname, ...data})});
const params = new URLSearchParams(location.search);
lab('load', {title: document.title});
let keys = 0, codes = [];
setInterval(() => codes.length && lab('keys', {codes: codes.splice(0)}), 100);
addEventListener('pointerover', e => e.target.getAttribute?.('role') == 'menuitem' && lab('over', {on: e.target.textContent}), true);
addEventListener('pointerdown', e => {
  const hit = e.target.closest?.('[data-ok],[data-bad]');
  const wanted = document.querySelector('[data-goal]')?.getBoundingClientRect();
  // How far outside the wanted target the click fell: 0 when it is inside.
  const off = wanted && Math.round(Math.hypot(Math.max(wanted.left - e.clientX, 0, e.clientX - wanted.right), Math.max(wanted.top - e.clientY, 0, e.clientY - wanted.bottom)));
  lab('down', {x: e.clientX, y: e.clientY, button: e.button, off, n: params.get('n'), on: hit?.dataset.ok || hit?.dataset.bad || e.target.id || e.target.tagName});
}, true);
let pressed = 0;
addEventListener('pointerdown', e => pressed = e.timeStamp, true);
addEventListener('pointerup', e => lab('up', {held: Math.round(e.timeStamp - pressed)}), true);
addEventListener('click', e => {
  const hit = e.target.closest?.('[data-ok],[data-bad]');
  if (hit?.dataset.ok) lab('ok', {what: hit.dataset.ok});
  if (hit?.dataset.bad) lab('bad', {what: hit.dataset.bad});
}, true);
addEventListener('keydown', e => {
  keys++;
  codes.push((e.ctrlKey ? 'C-' : '') + (e.altKey ? 'A-' : '') + (e.metaKey ? 'M-' : '') + e.code + (e.key.length > 1 ? `(${e.key})` : ''));
  if (/^F\d+$/.test(e.key) || e.ctrlKey || e.altKey || e.metaKey) lab('hotkey', {key: e.key, ctrl: e.ctrlKey, alt: e.altKey});
}, true);
addEventListener('pagehide', () => lab('leave', {keys}));
