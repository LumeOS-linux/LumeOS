// Pages of the rehearsal: made up here, only alike in kind to the games. They tell the bench what really happened, on a way of their own,
// so that what the bench concludes from outside can be compared with it.
const truth = (kind, data = {}) => fetch('/truth', {method: 'POST', keepalive: true, body: JSON.stringify({kind, page: location.pathname, clock: Date.now() / 1000, ...data})});
const params = new URLSearchParams(location.search);
addEventListener('pointerdown', e => truth('down', {on: e.target.closest('[data-n]')?.dataset.n || e.target.tagName}), true);
