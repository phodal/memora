let projects = [],
  view = 'highlights',
  pageOffset = 0,
  feedSeq = 0,
  searchTimer;
function goToProject(id, note) {
  if ($('dialog').open) return;
  if (!projectId)
    sessionStorage.setItem(
      'libraryView',
      JSON.stringify({ view, pageOffset, search: $('findAll').value, scroll: $('feed').scrollTop }),
    );
  sessionStorage.setItem('scope', String(id));
  if (note) sessionStorage.setItem('focusNote', JSON.stringify(note));
  // A fresh document clears all selections, draft edits, timers and lab trials.
  location.reload();
}
$('home').onclick = $('backHome').onclick = () => goToProject(0);

async function openFolder(path) {
  try {
    const result = await api('open_folder', { path });
    $('dialog').close();
    goToProject(result.id);
  } catch (e) {
    if ($('dialog').open) $('dialog').querySelector('.error').textContent = e.message;
    else showError(e);
  }
}
function pickFolder() {
  if ($('dialog').open) return;
  if (window.memoraDesktop) return window.ipc.postMessage('pick');
  const dialog = $('dialog');
  dialog.innerHTML = `<h2>打开文件夹</h2><p>打开 Git 项目后会在本机索引已跟踪的源码。项目记录可另行导入。</p>
 <label class="search">${icon('folder')}<input id="folderPath" aria-label="项目文件夹" placeholder="~/Projects/my-app" spellcheck="false" autocomplete="off"></label>
 <div class="error" role="alert"></div><div class="buttons"><button id="cancel">取消</button><button class="primary" id="selectFolder">打开</button></div>`;
  $('cancel').onclick = () => dialog.close();
  $('selectFolder').onclick = () => openFolder($('folderPath').value.trim());
  $('folderPath').onkeydown = (e) => {
    if (e.key === 'Enter' && !e.isComposing) $('selectFolder').click();
  };
  dialog.showModal();
  $('folderPath').focus();
}
$('openFolder').onclick = pickFolder;
document.addEventListener('keydown', (e) => {
  if (window.memoraDesktop && e.metaKey && e.key.toLowerCase() === 'o') {
    e.preventDefault();
    pickFolder();
  }
});
async function refreshLibrary(known) {
  projects = known || (await api('projects')).projects;
  $('folderFilter').hidden = !window.memoraDesktop || !projects.length;
  $('projectCount').textContent = projects.length;
  $('folders').innerHTML = projects
    .map(
      (p) =>
        `<button data-project="${p.id}" title="${esc(p.path)}">${icon('folder')}<span><b>${esc(projectLabel(p))}</b><small>${p.available ? fmt(p.records) + ' 条原始资料 · ' + fmt(p.active) + ' 条已采纳' : '目录离线'}${p.sync_minutes ? ' · 每 ' + p.sync_minutes + ' 分钟同步' : ''}</small></span>${icon('right')}</button>`,
    )
    .join('');
  return browse();
}
$('folders').onclick = (e) => {
  const b = e.target.closest('[data-project]');
  if (!b) return;
  const project = projects.find((p) => p.id === +b.dataset.project);
  if (project.available) openFolder(project.path);
  else goToProject(project.id);
};
function projectLabel(project) {
  const parts = project.path.split('/').filter(Boolean);
  for (let depth = 1; depth <= parts.length; depth++) {
    const suffix = parts.slice(-depth).join('/');
    if (!projects.some((p) => p.id !== project.id && p.path.endsWith('/' + suffix))) return suffix;
  }
  return project.path;
}
async function browse() {
  const seq = ++feedSeq,
    search = $('findAll').value.trim();
  $('library').classList.toggle('welcome', !projects.length);
  if (!projects.length) {
    $('moreRows').hidden = true;
    return welcome();
  }
  const { items, more } = await api('browse', { filter: view, search, offset: pageOffset });
  if (seq !== feedSeq) return;
  if (!items.length && pageOffset) {
    pageOffset = 0;
    return browse();
  }
  $('moreRows').hidden = !more && !pageOffset;
  $('prevRows').disabled = !pageOffset;
  $('nextRows').disabled = !more;
  $('rowCount').textContent = `${pageOffset + 1} – ${pageOffset + items.length}`;
  $('feed').scrollTop = 0;
  if (!items.length) {
    $('feed').innerHTML = search
        ? empty('search', '没有匹配的记忆', '试试其他关键词或切换到全部记录。')
        : view === 'personal'
          ? empty('star', '还没有收藏', '在项目知识库中收藏已采纳的规则，即可在这里跨项目查看。')
          : view === 'highlights'
            ? empty('star', '还没有提炼摘要', '进入项目导入记录并整理，或直接浏览已导入的记录。') +
              `<button id="seeAll" class="secondary">查看全部记录</button>`
            : empty('inbox', '没有符合条件的记录', '打开项目可以导入或更新本机记录。');
    if ($('seeAll')) $('seeAll').onclick = () => setView('records');
    return;
  }
  $('feed').innerHTML = items
    .map((m, i) => {
      const project = projects.find((p) => p.id === m.project);
      const status =
        m.state !== 'pending' ? states[m.state] : m.peer ? '有分歧' : m.title ? '待确认' : '未采纳';
      return `<button class="entry" data-result="${i}">
   <span class="entryLabel"><span title="${esc(project.path)}">${icon('folder')}${esc(projectLabel(project))}</span>
   <span class="${m.state}">${status}</span></span>
   ${m.title ? `<strong>${esc(m.title)}</strong>` : ''}<span class="entryText">${esc(m.content)}</span>
   ${icon('right')}</button>`;
    })
    .join('');
  $('feed').onclick = (e) => {
    const b = e.target.closest('[data-result]');
    if (!b) return;
    const { id, project, state, title, peer } = items[+b.dataset.result];
    goToProject(project, { id, state, summary: !!title, conflict: !!peer });
  };
}
function setView(next) {
  clearTimeout(searchTimer);
  view = next;
  for (const b of $('views').children) b.setAttribute('aria-pressed', b.dataset.view === view);
  pageOffset = 0;
  browse().catch(showError);
}
$('views').onclick = (e) => {
  if (e.target.dataset.view) setView(e.target.dataset.view);
};
$('findAll').oninput = () => {
  clearTimeout(searchTimer);
  feedSeq++;
  searchTimer = setTimeout(() => setView($('findAll').value.trim() ? 'records' : 'highlights'), 180);
};
$('nextRows').onclick = () => {
  pageOffset += 30;
  browse().catch(showError);
};
$('prevRows').onclick = () => {
  pageOffset = Math.max(0, pageOffset - 30);
  browse().catch(showError);
};
// goToProject reloads the document. Keep suggestions only for this index generation.
let codeStatus, exampleBatch;
function setupProjectSearch(current) {
  const card = $('pages').querySelector('.startCard');
  card.insertAdjacentHTML('afterbegin', `<section id="projectSearch" hidden>
    <div class="projectScope">${icon('folder')}${esc(projectLabel(current))}</div>
    <h1>在项目中查找代码</h1>
    <div id="searchReadiness" role="status"></div>
    <form class="search" id="projectQueryForm">
      ${icon('search')}<input type="search" id="projectQuery" aria-label="搜索项目代码"
        placeholder="输入函数名、类型或文件名" required maxlength="4096" autocomplete="off" spellcheck="false">
      <button class="primary">搜索</button>
    </form>
    <div id="codeExamples" hidden></div>
  </section>`);
  $('projectQueryForm').onsubmit = (event) => {
    event.preventDefault();
    const query = $('projectQuery').value.trim();
    if (query) openCodeSearch(query);
  };
  $('codeExamples').onclick = (event) => {
    const button = event.target.closest('[data-query]');
    if (button) openCodeSearch(button.dataset.query, true);
  };
  updateProjectSearch();
}

