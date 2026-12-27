$('findCode').onclick = () => openCodeSearch();
function openCodeSearch(query = '', example = false) {
  const dialog = $('dialog');
  if (dialog.open) return;
  dialog.innerHTML = `<section id="codePanel" aria-label="查找代码">
    <form id="codeForm" class="line">
      <label class="search">${icon('search')}<input type="search" aria-label="代码查询" id="codeQuery"
        required maxlength="4096" spellcheck="false" autocomplete="off" placeholder="符号名、文件名或问题"></label>
      <button type="submit" class="primary">查找</button>
      <button type="button" id="closeCode" aria-label="关闭">${icon('x')}</button>
    </form>
    <div id="codeViews" role="group" aria-label="查看证据" hidden>
      <button data-view="hits">搜索结果</button>
      <button data-view="code">实现与测试</button>
      <button data-view="decisions">决策依据</button>
    </div>
    <section id="codeResults"><p id="codeFeedback" role="status"></p><div id="codeHits"></div></section>
    <section id="taskEvidence" hidden></section>
    <div class="buttons"><button id="connectCode" class="secondary" hidden>${icon('agent')}接入 Agent</button></div></section>
    <section id="contextSetup" class="connectPanel" hidden></section>`;
  const feedback = $('codeFeedback'), hits = $('codeHits'), input = $('codeQuery');
  const views = $('codeViews'), preview = $('taskEvidence'), connect = $('connectCode');
  const panel = $('codePanel'), setup = $('contextSetup');
  let generation = 0, previewSeq = 0, submitted = '';
  async function select(view) {
    const seq = ++previewSeq;
    for (const button of views.children)
      button.setAttribute('aria-pressed', button.dataset.view === view);
    $('codeResults').hidden = view !== 'hits';
    preview.hidden = view === 'hits';
    if (preview.hidden) return;
    const code = view === 'code';
    preview.innerHTML = '<p role="status">正在核对本地证据…</p>';
    try {
      const data = await api('task_preview', {
        task: submitted, budget: 16384, intent: code ? 'what' : 'why',
        sources: code ? ['code'] : ['history', 'approved_memory'],
      });
      if (seq !== previewSeq || !preview.isConnected) return;
      preview.innerHTML = evidenceView(data, code);
      preview.scrollTop = 0;
    } catch (err) {
      if (seq === previewSeq) preview.textContent = '无法核对证据。' + err.message;
    }
  }
  views.onclick = e => {
    const button = e.target.closest('[data-view]');
    if (button) select(button.dataset.view);
  };
  connect.onclick = () => {
    panel.hidden = true;
    setup.hidden = false;
    setup.innerHTML = `<div class="line"><h2>接入项目上下文</h2><button id="returnToCode">${icon('left')}返回结果</button></div>
      <p>${esc(projectLabel(projects.find(p => p.id === projectId)))} · MCP</p>
      ${clientChoices()}
      <details id="tryContext"><summary>在 Agent 中验证</summary>
        <p>重载项目并授权，调用 code.task 核对源码行号。</p>
        <pre>${esc(JSON.stringify({ query: submitted, sources: ['code'], lexical: true }, null, 2))}</pre>
        <small>调用时间包括此客户端的其他工具。</small>
      </details>`;
    $('returnToCode').onclick = () => {
      setup.hidden = true;
      setup.replaceChildren();
      panel.hidden = false;
      connect.focus();
    };
    setupClients(true);
    $('returnToCode').focus();
  };
  input.oninput = () => {
    if (input.value.trim() === submitted) return;
    generation++;
    submitted = '';
    views.hidden = connect.hidden = true;
    hits.replaceChildren();
    feedback.textContent = '';
    select('hits');
  };
  $('codeForm').onsubmit = async (e) => {
    e.preventDefault();
    const query = input.value.trim();
    if (!query) return;
    submitted = query;
    views.hidden = connect.hidden = true;
    select('hits');
    const request = ++generation;
    hits.replaceChildren();
    feedback.textContent = '正在查找…';
    try {
      const show = (result) => {
        if (generation !== request || !dialog.open || !hits.isConnected) return;
        views.hidden = false;
        connect.hidden = !result.hits.length;
        const mode = result.literal_only ? '字面匹配' : result.semantic ? '混合检索' : '词项检索';
        const note = result.offline ? ' · 向量服务离线' : '';
        const stale = result.stale.length ? ' · 已跳过变动文件' : '';
        const hint = result.hits.length ? '' : ' · 试试函数名或文件名';
        feedback.textContent = `${mode}${result.expanded ? ' · 中英双路' : ''} · ${result.hits.length} 条结果${note}${stale}${hint}`;
        hits.innerHTML = result.hits.map((hit, i) => `<details ${i ? '' : 'open'}>
          <summary>${esc(hit.name)}<span>${sourceRange(hit.path, hit.snippet_start, hit.snippet_end)}</span></summary>
          <pre>${esc(hit.snippet)}</pre></details>`).join('');
      };
      const lexical = example;
      example = false;
      const first = await api('code_search', { query, limit: 12, lexical, bilingual: !lexical });
      show(first);
      if (first.ticket && generation === request && dialog.open) {
        const final = await api('code_expand', { ticket: first.ticket });
        if (final.expanded && !hits.querySelector('details:not(:first-child)[open]')) show(final);
      }
    } catch (err) {
      if (request === generation) feedback.textContent = err.message;
    }
  };
  // Escape in a non-empty search input otherwise clears the query first.
  input.onkeydown = (e) => {
    if (e.key === 'Escape' && !e.isComposing) {
      e.preventDefault();
      dialog.close();
    }
  };
  $('closeCode').onclick = () => dialog.close();
  dialog.addEventListener('close', () => {
    generation++;
    if (hits.isConnected) dialog.replaceChildren();
  }, { once: true });
  dialog.showModal();
  input.focus();
  if (query) {
    input.value = query;
    $('codeForm').requestSubmit();
  }
}

