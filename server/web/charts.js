'use strict';
/* SaveSquirrel charts: hand-written SVG, no dependencies (DESIGN 9.6).
   Colors come from CSS custom properties (--c1..--c8, --c-other, heatmap levels) so light/dark
   swap in one place. Every mark carries data-tip for the shared hover tooltip. */
const Charts = (() => {
  const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
  const SLOTS = 8;

  /** Duration text: 3 小时 20 分 / 45 分 / 30 秒 */
  function dur(s) {
    s = Math.round(s || 0);
    if (s < 60) return s + ' 秒';
    const h = Math.floor(s / 3600), m = Math.round((s % 3600) / 60);
    if (!h) return m + ' 分';
    if (h >= 100) return h + ' 小时';
    return m ? `${h} 小时 ${m} 分` : `${h} 小时`;
  }
  /** Short axis text: 12h / 30m */
  function durShort(s) {
    if (s >= 3600) { const h = s / 3600; return (h >= 10 || Number.isInteger(h) ? Math.round(h) : h.toFixed(1)) + 'h'; }
    return Math.round(s / 60) + 'm';
  }
  /** Nice axis maximum + tick step for seconds. */
  function niceTicks(max) {
    const steps = [60, 300, 600, 900, 1800, 3600, 7200, 3 * 3600, 6 * 3600, 12 * 3600, 86400, 2 * 86400, 5 * 86400, 10 * 86400, 20 * 86400, 50 * 86400];
    if (max <= 0) return { top: 3600, step: 1200 };
    for (const st of steps) if (max / st <= 4) return { top: Math.ceil(max / st) * st, step: st };
    const st = Math.pow(10, Math.ceil(Math.log10(max / 4)));
    return { top: Math.ceil(max / st) * st, step: st };
  }
  /** Color of a key: fixed slot by its position in the key list (entity order), "其他" gray. */
  const color = (i, key) => key === '_other' ? 'var(--c-other)' : `var(--c${(i % SLOTS) + 1})`;

  /** Path of a rect with rounded top corners (the data end), anchored on the baseline. */
  function topRounded(x, y, w, h, r) {
    r = Math.min(r, w / 2, h);
    if (h <= 0 || w <= 0) return '';
    return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + h}Z`;
  }

  function legend(keys) {
    if (keys.length < 2) return '';
    return `<ul class="viz-legend">${keys.map((k, i) => `<li><i style="background:${color(i, k.key)}"></i><span>${esc(k.label)}</span><b>${esc(dur(k.secs))}</b></li>`).join('')}</ul>`;
  }

  /** Stacked columns over time. buckets: [{label, secs, parts:{key:secs}}], keys: [{key,label,secs}] */
  function stack(buckets, keys, opt = {}) {
    const W = 760, H = opt.height || 240, L = 44, B = 26, T = 10, R = 8;
    const max = Math.max(0, ...buckets.map(b => b.secs));
    const { top, step } = niceTicks(max);
    const n = Math.max(1, buckets.length), pw = (W - L - R) / n;
    const bw = Math.max(2, Math.min(36, pw * 0.72));
    const y = v => T + (H - T - B) * (1 - v / top);
    let g = '';
    for (let v = 0; v <= top + 1e-6; v += step) g += `<line class="grid" x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}"/><text class="ax" x="${L - 6}" y="${y(v) + 4}" text-anchor="end">${durShort(v)}</text>`;
    const every = Math.max(1, Math.ceil(n / (W / 54)));
    let marks = '', hits = '';
    buckets.forEach((b, i) => {
      const x = L + i * pw + (pw - bw) / 2;
      let acc = 0;
      const segs = keys.map((k, ki) => ({ k, ki, v: (b.parts || {})[k.key] || 0 })).filter(s => s.v > 0);
      segs.forEach((s, si) => {
        const y0 = y(acc), y1 = y(acc + s.v);
        const hh = Math.max(0, y0 - y1 - (si > 0 ? 2 : 0)); // 2px surface gap between stacked fills
        marks += si === segs.length - 1
          ? `<path d="${topRounded(x, y1, bw, hh, 4)}" fill="${color(s.ki, s.k.key)}"/>`
          : `<rect x="${x}" y="${y1}" width="${bw}" height="${hh}" fill="${color(s.ki, s.k.key)}"/>`;
        acc += s.v;
      });
      const tip = `<b>${esc(b.label)}</b> · ${esc(dur(b.secs))}` + segs.slice().reverse().map(s => `<br><i style="background:${color(s.ki, s.k.key)}"></i>${esc(s.k.label)} ${esc(dur(s.v))}`).join('');
      hits += `<rect class="hit" x="${L + i * pw}" y="${T}" width="${pw}" height="${H - T - B}" data-tip="${esc(tip)}"/>`;
      if (i % every === 0) marks += `<text class="ax" x="${L + i * pw + pw / 2}" y="${H - 8}" text-anchor="middle">${esc(b.label)}</text>`;
    });
    const total = buckets.reduce((a, b) => a + b.secs, 0);
    return `<div class="viz"><svg viewBox="0 0 ${W} ${H}" role="img" aria-label="${esc(opt.label || '游玩时长')}，共 ${esc(dur(total))}">${g}<line class="base" x1="${L}" x2="${W - R}" y1="${y(0)}" y2="${y(0)}"/>${marks}${hits}</svg></div>` + (opt.legend === false ? '' : legend(keys));
  }

  /** Single-series columns (hour of day, weekday, daily). values: [secs], labels: [text] */
  function cols(values, labels, opt = {}) {
    const W = opt.width || 760, H = opt.height || 160, L = 40, B = 24, T = 8, R = 6;
    const max = Math.max(0, ...values);
    const { top, step } = niceTicks(max);
    const n = Math.max(1, values.length), pw = (W - L - R) / n, bw = Math.max(2, Math.min(28, pw * 0.7));
    const y = v => T + (H - T - B) * (1 - v / top);
    let s = '';
    for (let v = 0; v <= top + 1e-6; v += step) s += `<line class="grid" x1="${L}" x2="${W - R}" y1="${y(v)}" y2="${y(v)}"/><text class="ax" x="${L - 6}" y="${y(v) + 4}" text-anchor="end">${durShort(v)}</text>`;
    const every = opt.every || Math.max(1, Math.ceil(n / (W / 40)));
    values.forEach((v, i) => {
      const x = L + i * pw + (pw - bw) / 2;
      if (v > 0) s += `<path d="${topRounded(x, y(v), bw, y(0) - y(v), 4)}" fill="var(--c1)"/>`;
      s += `<rect class="hit" x="${L + i * pw}" y="${T}" width="${pw}" height="${H - T - B}" data-tip="${esc(`<b>${esc(labels[i])}</b> · ${esc(dur(v))}`)}"/>`;
      if (i % every === 0) s += `<text class="ax" x="${L + i * pw + pw / 2}" y="${H - 7}" text-anchor="middle">${esc(labels[i])}</text>`;
    });
    return `<div class="viz"><svg viewBox="0 0 ${W} ${H}" role="img" aria-label="${esc(opt.label || '')}">${s}<line class="base" x1="${L}" x2="${W - R}" y1="${y(0)}" y2="${y(0)}"/></svg></div>`;
  }

  /** Horizontal bars with direct labels (top games). items: [{key,label,secs,href?,icon?}] */
  function hbars(items, opt = {}) {
    const max = Math.max(1, ...items.map(i => i.secs));
    return `<ol class="hbars">${items.map((it, i) => `<li data-tip="${esc(`<b>${esc(it.label)}</b> · ${esc(dur(it.secs))}`)}">
      ${it.icon ? `<img src="${esc(it.icon)}" alt="" loading="lazy">` : ''}
      <div class="hb-main"><div class="hb-l"><span>${it.href ? `<a href="${esc(it.href)}">${esc(it.label)}</a>` : esc(it.label)}</span><b>${esc(dur(it.secs))}</b></div>
      <div class="hb-bar"><i style="width:${(it.secs / max * 100).toFixed(1)}%;background:${opt.colored ? color(i, it.key) : 'var(--c1)'}"></i></div></div></li>`).join('')}</ol>`;
  }

  /** Donut of shares. keys: [{key,label,secs}] */
  function donut(keys, opt = {}) {
    const total = keys.reduce((a, k) => a + k.secs, 0);
    if (!total) return '';
    const R = 70, r = 46, C = 80;
    let a0 = -Math.PI / 2, s = '';
    keys.forEach((k, i) => {
      const frac = k.secs / total;
      if (frac <= 0) return;
      const a1 = a0 + frac * Math.PI * 2;
      const large = a1 - a0 > Math.PI ? 1 : 0;
      const p = (rad, a) => `${(C + rad * Math.cos(a)).toFixed(2)},${(C + rad * Math.sin(a)).toFixed(2)}`;
      const d = frac >= 0.9999
        ? `M${C - R},${C}a${R},${R} 0 1,0 ${2 * R},0a${R},${R} 0 1,0 ${-2 * R},0M${C - r},${C}a${r},${r} 0 1,1 ${2 * r},0a${r},${r} 0 1,1 ${-2 * r},0Z`
        : `M${p(R, a0)}A${R},${R} 0 ${large} 1 ${p(R, a1)}L${p(r, a1)}A${r},${r} 0 ${large} 0 ${p(r, a0)}Z`;
      s += `<path d="${d}" fill="${color(i, k.key)}" fill-rule="evenodd" stroke="var(--surface)" stroke-width="2" data-tip="${esc(`<b>${esc(k.label)}</b> · ${esc(dur(k.secs))} (${Math.round(frac * 100)}%)`)}"/>`;
      a0 = a1;
    });
    return `<div class="donut"><svg viewBox="0 0 160 160" role="img" aria-label="${esc(opt.label || '占比')}">${s}<text x="80" y="80" text-anchor="middle" class="d-big">${esc(durShort(total))}</text><text x="80" y="98" text-anchor="middle" class="ax">${esc(opt.center || '合计')}</text></svg>${legend(keys)}</div>`;
  }

  /** Calendar heatmap of the last `days` days. map: {"YYYY-MM-DD": secs}; today: Date */
  function heatmap(map, today, days = 365) {
    const cell = 12, gap = 3, top = 18, left = 26;
    const end = new Date(today.getFullYear(), today.getMonth(), today.getDate());
    const start = new Date(end); start.setDate(start.getDate() - days + 1);
    start.setDate(start.getDate() - (start.getDay() + 6) % 7); // align to Monday
    const vals = Object.values(map).filter(v => v > 0).sort((a, b) => a - b);
    const q = p => vals.length ? vals[Math.min(vals.length - 1, Math.floor(p * vals.length))] : 0;
    const th = [q(0.25), q(0.5), q(0.75)];
    const level = v => !v ? 0 : v <= th[0] ? 1 : v <= th[1] ? 2 : v <= th[2] ? 3 : 4;
    const key = d => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    let s = '', col = 0, lastMonth = -1;
    const d = new Date(start);
    while (d <= end) {
      const row = (d.getDay() + 6) % 7;
      if (row === 0 && d.getMonth() !== lastMonth) { if (lastMonth !== -1 || d.getDate() <= 7) s += `<text class="ax" x="${left + col * (cell + gap)}" y="11">${d.getMonth() + 1}月</text>`; lastMonth = d.getMonth(); }
      const v = map[key(d)] || 0;
      s += `<rect x="${left + col * (cell + gap)}" y="${top + row * (cell + gap)}" width="${cell}" height="${cell}" rx="2.5" class="hm l${level(v)}" data-tip="${esc(`<b>${key(d)}</b> · ${v ? esc(dur(v)) : '没有游玩'}`)}"/>`;
      if (row === 6) col++;
      d.setDate(d.getDate() + 1);
    }
    ['一', '三', '五'].forEach((w, i) => { s += `<text class="ax" x="0" y="${top + (i * 2) * (cell + gap) + 10}">${w}</text>`; });
    const W = left + (col + 1) * (cell + gap), H = top + 7 * (cell + gap);
    const lg = `<div class="hm-legend"><span>少</span>${[0, 1, 2, 3, 4].map(l => `<svg width="12" height="12" aria-hidden="true"><rect width="12" height="12" rx="2.5" class="hm l${l}"/></svg>`).join('')}<span>多</span></div>`;
    return `<div class="heat"><svg viewBox="0 0 ${W} ${H}" width="${W}" height="${H}" role="img" aria-label="每日游玩热力图">${s}</svg></div>${lg}`;
  }

  // shared tooltip
  let tip = null;
  function showTip(el, x, y) {
    if (!tip) { tip = document.createElement('div'); tip.className = 'viz-tip'; tip.setAttribute('role', 'tooltip'); document.body.appendChild(tip); }
    tip.innerHTML = el.getAttribute('data-tip');
    tip.hidden = false;
    const r = tip.getBoundingClientRect();
    let lx = x + 14, ly = y + 14;
    if (lx + r.width > innerWidth - 8) lx = x - r.width - 14;
    if (ly + r.height > innerHeight - 8) ly = y - r.height - 14;
    tip.style.left = Math.max(8, lx) + 'px'; tip.style.top = Math.max(8, ly) + 'px';
  }
  const hideTip = () => { if (tip) tip.hidden = true; };
  document.addEventListener('pointermove', e => {
    const el = e.target.closest && e.target.closest('[data-tip]');
    if (el) showTip(el, e.clientX, e.clientY); else hideTip();
  });
  document.addEventListener('scroll', hideTip, true);

  return { stack, cols, hbars, donut, heatmap, dur, durShort, color, legend };
})();
