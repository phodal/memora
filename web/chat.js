let provider = 'local',
  availableAgents = [],
  dockState,
  mode = 'Minimized',
  conversation = { messages: [] },
  chatTimer,
  chatSeq = 0,
  attachmentSeq = 0,
  reference = null,
  external = false,
  switching = false;
const wideDock = matchMedia('(min-width: 1100px)');
async function changeDock(type) {
  const event = type ? { type, started: conversation.messages.length > 0 } : null;
  const result = await api('dock', { dock: dockState, event, wide: wideDock.matches });
  dockState = result.dock;
  mode = result.view;
  document.body.dataset.dock = mode;
  if (window.memoraDesktop) window.ipc.postMessage(mode === 'Minimized' ? 'dock:closed' : 'dock:open');
  $('chatOpen').hidden = mode !== 'Minimized';
  $('dock').hidden = mode === 'Minimized';
  $('unfold').hidden = !['SingleRow', 'TwoRow'].includes(mode);
  $('shrink').hidden = mode !== 'Popup';
  $('side').hidden = !wideDock.matches;
  if (type && mode !== 'Minimized') $('draft').focus();
  if (['SingleRow', 'TwoRow'].includes(mode)) $('chatContext').open = false;
  $('transcript').scrollTop = $('transcript').scrollHeight;
}
function toggleChat() {
  if(window.memoraDesktop)return window.ipc.postMessage('native:toggle');
  changeDock(mode === 'Minimized' ? 'Open' : 'Minimize').catch(showError);
}
async function toggleChatPanel() {
  if (mode !== 'Minimized') return changeDock('Minimize');
  await changeDock('Open');
  return changeDock('ShowSidePanel');
}
function initChat() {
  if (window.memoraDesktop) window.ipc.postMessage('dock:closed');
  $('chatTitle').textContent = projectId
    ? projectLabel(projects.find((p) => p.id === projectId))
    : 'Memora';
  $('chatOpen').hidden = false;
  $('contextMode').innerHTML = opts(
    projectId
      ? { recall: '项目检索', timeline: '决策历史', off: '不附加' }
      : { off: '不附加', personal: '个人收藏' },
  );
  if(!window.memoraDesktop)return chatAction('read');
}
wideDock.onchange = () => {if(!window.memoraDesktop)changeDock().catch(showError)};
$('chatOpen').onclick = $('hideChat').onclick = toggleChat;
$('side').onclick = () => changeDock(mode === 'SidePanel' ? 'ShowPopup' : 'ShowSidePanel').catch(showError);
for (const [id, event] of Object.entries({ shrink: 'Shrink', unfold: 'Expand', full: 'ToggleFullscreen' }))
  $(id).onclick = () => changeDock(event).catch(showError);
