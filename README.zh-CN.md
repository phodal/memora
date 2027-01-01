# <img src="web/memora.svg" width="40" alt="" align="absmiddle"> Memora

**编程 Agent 的本地上下文引擎。** Memora 在 token 预算内选出相关代码、测试和已采纳的项目规则，并标明出处。

[快速开始](#快速开始) · [上下文引擎](#上下文引擎) · [架构](#架构) · [English](README.md)

<picture>
  <source media="(max-width: 600px)" srcset="docs/assets/memora-preview-mobile.zh-CN.svg">
  <img src="docs/assets/memora-preview.zh-CN.svg" width="100%" alt="试算待审规则会改变 Agent 的召回结果吗？不会。用 8,192 个 token 的预算，Memora 找到了 lib.rs 中的正式召回和试算逻辑，以及 context.rs 里的回归测试。">
</picture>

[正式召回](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L170-L178) · [规则试算](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L204-L216) · [回归测试](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/tests/context.rs#L37-L42)

## 快速开始

[下载 v0.1.0 命令行工具](https://github.com/phodal/memora/releases/tag/v0.1.0)或[从源码安装](#命令行)，然后在 Git 项目的任意目录运行以下命令。

```sh
memora web
```

打开终端输出的链接。**请勿分享链接**，持有链接的人可以访问整个数据库。

工作台会打开当前 Git 工作树，在本机索引已跟踪的代码。点击首屏的推荐问题，或输入函数名，就能查看源码、文件路径和行号。无需配置模型或导入会话。

只想试用项目记忆时，可用 Node.js 18 或更高版本运行 `npx @phodal/memora --project . web`（npm 0.0.1），也可以[下载离线演示](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html)。

[安装与试用](#安装与试用) · [工作台](#本地工作台) · [本机模型](#用本机模型整理) · [MCP](#mcp-与库接入) · [命令行](#命令行) · [隐私](#隐私)

<details>
<summary>用 Rust CLI 复现上图的检索结果</summary>

在 macOS 或 Linux 上准备好 Git、支持 Rust 2024 的稳定版 Rust 和 C 编译器。以下命令使用与图中一致的代码版本和临时数据库，无需启动模型或导入会话。

```sh
git clone https://github.com/phodal/memora.git
cd memora
git checkout --detach e24ccf4bc817a44210b3965c79319b5628614a31
demo=$(mktemp -d)
db="$demo/memora.sqlite3"
cargo run --locked -- --db "$db" task-context "ContextEngine::simulate preview tests" \
  --lexical --budget-tokens 8192 > "$demo/context.json"
echo "$demo/context.json"
```

打开输出的 JSON 文件，在 `evidence` 中对照 `crates/context/src/lib.rs` 和 `tests/context.rs` 的行号。引擎先算出正式结果，再单独生成包含待审规则的预览。

</details>

**TypeScript** · [用几行代码联合检索本地工作树和 GitHub PR](docs/context-engine-sdk-typescript.md)。[按平台安装](sdk/README.md) 只需一个原生引擎。

## 上下文引擎

**需要任务背景时**，用 CLI 的 `task-context` 或 MCP 的 `code.task`。源码、测试、Git 历史、已采纳的规则和 JSON 元数据共用一份预算。下图展示了[一次预算为 4,096 token 的任务检索](docs/guide.md#reproduce-the-example)。

<picture>
  <source media="(max-width: 700px)" srcset="docs/assets/memora-overview-mobile.zh-CN.svg">
  <img src="docs/assets/memora-overview.zh-CN.svg" width="100%" alt="BM25 和可选向量检索召回候选符号，调用图扩展后进行文件排序、代码块选择和预算校验。一次词项检索从 489 个候选符号中选出 32 项命中，最终返回 282 行源码，整个响应占 4,090 个 token。">
</picture>

[符号检索](crates/code/src/search/pipeline.rs) · [文件与代码块排序](crates/code/src/navigation/compact/rank.rs) · [预算分配](crates/code/src/navigation/compact/packing.rs) · [响应校验](crates/runtime/src/task.rs)

<details>
<summary>不同任务和预算会改变哪些证据？</summary>

Memora 会根据中英文关键词识别意图。也可以用 `--intent` 指定优先把预算留给哪些证据。

| 任务 | 意图 | 优先保留的证据 |
| --- | --- | --- |
| 现在怎么实现？ | `what` | 当前定义、调用方、测试和文档 |
| 当初为什么改？ | `why` | 近期提交、符号变化和提交说明中记录的原因 |
| 这次修改应该遵守哪些约定？ | `should` | 已采纳的项目决策与约束 |

预算覆盖整个 JSON，包括元数据。`omitted_lines` 和 `omitted` 分别统计未装入的候选源码行数和记录数。通过 MCP 接入时，用 `memora mcp --code --pin-tool code.task` 启动服务，先调用 `code.task` 收集证据，再在同一会话里把句柄交给 `code.read` 读取对应源码。

在 [2026 年 12 月 21 日的 `code.task` 回归测试](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/evidence/budget/task/README.md)中，150 次中英文查询有 100 次在 4,096 token 内找齐全部指定源码行，8,192 token 下有 119 次。这些题参与过调优。详见[任务上下文、预算与多工作区](docs/task-context.md)。

下载交互示例后用浏览器打开。[词项检索](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [混合检索与重排](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html)

</details>

**只需要源码片段时**，用 `memora mcp --code-only` 启动服务，调用 `code.context` 时先只传 `query`。最多四个目标文件、相关定义和测试共用 **8 KiB 源码预算**，元数据另计。显式传入 [`source_bytes`](docs/code-navigation.md#只返回源码片段) 会启用更宽的补充窗口，即使传的是 `8192`。

<details>
<summary>搜索 32 KiB，怎么找到源码里的 32&lt;&lt;10？</summary>

[从源码构建 Memora](docs/guide.md#build-from-source)，在[这个版本的 Pero](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 中运行 `memora code-index`，再用以下参数调用 `code.context`。

```json
{"query":"从文件读取 bearer token 时，在哪里检查 32 KiB 的大小限制？"}
```

第一条结果就包含 [`len(token) > 32<<10`](https://github.com/phodal/pero/blob/bab5d83356144475b18861f72b718d992dbc7770/server/cmd/pero-artifact-collector/main.go#L130-L140)。Memora 会核对源码算式，再根据问题里的用途区分大小相同的缓冲区。查询 `SessionMaxBytes` 的默认值时，还可以从包装函数找到[同文件内被调函数中的零值判断和赋值](https://github.com/phodal/pero/blob/bab5d83356144475b18861f72b718d992dbc7770/agent/harness/go/tool/spill_local.go#L48-L55)。

| 4,096 token 内的检索结果 | Memora #301 | Memora #302 | Auggie |
|---|---:|---:|---:|
| 目标文件排第一 | 141/216 | 143/216 | 119/216 |
| 目标文件进前四 | 185/216 | 186/216 | 171/216 |
| 任意名次找到目标文件 | 185/216 | 186/216 | 188/216 |
| Pero 正式集 48 题的关键行命中 | 77/92 | 82/92 | 71/92 |

[2026 年 12 月 31 日的对照评测](docs/context-quantities.md)使用相同的源码快照，只对每份响应的前 4,096 个 token 计分。Auggie 为当次在线实测。这些题参与过开发调优，结果只衡量检索效果。

[后续复测](docs/context-evidence.md)统计了收齐全部关键行的次数，并在另外六个公开仓库检查了单轮问答。

</details>

## 架构

<picture>
  <source media="(max-width: 700px)" srcset="docs/assets/memora-architecture-mobile.zh-CN.svg">
  <img src="docs/assets/memora-architecture.zh-CN.svg" width="100%" alt="四层架构与 ADR-0001 的跨项目共享提案。项目 A 和 B 的已采纳记忆支持一条回滚规则。经人工审核和交付授权后，项目 C 的本次任务可以引用该规则，原始会话仍留在各自项目。">
</picture>

[运行时](crates/runtime/src/task.rs) · [架构设计](docs/architecture.md) · [证据图谱](docs/evidence-graph.md) · [跨项目共享上下文提案](docs/adr/0001-cross-project-memory.md)

<details>
<summary>领域类图 · SharedContext 和 TaskContext 是什么关系？</summary>

按 ADR-0001 的提案，`SharedMemory` 保存可复用的规则。`SharedContext` 是本次 `TaskContext` 中获准跨项目使用的条目的只读视图。每个条目只占用一次预算。

[![Memora 总体类图，展示 Agent、会话、项目信息源、记忆与任务上下文的关系，以及跨项目共享提案。](docs/assets/shared-context-classes.svg)](docs/assets/shared-context-classes.svg)

</details>

## 安装与试用

![Atlas 项目总览，包含四条整理建议、一组冲突和五条已采纳记忆](docs/screenshots/overview.jpg)

[下载离线 HTML 演示](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) · [查看源文件](docs/demo.html)

保存后用浏览器打开，按 ← 和 → 切换四个只读视图。截图和 HTML 快照来自实际运行的 Memora 工作台，使用虚构项目 Atlas 的模拟规则。浏览演示无需启动服务或模型。

**下载 Mac 版 Memora 0.1.0** · [Apple 芯片](https://github.com/phodal/memora/releases/download/v0.1.0/Memora-0.1.0-darwin-arm64.zip) · [Intel](https://github.com/phodal/memora/releases/download/v0.1.0/Memora-0.1.0-darwin-x64.zip)

解压后将 **Memora.app** 拖入「应用程序」并打开。当前版本使用临时签名，未经 Apple 公证，macOS 可能会拦截首次启动。

选择 **打开文件夹**，打开你正在开发的项目。点击 **导入项目记录** 后，Memora 才会读取项目规则和属于该项目的本机会话。

- **想先浏览？** 打开 **资料库**，搜索某个技术决策，查看原始出处。
- **想整理大量会话？** [配置本机模型](#用本机模型整理)后，在 **项目记忆** 点击 **开始整理**。核对建议，勾选后点击 **采纳所选**。有冲突的建议可以单独处理。
- **想知道 Agent 会读到什么？** 打开 **对话**，输入问题后预览本轮附件。发送时会重新核验来源。

### 不用模型试一次

可以用一个空文件夹试用，在里面创建 `AGENTS.md`，写入一行 `Run cargo test before release.`。

1. 打开这个文件夹，点击 **导入项目记录**。
2. 打开 **资料库**，选择这条规则，核对 **来源追溯**。点击 **提炼**，填入 `Run cargo test before release`，选择 **创建待审摘要**。
3. 在新摘要中点击 **采纳记忆** 并确认。原始记录可以留在待审列表。
4. 在已采纳记忆的详情中选择 **测试召回**，输入 `cargo` 进行本地检索。待审试算不会发送给 Agent。

## 本地工作台

工作台目前使用中文界面。在 macOS、Linux 或 Windows 上安装命令行工具后，运行 `memora web` 进入当前 Git 工作树。在仓库外启动或运行 `memora web --all-projects` 会进入「全部项目」。也可以直接打开下载的 Memora.app。

- 点击「打开文件夹」。桌面端使用系统目录选择器，浏览器端输入服务所在电脑的绝对路径或以 `~/` 开头的路径。在单个项目中点击「导入项目记录」或「更新项目记录」执行扫描。导入完成后可以选择「开始整理」。
- 「全局记忆」汇总当前数据库里已打开或已导入的项目。默认显示模型建议和已采纳内容。输入关键词会跨项目搜索全部记录，选择结果后进入对应项目。点左上角项目名返回。上下文试算限定在项目内。
- `--project /path/to/project` 可直接进入指定目录。在工作台中它仅控制初始页面，持有工作台链接的人可以查看整个库。MCP 仍按项目隔离。
- 浏览器入口只监听 `127.0.0.1`，启动后在终端输出带临时访问密钥的链接。请勿转发或截图。停止进程后链接失效。
- 桌面入口为独立的 GPUI Kit 0.11 应用。工作台页面由原生 GPUI 绘制，文案、布局和数据与浏览器入口一致，仍通过本机 `/api` 读写。点击标题栏的「在浏览器中打开」可访问同一服务，关闭桌面窗口也会停止该服务。
- **今日** 显示待确认的分歧、普通建议、已采纳的知识和最近变化。选择时间线中的一条记录可以查看版本与原始证据。新规则与已知规则冲突时需单独确认替换，旧规则在确认后退出召回。
- **知识库** 提供「有用」「少推荐」两种反馈。再次点击取消。反馈只调整召回排序。收藏的已采纳摘要可在全局「个人收藏」查看，撤回、失效或被替代后不再出现在收藏列表中。项目检索不会自动引入其他项目的收藏。
- **资料库** 支持全文搜索、类型和 Agent 筛选。选中记忆后展开证据、查看历史，按需采纳、拒绝或撤回。用「多选」跨页选取原始观察，合并提炼成单独的候选。用 `/` 聚焦搜索框，方向键切换记录。
- **测试召回** 在记忆详情中输入任务或检索词，设定 UTF-8 字节预算。勾选待审记录可以模拟它们参与排序时的输出。试算只影响预览，不会写入审核记录。点击命中项可回到审核详情。
- 两个入口都支持 `--db` 选择私有数据库。命令行也可用 `memora watch` 单独采集。

### 首次体验

从 0.0.1 升级时，请先手动替换一次应用。0.0.2 起可在设置中开启自动更新。

空库中点击 **发现本机会话**，已有项目时从「全局记忆」点击 **发现会话**。Memora 从 Codex、Claude Code、Pi 和 Qoder 的非归档 JSONL 以及 OpenCode 的本地数据库发现目录。Cursor 会话只匹配已知且目录标识唯一的项目。每个 JSONL 最多探查前 32 行、256 KiB，本地缓存记录文件路径、工作目录、会话标识和文件状态。没找到有效目录的记录会单独计数。

同仓库的 worktree 和子目录在列表中归组。默认按近期活跃度排序，每个去重会话按最后更新时间计分，每过 7 天权重减半。项目总分为各工作目录分数之和。逐项勾选工作目录后，点击 **导入所选会话**。批量导入只更新对应目录的非归档会话，不扫描项目规则或代码，也不自动审核。导入在后台执行，当前进度按来源和新增消息数更新。再次导入会检查已有内容，追加新消息或重新同步改写的来源。在支持高精度变更时间的 Unix 文件系统上，完整导入且文件身份和状态未变的 JSONL 可跳过正文读取。全局搜索可定位到项目，在「资料库 → 历史会话」核对上下文。

在会话目录勾选至少两个已导入的独立项目，点击 **提炼共同经验**。本机规则会从用户发言中查找重复要求。点击 **查看上下文** 核对原话。**采纳为项目记忆** 会让对应项目的 Agent 可以召回该摘要。至少两个项目分别采纳后，可以再按个人或来源项目组范围审核。

在 **跨项目记忆** 中查看已采纳条目、调整组成员或撤销采纳。默认只供本机查看。要让另一个项目使用经验，在 **Agent 召回授权** 中选择已登记的目标项目和渠道（MCP、CLI 或 Hook），填写任务关键词和脱敏摘要。两项都会发给 Agent，请先去除来源细节。使用 MCP 的 Codex 和 Claude Code 共用该渠道。项目组只允许授权给当前成员，加入项目组本身不会获得授权。

Codex 和 Claude Code 可用 [UserPromptSubmit](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/agent-latency.md) 在首次回答前读取 Hook 渠道授权的摘要。只需查约定时，可将 MCP 配置为 `memora mcp --recall-only`。

当前项目规则优先。没有项目规则候选时，单项目召回可按预算补充最多三条不同的共享摘要。默认仅匹配关键词。每次授权可单独开启 **关键词及本机语义匹配**，让“这版功能一般怎么验收”也有机会命中“交付验收”。开启后支持[中英文跨语言召回](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/bilingual.md)，也能[分别匹配并列问题](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/intents.md)。同一服务在重新核对授权后，可在 30 秒内为相同任务[复用语义分数](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/query-cache.md)。授权后会在本机[后台预热](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/prewarm.md)关键词与审核摘要的向量，撤销时删除缓存。已启动本机 BGE 重排服务时，还会[复核接近门槛的候选](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/two-stage.md)。重排离线时沿用初筛结果，向量服务离线时仍可按关键词召回。

同一目标和渠道下，用 **决策主题** 标出不能同时采用的建议，留空时使用关键词。例如“安装依赖”和“选择安装工具”都填“包管理器”。同一主题优先保留项目组约定。如果最高优先级有不同摘要，工作台会标出冲突，暂缓发送这个主题，其他主题仍可召回。核对后撤销不适用的授权即可恢复。本机制依赖主题标注，无法自动识别不同主题里隐含的矛盾。

可以在同一处查看送达次数或撤销授权。移出项目组后再加入需要重新授权。撤销跨项目采纳会保留原项目各自的审核结果。

**撤回** 会将该目录的非归档会话证据标为失效，保留原文件、数据库历史和审核记录。已启用定时同步的项目需先关闭同步。再次导入会重新读取来源。要索引 Git 源码或导入规则，仍可使用 **打开文件夹**。

连接可信的本机离线模型后，选择 **导入并整理** 一次完成两步，或选择 **仅导入**。没有模型也可以导入并在资料库手动提炼。整理完成后，「今日」优先显示需要确认的分歧和最多三条普通建议。展开出处，核对后再采纳。

### 同步与接入

在 **项目记忆** 中打开 **同步与接入**。后台同步默认关闭，按项目保存。选择 1、5、15 或 60 分钟后，工作台会先检查一次，再按间隔增量导入。切换项目、关闭浏览器标签页都不影响后台任务。退出桌面程序或停止 Web 服务后暂停，下次启动会恢复。默认只同步记录。勾选 **有变化时自动整理** 后，首次整理会排队，之后有变化才会再次整理。任务会等待由 Memora 启动的对话模型就绪。建议留在待审核列表中，由你决定是否采纳。已导入记忆的向量仍需手动建立。

在 **本地模型** 中选择可信的本机 `llama-server`，也可以通过 PATH 或 `MEMORA_LLAMA_SERVER` 指定。选择支持结构化输出的对话 GGUF（分卷文件选第一卷），点击 **启动**。向量检索和重排可分别配置 Qwen3 和 BGE 模型。每个模型都可以单独勾选 **随工作台启动**。Memora 不会下载权重，退出时只停止自己启动的服务。

macOS 的 **桌面应用更新** 支持手动检查，默认关闭自动更新。开启后，已安装的应用会在启动时检查 GitHub 公开正式版，并下载符合本机架构的新版。请求不携带记忆内容。Memora 会对照 GitHub 元数据校验 SHA-256，并检查应用标识、版本、架构和代码签名，重启安装前需要你确认。临时签名无法证明发布者身份。直接运行开发二进制文件只能检查版本。

选择 Codex、Claude Code 或 Cursor，展开 **查看配置** 后点击 **创建项目配置**。对应文件为 `.codex/config.toml`、`.mcp.json` 和 `.cursor/mcp.json`。已有文件不会被覆盖，请仅合并 Memora 的服务条目。路径指向当前程序、项目和数据库，请勿提交配置。请先把桌面应用移到「应用程序」再接入，程序移动后需更新路径。

只连接可信客户端。重新加载项目，按客户端提示确认授权，让 Agent 调用 `memory.list` 后点击 **刷新**。最近调用时间只表示该客户端标签下曾有成功调用。要断开连接，删除配置中的 Memora 条目并重启客户端。客户端可能将已采纳的记忆发送给其模型服务商。

### 从核对原文到对话试用

| 批量审核 | 解决冲突 |
| --- | --- |
| [![勾选两条建议并展开项目规则原文](docs/screenshots/review.jpg)](docs/screenshots/review.jpg) | [![对照两种批量导入策略和各自的原文](docs/screenshots/conflict.jpg)](docs/screenshots/conflict.jpg) |
| 展开发布检查清单的出处，核对后批量采纳。 | 超过 500 条记录时，对照原文决定提示拆分还是转入后台。 |

采纳项目记忆后，选择 **在对话中试用**。核对引用编号和问题，再发送给本机 Agent。回答旁的编号可打开来源。新对话默认按问题检索本项目已采纳的记忆。在 **来源** 中可调整预算，Git 仓库还可以选择代码、提交、知识和检索意图。选择「不附加」只关闭本轮资料检索，对话历史仍会保留。

## 用本机模型整理

在「项目记忆 → 模型设置」中填写对话端口、对话模型 ID、向量端口、重排端口和 Laya 端口。同一数据库共用这些设置。模型 ID 留空时使用目录中的首个模型。Memora 启动的对话、向量和重排服务会绑定这里保存的端口。自动整理和代码向量只用 Memora 启动的服务。没有由 Memora 启动的向量服务、且向量端口不是默认值时，该端口只供手动任务使用。代码索引的 CPU 辅助进程使用临时本机回环端口。进入或刷新项目时，工作台仅通过本机回环地址查询 `/v1/models`，检测时不发送记忆正文。未运行自动整理时也能进入知识库、查看时间线或手动提炼。`consolidate --port` 可临时覆盖保存的对话端口。

对需要认证的本机对话服务（如 oMLX），启动 Memora 前将 `MEMORA_CHAT_KEY_FILE` 设为只存放密钥的私有文件路径，将 `MEMORA_CHAT_KEY_PORT` 设为可信服务的端口。只有匹配的对话端口会收到密钥。密钥不会写入数据库或返回浏览器。配置密钥文件后，本机对话使用内置 Agent，停用本机 OpenCode。向量服务使用单独的免认证接口。

使用 llama.cpp 时，先启动自己的离线服务。下面的权重文件需要事先保存在本机。

```sh
llama-server --offline --host 127.0.0.1 --port 18884 -m /path/to/model.gguf -c 24576 -np 1 --reasoning off
```

扫描后，在「项目记忆」点击「开始整理」。也可以运行 `memora --project . consolidate`，用 `--port` 指定其他本机端口。只连接 IPv4 回环地址，禁用代理与重定向。请确认端口由可信的离线推理进程占用。模型需要支持 `/v1/models` 和带 JSON Schema 的 `/v1/chat/completions`。仅提供回环接口的云端转发器仍然可能把数据传出本机。

- 每次模型归并最多选取 24 组普通建议，另列模型识别出的分歧。未入选的原始资料可在「资料库」搜索。`inbox` 在首次整理后也只列当前待决摘要。
- 「修改后采纳」保留原始出处。全选只包括普通建议。冲突可暂时搁置，采纳一边会归档另一边。要改选，先撤回已采纳的版本，再从归档中选择「重新考虑」。
- 模型只阅读通过筛选的节选。可能遗漏冲突或错误推断长期偏好。出处便于人工核对，模型给出的结论没有自动生效的权限。
- 关闭模型后仍可查阅和审核。再次整理先检查本机模型。节选、去重映射、模型标识与整理规则未变时复用整轮结果，审核操作不会触发重新推理。输入有变化时复用相同请求的缓存。整理仅处理已导入记录，需要更新来源时先运行 `scan`。

## 本机向量检索

使用本机 llama.cpp 和 Qwen3-Embedding-0.6B-GGUF 的 Q8_0 权重。将模型放在仓库外，在单独的终端启动服务。

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18885 \
  --alias Qwen3-Embedding-0.6B-Q8_0 -m /path/to/Qwen3-Embedding-0.6B-Q8_0.gguf \
  --embedding --pooling last -c 8192 -b 8192 -ub 8192 -np 1
```

在项目中点「更新向量索引」或运行 `memora --project . embed`，覆盖生效记忆和当前待审摘要。加 `--history` 可同时索引待审原文。支持断点续建，内容变化后再执行一次。只使用可信的本机服务，索引与原文一样属于私有数据。

项目资料库和上下文试算支持向量与词项混合检索。服务离线时继续用词项。MCP 和对话中的「项目记忆」自动召回只使用当前生效的内容。全局搜索仍按关键词查找。

### 本机重排

在向量索引就绪后，另开终端运行支持 `/v1/rerank` 的 llama.cpp。使用 `gpustack/bge-reranker-v2-m3-GGUF` 的 Q8_0 权重，将文件保存在仓库之外。

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18886 \
  --alias bge-reranker-v2-m3 -m /path/to/bge-reranker-v2-m3-Q8_0.gguf \
  --reranking -c 8192 -b 8192 -ub 8192 -np 1
```

项目资料库的待审和已采纳搜索、测试召回、MCP recall 和项目问答自动使用本机重排。每个候选池取前 16 条，最终展示 0 到 3 条。初排同时保留向量近邻与当前摘要，减少英文词项挤掉中文摘要的情况。短英文查询会用已有的双语检索词辅助本机打分。检索词不会进入证据或 Agent 上下文。弱匹配最多一条，低于门槛可返回空。重排服务不可用时取初排前三。未建索引时沿用词项检索。空搜索、全局浏览和按历史状态查档案不受精简限制。

### 英文长句检索

在已运行本机摘要模型（默认 18884）和向量服务（默认 18885）的情况下执行 `memora --project . embed --english`。这一步会为当前待审和已采纳的含中文摘要生成本地英文译文。已有向量可以复用。建过英文索引的项目在工作台点击「更新向量索引」也会补齐新增或变更的摘要。

长英文问题会分别对原文和有效译文打分，取较高分。两者占用同一个候选位，只返回原文。未生成译文或译文打分不可用时沿用原文分数。翻译只发生在建索引时。译文与模型缓存保存在同一个本机私有数据库，和原文一样请勿上传。

## ChatDock 与 ACP

桌面端点「对话」，浏览器点击「问 Memora」，也可用 `⌘J` 打开输入栏。Enter 发送，Shift + Enter 换行。浏览器中可以收起、弹出、停靠右侧、拖动分隔线或全屏。已采纳记忆旁的试用按钮会引用该条正文，发送前可移除。本机项目对话默认检索已采纳记忆，也可以选择决策历史或不附加。全局对话默认不附加，可手动选择个人收藏。切换范围只影响本次发送的资料，开始新对话可清空先前上下文。

有引用的本机项目回答可点「提炼为待审建议」。编辑文字、核对勾选原文后，可提交新建议或提出替换，由人审核后生效。Agent 无权执行审核。浏览器对话栏的时钟按钮可在数据库中手动保存、恢复或删除本机对话。恢复后首次发送会在新会话中带上最近最多 6 轮问答，合计最多 8,000 字节。

首次会话建立后，支持相应 ACP 能力的 Agent 可以切换模式。外部 Agent 还可切换其提供的模型选项。本机 OpenCode 锁定本机模型。需要认证时请通过对应客户端登录。

工作台启动时从 PATH 和常见安装目录查找 ACP 命令。首次发送时才启动 Agent，建立 ACP v1 会话。选择器中的「已连接」表示会话已建立，悬停可查看 Agent 返回的身份。全局、各项目、不同 Agent 分别维护会话。桌面直接使用 Pero 的原生 GPUI ChatPanel，只显示本机 Agent。可新建和切换对话，点击引用编号在左侧查看证据。原生会话仅保留在当前项目窗口内，切换项目会重置。浏览器的对话独立。

- macOS 检测到 OpenCode 和 sandbox-exec 时，默认使用「OpenCode · 本机」。Memora 启动 `opencode acp`，使用临时 HOME、空工作目录和仅允许回环连接的网络策略，模型来自设置中的本机对话服务（默认 `http://127.0.0.1:18884/v1`）。先启动上面的 llama.cpp 服务。未检测到该组合时默认使用「内置 · 本机」，也可手动切换。
- 只有浏览器项目视图可使用标为「外部」的 Agent。支持 OpenCode、Codex ACP、Cursor、Claude Code ACP、GitHub Copilot、Qoder、Qwen Code 和 Gemini CLI。设置 `MEMORA_ACP_AGENT` 可指定项目默认的 ACP stdio 命令。发现命令不代表已登录或能够推理。
- 外部 Agent 会收到项目路径和手动输入的问题。Memora 拒绝记忆附件和 ACP 授权请求，不提供终端、文件或 MCP 工具。外部进程自身仍可读写文件和访问网络，可能留存对话。请只选择可信的命令，避免输入私密内容。

## MCP 与库接入

### Codex 和 Cursor 代码图谱插件

[Memora 插件](plugins/memora)包含 [memora-graph Skill](plugins/memora/skills/memora-graph/SKILL.md) 和 `mcp --code-only` 服务。三个工具分别提供定义、搜索结果和源码片段。Skill 还可以通过 CLI 查调用方、关联测试和版本差异。索引保存在本地，Agent 可能将检索到的代码发给模型服务商。

跨文件调查可按需查阅[查询模式](plugins/memora/skills/memora-graph/references/query-patterns.md)、[架构分析](plugins/memora/skills/memora-graph/references/architecture-analysis.md)、[变更影响](plugins/memora/skills/memora-graph/references/change-impact.md)和[版本比较](plugins/memora/skills/memora-graph/references/revision-analysis.md)。做[反事实验证](plugins/memora/skills/memora-graph/references/counterfactual-verification.md)时，先定位测试采集实际值的时刻，再核对提议的改动能否改变这个值。

在 Memora 仓库根目录执行以下命令。若 Agent 的 PATH 中已有支持 `--code-only` 的 `memora`，可跳过编译和 PATH 设置。

```sh
cargo build --locked --release --bin memora
export PATH="$PWD/target/release:$PATH"
export MEMORA_AGENT="$PWD/scripts/memora_agent.py"
codex plugin marketplace add "$PWD"
codex plugin add memora@memora-local
```

首次查询前，在目标 Git 仓库根目录运行 `memora code-index`。没有使用工作台自动维护索引时，源码变更后再运行一次。未建索引时，字面搜索可能返回空结果。

在目标 Git 仓库根目录启动新的 Codex 会话，试试 `$memora-graph 这个函数有哪些调用方，哪些测试覆盖了它？`。

使用 Cursor Agent 时，跳过两条 Codex 命令，在目标仓库运行 `"$MEMORA_AGENT"`。启动脚本在临时插件副本里解析指南路径，将参数原样传给 `agent`，沿用现有权限。

在目标仓库安装一次 [Cursor 规则](plugins/memora/rules/repository-analysis.mdc) 即可提供可选的分析指引。该规则不会强制应用到每个请求。

```sh
"$MEMORA_AGENT" --install-rule
"$MEMORA_AGENT" --mode ask -p "如果这个接口改成返回空列表，哪些调用方会受影响？哪些断言能发现变化？"
```

安装命令会在 Git 根目录写入 `.cursor/rules/memora-graph.mdc`，并把 Skill 和指南快照放在 `.cursor/memora/skills/memora-graph/`，供后续会话按固定路径读取。遇到内容冲突时会停止安装。升级时先检查并移走旧规则和快照，再运行安装命令。删除规则即可停用自动选择，快照可以按需删除。单次调查可以跳过安装，在问题里明确指定 memora-graph Skill 和 MCP。

插件以服务启动目录作为项目根。若客户端从其他目录启动服务，请单独配置绝对路径 `--project`。

使用其他客户端时，可以在目标仓库的 `AGENTS.md` 加入下面这句，帮助 Agent 发现 Memora。

> For questions about repository behavior across files, use the memora-graph skill and its local MCP server first. Verify decisive lines in source and tests.

### 项目 MCP 服务

每次连接首轮默认列出三个常用工具和 `tool.search`。默认是 `memory.search`、`memory.recall`、`memory.store`，启用 `--code` 后换成 `code.search`、`code.context`、`code.read`。

向 `tool.search` 传入 `{"query":"handoff."}`、完整工具名或目录中的关键词。命名空间前缀每页最多返回八份定义。自然语言每页最多返回三份定义，例如 `list memories`。可按 `more_names` 提示的全名再次检索，加载对应定义。用 `next_offset` 作为下次的 `offset` 翻页。默认情况下，发现过的工具在当前连接内保持可见。可见工具集合变化时，服务端发送 `notifications/tools/list_changed`。

客户端如果缓存首轮列表，可以用 `memora mcp --code --pin-tool code.def --pin-tool code.impact` 直接展示 6 个工具。固定工具不占发现窗口。重复名称只计一次，未知或未启用的工具会导致启动失败。固定展示只改变可见性。通过 `tool.search` 调用仍需显式授权并在当前连接搜索过该工具。

按任务启动连接时，可以用 `memora mcp --code --tool-task "code.explain" --compact-tools`。宿主提供 1–256 个 UTF-8 字节的简短提示，避免把敏感信息放进命令行。首轮最多预加载三项，占用发现窗口。委托读取仍需显式搜索。

- 可多次传入 `--tool-group` 固定工具组。支持 `code`（需要 `--code`）、`memory`、`session`（可移交会话）、`graph`（领域知识图谱）。启用 `--code` 时，`graph` 还会固定 `graph.query`、`graph.path`、`graph.chain` 和 `graph.communities`。同名单项和组内工具自动去重。
- `--compact-tools` 去掉重复的 Schema 版本声明，缩短发现说明。没有授权时，两种模式都要求提供 `query`，并隐藏委托参数 `call` 和 `arguments`。服务端仍会校验输入和授权。
- 调用出错时提示检查输入参数或搜索可用工具。部分成功结果通过 `_meta["memora.dev/nextTools"]` 提供后续只读工具名，宿主决定是否展示。推荐不会加载或调用工具。
- 同一命名空间内，如果只有一个无需参数的只读工具声明了名称和类型匹配的输出字段，任务规划可补入该前置读取。只返回文本的工具无法通过这种方式建立关联。`--tool-task-tokens N` 配合 `--tool-task` 限制额外预载量，按每份定义的 JSON 字节数除以四向上取整。预算过低可能漏掉前置工具。
- 可选的自动扩展使用 `--tool-expansion-cache PATH --tool-expansion-port PORT --tool-expansion-model ID`。可信本机聊天服务每次接收一个公开工具定义，生成十条检索短语。加 `--tool-expansion-only` 可预先构建缓存，生成未完成时明确报错。见[评测与复跑命令](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/docs/mcp-toolsearch-audit.md)。
- 预热后只需指定 `--tool-expansion-cache PATH --tool-expansion-model ID` 即可离线运行 BM25 + Re-Invoke。已有 SQLite 缓存按只读方式打开，缺失的工具条目使用原生字段，不连接生成服务。
- 可选的 `--tool-rerank-port PORT --tool-rerank-model ID` 会把查询或任务提示、最多十个候选的公开定义发送给可信本机聊天模型，选出零至三个工具。启动时校验模型 ID，请求失败或编号非法时退回原检索。自然语言检索会增加一次模型调用，执行权限保持独立。
- `--tool-feedback` 根据近期调用成败和连续重复搜索调整单页内有歧义的只读候选。计数和最近一次查询摘要只保留在当前连接。
- 可用 `--tool-profile guided` 补充字段和失败恢复提示，或用 `lean` 缩短提示。两者均配合 `--tool-task` 规划至多三项读取，压缩定义并省略部分只读结果中值为 null 的对象字段。默认 `standard` 保留原始返回结构。见[实测报告](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/toolsearch/efficiency.md)。
- 在 `guided` 下，向 `knowledge.query` 传入 `memory:*` 可浏览已批准的记忆来源，传入 `memory:42` 可精确查找记忆 42 对应的知识节点。查贡献者时，将整数 `memory_id` 传给 `memory.explain`。查溯源详情时，将节点 `id` 传给 `knowledge.inspect`。
- `--tool-history PATH` 启用反馈并将成功的读取工具转移次数存入独立 SQLite 文件。按项目和客户端隔离时请使用不同路径。该文件不保存查询、参数和结果文本。
- `tool.search` 默认用分字段 BM25 检索已启用工具的名称、公开标题与说明、输入和输出元数据及可选的自动扩展。写工具也可被发现。委托执行仍须显式授权且先发现工具。只有任务规划会补入前置读取。
- `--tool-embedding-port PORT` 向可信本机 Qwen3-Embedding-0.6B-Q8_0 服务发送上述字段和自然语言查询（含任务提示）。两路独立召回后按倒数排名融合，保留兼容参数 `--tool-rrf`。精确名称和带点的前缀浏览跳过向量检索。向量服务出错时沿用词项顺序。混合查询最多返回三项，不翻页。降低 `--tool-min-cosine` 默认值 0.70 可提高召回，也会增加误报。

宿主如果能在模型首轮请求前获取任务，可以在同一连接上先用简短任务描述调用 `tool.search`，再读取 `tools/list`。这样首轮就能看到相关工具，无需长期固定整个工具组。

长会话可用 `memora mcp --tool-window 8`，让 `tools/list` 展示 4 个核心工具、固定工具和最多 8 个新发现的工具。成功调用过的可见工具会优先保留，随着新工具加入，这种优先级逐渐降低。窗口最小为 8，确保能容纳一整页。移出窗口的工具可以通过精确名称重新发现，已启用的工具仍可直接按名调用。搜索不会开启代码访问。建议在收到通知后能刷新工具列表的客户端使用此选项。

如需通过 `tool.search` 代为读取，可以启动时逐项授权，例如 `memora --project /path/to/project mcp --code --allow-tool-call code.def`。在同一连接上两次调用 `tool.search`。

1. 传入 `{"query":"code.def"}`，确认返回的 `callable` 包含 `code.def`。
2. 传入 `{"call":"code.def","arguments":{"symbol":"OrderFactory"}}`，获取原工具的结果。只要该工具仍在当前连接的列表中，就可以重复调用。工具移出窗口后，需先重新搜索才能使用 `call`。

**只授权可以共用 `tool.search` 审批的读取操作。** 客户端看到的是外层调用，可能不会再单独审批目标工具。默认只允许发现。每次指定一个 `--allow-tool-call`，可重复指定。支持 `memory.list`，启用 `--code` 后还支持 `code.def`、`code.explain`、`code.neighbors` 和 `code.impact`。授权涵盖目标工具的完整参数范围，包括它支持的历史版本。未启用或不支持的名称会导致启动失败。授权仅影响通过 `tool.search` 的调用，直接调用仍遵循客户端策略。

给各客户端配置相同的绝对项目目录、相同的本地数据库和不同的 `--agent` 标签。stdio 进程不会主动扫描。示例参数用实际绝对路径替换。

```json
{
  "mcpServers": {
    "memora": {
      "command": "memora",
      "args": ["--project", "/path/to/project", "mcp", "--agent", "editor"]
    }
  }
}
```

Rust 宿主可以单独使用 [memora-memory](crates/memory) 做采集和审核，或用 [memora-context](crates/context) 的 `ContextEngine::for_store(&store)` 做任务召回与历史查询。应用编排走 [memora-runtime](crates/runtime) 的 `MemoraService`。这些 crate 默认都不依赖 UI 或模型服务。见[架构说明](docs/architecture.md)和[上下文测试](tests/context.rs)。

云端或远端 Agent 可通过 `memora handoff export/push` 把结构化交接单写到 `refs/memora/handoffs/<id>` 或 `.memora-handoff.json`。本地执行 `memora handoff pull/import` 后，用 `resume` 查看工作区漂移并生成接手 brief。MCP 对应工具为 `session_handoff.*`。同一项目内的 WorkItem 交接使用 `memora handoff prepare|get|claim|context|complete` 和 MCP `handoff.*`。详见 [memora-handoff](crates/handoff)。

要对齐 Cursor Continue On，先用 `memora session-convert` 把 Claude Code、Codex、Cursor、Pi、Omnigent 或 Orca 的 transcript 转成 `memora.session/v1`，再用 `memora continue --on local|worktree|bundle` 落到当前检出、隔离 worktree 或可移植包。MCP 对应 `session.convert` 与 `session.continue`，只接受内联 JSONL。格式见 [session JSONL](docs/session-jsonl.md)。

Rust 消费方可用 `cargo add memora --path ../memora --no-default-features` 跳过 CLI、MCP 与 Web 依赖。`Center::open(db_path, project_dir)` 与 `MemoraService::open(db_path, project_dir)` 绑定项目。调用时传入 Unix 秒，示例见 [生命周期测试](tests/lifecycle.rs)。桌面端进程内调用 `MemoraService` 与 `WorkbenchHandle`，命令入口见 `desktop/src/studio/client.rs`。在浏览器打开当前会话时，仍使用回环工作台 URL。

## 隐私

- 数据库默认位于 `~/.local/share/memora/center.sqlite3`。可用全局参数 `--db` 指向其他私有目录。库包含明文历史、手动保存的问答、路径、模型输出缓存和 FTS 索引。不要放入代码仓库、云同步盘或公开 CI。
- Memora 不向外部服务上传记忆，也不改写原始 Agent 文件。MCP 客户端可能把**已批准的正文**发往其模型服务。审核时检查正文里的路径、账号及其他敏感信息。内置字符串过滤只覆盖部分常见凭据。
- 撤销、替代和来源下线只影响后续可见性。历史和审计仍保留。需销毁测试数据时，先退出相关进程，再删除专用测试目录。
- 面向单机可信用户。具有本机文件或 Shell 权限的进程仍能读数据库或运行 CLI。项目过滤与 Agent 标签不能提供多租户鉴权。

## 命令行

从源码安装需要支持 Rust 2024 的稳定版 Rust 和 C 编译器。

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

也可以从 [GitHub Releases](https://github.com/phodal/memora/releases) 下载适合系统的独立 CLI，并将可执行文件放到 PATH 中。支持 macOS、Linux（glibc）与 Windows 的 x64 和 ARM64。

使用 Node.js 18 或更高版本，可以通过 [@phodal/memora](https://www.npmjs.com/package/@phodal/memora) 在当前目录试用项目记忆。npm 0.0.1 尚不支持代码检索。

```sh
npx @phodal/memora --project . web
```

### 从文档追到实现

在 Memora 源码目录运行以下命令，可以从 README 的架构章节找到打开数据库的代码。每条边带有来源文件、行号和置信度。

```sh
memora graph build --format graphify --output graph.json
memora graph query --seed 'README.md#architecture' --depth 2 --direction out
memora graph path 'README.md#architecture' 'crates/memory/src/store.rs::MemoryStore::connection' --relation REFERENCES,CALLS --weighted --html path.html
memora graph chain 'src/lib.rs::Center::open' 'crates/memory/src/store.rs::MemoryStore::connection'
memora graph communities --limit 5
```

查询自动刷新当前项目的工作树索引。用 `--html path.html --with-source` 可以把本次结果的证据行放进离线页面。导出可能含有项目内部信息，请留意文件的分享范围。默认只运行确定性解析，本机模型提出的关系需要审核。详见[统一证据图的设计与使用](docs/evidence-graph.md)和[实测记录](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/graph/evidence.md)。

### 接入自己的项目

```sh
cd /path/to/project
memora --project . discover
memora --project . scan
memora --project . sources
memora --project . search "构建"
memora --project . sessions "人工审核" --agent codex
memora --project . session 42 --before 3 --after 4
memora --project . recall "修改审核逻辑" --file src/mcp.rs --symbol Recall --trace
memora --project . inbox --limit 5
```

- `discover` 列出来源，可能读取首行确认归属。`scan --archives` 额外读取 Codex 归档与压缩文件。`watch --seconds 60` 在前台轮询，退出即停止。
- `search` 是个人历史检索，包含待审和历史版本。`search --active` 与 `recall` 只取当前已批准项。默认召回会扣留代码锚点已过期的已批准记忆，并分别报告审核状态与适用性（`current` / `uncertain` / `stale` / `unchecked`）。无代码位点的记忆标为 `unchecked`。`explain ID` 在本地展示原始路径、位置、审计、版本关系及适用性原因。
- 在 **资料库 → 历史会话** 或 `sessions` 查看本项目已导入的消息。把示例中的 42 换成搜索结果的 `occurrence`，即可核对相邻消息和会话末尾。重复文本可以分别定位。`embed --history` 可启用本机语义检索。历史搜索仅在本地开放。
- `recall` 可重复传入 `--file` 和 `--symbol` 匹配记忆正文中的完整路径与标识符。命令不会读取指定文件。`--trace` 解释命中原因、排名及字节预算。
- `distill "结论" ID1 ID2` 从导入记录创建摘要。`store "结论" --kind decision --topic storage.engine` 提交独立候选，`--replaces ID` 指明替代目标。`--valid-until` 使用 Unix 秒。
- `review ID approve` 批准整条正文，`reject` 拒绝候选，`revoke` 撤回已批准项。优先审核简短摘要。`reindex` 由全库的正文重建检索索引。

### 查找代码和历史决策

[代码索引架构图](crates/code/README.md)说明跨工作树复用、设备调度、本地中译英配置和可选的 `code --refine` 精排。

从 Auggie 冷启动到 Memora 的默认策略，见 [Pero 索引与检索算法复盘](docs/pero-indexing-retrospective.md)。

在桌面或 Web 工作台打开 Git 项目后，Memora 自动索引 Git 已跟踪、未命中忽略规则的 Rust、Go、JS、TS、JSX、TSX、Python、Java、Kotlin、C 和 C++ 源码，跳过 `vendor/` 目录，包括未提交的修改。Markdown、MDX 和 SQL 使用独立的全文索引，命中时返回源文件行号，不生成向量。新文件需先加入 Git。即使通过 `git add -f` 跟踪，匹配 `.gitignore`、`.git/info/exclude` 或 Git 全局忽略规则的文件也会被排除。工作台收到文件变化事件后会合并短时间内的连续保存，并保留每两秒一次的检查。数据库包含源码片段，请妥善保管。

Web 工作台可从「项目记忆」点击「查找代码」。检索时按已覆盖符号的比例调整语义权重。工作台和显式启用代码检索的 MCP 进程按项目复用向量矩阵，每个进程最多保留 256 MiB 向量数据。设置 `MEMORA_INDEX_MATRIX=0` 可改用 SQLite 流式扫描。单次 CLI 默认使用流式扫描。

首次建库期间可运行 `memora code "AppChatScope"` 查找字面量。返回的 `literal_only: true` 和 `kind: "text"` 表示字面命中。首条声明可以附带局部解析的首段预览。结构索引就绪后，查询会返回符号、正文片段和调用关系。默认查询遇到唯一的非生成代码名称，校验文件可见性和内容后可跳过向量推理。没有启动本机模型时也可以使用这些功能。

在 **本地模型** 中启动 `Qwen3-Embedding-0.6B-Q8_0`，向量端口可保留默认 `18885`，也可改成其他本机端口。勾选随工作台启动即可自动恢复。工作台默认生成符号和模块的短摘要向量。混合检索会为前 8 个结果中缺少向量的命中片段请求正文向量，后续查询可使用它们。`--lexical` 会跳过模型调用和正文请求。侧栏分开显示语义覆盖和正文片段数。

在兼容的 Apple Silicon 机器上，Memora 使用 Metal 批处理，大项目另启最多 6 线程的 CPU 辅助进程。设置 `MEMORA_INDEX_CPU_THREADS=0` 可关闭辅助推理。前台检索和本机对话优先。使用同一私有数据库的 Git 关联工作树可共享相同权重、相同表示和相同模型输入的向量，各自保留文件范围和行号。独立克隆不会共享。详见 [Pero 冷启动和召回实测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/indexing/README.md)。

单独使用 CLI 时，在 Git 项目根目录运行 `memora code-index`，改动后再次运行。只有使用 `--history` 联查会话时才需要先运行 `memora scan`。

`code-index` 默认开启 [SQLite WAL](https://www.sqlite.org/wal.html)，让本机 MCP 在索引刷新期间继续读取已提交的数据。该模式保存在数据库中。如果数据库放在网络文件系统上，从首次建库起就应使用 `code-index --keep-journal-mode` 保留原日志模式。

```sh
memora code-index
memora code-deps crates/code/src/lib.rs
memora code "ContextEngine::simulate"
memora code "桌面端跨页合并为什么漏掉证据" --history
```

`code-deps` 接受项目相对路径，列出已解析的本地导入与反向依赖，包含导入行、别名和目标文件。移动模块或修改导入后需要重新索引。动态导入、包路径别名等写法可能无法识别。

`code` 分别给出定义和命中片段的起止行，还会标出可能的调用方、被调用方和调用行号。检索综合定义、片段、代码表达式、文件名和可选向量。可以在问题中指定相对路径，例如 `memora code "crates/code/src/lib.rs 里的 refresh"`。默认沿调用关系和导入关系反向查找一跳，能找到使用某类型或回调的代码。`--no-expand` 关闭两种排序扩展，仍保留调用信息。详见[跨仓库召回评测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/recall/README.md)。

`code` 分别给出定义和命中片段的起止行，还会标出可能的调用方、被调用方和调用行号。默认沿调用关系扩展一跳。调用位置和 `expanded_from` 中的 `resolution`、`confidence` 分别说明解析依据和排序权重。同名或动态方法推测可能指向错误的实现。查找实现时优先考虑被调用方，查找调用者、影响范围或测试时偏向调用方。使用 `--no-expand` 可保留调用信息并关闭图排序。升级后在每个项目重新运行 `code-index`，需要向量时加 `--embed`。

Rust 方法会参考局部类型标注、构造调用、参数和字段推断接收者。对通过 JSON POST 封装发送的固定操作名，若能匹配 Rust 命令枚举，`dispatches` 会给出一条候选路径，包含浏览器入口、请求封装、命令分支及实现。在本仓库可试 `memora code model_status --lexical`。索引读取 Git 跟踪的 Cargo 清单以识别本地路径依赖，只保留清单摘要，清单正文不参与检索或向量编码。推断范围和实测结果见 [P1 评测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/p1/README.md)。

工作台向量就绪后可试用扩展的模块召回，运行 `memora code "草稿的来源在哪里检查" --modules --limit 12`。每个命中的 `purpose` 包含从源码抽取的名称、注释、调用词或主题词。查询会参考文件与上级目录的语义，补充项目内的相关词。`--modules --lexical` 只加用途词项检索及标识符匹配。扩展模式在 [Pero 和 Entrix 的盲测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/modules/README.md)中降低了文件首位命中数，默认关闭。

启用 `memora mcp --code` 后，可用 `code.context` 在字节预算内获取关联文件、签名和位置，再用 `code.read` 按需读取经校验的源码区间。详见[代码导航与检索诊断](docs/code-navigation.md)。

`--history` 会显示未审核的本地会话和引用位置，可用 `memora session <occurrence>` 复核。默认 MCP 不开放代码工具。显式启动 `memora --project . mcp --code` 后，客户端可通过 `code.search` 读取绑定项目的源码片段，可能将它们转发给模型服务。该工具不返回会话历史。需要所有正文的向量时，可显式运行 `memora code-index --embed`。它沿用独立的全量索引路径。会话向量仍需手动运行 `memora embed --history`。

查找实际实现时，`implementation_basis` 会标出首位选择所依据的命令路径、测试调用的方法或与问题动作匹配的被调用方。语义查询可以分别编码测试描述和目标行为。可用 `--no-expand` 关闭这些图排序规则。

可运行 `memora code "桌面端更新失败时在哪里回滚" --rerank`。命令路径或测试调用已支持首位结果时，`rerank.status` 可返回 `graph`，省去聊天模型调用。其余符合条件的查询将最多八段压缩后的代码交给配置的本机聊天模型，从中选择一项移到首位。展示的源码片段保留原文。也可以改用 `--rerank-full` 比较完整候选片段，即使命令或测试已有匹配也会交给聊天模型。两者默认关闭，彼此互斥，不能与 `--lexical` 同用，模型调用失败时保留初排。详见[实现首位和延迟评测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/first/README.md)。

用 `memora code "桌面端更新失败时在哪里回滚" --rerank=auto` 开启按需重排。首位候选的向量相似度明显领先，且没有同名候选时，跳过聊天模型并返回 `rerank.status = "confident"` 和余弦相似度差值。两种模式共用已配置的本机聊天模型。详见[小模型与跨仓库评测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/cost/README.md)。

实验性 `--rerank=laya` 通过本机 R2 服务对前 12 个符号打分，`--rerank=gar` 还可以再查一轮调用图邻居。在 Pero 上两者的首位命中都低于初排，默认关闭。见[启动方法](tools/laya/README.md)和[中英文实测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/README.md)。

加 `--features jev` 构建后，CLI 可选 `--rerank=bilingual` 在本地融合原文和中译英结果，或 `--rerank=jev` 在低置信度时将问题、译文、文件路径和代码片段发送给 TypeSafe。见[配置和 Pero 实测](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/routing.md)。

### 从源码运行 macOS 桌面端

若从源码启动桌面端，请在仓库根目录运行以下命令。

```sh
node desktop/cargo.mjs run --locked
```

桌面构建使用 Pero 的主题与 GPUI Kit 补丁脚本。请分别将 `PERO_PATH` 和 `PERO_GPUI_KIT_PATH` 指向 [Pero](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 和 [GPUI Kit](https://github.com/longbridge/gpui-kit/tree/e97fe438129c5e4ccab504f2e6fafd9a4e396bba) 的本地检出目录。单独使用核心 crate 或浏览器无需这两个仓库。

## 贡献与验证

[![CI](https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/phodal/memora/actions/workflows/ci.yml)

提交问题或修复时请附上最小复现步骤和合成数据。请勿附带真实会话、数据库、访问链接、模型文件或含私人路径的日志。

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

按[评测仓库说明](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/README.md#running-the-imported-suites)准备独立工作树，构建后运行 `python3 scripts/bench_context.py` 可在临时目录中导入 2 万条合成消息，测量历史搜索和会话定位的耗时。每项预热一次，统计 5 次本地 CLI 调用的中位数，包含进程启动时间。

安装 Playwright 1.57.0 和对应的 Chromium 后，可运行 `node scripts/check_workbench.cjs` 验证浏览器流程。CI 会将依赖安装在临时目录。

Windows CI 会编译整个 workspace，并冒烟测试 release CLI。

测试仅使用临时合成数据。最后一个脚本启动两个本地 MCP 进程，在它们保持连接时执行审核、替代与撤销。

## 许可证

[![License: MITNC-1.1](https://img.shields.io/badge/License-MITNC--1.1-red.svg)](https://github.com/the-shop/mitnc/blob/v1.1/LICENSE)

Memora 代码采用 [MIT + No Capture License (MITNC-1.1)](LICENSE)（Source-Available 许可证），[生成的查询表](crates/code/data/QUERY-GRAMMAR.md)采用 CC BY-SA 4.0。发行包的 LICENSE 包含内嵌数据的署名。
