// Only a user action reads the device's session catalog. Opening a project
// and importing session bodies remain independent operations.
$('discoverSessions').onclick = () => showCatalog();

function welcome() {
  $('feed').innerHTML = `<section class="intro">
    <div class="constellation" aria-hidden="true">
      <img src="/memora.svg" width="78" height="78" alt="">
      ${['codex','claude','cursor','qoder','pi','opencode'].map(agentIcon).join('')}
    </div>
    <h1>从编程会话开始</h1>
    <p>找回散落在 Codex、Claude Code 等工具里的对话，<br>按项目整理，下次工作时接着用。</p>
    <div class="startActions">
      <button class="primary" id="recentFolders">${icon('search')}发现本机会话</button>
      <button class="secondary" id="chooseFirst">${icon('folder')}打开文件夹</button>
    </div>
    <small>${icon('lock')} 发现时只保存本机索引，选中目录后才导入对话正文。</small>
  </section>`;
  $('chooseFirst').onclick = pickFolder;
  $('recentFolders').onclick = () => showCatalog();
}

async function showCatalog(notice = '') {
  const seq = ++feedSeq;
  clearTimeout(searchTimer);
  $('library').classList.add('welcome');
  $('moreRows').hidden = true;
  const feed = $('feed');
  feed.onclick = null;
  feed.innerHTML = '<div class="startCard" role="status">正在查找本机会话…</div>';
  const back = async () => {
    if (seq !== feedSeq) return;
    ++feedSeq;
    await refreshLibrary();
  };
  try {
    const {folders, agents: totals, skipped, errors, batch, home} = await api('session_catalog');
    if (seq !== feedSeq) return;
    const groups = new Map();
    folders.forEach((f, i) => {
      if (!groups.has(f.repository)) groups.set(f.repository, []);
      groups.get(f.repository).push(i);
    });
    const total = folders.reduce((n, f) => n + f.sessions, 0);
    const multi = folders.filter(f => Object.keys(f.agents).length > 1).length;
    const selected = new Set();
    const names = Object.keys(totals).sort((a,b) => Object.keys(agents).indexOf(a) - Object.keys(agents).indexOf(b));
    feed.innerHTML = `<section class="sessionPicker">
      <div class="pickerHeading line"><h1>本机会话</h1>
        <div class="pickerActions"><button id="rescanSessions">${icon('refresh')}重新扫描</button>
          <button id="leaveCatalog" aria-label="关闭会话目录">${icon('x')}</button></div>
      </div>
      <p class="catalogSummary"><b>${groups.size}</b> 个项目 · <b>${fmt(total)}</b> 个会话 · ${multi} 个多工具目录</p>
      <div class="providers">${names.map(a => `<div>${agentIcon(a)}<span>${actor(a)}<b>${fmt(totals[a])}</b></span></div>`).join('')}</div>
      <div class="pickerTools line"><label class="search">${icon('search')}<input type="search" id="findSessionFolder" placeholder="搜索项目或工具" aria-label="搜索项目或工具"></label>
        <span id="matchCount"></span><button id="pickManually">${icon('folder')}打开文件夹</button></div>
      <div class="catalogList scroll" id="catalogList"></div>
      <div class="pickerFoot line">
        <div><strong id="selectionCount"></strong><small id="catalogNote" role="status"></small></div>
        <button class="primary" id="importSelected">${icon('down')}导入所选会话</button>
      </div></section>`;
    const note = $('catalogNote'), submit = $('importSelected'), list = $('catalogList');
    note.textContent = notice || (errors ? `${errors} 个来源读取失败。` : '') +
      (skipped ? `${fmt(skipped)} 条来源未定位到可用目录。 ` : '') + '仅导入本机，不自动采纳。';
    $('leaveCatalog').onclick = () => back().catch(showError);
    $('rescanSessions').onclick = () => showCatalog();
    $('pickManually').onclick = pickFolder;
    function updateCount() {
      const count = [...selected].reduce((n,i) => n + folders[i].sessions, 0);
      $('selectionCount').textContent = selected.size ? `已选 ${selected.size} 个目录 · ${fmt(count)} 个会话` : '选择要导入或更新的工作目录';
      submit.disabled = !selected.size;
    }
    function render() {
      const term = $('findSessionFolder').value.trim().toLowerCase();
      let found = 0;
      list.innerHTML = [...groups].map(([repo, indices]) => {
        const rows = indices.filter(i => {
          const f = folders[i];
          return [f.path,repo,...Object.keys(f.agents).map(a => agents[a])].join(' ').toLowerCase().includes(term);
        });
        found += rows.length;
        if (!rows.length) return '';
        const heading = indices.length > 1 ? `<div class="repoGroup">${icon('folder')} ${esc(repo.split(/[\\/]/).pop())} · ${indices.length} 个工作目录</div>` : '';
        return heading + rows.map(i => {
          const f = folders[i];
          const shortPath = f.path.startsWith(home + '/') ? '~' + f.path.slice(home.length) : f.path;
          const aliases = Object.entries(f.agents).map(([a,n]) => `${agents[a]} ${n}`).join(' · ');
          return `<div class="catalogRow">
            <label><input type="checkbox" data-dir="${i}" ${selected.has(i)?'checked':''}>
              <span class="catalogName"><b>${esc(f.name)}</b><small title="${esc(f.path)}">${esc(shortPath)}</small></span>
              <span class="catalogMarks" title="${esc(aliases)}" aria-label="${esc(aliases)}">${Object.keys(f.agents).map(agentIcon).join('')}</span>
              <span class="catalogTotal">${fmt(f.sessions)} 个会话<small>${f.modified ? time(f.modified,true) : '来源离线'}</small></span>
            </label>
            ${f.imported ? `<button class="detach" data-detach="${i}" title="撤回本目录的会话证据">撤回</button>` : ''}
          </div>`;
        }).join('');
      }).join('') || empty('search',term ? '没有匹配的目录' : '未找到可导入的会话', '可以手动打开项目文件夹。');
      $('matchCount').textContent = `${found} 个目录`;
    }
    $('findSessionFolder').oninput = render;
    list.onchange = e => {
      if (!e.target.matches('[data-dir]')) return;
      const i = +e.target.dataset.dir;
      if (e.target.checked) selected.add(i);
      else selected.delete(i);
      updateCount();
    };
    list.onclick = async e => {
      const button = e.target.closest('[data-detach]');
      if (!button) return;
      const folder = folders[+button.dataset.detach];
      if (!confirm(`撤回「${folder.name}」的非归档会话证据？历史搜索将不再展示这些消息。保留本地原文件和审核记录，下次导入可恢复。`)) return;
      try {
        const result = await api('detach_sessions',{path:folder.path});
        if (seq === feedSeq) showCatalog(`已撤回 ${result.withdrawn} 个会话来源。`);
      } catch (e) { note.textContent = e.message; }
    };
    function busy(value) {
      list.inert = value;
      $('rescanSessions').disabled = $('pickManually').disabled = value;
      submit.disabled = value || !selected.size;
    }
    async function track(progress) {
      busy(true);
      while (progress.running) {
        $('selectionCount').textContent = `正在导入 · ${progress.results.length} / ${progress.total} 个目录`;
        note.textContent = '可关闭此面板，导入会在工作台后台继续。';
        await new Promise(resolve => setTimeout(resolve, 400));
        if (seq !== feedSeq) return;
        progress = await api('session_progress');
      }
      if (seq !== feedSeq) return;
      const rows = progress.results;
      const sum = field => rows.reduce((n,r) => n + (r[field] || 0), 0);
      const failed = rows.filter(r => r.error || r.errors);
      const warning = failed.length ? ` · ${failed.length} 个目录有错误` : '';
      $('selectionCount').textContent = `写入 ${fmt(sum('messages'))} 条消息 · ${fmt(sum('unchanged'))} 个来源无变化${warning}`;
      note.textContent = failed.length ? failed.map(r => r.error || `${r.errors} 个来源读取失败`).join('，') : '可在全局记忆中搜索，或进入项目查看会话原文。';
      submit.disabled = false;
      submit.textContent = '查看全部记录';
      submit.onclick = () => {
        $('findAll').value = '';
        view = 'records';
        pageOffset = 0;
        for (const b of $('views').children) b.setAttribute('aria-pressed', b.dataset.view === view);
        back().catch(showError);
      };
      $('rescanSessions').disabled = false;
      $('findSessionFolder').disabled = true;
    }
    function fail(err) {
      if (seq !== feedSeq) return;
      busy(false);
      updateCount();
      note.textContent = err.message;
    }
    submit.onclick = async () => {
      busy(true);
      try {
        await track(await api('import_sessions',{paths:[...selected].map(i => folders[i].path)}));
      } catch (e) { fail(e); }
    };
    render();
    updateCount();
    if (batch.running) track(batch).catch(fail);
  } catch (e) {
    if (seq !== feedSeq) return;
    feed.innerHTML = `<section class="startCard"><p role="alert">${esc(e.message)}</p><button id="retryCatalog">返回</button></section>`;
    $('retryCatalog').onclick = () => back().catch(showError);
  }
}
