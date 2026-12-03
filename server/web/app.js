'use strict';
/* SaveSquirrel admin UI: hash routing, plain DOM, no dependencies. */

// ---------- helpers ----------
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const enc = encodeURIComponent;
const S = {
  skew: 0, caps: { new: null }, version: '', online: null,
  saves: [], groups: [], devices: [], titleNames: {},
  filter: { q: '', group: '', device: '', sort: 'time' },
  page: '', nav: 0, dtok: 0, detail: null, opener: null,
};
const ONLINE_SECS = 300;

const now = () => Math.floor(Date.now() / 1000 + S.skew);
const absT = t => new Date(t * 1000).toLocaleString('zh-CN', { hour12: false });
function relT(t) {
  if (!t) return '从未';
  const d = Math.max(0, now() - t);
  if (d < 45) return '刚刚';
  if (d < 3600) return Math.max(1, Math.round(d / 60)) + ' 分钟前';
  if (d < 86400) return Math.round(d / 3600) + ' 小时前';
  if (d < 86400 * 30) return Math.round(d / 86400) + ' 天前';
  return new Date(t * 1000).toLocaleDateString('zh-CN');
}
const tm = t => t ? `<time class="rel" datetime="${new Date(t * 1000).toISOString()}" title="${esc(absT(t))}" data-abs="${esc(absT(t))}" data-rel="${esc(relT(t))}" tabindex="0">${esc(relT(t))}</time>` : '<span class="mute">从未</span>';
const fmtB = n => n < 1024 ? n + ' B' : n < 1048576 ? (n / 1024).toFixed(1) + ' KB' : n < 1073741824 ? (n / 1048576).toFixed(1) + ' MB' : (n / 1073741824).toFixed(2) + ' GB';
const countdown = left => Math.floor(left / 60) + ':' + String(left % 60).padStart(2, '0');
const isOnline = t => t && now() - t < ONLINE_SECS;
const gName = id => (S.groups.find(g => g.id === id) || {}).name || id;
const gameName = (title, name) => name || S.titleNames[title] || title;

async function api(path, o = {}) {
  const init = { method: o.method || 'GET', credentials: 'same-origin', headers: Object.assign({ 'X-Device': 'web', 'X-SaveSync': '1' }, o.headers || {}) };
  if (o.json !== undefined) { init.headers['Content-Type'] = 'application/json'; init.body = JSON.stringify(o.json); }
  if (o.body !== undefined) init.body = o.body;
  let r;
  try { r = await fetch('/api/v2/' + path, init); } catch { const e = new Error('连接不上服务器'); e.status = 0; throw e; }
  const txt = await r.text();
  let j = {};
  try { j = txt ? JSON.parse(txt) : {}; } catch { /* not json */ }
  if (r.status === 401 && !path.startsWith('auth/') && S.me) { S.me = null; showAuth(); }
  if (!r.ok) {
    const e = new Error(errText(r.status, j));
    e.status = r.status; e.data = j;
    throw e;
  }
  return j;
}
function errText(status, j) {
  if (status === 423 || j.error === 'locked') return '存档正被 ' + (j.device || '另一台设备') + ' 占用，请稍后再试或先解除占用';
  if (status === 409 && j.error === 'conflict') return '版本冲突：服务器上已有更新的版本';
  if (status === 401) return j.error === 'not logged in' || !j.error ? '登录已失效，请重新登录' : j.error;
  if (status === 413) return j.error === 'storage quota exceeded' ? '存储空间已满（超过账号配额）' : '文件太大，超过服务器上限';
  return j.error || ('HTTP ' + status);
}
const unavailable = e => e && [404, 405, 501].includes(e.status);
const errMsg = e => unavailable(e) ? '服务器暂不支持这个功能' : e.message;

function toast(msg, kind) {
  const el = document.createElement('div');
  el.className = 'toast' + (kind === 'err' ? ' err' : '');
  el.textContent = msg;
  $('#toasts').append(el);
  setTimeout(() => el.remove(), kind === 'err' ? 7000 : 3500);
}
const fail = (e, what) => toast((what ? what + '失败：' : '') + errMsg(e), 'err');

async function copyText(text) {
  try { await navigator.clipboard.writeText(text); toast('已复制'); return; } catch { /* fall back */ }
  const ta = document.createElement('textarea');
  ta.value = text; ta.style.position = 'fixed'; ta.style.opacity = '0';
  document.body.append(ta); ta.select();
  try { document.execCommand('copy'); toast('已复制'); } catch { toast('无法复制，请手动选择', 'err'); }
  ta.remove();
}

// ---------- modal ----------
function modal({ title, body, ok = '确定', cancel = '取消', danger = false, wide = false, init, collect }) {
  return new Promise(res => {
    const d = document.createElement('dialog');
    d.className = 'modal' + (wide ? ' wide' : '');
    d.innerHTML = `<form method="dialog"><h2>${esc(title)}</h2><div class="mbody">${body}</div><div class="mact">` +
      (cancel ? `<button type="submit" value="cancel" class="btn" formnovalidate>${esc(cancel)}</button>` : '') +
      (ok ? `<button type="submit" value="ok" class="btn ${danger ? 'danger solid' : 'primary'}" data-ok>${esc(ok)}</button>` : '') +
      `</div></form>`;
    document.body.append(d);
    const f = $('form', d);
    d.addEventListener('close', () => {
      const v = d.returnValue === 'ok' ? (collect ? collect(f) : true) : null;
      d.remove(); res(v);
    });
    d.addEventListener('click', e => { if (e.target === d) d.close('cancel'); });
    if (init) init(d, f);
    d.showModal();
    const first = $('input:not([type=checkbox]), select', d);
    (first || $('[data-ok]', d) || $('button', d))?.focus();
  });
}
const confirmDlg = ({ title, text, ok = '确定', danger = true, typed, extra = '', collect }) => modal({
  title, ok, danger, collect,
  body: `<p>${text}</p>` + extra + (typed ? `<div class="field" style="margin-top:12px"><label for="cf-t">输入 <code>${esc(typed)}</code> 确认</label><input id="cf-t" autocomplete="off" autocapitalize="off" spellcheck="false"></div>` : ''),
  init: typed ? (d, f) => {
    const btn = $('[data-ok]', f), inp = $('#cf-t', f);
    btn.disabled = true;
    inp.addEventListener('input', () => { btn.disabled = inp.value.trim() !== typed; });
  } : null,
});

// ---------- small renderers ----------
const sk = n => `<div class="card" aria-busy="true" aria-label="加载中">${Array.from({ length: n }, (_, i) => `<div class="sk line" style="width:${[70, 90, 55, 80][i % 4]}%"></div>`).join('')}</div>`;
const iconBox = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 7l9-4 9 4v10l-9 4-9-4z"/><path d="M3 7l9 4 9-4M12 11v10"/></svg>';
const empty = (title, hint) => `<div class="empty">${iconBox}<b>${esc(title)}</b>${hint ? `<span>${hint}</span>` : ''}</div>`;
const unavailableBox = '<div class="quiet">暂不可用（服务器版本较旧）</div>';
const errBox = (e, retry = true) => `<div class="card"><div class="empty"><b>加载失败</b><span>${esc(e.message)}</span>${retry ? '<div style="margin-top:12px"><button class="btn" data-act="reload">重试</button></div>' : ''}</div></div>`;
const memberLabel = m => `${m.device} · ${m.nickname}`;

// ---------- data ----------
async function loadPing() {
  try {
    const t0 = Date.now() / 1000;
    const p = await api('ping');
    S.skew = p.time - (t0 + Date.now() / 1000) / 2;
    S.version = p.version; S.online = true;
  } catch { S.online = false; }
  const dot = $('#status-dot');
  dot.className = 'dot ' + (S.online ? 'on' : 'err');
  dot.setAttribute('aria-label', S.online ? '服务器在线' : '服务器离线');
  dot.title = S.online ? '服务器在线 v' + S.version : '服务器离线';
}
async function loadGroups() { S.groups = await api('groups'); return S.groups; }
async function loadSaves() {
  S.saves = await api('saves');
  for (const s of S.saves) if (s.title_name) S.titleNames[s.title] = s.title_name;
  return S.saves;
}
async function loadDevices() { S.devices = (await api('devices')).devices || []; return S.devices; }
async function loadActivity(limit = 30) {
  try {
    const r = await api('activity?limit=' + limit);
    S.caps.new = true;
    return Array.isArray(r) ? r : (r.events || r.activity || []);
  } catch (e) {
    if (unavailable(e)) S.caps.new = false;
    return null;
  }
}