document.addEventListener('keydown', (e) => {
  if ($('dialog').open || e.isComposing) return;
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'j') {
    e.preventDefault();
    toggleChat();
  }
  if (e.key === 'Escape' && mode !== 'Minimized')
    changeDock(mode === 'Fullscreen' ? 'Escape' : 'Minimize').catch(showError);
});
$('grip').onpointerdown = (e) => $('grip').setPointerCapture(e.pointerId);
$('grip').onpointermove = (e) => {
  if ($('grip').hasPointerCapture(e.pointerId))
    document.body.style.setProperty(
      '--dockW',
      Math.max(345, Math.min(innerWidth - 750, innerWidth - e.clientX)) + 'px',
    );
};
function tryButton(id) {
  return `<button class="askNote" data-ask="${Number(id)}">${icon('star')}在本机对话试用</button>`;
}
function attachNote(id, content = '') {
  ++attachmentSeq;
  reference = id;
  $('reference').hidden = !id;
  $('reference').textContent = id ? `× ${content.trim()}` : '';
  $('reference').title = '只附上这条记忆的正文。点击移除';
  updateContext();
}
$('reference').onclick = () => attachNote(null);
async function tryMemory(id) {
  if (window.memoraDesktop) return window.ipc.postMessage('native:ask:' + id);
  if (switching || conversation.running || conversation.configuring) return toast('请先等待当前对话完成');
  if (external && $('draft').value.trim()) return toast('切换到本机对话前，请先处理外部 Agent 草稿');
  if (provider !== 'local') await selectAgent('local');
  if (external || provider !== 'local') return;
  const seq = ++attachmentSeq, project = projectId;
  const question = '这条项目记忆要求我怎么做？请简短回答并注明依据。';
  const result = await api('chat', { agent: provider, action: { type: 'preview', question, scope: 'off', reference: id } });
  if (seq !== attachmentSeq || project !== projectId || external || switching || provider !== 'local' || result.explicit !== id) return;
  $('toast').hidden = true;
  attachNote(id, result.text);
  if (!$('draft').value.trim()) $('draft').value = question;
  if (mode === 'Minimized') await changeDock('Open');
  if (['SingleRow', 'TwoRow'].includes(mode)) await changeDock('Expand');
  resizeDraft();
  $('draft').focus();
}
document.addEventListener('click', (e) => {
  const b = e.target.closest('[data-ask]');
  if (b) tryMemory(+b.dataset.ask).catch(showError);
});
function selectedSources() {
  return [...$('taskInputs').querySelectorAll('input:checked')].map(input => input.value);
}
function updateContext() {
  $('contextMode').hidden = external || !!reference;
  const recall = !external && !reference && projectId && $('contextMode').value === 'recall';
  $('chatContext').hidden = !recall;
  $('taskInputs').disabled = !recall || conversation.running;
  const sources = selectedSources();
  const memoryOnly = sources.length === 1 && sources[0] === 'approved_memory';
  $('taskIntent').disabled = memoryOnly;
  const names = sources.map(key => ({ approved_memory: '已采纳记忆', code: '代码', history: '提交', knowledge: '知识' })[key]);
  $('contextLabel').textContent = `来源 · ${names.join('、') || '请选择'} · ${$('chatBudget').value || '—'} B`;
}
$('contextMode').onchange = $('taskInputs').oninput = updateContext;
$('chatContext').ontoggle = () => {
  if ($('chatContext').open && ['SingleRow', 'TwoRow'].includes(mode)) changeDock('Expand').catch(showError);
};
function questionData() {
  const question = $('draft').value.trim();
  if (!question) throw Error('请先输入问题');
  const scope = external || reference ? 'off' : $('contextMode').value;
  const args = { question, reference: external ? null : reference, scope };
  if (scope === 'recall') {
    const sources = selectedSources();
    if (!sources.length) throw Error('请至少选择一个来源');
    if (!$('chatBudget').checkValidity()) throw Error('预算需为 1024 至 32768 字节的整数');
    args.options = { sources, intent: $('taskIntent').disabled ? 'auto' : $('taskIntent').value, budget: +$('chatBudget').value };
  }
  return args;
}
$('previewChat').onclick = async () => {
  const dialog = $('dialog');
  try {
    if (external || switching || reference) return;
    const args = questionData();
    dialog.innerHTML = `<h2>本次附件 · 本机预览</h2><p role="status">正在检索…</p>
      <pre class="preview" hidden></pre><div class="buttons"><button>返回对话</button></div>`;
    const close = dialog.querySelector('button');
    close.onclick = () => dialog.close();
    dialog.showModal();
    try {
      const result = await api('chat', { agent: provider, action: { type: 'preview', ...args } });
      if (!dialog.open || !dialog.contains(close)) return;
      dialog.querySelector('p').textContent = '尚未发送。发送时会按最新资料重新检索。';
      const preview = dialog.querySelector('pre');
      preview.hidden = false;
      preview.textContent = result.text || '没有匹配的资料';
    } catch (e) {
      if (dialog.contains(close)) dialog.querySelector('p').textContent = e.message;
    }
  } catch (e) { showError(e); }
};
function formatAnswer(s) {
  return esc(s)
    .split(/^\x60\x60\x60[^\n]*\n?/m)
    .map((part, i) => {
      if (i % 2) return '<pre>' + part.trimEnd() + '</pre>';
      return part
        .replace(/^#{1,6}\s+(.+)$/gm, '<b class="subheading">$1</b>')
        .replace(/^---+$/gm, '<hr>')
        .replace(/^[-*] /gm, '• ')
        .replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
        .replace(/\x60([^\x60\n]+)\x60/g, '<code>$1</code>');
    })
    .join('');
}
function paintChat() {
  const { messages, running, error } = conversation;
  const list = $('transcript');
  const follow = list.scrollHeight - list.clientHeight - list.scrollTop < 60;
  list.innerHTML =
    messages
      .map(
        (
          m,
          index,
        ) => `<div class="question">${m.reference ? '<small>引用 #' + m.reference + '</small>' : ''}${esc(m.question)}</div>
 ${Object.values(m.tools || {})
   .map(
     ([title, status]) =>
       `<div class="chatStatus">${esc(title)} · ${{ pending: '等待中', in_progress: '执行中', completed: '完成', failed: '失败' }[status] || esc(status)}</div>`,
   )
   .join('')}
 <div class="answer">${formatAnswer(m.answer)}</div>
 ${!external && projectId && m.answer && !running && m.citations?.length ? `<button class="saveRule" data-suggest="${index}">${icon('star')} 提炼为待审建议</button>` : ''}
 ${m.citations?.length ? `<div class="refs">本次附上 ${m.citations.map((id) => `<button data-source="${id}">#${id}</button>`).join('')}</div>` : ''}`,
      )
      .join('') +
    (running ? '<div class="chatStatus">正在生成…</div>' : '') +
    (error ? `<div class="chatError">${esc(error)}</div>` : '');
  if (!messages.length)
    list.innerHTML = empty(
      'star',
      '想聊哪条记忆？',
      external
        ? '外部 Agent 可能联网或操作项目。请勿输入私人内容。'
        : projectId
          ? '默认匹配已采纳的项目记忆。可展开来源，选择代码、提交或知识，发送前先预览。'
          : '可选择附上跨项目收藏的规则。',
    );
  if (follow) list.scrollTop = list.scrollHeight;
  document.body.classList.toggle('externalAgent', external);
  $('agentName').textContent = conversation.connected ? '已连接' : running ? '连接中…' : '未连接';
  $('agentName').title = conversation.connected || '发送首条消息时连接';
  $('agentName').classList.toggle('connected', !!conversation.connected);
  const busy = running || conversation.configuring;
  $('provider').disabled = busy;
  const { modes, model } = conversation;
  const options = (model?.options || []).flatMap((o) => o.options || [o]);
  const modePicker = $('acpMode'),
    modelPicker = $('acpModel');
  modePicker.hidden = !conversation.connected || !modes?.availableModes?.length;
  modelPicker.hidden = !conversation.connected || !options.length;
  $('sessionOptions').hidden = modePicker.hidden && modelPicker.hidden;
  if (!modePicker.hidden) {
    modePicker.replaceChildren(...modes.availableModes.map((m) => new Option(m.name, m.id)));
    modePicker.value = modes.currentModeId;
    modePicker.disabled = busy;
  }
  if (!modelPicker.hidden) {
    modelPicker.replaceChildren(...options.map((m) => new Option(m.name, m.value)));
    modelPicker.value = model.currentValue;
    modelPicker.disabled = busy || !external;
  }
  updateContext();
  $('contextMode').disabled = running;
  $('chatHistory').hidden = external;
  $('chatHistory').disabled = running;
  $('provider').title =
    (conversation.connected || 'ACP') + (external ? ' · 外部进程可能联网' : ' · 仅本机');
  $('send').innerHTML = icon(running ? 'stop' : 'up');
  $('send').setAttribute('aria-label', running ? '停止' : '发送');
  $('send').disabled = conversation.configuring || (!running && !$('draft').value.trim());
  $('chatNew').disabled = !messages.length || running;
  $('chatOpen').innerHTML = icon('star') + (running ? '正在回答…' : '问 Memora') + ' <kbd>⌘ J</kbd>';
}
async function chatAction(type, extra = {}, agent = provider) {
  clearTimeout(chatTimer);
  if (['ask','clear','restore'].includes(type)) ++attachmentSeq;
  const seq = ++chatSeq;
  const result = await api('chat', { agent, action: { type, ...extra } });
  if (seq !== chatSeq) return;
  if (!availableAgents.length) {
    availableAgents = result.agents;
    for (const a of availableAgents) {
      const opt = new Option(a.name + (a.external ? ' · 外部' : ''), a.id);
      opt.disabled = a.external && !projectId;
      if (opt.disabled) opt.text += '（进入项目后可用）';
      $('provider').add(opt);
    }
  }
  provider = result.agent;
  $('provider').value = provider;
  external = result.external;
  conversation = result.chat;
  if (type === 'ask' || type === 'clear' || type === 'restore') {
    $('draft').value = '';
    $('chatContext').open = false;
    attachNote(null);
    resizeDraft();
  }
  paintChat();
  if (conversation.running || conversation.configuring)
    chatTimer = setTimeout(() => chatAction('read').catch(showError), 150);
}
$('chatNew').onclick = () => chatAction('clear').catch(showError);
function resizeDraft() {
  const d = $('draft');
  d.style.height = 'auto';
  d.style.height = Math.min(146, d.scrollHeight) + 'px';
  $('send').disabled = !conversation.running && !d.value.trim();
}
$('draft').oninput = resizeDraft;
$('draft').onkeydown = (e) => {
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (!conversation.running) $('composer').requestSubmit();
  }
};
$('composer').onsubmit = async (e) => {
  e.preventDefault();
  try {
    if (conversation.running) return await chatAction('stop');
    if (switching || conversation.configuring) return;
    if (['SingleRow', 'TwoRow'].includes(mode)) await changeDock('Expand');
    await chatAction('ask', questionData());
    $('transcript').scrollTop = $('transcript').scrollHeight;
  } catch (err) {
    showError(err);
  }
};

