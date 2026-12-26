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
    const selected = new Set(), expanded = new Set();
    const names = Object.keys(totals).sort((a,b) => Object.keys(agents).indexOf(a) - Object.keys(agents).indexOf(b));
    feed.innerHTML = `<section class="sessionPicker">
      <div class="pickerHeading line"><h1>本机会话</h1>
        <div class="pickerActions"><button id="savedPatterns">跨项目记忆</button><button id="rescanSessions">${icon('refresh')}重新扫描</button>
          <button id="leaveCatalog" aria-label="关闭会话目录">${icon('x')}</button></div>
      </div>
      <p class="catalogSummary"><b>${groups.size}</b> 个项目 · <b>${fmt(total)}</b> 个会话 · ${multi} 个多工具目录 · <span title="每个会话按最后更新时间计分，权重每 7 天减半">按活跃度排序</span></p>
      <div class="providers">${names.map(a => `<div>${agentIcon(a)}<span>${actor(a)}<b>${fmt(totals[a])}</b></span></div>`).join('')}</div>
      <div class="pickerTools line"><label class="search">${icon('search')}<input type="search" id="findSessionFolder" placeholder="搜索项目或工具" aria-label="搜索项目或工具"></label>
        <span id="matchCount"></span><button id="pickManually">${icon('folder')}打开文件夹</button></div>
      <div class="catalogList scroll" id="catalogList"></div>
      <div class="pickerFoot line">
        <div><strong id="selectionCount"></strong><small id="catalogNote" role="status"></small></div>
        <button class="secondary" id="findPatterns" hidden>提炼共同经验</button>
        <button class="primary" id="importSelected">${icon('down')}导入所选会话</button>
      </div></section>`;
    const note = $('catalogNote'), submit = $('importSelected'), list = $('catalogList');
    note.textContent = notice || (errors ? `${errors} 个来源读取失败。` : '') +
      (skipped ? `${fmt(skipped)} 条来源未定位到可用目录。 ` : '') + '仅导入本机，不自动采纳。';
    const picker = feed.querySelector('.sessionPicker');
    const extract = $('findPatterns');
    const selectedFolders = () => [...selected].map(i => folders[i]);
    function allowExtraction() {
      const chosen = selectedFolders();
      extract.hidden = !chosen.every(f => f.imported) || new Set(chosen.map(f => f.repository)).size < 2;
    }
    $('savedPatterns').onclick = () => showPatterns(picker, seq, []);
    extract.onclick = () => showPatterns(picker, seq, selectedFolders().map(f => f.path));
    $('leaveCatalog').onclick = () => back().catch(showError);
    $('rescanSessions').onclick = () => showCatalog();
    $('pickManually').onclick = pickFolder;
    function updateCount() {
      const count = [...selected].reduce((n,i) => n + folders[i].sessions, 0);
      $('selectionCount').textContent = selected.size ? `已选 ${selected.size} 个目录 · ${fmt(count)} 个会话` : '选择要导入或更新的工作目录';
      submit.disabled = !selected.size;
      allowExtraction();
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
        const open = term || expanded.has(repo);
        const count = indices.reduce((n,i) => n + folders[i].sessions, 0);
        const heading = indices.length > 1 ? `<div class="repoGroup">
          ${icon('folder')} <span>${esc(repo.split(/[\\/]/).pop())} · ${fmt(count)} 个会话</span>
          ${term ? '' : `<button data-group-index="${indices[0]}" aria-expanded="${!!open}">${open ? '收起' : '展开'} ${indices.length} 个目录 ${icon(open ? 'up' : 'down')}</button>`}
        </div>` : '';
        const visible = rows.filter((i,k) => open || !k || selected.has(i));
        return heading + visible.map(i => {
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
      const toggle = e.target.closest('[data-group-index]');
      if (toggle) {
        const repo = folders[+toggle.dataset.groupIndex].repository;
        if (!expanded.delete(repo)) expanded.add(repo);
        render();
        return;
      }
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
      extract.disabled = $('savedPatterns').disabled = value;
      $('rescanSessions').disabled = $('pickManually').disabled = value;
      submit.disabled = value || !selected.size;
    }
    async function track(progress) {
      busy(true);
      while (progress.running) {
        $('selectionCount').textContent = `正在导入 · ${progress.results.length} / ${progress.total} 个目录`;
        note.textContent = progress.files
          ? `当前目录 · ${fmt(progress.processed)} / ${fmt(progress.files)} 个来源 · 新增 ${fmt(progress.messages)} 条消息 · 可在后台继续`
          : '可关闭此面板，导入会在工作台后台继续。';
        await new Promise(resolve => setTimeout(resolve, progress.processed ? 250 : 100));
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
      for (const f of folders) {
        if (rows.some(r => r.path === f.path && !r.error && !r.errors)) f.imported = true;
      }
      extract.disabled = $('savedPatterns').disabled = false;
      allowExtraction();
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

async function showPatterns(picker, seq, paths) {
  const saved = !paths.length;
  const panel = document.createElement('section');
  panel.className = 'sessionPicker patterns';
  panel.innerHTML = `<div class="pickerHeading line">
    <h1>${saved ? '跨项目记忆' : '共同经验'}</h1><button id="backToPicker">返回会话目录</button>
    </div><p class="catalogSummary">${saved ? '仅展示来源仍然有效的已采纳记忆。' :
      `已选 ${paths.length} 个目录。仅在本机比对不同项目中的用户发言。`} 默认仅在本机查看。授权后，指定项目的 Agent 可在任务匹配时收到脱敏摘要。</p>
    <div class="catalogList scroll" id="patternList"></div>
    <div class="pickerFoot" id="patternNote" role="status"></div>`;
  picker.replaceWith(panel);
  const list = $('patternList'), note = $('patternNote');
  $('backToPicker').onclick = () => panel.replaceWith(picker);
  const kinds = {preference:'偏好',decision:'决策',constraint:'约束',procedural:'工作方法'};
  const filename = path => path.split(/[\\/]/).pop();
  async function refresh(op, args) {
    list.inert = true;
    note.textContent = '正在核对来源…';
    try {
      const {items, projects = [], grants = []} = await api(op, args);
      function sharing(item, i) {
        if (!saved) return '';
        const targets = projects.filter(p => !item.group || item.group.members.includes(p));
        const active = grants.filter(g => g.key === item.key);
        const status = active.some(g => g.conflict) ? ' · <strong>有冲突待处理</strong>' :
          active.some(g => g.overridden) ? ' · 项目组约定优先' : '';
        return `<details class="patternGrant"><summary>Agent 召回授权 · ${active.length}${status}</summary>
          ${active.map(g => `<div><b>${esc(g.channel.toUpperCase())} · ${esc(g.target)}</b>
            <div>${g.semantic ? '关键词及语义' : '仅关键词'} · ${esc(g.condition)} → ${esc(g.summary)} · 已送达 ${g.deliveries} 次</div>
            <small>决策主题 · ${esc(g.topic)}${g.overridden ? ' · 同一主题已有项目组约定，暂停此个人授权。' : ''}</small>
            ${g.conflict ? `<aside>另一条约定要求“${esc(g.conflicting_summary)}”。同级授权存在分歧，已暂停此主题。请核对并撤销不适用的授权。</aside>` : ''}
            <button data-ungrant="${esc(g.reference)}">撤销授权</button></div>`).join('')}
          <small>项目记忆优先。互斥建议请填相同主题，项目组约定优先，同级分歧暂缓发送。Agent 会收到关键词与摘要，请移除来源细节。</small>
          <label>目标项目<select name="target"><option value="">选择项目</option>${targets.map(t=>`<option>${esc(t)}</option>`).join('')}</select></label>
          <label>渠道<select name="channel"><option value="mcp">MCP · Codex / Claude Code</option><option value="cli">CLI</option><option value="hook">Hook</option></select></label>
          <label>任务关键词<input name="condition" maxlength="64" placeholder="例如，交付验收"></label>
          <label>匹配方式<select name="semantic"><option value="false">仅关键词</option><option value="true">关键词及本机语义匹配</option></select></label>
          <small>语义匹配将任务、关键词和摘要发送给已配置的本机向量服务。服务离线时仅匹配关键词。</small>
          <label>决策主题<input name="topic" maxlength="64" placeholder="可选，默认使用关键词"></label>
          <label>脱敏摘要<input name="summary" maxlength="160" placeholder="用自己的话改写这条经验"></label>
          <button data-grant="${i}">授权召回</button></details>`;
      }
      function scope(item, i) {
        if (!saved) return '';
        if (!item.group) return '<small>适用范围 · 个人</small>';
        const members = item.group.members;
        const options = [...new Set([...members,...projects])];
        return `<details class="patternGroup"><summary>适用范围 · 项目组（${members.length}）</summary>
          <small>调整范围不会授予 Agent 访问权限。</small>
          ${options.map((path,j) => `<button data-pattern="${i}" data-member="${j}" title="${esc(path)}">
            ${members.includes(path) ? '移出' : '加入'} · ${esc(filename(path))}</button>`).join('')}</details>`;
      }
      if (seq !== feedSeq || !panel.isConnected) return;
      list.innerHTML = items.map((item, i) => `<article class="patternCard">
        <div class="line"><small>${kinds[item.kind]} · ${item.evidence.length} 个项目</small>
          <small>${item.state === 'active' ? '已采纳' : item.state === 'lead' ? '待项目确认' : '待审核'}</small></div>
        <h2>${esc(item.content)}</h2>
        ${item.evidence.map((e,j) => `<div class="patternSource">
          ${agentIcon(e.agent)}<span><b title="${esc(e.project)}">${esc(filename(e.project))}</b> · ${actor(e.agent)}
          <button class="link" data-pattern="${i}" data-context="${j}" title="${esc(e.path)} · ${esc(e.position)}">查看上下文</button>
          <q>${esc(e.quote)}</q>
          ${e.memory ? `<small>已采纳为项目记忆 #${e.memory}</small>` : `<button class="link" data-pattern="${i}" data-local="${j}">采纳为项目记忆</button>`}</span></div>`).join('')}
        ${scope(item,i)}${sharing(item,i)}<div class="patternActions">${saved ? `<button data-revoke="${i}">撤销采纳</button>` :
          item.state === 'active' ? '' : `<button data-decline="${i}">忽略</button>${item.state === 'lead' ? '' : `<button data-accept="${i}" data-group>采纳到来源项目组</button><button class="primary" data-accept="${i}">采纳为个人记忆</button>`}`}</div>
      </article>`).join('') || empty('inbox',saved ? '暂无已采纳的跨项目记忆' : '没有可审核的共同经验',
        saved ? '选择两个已导入的项目，提炼共同经验。' : '只保留至少两个项目中重复出现的明确要求。');
      note.textContent = saved ? `共 ${items.length} 条跨项目记忆` :
        `${items.filter(i => i.state === 'lead').length} 条线索 · 至少两个项目采纳后才能跨项目审核`;
      list.onclick = e => {
        const b = e.target.closest('button');
        if (!b || list.inert) return;
        const {revoke, accept, decline, pattern, context, local, member} = b.dataset;
        if (b.dataset.ungrant) return refresh('ungrant_shared',{reference:b.dataset.ungrant});
        if (b.dataset.grant != null) {
          const grant = {key:items[b.dataset.grant].key};
          for (const field of b.closest('details').querySelectorAll('[name]')) grant[field.name] = field.value.trim();
          grant.semantic = grant.semantic === 'true';
          if (!grant.target || !grant.condition || !grant.summary) {
            note.textContent = '请选择目标项目，填写关键词和脱敏摘要。';
            return;
          }
          return refresh('grant_shared',{grant});
        }
        if (member != null) {
          const {key, group:{members,revision}} = items[pattern];
          const project = [...new Set([...members,...projects])][member];
          return refresh('pattern_member', {key, project, revision, member:!members.includes(project)});
        }
        if (local != null) {
          const item = items[pattern], source = item.evidence[local];
          if (confirm(`在 ${source.project} 采纳「${item.content}」？该项目的 Agent 将可以召回这条摘要。`))
            refresh('confirm_pattern_source', {paths,key:item.key,occurrence:source.occurrence});
          return;
        }
        if (context != null) {
          const e = items[pattern].evidence[context];
          const dialog = $('dialog');
          if (dialog.open) return;
          dialog.innerHTML = '<h2>会话上下文</h2><div class="patternWindow">正在核对来源…</div><div class="buttons"><button id="closeContext">返回审核</button></div>';
          $('closeContext').onclick = () => dialog.close();
          const target = dialog.querySelector('.patternWindow');
          dialog.showModal();
          api('detail', {id:e.document, occurrence:e.occurrence}, e.workspace).then(({session}) => {
            target.innerHTML = session.messages.map((m,k) =>
              `<div class="sessionMessage ${k === session.matched ? 'current' : ''}"><b>${esc(roles[m.role])} · 第 ${m.number} 条</b><div class="bodyText">${esc(m.content)}</div></div>`).join('') +
              `<small>${esc(filename(e.path))} · ${esc(e.position)}</small>`;
            target.querySelector('.current')?.scrollIntoView({block:'center'});
          }).catch(err => { target.textContent = err.message; });
          return;
        }
        if (revoke != null) return refresh('revoke_pattern', {key:items[revoke].key});
        refresh('review_pattern', {paths, key:items[accept ?? decline].key, approve:accept != null, grouped:b.hasAttribute('data-group')});
      };
      list.inert = false;
    } catch (e) {
      list.inert = false;
      note.textContent = e.message;
    }
  }
  await refresh(saved ? 'saved_patterns' : 'session_patterns', saved ? {} : {paths});
}
