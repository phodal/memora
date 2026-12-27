let syncTimer, checkedAt, organizedAt;
async function syncStatus(minutes) {
  clearTimeout(syncTimer);
  const s = await api('sync_settings', { minutes });
  const failed = s.error || s.failures;
  const label = s.running ? '正在导入…' : !s.minutes ? '未开启'
    : failed ? '同步未完成' : s.checked ? '上次同步 · ' + time(s.checked) : '等待首次同步';
  $('syncDot').hidden = !s.minutes;
  $('syncDot').classList.toggle('failed', !!failed);
  $('connections').title = '后台同步与 Agent 接入 · ' + label;
  if ($('syncSummary')) {
    $('syncSummary').textContent = label;
    $('syncDetail').textContent = s.error || (s.failures ? s.failures + ' 个来源未能导入，请检查访问权限。'
      : s.checked ? `上次导入 ${fmt(s.observations)} 条记录，移除 ${fmt(s.withdrawn)} 个失效来源。`
      : '同步仅读取本项目的规则和本机会话，新增内容需要审核。');
    $('autoBrief').disabled = !s.minutes;
    $('autoBrief').checked = !!s.auto;
    $('autoStatus').textContent = s.organizing ? organizeProgress(s) : !s.auto ? '开启同步后可选。仅生成待审建议，不自动采纳。'
      : s.auto.failure || (s.auto.dirty ? '等待同步完成及由 Memora 启动的对话模型就绪' :
        '上次整理 · ' + time(s.auto.completed));
    for (const button of $('intervals').children)
      button.setAttribute('aria-pressed', +button.dataset.minutes === s.minutes);
  }
  if (s.minutes || s.running) {
    syncTimer = setTimeout(() => syncStatus().catch(showError), s.running || s.organizing || !s.checked ? 2000 : 10000);
  }
  const organized = organizedAt !== undefined && s.auto?.completed && organizedAt !== s.auto.completed;
  organizedAt = s.auto?.completed ?? null;
  const updated = checkedAt !== undefined && s.checked && checkedAt !== s.checked;
  checkedAt = s.checked;
  if (organized || (updated && (s.observations || s.withdrawn))) {
    projects = (await api('projects')).projects;
    if (!$('brief').hidden && !marked.size && !document.querySelector('.quotes:not([hidden])')) {
      await readBrief();
    }
    if (!$('dialog').open) toast(organized ? '后台整理完成，请查看项目记忆' : '项目记录已变化，打开资料库查看');
  }
}

$('connections').onclick = () => {
  const dialog = $('dialog');
  if (dialog.open) return;
  const project = projects.find((p) => p.id === projectId);
  dialog.innerHTML = `<section class="connectPanel">
    <div class="line"><h2>同步与接入</h2><button id="closeSetup" aria-label="关闭">${icon('x')}</button></div>
    <div class="meta">${icon('folder')}<span title="${esc(project.path)}">${esc(projectLabel(project))}</span></div>
    <div class="setupHead"><b>后台同步</b><small id="syncSummary" role="status"></small></div>
    <div class="choices" id="intervals">${[0,1,5,15,60].map(n =>
        `<button data-minutes="${n}">${n ? n === 60 ? '每小时' : n + ' 分钟' : '关闭'}</button>`).join('')}</div>
    <p id="syncDetail"></p>
    <small>开启后立即检查。工作台运行时定期导入，关闭后不再启动新任务。</small>
    <div class="setupHead"><label><input type="checkbox" id="autoBrief" disabled> 有变化时自动整理</label><button id="openModels">管理本地模型</button></div>
    <small id="autoStatus"></small>
    <div class="setupHead"><b>Agent 接入</b><small>MCP · stdio</small></div>
    ${clientChoices()}
  </section>`;
  dialog.showModal();
  $('closeSetup').onclick = () => dialog.close();
  const error = (e) => { if ($('setupError')) $('setupError').textContent = e.message; };
  $('openModels').onclick = openSettings;
  $('autoBrief').onchange = async e => {
    $('autoBrief').disabled = true;
    try {
      await api('auto_settings', {enabled:e.target.checked});
    } catch (err) { error(err); }
    await syncStatus().catch(error);
  };
  $('intervals').onclick = (e) => {
    const button = e.target.closest('[data-minutes]');
    if (!button) return;
    $('setupError').textContent = '';
    syncStatus(+button.dataset.minutes).catch(error);
  };
  syncStatus().catch(error);

  setupClients(false);
};

function clientChoices() {
  return `<div id="clients" class="choices">${['codex','claude','cursor'].map(id =>
      `<button data-client="${id}">${agentIcon(id)}${actor(id)}</button>`).join('')}</div>
    <div id="clientSetup"></div><div class="error" id="setupError" role="alert"></div>`;
}

function setupClients(contextOnly) {
  const alert = $('setupError');
  const error = err => { alert.textContent = err.message; };
  const tool = contextOnly ? 'code.task' : 'memory.list';
  const server = contextOnly ? 'memora_context' : 'memora';
  async function configure(client, install = false) {
    const panel = $('clientSetup');
    $('setupError').textContent = '';
    for (const b of $('clients').children) b.setAttribute('aria-pressed', b.dataset.client === client);
    panel.textContent = '正在检查项目配置…';
    const info = await api('connection', { client, install, context_only: contextOnly });
    if (!panel.isConnected || document.querySelector('#clients [aria-pressed=true]')?.dataset.client !== client) return;
    const matching = info.state === 'matching', existing = info.state === 'existing';
    panel.innerHTML = `<div class="setupHead"><code>${esc(info.file)}</code><small>${matching ? '配置匹配' : existing ? '已有配置' : '未创建'}</small></div>
      ${matching ? `<p>重载 Agent 后调用 ${tool}。</p>`
        : existing ? `<p>已有文件不会被覆盖。请手动合并 ${server}。</p>` : ''}
      <p>${contextOnly ? '可检索代码、提交、知识与已采纳记忆。Agent 可能将结果发给模型服务商。'
        : 'Agent 可读取已采纳记忆，写入的建议需审核。'}</p>
      <details><summary>查看配置</summary><pre tabindex="0">${esc(info.config)}</pre></details>
      <small>仅连接可信 Agent。配置含本机路径，请勿提交。</small>
      <div class="setupHead"><small role="status">${info.last_call ? '客户端最近调用 · ' + time(info.last_call) : '暂无调用'}</small><button id="checkClient">${icon('refresh')}刷新</button></div>
      <div class="buttons"><button class="secondary" id="copyConfig">复制配置</button>${info.state === 'missing' ? '<button class="primary" id="installClient">创建项目配置</button>' : ''}</div>`;
    $('copyConfig').onclick = () => copy(info.config);
    $('checkClient').onclick = () => configure(client).catch(error);
    if ($('installClient')) $('installClient').onclick = () => configure(client, true).catch(error);
  }
  $('clients').onclick = (e) => {
    const button = e.target.closest('[data-client]');
    if (button) configure(button.dataset.client).catch(error);
  };
  configure('codex').catch(error);
}