function updateProjectSearch() {
  const panel = $('projectSearch'), s = codeStatus;
  if (!panel || !s) return;
  panel.hidden = !s.label || s.phase === 'failed' || (s.phase !== 'scanning' && !s.files);
  if (panel.hidden) return;
  const scanning = s.phase === 'scanning';
  const status = scanning ? s.label : `已索引 ${fmt(s.files)} 个文件 · 本机搜索，无需模型`;
  if ($('searchReadiness').textContent !== status) $('searchReadiness').textContent = status;
  // The existing search can already match literal text during the initial scan.
  const box = $('codeExamples');
  if (scanning || !s.symbols) {
    box.hidden = true;
    return;
  }
  if (exampleBatch?.generation !== s.code_generation) {
    exampleBatch = { generation: s.code_generation, request: api('code_examples') };
  }
  const batch = exampleBatch;
  if (box.dataset.generation === String(batch.generation)) {
    box.hidden = !box.childElementCount;
    return;
  }
  box.replaceChildren();
  box.hidden = true;
  box.dataset.generation = batch.generation;
  batch.request.then(items => {
    if (!box.isConnected || batch !== exampleBatch || !items.length) return;
    box.innerHTML = '<small>试试这些问题</small>' + items.map(({name, path, kind}) =>
      `<button data-query="${esc(name)}">
        <span><b>${esc(name)}</b> 在哪里${kind === 'function' ? '实现' : '定义'}？</span>
        <small>${esc(path)}</small>${icon('right')}
      </button>`).join('');
    box.hidden = codeStatus.phase === 'scanning';
  }).catch(() => {
    // Retry transient failures on the next status poll. Manual search stays available.
    if (batch === exampleBatch) exampleBatch = undefined;
    if (box.dataset.generation === String(batch.generation)) delete box.dataset.generation;
  });
}

