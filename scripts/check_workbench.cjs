// Run after cargo build --locked. Uses a temporary home, project and model catalog.
const assert = require('node:assert/strict');
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const { once } = require('node:events');
const { tmpdir } = require('node:os');
const { join, resolve } = require('node:path');
const { pathToFileURL } = require('node:url');
const { createInterface } = require('node:readline');
const { chromium } = require('playwright');

async function checkEvidenceViews(browser, home) {
  const root = join(home, 'evidence');
  fs.mkdirSync(root);
  fs.writeFileSync(join(root, 'guide.md'), '# Invoice policy\n\nSee `ledger.rs::issue`.\n');
  const source = 'fn issue() { record(); } // </script><b>source</b>';
  fs.writeFileSync(join(root, 'ledger.rs'), source + '\nfn record() {}\n');
  execFileSync('git', ['init', '-q'], { cwd: root });
  execFileSync('git', ['add', '.'], { cwd: root });
  const page = await browser.newPage({ offline: true, viewport: { width: 1280, height: 800 } });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => { if (!r.url().startsWith('file:')) errors.push(r.url()); });
  async function open(name, ...args) {
    const html = join(home, name + '.html');
    execFileSync('target/debug/memora', ['--home', home, '--db', join(home, 'graph.db'),
      '--project', root, 'graph', ...args, '--html', html]);
    await page.goto(pathToFileURL(html).href);
  }
  await open('route', 'path', 'Invoice policy', 'record', '--weighted', '--with-source');
  assert.equal(await page.locator('#entities .card').count(), 3);
  await page.selectOption('#filter', 'CALLS');
  await page.click('#list');
  assert.equal(await page.locator('#rows .row:visible').count(), 1);
  assert.equal(await page.locator('#detail pre').textContent(), source);
  assert.equal(await page.locator('#detail pre b').count(), 0);
  await page.setViewportSize({width: 390, height: 844});
  await page.click('#diagram');
  await page.click('#fit');
  assert(await page.locator('body').evaluate(e => e.scrollWidth <= e.clientWidth + 1));
  await open('context', 'query', '--seed', 'Invoice policy', '--direction', 'out', '--depth', '2');
  await page.selectOption('#filter', 'REFERENCES');
  assert.match(await page.locator('#detail').textContent(), /guide\.md:3/);
  assert.equal(await page.locator('#detail pre').count(), 0);
  await open('missing', 'chain', 'record', 'issue');
  assert(await page.locator('#entities .empty').isVisible());
  assert(await page.locator('#list').isDisabled());
  assert.deepEqual(errors, []);
  await page.close();
  console.log('Offline graph inspection, evidence filters and source isolation passed');
}

// Exercise the generated stdio config against the same synthetic project.
function checkContextServer(config, args) {
  const messages = [
    { id: 1, method: 'initialize', params: {protocolVersion:'2025-06-18', capabilities:{}, clientInfo:{name:'workbench',version:'1'}} },
    { method: 'notifications/initialized' },
    { id: 2, method: 'tools/list' },
    { id: 3, method: 'tools/call', params: {name:'code.task', arguments:args} },
  ];
  const output = execFileSync(config.command, config.args, {
    input: messages.map(msg => JSON.stringify({jsonrpc:'2.0', ...msg})).join('\n') + '\n',
    encoding: 'utf8', timeout: 15000,
  });
  const responses = output.trim().split('\n').map(line => JSON.parse(line));
  const tools = responses.find(r => r.id === 2).result.tools;
  assert.deepEqual(tools.map(t => t.name).sort(), ['code.read','code.task','knowledge.recall','memory.recall']);
  const evidence = JSON.parse(responses.find(r => r.id === 3).result.content[0].text);
  assert(evidence.code_sources.some(file => file.path === 'src/shippingFee.ts'));
}