function sourceRange(path, start, end) {
  return esc(path) + ':' + esc(start) + (end > start ? '–' + esc(end) : '');
}

// The preview is local. A compact file index is only meaningful within this response.
function evidenceView(data, code) {
  const coverage = source => data.providers.find(p => p.source === source);
  function section(title, rows, source) {
    const provider = coverage(source);
    const empty = {
      unavailable: '来源暂不可用', unverifiable: '无法核对来源',
      budget_limited: '超出本次预算', no_match: '本次未命中',
    }[provider?.state] || '本次未选入';
    return `<section><h3>${title}<small>${rows.length || empty}</small></h3>${rows.join('')}</section>`;
  }
  const { evidence } = data;
  let groups;
  if (code) {
    const excerpts = kind => evidence.filter(item => data.code_sources[item.file]?.kind === kind)
      .map((item, i) => `<details ${i ? '' : 'open'}>
        <summary>${sourceRange(data.code_sources[item.file].path, ...item.lines)}</summary>
        <pre>${esc(item.excerpt)}</pre></details>`);
    const docs = excerpts('document');
    const tests = excerpts('test');
    groups = section('实现', excerpts('code'), 'code') + section(tests.length ? '测试 · 未运行' : '测试', tests, 'code')
      + (docs.length ? section('文档', docs, 'code') : '');
  } else {
    const rules = evidence.filter(e => e.ref?.provider === 'approved_memory').map(({ref, excerpt}) =>
      `<article><small>#${esc(ref.record)} · ${esc(kinds[excerpt.kind] || excerpt.kind)}</small>
        <p>${esc(excerpt.content)}</p></article>`);
    const commits = evidence.filter(e => e.ref?.provider === 'history').map(({ref, excerpt}, i) =>
      `<details ${i ? '' : 'open'}><summary><code title="${esc(ref.record)}">${esc(ref.record.slice(0, 8))}</code> ${esc(excerpt.subject)}</summary>
        ${excerpt.rationale ? `<p>${esc(excerpt.rationale)}</p>` : ''}
        <small>${excerpt.files.map(f => esc(f.path)).join(' · ')}${excerpt.partial ? ' · 部分文件' : ''}</small></details>`);
    groups = (data.conflicts?.length ? '<p role="status">已暂缓提供冲突记忆。</p>' : '')
      + section('已采纳记忆', rules, 'approved_memory') + section('相关提交', commits, 'history');
  }
  const limited = data.providers.some(p => p.budget_omitted || p.ranked_unmaterialized_lines);
  return `<div class="evidenceGroups">${groups}</div>
    <small title="${fmt(data.used_bytes)} / ${fmt(data.limit_bytes)} B">本地预览${limited ? ' · 部分证据未展示' : ''}</small>`;
}