// ---------- routing ----------
const PAGES = { overview: ['概览', viewOverview], library: ['游戏库', viewLibrary], stats: ['统计', viewStats], saves: ['存档', viewSaves], groups: ['互通组', viewGroups], devices: ['设备', viewDevices], connect: ['连接', viewConnect], account: ['账号', viewAccount], admin: ['管理', viewAdmin] };
function parseRoute() {
  const parts = location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map(decodeURIComponent);
  let page = PAGES[parts[0]] ? parts[0] : 'overview';
  if (page === 'admin' && !(S.me && S.me.user.role === 'admin')) page = 'overview';
  return { page, g: page === 'saves' ? parts[1] : null, t: page === 'saves' ? parts[2] : null, sub: parts[1] || '' };
}
let firstRoute = true;
async function route() {
  const r = parseRoute();
  if (!location.hash || !PAGES[location.hash.replace(/^#\/?/, '').split('/')[0]]) { history.replaceState(null, '', '#/overview'); }
  $$('#nav a').forEach(a => { if (a.dataset.p === r.page) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current'); });
  document.title = PAGES[r.page][0] + ' · ' + ((S.me && S.me.site_name) || '囤囤鼠');
  S.route = r;
  if (r.page === 'saves' && S.page === 'saves' && $('#saves-list')) {
    syncDetail(r);
    return;
  }
  closeDetailUI();
  S.page = r.page;
  const tok = ++S.nav;
  $('#main').innerHTML = skeletonFor(r.page);
  if (!firstRoute) $('#main').focus({ preventScroll: true });
  firstRoute = false;
  window.scrollTo(0, 0);
  await PAGES[r.page][1](tok, false, r);
  if (r.page === 'saves') syncDetail(r);
}
const stale = tok => tok !== S.nav;
function skeletonFor(p) {
  const head = `<div class="page-h"><h1>${PAGES[p][0]}</h1></div>`;
  return head + (p === 'overview' ? `<div class="grid">${sk(3)}${sk(3)}${sk(3)}</div>` : sk(5));
}
window.addEventListener('hashchange', () => { if (S.me) route(); });

// ---------- overview ----------
async function viewOverview(tok, silent) {
  const [, devs0, groups, saves, act, stats, play] = await Promise.all([loadPing(), loadDevices().catch(() => null), loadGroups().catch(() => null), loadSaves().catch(() => null), loadActivity(30), api('stats').catch(() => null),
    api(`playtime/stats?from=${now() - 7 * 86400}&bucket=day&split=title&tzo=${TZO}`).catch(() => null)]);
  const devs = stats ? stats.devices : devs0;
  if (stale(tok)) return;
  if (!devs && !groups && !saves) { $('#main').innerHTML = `<div class="page-h"><h1>概览</h1></div>` + errBox(new Error('连接不上服务器')); return; }
  const online = (devs || []).filter(d => stats ? d.online : isOnline(d.last_seen));
  const totalSize = stats ? stats.total_size : (groups || []).reduce((a, g) => a + g.size, 0);
  const members = (groups || []).reduce((a, g) => a + g.members.length, 0);
  const leased = (saves || []).filter(s => s.lease);
  const topG = [...(groups || [])].sort((a, b) => b.size - a.size).slice(0, 6);
  const devRows = [...(devs || [])].sort((a, b) => b.last_seen - a.last_seen).slice(0, 6);
  $('#main').innerHTML = `
  <div class="page-h"><h1>概览</h1></div>
  <div class="grid">
    <section class="card" aria-labelledby="ov-dev"><div class="card-h"><h2 id="ov-dev">设备</h2><div class="act"><a class="btn ghost" href="#/devices">全部</a></div></div>
      <div class="card-b"><div class="big">${online.length}<span class="mute" style="font-size:16px;font-weight:400"> / ${(devs || []).length} 在线</span></div>
      ${devRows.length ? `<ul class="list" style="margin-top:8px">${devRows.map(d => `<li><span class="dot ${(stats ? d.online : isOnline(d.last_seen)) ? 'on' : ''}" aria-hidden="true"></span><span class="grow" style="overflow:hidden;text-overflow:ellipsis">${esc(d.device)}</span><span class="mute sm">${tm(d.last_seen)}</span></li>`).join('')}</ul>`
      : `<p class="mute" style="margin-top:8px">还没有配对的设备。</p><p style="margin-top:12px"><a class="btn" href="#/devices">去添加 Switch</a></p>`}</div></section>
    <section class="card" aria-labelledby="ov-grp"><div class="card-h"><h2 id="ov-grp">互通组</h2><div class="act"><a class="btn ghost" href="#/groups">管理</a></div></div>
      <div class="card-b"><div class="big">${(groups || []).length}<span class="mute" style="font-size:16px;font-weight:400"> 个组</span></div>
      <p class="stat-l">${members} 个成员（主机用户）</p></div></section>
    <section class="card" aria-labelledby="ov-st"><div class="card-h"><h2 id="ov-st">存储</h2><div class="act"><a class="btn ghost" href="#/saves">存档</a></div></div>
      <div class="card-b"><div class="big">${fmtB(totalSize)}</div><p class="stat-l">${(saves || []).length} 个存档</p>
      ${topG.some(g => g.size) ? `<ul class="list" style="margin-top:8px">${topG.filter(g => g.size).map(g => `<li style="display:block"><div style="display:flex;gap:8px"><span class="grow" style="overflow:hidden;text-overflow:ellipsis">${esc(g.name)}</span><span class="mute sm nowrap">${fmtB(g.size)}</span></div><div class="bar"><i style="width:${Math.max(2, Math.round(g.size * 100 / (totalSize || 1)))}%"></i></div></li>`).join('')}</ul>` : ''}
      ${S.me && S.me.quota ? `<p class="stat-l" style="margin-top:8px">账号配额 ${fmtB(S.me.usage)} / ${fmtB(S.me.quota)}</p><div class="bar"><i style="width:${Math.min(100, Math.round(S.me.usage * 100 / S.me.quota))}%"></i></div>` : ''}</div></section>
  </div>
  ${play ? `<section class="card" aria-labelledby="ov-play"><div class="card-h"><h2 id="ov-play">近 7 天游玩</h2><div class="act"><a class="btn ghost" href="#/stats">统计</a><a class="btn ghost" href="#/library">游戏库</a></div></div>
    <div class="card-b">${play.totals.secs ? `<div class="big">${esc(Charts.dur(play.totals.secs))}</div><p class="stat-l">${play.totals.games} 款游戏 · ${play.totals.sessions} 次 · ${play.totals.days} 天</p>
      <div class="grid two" style="margin-top:12px;align-items:center"><div>${Charts.stack(play.buckets, play.keys, { height: 170, legend: false, label: '近 7 天每日游玩' })}</div>
      <div>${Charts.hbars(play.keys.filter(k => k.key !== '_other').slice(0, 5).map(k => ({ label: k.label, secs: k.secs, key: k.key, icon: `/media/${k.key}/icon`, href: '#/library/' + k.key })))}</div></div>`
      : empty('最近 7 天没有游玩记录', '安装新版 Switch 系统模块后，每次游戏的时长会自动上传。')}</div></section>` : ''}
  ${leased.length ? `<section class="card" aria-labelledby="ov-lease"><div class="card-h"><h2 id="ov-lease">占用中的存档</h2><span class="badge warn">${leased.length}</span></div>
    <ul class="list" style="padding:0 var(--s4)">${leased.map(s => `<li><div class="grow"><a href="#/saves/${enc(s.profile)}/${enc(s.title)}">${esc(gameName(s.title, s.title_name))}</a><div class="mute sm">${esc(s.profile_name)} · ${esc(s.lease.device)} 正在游玩</div></div>
      <button class="btn" data-act="release" data-g="${esc(s.profile)}" data-t="${esc(s.title)}">解除占用</button></li>`).join('')}</ul></section>` : ''}
  <section class="card" aria-labelledby="ov-act"><div class="card-h"><h2 id="ov-act">最近活动</h2></div>
    ${act === null ? unavailableBox : act.length ? `<ul class="list act-list" style="padding:0 var(--s4)">${act.slice(0, 30).map(actRow).join('')}</ul>` : empty('还没有活动', '存档上传、回滚、配对等操作会显示在这里。')}</section>`;
}
const ACT_LABEL = { upload: '主机上传', jksv_upload: 'JKSV 上传', nx2apple_upload: 'NX2Apple 上传', web_upload: '网页上传', rollback: '恢复版本', delete_rev: '删除版本', delete_game: '删除游戏存档', copy: '复制到其他组', pin: '置顶设置', note: '修改备注', pair: '配对码已生成', device_revoke: '撤销设备', member_delete: '删除用户', device_delete: '删除设备', member_move: '移动成员', group_create: '新建组', group_rename: '组改名', group_delete: '删除组', lease_clear: '解除占用', nx2apple_config: 'NX2Apple 设置', refused: '被拒绝' };
function actRow(e) {
  const label = ACT_LABEL[e.kind] || e.kind || '事件';
  const bad = e.kind === 'refused';
  const title = e.title ? gameName(e.title) : '';
  const refusedWhy = bad ? (/^409/.test(e.detail) ? '版本冲突' : /^423/.test(e.detail) ? '存档被占用' : '') : '';
  const grp = e.group ? gName(e.group) : '';
  const detail = e.detail && typeof e.detail === 'object' ? '' : (refusedWhy ? refusedWhy + '（' + e.detail + '）' : e.detail);
  return `<li><span class="ic ${bad ? 'bad' : ''}" aria-hidden="true">${bad ? '!' : esc(label.slice(0, 1))}</span><div class="grow"><div>${esc(label)}${title ? ' · ' + (e.group && e.title ? `<a href="#/saves/${enc(e.group)}/${enc(e.title)}">${esc(title)}</a>` : esc(title)) : ''}${e.rev ? ` <span class="mute">r${esc(e.rev)}</span>` : ''}</div>
    <div class="mute sm">${[grp, e.device].filter(Boolean).map(esc).join(' · ')}${detail ? ' · ' + esc(detail) : ''}</div></div><span class="mute sm nowrap">${tm(e.at)}</span></li>`;
}

// ---------- saves ----------
async function viewSaves(tok) {
  $('#main').innerHTML = `<div class="page-h"><h1>存档</h1><span class="sub" id="saves-count"></span></div>
    <div class="toolbar" role="search">
      <div class="search"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="M20 20l-4-4"/></svg><input id="f-q" type="search" placeholder="搜索游戏名或 ID" aria-label="搜索游戏名或 ID" autocomplete="off"></div>
      <select id="f-g" aria-label="按组筛选"></select><select id="f-d" aria-label="按设备筛选"></select>
      <select id="f-s" aria-label="排序"><option value="time">最近保存</option><option value="name">游戏名</option><option value="size">大小</option></select>
    </div>
    <section class="card" id="list-card" aria-label="存档列表"><div id="saves-list">${sk(5)}</div></section>`;
  const [, err] = await Promise.all([loadGroups().catch(() => {}), loadSaves().then(() => null, e => e)]);
  if (stale(tok) || !$('#f-q')) return;
  if (err) { $('#saves-list').innerHTML = `<div class="empty"><b>加载失败</b><span>${esc(err.message)}</span><div style="margin-top:12px"><button class="btn" data-act="reload">重试</button></div></div>`; return; }
  const q = $('#f-q');
  q.value = S.filter.q; $('#f-s').value = S.filter.sort;
  fillFilterSelects();
  const redraw = () => drawSaves();
  q.addEventListener('input', () => { S.filter.q = q.value; redraw(); });
  $('#f-g').addEventListener('change', e => { S.filter.group = e.target.value; redraw(); });
  $('#f-d').addEventListener('change', e => { S.filter.device = e.target.value; redraw(); });
  $('#f-s').addEventListener('change', e => { S.filter.sort = e.target.value; redraw(); });
  drawSaves();
}
function fillFilterSelects() {
  const gs = [...new Map(S.saves.map(s => [s.profile, s.profile_name])).entries()].sort((a, b) => a[1].localeCompare(b[1], 'zh'));
  const ds = [...new Set(S.saves.map(s => s.device))].sort();
  const g = $('#f-g'), d = $('#f-d');
  if (!g || !d) return;
  g.innerHTML = '<option value="">全部组</option>' + gs.map(([id, n]) => `<option value="${esc(id)}">${esc(n)}</option>`).join('');
  d.innerHTML = '<option value="">全部设备</option>' + ds.map(n => `<option value="${esc(n)}">${esc(n)}</option>`).join('');
  if (gs.some(([id]) => id === S.filter.group)) g.value = S.filter.group; else S.filter.group = '';
  if (ds.includes(S.filter.device)) d.value = S.filter.device; else S.filter.device = '';
}
function drawSaves() {
  const box = $('#saves-list');
  if (!box) return;
  const f = S.filter, q = f.q.trim().toLowerCase();
  let list = S.saves.filter(s => (!f.group || s.profile === f.group) && (!f.device || s.device === f.device) &&
    (!q || s.title.toLowerCase().includes(q) || (s.title_name || '').toLowerCase().includes(q)));
  list.sort(f.sort === 'name' ? (a, b) => gameName(a.title, a.title_name).localeCompare(gameName(b.title, b.title_name), 'zh') : f.sort === 'size' ? (a, b) => b.size - a.size : (a, b) => b.saved_at - a.saved_at);
  $('#saves-count').textContent = S.saves.length ? `${list.length === S.saves.length ? '共' : list.length + ' /'} ${S.saves.length} 个` : '';
  if (!S.saves.length) { box.innerHTML = empty('还没有存档', '在 Switch 上打开 SaveSquirrel 并退出一次游戏，存档就会自动上传；也可以在 JKSV 里备份到 WebDAV，或在这里的游戏详情里上传。'); return; }
  if (!list.length) { box.innerHTML = empty('没有符合条件的存档', '试试换个关键词，或清除筛选。'); return; }
  const cur = S.detail ? S.detail.g + '/' + S.detail.t : '';
  box.innerHTML = `<table class="tbl"><thead><tr><th>游戏</th><th>组</th><th>版本</th><th>最后保存</th><th>大小</th><th></th></tr></thead><tbody>` +
    list.map(s => { const k = `${s.profile}/${s.title}`; return `<tr class="row${k === cur ? ' sel' : ''}" data-href="#/saves/${enc(s.profile)}/${enc(s.title)}">
      <td class="t" data-l=""><a href="#/saves/${enc(s.profile)}/${enc(s.title)}">${esc(gameName(s.title, s.title_name))}</a><div class="mono mute">${esc(s.title)}</div></td>
      <td data-l="组"><span class="v">${esc(s.profile_name)}</span></td>
      <td data-l="版本" class="num"><span class="v">r${s.rev} <span class="mute">· 共 ${s.revisions} 个</span></span></td>
      <td data-l="最后保存"><span class="v">${tm(s.saved_at)} <span class="mute">· ${esc(s.device)}</span></span></td>
      <td data-l="大小" class="num"><span class="v">${fmtB(s.size)}</span></td>
      <td data-l="">${s.lease ? `<span class="badge warn">游戏中 · ${esc(s.lease.device)}</span>` : ''}</td></tr>`; }).join('') + '</tbody></table>';
}

// ---------- game detail ----------
function syncDetail(r) {
  if (r.g && r.t) { if (!S.detail || S.detail.g !== r.g || S.detail.t !== r.t || $('#detail').hidden) openDetail(r.g, r.t); }
  else closeDetailUI();
  $$('#saves-list tr.row').forEach(tr => tr.classList.toggle('sel', tr.dataset.href === `#/saves/${enc(r.g || '')}/${enc(r.t || '')}`));
}
function closeDetailUI() {
  S.dtok++;
  const d = $('#detail');
  if (d.hidden) return;
  d.hidden = true; d.innerHTML = ''; $('#scrim').hidden = true;
  document.body.classList.remove('lock');
  S.detail = null;
  const o = S.opener;
  S.opener = null;
  if (o && document.contains(o)) o.focus({ preventScroll: true });
}
function closeDetail() { location.hash = '#/saves'; }
async function openDetail(g, t, silent) {
  const d = $('#detail');
  const tok = ++S.dtok;
  const keep = silent ? d.scrollTop : 0;
  if (!silent) {
    if (d.hidden) S.opener = document.activeElement;
    S.detail = { g, t, m: null };
    d.hidden = false; $('#scrim').hidden = false;
    document.body.classList.add('lock');
    d.innerHTML = `<div class="detail-h"><button class="btn icon ghost" data-act="close-detail" aria-label="返回存档列表">←</button><div class="grow"><h2>加载中…</h2></div></div><div class="detail-b">${sk(3)}</div>`;
    d.scrollTop = 0;
    $('[data-act=close-detail]', d).focus();
  }
  let m;
  try { m = await api(`saves/${enc(g)}/${enc(t)}`); } catch (e) {
    if (tok !== S.dtok) return;
    if (silent) return;
    d.innerHTML = `<div class="detail-h"><button class="btn icon ghost" data-act="close-detail" aria-label="返回存档列表">←</button><div class="grow"><h2>${e.status === 404 ? '没有找到这个存档' : '加载失败'}</h2></div></div><div class="detail-b"><div class="card"><div class="empty"><span>${esc(e.message)}</span></div></div></div>`;
    $('[data-act=close-detail]', d).focus();
    return;
  }
  if (tok !== S.dtok) return;
  if (!S.saves.length) await loadSaves().catch(() => {});
  if (!S.groups.length) await loadGroups().catch(() => {});
  if (tok !== S.dtok) return;
  if (m.title_name) S.titleNames[t] = m.title_name;
  S.detail = { g, t, m };
  d.innerHTML = detailHTML(m);
  d.scrollTop = keep;
}
function detailHTML(m) {
  const g = m.profile, t = m.title, name = gameName(t, m.title_name);
  const head = m.history.find(r => r.rev === m.rev) || {};
  const others = S.saves.filter(s => s.title === t && s.profile !== g);
  const data = `/api/v2/saves/${enc(g)}/${enc(t)}`;
  const nw = true;
  const hist = [...m.history].reverse();
  const hasPins = hist.some(r => r.pinned);
  return `<div class="detail-h"><button class="btn icon ghost" data-act="close-detail" aria-label="返回存档列表">←</button>
      <div class="grow"><h2>${esc(name)}</h2><div class="mute sm"><span class="mono">${esc(t)}</span> · ${esc(m.profile_name || g)}</div></div></div>
    <div class="detail-b" data-g="${esc(g)}" data-t="${esc(t)}">
    ${m.lease ? `<div class="note-box" role="status"><div style="display:flex;gap:12px;align-items:center;flex-wrap:wrap"><span class="grow">${esc(m.lease.device)} 正在游玩，存档被占用${m.lease.expires ? '（' + tm(m.lease.expires) + ' 到期）' : ''}。占用期间无法上传新版本。</span><button class="btn" data-act="release" data-g="${esc(g)}" data-t="${esc(t)}">解除占用</button></div></div>` : ''}
    <section class="card" aria-label="当前版本"><div class="card-h"><h2>当前版本 r${m.rev}</h2><div class="act">${m.rev ? '<span class="badge ok">最新</span>' : ''}</div></div>
      <div class="card-b"><dl class="kv"><dt>保存于</dt><dd>${tm(head.saved_at)}</dd><dt>上传于</dt><dd>${tm(head.uploaded_at)}</dd><dt>设备</dt><dd>${esc(head.device || '-')}</dd><dt>大小</dt><dd>${fmtB(head.size || 0)}</dd><dt>历史版本</dt><dd>${m.history.length} 个</dd></dl>
      <div class="actions" style="margin-top:16px">
        <a class="btn" href="${data}/data" download>下载 zip</a>
        ${nw ? `<button class="btn" data-act="dl-dmsync" data-g="${esc(g)}" data-t="${esc(t)}">下载 save.dmsync</button>
        <button class="btn" data-act="upload">上传存档…</button><input type="file" id="up-file" accept=".zip,.dmsync" hidden>
        ${S.groups.length > 1 ? '<button class="btn" data-act="copy">复制到其他组…</button>' : ''}` : ''}
      </div>
      ${others.length ? `<p class="sm mute" style="margin-top:16px">这个游戏也在：${others.map(s => `<a href="#/saves/${enc(s.profile)}/${enc(t)}">${esc(s.profile_name)}</a>`).join('、')}</p>` : ''}</div></section>
    <section class="card" aria-label="历史版本"><div class="card-h"><h2>历史版本</h2><span class="mute sm">${hasPins ? '置顶的版本不会被自动清理' : '旧版本会按服务器保留数量自动清理'}</span></div>
      <ol class="tl">${hist.map(r => revHTML(r, m, nw)).join('')}</ol></section>
    ${nw ? `<section class="card" aria-label="危险操作"><div class="card-h"><h2>删除</h2></div><div class="card-b"><p class="mute sm" style="margin-bottom:12px">删除后这个游戏在「${esc(m.profile_name || g)}」里的全部版本会移到服务器的回收目录，30 天后才会彻底清除。</p>
      <button class="btn danger" data-act="del-game">删除这个游戏在本组的全部存档…</button></div></section>` : ''}
    </div>`;
}
function revHTML(r, m, nw) {
  const isHead = r.rev === m.rev, g = esc(m.profile), t = esc(m.title);
  const base = `data-g="${g}" data-t="${t}" data-rev="${r.rev}"`;
  return `<li data-rev="${r.rev}">
    <div class="l1"><span class="rev">r${r.rev}</span>${isHead ? '<span class="badge ok">当前</span>' : ''}${r.pinned ? '<span class="badge acc">已置顶</span>' : ''}<span class="grow"></span><span class="mute sm nowrap">${fmtB(r.size)}</span></div>
    <div class="meta"><span>保存 ${tm(r.saved_at)}</span><span>上传 ${tm(r.uploaded_at)}</span><span>${esc(r.device)}</span></div>
    ${r.note ? `<div class="note">${esc(r.note)}</div>` : ''}
    <div class="btns"><a class="btn" href="/api/v2/saves/${enc(m.profile)}/${enc(m.title)}/data?rev=${r.rev}" download>下载</a>
      ${isHead ? '' : `<button class="btn" data-act="rollback" ${base}>恢复为最新</button>`}
      ${nw ? `<button class="btn" data-act="compare" ${base}>对比</button>
      <details class="more"><summary class="btn" aria-label="r${r.rev} 更多操作">更多 ▾</summary><div class="menu">
        <button data-act="dl-dmsync" ${base}>下载 dmsync</button>
        <button data-act="pin" ${base} data-pinned="${r.pinned ? 1 : 0}">${r.pinned ? '取消置顶' : '置顶保留'}</button>
        <button data-act="note" ${base}>备注…</button>
        ${isHead ? '' : `<button class="danger" data-act="del-rev" ${base} data-pinned="${r.pinned ? 1 : 0}">删除…</button>`}</div></details>`
      : isHead ? '' : `<button class="btn danger" data-act="del-rev" ${base} data-pinned="${r.pinned ? 1 : 0}">删除…</button>`}</div></li>`;
}

// ---------- detail actions ----------
const cur = () => S.detail && S.detail.m ? S.detail : null;
const reloadDetail = () => cur() && openDetail(S.detail.g, S.detail.t, true);
const dpath = (g, t) => `saves/${enc(g)}/${enc(t)}`;

async function doRelease(g, t) {
  const name = gameName(t);
  if (!await confirmDlg({ title: '解除占用', text: `强制解除「${esc(name)}」在「${esc(gName(g))}」的占用？如果主机其实还在游玩，之后它上传时可能遇到冲突。`, ok: '解除占用', danger: false })) return;
  try { await api(dpath(g, t) + '/lease', { method: 'DELETE' }); toast('已解除占用'); await refreshAfter(); } catch (e) { fail(e, '解除占用'); }
}
async function refreshAfter() {
  await loadSaves().catch(() => {});
  if (S.page === 'saves') { fillFilterSelects(); drawSaves(); reloadDetail(); } else if (S.page === 'overview') viewOverview(S.nav, true);
}
async function doRollback(g, t, rev) {
  const name = gameName(t);
  if (!await confirmDlg({ title: `恢复为 r${rev}`, text: `把「${esc(name)}」的 r${rev} 复制成「${esc(gName(g))}」的新当前版本？Switch 回到主界面后会自动下载它（前提是主机上的存档自上次同步后没有改动）。`, ok: '恢复', danger: false })) return;
  try { const r = await api(dpath(g, t) + `/rollback?rev=${rev}`, { method: 'POST' }); toast(`已恢复，新版本 r${r.rev}`); await refreshAfter(); } catch (e) { fail(e, '恢复'); }
}
async function doDelRev(g, t, rev, pinned) {
  const name = gameName(t);
  if (!await confirmDlg({ title: `删除 r${rev}`, text: `删除「${esc(name)}」在「${esc(gName(g))}」的 r${rev}？此操作不可恢复。`, ok: '删除' })) return;
  if (pinned && !await confirmDlg({ title: '这是置顶的版本', text: `r${rev} 已置顶保留。仍然要删除它吗？`, ok: '仍然删除' })) return;
  try { await api(dpath(g, t) + `/revs/${rev}`, { method: 'DELETE' }); toast(`已删除 r${rev}`); await refreshAfter(); } catch (e) { fail(e, '删除'); }
}
async function doPin(g, t, rev, pinned) {
  try { await api(dpath(g, t) + `/revs/${rev}`, { method: 'PUT', json: { pinned: !pinned } }); toast(pinned ? `r${rev} 已取消置顶` : `r${rev} 已置顶`); reloadDetail(); } catch (e) { fail(e, '操作'); }
}
async function doNote(g, t, rev) {
  const c = cur(), r = c && c.m.history.find(x => x.rev === rev);
  const v = await modal({ title: `r${rev} 的备注`, ok: '保存', body: `<div class="field"><label for="n-v">备注（可留空）</label><input id="n-v" maxlength="200" value="${esc(r ? r.note || '' : '')}"></div>`, collect: f => $('#n-v', f).value.trim() });
  if (v === null) return;
  try { await api(dpath(g, t) + `/revs/${rev}`, { method: 'PUT', json: { note: v } }); toast('备注已保存'); reloadDetail(); } catch (e) { fail(e, '保存备注'); }
}
async function doDmsync(g, t, rev) {
  try {
    const r = await fetch(`/api/v2/${dpath(g, t)}/data?format=dmsync${rev ? '&rev=' + rev : ''}`, { headers: { 'X-Device': 'web' } });
    if (!r.ok) { const j = await r.json().catch(() => ({})); throw Object.assign(new Error(errText(r.status, j)), { status: r.status }); }
    const a = document.createElement('a');
    a.href = URL.createObjectURL(await r.blob()); a.download = 'save.dmsync';
    document.body.append(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(a.href), 5000);
  } catch (e) { fail(e, '下载 dmsync'); }
}
async function doUpload(file) {
  const c = cur(); if (!c || !file) return;
  const { g, t } = c, name = gameName(t);
  if (!await confirmDlg({ title: '上传存档', text: `把 <code>${esc(file.name)}</code>（${fmtB(file.size)}）作为「${esc(name)}」在「${esc(gName(g))}」的新当前版本？原来的版本会留在历史里。`, ok: '上传', danger: false })) return;
  try {
    let r;
    try { r = await api(dpath(g, t) + '/upload', { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: file }); }
    catch (e) {
      if (e.status !== 423) throw e;
      if (!await confirmDlg({ title: '存档被占用', text: `${esc(e.message)}。仍然上传会覆盖占用期间的状态，确定强制上传吗？`, ok: '仍然上传（强制）' })) return;
      r = await api(dpath(g, t) + '/upload?force=1', { method: 'PUT', headers: { 'Content-Type': 'application/octet-stream' }, body: file });
    }
    toast(r.unchanged ? '内容和当前版本相同，没有新增版本' : `已上传，新版本 r${r.rev}`);
    await refreshAfter();
  } catch (e) { fail(e, '上传'); }
}
async function doCopy() {
  const c = cur(); if (!c) return;
  const { g, t } = c, name = gameName(t), targets = S.groups.filter(x => x.id !== g);
  const v = await modal({ title: '复制到其他组', ok: '复制', danger: false,
    body: `<p class="mute sm" style="margin-bottom:12px">把「${esc(name)}」在「${esc(gName(g))}」的当前版本复制成目标组的新当前版本。</p><div class="field"><label for="cp-g">目标组</label><select id="cp-g">${targets.map(x => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join('')}</select></div>`,
    collect: f => $('#cp-g', f).value });
  if (!v) return;
  try {
    try { await api(dpath(g, t) + '/copy', { method: 'POST', json: { to_group: v } }); }
    catch (e) {
      if (e.status !== 423) throw e;
      if (!await confirmDlg({ title: '目标存档被占用', text: `${esc(e.message)}。仍然复制到「${esc(gName(v))}」吗？`, ok: '仍然复制（强制）' })) return;
      await api(dpath(g, t) + '/copy', { method: 'POST', json: { to_group: v, force: true } });
    }
    toast(`已复制到「${gName(v)}」`); await refreshAfter();
  } catch (e) { fail(e, '复制'); }
}
async function doDelGame() {
  const c = cur(); if (!c) return;
  const { g, t } = c, name = gameName(t);
  if (!await confirmDlg({ title: '删除全部存档', text: `删除「${esc(name)}」在「${esc(gName(g))}」的全部版本？数据会移到服务器的回收目录，30 天后彻底清除。`, ok: '删除', typed: t })) return;
  try { await api(dpath(g, t), { method: 'DELETE', json: { confirm: t } }); toast('已删除，数据在回收目录保留 30 天'); closeDetail(); await loadSaves().catch(() => {}); fillFilterSelects(); drawSaves(); } catch (e) { fail(e, '删除'); }
}
async function doCompare(g, t, a) {
  const c = cur(); if (!c) return;
  const revs = [...c.m.history].reverse(), head = c.m.rev;
  const b0 = a === head ? (revs.find(r => r.rev !== head) || {}).rev || head : head;
  const opt = sel => revs.map(r => `<option value="${r.rev}"${r.rev === sel ? ' selected' : ''}>r${r.rev}${r.rev === head ? '（当前）' : ''} · ${esc(absT(r.saved_at))}</option>`).join('');
  await modal({ title: '对比版本', wide: true, ok: null, cancel: '关闭',
    body: `<div style="display:grid;grid-template-columns:1fr 1fr;gap:12px"><div class="field"><label for="df-a">从</label><select id="df-a">${opt(a)}</select></div><div class="field"><label for="df-b">到</label><select id="df-b">${opt(b0)}</select></div></div><div id="df-out" aria-live="polite"></div>`,
    init: d => {
      const out = $('#df-out', d), A = $('#df-a', d), B = $('#df-b', d);
      const run = async () => {
        out.innerHTML = '<div class="sk block"></div>';
        try { out.innerHTML = diffHTML(await api(dpath(g, t) + `/diff?a=${A.value}&b=${B.value}`)); }
        catch (e) { out.innerHTML = unavailable(e) ? unavailableBox : `<div class="note-box err">${esc(e.message)}</div>`; }
      };
      A.onchange = B.onchange = run; run();
    } });
}
function diffHTML(d) {
  const add = d.added || [], rem = d.removed || [], chg = d.changed || [];
  if (!add.length && !rem.length && !chg.length) return `<p class="note-box" style="background:var(--ok-soft);color:var(--ok)">两个版本的内容相同（${d.same ?? 0} 个文件）。</p>`;
  const sec = (title, cls, rows) => rows.length ? `<div class="diff-sec"><h3 class="${cls}">${title} ${rows.length}</h3><ul>${rows.join('')}</ul></div>` : '';
  const tt = d.totals ? ` · A ${d.totals.a.files} 个文件 ${fmtB(d.totals.a.size)} → B ${d.totals.b.files} 个文件 ${fmtB(d.totals.b.size)}` : '';
  return `<p class="mute sm">新增 ${add.length} · 删除 ${rem.length} · 修改 ${chg.length} · 相同 ${d.same ?? 0}${tt}</p>` +
    sec('新增', 'add', add.map(f => `<li><span>${esc(f.path)}</span><span class="mute">${fmtB(f.size)}</span></li>`)) +
    sec('删除', 'rem', rem.map(f => `<li><span>${esc(f.path)}</span><span class="mute">${fmtB(f.size)}</span></li>`)) +
    sec('修改', 'chg', chg.map(f => `<li><span>${esc(f.path)}</span><span class="mute nowrap">${fmtB(f.size_a)} → ${fmtB(f.size_b)}</span></li>`));
}

// ---------- groups ----------
const plural = (n, w) => `${n} ${w}`;
function delSummary(j) {
  const parts = [];
  const nd = (j.devices || []).length, nm = (j.members || []).length, g = j.groups || (j.group ? [j.group] : []);
  if (nd) parts.push(plural(nd, '个设备'));
  if (nm) parts.push(plural(nm, '个用户'));
  let t = '已删除' + (parts.length ? '：' + parts.join('、') : '');
  if (g.length) t += `${parts.length ? '；' : '：'}${g.length} 个组「${g.map(x => x.name).join('、')}」，${g.reduce((a, x) => a + (x.saves || 0), 0)} 个游戏存档已移入回收站（30 天内可恢复）`;
  if ((j.not_found || []).length) t += `；未找到：${j.not_found.join('、')}`;
  return t;
}
const dropLabel = n => `<label class="check"><input type="checkbox" id="dl-drop">同时删除变空的组（存档移入回收站，30 天内可恢复）</label>` +
  `<p class="mute sm" style="margin-top:0">${n ? `删除后会变空的组：${n}` : '没有会变空的组。'}。NX2Apple 使用的组和 JKSV 上传组不会被删除。</p>`;
// groups that would have no members left if these devices were deleted (not NX2Apple, not jksv)
const wouldEmpty = devNames => S.groups.filter(g => g.id !== 'jksv' && !g.nx2apple && g.members.length && g.members.every(m => devNames.includes(m.device)));
async function viewGroups(tok) {
  let groups;
  try { groups = await loadGroups(); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>互通组</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  $('#main').innerHTML = `<div class="page-h"><h1>互通组</h1><span class="sub">同一组里的主机用户共享存档</span><div class="act"><button class="btn primary" data-act="new-group">新建组</button></div></div>` +
    (groups.length ? `<div class="grid">${groups.map(groupCard).join('')}</div>` : `<section class="card">${empty('还没有组', '主机第一次连接后会自动创建自己的组；也可以先点右上角新建一个，再添加 Switch。')}</section>`) +
    `<p class="quiet">每个主机用户第一次连接时会得到自己的组，不会自动共享。把成员移到同一个组，他们才会互通存档。</p>`;
}
function groupCard(g) {
  const why = g.members.length ? '组里还有成员' : g.nx2apple ? '这是 NX2Apple 使用的组' : '';
  return `<section class="card" aria-label="${esc(g.name)}"><div class="card-b">
    <div class="gname"><span class="grow" style="min-width:0;overflow-wrap:anywhere">${esc(g.name)}</span>${g.nx2apple ? '<span class="badge acc">NX2Apple</span>' : ''}</div>
    <p class="mute sm" style="margin-top:4px">${g.titles} 个游戏 · ${fmtB(g.size)}</p>
    <div style="margin-top:12px">${g.members.length ? g.members.map(m => `<div class="member"><div class="who"><div>${esc(memberLabel(m))}</div><div class="mute sm">最后连接 ${tm(m.last_seen)}</div></div>
      <button class="btn" data-act="move" data-g="${esc(g.id)}" data-d="${esc(m.device)}" data-u="${esc(m.uid)}" aria-label="移动 ${esc(memberLabel(m))}">移到…</button>
      <button class="btn danger" data-act="del-member" data-g="${esc(g.id)}" data-d="${esc(m.device)}" data-u="${esc(m.uid)}" aria-label="删除 ${esc(memberLabel(m))}">删除</button></div>`).join('') : '<p class="mute sm">没有成员。</p>'}</div>
    <div class="actions" style="margin-top:12px"><button class="btn" data-act="rename-group" data-g="${esc(g.id)}">改名</button>
      <button class="btn danger" data-act="del-group" data-g="${esc(g.id)}" ${why ? 'disabled' : ''} ${why ? `title="${esc(why)}，不能删除"` : ''}>${g.titles && !why ? '连同存档删除…' : '删除'}</button></div>
    ${why ? `<p class="mute sm" style="margin-top:8px">${esc(why)}，不能删除。</p>` : ''}</div></section>`;
}
async function doNewGroup() {
  const v = await modal({ title: '新建组', ok: '创建', danger: false, body: '<div class="field"><label for="ng-n">组名</label><input id="ng-n" required maxlength="60" autocomplete="off"></div>', collect: f => $('#ng-n', f).value.trim() });
  if (!v) return;
  try { await api('groups', { method: 'POST', json: { name: v } }); toast(`已创建「${v}」`); viewGroups(S.nav); } catch (e) { fail(e, '创建'); }
}
async function doRenameGroup(id) {
  const v = await modal({ title: '改名', ok: '保存', danger: false, body: `<div class="field"><label for="rn-n">组名</label><input id="rn-n" required maxlength="60" value="${esc(gName(id))}"></div>`, collect: f => $('#rn-n', f).value.trim() });
  if (!v || v === gName(id)) return;
  try { await api('groups/' + enc(id), { method: 'PUT', json: { name: v } }); toast('已改名'); viewGroups(S.nav); } catch (e) { fail(e, '改名'); }
}
async function doDelGroup(id) {
  const g = S.groups.find(x => x.id === id) || { id, name: gName(id), titles: 0, size: 0 };
  const withSaves = g.titles > 0;
  const ok = await confirmDlg(withSaves
    ? { title: '连同存档删除组', text: `删除组「${esc(g.name)}」及其 ${g.titles} 个游戏的全部存档（${fmtB(g.size)}）？存档会移到服务器的回收目录，30 天后彻底清除。`, ok: '连同存档删除', typed: g.name }
    : { title: '删除组', text: `删除空组「${esc(g.name)}」？`, ok: '删除' });
  if (!ok) return;
  try {
    const j = await api('groups/' + enc(id), { method: 'DELETE', json: withSaves ? { with_saves: true, confirm: g.name } : undefined });
    toast(delSummary({ group: j.group }));
    viewGroups(S.nav);
  } catch (e) { fail(e, '删除'); }
}
async function doDelMember(gid, device, uid) {
  const g = S.groups.find(x => x.id === gid), m = g && g.members.find(x => x.device === device && x.uid === uid);
  if (!m) return;
  const only = g.members.length === 1, emptyNote = only && !g.nx2apple && g.id !== 'jksv';
  const v = await confirmDlg({ title: '删除用户', ok: '删除', danger: true,
    text: `删除用户「${esc(memberLabel(m))}」？只会移除这个主机用户，组「${esc(g.name)}」和里面的存档都会保留。该主机之后再连接时，会得到一个新的组。`,
    extra: emptyNote ? dropLabel(`「${esc(g.name)}」`) : '', collect: f => ({ drop: !!$('#dl-drop', f)?.checked }) });
  if (!v) return;
  try {
    const j = await api('members', { method: 'DELETE', json: { device, uid, drop_empty_groups: v.drop } });
    toast(delSummary(j)); viewGroups(S.nav);
  } catch (e) { fail(e, '删除'); }
}
async function doMove(gid, device, uid) {
  const g = S.groups.find(x => x.id === gid), m = g && g.members.find(x => x.device === device && x.uid === uid);
  if (!m) return;
  const label = memberLabel(m), targets = S.groups.filter(x => x.id !== gid);
  const v = await modal({ title: `移动 ${label}`, ok: '移动', danger: false,
    body: `<div class="field"><label for="mv-g">移到</label><select id="mv-g">${targets.map(x => `<option value="${esc(x.id)}">${esc(x.name)}</option>`).join('')}<option value="__new">新建组…</option></select></div>
      <div class="field" id="mv-nw" ${targets.length ? 'hidden' : ''}><label for="mv-n">新组名</label><input id="mv-n" maxlength="60" autocomplete="off" value="${esc(label)}"></div>
      <label class="check"><input type="checkbox" id="mv-c" checked>带上本组没有的游戏存档</label>
      <p class="mute sm">勾选后，「${esc(g.name)}」里有而目标组没有的游戏，会把最新存档复制过去。「${esc(g.name)}」原有的存档不会删除。</p>`,
    init: (d) => { const sel = $('#mv-g', d), nw = $('#mv-nw', d), n = $('#mv-n', d); const upd = () => { nw.hidden = sel.value !== '__new'; n.required = sel.value === '__new'; }; sel.onchange = upd; upd(); },
    collect: f => ({ to: $('#mv-g', f).value, name: $('#mv-n', f).value.trim(), carry: $('#mv-c', f).checked }) });
  if (!v) return;
  try {
    let to = v.to;
    if (to === '__new') { const r = await api('groups', { method: 'POST', json: { name: v.name } }); to = r.id; }
    const r = await api('profiles/map', { method: 'PUT', json: { device, uid, profile: to, carry: v.carry } });
    toast(`已移到「${r.name || gName(to)}」${r.carried ? `，带上 ${r.carried} 个游戏` : ''}`);
    viewGroups(S.nav);
  } catch (e) { fail(e, '移动'); }
}

// ---------- devices ----------
async function viewDevices(tok) {
  let devs, groups;
  try { [devs, groups] = await Promise.all([loadDevices(), loadGroups()]); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>设备</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  // consoles that only exist as members (registered with the master key, no pairing record)
  const known = new Set(devs.map(d => d.device));
  const extra = new Map();
  groups.forEach(g => g.members.forEach(m => { if (!known.has(m.device)) { const x = extra.get(m.device) || { device: m.device, last_seen: 0, created: 0, unpaired: true }; x.last_seen = Math.max(x.last_seen, m.last_seen || 0); extra.set(m.device, x); } }));
  devs = [...devs, ...extra.values()].sort((a, b) => b.last_seen - a.last_seen);
  S.sel = new Set();
  $('#main').innerHTML = `<div class="page-h"><h1>设备</h1><span class="sub">已配对的 Switch</span><div class="act"><button class="btn primary" data-act="add-switch">添加 Switch</button></div></div>` +
    (devs.length ? `<div class="grid">${devs.map(d => {
      const mem = groups.flatMap(g => g.members.filter(m => m.device === d.device).map(m => ({ m, g })));
      return `<section class="card" aria-label="${esc(d.device)}"><div class="card-b">
        <div class="gname"><input type="checkbox" class="dsel" data-d="${esc(d.device)}" aria-label="选择 ${esc(d.device)}"><span class="dot ${isOnline(d.last_seen) ? 'on' : ''}" role="img" aria-label="${isOnline(d.last_seen) ? '在线' : '离线'}"></span><span class="grow" style="min-width:0;overflow-wrap:anywhere">${esc(d.device)}</span>${d.unpaired ? '<span class="badge">主密钥</span>' : ''}</div>
        <p class="mute sm" style="margin-top:4px">最后连接 ${tm(d.last_seen)}${d.unpaired ? '' : ` · 配对于 ${tm(d.created)}`}</p>
        <div style="margin-top:12px">${mem.length ? mem.map(({ m, g }) => `<div class="member"><div class="who"><div>${esc(m.nickname)}</div><div class="mute sm">组：<a href="#/groups">${esc(g.name)}</a></div></div></div>`).join('') : `<p class="mute sm">${d.pending_group ? `首次连接的用户会加入「${esc(gName(d.pending_group))}」。` : '还没有用户连接。'}</p>`}</div>
        <div class="actions" style="margin-top:12px">${d.unpaired ? '' : `<button class="btn" data-act="revoke" data-d="${esc(d.device)}">撤销配对…</button>`}<button class="btn danger" data-act="del-device" data-d="${esc(d.device)}">删除设备…</button></div></div></section>`; }).join('')}</div>
      <div class="selbar" id="selbar" hidden><span id="sel-n"></span><button class="btn" data-act="sel-clear">取消选择</button><button class="btn danger solid" data-act="del-selected" id="sel-del"></button></div>`
    : `<section class="card">${empty('还没有配对的设备', '点右上角「添加 Switch」，在主机上输入 6 位配对码即可。')}</section>`) +
    `<p class="quiet">「删除设备」会撤销配对并移除它的所有用户；各组和存档默认保留。</p>`;
}
function updateSelBar() {
  const n = S.sel ? S.sel.size : 0, bar = $('#selbar');
  if (!bar) return;
  bar.hidden = !n;
  $('#sel-n').textContent = `已选 ${n} 台`;
  $('#sel-del').textContent = `删除所选 (${n})`;
}
async function doDelDevices(names) {
  if (!names.length) return;
  S.groups = S.groups.length ? S.groups : await loadGroups().catch(() => []);
  const users = names.map(n => ({ n, u: S.groups.flatMap(g => g.members.filter(m => m.device === n).map(m => m.nickname)) }));
  const list = users.map(x => `<li><b>${esc(x.n)}</b>：${x.u.length ? esc(x.u.join('、')) : '没有用户'}</li>`).join('');
  const emp = wouldEmpty(names).map(g => `「${esc(g.name)}」`).join('、');
  const v = await confirmDlg({ title: names.length === 1 ? `删除设备「${names[0]}」` : `删除 ${names.length} 台设备`, ok: '删除', danger: true,
    text: `将撤销配对并移除下列设备的全部用户（各组和存档默认保留，设备之后再连接会得到新的组）：<ul style="margin:8px 0 0 18px">${list}</ul>`,
    extra: dropLabel(emp), collect: f => ({ drop: $('#dl-drop', f).checked }) });
  if (!v) return;
  try {
    const j = names.length === 1
      ? await api('devices/' + enc(names[0]) + '?purge=1' + (v.drop ? '&drop_empty_groups=1' : ''), { method: 'DELETE' })
      : await api('devices/delete', { method: 'POST', json: { devices: names, purge: true, drop_empty_groups: v.drop } });
    toast(delSummary(j)); viewDevices(S.nav);
  } catch (e) { fail(e, '删除'); }
}
async function doRevoke(name) {
  if (!await confirmDlg({ title: '撤销配对', text: `撤销「${esc(name)}」？它需要重新配对才能继续同步，已上传的存档不受影响。`, ok: '撤销' })) return;
  try { await api('devices/' + enc(name), { method: 'DELETE' }); toast('已撤销'); viewDevices(S.nav); } catch (e) { fail(e, '撤销'); }
}
let payTimer = null;
async function doAddSwitch() {
  try { await loadGroups(); } catch { /* use cached */ }
  const before = new Set(S.devices.map(d => d.device));
  const v = await modal({ title: '添加 Switch', ok: '生成配对码', danger: false,
    body: `<div class="field"><label for="ps-g">这台主机加入哪个组</label><select id="ps-g"><option value="">新建组</option>${S.groups.map(g => `<option value="${esc(g.id)}">${esc(g.name)}</option>`).join('')}</select></div>
      <div class="field" id="ps-nw"><label for="ps-n">新组名（可留空，之后自动命名）</label><input id="ps-n" maxlength="60" autocomplete="off"></div>
      <p class="mute sm">不确定就选「新建组」：主机会先有自己的组，之后可以在「互通组」里把成员移到一起。</p>`,
    init: d => { const sel = $('#ps-g', d); sel.onchange = () => { $('#ps-nw', d).hidden = !!sel.value; }; },
    collect: f => ({ g: $('#ps-g', f).value, n: $('#ps-n', f).value.trim() }) });
  if (!v) return;
  let r;
  try { r = await api('pair/start', { method: 'POST', json: v.g ? { group: v.g } : v.n ? { group_name: v.n } : {} }); } catch (e) { fail(e, '生成配对码'); return; }
  clearInterval(payTimer);
  let poll = 0;
  await modal({ title: '配对码', ok: null, cancel: '完成',
    body: `<div class="code-big" role="status" aria-label="配对码 ${esc(r.code.split('').join(' '))}">${esc(r.code)}</div>
      <p style="margin-top:12px;text-align:center" id="ps-cd" class="mute"></p>
      <ol class="steps"><li>在 Switch 上打开 Ultrahand → SaveSquirrel → 设置</li><li>服务器填 <code>${esc(consoleUrl())}</code></li><li>配对：输入上面的 6 位数字（只能用一次）</li></ol>
      <p class="mute sm" style="margin-top:12px">服务器是域名、或主机上不方便输入时：下载 <button type="button" class="btn ghost" data-act="dl-ini" data-code="${esc(r.code)}" style="min-height:0;padding:0 4px">config.ini</button>，放到 SD 卡 <code>/config/SaveSquirrel/config.ini</code> 后重启主机，联网后会自动配对。</p>`,
    init: d => {
      const cd = $('#ps-cd', d);
      const tick = () => { const left = Math.max(0, r.expires - now()); cd.textContent = left ? `有效期剩余 ${countdown(left)}` : '配对码已过期，请关闭后重新生成'; if (!left) { clearInterval(payTimer); clearInterval(poll); } };
      tick(); payTimer = setInterval(tick, 1000);
      poll = setInterval(async () => {
        const ds = await loadDevices().catch(() => null);
        if (ds && ds.some(x => !before.has(x.device))) { clearInterval(poll); toast('新设备已配对'); d.close('cancel'); }
      }, 4000);
      d.addEventListener('close', () => { clearInterval(payTimer); clearInterval(poll); });
    } });
  if (S.page === 'devices') viewDevices(S.nav);
}

// URL consoles use: SAVESYNC_CONSOLE_URL, else this page if it is plain http (consoles cannot do HTTPS)
const consoleUrl = () => (S.me && S.me.console_url) || (location.protocol === 'http:' ? location.origin : 'http://' + location.hostname + ':8080');
function doDlIni(code) {
  const text = `# SaveSquirrel: copy to sdmc:/config/SaveSquirrel/config.ini and reboot\nserver=${consoleUrl()}\npair_code=${code}\n`;
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
  a.download = 'config.ini';
  document.body.appendChild(a); a.click(); a.parentNode.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
}

// ---------- connect ----------
async function viewConnect(tok) {
  const [stats, nx] = await Promise.all([api('stats').catch(() => null), api('nx2apple').then(r => r, e => (unavailable(e) ? false : null)), loadPing(), loadGroups().catch(() => {})]).then(([s, n]) => [s, n]);
  if (stale(tok)) return;
  const dav = JSON.stringify({ origin: location.origin, basepath: 'dav', username: (S.me && S.me.user.username) || '<用户名>', password: S.davPass || '<WebDAV 密码>' }, null, 2);
  const srv = (stats && (stats.server || stats)) || {};
  const url = location.origin + ((nx && nx.path) || '/nx2apple/');
  const sel = nx && nx.group ? nx.group : '';
  $('#main').innerHTML = `<div class="page-h"><h1>连接</h1></div><div class="grid two">
  <section class="card" aria-labelledby="c-jksv"><div class="card-h"><h2 id="c-jksv">JKSV（WebDAV）</h2></div><div class="card-b">
    <p>在 Switch 上编辑 <code>sdmc:/config/JKSV/webdav.json</code>，<code>basepath</code> 必须是 <code>dav</code>：</p>
    <div class="copyline" style="margin-top:12px;align-items:flex-start"><code id="dav-json" style="white-space:pre">${esc(dav)}</code><button class="btn" data-act="copy-text" data-src="dav-json">复制</button></div>
    <div class="actions" style="margin-top:12px"><button class="btn" data-act="dav-pass">${S.davPass ? '重新生成 WebDAV 密码' : '生成 WebDAV 密码'}</button></div>
    <p class="mute sm" style="margin-top:12px">密码建议用「WebDAV 密码」（只用于 JKSV / NX2Apple，可随时重新生成，旧的立即失效），也可以用登录密码。JKSV 里每个游戏一个文件夹，里面是所有组的历史版本，文件名形如 <code>用户名 - 日期 rN.zip</code>。上传的 zip 需要带 <code>.nx_save_meta.bin</code>（JKSV 自己备份的都带），会成为对应组的最新版本。当前版本不能在 JKSV 里删除或改名。</p></div></section>
  <section class="card" aria-labelledby="c-nx"><div class="card-h"><h2 id="c-nx">NX2Apple</h2></div>
    ${nx === false || nx === null ? unavailableBox : `<div class="card-b">
    <div class="field"><label for="nx-g">同步到哪个组</label><div style="display:flex;gap:8px;flex-wrap:wrap"><select id="nx-g" style="flex:1 1 180px"><option value="">关闭</option>${S.groups.map(g => `<option value="${esc(g.id)}"${g.id === sel ? ' selected' : ''}>${esc(g.name)}</option>`).join('')}</select><button class="btn primary" data-act="nx-save">保存</button></div></div>
    ${sel ? `<div class="copyline"><code id="nx-url">${esc(url)}</code><button class="btn" data-act="copy-text" data-src="nx-url">复制</button></div>` : '<p class="mute sm">选择一个组后，这里会显示 WebDAV 地址。</p>'}
    <ol class="steps"><li>iPhone 上用支持 WebDAV 的文件 App（如 FE File Explorer、Owlfiles），连接上面的地址，用户名 <code>${esc((S.me && S.me.user.username) || '')}</code>，密码用 WebDAV 密码（见左侧）。</li><li>在 NX2Apple 里把这个文件夹选为云存档文件夹。</li><li>之后 NX2Apple 的存档会进入所选的组，Switch 上传的新存档也会同步给它。</li></ol></div>`}</section>
  <section class="card" aria-labelledby="c-srv"><div class="card-h"><h2 id="c-srv">服务器</h2></div><div class="card-b"><dl class="kv">
    <dt>版本</dt><dd>${esc(S.version || '-')}</dd><dt>地址</dt><dd><code>${esc(location.origin)}</code></dd><dt>WebDAV</dt><dd><code>/dav</code></dd>
    ${srv.data_dir ? `<dt>数据目录</dt><dd><code>${esc(srv.data_dir)}</code></dd>` : ''}${srv.keep ? `<dt>保留版本数</dt><dd>${esc(srv.keep)}</dd>` : ''}${srv.max_mb ? `<dt>单个存档上限</dt><dd>${esc(srv.max_mb)} MB</dd>` : ''}</dl>
    <p class="mute sm" style="margin-top:12px">保留数量和大小上限由服务器环境变量 <code>SAVESYNC_KEEP</code>、<code>SAVESYNC_MAX_MB</code> 设置。</p></div></section></div>`;
}
async function doNxSave() {
  const v = $('#nx-g').value;
  try { await api('nx2apple', { method: 'PUT', json: { group: v || null } }); toast(v ? `NX2Apple 已指向「${gName(v)}」` : 'NX2Apple 已关闭'); viewConnect(S.nav); } catch (e) { fail(e, '保存'); }
}

// ---------- shared (phase 7) ----------
const TZO = new Date().getTimezoneOffset();
const dur = s => Charts.dur(s);
const fmtDate = d => d ? `${String(d).slice(0, 4)}-${String(d).slice(4, 6)}-${String(d).slice(6, 8)}` : '';
const pref = (k, d) => { try { return JSON.parse(localStorage.getItem('ss.' + k)) ?? d; } catch { return d; } };
const setPref = (k, v) => { try { localStorage.setItem('ss.' + k, JSON.stringify(v)); } catch { /* private mode */ } };
async function loadLib(force) {
  if (!force && S.libData && Date.now() - S.libAt < 20000) return S.libData;
  S.libData = await api('library?tzo=' + TZO);
  S.libAt = Date.now();
  for (const g of S.libData.games) S.titleNames[g.title] = g.name;
  return S.libData;
}
const segBtns = (name, opts, cur) => `<div class="seg" role="group" aria-label="${esc(name)}">${opts.map(([v, l]) => `<button type="button" data-seg="${esc(name)}" data-v="${esc(v)}" aria-pressed="${String(v) === String(cur)}">${esc(l)}</button>`).join('')}</div>`;
const sel = (id, label, opts, cur) => `<select id="${id}" aria-label="${esc(label)}">${opts.map(([v, l]) => `<option value="${esc(v)}"${String(v) === String(cur) ? ' selected' : ''}>${esc(l)}</option>`).join('')}</select>`;

// ---------- auth ----------
async function showAuth(msg) {
  document.body.classList.add('authing');
  closeDetailUI();
  let cfg = { site_name: '囤囤鼠', registration: 'closed' };
  try { cfg = await api('auth/config'); } catch { /* offline */ }
  const box = $('#auth');
  box.hidden = false;
  const canReg = cfg.registration !== 'closed';
  const mode = S.authMode === 'register' && canReg ? 'register' : 'login';
  box.innerHTML = `<div class="auth-wrap"><form class="auth-card" id="auth-form" novalidate>
    <h1>${esc(cfg.site_name)}</h1><p class="mute">Switch 云存档 · 游戏库 · 游玩记录</p>
    ${canReg ? `<div class="tabs">${segBtns('auth', [['login', '登录'], ['register', '注册']], mode)}</div>` : '<div style="height:16px"></div>'}
    <div class="field"><label for="au-u">用户名</label><input id="au-u" autocomplete="username" autocapitalize="none" spellcheck="false" required></div>
    <div class="field"><label for="au-p">密码</label><input id="au-p" type="password" autocomplete="${mode === 'register' ? 'new-password' : 'current-password'}" required></div>
    ${mode === 'register' ? `<div class="field"><label for="au-p2">再输一次密码</label><input id="au-p2" type="password" autocomplete="new-password"></div>
      ${cfg.registration === 'invite' ? '<div class="field"><label for="au-i">邀请码</label><input id="au-i" autocomplete="off" autocapitalize="characters"></div>' : ''}
      <p class="mute sm">用户名 3-32 位小写字母、数字或 _ . -；密码至少 8 位。</p>` : ''}
    <button class="btn primary" type="submit">${mode === 'register' ? '注册并登录' : '登录'}</button>
    <div class="auth-err" id="au-err" role="alert">${esc(msg || '')}</div>
    <p class="mute sm" style="margin-top:8px">v${esc(cfg.version || '')}</p></form></div>`;
  $('#au-u').focus();
  $('#auth-form').onsubmit = async e => {
    e.preventDefault();
    const u = $('#au-u').value.trim().toLowerCase(), p = $('#au-p').value;
    const err = $('#au-err');
    if (mode === 'register' && p !== $('#au-p2').value) { err.textContent = '两次输入的密码不一致'; return; }
    err.textContent = '';
    try {
      S.me = await api(mode === 'register' ? 'auth/register' : 'auth/login', { method: 'POST', json: { username: u, password: p, invite: ($('#au-i') || {}).value || '' } });
      enterApp();
    } catch (ex) { err.textContent = ex.message; }
  };
}
function enterApp() {
  document.body.classList.remove('authing');
  $('#auth').hidden = true; $('#auth').innerHTML = '';
  const u = S.me.user;
  $('#user-chip').hidden = false;
  $('#user-nm').textContent = u.display || u.username;
  $('#user-av').textContent = (u.display || u.username).slice(0, 1).toUpperCase();
  $('#nav-admin').hidden = u.role !== 'admin';
  $('.top .brand').textContent = S.me.site_name || '囤囤鼠';
  firstRoute = true;
  loadPing();
  route();
}
async function doLogout() {
  try { await api('auth/logout', { method: 'POST' }); } catch { /* ignore */ }
  S.me = null; S.libData = null; S.davPass = null;
  showAuth();
}
async function doDavPass() {
  if (S.davPass === undefined || S.davPass === null) {
    if (!await confirmDlg({ title: '生成 WebDAV 密码', text: '生成新的 WebDAV 密码后，旧的 WebDAV 密码立即失效（JKSV / NX2Apple 里需要改成新的）。登录密码不受影响。', ok: '生成', danger: false })) return;
  }
  try {
    const r = await api('auth/dav-password', { method: 'POST' });
    S.davPass = r.password;
    await modal({ title: 'WebDAV 密码', ok: null, cancel: '完成', body: `<p>只显示这一次，请现在复制：</p><div class="copyline" style="margin-top:12px"><code id="dp-v">${esc(r.password)}</code><button class="btn" type="button" data-act="copy-text" data-src="dp-v">复制</button></div><p class="mute sm" style="margin-top:12px">用户名：<code>${esc(r.username)}</code></p>` });
    if (S.page === 'connect') viewConnect(S.nav);
  } catch (e) { fail(e, '生成'); }
}

// ---------- library ----------
const LIB_GROUPS = [['none', '不分组'], ['collection', '收藏夹'], ['group', '互通组'], ['device', '设备'], ['member', '玩家'], ['recent', '最近游玩']];
const LIB_SORTS = [['recent', '最近游玩'], ['time', '游玩时长'], ['name', '名称'], ['release', '发售日期']];
async function viewLibrary(tok, silent, r) {
  if (r && r.sub) return viewGame(tok, r.sub);
  let d;
  try { d = await loadLib(true); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>游戏库</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  S.lf = S.lf || { q: '', sort: pref('libSort', 'recent'), by: pref('libBy', 'none'), hidden: false };
  const total = d.games.reduce((a, g) => a + g.secs, 0);
  $('#main').innerHTML = `<div class="page-h"><h1>游戏库</h1><span class="sub">${d.games.length} 款 · 共 ${esc(dur(total))}</span><div class="act"><button class="btn" data-act="colls">管理收藏夹</button></div></div>
    <div class="toolbar"><div class="search"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/></svg><input id="lib-q" type="search" placeholder="搜索游戏名或 ID" value="${esc(S.lf.q)}" aria-label="搜索"></div>
    ${sel('lib-sort', '排序', LIB_SORTS, S.lf.sort)}${sel('lib-by', '分组', LIB_GROUPS.map(([v, l]) => [v, '分组：' + l]), S.lf.by)}
    <label class="check"><input type="checkbox" id="lib-hidden"${S.lf.hidden ? ' checked' : ''}>显示隐藏的</label></div>
    <div id="lib-list"></div>`;
  drawLibrary();
}
function libBuckets(games, by, d) {
  const out = new Map();
  const add = (k, label, g, order) => { if (!out.has(k)) out.set(k, { label, games: [], order: order ?? 0 }); out.get(k).games.push(g); };
  const gname = id => (d.groups.find(x => x.id === id) || {}).name || id;
  const mlabel = k => (d.members.find(m => m.key === k) || {}).label || k.split('|')[0];
  const nowS = now();
  for (const g of games) {
    if (by === 'collection') { const cs = d.collections.filter(c => g.collections.includes(c.id)); if (!cs.length) add('_none', '未加入收藏夹', g, 1e9); cs.forEach((c, i) => add(c.id, c.name, g, d.collections.indexOf(c))); }
    else if (by === 'group') { if (!g.groups.length) add('_none', '未分组', g, 1e9); g.groups.forEach(x => add(x, gname(x), g)); }
    else if (by === 'device') { if (!g.devices.length) add('_none', '无游玩记录', g, 1e9); g.devices.forEach(x => add(x, x, g)); }
    else if (by === 'member') { if (!g.members.length) add('_none', '无游玩记录', g, 1e9); g.members.forEach(x => add(x, mlabel(x), g)); }
    else if (by === 'recent') {
      const lp = g.last_played, age = nowS - lp;
      if (!lp) add('d', '从未游玩', g, 4); else if (age < 14 * 86400) add('a', '最近两周', g, 0); else if (age < 90 * 86400) add('b', '三个月内', g, 1); else if (age < 365 * 86400) add('c', '一年内', g, 2); else add('e', '更早', g, 3);
    } else add('all', '', g);
  }
  return [...out.entries()].sort((a, b) => a[1].order - b[1].order || a[1].label.localeCompare(b[1].label, 'zh'));
}
function drawLibrary() {
  const d = S.libData, f = S.lf, box = $('#lib-list');
  if (!box) return;
  const q = f.q.trim().toLowerCase();
  let games = d.games.filter(g => (f.hidden || !g.hidden) && (!q || g.name.toLowerCase().includes(q) || g.title.includes(q)));
  const cmp = { recent: (a, b) => b.last_played - a.last_played || b.secs - a.secs, time: (a, b) => b.secs - a.secs, name: (a, b) => a.name.localeCompare(b.name, 'zh'), release: (a, b) => (b.release || 0) - (a.release || 0) }[f.sort];
  games.sort(cmp);
  if (!d.games.length) { box.innerHTML = `<section class="card">${empty('游戏库还是空的', '主机上传存档或者游玩记录后，游戏会出现在这里。')}</section>`; return; }
  if (!games.length) { box.innerHTML = `<section class="card">${empty('没有匹配的游戏')}</section>`; return; }
  const card = g => `<a class="game${g.hidden ? ' dim' : ''}" href="#/library/${enc(g.title)}" title="${esc(g.name)}"><div class="cover"><img src="${esc(g.icon)}" alt="" loading="lazy">${g.hidden ? '<span class="badge hid">已隐藏</span>' : ''}</div>
    <div class="gi"><div class="gt">${esc(g.name)}</div><div class="gm"><span>${g.secs ? esc(dur(g.secs)) : '未记录'}</span><span>${g.last_played ? esc(relT(g.last_played)) : ''}</span></div></div></a>`;
  box.innerHTML = libBuckets(games, f.by, d).map(([, b]) => `<section class="lib-group">${b.label ? `<h2>${esc(b.label)}<span>${b.games.length} 款 · ${esc(dur(b.games.reduce((a, g) => a + g.secs, 0)))}</span></h2>` : ''}<div class="games">${b.games.map(card).join('')}</div></section>`).join('');
}
async function viewGame(tok, title) {
  let g, lib;
  try { [g, lib] = await Promise.all([api(`library/${enc(title)}?tzo=${TZO}`), loadLib()]); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>游戏</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  S.game = g;
  document.title = g.name + ' · ' + ((S.me && S.me.site_name) || '囤囤鼠');
  const daily = g.daily || [];
  const firstSave = (g.saves || [])[0];
  const meta = [g.publisher, g.release ? fmtDate(g.release) + ' 发售' : '', g.players ? `${g.players} 人` : '', g.version ? 'v' + g.version : ''].filter(Boolean);
  $('#main').innerHTML = `<div class="page-h"><a class="btn ghost" href="#/library">← 游戏库</a></div>
  <div class="hero">${g.banner ? `<img class="bn" src="${esc(g.banner)}" alt="">` : '<div class="bn none"></div>'}
    <div class="hi"><img class="ic" src="${esc(g.icon)}" alt=""><div class="grow"><h1>${esc(g.name)}</h1><p class="mute">${meta.map(esc).join(' · ')}</p>
    ${(g.category || []).length ? `<div class="chips" style="margin-top:6px">${g.category.map(c => `<span class="badge">${esc(c)}</span>`).join('')}</div>` : ''}<p class="mute sm" style="margin-top:4px"><code>${esc(g.title.toUpperCase())}</code>${g.custom_name && g.default_name && g.default_name !== g.custom_name ? ` · 原名 ${esc(g.default_name)}` : ''}</p></div></div></div>
  <div class="kpis">
    <div class="kpi"><div class="stat-l">总游玩时长</div><div class="big">${esc(dur(g.secs))}</div></div>
    <div class="kpi"><div class="stat-l">最近两周</div><div class="big">${esc(dur(g.secs_2w))}</div></div>
    <div class="kpi"><div class="stat-l">游玩次数</div><div class="big">${g.sessions}</div></div>
    <div class="kpi"><div class="stat-l">最近游玩</div><div class="big" style="font-size:18px">${g.last_played ? tm(g.last_played) : '—'}</div><div class="mute sm">首次 ${g.first_played ? esc(new Date(g.first_played * 1000).toLocaleDateString('zh-CN')) : '—'}</div></div>
  </div>
  <div class="actions" style="margin-bottom:16px">
    ${firstSave ? `<a class="btn" href="#/saves/${enc(firstSave.group)}/${enc(g.title)}">查看存档（${(g.saves || []).length} 个组）</a>` : '<span class="badge">没有云存档</span>'}
    <button class="btn" data-act="add-session">添加游玩记录</button>
    <button class="btn" data-act="rename-game">重命名</button>
    <button class="btn" data-act="toggle-hidden" data-t="${esc(g.title)}" data-h="${g.hidden ? 1 : 0}">${g.hidden ? '取消隐藏' : '在游戏库中隐藏'}</button>
  </div>
  <section class="card"><div class="card-h"><h2>收藏夹</h2></div><div class="card-b">${lib.collections.length ? `<div class="chips">${lib.collections.map(c => `<button class="chip" data-act="coll-toggle" data-c="${esc(c.id)}" aria-pressed="${g.collections.includes(c.id)}">${esc(c.name)}</button>`).join('')}<button class="chip" data-act="coll-new-here">＋ 新建</button></div>` : '<button class="btn" data-act="coll-new-here">新建收藏夹并加入</button>'}</div></section>
  <section class="card"><div class="card-h"><h2>最近 90 天</h2><span class="mute sm">${esc(dur(daily.reduce((a, x) => a + x.secs, 0)))}</span></div><div class="card-b">${Charts.cols(daily.map(x => x.secs), daily.map(x => x.date.slice(5)), { height: 170, every: 15, label: '最近 90 天每日游玩' })}</div></section>
  ${(g.per_member || []).length ? `<section class="card"><div class="card-h"><h2>按玩家</h2></div><table class="tbl"><thead><tr><th>玩家</th><th>组</th><th>时长</th><th>次数</th><th>最近</th></tr></thead><tbody>
    ${g.per_member.map(m => `<tr class="row"><td class="t" data-l="">${esc(m.label)}</td><td data-l="组"><span class="v">${esc(m.group_name)}</span></td><td data-l="时长"><span class="v" title="会话记录 ${esc(dur(m.session_secs))} · 主机统计 ${esc(dur(m.system_secs))}">${esc(dur(m.secs))}</span></td><td data-l="次数"><span class="v">${m.launches}</span></td><td data-l="最近"><span class="v">${tm(m.last)}</span></td></tr>`).join('')}</tbody></table>
    <p class="quiet">时长取「SaveSquirrel 记录的会话」与「主机系统统计」中较大的一个；系统统计包含安装 SaveSquirrel 之前的游玩。</p></section>` : ''}
  <section class="card"><div class="card-h"><h2>游玩记录</h2></div>${(g.recent_sessions || []).length ? `<ul class="list" style="padding:0 var(--s4)">${g.recent_sessions.map((x, i) => `<li${i >= 15 ? ' class="more-s" hidden' : ''}><div class="grow"><div>${esc(new Date(x.start * 1000).toLocaleString('zh-CN', { hour12: false }))} · <b>${esc(dur(x.secs))}</b>${x.src === 'manual' ? ' <span class="badge">手动</span>' : ''}</div><div class="mute sm">${esc(x.member_label)}</div></div>
      <button class="btn ghost" data-act="del-session" data-d="${esc(x.device)}" data-u="${esc(x.uid)}" data-t="${esc(x.title)}" data-s="${x.start}" aria-label="删除这条记录">删除</button></li>`).join('')}</ul>${g.recent_sessions.length > 15 ? '<div class="quiet"><button class="btn ghost" data-act="more-sessions">显示全部 ' + g.recent_sessions.length + ' 条</button></div>' : ''}` : empty('还没有会话记录', '主机运行新版系统模块后，每次游玩结束会上传一条记录。')}</section>
  ${(g.screenshots || []).length ? `<section class="card"><div class="card-h"><h2>截图</h2></div><div class="card-b"><div class="shots">${g.screenshots.map(u => `<img src="${esc(u)}" alt="" loading="lazy">`).join('')}</div></div></section>` : ''}
  ${g.intro || g.description ? `<section class="card"><div class="card-h"><h2>简介</h2></div><div class="card-b">${g.intro ? `<p style="font-weight:600;margin-bottom:8px">${esc(g.intro)}</p>` : ''}${g.description ? `<div class="desc" id="g-desc">${esc(g.description)}</div><button class="btn ghost" data-act="desc-more" style="margin-top:6px">展开</button>` : ''}</div></section>` : ''}`;
}
async function doCollToggle(cid) {
  const c = S.libData.collections.find(x => x.id === cid); if (!c || !S.game) return;
  const t = S.game.title, has = c.titles.includes(t);
  try { await api('collections/' + enc(cid), { method: 'PUT', json: { titles: has ? c.titles.filter(x => x !== t) : [...c.titles, t] } }); await loadLib(true); viewGame(S.nav, t); } catch (e) { fail(e, '保存'); }
}
async function doCollNew(titles) {
  const v = await modal({ title: '新建收藏夹', ok: '创建', body: '<div class="field"><label for="cn-n">名称</label><input id="cn-n" maxlength="40" autocomplete="off" placeholder="例如：RPG、和家人一起玩"></div>', collect: f => $('#cn-n', f).value.trim() });
  if (!v) return null;
  try { const c = await api('collections', { method: 'POST', json: { name: v, titles: titles || [] } }); await loadLib(true); toast('已创建「' + c.name + '」'); return c; } catch (e) { fail(e, '创建'); return null; }
}
async function doColls() {
  await loadLib();
  const list = () => S.libData.collections.map(c => `<li><span class="grow">${esc(c.name)} <span class="mute sm">${c.titles.length} 款</span></span><button type="button" class="btn ghost" data-cr="${esc(c.id)}">改名</button><button type="button" class="btn ghost danger" data-cd="${esc(c.id)}">删除</button></li>`).join('') || '<li class="mute">还没有收藏夹</li>';
  await modal({ title: '收藏夹', ok: null, cancel: '完成', body: `<ul class="list" id="cl">${list()}</ul><button type="button" class="btn" id="cl-new" style="margin-top:12px">新建收藏夹</button><p class="mute sm" style="margin-top:12px">在游戏页可以把游戏加入收藏夹；游戏库的「分组：收藏夹」按收藏夹分组显示。</p>`,
    init: dlg => {
      const redraw = () => { $('#cl', dlg).innerHTML = list(); };
      dlg.addEventListener('click', async e => {
        const r = e.target.closest('[data-cr]'), d = e.target.closest('[data-cd]');
        if (e.target.id === 'cl-new') { const n = prompt('新收藏夹名称'); if (n && n.trim()) { try { await api('collections', { method: 'POST', json: { name: n.trim() } }); await loadLib(true); redraw(); } catch (ex) { fail(ex, '创建'); } } }
        if (r) { const c = S.libData.collections.find(x => x.id === r.dataset.cr); const n = prompt('新名称', c.name); if (n && n.trim()) { try { await api('collections/' + enc(c.id), { method: 'PUT', json: { name: n.trim() } }); await loadLib(true); redraw(); } catch (ex) { fail(ex, '改名'); } } }
        if (d) { const c = S.libData.collections.find(x => x.id === d.dataset.cd); if (confirm(`删除收藏夹「${c.name}」？游戏本身不受影响。`)) { try { await api('collections/' + enc(c.id), { method: 'DELETE' }); await loadLib(true); redraw(); } catch (ex) { fail(ex, '删除'); } } }
      });
    } });
  if (S.page === 'library') drawLibrary();
}
async function doAddSession() {
  const g = S.game, lib = await loadLib();
  const d = new Date(Date.now() - 3600e3); d.setMinutes(d.getMinutes() - d.getTimezoneOffset());
  const v = await modal({ title: '添加游玩记录', ok: '添加', danger: false,
    body: `<p class="mute sm">为「${esc(g.name)}」手动补一条记录（例如在别的主机上玩的时间）。</p>
      <div class="field" style="margin-top:12px"><label for="as-m">玩家</label><select id="as-m">${lib.members.map(m => `<option value="${esc(m.key)}">${esc(m.label)}</option>`).join('')}<option value="">（不指定）</option></select></div>
      <div class="field"><label for="as-s">开始时间</label><input id="as-s" type="datetime-local" value="${d.toISOString().slice(0, 16)}"></div>
      <div class="field"><label for="as-d">时长（分钟）</label><input id="as-d" type="number" min="1" max="2880" value="60"></div>`,
    collect: f => ({ member: $('#as-m', f).value, start: Math.floor(new Date($('#as-s', f).value).getTime() / 1000), secs: Math.round(+$('#as-d', f).value * 60) }) });
  if (!v) return;
  try { await api('playtime/sessions', { method: 'POST', json: { member: v.member, title: g.title, start: v.start, secs: v.secs } }); toast('已添加'); viewGame(S.nav, g.title); } catch (e) { fail(e, '添加'); }
}
async function doRenameGame() {
  const g = S.game;
  const v = await modal({ title: '重命名游戏', ok: '保存', danger: false,
    body: `<p class="mute sm">只改你自己账号里的显示名称，游戏库、统计图表和存档列表都会用它。留空恢复默认名称${g.default_name ? `「${esc(g.default_name)}」` : ''}。</p>
      <div class="field" style="margin-top:12px"><label for="rn-n">名称</label><input id="rn-n" maxlength="200" value="${esc(g.custom_name || '')}" placeholder="${esc(g.default_name || g.name)}"></div>`,
    collect: f => ({ name: $('#rn-n', f).value.trim() }) });
  if (!v) return;
  try {
    const r = await api(`library/${enc(g.title)}/name`, { method: 'PUT', json: { name: v.name } });
    S.titleNames[g.title] = r.name; S.libData = null;
    for (const s of S.saves) if (s.title === g.title) s.title_name = r.custom_name || '';
    toast(r.custom_name ? '已重命名' : '已恢复默认名称'); viewGame(S.nav, g.title);
  } catch (e) { fail(e, '重命名'); }
}
async function doDelSession(el) {
  if (!await confirmDlg({ title: '删除游玩记录', text: '删除这条记录？主机再次上传同一条记录也不会恢复。', ok: '删除' })) return;
  try { await api('playtime/sessions', { method: 'DELETE', json: { device: el.dataset.d, uid: el.dataset.u, title: el.dataset.t, start: +el.dataset.s } }); toast('已删除'); viewGame(S.nav, el.dataset.t); } catch (e) { fail(e, '删除'); }
}

// ---------- stats ----------
const RANGES = [['7', '7 天'], ['30', '30 天'], ['90', '90 天'], ['365', '1 年'], ['all', '全部']];
const SPLITS = [['title', '按游戏'], ['group', '按互通组'], ['device', '按设备'], ['member', '按玩家']];
async function viewStats(tok) {
  S.sf = S.sf || { range: pref('stRange', '30'), bucket: '', split: pref('stSplit', 'title'), group: '', device: '', member: '', collection: '' };
  let lib;
  try { lib = await loadLib(); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>统计</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  const f = S.sf;
  const bucket = f.bucket || ({ '7': 'day', '30': 'day', '90': 'week', '365': 'week', all: 'month' })[f.range];
  $('#main').innerHTML = `<div class="page-h"><h1>统计</h1><span class="sub">基于主机上传的游玩会话</span></div>
  <div class="toolbar">${segBtns('range', RANGES, f.range)}${segBtns('bucket', [['day', '日'], ['week', '周'], ['month', '月']], bucket)}
    ${sel('st-split', '拆分', SPLITS, f.split)}
    ${sel('st-group', '互通组', [['', '全部组'], ...lib.groups.map(g => [g.id, g.name])], f.group)}
    ${sel('st-device', '设备', [['', '全部设备'], ...lib.devices.map(d => [d, d])], f.device)}
    ${sel('st-member', '玩家', [['', '全部玩家'], ...lib.members.map(m => [m.key, m.label])], f.member)}
    ${lib.collections.length ? sel('st-coll', '收藏夹', [['', '全部收藏夹'], ...lib.collections.map(c => [c.id, c.name])], f.collection) : ''}</div>
  <div id="st-body">${sk(4)}</div>`;
  drawStats(tok, bucket);
}
async function drawStats(tok, bucket) {
  const f = S.sf, t = now();
  const filt = ['group', 'device', 'member'].map(k => f[k] ? `&${k}=${enc(f[k])}` : '').join('') + (f.collection ? `&collection=${enc(f.collection)}` : '');
  const from = f.range === 'all' ? 'all' : t - (+f.range) * 86400;
  const base = `playtime/stats?tzo=${TZO}&to=${t}${filt}`;
  let s, byTitle, heat;
  try {
    [s, byTitle, heat] = await Promise.all([
      api(`${base}&from=${from}&bucket=${bucket}&split=${f.split}`),
      f.split === 'title' ? null : api(`${base}&from=${from}&bucket=month&split=title`),
      api(`${base}&from=${t - 371 * 86400}&bucket=month&split=none`),
    ]);
  } catch (e) { if (!stale(tok)) $('#st-body').innerHTML = errBox(e); return; }
  if (stale(tok)) return;
  byTitle = byTitle || s;
  const T = s.totals;
  const top = byTitle.keys.filter(k => k.key !== '_other').map(k => ({ key: k.key, label: k.label, secs: k.secs, icon: `/media/${k.key}/icon`, href: '#/library/' + k.key }));
  const splitName = (SPLITS.find(x => x[0] === f.split) || [])[1] || '';
  const tableRows = s.buckets.filter(b => b.secs).map(b => `<tr><td>${esc(b.label)}</td><td>${esc(dur(b.secs))}</td><td>${s.keys.filter(k => b.parts[k.key]).map(k => `${esc(k.label)} ${esc(dur(b.parts[k.key]))}`).join('；')}</td></tr>`).join('');
  $('#st-body').innerHTML = !T.secs ? `<section class="card">${empty('这段时间没有游玩记录', '换一个时间范围或筛选条件试试。')}</section><section class="card"><div class="card-h"><h2>最近一年</h2></div><div class="card-b">${Charts.heatmap(heat.heatmap, new Date())}</div></section>` : `
  <div class="kpis">
    <div class="kpi"><div class="stat-l">总时长</div><div class="big">${esc(dur(T.secs))}</div></div>
    <div class="kpi"><div class="stat-l">日均</div><div class="big">${esc(dur(T.avg_per_day))}</div></div>
    <div class="kpi"><div class="stat-l">游玩天数</div><div class="big">${T.days}</div></div>
    <div class="kpi"><div class="stat-l">游戏</div><div class="big">${T.games}</div></div>
    <div class="kpi"><div class="stat-l">次数</div><div class="big">${T.sessions}</div></div>
  </div>
  <section class="card"><div class="card-h"><h2>游玩时长 · ${esc(splitName)}</h2></div><div class="card-b">${Charts.stack(s.buckets, s.keys, { label: '游玩时长' })}
    <details style="margin-top:12px"><summary class="mute sm">查看数据表</summary><table class="tbl" style="margin-top:8px"><thead><tr><th>时间</th><th>时长</th><th>明细</th></tr></thead><tbody>${tableRows}</tbody></table></details></div></section>
  <div class="grid two" style="margin-top:16px">
    <section class="card"><div class="card-h"><h2>最常玩</h2></div><div class="card-b">${Charts.hbars(top.slice(0, 8))}</div></section>
    <section class="card"><div class="card-h"><h2>占比 · ${esc(splitName)}</h2></div><div class="card-b">${Charts.donut(s.keys, { label: '占比' })}</div></section>
  </div>
  <section class="card" style="margin-top:16px"><div class="card-h"><h2>最近一年</h2><span class="mute sm">${esc(dur(heat.totals.secs))} · ${heat.totals.days} 天</span></div><div class="card-b">${Charts.heatmap(heat.heatmap, new Date())}</div></section>
  <div class="grid two" style="margin-top:16px">
    <section class="card"><div class="card-h"><h2>一天中的时段</h2></div><div class="card-b">${Charts.cols(s.by_hour, s.by_hour.map((_, i) => i + '时'), { height: 150, every: 3, width: 520, label: '按小时' })}</div></section>
    <section class="card"><div class="card-h"><h2>星期</h2></div><div class="card-b">${Charts.cols(s.by_weekday, ['周一', '周二', '周三', '周四', '周五', '周六', '周日'], { height: 150, width: 520, every: 1, label: '按星期' })}</div></section>
  </div>`;
}

// ---------- account ----------
async function viewAccount(tok) {
  try { S.me = await api('auth/me'); } catch (e) { if (!stale(tok)) $('#main').innerHTML = `<div class="page-h"><h1>账号</h1></div>` + errBox(e); return; }
  if (stale(tok)) return;
  const m = S.me, u = m.user;
  $('#main').innerHTML = `<div class="page-h"><h1>账号</h1><span class="sub">${esc(u.username)}${u.role === 'admin' ? ' · 管理员' : ''}</span></div><div class="grid two">
  <section class="card"><div class="card-h"><h2>资料</h2></div><div class="card-b">
    <div class="field"><label for="ac-d">显示名称</label><div style="display:flex;gap:8px"><input id="ac-d" maxlength="40" value="${esc(u.display)}" style="flex:1"><button class="btn" data-act="save-display">保存</button></div></div>
    <dl class="kv"><dt>用户名</dt><dd><code>${esc(u.username)}</code></dd><dt>注册于</dt><dd>${tm(u.created)}</dd><dt>设备</dt><dd>${m.devices}${m.max_devices ? ' / ' + m.max_devices : ''}</dd>
    <dt>存储</dt><dd>${fmtB(m.usage)}${m.quota ? ' / ' + fmtB(m.quota) : '（不限）'}</dd></dl>
    ${m.quota ? `<div class="bar" style="margin-top:8px"><i style="width:${Math.min(100, Math.round(m.usage * 100 / m.quota))}%"></i></div>` : ''}</div></section>
  <section class="card"><div class="card-h"><h2>修改密码</h2></div><form class="card-b" id="pw-form">
    <div class="field"><label for="pw-o">当前密码</label><input id="pw-o" type="password" autocomplete="current-password"></div>
    <div class="field"><label for="pw-n">新密码（至少 8 位）</label><input id="pw-n" type="password" autocomplete="new-password"></div>
    <div class="field"><label for="pw-n2">再输一次</label><input id="pw-n2" type="password" autocomplete="new-password"></div>
    <button class="btn primary" type="submit">修改密码</button><p class="mute sm" style="margin-top:8px">修改后其他已登录的浏览器会退出登录。</p></form></section>
  <section class="card"><div class="card-h"><h2>WebDAV 密码</h2></div><div class="card-b"><p>JKSV 和 NX2Apple 连接 WebDAV 时使用（用户名 <code>${esc(u.username)}</code>）。${u.dav_password_set ? '已设置。' : '尚未设置。'}</p>
    <div class="actions" style="margin-top:12px"><button class="btn" data-act="dav-pass">${u.dav_password_set ? '重新生成' : '生成'}</button><a class="btn ghost" href="#/connect">连接说明</a></div></div></section>
  ${u.role !== 'admin' ? `<section class="card"><div class="card-h"><h2>删除账号</h2></div><div class="card-b"><p class="mute">删除账号会撤销所有设备，存档和游玩记录移入回收站（30 天后清除）。</p><div class="actions" style="margin-top:12px"><button class="btn danger" data-act="del-me">删除我的账号…</button></div></div></section>` : ''}
  </div>`;
  $('#pw-form').onsubmit = async e => {
    e.preventDefault();
    const o = $('#pw-o').value, n = $('#pw-n').value;
    if (n !== $('#pw-n2').value) { toast('两次输入的新密码不一致', 'err'); return; }
    try { await api('auth/password', { method: 'PUT', json: { old: o, new: n } }); toast('密码已修改'); e.target.reset(); } catch (ex) { fail(ex, '修改'); }
  };
}
async function doSaveDisplay() {
  try { S.me = await api('auth/profile', { method: 'PUT', json: { display: $('#ac-d').value } }); $('#user-nm').textContent = S.me.user.display || S.me.user.username; toast('已保存'); } catch (e) { fail(e, '保存'); }
}
async function doDelMe() {
  const v = await modal({ title: '删除账号', ok: '永久删除', danger: true, body: '<p>输入密码确认删除账号。</p><div class="field" style="margin-top:12px"><label for="dm-p">密码</label><input id="dm-p" type="password" autocomplete="current-password"></div>', collect: f => $('#dm-p', f).value });
  if (!v) return;
  try { await api('auth/me', { method: 'DELETE', json: { password: v } }); S.me = null; showAuth('账号已删除'); } catch (e) { fail(e, '删除'); }
}

// ---------- admin ----------
const ADMIN_TABS = [['', '概况'], ['users', '用户'], ['invites', '邀请码'], ['settings', '设置'], ['library', '游戏库'], ['audit', '审计日志']];
const AUDIT_LABEL = { login: '登录', login_fail: '登录失败', register: '注册', migrate: '数据迁移', user_create: '新建用户', user_update: '修改用户', user_delete: '删除用户', settings: '修改设置', invite_create: '新建邀请码', invite_delete: '删除邀请码', library_refresh: '刷新游戏库', library_override: '修改游戏信息', password_change: '修改密码', dav_password: '生成 WebDAV 密码', account_delete_self: '注销账号' };
async function viewAdmin(tok, silent, r) {
  const tab = r && r.sub || '';
  const head = `<div class="page-h"><h1>管理</h1><span class="sub">整个服务器</span></div><div class="toolbar"><div class="seg" role="tablist">${ADMIN_TABS.map(([k, l]) => `<button type="button" role="tab" aria-pressed="${k === tab}" data-href="#/admin${k ? '/' + k : ''}">${esc(l)}</button>`).join('')}</div></div>`;
  $('#main').innerHTML = head + `<div id="ad-body">${sk(4)}</div>`;
  const body = h => { if (!stale(tok)) $('#ad-body').innerHTML = h; };
  try {
    if (tab === '') {
      const o = await api('admin/overview');
      const up = o.now - o.started;
      body(`<div class="kpis">
        <div class="kpi"><div class="stat-l">用户</div><div class="big">${o.users}</div><div class="mute sm">${o.admins} 管理员 · ${o.disabled} 停用</div></div>
        <div class="kpi"><div class="stat-l">7 天活跃</div><div class="big">${o.active_7d}</div></div>
        <div class="kpi"><div class="stat-l">设备</div><div class="big">${o.devices}</div></div>
        <div class="kpi"><div class="stat-l">存储</div><div class="big">${fmtB(o.storage)}</div></div>
        <div class="kpi"><div class="stat-l">网页会话</div><div class="big">${o.sessions}</div></div>
        <div class="kpi"><div class="stat-l">7 天游玩</div><div class="big">${esc(dur(o.play_7d))}</div></div></div>
        <div class="grid two"><section class="card"><div class="card-h"><h2>服务器</h2></div><div class="card-b"><dl class="kv"><dt>版本</dt><dd>${esc(o.version)}</dd><dt>已运行</dt><dd>${esc(dur(up))}</dd><dt>数据目录</dt><dd><code>${esc(o.data_dir)}</code></dd>
          <dt>公开地址</dt><dd>${o.public_url ? `<code>${esc(o.public_url)}</code>` : '<span class="mute">未设置（SAVESYNC_PUBLIC_URL）</span>'}</dd><dt>注册</dt><dd>${esc({ open: '开放', invite: '仅邀请', closed: '关闭' }[o.settings.registration])}</dd>
          <dt>保留版本</dt><dd>${o.keep}</dd><dt>单存档上限</dt><dd>${fmtB(o.max_bytes)}</dd></dl></div></section>
        <section class="card"><div class="card-h"><h2>游戏库刮削</h2><div class="act"><a class="btn ghost" href="#/admin/library">详情</a></div></div><div class="card-b">${libStatus(o.library)}</div></section></div>`);
    } else if (tab === 'users') {
      const { users } = await api('admin/users');
      S.adUsers = users;
      body(`<div class="toolbar"><span class="grow mute">${users.length} 个用户</span><button class="btn primary" data-act="ad-new-user">新建用户</button></div>
      <section class="card" id="list-card"><table class="tbl"><thead><tr><th>用户</th><th>角色</th><th>存储</th><th>设备</th><th>30 天游玩</th><th>最近登录</th><th></th></tr></thead><tbody>
      ${users.map(u => `<tr class="row"><td class="t" data-l="">${esc(u.display)} <span class="mute sm">@${esc(u.username)}</span>${u.disabled ? ' <span class="badge danger">已停用</span>' : ''}</td>
        <td data-l="角色"><span class="v">${u.role === 'admin' ? '<span class="badge acc">管理员</span>' : '用户'}</span></td>
        <td data-l="存储"><span class="v">${fmtB(u.usage || 0)}${u.quota_bytes ? ' / ' + fmtB(u.quota_bytes) : ''}</span></td>
        <td data-l="设备"><span class="v">${u.devices || 0}${u.device_last_seen ? ` · ${tm(u.device_last_seen)}` : ''}</span></td>
        <td data-l="30 天游玩"><span class="v">${esc(dur(u.play_30d || 0))}</span></td>
        <td data-l="最近登录"><span class="v">${tm(u.last_login)}</span></td>
        <td data-l=""><div class="actions"><button class="btn" data-act="ad-edit-user" data-id="${esc(u.id)}">编辑</button><button class="btn danger" data-act="ad-del-user" data-id="${esc(u.id)}"${S.me.user.id === u.id ? ' disabled title="不能删除自己"' : ''}>删除</button></div></td></tr>`).join('')}</tbody></table></section>`);
    } else if (tab === 'invites') {
      const { invites } = await api('admin/invites');
      body(`<div class="toolbar"><span class="grow mute">邀请码用于「仅邀请」注册模式（在「设置」里切换）。</span><button class="btn primary" data-act="ad-new-invite">新建邀请码</button></div>
      <section class="card">${invites.length ? `<ul class="list" style="padding:0 var(--s4)">${invites.map(i => `<li><div class="grow"><code id="inv-${esc(i.code)}" style="font-size:15px">${esc(i.code)}</code><div class="mute sm">剩余 ${i.uses_left} 次 · ${esc(new Date(i.expires * 1000).toLocaleDateString('zh-CN'))} 过期${i.note ? ' · ' + esc(i.note) : ''}</div></div>
        <button class="btn" data-act="copy-text" data-src="inv-${esc(i.code)}">复制</button><button class="btn danger" data-act="ad-del-invite" data-c="${esc(i.code)}">删除</button></li>`).join('')}</ul>` : empty('没有有效的邀请码')}</section>`);
    } else if (tab === 'settings') {
      const s = await api('admin/settings');
      body(`<section class="card"><form class="card-b" id="set-form" style="max-width:560px">
        <div class="field"><label for="se-n">站点名称</label><input id="se-n" maxlength="40" value="${esc(s.site_name)}"></div>
        <div class="field"><label for="se-r">注册</label>${sel('se-r', '注册', [['closed', '关闭（只有管理员能创建用户）'], ['invite', '仅邀请（需要邀请码）'], ['open', '开放注册']], s.registration)}</div>
        <div class="field"><label for="se-q">每个账号的默认存储配额（MB，0 = 不限）</label><input id="se-q" type="number" min="0" value="${s.default_quota_mb}"></div>
        <div class="field"><label for="se-d">每个账号的默认设备数上限（0 = 不限）</label><input id="se-d" type="number" min="0" value="${s.default_max_devices}"></div>
        <div class="field"><label for="se-t">titledb 区域（按优先级，逗号分隔；off = 关闭刮削；留空 = 环境变量 <code>${esc(s.titledb_env)}</code>）</label><input id="se-t" value="${esc(s.titledb || '')}" placeholder="CN.zh,HK.zh,US.en"></div>
        <button class="btn primary" type="submit">保存设置</button></form></section>`);
      $('#set-form').onsubmit = async e => {
        e.preventDefault();
        try { await api('admin/settings', { method: 'PUT', json: { site_name: $('#se-n').value, registration: $('#se-r').value, default_quota_mb: +$('#se-q').value || 0, default_max_devices: +$('#se-d').value || 0, titledb: $('#se-t').value } }); toast('设置已保存'); } catch (ex) { fail(ex, '保存'); }
      };
    } else if (tab === 'library') {
      const l = await api('admin/library');
      S.adLib = l;
      body(`<section class="card"><div class="card-h"><h2>titledb</h2><div class="act"><button class="btn primary" data-act="ad-lib-refresh">立即刷新</button></div></div><div class="card-b">${libStatus(l.status)}<p class="mute sm" style="margin-top:8px">区域：${esc(l.regions.join(' → ') || '已关闭')}。每天自动下载更新；出现新游戏时会重新匹配。</p></div></section>
      <section class="card"><div class="card-h"><h2>游戏（${l.titles.length}）</h2></div><table class="tbl"><thead><tr><th>游戏</th><th>来源</th><th></th></tr></thead><tbody>
      ${l.titles.map(t => `<tr class="row"><td class="t" data-l="">${esc(t.name)} <span class="mute sm"><code>${esc(t.title.toUpperCase())}</code></span></td><td data-l="来源"><span class="v">${[t.scraped ? 'titledb' : '', t.console_name ? '主机' : '', t.has_icon ? '图标' : '', t.override ? '<b>手动</b>' : ''].filter(Boolean).join(' · ') || '<span class="mute">无</span>'}</span></td>
        <td data-l=""><button class="btn" data-act="ad-lib-edit" data-t="${esc(t.title)}">修改</button></td></tr>`).join('')}</tbody></table></section>`);
    } else if (tab === 'audit') {
      const a = await api('admin/audit?limit=300');
      body(`<section class="card">${a.length ? `<ul class="list act-list" style="padding:0 var(--s4)">${a.map(e => `<li><span class="ic ${/fail/.test(e.kind) ? 'bad' : ''}" aria-hidden="true">${esc((AUDIT_LABEL[e.kind] || e.kind).slice(0, 1))}</span><div class="grow"><div>${esc(AUDIT_LABEL[e.kind] || e.kind)} · <b>${esc(e.device)}</b></div><div class="mute sm">${esc(e.detail)}</div></div><span class="mute sm nowrap">${tm(e.at)}</span></li>`).join('')}</ul>` : empty('还没有记录')}</section>`);
    }
  } catch (e) { body(errBox(e)); }
}
function libStatus(s) {
  const st = { idle: '未运行', running: '正在刷新…', ok: '正常', error: '出错' }[s.state] || s.state;
  return `<dl class="kv"><dt>状态</dt><dd><span class="badge ${s.state === 'ok' ? 'ok' : s.state === 'error' ? 'danger' : ''}">${esc(st)}</span></dd><dt>已匹配</dt><dd>${s.matched} 款</dd>${s.finished ? `<dt>上次完成</dt><dd>${tm(s.finished)}</dd>` : ''}${s.error ? `<dt>错误</dt><dd class="mute sm">${esc(s.error)}</dd>` : ''}</dl>`;
}
async function doAdUser(id) {
  const u = id ? S.adUsers.find(x => x.id === id) : null;
  const v = await modal({ title: u ? `编辑「${u.username}」` : '新建用户', ok: u ? '保存' : '创建', danger: false,
    body: `${u ? '' : '<div class="field"><label for="au-un">用户名</label><input id="au-un" autocapitalize="none" autocomplete="off"></div>'}
      ${u ? `<div class="field"><label for="au-dn">显示名称</label><input id="au-dn" maxlength="40" value="${esc(u.display)}"></div>` : ''}
      <div class="field"><label for="au-pw">${u ? '重置密码（留空不改）' : '密码（至少 8 位）'}</label><input id="au-pw" type="text" autocomplete="off"></div>
      <div class="field"><label for="au-ro">角色</label>${sel('au-ro', '角色', [['user', '用户'], ['admin', '管理员']], u ? u.role : 'user')}</div>
      <div class="field"><label for="au-q">存储配额 MB（0 = 用默认值）</label><input id="au-q" type="number" min="0" value="${u ? u.quota_mb : 0}"></div>
      ${u ? `<div class="field"><label for="au-md">设备数上限（0 = 用默认值）</label><input id="au-md" type="number" min="0" value="${u.max_devices}"></div>
      <label class="check"><input type="checkbox" id="au-dis"${u.disabled ? ' checked' : ''}>停用账号（所有设备和登录立即失效）</label>` : ''}`,
    collect: f => ({ username: ($('#au-un', f) || {}).value, display: ($('#au-dn', f) || {}).value, password: $('#au-pw', f).value, role: $('#au-ro', f).value, quota_mb: +$('#au-q', f).value || 0, max_devices: +(($('#au-md', f) || {}).value || 0), disabled: !!($('#au-dis', f) || {}).checked }) });
  if (!v) return;
  try {
    if (u) {
      const j = { display: v.display, role: v.role, quota_mb: v.quota_mb, max_devices: v.max_devices, disabled: v.disabled };
      if (v.password) j.password = v.password;
      await api('admin/users/' + enc(u.id), { method: 'PUT', json: j });
    } else await api('admin/users', { method: 'POST', json: { username: v.username, password: v.password, role: v.role, quota_mb: v.quota_mb } });
    toast('已保存'); route();
  } catch (e) { fail(e, '保存'); }
}
async function doAdDelUser(id) {
  const u = S.adUsers.find(x => x.id === id);
  if (!await confirmDlg({ title: `删除用户「${u.username}」`, text: '账号会被删除，所有设备失效；存档和游玩记录移入服务器回收站，30 天后清除。', ok: '删除', typed: u.username })) return;
  try { await api('admin/users/' + enc(id), { method: 'DELETE', json: { confirm: u.username } }); toast('已删除'); route(); } catch (e) { fail(e, '删除'); }
}
async function doAdNewInvite() {
  const v = await modal({ title: '新建邀请码', ok: '创建', danger: false, body: `<div class="field"><label for="iv-u">可用次数</label><input id="iv-u" type="number" min="1" max="1000" value="1"></div>
    <div class="field"><label for="iv-d">有效天数</label><input id="iv-d" type="number" min="1" max="365" value="7"></div><div class="field"><label for="iv-n">备注</label><input id="iv-n" maxlength="100"></div>`,
    collect: f => ({ uses: +$('#iv-u', f).value || 1, days: +$('#iv-d', f).value || 7, note: $('#iv-n', f).value }) });
  if (!v) return;
  try { const i = await api('admin/invites', { method: 'POST', json: v }); await copyText(i.code); route(); } catch (e) { fail(e, '创建'); }
}
async function doAdLibEdit(t) {
  const x = S.adLib.titles.find(y => y.title === t);
  const v = await modal({ title: '修改游戏信息', ok: '保存', danger: false, body: `<p class="mute sm">手动填写的信息优先于 titledb 和主机上报；全部留空 = 恢复自动。</p>
    <div class="field" style="margin-top:12px"><label for="le-n">名称</label><input id="le-n" value="${esc(x.override ? x.name : '')}" placeholder="${esc(x.name)}"></div>
    <div class="field"><label for="le-p">发行商</label><input id="le-p" value="" placeholder="${esc(x.publisher || '')}"></div>`,
    collect: f => ({ name: $('#le-n', f).value.trim(), publisher: $('#le-p', f).value.trim() }) });
  if (!v) return;
  const j = {}; if (v.name) j.name = v.name; if (v.publisher) j.publisher = v.publisher;
  try { await api('admin/library/' + enc(t), { method: 'PUT', json: j }); toast('已保存'); S.libData = null; route(); } catch (e) { fail(e, '保存'); }
}

// ---------- events ----------
const ACTS = {
  'close-detail': () => closeDetail(),
  reload: () => route(),
  release: el => doRelease(el.dataset.g, el.dataset.t),
  rollback: el => doRollback(el.dataset.g, el.dataset.t, +el.dataset.rev),
  'del-rev': el => doDelRev(el.dataset.g, el.dataset.t, +el.dataset.rev, el.dataset.pinned === '1'),
  pin: el => doPin(el.dataset.g, el.dataset.t, +el.dataset.rev, el.dataset.pinned === '1'),
  note: el => doNote(el.dataset.g, el.dataset.t, +el.dataset.rev),
  compare: el => doCompare(el.dataset.g, el.dataset.t, +el.dataset.rev),
  'dl-dmsync': el => doDmsync(el.dataset.g, el.dataset.t, el.dataset.rev),
  upload: () => $('#up-file').click(),
  copy: () => doCopy(),
  'del-game': () => doDelGame(),
  'new-group': () => doNewGroup(),
  'rename-group': el => doRenameGroup(el.dataset.g),
  'del-group': el => doDelGroup(el.dataset.g),
  move: el => doMove(el.dataset.g, el.dataset.d, el.dataset.u),
  revoke: el => doRevoke(el.dataset.d),
  'del-device': el => doDelDevices([el.dataset.d]),
  'del-selected': () => doDelDevices([...S.sel]),
  'sel-clear': () => { S.sel.clear(); $$('.dsel').forEach(c => { c.checked = false; }); updateSelBar(); },
  'del-member': el => doDelMember(el.dataset.g, el.dataset.d, el.dataset.u),
  'add-switch': () => doAddSwitch(),
  'copy-text': el => copyText($('#' + el.dataset.src).textContent),
  'nx-save': () => doNxSave(),
  logout: () => doLogout(),
  'dl-ini': el => doDlIni(el.dataset.code),
  'dav-pass': () => doDavPass(),
  colls: () => doColls(),
  'coll-toggle': el => doCollToggle(el.dataset.c),
  'coll-new-here': async () => { const c = await doCollNew(S.game ? [S.game.title] : []); if (c && S.game) viewGame(S.nav, S.game.title); },
  'add-session': () => doAddSession(),
  'rename-game': () => doRenameGame(),
  'del-session': el => doDelSession(el),
  'toggle-hidden': async el => { try { await api(`library/${enc(el.dataset.t)}/hidden`, { method: 'PUT', json: { hidden: el.dataset.h !== '1' } }); S.libData = null; viewGame(S.nav, el.dataset.t); } catch (e) { fail(e, '保存'); } },
  'desc-more': el => { const d = $('#g-desc'); d.classList.toggle('open'); el.textContent = d.classList.contains('open') ? '收起' : '展开'; },
  'save-display': () => doSaveDisplay(),
  'more-sessions': el => { $$('li.more-s').forEach(li => { li.hidden = false; }); el.hidden = true; },
  'del-me': () => doDelMe(),
  'ad-new-user': () => doAdUser(null),
  'ad-edit-user': el => doAdUser(el.dataset.id),
  'ad-del-user': el => doAdDelUser(el.dataset.id),
  'ad-new-invite': () => doAdNewInvite(),
  'ad-del-invite': async el => { if (!await confirmDlg({ title: '删除邀请码', text: `删除 ${esc(el.dataset.c)}？`, ok: '删除' })) return; try { await api('admin/invites/' + enc(el.dataset.c), { method: 'DELETE' }); route(); } catch (e) { fail(e, '删除'); } },
  'ad-lib-refresh': async () => { try { await api('admin/library/refresh', { method: 'POST' }); toast('已开始刷新，下载 titledb 可能需要一两分钟'); setTimeout(() => { if (S.page === 'admin') route(); }, 4000); } catch (e) { fail(e, '刷新'); } },
  'ad-lib-edit': el => doAdLibEdit(el.dataset.t),
};
document.addEventListener('click', e => {
  const tEl = e.target.closest('time.rel');
  if (tEl) { const showAbs = tEl.textContent === tEl.dataset.rel; tEl.textContent = showAbs ? tEl.dataset.abs : tEl.dataset.rel; return; }
  $$('details.more[open]').forEach(d => { if (!d.contains(e.target)) d.open = false; });
  const el = e.target.closest('[data-act]');
  if (el && ACTS[el.dataset.act]) {
    const md = el.closest('details.more'); if (md) md.open = false;
    e.preventDefault();
    ACTS[el.dataset.act](el);
    return;
  }
  const segb = e.target.closest('[data-seg]');
  if (segb) { onSeg(segb.dataset.seg, segb.dataset.v); return; }
  const hb = e.target.closest('button[data-href]');
  if (hb) { location.hash = hb.dataset.href; return; }
  if (e.target.id === 'scrim') { closeDetail(); return; }
  const row = e.target.closest('tr.row[data-href]');
  if (row && !e.target.closest('a, button')) location.hash = row.dataset.href;
});
document.addEventListener('change', e => {
  if (e.target.classList && e.target.classList.contains('dsel')) { if (e.target.checked) S.sel.add(e.target.dataset.d); else S.sel.delete(e.target.dataset.d); updateSelBar(); return; }
  if (e.target.id === 'up-file') { const f = e.target.files[0]; e.target.value = ''; doUpload(f); return; }
  const id = e.target.id;
  if (id === 'lib-sort') { S.lf.sort = e.target.value; setPref('libSort', S.lf.sort); drawLibrary(); }
  else if (id === 'lib-by') { S.lf.by = e.target.value; setPref('libBy', S.lf.by); drawLibrary(); }
  else if (id === 'lib-hidden') { S.lf.hidden = e.target.checked; drawLibrary(); }
  else if (id === 'st-split') { S.sf.split = e.target.value; setPref('stSplit', S.sf.split); viewStats(++S.nav); }
  else if (['st-group', 'st-device', 'st-member', 'st-coll'].includes(id)) { S.sf[{ 'st-group': 'group', 'st-device': 'device', 'st-member': 'member', 'st-coll': 'collection' }[id]] = e.target.value; viewStats(++S.nav); }
});
document.addEventListener('input', e => { if (e.target.id === 'lib-q') { S.lf.q = e.target.value; drawLibrary(); } });
function onSeg(name, v) {
  if (name === 'auth') { S.authMode = v; showAuth(); }
  else if (name === 'range') { S.sf.range = v; S.sf.bucket = ''; setPref('stRange', v); viewStats(++S.nav); }
  else if (name === 'bucket') { S.sf.bucket = v; viewStats(++S.nav); }
}
document.addEventListener('keydown', e => {
  if (e.key === 'Enter' && e.target.matches('time.rel')) { e.target.click(); return; }
  const d = $('#detail');
  if (d.hidden || document.querySelector('dialog[open]')) return;
  if (e.key === 'Escape') { closeDetail(); return; }
  if (e.key === 'Tab') {
    const f = $$('a[href], button:not(:disabled), input:not([hidden]), select, summary, [tabindex="0"]', d).filter(x => x.offsetParent !== null);
    if (!f.length) return;
    const first = f[0], last = f[f.length - 1];
    if (!d.contains(document.activeElement)) { first.focus(); e.preventDefault(); }
    else if (e.shiftKey && document.activeElement === first) { last.focus(); e.preventDefault(); }
    else if (!e.shiftKey && document.activeElement === last) { first.focus(); e.preventDefault(); }
  }
});

// auto refresh: overview and the open game, every 30 s while visible
setInterval(() => {
  if (!S.me || document.hidden || document.querySelector('dialog[open]') || $('details.more[open]')) return;
  if (S.page === 'overview') viewOverview(S.nav, true);
  else if (S.page === 'saves') { loadSaves().then(() => { fillFilterSelects(); drawSaves(); }).catch(() => {}); if (cur()) reloadDetail(); }
}, 30000);

$('#host').textContent = location.host;
(async () => {
  try { S.me = await api('auth/me'); enterApp(); } catch (e) { if (e.status === 401) showAuth(); else { showAuth('连接不上服务器：' + e.message); } }
})();