// A status poll never reactivates a previous tab's project.
async function watchCode(activate = false) {
  const box = $('codeIndex'), bar = $('codeProgress'), label = $('codeStatus');
  let delay = 3000;
  try {
    const s = await api('code_status', { activate });
    codeStatus = s;
    updateProjectSearch();
    box.hidden = !s.label;
    if (label.textContent !== s.label) {
      label.textContent = s.label;
      // Model startup and the initial catalog check can race on launch.
      if ((s.phase === 'embedding' || s.phase === 'ready') && (s.covered_symbols || s.module_vectors) &&
          modelStatus?.embedding?.error && !$('dialog').open) checkModels();
    }
    if (s.phase === 'inactive' || s.phase === 'unavailable') return;
    if (s.phase === 'loading_model' || s.phase === 'preparing') delay = 400;
    const scanning = s.phase === 'scanning';
    const tail = s.background === true;
    bar.hidden = !scanning && s.phase !== 'embedding' && !tail;
    if (!bar.hidden) {
      delay = scanning ? 400 : 1000;
      bar.max = scanning ? s.total || 1 : s.symbols + s.modules;
      if (scanning && (!s.total || s.scanned === s.total)) bar.removeAttribute('value');
      else bar.value = scanning ? s.scanned : s.covered_symbols + s.module_vectors;
    }
  } catch {
    box.hidden = true;
  }
  setTimeout(watchCode, delay);
}

