// Only a user action reads the device's session catalog. Opening a project
// and importing session bodies remain independent operations.
$('discoverSessions').onclick = () => showCatalog();

function welcome() {
  $('feed').innerHTML = `<section class="intro">
    <div class="constellation" aria-hidden="true">
      <img src="/memora.svg" width="78" height="78" alt="">
      ${['codex','claude','cursor','qoder','pi','opencode'].map(agentIcon).join('')}
    </div>
    <h1>把编程对话变成项目记忆</h1>
    <div class="startActions">
      <button class="primary" id="recentFolders">${icon('search')}发现本机会话</button>
      <button class="secondary" id="chooseFirst">${icon('folder')}打开文件夹</button>
    </div>
    <small>${icon('lock')} 发现在本机建立来源索引。按目录导入，编辑并采纳后才成为记忆。打开文件夹只启动项目代码索引。</small>
  </section>`;
  $('chooseFirst').onclick = pickFolder;
  $('recentFolders').onclick = () => showCatalog();
}

async function showCatalog(notice = '', previous = [], expanded = new Set(), term = '') {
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
    const {folders, agents: totals, skipped, errors, batch, home, scheduled} = await api('session_catalog');
    if (seq !== feedSeq) return;
    const groups = new Map();
    folders.forEach((f, i) => {
      if (!groups.has(f.repository)) groups.set(f.repository, []);
      groups.get(f.repository).push(i);
    });
    const total = folders.reduce((n, f) => n + f.sessions, 0);
    const selected = new Set(folders.flatMap((f,i) => previous.includes(f.path) ? [i] : []));
    if (selected.size < previous.length) notice += ` ${previous.length-selected.size} 个目录已不可用，已取消选择。`;
    const names = Object.keys(totals).sort((a,b) => Object.keys(agents).indexOf(a) - Object.keys(agents).indexOf(b));
    feed.innerHTML = `<section class="sessionPicker">
      <div class="pickerHeading line"><h1>本机会话</h1>
        <div class="pickerActions"><button id="recentBatch" hidden>最近结果</button><button id="savedPatterns">跨项目记忆</button><button id="rescanSessions">${icon('refresh')}重新扫描</button>
          <button id="leaveCatalog" aria-label="关闭会话目录">${icon('x')}</button></div>
      </div>
      <p class="catalogSummary"><b>${groups.size}</b> 个项目 · <b>${fmt(total)}</b> 个会话 · <span title="每个会话按最后更新时间计分，权重每 7 天减半">按活跃度排序</span></p>
      <div class="providers">${names.map(a => `<div>${agentIcon(a)}<span>${actor(a)}<b>${fmt(totals[a])}</b></span></div>`).join('')}</div>
      <div class="pickerTools line"><label class="search">${icon('search')}<input type="search" id="findSessionFolder" placeholder="搜索项目或工具" aria-label="搜索项目或工具"></label>
        <span id="matchCount"></span><button id="pickManually">${icon('folder')}打开文件夹</button></div>
      <div class="catalogList scroll" id="catalogList"></div>
      <div class="pickerFoot line">
        <div><strong id="selectionCount"></strong><small id="catalogNote" role="status"></small></div>
        <button class="secondary" id="findPatterns">提炼共同经验</button>
        <button class="primary" id="importSelected">${icon('down')}导入所选会话</button>
      </div></section>`;
    const note = $('catalogNote'), submit = $('importSelected'), list = $('catalogList');
    note.textContent = notice || (errors ? `${errors} 个来源读取失败。` : '') +
      (skipped ? `${fmt(skipped)} 条来源未定位到可用目录。 ` : '');
    const picker = feed.querySelector('.sessionPicker');
    const extract = $('findPatterns');
    const selectedFolders = () => [...selected].map(i => folders[i]);
    function allowExtraction() {
      const chosen = selectedFolders();
      extract.disabled = !chosen.every(f => f.imported) || new Set(chosen.map(f => f.repository)).size < 2;
    }
    $('savedPatterns').onclick = () => showPatterns(picker, seq, []);
    extract.onclick = () => showPatterns(picker, seq, selectedFolders().map(f => f.path));
    $('leaveCatalog').onclick = () => back().catch(showError);
    $('findSessionFolder').value = term;
    const rescan = (msg='', omit=null) => showCatalog(msg, selectedFolders().map(f=>f.path).filter(p=>p!==omit), expanded, $('findSessionFolder').value);
    $('rescanSessions').onclick = () => rescan();
    extract.title = '只勾选已导入的目录，至少来自两个不同仓库';
    $('pickManually').onclick = pickFolder;
    function updateCount() {
      const count = [...selected].reduce((n,i) => n + folders[i].sessions, 0);
      $('selectionCount').textContent = selected.size ? `已选 ${selected.size} 个目录 · ${fmt(count)} 个会话` : '未选择目录';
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
          ${term ? '' : `<input type="checkbox" aria-label="选择整个仓库 ${esc(repo)}" data-repo="${indices[0]}">`}
          ${icon('folder')} <span>${esc(repo.split(/[\\/]/).pop())} · ${fmt(count)} 个会话</span>
          ${term ? '' : `<button data-group-index="${indices[0]}" aria-expanded="${!!open}">${open ? '收起' : '展开'} ${indices.length} 个目录 ${icon(open ? 'up' : 'down')}</button>`}
        </div>` : '';
        const visible = indices.length===1 || open ? rows : [];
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
            ${f.imported ? '<small>已导入</small>' : ''}
            ${f.imported && scheduled.includes(f.path) ? '<small>需先关闭定时同步才能撤回</small>' : f.imported ? `<button class="detach" data-detach="${i}" title="撤回本目录的会话证据">撤回</button>` : ''}
          </div>`;
        }).join('');
      }).join('') || empty('search',term ? '没有匹配的目录' : errors ? '部分来源读取失败，请检查权限' : '未找到可导入的会话', '仅使用 Cursor 时，请先打开项目文件夹，再重新扫描。');
      markGroups();
      $('matchCount').textContent = `${found} 个目录`;
    }
    $('findSessionFolder').oninput = render;
    function markGroups() {
      for (const box of list.querySelectorAll('[data-repo]')) {
        const rows = groups.get(folders[+box.dataset.repo].repository);
        box.checked = rows.every(i => selected.has(i));
        box.indeterminate = !box.checked && rows.some(i => selected.has(i));
      }
    }
    list.onchange = e => {
      if (e.target.matches('[data-repo]')) {
        const rows = groups.get(folders[+e.target.dataset.repo].repository);
        for (const i of rows) e.target.checked ? selected.add(i) : selected.delete(i);
        render();
        updateCount();
        return;
      }
      if (!e.target.matches('[data-dir]')) return;
      const i = +e.target.dataset.dir;
      if (e.target.checked) selected.add(i);
      else selected.delete(i);
      markGroups();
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
      if (!confirm(`撤回「${folder.name}」所有批次的非归档会话证据？依赖这些来源的记忆可能失去依据。历史搜索将不再展示这些消息。保留本地原文件和审核记录，下次导入可恢复。`)) return;
      try {
        const result = await api('detach_sessions',{path:folder.path});
        if (seq === feedSeq) rescan(`已撤回 ${result.withdrawn} 个会话来源。`,folder.path);
      } catch (e) { note.textContent = e.message; }
    };
    function busy(value) {
      list.inert = value;
      $('leaveCatalog').disabled = $('recentBatch').disabled = value;
      extract.disabled = $('savedPatterns').disabled = value;
      $('rescanSessions').disabled = $('pickManually').disabled = value;
      submit.disabled = value || !selected.size;
    }
    const results = new Map();
    async function track(progress) {
      busy(true);
      while (progress.running) {
        $('selectionCount').textContent = `正在导入 · ${progress.results.length} / ${progress.total} 个目录`;
        note.textContent = progress.files
          ? `${progress.current} · ${fmt(progress.processed)} / ${fmt(progress.files)} 个来源 · 累计新增 ${fmt(progress.messages)} 条消息`
          : '';
        await new Promise(resolve => setTimeout(resolve, progress.processed ? 250 : 100));
        if (seq !== feedSeq) return;
        progress = await api('session_progress');
      }
      if (seq !== feedSeq) return;
      for (const r of progress.results) results.set(r.path,r);
      const rows = [...results.values()];
      $('leaveCatalog').disabled = false;
      $('recentBatch').hidden = true;
      $('findSessionFolder').value='';
      $('matchCount').textContent='本次导入结果';
      $('pickManually').hidden=true;
      selected.clear();
      folders.forEach((f,i)=>{ if(results.has(f.path)) selected.add(i); });
      list.inert = false;
      list.innerHTML = rows.map((r,i) => `<div class="catalogRow"><div class="catalogName">
        <b>${esc(r.path)}</b><small>${esc(r.error || [
          `新增 ${fmt(r.messages)} 条消息`, r.unchanged && `${r.unchanged} 个来源未变`,
          r.skipped && `跳过 ${r.skipped} 条消息`, r.unfinished && `${r.unfinished} 个来源未完成`,
          r.withdrawn && `撤回 ${r.withdrawn} 个来源`, r.errors && `${r.errors} 个来源读取失败`
        ].filter(Boolean).join(' · '))}</small></div>
        ${r.bound ? `<button data-review="${i}">查看原话并提炼</button>` : ''}</div>`).join('');
      list.onclick = e => {
        const b=e.target.closest('[data-review]');
        if (b) reviewSession(picker,rows[+b.dataset.review].path);
      };
      const sum = field => rows.reduce((n,r) => n + (r[field] || 0), 0);
      const failed = rows.filter(r => r.error || r.errors);
      const warning = failed.length ? ` · ${failed.length} 个目录有错误` : '';
      $('selectionCount').textContent = `写入 ${fmt(sum('messages'))} 条消息 · ${fmt(sum('unchanged'))} 个来源无变化${warning}`;
      note.textContent = failed.length ? failed.map(r => r.path + ' 读取失败').join('，') : '';
      for (const f of folders) {
        const result=results.get(f.path);
        if (result) f.imported = !!result.bound;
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
      $('rescanSessions').textContent='继续导入';
      $('rescanSessions').onclick=()=>showCatalog();
      $('retryFailed')?.remove();
      if (failed.length) {
        const retry=document.createElement('button');
        retry.id='retryFailed';
        retry.textContent='只重试失败目录';
        retry.onclick=async()=>{
          retry.disabled=true;
          try {
            const chosen=folders.filter(f=>failed.some(r=>r.path===f.path && r.snapshot===f.snapshot));
            if (chosen.length!==failed.length) throw new Error('会话范围已变化，请继续导入并重新确认');
            await start(chosen);
          }
          catch (e) { note.textContent=e.message; retry.disabled=false; $('leaveCatalog').disabled=$('rescanSessions').disabled=false; list.inert=false; submit.disabled=false; }
        };
        submit.before(retry);
      }
      $('findSessionFolder').disabled = true;
    }
    function fail(err) {
      if (seq !== feedSeq) return;
      busy(false);
      updateCount();
      note.textContent = err.message;
    }
    async function start(chosen) {
      if (!chosen.length) throw new Error('目录已变化，请继续导入并重新确认');
      busy(true);
      const paths=chosen.map(f=>f.path), snapshot=Object.fromEntries(chosen.map(f=>[f.path,f.snapshot]));
      await track(await api('import_sessions',{paths,snapshot}));
    }
    submit.onclick = async () => {
      busy(true);
      try {
        await start(selectedFolders());
      } catch (e) { fail(e); }
    };
    render();
    updateCount();
    if (batch.running) track(batch).catch(fail);
    else if (batch.results.length) {
      $('recentBatch').hidden=false;
      $('recentBatch').onclick=()=>track(batch).catch(fail);
    }
  } catch (e) {
    if (seq !== feedSeq) return;
    feed.innerHTML = `<section class="startCard"><p role="alert">${esc(e.message)}</p><button id="retryCatalog">返回</button></section>`;
    $('retryCatalog').onclick = () => back().catch(showError);
  }
}

