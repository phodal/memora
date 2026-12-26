'use strict';
if (window.memoraDesktop) document.documentElement.classList.add('desktop');
const $ = (id) => document.getElementById(id);
const esc = (v) =>
  String(v ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c],
  );
const icons = {
  settings:'M3 6h9m4 0h5M3 12h3m4 0h11M3 18h10m4 0h4M12 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0M6 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0M13 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0',
 clock:'M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0M12 6v6l4 2',
 book:'M12 6C9 4 6 4 2 5v14c4-1 7-1 10 1 3-2 6-2 10-1V5c-4-1-7-1-10 1v14',

  up: 'M12 20V4m-7 7 7-7 7 7',
  down: 'M5 9l7 7 7-7',
  panel: 'M3 4h18v16H3zM15 4v16',
  full: 'M4 10V4h6m4 0h6v6m0 4v6h-6m-4 0H4v-6',
  stop: 'M6 6h12v12H6z',
  inbox: 'M4 5h16l2 10v5H2v-5z M2 14h6l2 3h4l2-3h6',
  flask: 'M9 3h6M10 3v7L4 19q-1 2 2 2h12q3 0 2-2l-6-9V3M7 15h10',
  folder: 'M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z',
  refresh: 'M21 10A9 9 0 1 0 19 18M21 4v6h-6',
  moon: 'M20 15A9 9 0 0 1 9 4a9 9 0 1 0 11 11Z',
  sun: 'M17 12a5 5 0 1 1-10 0 5 5 0 0 1 10 0M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5L19 19M19 5l-1.5 1.5M6.5 17.5L5 19',
  filter: 'M3 7h3M10 7h11M3 17h11M18 17h3M10 7a2 2 0 1 1-4 0 2 2 0 0 1 4 0M18 17a2 2 0 1 1-4 0 2 2 0 0 1 4 0',
  search: 'M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M16 16l5 5',
  lock: 'M7 10V7a5 5 0 0 1 10 0v3M5 10h14v11H5zM12 14v3',
  play: 'M6 4l14 8-14 8z',
  check: 'M4 12l5 5L20 6',
  x: 'M6 6l12 12M6 18 18 6',
  star: 'M12 3q0 9 9 9-9 0-9 9 0-9-9-9 9 0 9-9ZM19 2v5M16.5 4.5h5',
  left: 'M15 6l-6 6 6 6',
  right: 'M9 6l6 6-6 6',
  copy: 'M8 8h12v13H8zM16 5V3H4v14h1',
  agent: 'M5 8h14l2 3v7H3v-7zM9 12v2M15 12v2M12 5v3',
  codex: 'M7 9l3 3-3 3M13 15h4M2 5h20v14H2z',
  cursor: 'M3 7l9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5M12 12v10M3 7l9 15 9-15',
  claude: 'M12 2v20M2 12h20M5 5l14 14M5 19L19 5M8 3l8 18M3 8l18 8M3 16l18-8M8 21l8-18',
  qoder: 'M19 18a9 9 0 1 0-6 3M13 13l8 8',
  opencode: 'M4 3h16v18H4zM9 8h6v8H9z',
  pi: 'M3 7h18M8 7l-2 12M16 7v10q0 2 3 2',
  project: 'M4 4h16v16H4zM8 8h8M8 12h8M8 16h4',
};
function icon(k) {
  return `<svg class="icon" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="${icons[k] || icons.agent}"/></svg>`;
}
document.querySelectorAll('[data-icon]').forEach((i) => (i.outerHTML = icon(i.dataset.icon)));
const kinds = {
  preference: '用户偏好',
  constraint: '项目约束',
  decision: '技术决策',
  procedural: '操作方法',
  semantic: '知识事实',
  episodic: '会话经历',
  closed_negative: '已否决方案',
};
const states = {
  pending: '待审核',
  active: '已采纳',
  source: '原始资料',
  rejected: '已拒绝',
  revoked: '已撤回',
  superseded: '已替代',
  expired: '已过期',
  stale: '来源失效',
};
const agents = {
  codex: 'Codex',
  claude: 'Claude Code',
  cursor: 'Cursor',
  opencode: 'OpenCode',
  qoder: 'Qoder',
  pi: 'Pi',
  project: '项目规则',
  local: '本地',
};
const actor = (a) => esc(Object.hasOwn(agents, a) ? agents[a] : a);
const roles = {
  user: '用户',
  assistant: '助手',
  document: '文档',
  author: '作者',
};
const opts = (obj) =>
  Object.entries(obj)
    .map(([k, v]) => `<option value="${esc(k)}">${esc(v)}</option>`)
    .join('');
const agentIcon = (a) =>
  `<span class="agent ${Object.hasOwn(agents, a) ? a : ''}">${icon(Object.hasOwn(agents, a) ? a : 'agent')}</span>`;