async function checkFirstSearch(browser, home) {
  const root = join(home, 'Storefront');
  const nested = join(root, 'src');
  fs.mkdirSync(nested, { recursive: true });
  const names = ['shippingFee', 'validateAddress', 'calculateTotal'];
  const source = name => `export function ${name}() { return 99; }\n`;
  for (const name of names) fs.writeFileSync(join(nested, name + '.ts'), source(name));
  // A generated file early in path order must not displace real suggestions.
  fs.mkdirSync(join(nested, '__generated__'));
  fs.writeFileSync(join(nested, '__generated__', 'schema.ts'),
    Array.from({length: 200}, (_, i) => source('generatedType' + i)).join(''));
  fs.writeFileSync(join(nested, 'shipping.test.ts'),
    'import { shippingFee } from "./shippingFee";\ntest("shipping", () => expect(shippingFee()).toBe(99));\n');
  execFileSync('git', ['init', '-q'], { cwd: root });
  execFileSync('git', ['add', 'src'], { cwd: root });
  execFileSync('git', ['-c', 'user.name=Test', '-c', 'user.email=test@example.org', '-c', 'commit.gpgsign=false',
    'commit', '-qm', 'Implement shippingFee <b>threshold</b>'], { cwd: root });
  fs.writeFileSync(join(root, 'private.ts'), source('untrackedExample'));
  const server = spawn(resolve('target/debug/memora'),
    ['--home', home, '--db', join(home, 'first.db'), 'web'], { cwd: nested });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  page.setDefaultTimeout(12000);
  const errors = [], ops = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => { if (r.url().endsWith('/api')) ops.push(r.postDataJSON().op); });
  try {
    const [url] = await once(createInterface({ input: server.stdout }), 'line');
    await page.goto(url);
    await page.locator('#codeExamples button').nth(2).waitFor();
    assert.equal(await page.locator('#bookName').textContent(), 'Storefront');
    assert(await page.locator('#pages').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    for (const name of names) {
      await page.locator(`[data-query="${name}"]`).click();
      await page.locator('#codeHits details').first().filter({ hasText: `src/${name}.ts:1` }).waitFor();
      assert.match(await page.locator('#codeHits pre').first().textContent(), new RegExp(name));
      await page.keyboard.press('Escape');
    }
    assert(!ops.some(op => ['scan', 'scan_and_organize', 'session_catalog', 'code_expand', 'task_preview', 'model_status'].includes(op)));
    assert(await page.locator('#modelSettings').isHidden());
    await page.locator('#import').click();
    await page.locator('#import').filter({ hasText: '重新导入' }).waitFor();
    assert(await page.locator('#projectQuery').isVisible());
    await page.locator('#projectQuery').fill('shippingFee');
    await page.locator('#projectQuery').press('Enter');
    await page.locator('#codeHits pre').first().filter({ hasText: 'shippingFee' }).waitFor();
    await page.click('#codeViews [data-view=code]');
    await page.locator('#taskEvidence summary').filter({hasText:'src/shippingFee.ts:1'}).waitFor();
    await page.locator('#taskEvidence summary').filter({hasText:'src/shipping.test.ts:1–2'}).waitFor();
    assert.match(await page.locator('#taskEvidence').innerText(), /测试 · 未运行/);
    const cli = (...args) => execFileSync(resolve('target/debug/memora'),
      ['--db', join(home,'first.db'), '--home', home, '--project', root, ...args], {encoding:'utf8'}).trim();
    const id = cli('store', 'Keep shippingFee at 99', '--kind', 'decision');
    cli('review', id, 'approve');
    cli('store', 'Change shippingFee to 55', '--kind', 'decision');
    await page.click('#codeViews [data-view=decisions]');
    await page.locator('#taskEvidence article').filter({hasText:'Keep shippingFee at 99'}).waitFor();
    const decisions = await page.locator('#taskEvidence').innerText();
    assert(!decisions.includes('Change shippingFee to 55'));
    assert(decisions.includes('Implement shippingFee <b>threshold</b>'));
    assert.equal(await page.locator('#taskEvidence b').count(), 0);
    await page.click('#connectCode');
    await page.locator('#clientSetup pre').filter({hasText:'[mcp_servers.memora_context]'}).waitFor({state:'attached'});
    assert(!fs.existsSync(join(root, '.codex/config.toml')));
    fs.writeFileSync(join(root, '.mcp.json'), 'existing private file');
    await page.click('[data-client=claude]');
    await page.locator('#clientSetup').filter({hasText:'不会被覆盖'}).waitFor();
    assert.equal(await page.locator('#installClient').count(), 0);
    assert(!(await page.locator('#clientSetup').textContent()).includes('existing private file'));
    await page.click('[data-client=cursor]');
    await page.click('#installClient');
    await page.locator('#clientSetup').filter({hasText:'配置匹配'}).waitFor();
    const config = JSON.parse(fs.readFileSync(join(root,'.cursor/mcp.json'))).mcpServers.memora_context;
    assert(config.args.includes('--context-only'));
    assert(!config.args.includes('shippingFee'));
    checkContextServer(config, JSON.parse(await page.locator('#tryContext pre').textContent()));
    await page.click('#returnToCode');
    assert(await page.locator('#taskEvidence article').isVisible());
    await page.fill('#codeQuery', 'validateAddress');
    assert(await page.locator('#taskEvidence').isHidden());
    assert(await page.locator('#connectCode').isHidden());
    await page.keyboard.press('Escape');
    fs.writeFileSync(join(nested, 'shippingFee.ts'), source('replacementFee'));
    await page.locator('[data-query="replacementFee"]').waitFor();
    assert.equal(await page.locator('[data-query="shippingFee"]').count(), 0);
    execFileSync('git', ['rm', '-q', '-r', '-f', '--cached', 'src'], { cwd: root });
    await page.locator('#codeStatus').filter({hasText: '没有支持的已跟踪源码'}).waitFor();
    assert(await page.locator('#projectSearch').isHidden());
    assert(await page.locator('#import').isVisible());
    await page.locator('#home').click();
    await page.locator('#openFolder').waitFor();
    assert.deepEqual(errors, []);
    console.log('Git startup, model-free examples and live refresh passed');
  } finally {
    await page.close();
    server.kill();
  }
}