async function reviewSession(picker,path) {
  const panel=document.createElement('section');
  panel.className='sessionPicker sessionReview';
  panel.innerHTML=`<div class="pickerHeading line"><h1>从原话提炼项目记忆</h1><button>返回导入结果</button></div>
    <p>仅此目录 · ${esc(path)}</p><div class="catalogList scroll"></div><div role="status"></div>`;
  picker.replaceWith(panel);
  panel.querySelector('button').onclick=()=>panel.replaceWith(picker);
  const list=panel.querySelector('.catalogList'), status=panel.lastElementChild;
  const drafts=new Map();
  async function load(offset) {
    try {
      const {items,more}=await api('session_records',{paths:[path],search:'',offset});
      list.innerHTML=items.map((r,i)=>`<details class="patternCard"><summary>${esc(r.agent)} · ${esc(r.quote.slice(0,80))}</summary>
        <p>${esc(r.quote)}${r.truncated?'…':''}</p>
        <select aria-label="记忆类型"><option value="decision">技术决策</option><option value="constraint">项目约束</option><option value="preference">用户偏好</option><option value="procedural">操作方法</option></select>
        <textarea aria-label="项目记忆" placeholder="写下下次要记得的事">${esc(drafts.get(r.occurrence)?.text||'')}</textarea>
        <button class="primary" data-save="${i}">采纳为项目记忆</button></details>`).join('') || '没有可用的用户原话。';
      for(const b of list.querySelectorAll('[data-save]')) {
        const r=items[+b.dataset.save], input=b.previousElementSibling;
        const kind=input.previousElementSibling;
        kind.value=drafts.get(r.occurrence)?.kind || 'decision';
        kind.onchange=input.oninput=()=>drafts.set(r.occurrence,{text:input.value,kind:kind.value});
        b.onclick=async()=>{
          if (!input.value.trim()) { input.focus(); return; }
          b.disabled=true;
          try {
            const {id}=await api('save_project_memory',{source:[r.document,r.occurrence],content:input.value,kind:kind.value},r.workspace);
            goToProject(r.workspace,{id,state:'active',summary:true});
          } catch(e) { status.textContent=e.message; b.disabled=false; }
        };
      }
      for (const [text,show,next] of [['上一页',offset>0,offset-20],['下一页',more,offset+20]]) {
        if (!show) continue;
        const b=document.createElement('button');
        b.textContent=text; b.onclick=()=>load(next); list.append(b);
      }
    } catch(e) { status.textContent=e.message; }
  }
  await load(0);
}