const badge = (state) => `<span class="badge ${state}"><i class="dot"></i>${states[state]}</span>`;
const empty = (symbol, title, hint) => `<div class="empty">${icon(symbol)}<h2>${title}</h2>${hint}</div>`;
const fmt = (n) => n.toLocaleString('en-US');
function time(t, short = false) {
  const date = new Date(/^\d+$/.test(t) ? Number(t) * (t < 1e11 ? 1000 : 1) : t);
  if (isNaN(date)) return '—';
  return date.toLocaleString(
    'zh-CN',
    short
      ? { month: 'short', day: 'numeric' }
      : {
          month: 'short',
          day: 'numeric',
          hour: '2-digit',
          minute: '2-digit',
          hour12: false,
        },
  );
}
// An optical thread drawing, rendered locally. The body is never sent to an image service.
function orbit(seed) {
  const n = seed % 5;
  let lines = '';
  for (let i = 0; i < 60; i++) {
    const t = i / 59,
      a = i * 2.7 + n * 18;
    lines += `<ellipse rx="${85 + 18 * Math.sin(t * 6.28)}" ry="${28 + 16 * Math.cos(t * 6.28)}" transform="translate(${260 + 22 * Math.cos(t * 6.28)} ${88 + 19 * Math.sin(t * 6.28)}) rotate(${a})"/>`;
  }
  return `<svg class="orbit" viewBox="50 0 350 180" preserveAspectRatio="xMaxYMid meet" aria-hidden="true"><defs><linearGradient id="prism${seed}" gradientUnits="userSpaceOnUse" x1="-80" y1="-40" x2="94" y2="36"><stop stop-color="#009997"/><stop offset=".35" stop-color="#00cacf"/><stop offset=".65" stop-color="#6596ef"/><stop offset="1" stop-color="#945eea"/></linearGradient></defs><g fill="none" stroke="url(#prism${seed})" stroke-width="1.24" opacity=".74" transform="translate(50 17) scale(.80)">${lines}</g></svg>`;
}
const [incoming, requested] = location.hash.slice(1).split('@');
const key = incoming || sessionStorage.getItem('session');
let projectId = Number(incoming ? requested : (sessionStorage.getItem('scope') ?? undefined));
if (key) {
  sessionStorage.setItem('session', key);
  history.replaceState(null, '', '/');
}
async function api(op, data = {}, scope = projectId) {
  const send = async (timeoutMs) => {
    const r = await fetch('/api', {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        'X-Memora': key || '',
        ...(Number.isInteger(scope) ? { 'X-Memora-Project': String(scope) } : {}),
      },
      body: JSON.stringify({ op, ...data }),
      ...(timeoutMs ? { signal: AbortSignal.timeout(timeoutMs) } : {}),
    });
    if (r.status === 403) throw Error('请使用当前 Memora 窗口提供的本地链接重新打开。');
    const result = await r.json();
    if (!r.ok)
      throw Error(result.error === 'no searchable words' ? '请输入文字或数字作为关键词。' : result.error);
    return result;
  };
  // Startup reads should finish quickly. A lost loopback response otherwise
  // leaves the project card empty until the page is reloaded.
  const retry = ['brief', 'timeline', 'projects', 'progress', 'model_status', 'code_status'].includes(op);
  if (!retry) return send();
  try {
    return await send(4000);
  } catch (e) {
    if (e.name !== 'TimeoutError' && e.name !== 'AbortError') throw e;
    return send(4000);
  }
}
let toastTimer;
function toast(text) {
  clearTimeout(toastTimer);
  $('toast').textContent = text;
  $('toast').hidden = false;
  toastTimer = setTimeout(() => ($('toast').hidden = true), 3500);
}
function showError(e) {
  toast(e.message || '无法读取本地数据');
}
function theme(value) {
  document.documentElement.dataset.theme = value;
  if (window.memoraDesktop) window.ipc.postMessage(value);
  $('theme').innerHTML = icon(value === 'dark' ? 'sun' : 'moon');
}
theme(
  localStorage.getItem('appearance') ||
    (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'),
);
$('theme').onclick = () => {
  const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
  theme(next);
  localStorage.setItem('appearance', next);
};
let state = 'source',
  offset = 0,
  items = [],
  total = 0,
  selected = null,
  occurrence = null,
  loading = 0,
  detailSeq = 0;
const picked = new Map();
let multiple = false;
function selection() {
  $('selection').hidden = !multiple;
  $('multiple').setAttribute('aria-pressed', multiple);
  $('multiple').textContent = multiple ? '取消' : '多选';
  $('combine').textContent = '合并提炼 · ' + picked.size;
  $('combine').disabled = !picked.size;
}
$('multiple').onclick = () => {
  multiple = !multiple;
  picked.clear();
  selection();
  load(selected, true).catch(showError);
};
$('clearSelection').onclick = () => {
  picked.clear();
  selection();
  queue.querySelectorAll('input').forEach((b) => (b.checked = false));
};
$('combine').onclick = () => confirmAction('distill', picked.values().next().value, [...picked.values()]);
const queue = $('queue'),
  detail = $('detail');
$('kind').innerHTML = '<option value="">全部类型</option>' + opts(kinds);
$('reviewState').innerHTML =
  '<option disabled value="_">更多状态</option>' +
  opts({
    '': '全部状态',
    ...Object.fromEntries(Object.entries(states).slice(3)),
  });
$('filters').onclick = () => {
  $('filterBar').hidden = !$('filterBar').hidden;
  $('filters').setAttribute('aria-expanded', !$('filterBar').hidden);
};
function row(m) {
  if (m.occurrence) {
    return `<div class="choice"><button class="row" aria-current="${m.occurrence === occurrence}" data-id="${m.id}" data-occurrence="${m.occurrence}">
      <span class="rowtop"><span class="meta">${agentIcon(m.agent)}<strong>${actor(m.agent)}</strong> · ${roles[m.role]}</span>
      <time>${m.event_time ? time(m.event_time) : '#' + m.id}</time></span>
      <span class="snippet">${esc(m.content)}</span>
      <small class="sessionName">${esc(m.session)}</small></button></div>`;
  }
  const a = m.agents[0] || 'local';
  const checkable = multiple && m.imported && ['source', 'pending', 'active'].includes(m.state);
  return `<div class="choice">${checkable ? `<input aria-label="选择记忆 #${m.id}" type="checkbox" value="${m.id}" ${picked.has(m.id) ? 'checked' : ''}>` : ''}<button class="row" aria-current="${m.id === selected}" data-id="${m.id}">
   <span class="rowtop"><span class="meta">${agentIcon(a)}<strong>${m.summary ? '提炼摘要' : actor(a)}</strong><span class="tag ${m.kind}">${kinds[m.kind]}</span></span>
    ${state ? `<time title="${m.event_time ? '来源时间' : '收录时间'}">${time(m.event_time || m.observed_at, true)}</time>` : badge(m.state)}</span>
   <span class="snippet">${esc(m.content)}</span></button></div>`;
}
async function load(preferred, keep = false) {
  const seq = ++loading;
  detailSeq++;
  const sessions = state === 'sessions';
  $('multiple').hidden = sessions;
  $('search').placeholder = sessions ? '搜索历史会话…' : '搜索记忆…';
  $('search').setAttribute('aria-label', sessions ? '搜索历史会话' : '搜索记忆');
  const data = await api(sessions ? 'sessions' : 'inbox', {
    ...(sessions ? {} : { state: state || null }),
    offset,
    search: $('search').value,
    kind: $('kind').value || null,
    agent: $('source').value || null,
  });
  if (seq !== loading) return;
  if (!data.items.length && offset > 0) {
    offset = Math.max(0, offset - 40);
    return load();
  }

  const old = $('source').value;
  $('source').innerHTML =
    '<option value="">全部来源</option>' +
    data.agents.map(([a, , n]) => `<option value="${esc(a)}">${actor(a)} · ${fmt(n)}</option>`).join('');
  $('source').value = old;
  items = data.items;
  total = data.total;
  $('total').textContent = [fmt(total), data.metric].filter(Boolean).join(' · ');
  $('states')
    .querySelectorAll('button')
    .forEach((b) => b.setAttribute('aria-pressed', b.dataset.state === state));
  const other = !['source', 'pending', 'active', 'sessions'].includes(state);
  $('reviewState').setAttribute('aria-pressed', other);
  $('reviewState').value = other ? state : '_';
  const pos = queue.scrollTop;
  queue.innerHTML = items.length
    ? items.map(row).join('')
    : emptyQueue();
  queue.scrollTop = keep ? pos : 0;
  $('pager').innerHTML = `${total ? offset + 1 : 0}–${offset + items.length} / ${fmt(total)}
 <button aria-label="上一页" ${offset === 0 ? 'disabled' : ''}>${icon('left')}</button>
 <button aria-label="下一页" ${offset + items.length >= total ? 'disabled' : ''}>${icon('right')}</button>`;
  $('pager')
    .querySelectorAll('button')
    .forEach(
      (b, i) =>
        (b.onclick = () => {
          offset += i ? 40 : -40;
          load().catch(showError);
        }),
    );
  const first = items.find(m => m.id === preferred && (!sessions || m.occurrence === occurrence)) || items[0];
  if (first) return openDetail(first.id, false, first.occurrence);
  selected = null;
  detailSeq++;
  detail.innerHTML = empty('book', '记忆详情', '选择一条记录，查看来源与审核历史。');
  $('inbox').classList.remove('reading');
}
function resetFilters() {
  clearTimeout(debounce);
  offset = 0;
  $('kind').value = $('source').value = $('search').value = '';
}
function openRecords(next = '') {
  resetFilters();
  $('inbox').classList.remove('reading');
  switchPage(false);
  filter(next);
}
function emptyQueue() {
  const filtered = $('search').value.trim() || $('kind').value || $('source').value;
  if (state === 'sessions')
    return empty('search', filtered ? '没有匹配的会话消息' : '尚未导入会话', filtered ? '试试其他关键词或清除来源筛选。' : '导入项目记录后，可在这里搜索用户与助手的对话。');
  if (filtered)
    return empty('search', '没有匹配的记忆', '试试其他关键词，或清除搜索和筛选。<button id="clearFilters" class="secondary">清除筛选</button>');
  if (state)
    return empty('inbox', '暂无' + states[state] + '的记忆', '<button id="allRecords" class="secondary">查看全部记录</button>');
  return empty('folder', '暂无记录', '在项目记忆中导入项目规则和会话。<button id="goBrief" class="secondary">前往项目记忆</button>');
}
function filter(next) {
  if (next === 'sessions' && multiple) {
    multiple = false;
    picked.clear();
    selection();
  }
  state = next;
  offset = 0;
  load().catch(showError);
}
$('states')
  .querySelectorAll('button')
  .forEach((b) => (b.onclick = () => filter(b.dataset.state)));
$('reviewState').onchange = (e) => filter(e.target.value);
for (const id of ['source', 'kind']) $(id).onchange = () => filter(state);
let debounce;
$('search').oninput = () => {
  clearTimeout(debounce);
  debounce = setTimeout(() => filter(state), 230);
};
queue.onchange = (e) => {
  const id = +e.target.value;
  if (e.target.checked)
    picked.set(
      id,
      items.find((m) => m.id === id),
    );
  else picked.delete(id);
  selection();
};
queue.onclick = (e) => {
  if (e.target.id === 'clearFilters') return openRecords(state);
  if (e.target.id === 'allRecords') return openRecords();
  if (e.target.id === 'goBrief') return showBrief();
  const b = e.target.closest('[data-id]');
  if (b) openDetail(+b.dataset.id, true, Number(b.dataset.occurrence) || undefined).catch(showError);
};
function evidence(e) {
  const file = e.path.split('/').pop();
  return `<details><summary>${agentIcon(e.agent)}<span><span class="sourceTitle"><strong>${actor(e.agent)}</strong><span class="id">${roles[e.role] || esc(e.role)} · ${e.live ? '可用' : '已失效'}</span></span>
  <small>${esc(file)} · ${esc(e.position)}</small></span>${icon('right')}</summary>
  <div class="facts">${esc(e.path)}<br>${e.event_time ? '记录时间 ' + time(e.event_time) + '<br>' : ''}BLAKE3 · ${esc(e.hash)}</div></details>`;
}
function sessionView(session) {
  const message = (m, current) => `<div class="sessionMessage ${current ? 'current' : ''}">
    <div class="line"><span>${roles[m.role]} · 第 ${m.number} 条${current ? ' · 当前命中' : ''}</span>
    ${current ? '<span class="id">#' + m.id + '</span>' : `<button class="link" data-turn="${m.occurrence}" data-memory="${m.id}">定位此处</button>`}</div>
    <div class="bodyText">${esc(m.content)}</div></div>`;
  return `<section class="sessionWindow"><h3>会话上下文 · ${actor(session.agent)} · ${session.total} 条</h3>
    <small class="sessionName">${esc(session.session)} · 历史消息，仅供核对</small>
    ${session.messages.map((m, i) => message(m, i === session.matched)).join('')}
    ${session.closing.length ? '<h3>会话末尾</h3>' + session.closing.map(m => message(m, false)).join('') : ''}
    </section>`;
}
async function openDetail(id, focus, turn) {
  const seq = ++detailSeq;
  const d = await api('detail', { id, occurrence: turn });
  if (seq !== detailSeq) return;
  selected = id;
  occurrence = turn;
  queue.querySelectorAll('.row').forEach((b) => b.setAttribute('aria-current', turn ? +b.dataset.occurrence === turn : +b.dataset.id === id));
  if (focus) $('inbox').classList.add('reading');
  const m = d.memory,
    pending = m.state === 'pending',
    active = m.state === 'active',
    summary = d.observations.length > 0;
  const conflict = pending && d.current_topic_owner !== m.replaces;
  const related = [
    ...new Set([...d.observations, ...d.successors, m.replaces, d.current_topic_owner]),
  ].filter((i) => i && i !== m.id);
  const log = {
    proposed: '收录候选',
    active: '采纳记忆',
    rejected: '拒绝候选',
    revoked: '撤回记忆',
    superseded: '被新版本替代',
  };
  const names = d.session ? [d.session.agent] : [...new Set(d.evidence.map((e) => e.agent))];
  detail.innerHTML = `<div class="hero">${orbit(m.id)}
   <div class="meta"><button class="mobile iconBtn" id="back" aria-label="返回列表">${icon('left')}</button>${badge(m.state)}<span class="id">#${id}</span></div>
   <h2>${kinds[m.kind]}</h2>
   <div class="meta">${agentIcon(names[0])}${actor(names[0])}${names.length > 1 ? ` 等 ${names.length} 个来源` : ''} · ${time(m.observed_at)} 收录</div>
 </div>
 <section class="articleBody scroll">
  <div class="line"><h3>${summary ? '提炼摘要' : m.state === 'source' ? '资料原文' : '记忆内容'}</h3><button class="askNote" data-ask="${m.id}">${icon('star')}追问</button><button class="iconBtn" id="copyBody" aria-label="复制记忆" title="复制记忆">${icon('copy')}</button></div>
  ${d.session ? sessionView(d.session) : `<div class="bodyText">${esc(m.content).replace(/\x60([^\x60\n]+)\x60/g, '<code>$1</code>')}</div>`}
  ${m.topic ? `<p>主题 · ${esc(m.topic)}</p>` : ''}
  ${m.valid_until ? `<p>有效期至 ${time(m.valid_until)}</p>` : ''}
  ${conflict ? '<p class="error">当前版本有冲突，请核对关联记忆后再处理。</p>' : ''}
  ${related.length ? `<div>关联记忆 ${related.map((i) => `<button class="link" data-related="${i}">#${i}</button>`).join('')}</div>` : ''}
  <h3>来源追溯 · ${d.evidence.length}</h3>
  <div class="sourceBlock">${d.evidence.map(evidence).join('')}</div>
  <h3>审核记录</h3>
  ${d.audit.map(([at, a, op]) => `<div class="log">${actor(a)} · ${log[op] || esc(op)}<time>${time(at)}</time></div>`).join('')}
 </section>
 <div class="actions">
   ${pending || active ? `<button class="danger push" id="decline">${icon('x')}${pending ? '拒绝' : '撤回'}</button>` : '<span class="push"></span>'}
   ${(m.state === 'source' || pending || active) && !summary && d.evidence.some((e) => e.path !== 'proposal') ? `<button class="secondary" id="distill">${icon('star')}提炼</button>` : ''}
   ${
     m.state === 'source' ? `<button class="primary" id="proposeSource">提议为记忆</button>` :
     pending
       ? `<button class="primary" id="approve" ${conflict ? 'disabled' : ''}>${icon('check')}采纳记忆</button>`
       : `<button class="secondary" id="toLab">${icon('flask')}记忆召回预览</button>`
   }
 </div>`;
  if (d.session) {
    const body = detail.querySelector('.articleBody');
    const hit = detail.querySelector('.sessionMessage.current');
    const top = hit.getBoundingClientRect().top - body.getBoundingClientRect().top;
    if (top > body.clientHeight * 0.6) body.scrollTop = top - body.clientHeight * 0.2;
  }
  $('copyBody').onclick = () => copy(m.content);
  if ($('back')) $('back').onclick = () => $('inbox').classList.remove('reading');
  if ($('proposeSource')) $('proposeSource').onclick = async () => {
    try {
      await api('propose_source', { id: m.id });
      await inspectMemory(m.id);
      toast('已提议，采纳后才能召回');
    } catch (error) { showError(error); }
  };
  if ($('approve')) $('approve').onclick = () => confirmAction('approve', m);
  if ($('decline')) $('decline').onclick = () => confirmAction(pending ? 'reject' : 'revoke', m);
  if ($('distill')) $('distill').onclick = () => confirmAction('distill', m);
  detail.querySelectorAll('[data-turn]').forEach(b => {
    b.onclick = () => openDetail(+b.dataset.memory, true, +b.dataset.turn).catch(showError);
  });
  if ($('toLab')) $('toLab').onclick = () => switchPage(true);
  detail
    .querySelectorAll('[data-related]')
    .forEach((b) => (b.onclick = () => openDetail(+b.dataset.related, true).catch(showError)));
}
async function copy(value) {
  try {
    await navigator.clipboard.writeText(value);
    toast('已复制到剪贴板');
  } catch {
    toast('请选中文字后手动复制');
  }
}
function confirmAction(action, m, inputs = [m]) {
  const dialog = $('dialog'),
    writing = action === 'distill';
  const [title, explain] = {
    approve: ['采纳记忆', '当前项目的 Agent 将能通过 MCP 读取整条正文。请先确认内容适合共享。'],
    reject: ['拒绝候选', '这条记忆将移至已拒绝，不参与召回。相关摘要可能失效。'],
    revoke: ['撤回记忆', '后续召回会排除这条记忆，历史记录将保留。'],
    distill: ['提炼记忆', '写下适用条件与结论。摘要会保留原始来源，需单独审核。'],
  }[action];
  dialog.innerHTML = `<h2>${title} · ${inputs.length > 1 ? inputs.length + ' 条' : '#' + m.id}</h2><p>${explain}</p>
 ${writing ? `<div class="selectedSource">${inputs.map((i) => `<div><b>#${i.id}</b> ${esc(i.content.slice(0, 160))}</div>`).join('')}</div><select aria-label="摘要类型" id="summaryKind">${opts(kinds)}</select><textarea aria-label="提炼摘要" id="summary" placeholder="写一句可复用的经验…" rows="5"></textarea>` : ''}
 <div class="error" role="alert"></div>
 <div class="buttons"><button id="cancel">取消</button><button id="confirm" class="primary">${writing ? '创建待审摘要' : title}</button></div>`;
  dialog.showModal();
  if (writing) {
    $('summaryKind').value = m.kind;
    $('summary').focus();
  }
  $('cancel').onclick = () => dialog.close();
  $('confirm').onclick = async () => {
    $('confirm').disabled = true;
    try {
      const r = writing
        ? await api('distill', {
            ids: inputs.map((i) => i.id),
            kind: $('summaryKind').value,
            content: $('summary').value,
          })
        : await api('review', { id: m.id, action });
      dialog.close();
      const next = items[items.findIndex((i) => i.id === m.id) + 1]?.id;
      if (writing) {
        multiple = false;
        picked.clear();
        selection();
        state = 'pending';
        resetFilters();
      }
      picked.delete(m.id);
      selection();
      if (action === 'approve') {
        await inspectMemory(m.id);
        toast(`#${m.id} · 已采纳，可在上下文中模拟召回`);
        return;
      }
      await load(writing ? r.id : next, !writing);
      if (writing) $('inbox').classList.add('reading');
      toast(writing ? '已生成待审摘要' : `#${m.id} · ${states[r.state]}`);
    } catch (e) {
      if (!dialog.open) return showError(e);
      dialog.querySelector('.error').textContent = e.message;
      $('confirm').disabled = false;
    }
  };
}

let labSeq = 0,
  trial = new Set(),
  lastTask = '',
  labTimer;
function switchPage(lab) {
  $('brief').hidden = true;
  $('briefTab').setAttribute('aria-pressed', false);
  if (window.memoraDesktop) window.ipc.postMessage(lab ? 'lab' : 'inbox');
  if (lab) $('lab').classList.remove('reading');
  $('reviewTab').setAttribute('aria-pressed', !lab);
  $('labTab').setAttribute('aria-pressed', lab);
  $('inbox').hidden = lab;
  $('lab').hidden = !lab;
  document.title = 'Memora · ' + (lab ? '上下文' : '资料库');
  if (lab && $('task').value.trim()) runLab().catch(showError);
}
$('reviewTab').onclick = () => {
  switchPage(false);
  load(selected, true).catch(showError);
};
$('labTab').onclick = () => switchPage(true);
$('sync').onclick = () => {
  if (!$('library').hidden) return refreshLibrary().catch(showError);
  if (!$('brief').hidden) showBrief();
  else if ($('lab').hidden) load(selected, true).catch(showError);
  else if ($('task').value.trim()) runLab().catch(showError);
  else $('task').focus();
};
const sourceNames = { code: '代码', history: '提交', knowledge: '知识', approved_memory: '已采纳记忆' };
const coverageNames = { available: '已选入', no_match: '无匹配', unavailable: '不可用', unverifiable: '无法核验', budget_limited: '预算不足' };
function showTaskPreview(data) {
  $('matchesHeading').innerHTML = '<h3>来源覆盖</h3>';
  $('matches').innerHTML = data.providers.map(p =>
    `<div class="match"><strong>${sourceNames[p.source]}</strong> · ${coverageNames[p.state] || esc(p.state)}
    <div class="meta">入选 ${p.selected} / ${p.candidates} · 预算省略 ${p.budget_omitted}</div></div>`).join('');
  $('result').innerHTML = `<div class="hero"><button class="mobile" id="taskBack">返回</button>
    <h2>任务上下文</h2><div class="meta">${esc(data.intent)} · ${data.used_bytes} / ${data.limit_bytes} B · 词项检索</div></div>
    <section class="articleBody scroll">${data.evidence.map(item => {
      const file = data.code_sources[item.file];
      const title = file ? file.path + ':' + item.lines.join('–') : (sourceNames[item.ref.provider] || item.kind) + ' · ' + item.ref.record;
      const body = typeof item.excerpt === 'string' ? item.excerpt : item.excerpt.content || JSON.stringify(item.excerpt, null, 2);
      return `<details open><summary>${esc(title)}</summary><pre class="preview">${esc(body)}</pre>
        ${item.kind === 'approved_memory' ? `<button data-memory="${Number(item.ref.record)}">查看记忆</button>` : ''}</details>`;
    }).join('') || '<p>没有可交付的片段。请检查来源和预算。</p>'}</section>`;
  $('taskBack').onclick = () => $('lab').classList.remove('reading');
  $('result').querySelectorAll('[data-memory]').forEach(b => b.onclick = () => inspectMemory(+b.dataset.memory).catch(showError));
}
$('labMode').onchange = () => {
  const taskMode = $('labMode').value === 'task';
  ++labSeq;
  trial.clear();
  clearTimeout(labTimer);
  $('taskInputs').hidden = !taskMode;
  $('experiment').querySelector('button').textContent = taskMode ? '预览任务上下文' : '模拟召回';
  $('budget').min = $('slider').min = taskMode ? 1024 : 1;
  if (taskMode && +$('budget').value < 1024) $('budget').value = $('slider').value = 1024;
  labStart();
};
$('taskInputs').onchange = () => { ++labSeq; labStart(); };
function labStart() {
  if ($('labMode').value === 'task') {
    $('matches').innerHTML = $('matchesHeading').innerHTML = '';
    $('result').innerHTML = empty('flask', '任务上下文', '选择输入和预算，查看实际选入的片段。非 Git 项目可单选记忆。预览不会记录送达。');
    return;
  }
  $('result').innerHTML =
    `<div class="hero">${orbit(3)}<span class="badge">${icon('flask')} 记忆召回预览</span><h2>上下文预览</h2><div class="meta">与 MCP 共用召回规则</div></div>` +
    empty(
      'flask',
      '哪些记忆会被带入任务？',
      '输入任务或关键词，查看已采纳的内容。也可以勾选待审记忆进行试算，不会改变审核状态。',
    );
  $('matchesHeading').innerHTML = '<h3>检索结果</h3>';
  $('matches').innerHTML = '';
}
labStart();
async function runLab() {
  const seq = ++labSeq;
  const task = $('task').value.trim(),
    budget = Number($('budget').value);
  if (!task) {
    labStart();
    return;
  }
  if (!$('budget').checkValidity()) return;
  if (task !== lastTask) {
    trial.clear();
    lastTask = task;
  }
  if ($('labMode').value === 'task') {
    const sources = [...$('taskInputs').querySelectorAll('input:checked')].map(el => el.value);
    if (!sources.length) throw Error('请至少选择一种输入');
    labStart();
    const result = await api('task_preview', { task, budget, sources, intent: $('taskIntent').value });
    if (seq === labSeq) showTaskPreview(result);
    return;
  }
  const r = await api('lab', { task, budget, trial: [...trial] });
  if (seq !== labSeq) return;
  trial = new Set(r.results.filter((m) => m.state === 'pending' && trial.has(m.id)).map((m) => m.id));
  const preview = trial.size > 0;
  const output = preview ? r.preview : r.actual;
  $('matchesHeading').innerHTML =
    `<h3>${esc(r.metric)} · ${r.results.length}</h3>${preview ? '<button class="link" id="clearTrial">清除试算</button>' : '<span>待审核可试算</span>'}`;
  if (preview)
    $('clearTrial').onclick = () => {
      trial.clear();
      runLab().catch(showError);
    };
  const pos = $('matches').scrollTop;
  $('matches').innerHTML =
    r.results
      .map((m) => {
        const signals = r.trace.find(c => c.id === m.id)?.signals;
        const why = signals?.lexical_rank ? ' · 全文 #' + signals.lexical_rank
          : signals?.overlap ? ' · ' + signals.overlap + ' 个词项' : '';
        const status = output.selected.includes(m.id)
          ? r.actual.selected.includes(m.id)
            ? '已选入'
            : '试算选入'
          : output.over_budget.includes(m.id)
            ? '超出预算'
            : m.state === 'active'
              ? '排名限制'
              : states[m.state];
        return `<div class="match"><div class="matchHead">
     <button class="link" data-inspect="${m.id}">#${m.id} · ${kinds[m.kind]}</button>
     <span>${status}</span>
     ${m.state === 'pending' ? `<label><input type="checkbox" value="${m.id}" ${trial.has(m.id) ? 'checked' : ''}>试算</label>` : ''}
   </div><p class="snippet">${esc(m.content)}</p><div class="matchMeta">${esc(r.agents[m.id]?.map((a) => (Object.hasOwn(agents, a) ? agents[a] : a)).join(' · '))} · ${fmt(r.cost[m.id])} B${why}${r.relevance?.[m.id] != null ? (r.relevance[m.id] < 0 ? " · 弱匹配" : " · 本机精选") : r.similarity[m.id] != null ? " · 余弦 " + r.similarity[m.id].toFixed(3) : ""}</div></div>`;
      })
      .join('') || empty('search', '没有匹配项', '试试更短的关键词，多个关键词用空格分开。');
  $('matches').scrollTop = pos;
  const meterCount = Math.ceil((output.bytes / budget) * 48);
  $('result').innerHTML = `<div class="hero">${orbit(10)}
   <div class="meta"><button class="mobile iconBtn" id="returnMatches" aria-label="返回匹配列表">${icon('left')}</button><span class="badge ${preview ? 'pending' : 'active'}">${preview ? '假设采纳 · 仅本次预览' : '当前 MCP 结果'}</span></div>
   <h2>上下文预览</h2>
   <div class="meta">选入 ${output.selected.length} 条 · 超出预算 ${output.over_budget.length} 条</div></div>
   <section class="articleBody scroll">
   <div class="line"><h3>预算使用</h3><span class="id">${fmt(output.bytes)} / ${fmt(budget)} B</span></div>
   <div class="meter" aria-hidden="true">${Array.from({ length: 48 }, (_, i) => `<span class="${i < meterCount ? 'used' : ''}"></span>`).join('')}</div>
   <div class="line"><h3>${preview ? '模拟注入文本' : '实际注入文本'}</h3><button class="iconBtn" id="copyResult" aria-label="复制注入文本" ${output.text ? '' : 'disabled'}>${icon('copy')}</button></div>
   ${output.text ? `<pre class="preview">${esc(output.text)}</pre>` : empty('inbox', '本次没有可注入的记忆', output.over_budget.length ? '请增加预算，系统只会选入完整条目。' : '仅当前有效的已采纳内容会进入 MCP。可在匹配列表勾选待审条目进行试算。')}
   ${preview ? `<details class="sourceBlock"><summary>当前实际结果 · ${r.actual.bytes} B ${icon('right')}</summary><pre class="preview">${esc(r.actual.text) || '空'}</pre></details>` : ''}
   </section>
   <div class="actions"><span class="push">按相关性选入 · 字节预算 · 每组最多 100 条</span><button class="secondary mobile" id="seeMatches">查看匹配</button></div>`;
  $('copyResult').onclick = () => copy(output.text);
  $('returnMatches').onclick = $('seeMatches').onclick = () => $('lab').classList.remove('reading');
}
$('matches').onchange = (e) => {
  const id = +e.target.value;
  if (e.target.checked) trial.add(id);
  else trial.delete(id);
  runLab().catch(showError);
};
$('matches').onclick = async (e) => {
  const button = e.target.closest('[data-inspect]');
  if (!button) return;
  try {
    const id = +button.dataset.inspect;
    await openDetail(id, true);
    switchPage(false);
  } catch (e) {
    showError(e);
  }
};
$('experiment').onsubmit = (e) => {
  e.preventDefault();
  clearTimeout(labTimer);
  if ($('task').value.trim())
    runLab()
      .then(() => $('lab').classList.add('reading'))
      .catch(showError);
};
$('task').oninput = () => {
  labSeq++;
  trial.clear();
  labStart();
  $('lab').classList.remove('reading');
};
for (const id of ['slider', 'budget'])
  $(id).oninput = () => {
    $(id === 'budget' ? 'slider' : 'budget').value = $(id).value;
    clearTimeout(labTimer);
    if ($('labMode').value === 'task') { ++labSeq; labStart(); return; }
    labTimer = setTimeout(() => runLab().catch(showError), 135);
  };
document.addEventListener('keydown', (e) => {
  if (
    $('dialog').open ||
    e.isComposing ||
    e.metaKey ||
    e.ctrlKey ||
    /INPUT|SELECT|TEXTAREA/.test(e.target.tagName)
  )
    return;
  if (e.key === '/') {
    e.preventDefault();
    if (!$('library').hidden) return $('findAll').focus();
    if (!$('brief').hidden) $('reviewTab').click();
    $($('lab').hidden ? 'search' : 'task').focus();
  }
  if (e.key === 'Escape') document.querySelectorAll('main').forEach((m) => m.classList.remove('reading'));
  if (!$('inbox').hidden && ['ArrowUp', 'ArrowDown'].includes(e.key)) {
    const i = items.findIndex((m) => occurrence ? m.occurrence === occurrence : m.id === selected) + (e.key === 'ArrowUp' ? -1 : 1);
    if (items[i]) {
      e.preventDefault();
      queue.children[i].scrollIntoView({ block: 'nearest' });
      openDetail(items[i].id, false, items[i].occurrence).catch(showError);
    }
  }
});
if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
  document.addEventListener('pointermove', (e) => {
    const hero = e.target.closest('.hero');
    if (hero)
      hero.style.setProperty(
        '--shine',
        ((e.clientX - hero.getBoundingClientRect().left) / hero.clientWidth) * 100 + '%',
      );
  });
}