async function check() {
  const home = fs.realpathSync(fs.mkdtempSync(join(tmpdir(), 'memora-ui-')));
  const project = join(home, 'Atlas');
  fs.mkdirSync(project);
  fs.writeFileSync(join(project, 'AGENTS.md'), 'Run cargo test before release.\n');
  fs.writeFileSync(join(project, 'entry.rs'), 'fn start_atlas() {}\n');
  execFileSync('git', ['init', '-q'], { cwd: project });
  execFileSync('git', ['add', 'entry.rs'], { cwd: project });
  const key = join(home, 'fixture-key');
  fs.writeFileSync(key, 'fixture-only', { mode: 0o600 });
  const embeddingModel = 'Qwen3-Embedding-0.6B-Q8_0';
  let offerEmbeddings = false;
  let embedded = false;
  let incompleteVerification = true;
  const prompts = [], requests = [];
  const catalog = http.createServer((req, res) => {
    if (req.url === '/props') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ model_alias: embeddingModel, build_info: 'fixture', total_slots: 1 }));
      return;
    }
    if (req.url === '/v1/embeddings') {
      assert.equal(req.headers.authorization, undefined);
      embedded = true;
      res.writeHead(200, { 'Content-Type': 'application/json' });
      let raw = '';
      req.on('data', chunk => raw += chunk);
      req.on('end', () => {
        const {input} = JSON.parse(raw);
        const data = [].concat(input).map((text, index) => {
          const embedding = Array(1024).fill(0);
          embedding[text.includes('真实') ? 0 : text.includes('索引页') ? 1000 : index + 1] = 1;
          return {index, embedding};
        });
        res.end(JSON.stringify({ model: embeddingModel, data }));
      });
      return;
    }
    if (req.url === '/v1/rerank') {
      assert.equal(req.headers.authorization, undefined);
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({model:'bge-reranker-v2-m3', results:[{index:0, relevance_score:4}]}));
      return;
    }
    if (req.url === '/v1/chat/completions') {
      assert.equal(req.headers.authorization, 'Bearer fixture-only');
      let raw = '';
      req.on('data', chunk => raw += chunk);
      req.on('end', () => {
        const body = JSON.parse(raw);
        assert.equal(body.model, 'fixture');
        if (!body.stream) {
          const data = JSON.parse(body.messages[1].content);
          const props = body.response_format.json_schema.schema.properties;
          if (props.zh && props.en) {
            assert.deepEqual(data, { condition: '交付验收', summary: '交付前使用真实环境验收' });
          }
          const result = props.zh && props.en
            ? {
                zh: ['交付验收', '验收交付物', '交付前使用真实环境', '交付验收有哪些环境要求？'],
                en: ['Delivery', 'Verify deliverables', 'Use a real environment before delivery',
                  'Which environment should we use to verify deliverables?']
              }
            : props.labels
            ? { labels: incompleteVerification ? [] : data.map(([a,b]) =>
                a.includes('真实') && b.includes('真实') ? 'same' :
                a.includes('索引页') && b.includes('索引页') ? 'conflict' : 'other') }
            : props.claims
            ? { claims: [{ title: 'Release', kind: 'constraint', content: 'Run tests before deployment', sources: [data[0].id] }] }
            : props.groups ? { groups: [{ keep: 1, same: [] }], conflicts: [] }
            : { ids: [data.quotes[0].id], aliases: 'deployment', same: 0, opposite: 0 };
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ choices: [{ finish_reason: 'stop', message: { content: JSON.stringify(result) } }] }));
          return;
        }
        requests.push(body.messages);
        prompts.push(body.messages.at(-1).content);
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.end('data: {"choices":[{"delta":{"content":"fixture reply"}}]}\n\ndata: [DONE]\n\n');
      });
      return;
    }
    assert.equal(req.url, '/v1/models');
    assert.equal(req.method, 'GET');
    res.writeHead(200, { 'Content-Type': 'application/json' });
    const data = req.headers.authorization === 'Bearer fixture-only'
      ? [{ id: 'other' }, { id: 'fixture' }] : [];
    if (offerEmbeddings) data.push({ id: embeddingModel, owned_by: 'llamacpp' });
    res.end(JSON.stringify({ data }));
  });
  catalog.listen(0, '127.0.0.1');
  await once(catalog, 'listening');
  const port = String(catalog.address().port);
  const server = spawn('target/debug/memora', ['--home', home, '--db', join(home, 'test.db'), 'web', '--all-projects'],
    { env: { ...process.env, MEMORA_ACP_AGENT: 'false', MEMORA_CHAT_KEY_PORT: port, MEMORA_CHAT_KEY_FILE: key } });
  let browser;
  try {
    const [url] = await once(createInterface({ input: server.stdout }), 'line');
    browser = await chromium.launch({ channel: process.env.MEMORA_BROWSER_CHANNEL || 'chromium' });
    await checkFirstSearch(browser, home);
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on('pageerror', err => errors.push(err.message));
    const button = name => page.getByRole('button', { name, exact: true });
    const click = name => button(name).click();
    const visible = selector => page.locator(selector).waitFor();
    await page.goto(url);
    await click('发现本机会话');
    await page.getByText('未找到可导入的会话').waitFor();
    await click('关闭会话目录');
    await page.locator('#chooseFirst').click();
    await page.getByLabel('项目文件夹').fill(project);
    await click('打开');
    await page.locator('#searchReadiness').filter({ hasText: '本地索引 · 1 个文件' }).waitFor();
    await page.locator('[data-query="start_atlas"]').waitFor();
    assert.equal(await page.locator('#codeExamples button').count(), 1);
    assert(await page.locator('#findCode').isHidden());
    await page.fill('#projectQuery', 'start_atlas');
    await page.press('#projectQuery', 'Enter');
    await page.locator('#codeHits details').filter({ hasText: 'entry.rs:1' }).waitFor();
    assert.equal((await page.locator('#codeHits pre').textContent()).trim(), 'fn start_atlas() {}');
    await page.keyboard.press('Escape');
    await page.locator('#dialog').waitFor({ state: 'hidden' });
    assert.equal(embedded, false);
    await visible('#import');
    await page.locator('#import').click();
    await visible('#browseImported');
    await click('查找代码');
    await visible('#codeQuery');
    await page.keyboard.press('Escape');
    assert(await page.locator('#firstRun').isHidden());
    await page.click('.organizeOptions summary');
    await visible('#firstRun');
    await click('模型设置');
    await page.getByLabel('对话与整理端口').fill(port);
    await page.getByLabel('向量端口').fill(port);
    await page.getByLabel('重排端口').fill(port);
    await page.getByLabel('对话模型 ID').fill('missing');
    await click('保存并检测');
    await page.locator('#modelReport').filter({ hasText: '未找到指定模型' }).waitFor();
    assert(await button('开始整理').isDisabled());
    await page.getByLabel('对话模型 ID').fill('fixture');
    await click('保存并检测');
    await page.locator('#modelReport').filter({ hasText: '对话与整理 · fixture' }).waitFor();
    await click('关闭');
    await page.reload();
    await page.locator('#modelStatus').filter({ hasText: '对话 可用' }).waitFor();
    await visible('#firstRun:enabled');
    assert(await button('更新向量索引').isDisabled());
    await click('浏览资料库');
    await visible('#distill');
    const ids = await page.locator('[id]').evaluateAll(nodes => nodes.map(n => n.id));
    assert.equal(new Set(ids).size, ids.length);
    const other = page.getByLabel('其他状态');
    await other.click();
    await page.keyboard.press('Escape');
    await other.selectOption('revoked');
    await visible('#allRecords');
    assert.equal(await page.getByRole('dialog').count(), 0);
    await click('查看全部记录');
    await page.getByLabel('搜索记忆').fill('absent');
    await click('清除筛选');
    await click('提炼');
    await page.getByLabel('提炼摘要').fill('Run cargo test before release');
    await click('创建待审摘要');
    await page.locator('#detail h3').filter({ hasText: '提炼摘要' }).waitFor();
    await click('项目记忆');
    await visible('.shortlist [data-jump]');
    assert.equal(await page.locator('.shortlist [data-approve]').count(), 0);
    await page.locator('#shelves [data-shelf=pending]').click();
    await click('审核摘要');
    assert.equal(await page.locator('#detail [data-ask]').count(), 0);
    assert.equal(await page.locator('#labTab').count(), 0);
    await click('采纳记忆');
    await page.getByRole('dialog').getByRole('button', { name: '采纳记忆' }).click();
    await visible('#detail [data-ask]');
    const adoptedId = await page.locator('#detail [data-ask]').getAttribute('data-ask');
    await page.locator('#chatOpen').click();
    await click('展开对话');
    await page.selectOption('#provider', 'custom');
    await page.waitForSelector('body.externalAgent');
    assert(await page.locator('#chatContext').isHidden());
    await click('收起对话');
    await page.locator('#detail [data-ask]').click();
    await visible('#reference');
    assert.equal(await page.locator('#provider').inputValue(), 'local');
    assert.match(await page.locator('#reference').innerText(), /Run cargo test before release/);
    assert(await page.locator('#chatContext').isHidden());
    assert.equal(prompts.length, 0);
    await page.selectOption('#provider', 'custom');
    assert.equal(await page.locator('#provider').inputValue(), 'local');
    await click('发送');
    await page.locator(`[data-source="${adoptedId}"]`).waitFor();
    await page.getByText('fixture reply', { exact: true }).waitFor();
    assert.match(prompts[0], /Run cargo test before release/);
    await click('清空对话');
    await click('收起对话');
    assert.equal(await page.locator('#detail .bodyText').innerText(), 'Run cargo test before release');
    await click('项目记忆');
    await page.locator('#shelves [data-shelf=active]').click();
    await click('1 条出处');
    await visible('.quotes blockquote');
    await click('时间线');
    await visible('.moment .active');
    await click('今日');
    await page.setViewportSize({ width: 390, height: 844 });
    await visible('#modelStatus');
    for (const id of ['book', 'model', 'pages', 'shelf']) {
      assert(await page.locator('#' + id).evaluate(el => el.scrollWidth <= el.clientWidth + 1), id);
    }
    await page.locator('.moment:has(.active)').first().click();
    await click('测试召回');
    await page.getByLabel('当前任务').fill('cargo');
    await click('模拟召回');
    await visible('.preview');
    assert.match(await page.locator('.preview').innerText(), /Run cargo test before release/);
    await page.locator('#returnMatches').click();
    await click('返回详情');
    await visible('#detail [data-ask]');
    await page.locator('#chatOpen').click();
    await click('展开对话');
    await page.getByLabel('对话内容').fill('cargo');
    await page.locator('#contextLabel').click();
    assert.deepEqual(await page.locator('#taskInputs input:checked').evaluateAll(nodes => nodes.map(n => n.value)), ['approved_memory']);
    await click('预览本次附件');
    await page.locator('#dialog .preview').filter({hasText:'Run cargo test before release'}).waitFor();
    await click('返回对话');
    await page.check('#taskInputs [value=code]');
    await page.uncheck('#taskInputs [value=approved_memory]');
    await page.selectOption('#taskIntent', 'what');
    await page.locator('#chatBudget').fill('4096');
    await page.getByLabel('对话内容').fill('start_atlas');
    assert(await page.locator('#dock').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await click('预览本次附件');
    await page.locator('#dialog .preview').filter({hasText:'start_atlas'}).waitFor();
    const preview = await page.locator('#dialog .preview').textContent();
    assert.doesNotMatch(preview, /Run cargo test before release/);
    await click('返回对话');
    assert.equal(prompts.length, 1);
    await click('发送');
    await page.getByText('fixture reply', { exact: true }).waitFor();
    assert(prompts[1].includes(preview.trim()));
    await page.selectOption('#contextMode', 'off');
    await page.getByLabel('对话内容').fill('continue without an attachment');
    await click('发送');
    await page.getByText('fixture reply', { exact: true }).nth(1).waitFor();
    assert.doesNotMatch(JSON.stringify(requests.at(-1)), /fn start_atlas|<memories>/);
    assert.match(JSON.stringify(requests.at(-1)), /fixture reply/);
    await click('清空对话');
    await page.selectOption('#contextMode', 'off');
    await click('对话历史');
    await page.getByRole('heading', { name: '本机对话' }).waitFor();
    await click('关闭');
    await page.getByLabel('对话内容').fill('fixture question');
    await click('发送');
    await page.getByText('fixture reply', { exact: true }).waitFor();
    await click('对话历史');
    await click('保存当前对话');
    await page.getByText('对话已保存到本机').waitFor();
    await click('清空对话');
    await page.getByText('想聊哪条记忆？').waitFor();
    await click('对话历史');
    await page.locator('[data-restore]').click();
    await page.getByText('fixture reply', { exact: true }).waitFor();
    await click('收起对话');
    await click('项目记忆');
    offerEmbeddings = true;
    await click('模型设置');
    await click('保存并检测');
    await page.locator('#modelReport').filter({ hasText: embeddingModel }).waitFor();
    await click('关闭');
    // A reachable user-configured catalog is not a managed background service.
    await page.locator('#codeStatus').filter({ hasText: '自定义向量端口仅供手动使用' }).waitFor();
    assert.equal(embedded, false);
    await click('更新向量索引');
    await page.getByText('向量索引已更新', { exact: true }).waitFor();
    assert(embedded);
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.locator('#home').click();
    await visible('#openFolder');
    await page.locator('#settings').click();
    await page.locator('#endpoints summary').click();
    await visible('#chatPort');
    assert.equal(await page.locator('#chatPort').inputValue(), port);
    await click('关闭');
    const second = join(home, 'Orion');
    fs.mkdirSync(second);
    fs.writeFileSync(join(second, 'AGENTS.md'), 'Run tests before deployment.\n');
    await page.locator('#openFolder').click();
    await page.getByLabel('项目文件夹').fill(second);
    await click('打开');
    await page.locator('#codeIndex').waitFor({ state: 'hidden' });
    await click('导入并整理');
    await page.locator('.shortlist [data-approve]').click();
    await visible('.moment .active');
    await page.locator('#toast [data-ask]').click();
    await page.locator('#reference').filter({hasText:'Run tests before deployment'}).waitFor();
    await click('收起对话');
    // Search an imported message, then jump to a later correction in that conversation.
    const third = join(home, 'History');
    const sessions = join(home, '.codex', 'sessions');
    fs.mkdirSync(third);
    fs.mkdirSync(sessions, { recursive: true });
    fs.writeFileSync(join(sessions, 'review.jsonl'), [
      {type: 'session_meta', payload: {cwd: fs.realpathSync(third)}},
      ...['自动生效的建议', '初步讨论', '请使用真实环境验证改动', '第四条', '索引页始终排在正文前面', '第六条', '最终保留人工审核'].map(
        (content, index) => ({type: 'response_item', payload: {type: 'message', role: index % 2 ? 'assistant' : 'user', content}})),
    ].map(row => JSON.stringify(row)).join('\n') + '\n');
    await page.locator('#home').click();
    await page.locator('#openFolder').click();
    await page.getByLabel('项目文件夹').fill(third);
    await click('打开');
    await visible('#import');
    await page.locator('#import').click();
    await click('浏览资料库');
    await click('历史会话');
    await page.getByLabel('搜索历史会话').fill('自动生效');
    await page.locator('.sessionMessage.current').filter({hasText:'自动生效的建议'}).waitFor();
    assert.equal(await page.locator('[data-occurrence]').count(), 1);
    await page.locator('.sessionMessage').filter({hasText:'最终保留人工审核'}).getByRole('button').click();
    await page.locator('.sessionMessage.current').filter({hasText:'最终保留人工审核'}).waitFor();
    await page.setViewportSize({width:390,height:844});
    await page.locator('#back').click();
    assert(await page.locator('#states').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.locator('[data-occurrence]').click();
    await page.locator('.sessionMessage.current').filter({hasText:'自动生效的建议'}).waitFor();
    await page.locator('#home').click();
    const fourth = join(home, 'Delta');
    const claude = join(home, '.claude', 'projects', 'delta');
    fs.mkdirSync(fourth);
    fs.mkdirSync(claude, { recursive: true });
    fs.writeFileSync(join(claude, '1.jsonl'), [
      {type:'queue-operation'},
      ...Array.from({length:20},(_,i)=>({type:'user',cwd:fourth,sessionId:'s1',message:{role:'user',content:'pagination fixture '+i}})),
      {type:'user',cwd:fourth,sessionId:'s1',message:{role:'user',content:'delta proof。请用真实数据测试新版本。索引页始终排在正文后面'}},
    ].map(row => JSON.stringify(row)).join('\n') + '\n');
    await click('发现会话');
    await page.locator('#catalogList [data-dir]').first().waitFor();
    assert.equal(await page.locator('[data-dir]').count(), 2);
    assert(await page.locator('#importSelected').isDisabled());
    assert(await page.locator('.sessionPicker').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.locator('#findSessionFolder').fill('claude');
    await page.locator('[data-dir]').check();
    await page.locator('#findSessionFolder').fill('codex');
    await page.locator('[data-dir]').check();
    await click('导入所选会话');
    await button('查看全部记录').waitFor();
    assert.match(await page.locator('#selectionCount').textContent(), /写入 21 条消息 · 1 个来源无变化/);
    await page.locator('.catalogRow').filter({hasText:'Delta'}).getByRole('button',{name:'查看原话并提炼'}).click();
    await page.locator('summary').filter({hasText:'delta proof'}).click();
    const draft=page.locator('.sessionReview details[open]');
    await draft.locator('textarea').fill('交付前先用真实数据测试');
    await draft.locator('select').selectOption('constraint');
    await page.locator('.sessionReview').getByRole('button',{name:'下一页'}).click();
    await page.locator('.sessionReview').getByRole('button',{name:'上一页'}).click();
    await page.locator('summary').filter({hasText:'delta proof'}).click();
    assert.equal(await draft.locator('textarea').inputValue(),'交付前先用真实数据测试');
    assert.equal(await draft.locator('select').inputValue(),'constraint');
    await click('返回导入结果');
    await click('提炼共同经验');
    await page.locator('#patternList:not([inert])').waitFor();
    assert.equal(await page.locator('.patternCard').count(), 0);
    await click('本机语义聚类');
    await page.locator('.patternCard').waitFor();
    await click('本机核对');
    await page.locator('#patternNote').filter({hasText:'未完成核对'}).waitFor();
    assert.equal(await page.locator('.patternCard').count(), 0);
    assert.equal(await page.locator('#verifyPatterns').getAttribute('aria-pressed'), 'false');
    incompleteVerification = false;
    await click('本机核对');
    await page.locator('.patternCard').filter({hasText:'共同约定'}).waitFor();
    const warning = page.locator('.patternCard').filter({hasText:'可能冲突'});
    assert.equal(await warning.locator('aside').count(), 2);
    assert.equal(await warning.locator('button').count(), 0);
    assert.equal(await page.locator('#verifyPatterns').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.locator('.patternSource').count(), 2);
    assert(await page.locator('.sessionPicker').evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.locator('[data-context]').first().click();
    await page.locator('.patternWindow .current').filter({hasText:'真实'}).waitFor();
    await click('返回审核');
    assert.equal(await page.locator('[data-accept]').count(), 0);
    for (let n = 2; n > 0; n--) {
      page.once('dialog', d => d.accept());
      await page.locator('[data-local]').first().click();
      await page.waitForFunction(n => document.querySelectorAll('[data-local]').length === n - 1, n);
    }
    await click('采纳到来源项目组');
    await page.locator('.patternCard').getByText('已采纳',{exact:true}).waitFor();
    await click('返回会话目录');
    await click('跨项目记忆');
    await page.locator('.patternSource').first().waitFor();
    await page.locator('.patternGrant summary').click();
    await page.locator('.patternGrant [name=target]').selectOption({index:1});
    await page.locator('.patternGrant [name=condition]').fill('交付验收');
    const mode = page.locator('.patternGrant [name=semantic]');
    assert.equal(await mode.inputValue(), 'false');
    await mode.selectOption('true');
    await page.locator('.patternGrant [name=topic]').fill('发布前检查');
    await page.locator('.patternGrant [name=summary]').fill('交付前使用真实环境验收');
    await page.locator('[data-grant]').click();
    await page.locator('.patternGrant').getByText(/决策主题 · 发布前检查/).waitFor();
    await page.locator('.patternGrant').getByText(/关键词 \+ 本机语义 · 交付验收/).waitFor();
    await page.locator('[data-ungrant]').click();
    await page.locator('[data-ungrant]').waitFor({state:'detached'});
    await page.locator('.patternGroup summary').click();
    await page.locator('[data-member]').filter({hasText:'移出'}).first().click();
    await page.locator('.patternGroup summary').filter({hasText:'（1）'}).waitFor();
    await click('撤销采纳');
    await page.getByText('暂无已采纳的跨项目记忆').waitFor();
    await click('返回会话目录');
    await click('查看全部记录');
    await page.locator('.entryText').filter({hasText:'delta proof'}).waitFor();
    await click('发现会话');
    await click('最近结果');
    await page.locator('.catalogRow').filter({hasText:'Delta'}).getByRole('button',{name:'查看原话并提炼'}).click();
    await page.locator('summary').filter({hasText:'delta proof'}).click();
    const approved = '上线前使用真实环境完成验收';
    await draft.locator('textarea').fill(approved);
    await draft.locator('[data-save]').click();
    const tryApproved = page.locator('.note').filter({hasText: approved}).locator('[data-ask]');
    await tryApproved.click();
    await page.locator('#reference').filter({hasText: approved}).waitFor();
    assert.equal(await page.locator('#provider').inputValue(), 'local');
    await click('发送');
    await page.locator(`[data-source="${await tryApproved.getAttribute('data-ask')}"]`).waitFor();
    await page.getByText('fixture reply', { exact: true }).last().waitFor();
    assert(prompts.at(-1).includes(approved));
    assert(!prompts.at(-1).includes('delta proof'));
    await click('收起对话');
    await page.locator('#home').click();
    await click('发现会话');
    page.once('dialog', dialog => dialog.accept());
    await page.locator('.catalogRow').filter({hasText:'Delta'}).locator('.detach').click();
    await page.getByText('已撤回 1 个会话来源。').waitFor();
    await click('关闭会话目录');
    await page.locator('.entryText').first().waitFor();
    assert.equal(await page.locator('.entryText').filter({hasText:'delta proof'}).count(), 0);
    assert.deepEqual(errors, []);
    console.log('Workbench review, history, model settings and mobile recall passed');
    await checkEvidenceViews(browser, home);
  } finally {
    await browser?.close();
    server.kill();
    catalog.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
}
check().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