async function startWorkspace() {
  const { projects: known, initial } = await api('projects');
  projects = known;
  if (!Number.isInteger(projectId)) projectId = initial || 0;
  const current = projects.find((p) => p.id === projectId);
  if (!current) projectId = 0;
  sessionStorage.setItem('scope', String(projectId));
  const focus = JSON.parse(sessionStorage.getItem('focusNote') || 'null');
  sessionStorage.removeItem('focusNote');
  if (window.memoraDesktop)
    window.ipc.postMessage('scope:' + projectId + ':' + (current ? projectLabel(current) : ''));
  document.querySelector('header nav').hidden = !current;
  $('home').hidden = !current;
  if (!current) {
    document.title = 'Memora · 全部项目';
    $('library').hidden = false;
    const saved = JSON.parse(sessionStorage.getItem('libraryView') || 'null');
    if (saved) {
      view = saved.view;
      pageOffset = saved.pageOffset;
      $('findAll').value = saved.search;
      for (const b of $('views').children) b.setAttribute('aria-pressed', b.dataset.view === view);
    }
    await refreshLibrary(known);
    if (saved) $('feed').scrollTop = saved.scroll;
    return;
  }
  watchCode(true);
  $('backHome').title = current.path;
  $('home').title = current.path + ' · 全部项目';
  $('project').textContent = projectLabel(current);
  if (focus && focus.summary && ['active', 'pending'].includes(focus.state)) {
    shelf = focus.state === 'active' ? 'active' : focus.conflict ? 'conflict' : 'pending';
  }
  await showBrief();
  syncStatus().catch(showError);
  if (!focus) return;
  const row = document.querySelector(`[data-note="${focus.id}"]`);
  if (row) {
    (row.closest('.contrast') || row).classList.add('located');
    row.scrollIntoView({ block: 'center' });
  } else {
    switchPage(false);
    state = focus.state;
    await load(focus.id);
    if (selected !== focus.id) await openDetail(focus.id, true);
    $('inbox').classList.add('reading');
  }
}
startWorkspace().then(initChat).catch(showError);

$('filterFolders').oninput = () => {
  const term = $('filterFolders').value.trim().toLowerCase();
  for (const b of $('folders').children) b.hidden = !b.title.toLowerCase().includes(term);
};

$('findCode').onclick = () => openCodeSearch();
function openCodeSearch(query = '', example = false) {
  const dialog = $('dialog');
  if (dialog.open) return;
  dialog.innerHTML = `<h2>查找代码</h2>
    <p>搜索本项目已跟踪的源码，可输入符号名或描述行为。</p>
    <form id="codeForm" class="line">
      <label class="search">${icon('search')}<input type="search" aria-label="代码查询" id="codeQuery"
        required maxlength="4096" spellcheck="false" autocomplete="off" placeholder="符号名、文件名或问题"></label>
      <button type="submit" class="primary">查找</button>
    </form>
    <p id="codeFeedback" role="status"></p><div id="codeHits"></div>
    <div class="buttons"><button id="closeCode">关闭</button></div>`;
  const feedback = $('codeFeedback'), hits = $('codeHits'), input = $('codeQuery');
  let generation = 0;
  $('codeForm').onsubmit = async (e) => {
    e.preventDefault();
    const query = input.value.trim();
    if (!query) return;
    const request = ++generation;
    hits.replaceChildren();
    feedback.textContent = '正在查找…';
    try {
      const show = (result) => {
        if (generation !== request || !dialog.open || !hits.isConnected) return;
        const mode = result.literal_only ? '字面匹配' : result.semantic ? '混合检索' : '词项检索';
        const note = result.offline ? ' · 向量服务离线' : '';
        const stale = result.stale.length ? ' · 已跳过变动文件' : '';
        const hint = result.hits.length ? '' : '。试试源码中的函数名或文件名。';
        feedback.textContent = `${mode}${result.expanded ? ' · 中英双路' : ''} · ${result.hits.length} 条结果${note}${stale}${hint}`;
        hits.innerHTML = result.hits.map((hit, i) => `<details ${i ? '' : 'open'}>
          <summary>${esc(hit.name)}<span>${esc(hit.path)}:${esc(hit.snippet_start)}</span></summary>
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
  // A close event is queued and may arrive after a new search has opened.
  function onSearchClose() {
    if (dialog.open && hits.isConnected) return;
    dialog.removeEventListener('close', onSearchClose);
    generation++;
    if (hits.isConnected) dialog.replaceChildren();
  }
  dialog.addEventListener('close', onSearchClose);
  dialog.showModal();
  input.focus();
  if (query) {
    input.value = query;
    $('codeForm').requestSubmit();
  }
}