async function showPatterns(picker, seq, paths) {
  const saved = !paths.length;
  const panel = document.createElement('section');
  panel.className = 'sessionPicker patterns';
  panel.innerHTML = `<div class="pickerHeading line">
    <h1>${saved ? '跨项目记忆' : '共同经验'}</h1>
    ${saved ? '' : '<button id="clusterPatterns" title="使用本机向量与重排模型查找相似原句" aria-pressed="false">本机语义聚类</button><button id="verifyPatterns" title="使用本机向量和对话模型核对相同约定、临时要求与冲突" aria-pressed="false">本机核对</button>'}
    <button id="backToPicker">返回会话目录</button>
    </div>
    <div class="catalogList scroll" id="patternList"></div>
    <div class="pickerFoot" id="patternNote" role="status"></div>`;
  picker.replaceWith(panel);
  const list = $('patternList'), note = $('patternNote');
  $('backToPicker').onclick = () => panel.replaceWith(picker);
  const cluster = panel.querySelector('#clusterPatterns');
  const check = panel.querySelector('#verifyPatterns');
  let semantic = false, verify = false;
  if (check) check.onclick = () => refresh('session_patterns', {paths, semantic:!verify, verify:!verify});
  if (cluster) cluster.onclick = () => refresh('session_patterns', {paths, semantic:!semantic});
  const kinds = {preference:'偏好',decision:'决策',constraint:'约束',procedural:'工作方法'};
  const filename = path => path.split(/[\\/]/).pop();
  async function refresh(op, args) {
    list.inert = true;
    if (cluster) cluster.disabled = check.disabled = true;
    note.textContent = args.verify ? '正在本机核对约定…' : args.semantic ? '正在本机聚类…' : '正在核对来源…';
    try {
      let result = await api(op, args);
      while (result.discovery?.checking) {
        await new Promise(resolve => setTimeout(resolve, 500));
        if (seq !== feedSeq || !panel.isConnected) return;
        // Poll with a read, never replay an approval or rejection.
        result = await api('session_patterns', {paths, semantic:true, verify:true});
      }
      const {items, projects = [], grants = [], discovery} = result;
      if (cluster) {
        verify = !!discovery?.verify && !discovery.unavailable;
        semantic = !!discovery && !discovery.verify;
        check.setAttribute('aria-pressed', String(verify));
        check.textContent = verify ? '仅看相同原句' : '本机核对';
        cluster.setAttribute('aria-pressed', String(semantic));
        cluster.textContent = semantic ? '仅看相同原句' : '本机语义聚类';
      }
      function sharing(item, i) {
        if (!saved) return '';
        const targets = projects.filter(p => !item.group || item.group.members.includes(p));
        const active = grants.filter(g => g.key === item.key);
        return `<div class="patternGrant">
          ${active.map(g => `<div><b>${esc(g.channel.toUpperCase())} · ${esc(g.target)}</b>
            <div>${g.semantic ? '关键词 + 本机语义' : '仅关键词'} · ${esc(g.condition)} → ${esc(g.summary)} · 送达 ${g.deliveries} 次</div>
            <small>决策主题 · ${esc(g.topic)}${g.overridden ? ' · 项目组优先，已暂停' : ''}</small>
            ${g.conflict ? `<aside>已暂停 · 与“${esc(g.conflicting_summary)}”冲突</aside>` : ''}
            <button data-ungrant="${esc(g.reference)}">撤销授权</button></div>`).join('')}
          <details ${item.state === 'suspended' ? 'hidden' : ''}><summary>授权给 Agent</summary>
          <label>目标项目<select name="target"><option value="">选择项目</option>${targets.map(t=>`<option>${esc(t)}</option>`).join('')}</select></label>
          <label>渠道<select name="channel"><option value="mcp">MCP · Codex / Claude Code</option><option value="cli">CLI</option><option value="hook">Hook</option></select></label>
          <label>任务关键词<input name="condition" maxlength="64" placeholder="例如，交付验收"></label>
          <label>匹配方式<select name="semantic"><option value="false">仅关键词</option><option value="true">关键词 + 本机双语语义</option></select></label>
          <label>决策主题<input name="topic" maxlength="64" placeholder="可选"></label>
          <label>脱敏摘要<input name="summary" maxlength="160"></label>
          <button data-grant="${i}">授权召回</button>
          </details></div>`;
      }
      function scope(item, i) {
        if (!item.group) return '';
        const members = item.group.members;
        const options = [...new Set([...members,...projects])];
        return `<details class="patternGroup"><summary>项目组（${members.length}）</summary>
          ${options.map((path,j) => `<button data-pattern="${i}" data-member="${j}" title="${esc(path)}">
            ${members.includes(path) ? '移出' : '加入'} · ${esc(filename(path))}</button>`).join('')}</details>`;
      }
      if (seq !== feedSeq || !panel.isConnected) return;
      const warnings = (discovery?.conflicts || []).map(([left, right]) =>
        `<article class="patternCard"><small>可能冲突</small><aside>${esc(left)}</aside><aside>${esc(right)}</aside></article>`).join('');
      list.innerHTML = warnings + items.map((item, i) => `<article class="patternCard">
        <div class="line"><small>${verify ? '共同约定' : item.semantic ? '相似表述' : kinds[item.kind]}${saved ? (item.group ? '' : ' · 个人') : ` · ${item.evidence.length} 个项目`}</small>
          ${saved ? scope(item,i) : `<small>${item.state === 'active' ? '已采纳' : item.state === 'lead' ? '待项目采纳' : '待审核'}</small>`}</div>
        <h2>${esc(item.content)}</h2>
        ${item.evidence.map((e,j) => `<div class="patternSource">
          ${agentIcon(e.agent)}<span><b title="${esc(e.project)}">${esc(filename(e.project))}</b> · ${actor(e.agent)}${e.memory ? ` · #${e.memory}` : ''}
          <button class="link" data-pattern="${i}" data-context="${j}" title="${esc(e.path)} · ${esc(e.position)}">查看上下文</button>
          ${saved && e.quote === item.content ? '' : `<q>${esc(e.quote)}</q>`}
          ${e.memory ? '' : `<button class="link" data-pattern="${i}" data-local="${j}">采纳为项目记忆</button>`}</span></div>`).join('')}
        ${sharing(item,i)}<div class="patternActions">${saved ? `<button data-revoke="${i}">撤销采纳</button>` :
          item.state === 'active' ? '' : `<button data-decline="${i}">忽略</button>${item.state === 'lead' ? '' : `<button data-accept="${i}" data-group>采纳到来源项目组</button><button class="primary" data-accept="${i}">采纳为个人记忆</button>`}`}</div>
      </article>`).join('') || empty('inbox',saved ? '暂无已采纳的跨项目记忆' : '没有可审核的共同经验',
        '');
      note.textContent = discovery?.unavailable ? (discovery.verify ? '未完成核对，请检查本机对话和向量模型' : '本机向量模型不可用，仅显示相同原句') :
        discovery?.truncated ? '已优先核对最相关的候选' :
        discovery && discovery.total > discovery.considered ? `已聚类 ${discovery.considered} / ${discovery.total} 条候选` : '';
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
          if (confirm(`在 ${source.project} 采纳「${source.quote}」？该项目的 Agent 将可以召回这条摘要。`))
            refresh('confirm_pattern_source', {paths,semantic,verify,key:item.key,occurrence:source.occurrence});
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
        refresh('review_pattern', {paths, semantic, verify, key:items[accept ?? decline].key, approve:accept != null, grouped:b.hasAttribute('data-group')});
      };
      list.inert = false;
    } catch (e) {
      list.inert = false;
      note.textContent = e.message;
    } finally {
      if (cluster) cluster.disabled = check.disabled = false;
    }
  }
  await refresh(saved ? 'saved_patterns' : 'session_patterns', saved ? {} : {paths});
}