async function selectAgent(id) {
  switching = true;
  $('provider').disabled = true;
  $('draft').disabled = true;
  try {
    await chatAction('read', {}, id);
  } finally {
    switching = false;
    $('provider').disabled = conversation.running || conversation.configuring;
    $('draft').disabled = false;
    $('provider').value = provider;
  }
}
$('provider').onchange = async () => {
  const prior = provider;
  const chosen = availableAgents.find((a) => a.id === $('provider').value);
  if (chosen.external && ($('draft').value.trim() || reference)) {
    $('provider').value = prior;
    toast('切换到外部 Agent 前请清空草稿和引用');
    return;
  }
  await selectAgent(chosen.id).catch(showError);
};

$('transcript').onclick = async (e) => {
  const suggest = e.target.closest('[data-suggest]');
  if (suggest) return draftRule(conversation.messages[+suggest.dataset.suggest]).catch(showError);
  const id = Number(e.target.closest('[data-source]')?.dataset.source);
  if (!id) return;
  try {
    if (projectId) return await inspectMemory(id);
    const list = await api('browse', { filter: 'personal', search: '', offset: 0 });
    const item = list.items.find((m) => m.id === id);
    if (item) goToProject(item.project, item);
    else toast('请在个人收藏中查看当前规则');
  } catch (err) {
    showError(err);
  }
};
async function historyDialog() {
  const { sessions } = await api('chat', { agent: provider, action: { type: 'history' } });
  const dialog = $('dialog');
  dialog.innerHTML = `<h2>本机对话</h2><p>仅保存你选择的对话到本机数据库。恢复时会替换当前对话，下次发送时带上最近的问答。</p>
  <div class="savedChats scroll">${sessions.map((s) => `<div class="line"><button data-restore="${s.id}">${esc(s.title)} <small>${time(s.at)}</small></button><button data-delete="${s.id}">删除</button></div>`).join('') || '<p>尚未保存对话</p>'}</div>
  <div class="buttons"><button id="closeHistory">关闭</button><button id="saveChat" class="primary" ${conversation.messages.length ? '' : 'disabled'}>保存当前对话</button></div>`;
  $('closeHistory').onclick = () => dialog.close();
  $('saveChat').onclick = async () => {
    try {
      await chatAction('save');
      dialog.close();
      toast('对话已保存到本机');
    } catch (e) {
      showError(e);
    }
  };
  dialog.querySelector('.savedChats').onclick = async (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    try {
      if (b.dataset.restore) {
        await chatAction('restore', { id: +b.dataset.restore });
        attachNote(null);
        dialog.close();
        if (mode === 'TwoRow') await changeDock('Expand');
      } else if (b.dataset.delete) {
        if (!b.dataset.confirm) {
          b.dataset.confirm = '1';
          b.textContent = '确认删除';
          return;
        }
        await chatAction('delete', { id: +b.dataset.delete });
        await historyDialog();
      }
    } catch (err) {
      showError(err);
    }
  };
  if (!dialog.open) dialog.showModal();
}
$('chatHistory').onclick = () => historyDialog().catch(showError);

