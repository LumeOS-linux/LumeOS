// SPDX-License-Identifier: GPL-3.0-only
// Proposal A ("Vidro", macOS Tahoe's Liquid Glass): one widget as one SVG,
// card and content. lume-desktop draws the same markup (apps/lume-desktop/src/glass.rs
// is this file, ported line by line); the glass under it is the compositor's.
// Every coordinate is in logical px; the card sits MARGIN in, room for its shadow.
'use strict';
(function (root) {
  const MARGIN = 41;
  // SF Pro (Text, Display, Rounded): hhea ascender 1950, descender 494, of 2048.
  const ASC = 1950 / 2048, DESC = 494 / 2048;
  // CSS's line box: the glyphs' box centred in the line.
  const baseline = (top, lh, size) => top + lh / 2 + size * (ASC - (ASC + DESC) / 2);
  const centre = (cy, size) => cy + size * (ASC - (ASC + DESC) / 2);
  const n2 = (v) => String(Math.round(v * 100) / 100);
  // XML's five escaped, line breaks and tabs as spaces, and the control characters XML 1.0 refuses left out (as glass.rs).
  const esc = (s) => String(s).replace(/[\t\n\r]/g, ' ').replace(/[\u0000-\u001f\ufffe\uffff]/g, '')
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&apos;');
  // A colour that can go in an attribute: #rrggbb, or a grey.
  const colour = (s) => (/^#[0-9a-fA-F]{6}$/.test(s) ? s : '#8E8E93');

  const C = (hex, a) => ({ hex, a: a == null ? 1 : a });
  function ink(dark) {
    return dark
      ? { fg: C('#f5f5f7'), fg2: C('#ebebf5', 0.62), fg3: C('#ebebf5', 0.3), red: C('#ff453a'), track: C('#ffffff', 0.14),
          ring: [C('#5aa2da'), C('#bf5af2'), C('#ff9f0a')], bat: C('#30d158'), today: C('#ff453a'), todayFg: C('#ffffff'),
          glass: [[0, C('#3a3a40'), 0.10], [1, C('#1c1c20'), 0.02]], shadowK: 2.2, edge: 0.25, rimHi: 0.55, rimLo: 0.22 }
      : { fg: C('#1d1d1f'), fg2: C('#3c3c43', 0.66), fg3: C('#3c3c43', 0.34), red: C('#ff3b30'), track: C('#000000', 0.08),
          ring: [C('#3e86be'), C('#af52de'), C('#ff9500')], bat: C('#34c759'), today: C('#ff3b30'), todayFg: C('#ffffff'),
          glass: [[0, C('#ffffff'), 0.14], [0.45, C('#ffffff'), 0], [1, C('#ffffff'), -0.05]], shadowK: 1, edge: 0.06, rimHi: 1, rimLo: 0.45 };
  }
  const fill = (c) => `fill="${c.hex}"${c.a < 1 ? ` fill-opacity="${n2(c.a)}"` : ''}`;
  const stroke = (c) => `stroke="${c.hex}"${c.a < 1 ? ` stroke-opacity="${n2(c.a)}"` : ''}`;

  // The card's outline: a superellipse at each corner, the one the compositor cuts its glass with
  // (`Lens::corner` in lume-comp, F65), in 24 straight pieces per corner (the same path as the Rust).
  const SEGMENTS = 24;
  function squircle(w, h, r, smooth, inset) {
    const W = w - 2 * inset, H = h - 2 * inset, half = Math.min(W, H) / 2;
    r = Math.min(Math.max(r - inset, 0), Math.max(half, 0));
    const reach = Math.min(r * (1 + smooth), half);
    if (r <= 0 || reach <= 0) return `M${n2(inset)},${n2(inset)}h${n2(W)}v${n2(H)}h${n2(-W)}z`;
    const middle = (1 - Math.SQRT1_2) * r / reach, e = 2 * -Math.log2(1 - middle);
    const x0 = inset, y0 = inset, x1 = inset + W, y1 = inset + H;
    let d = '';
    for (const [sx, sy, up] of [[1, 1, true], [-1, 1, false], [-1, -1, true], [1, -1, false]]) {
      for (let i = 0; i <= SEGMENTS; i++) {
        const a = (up ? i : SEGMENTS - i) / SEGMENTS * Math.PI / 2;
        const qx = reach * (1 - Math.pow(Math.max(0, Math.cos(a)), e)), qy = reach * (1 - Math.pow(Math.max(0, Math.sin(a)), e));
        d += `${d ? 'L' : 'M'}${n2(sx > 0 ? x0 + qx : x1 - qx)},${n2(sy > 0 ? y0 + qy : y1 - qy)}`;
      }
    }
    return d + 'Z';
  }

  // One line of text, its box `top` and `lh` high, as CSS lays it.
  function text(x, top, lh, size, weight, family, c, s, anchor, extra) {
    return `<text x="${n2(x)}" y="${n2(baseline(top, lh, size))}" font-family="${family}" font-size="${n2(size)}" font-weight="${weight}" ${fill(c)}`
      + `${anchor && anchor !== 'start' ? ` text-anchor="${anchor}"` : ''}${extra || ''}>${s}</text>`;
  }
  // After SF Pro, families most Linux systems have (the same lists as glass.rs: without a match, resvg draws no text).
  const FALLBACK = ', Inter, Noto Sans, DejaVu Sans, Liberation Sans';
  const TEXT = 'SF Pro Text' + FALLBACK, DISPLAY = 'SF Pro Display' + FALLBACK, ROUNDED = 'SF Pro Rounded' + FALLBACK;

  function ring(x, y, d, w, pct, c, track) {
    const r = (d - w) / 2, cx = x + d / 2, cy = y + d / 2, len = 2 * Math.PI * r * Math.max(0, Math.min(100, pct)) / 100;
    let s = `<circle cx="${n2(cx)}" cy="${n2(cy)}" r="${n2(r)}" fill="none" ${stroke(track)} stroke-width="${n2(w)}"/>`;
    if (len > 0) s += `<circle cx="${n2(cx)}" cy="${n2(cy)}" r="${n2(r)}" fill="none" ${stroke(c)} stroke-width="${n2(w)}" stroke-linecap="round"`
      + ` stroke-dasharray="${n2(len)} ${n2(2 * Math.PI * r)}" transform="rotate(-90 ${n2(cx)} ${n2(cy)})"/>`;
    return s;
  }

  // Glyphs, drawn in a box of their own size at (x, y).
  const GLYPHS = {
    laptop: [22, 16, (c) => `<rect x="3" y="1.2" width="16" height="10.6" rx="1.8" fill="none" ${stroke(c)} stroke-width="1.8"/><path d="M1 14h20" fill="none" ${stroke(c)} stroke-width="2" stroke-linecap="round"/>`],
    mouse: [14, 20, (c) => `<rect x="1.2" y="1.2" width="11.6" height="17.6" rx="5.8" fill="none" ${stroke(c)} stroke-width="1.8"/><path d="M7 4.5v3.5" fill="none" ${stroke(c)} stroke-width="1.8" stroke-linecap="round"/>`],
    keyboard: [22, 14, (c) => `<rect x="1" y="1" width="20" height="12" rx="2.4" fill="none" ${stroke(c)} stroke-width="1.7"/><path d="M5 5h.01M8.5 5h.01M12 5h.01M15.5 5h.01M7 9.2h8" fill="none" ${stroke(c)} stroke-width="1.8" stroke-linecap="round"/>`],
    headset: [18, 18, (c) => `<path d="M2 12V9a7 7 0 0 1 14 0v3" fill="none" ${stroke(c)} stroke-width="1.8" stroke-linecap="round"/><rect x="1.2" y="10.5" width="4.2" height="6.5" rx="1.6" ${fill(c)}/><rect x="12.6" y="10.5" width="4.2" height="6.5" rx="1.6" ${fill(c)}/>`],
    device: [16, 20, (c) => `<rect x="1.2" y="1.2" width="13.6" height="17.6" rx="3" fill="none" ${stroke(c)} stroke-width="1.8"/>`],
    bolt: [8, 12, (c) => `<path d="M4.8 0 0.6 6.6h3l-.8 5.4 4.6-7H4.2z" ${fill(c)}/>`],
  };
  function glyph(kind, cx, cy, c) {
    const [w, h, draw] = GLYPHS[kind] || GLYPHS.device;
    return `<g transform="translate(${n2(cx - w / 2)} ${n2(cy - h / 2)})">${draw(c)}</g>`;
  }

  const L10N = {
    pt: { wd: ['domingo', 'segunda-feira', 'terça-feira', 'quarta-feira', 'quinta-feira', 'sexta-feira', 'sábado'],
          wdS: ['DOM', 'SEG', 'TER', 'QUA', 'QUI', 'SEX', 'SÁB'],
          mo: ['janeiro', 'fevereiro', 'março', 'abril', 'maio', 'junho', 'julho', 'agosto', 'setembro', 'outubro', 'novembro', 'dezembro'],
          ini: ['D', 'S', 'T', 'Q', 'Q', 'S', 'S'], long: (d, m) => `${d} de ${m}`,
          noEv: 'Sem eventos hoje', mem: 'Memória', sys: 'SISTEMA', bat: 'BATERIAS', charging: 'Carregando', onBat: 'Na bateria', full: 'Carregada',
          noBat: 'Sem baterias', hist: (m) => `CPU · ${m} min`, dev: { mouse: 'Mouse', keyboard: 'Teclado', headset: 'Fone', laptop: 'Notebook', other: 'Bateria' } },
    en: { wd: ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'],
          wdS: ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'],
          mo: ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'],
          ini: ['S', 'M', 'T', 'W', 'T', 'F', 'S'], long: (d, m) => `${m} ${d}`,
          noEv: 'No events today', mem: 'Memory', sys: 'SYSTEM', bat: 'BATTERIES', charging: 'Charging', onBat: 'On battery', full: 'Charged',
          noBat: 'No batteries', hist: (m) => `CPU · ${m} min`, dev: { mouse: 'Mouse', keyboard: 'Keyboard', headset: 'Headset', laptop: 'Laptop', other: 'Battery' } },
  };
  const upper = (s) => s.toUpperCase();
  const first = (s) => s.split('-')[0];

  function monthGrid(y, m) {
    const off = new Date(y, m, 1).getDay(), days = new Date(y, m + 1, 0).getDate();
    const weeks = []; let wk = Array(7).fill(0);
    for (let i = 0; i < off + days; i++) {
      if (i >= off) wk[i % 7] = i - off + 1;
      if (i % 7 === 6) { weeks.push(wk); wk = Array(7).fill(0); }
    }
    if (wk.some((x) => x)) weeks.push(wk);
    return weeks;
  }

  // A battery's name: its kind, or its model when the kind does not say which one it is (another kind, or two of the same).
  function label(T, b, all) {
    const model = (b.name || '').trim(), twins = all.filter((o) => o.kind === b.kind).length > 1;
    return model && (b.kind === 'other' || twins) ? model : (T.dev[b.kind] || T.dev.other);
  }

  /// The SVG of a widget. `d`: { y, mo, day, wd, h, mi, cpu, mem, gpu, hist[], laptop:{pct,charging,full}|null, devices:[{kind,pct,name}], events:[{t,end,title,color}] }.
  /// `lang`: 'pt' | 'en', or { words, dates }: the words follow LC_MESSAGES and the dates LC_TIME, as in lume-desktop.
  function widget(kind, w, h, p, d, dark, lang) {
    const L = typeof lang === 'string' ? { words: lang, dates: lang } : lang;
    const k = ink(dark), T = L10N[L.words], DT = L10N[L.dates], pad = p.pad, iw = w - 2 * pad, ih = h - 2 * pad, bot = pad + ih;
    const W = w + 2 * MARGIN, H = h + 2 * MARGIN;
    const capLh = Math.round(p.capPx * 1.25), ls = n2(p.capPx * 0.04);
    const cap = (x, top, s, c, anchor) => text(x, top, capLh, p.capPx, 600, TEXT, c, esc(s), anchor, ` letter-spacing="${ls}" style="font-feature-settings:'calt' 1"`);
    let defs = '', body = '';

    // --- the card
    const P = squircle(w, h, p.radius, p.smooth, 0);
    const ang = 165 * Math.PI / 180, dx = Math.sin(ang), dy = -Math.cos(ang), len = Math.abs(w * dx) + Math.abs(h * dy);
    const stops = k.glass.map(([o, c, da]) => `<stop offset="${n2(o)}" stop-color="${c.hex}" stop-opacity="${n2(Math.max(0, Math.min(1, p.tint + da)))}"/>`).join('');
    defs += `<filter id="s" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="${n2(p.shBlur / 2)}"/></filter>`
      + `<filter id="e" x="-10%" y="-10%" width="120%" height="120%"><feGaussianBlur stdDeviation="1"/></filter>`
      + `<linearGradient id="g" gradientUnits="userSpaceOnUse" x1="${n2(w / 2 - dx * len / 2)}" y1="${n2(h / 2 - dy * len / 2)}" x2="${n2(w / 2 + dx * len / 2)}" y2="${n2(h / 2 + dy * len / 2)}">${stops}</linearGradient>`
      + `<linearGradient id="r" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="${w}" y2="${h}">`
      + `<stop offset="0" stop-color="#ffffff" stop-opacity="${n2(k.rimHi * p.rim)}"/><stop offset="0.32" stop-color="#ffffff" stop-opacity="${n2(k.rimLo * p.rim * 0.35)}"/>`
      + `<stop offset="0.68" stop-color="#ffffff" stop-opacity="${n2(k.rimLo * p.rim * 0.3)}"/><stop offset="1" stop-color="#ffffff" stop-opacity="${n2(k.rimHi * p.rim * 0.75)}"/></linearGradient>`;
    body += `<path d="${P}" fill="#000000" fill-opacity="${n2(Math.min(0.6, p.shA * k.shadowK))}" transform="translate(0 ${n2(p.shY)})" filter="url(#s)"/>`
      + `<path d="${P}" fill="#000000" fill-opacity="${n2(k.edge)}" filter="url(#e)"/>`
      + `<path d="${P}" fill="url(#g)"/>`;
    // The light on the edge (in LumeOS the compositor's, with its lens: there `rim` is 0).
    if (p.rim > 0) body += `<path d="${squircle(w, h, p.radius, p.smooth, 0.5)}" fill="none" stroke="url(#r)" stroke-width="1"/>`
      + `<path d="${squircle(w, h, p.radius, p.smooth, 1.5)}" fill="none" stroke="#ffffff" stroke-opacity="${n2(0.12 * p.rim)}" stroke-width="1"/>`;

    // A title that may not fit fades out over its last 14 px.
    let clips = 0;
    const fading = (x, width, inner) => {
      const id = 'f' + (clips++);
      defs += `<linearGradient id="${id}g" gradientUnits="userSpaceOnUse" x1="${n2(x + width - 14)}" y1="0" x2="${n2(x + width)}" y2="0"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#ffffff" stop-opacity="0"/></linearGradient>`
        + `<mask id="${id}" maskUnits="userSpaceOnUse" x="${n2(x)}" y="0" width="${n2(width)}" height="${h}"><rect x="${n2(x)}" y="0" width="${n2(width)}" height="${h}" fill="url(#${id}g)"/></mask>`;
      return `<g mask="url(#${id})">${inner}</g>`;
    };
    const events = (x, colW, n, compact, y0) => {
      const ev = d.events.slice(0, n), bh = 2 * p.bodyPx + 5, gap = compact ? 5 : 7;
      if (!ev.length) {
        const top = compact ? bot - (p.bodyPx + 3) : y0 + gap;
        return text(x, top, p.bodyPx + 3, p.bodyPx, 500, TEXT, k.fg2, esc(T.noEv));
      }
      let s = '';
      ev.forEach((e, i) => {
        const top = compact ? bot - ev.length * (bh + gap) + gap + i * (bh + gap) : y0 + gap + i * (bh + gap);
        s += `<rect x="${n2(x)}" y="${n2(top)}" width="3" height="${n2(bh)}" rx="1.5" ${fill(C(colour(e.color)))}/>`;
        s += fading(x + 10, colW - 10, text(x + 10, top, p.bodyPx + 3, p.bodyPx, 600, TEXT, k.fg, esc(e.title)));
        s += text(x + 10, top + p.bodyPx + 3, p.bodyPx + 2, p.bodyPx - 1, 500, TEXT, k.fg2, `${esc(e.t)}–${esc(e.end)}`);
      });
      return s;
    };
    const grid = (gx, gy, gw, gh, numPx, title) => {
      const weeks = monthGrid(d.y, d.mo), head = title ? capLh + 2 : 0, cw = gw / 7;
      const rowH = (gh - head - 14) / weeks.length, dot = Math.min(rowH, cw) - 1;
      let s = title ? cap(gx, gy, upper(DT.mo[d.mo % 12]), k.red) : '';
      DT.ini.forEach((c, i) => { s += text(gx + cw * (i + 0.5), gy + head, 14, p.capPx - 1.5, 600, TEXT, i === 0 || i === 6 ? k.fg3 : k.fg2, c, 'middle'); });
      weeks.forEach((wk, r) => wk.forEach((n, i) => {
        if (!n) return;
        const cx = gx + cw * (i + 0.5), cy = gy + head + 14 + rowH * (r + 0.5);
        if (n === d.day) {
          s += `<circle cx="${n2(cx)}" cy="${n2(cy)}" r="${n2(dot / 2)}" ${fill(k.today)}/>`;
          s += `<text x="${n2(cx)}" y="${n2(centre(cy, numPx))}" font-family="${TEXT}" font-size="${n2(numPx)}" font-weight="700" ${fill(k.todayFg)} text-anchor="middle">${n}</text>`;
        } else {
          s += `<text x="${n2(cx)}" y="${n2(centre(cy, numPx))}" font-family="${TEXT}" font-size="${n2(numPx)}" font-weight="500" ${fill(i === 0 || i === 6 ? k.fg2 : k.fg)} text-anchor="middle">${n}</text>`;
        }
      }));
      return s;
    };
    const dial = (x, y, D, small) => {
      const c = D / 2, cx = x + c, cy = y + c;
      let s = '';
      for (let i = 0; i < 60; i++) {
        const a = i * Math.PI / 30, hour = i % 5 === 0, r1 = c - 3, r2 = c - (hour ? 9 : 6);
        s += `<line x1="${n2(cx + r1 * Math.sin(a))}" y1="${n2(cy - r1 * Math.cos(a))}" x2="${n2(cx + r2 * Math.sin(a))}" y2="${n2(cy - r2 * Math.cos(a))}" ${stroke(hour ? k.fg2 : k.fg3)} stroke-width="${hour ? 1.6 : 0.9}" stroke-linecap="round"/>`;
      }
      const nsz = Math.round(D * 0.1), nr = c - 12 - nsz * 0.78;
      for (let hr = 1; hr <= 12; hr++) {
        const a = hr * Math.PI / 6;
        s += `<text x="${n2(cx + nr * Math.sin(a))}" y="${n2(centre(cy - nr * Math.cos(a), nsz))}" font-family="${ROUNDED}" font-size="${nsz}" font-weight="600" ${fill(k.fg)} text-anchor="middle">${hr}</text>`;
      }
      if (small) {
        const sz = Math.round(D * 0.07);
        s += `<text x="${n2(cx)}" y="${n2(centre(cy - D * 0.2, sz))}" font-family="${TEXT}" font-size="${sz}" font-weight="600" ${fill(k.fg2)} text-anchor="middle" letter-spacing="${n2(sz * 0.04)}" style="font-feature-settings:'calt' 1">${DT.wdS[d.wd % 7]} ${d.day}</text>`;
      }
      const hand = (an, ln, wd) => `<line x1="${n2(cx - 7 * Math.sin(an))}" y1="${n2(cy + 7 * Math.cos(an))}" x2="${n2(cx + ln * Math.sin(an))}" y2="${n2(cy - ln * Math.cos(an))}" ${stroke(k.fg)} stroke-width="${wd}" stroke-linecap="round"/>`;
      s += hand(((d.h % 12) + d.mi / 60) * Math.PI / 6, c * 0.5, 4.6) + hand(d.mi * Math.PI / 30, c * 0.74, 3.2);
      s += `<circle cx="${n2(cx)}" cy="${n2(cy)}" r="4" ${fill(k.fg)}/><circle cx="${n2(cx)}" cy="${n2(cy)}" r="1.6" ${fill(k.red)}/>`;
      return s;
    };
    const pct = (x, top, lh, size, c, v, anchor, family) => text(x, top, lh, size, 600, family || ROUNDED, c, `${v}<tspan font-size="${n2(size * 0.62)}">%</tspan>`, anchor);

    // --- the content
    let s = '';
    const two = (v) => String(v).padStart(2, '0');
    if (kind === 'clock') {
      if (w === h) s += dial(pad + (iw - Math.min(iw, ih)) / 2, pad + (ih - Math.min(iw, ih)) / 2, Math.min(iw, ih), true);
      else {
        const D = ih; s += dial(pad, pad, D, false);
        const tl = Math.round(p.clockPx), total = tl + 8 + 20 + 17, top = pad + (ih - total) / 2, x = pad + D + pad + 2;
        s += text(x - 2, top, tl, p.clockPx, p.clockW, DISPLAY, k.fg, `${two(d.h)}:${two(d.mi)}`, null, ` letter-spacing="${n2(-p.clockPx * 0.01)}" style="font-feature-settings:'calt' 1"`);
        s += text(x, top + tl + 8, 20, p.bodyPx + 3, 600, TEXT, k.fg, esc(DT.wd[d.wd % 7]));
        s += text(x, top + tl + 28, 17, p.bodyPx + 1, 500, TEXT, k.fg2, esc(DT.long(d.day, DT.mo[d.mo % 12])));
      }
    } else if (kind === 'calendar') {
      const dayLh = Math.round(p.dayPx * 1.02);
      const today = (x) => cap(x, pad, upper(first(DT.wd[d.wd % 7])), k.red)
        + text(x - 1, pad + capLh + 2, dayLh, p.dayPx, p.dayW, DISPLAY, k.fg, String(d.day), null, ` letter-spacing="${n2(-p.dayPx * 0.01)}" style="font-feature-settings:'calt' 1"`);
      if (w === h && w < 2 * p.s) {
        s += today(pad) + events(pad, iw, 1, true);
      } else if (h < 2 * p.s) {
        const lw = Math.floor((iw - pad) * 0.47), gx = pad + lw + pad, gw = iw - pad - lw;
        s += today(pad) + events(pad, lw, 2, true) + grid(gx, pad, gw, ih, p.bodyPx - 1, true);
      } else {
        s += cap(pad, pad, upper(first(DT.wd[d.wd % 7])), k.red);
        s += text(pad, pad + capLh, 24, 20, 700, DISPLAY, k.fg, esc(DT.long(d.day, DT.mo[d.mo % 12])));
        const gy = pad + capLh + 24 + 8, gh = 160;
        s += grid(pad, gy, iw, gh, p.bodyPx, false);
        s += `<rect x="${pad}" y="${n2(gy + gh + 8)}" width="${n2(iw)}" height="1" ${fill(k.track)}/>`;
        s += events(pad, iw, 3, false, gy + gh + 9);
      }
    } else if (kind === 'system') {
      s += cap(pad, pad, T.sys, k.fg2);
      const items = [['CPU', d.cpu, k.ring[0]], [T.mem, d.mem, k.ring[1]]];
      if (w > h && d.gpu != null) items.push(['GPU', d.gpu, k.ring[2]]);
      const D = w > h ? 64 : 66, top = bot - (D + 6 + 14);
      const xs = w > h ? items.map((_, i) => pad + i * (D + 14)) : [pad, pad + iw - D];
      items.forEach(([lb, v, c], i) => {
        s += ring(xs[i], top, D, p.ring, v, c, k.track);
        s += pct(xs[i] + D / 2, top + D / 2 - 10, 20, 16, k.fg, v, 'middle');
        s += text(xs[i] + D / 2, top + D + 6, 14, p.bodyPx - 1, 600, TEXT, k.fg2, esc(lb), 'middle');
      });
      if (w > h) {
        const rw = items.length * D + (items.length - 1) * 14, sx = pad + rw + pad, sw = iw - rw - pad, sh = D + 4, sy = bot - (sh + 6 + 14);
        const hist = d.hist.length > 1 ? d.hist : [d.cpu, d.cpu];
        const pts = hist.map((v, i) => [sx + i * sw / (hist.length - 1), sy + sh - v / 100 * (sh - 4) - 2]);
        const line = pts.map((q, i) => (i ? 'L' : 'M') + n2(q[0]) + ',' + n2(q[1])).join('');
        defs += `<linearGradient id="h" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${k.ring[0].hex}" stop-opacity="0.35"/><stop offset="1" stop-color="${k.ring[0].hex}" stop-opacity="0"/></linearGradient>`;
        s += `<path d="${line}L${n2(sx + sw)},${n2(sy + sh)}L${n2(sx)},${n2(sy + sh)}Z" fill="url(#h)"/>`;
        s += `<path d="${line}" fill="none" ${stroke(k.ring[0])} stroke-width="1.8" stroke-linejoin="round" stroke-linecap="round"/>`;
        s += text(sx, sy + sh + 6, 14, p.bodyPx - 1, 600, TEXT, k.fg2, esc(T.hist(d.histMin)));
      }
    } else if (kind === 'battery') {
      s += cap(pad, pad, T.bat, k.fg2);
      const col = (b) => (b.pct <= 20 ? k.red : k.bat);
      const all = (d.laptop ? [{ kind: 'laptop', pct: d.laptop.pct }] : []).concat(d.devices);
      if (!all.length) {
        s += text(pad, bot - (p.bodyPx + 3), p.bodyPx + 3, p.bodyPx, 500, TEXT, k.fg2, esc(T.noBat));
      } else if (w === h) {
        const main = all[0], rows = all.slice(1, 3), top = bot - (52 + 8 + rows.length * 20);
        s += ring(pad, top, 52, p.ring, main.pct, col(main), k.track) + glyph(main.kind, pad + 26, top + 26, k.fg);
        s += pct(pad + 64, top + 5, 28, 26, k.fg, main.pct);
        const st = main.kind === 'laptop' ? (d.laptop.full ? T.full : d.laptop.charging ? T.charging : T.onBat) : label(T, main, all);
        const charging = main.kind === 'laptop' && d.laptop.charging && !d.laptop.full;
        if (charging) s += glyph('bolt', pad + 64 + 4, top + 33 + 7, k.fg2);
        s += text(pad + 64 + (charging ? 12 : 0), top + 33, 14, p.bodyPx - 1, 500, TEXT, k.fg2, esc(st));
        rows.forEach((b, i) => {
          const y = top + 52 + 8 + i * 20;
          s += glyph(b.kind, pad + 11, y + 10, k.fg2);
          s += fading(pad + 30, iw - 30 - 40, text(pad + 30, y, 20, p.bodyPx, 500, TEXT, k.fg, esc(label(T, b, all))));
          s += pct(pad + iw, y, 20, p.bodyPx, k.fg, b.pct, 'end');
        });
      } else {
        const shown = all.slice(0, 4), colW = 84, gap = (iw - shown.length * colW) / shown.length, top = bot - (64 + 6 + 16);
        shown.forEach((b, i) => {
          const x = pad + gap / 2 + i * (colW + gap);
          s += ring(x + 10, top, 64, p.ring, b.pct, col(b), k.track) + glyph(b.kind, x + 42, top + 32, k.fg);
          s += pct(x + 42, top + 70, 16, p.bodyPx + 1, k.fg, b.pct, 'middle');
        });
      }
    }
    return `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}" viewBox="0 0 ${W} ${H}"><defs>${defs}</defs>`
      + `<g transform="translate(${MARGIN} ${MARGIN})">${body}${s}</g></svg>`;
  }

  root.GlassA = { widget, squircle, MARGIN };
})(window);