for (const name of ['acpMode', 'acpModel']) {
  $(name).onchange = () =>
    chatAction('configure', { model: name === 'acpModel', value: $(name).value }).catch((e) => {
      paintChat();
      showError(e);
    });
}
async function draftRule(turn) {
  const details = await Promise.all(turn.citations.map((id) => api('detail', { id })));
  const sources = new Set();
  const targets = [];
  for (const d of details) {
    if (!['active', 'pending', 'source'].includes(d.memory.state)) continue;
    if (d.observations.length) {
      for (const id of d.observations) sources.add(id);
      if (d.memory.state === 'active') targets.push(d.memory);
    } else if (d.evidence.some((e) => e.live && e.path !== 'proposal')) sources.add(d.memory.id);
  }
  if (!sources.size) return toast('没有可用的原始出处，请重新引用记忆');
  const originals = await Promise.all([...sources].map((id) => api('detail', { id })));
  const dialog = $('dialog');
  dialog.innerHTML = `<h2>提炼为待审建议</h2><p>编辑为一条规则，再勾选直接支持它的原文。提交后仍需审核。</p>
    <textarea id="ruleBody" rows="5" aria-label="建议正文">${esc(turn.answer)}</textarea>
    <div class="ruleSources">${originals.map(({ memory: m }) => `<label><input type="checkbox" value="${m.id}"><span>#${m.id} · ${esc(m.content)}</span></label>`).join('')}</div>
    <select id="replaceRule" aria-label="替换规则"><option value="">新增建议</option>${targets.map((m) => `<option value="${m.id}">替换 #${m.id} · ${esc(m.content.slice(0, 35))}</option>`).join('')}</select>
    <div role="alert" class="error"></div>
    <div class="buttons"><button id="discard">取消</button><button class="primary" id="suggest">提交审核</button></div>`;
  $('discard').onclick = () => dialog.close();
  $('suggest').onclick = async () => {
    const ids = Array.from(dialog.querySelectorAll('input:checked'), (x) => +x.value);
    const content = $('ruleBody').value.trim();
    if (!ids.length || !content) {
      dialog.querySelector('.error').textContent = '请填写建议并勾选出处';
      return;
    }
    try {
      const replaces = Number($('replaceRule').value) || null;
      const { id } = await api('suggest', { ids, content, replaces });
      dialog.close();
      if (notebook?.run) {
        shelf = replaces ? 'conflict' : 'pending';
        if (['Popup', 'Fullscreen'].includes(mode)) await changeDock('Minimize');
        await showBrief();
        document.querySelector(`[data-note="${id}"]`)?.scrollIntoView({ block: 'center' });
      } else await inspectMemory(id);
      toast('已提交审核，尚未生效');
    } catch (e) {
      dialog.querySelector('.error').textContent = e.message;
    }
  };
  dialog.showModal();
}
