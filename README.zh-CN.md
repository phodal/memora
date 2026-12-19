<p align="center"><img src="web/memora.svg" width="88" alt="Memora"></p>

# Memora

[![CI](https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/phodal/memora/actions/workflows/ci.yml)

[English](README.md) · **简体中文**

**把散落在编程助手会话里的经验，整理成可复用的项目记忆。**

Memora 是本地运行的项目记忆工作台。你可以在一个窗口里核对不同 Agent 的原话、处理冲突，再预览下次任务会用到哪些规则。记录保存在本机，只有采纳后才会进入项目的 MCP 召回结果。

[快速开始](#快速开始) · [工作台](#本地工作台) · [本机模型](#用本机模型整理) · [MCP](#mcp-与库接入) · [命令行](#命令行) · [隐私](#隐私)

![Atlas 项目总览，包含四条整理建议、一组冲突和五条已采纳记忆](docs/screenshots/overview.jpg)

[下载离线 HTML 演示](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) · [查看源文件](docs/demo.html)

保存后用浏览器打开，按 ← 和 → 切换四个只读视图。截图和 HTML 快照来自实际运行的 Memora 工作台，使用虚构项目 Atlas 的模拟规则。浏览演示无需启动服务或模型。

## 快速开始

**下载 Mac 版 Memora 0.0.2** · [Apple 芯片](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-arm64.zip) · [Intel](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-x64.zip)

解压后将 **Memora.app** 拖入「应用程序」并打开。当前版本使用临时签名，未经 Apple 公证，macOS 可能会拦截首次启动。

选择 **打开文件夹**，打开你正在开发的项目。点击 **导入项目记录** 后，Memora 才会读取项目规则和属于该项目的本机会话。

- **想先浏览？** 打开 **资料库**，搜索某个技术决策，查看原始出处。
- **想整理大量会话？** [配置本机模型](#用本机模型整理)后，在 **项目记忆** 点击 **开始整理**。核对建议，勾选后点击 **采纳所选**。有冲突的建议可以单独处理。
- **想知道 Agent 会读到什么？** 打开 **上下文**，输入下一项任务，点击 **模拟召回**。

### 不用模型试一次

可以用一个空文件夹试用，在里面创建 `AGENTS.md`，写入一行 `Run cargo test before release.`。

1. 打开这个文件夹，点击 **导入项目记录**。
2. 打开 **资料库**，选择这条规则，核对 **来源追溯**。点击 **提炼**，填入 `Run cargo test before release`，选择 **创建待审摘要**。
3. 在新摘要中点击 **采纳记忆** 并确认。原始记录可以留在待审列表。
4. 打开 **上下文**，在 **当前任务** 输入 `cargo`，点击 **模拟召回**。在 **当前 MCP 结果** 中应能看到刚采纳的摘要。

## 本地工作台

工作台目前使用中文界面。默认从「全部项目」进入。在 macOS、Linux 或 Windows 上[安装命令行工具](#命令行)后，运行 `memora web` 打开浏览器工作台，或直接打开下载的 Memora.app。

- 点击「打开文件夹」。桌面端使用系统目录选择器，浏览器端输入服务所在电脑的绝对路径或以 `~/` 开头的路径。只有点击「导入项目记录」或「更新项目记录」才执行扫描。导入完成后可以选择「开始整理」。
- 「全局记忆」汇总当前数据库里已打开或已导入的项目。默认显示模型建议和已采纳内容。输入关键词会跨项目搜索全部记录，选择结果后进入对应项目。点左上角项目名返回。全局视图只用于查阅，审批和上下文试算限定在项目内。
- `--project /path/to/project` 可直接进入指定目录。在工作台中它仅控制初始页面，持有工作台链接的人可以查看整个库。MCP 仍按项目隔离。
- 浏览器入口只监听 `127.0.0.1`，启动后在终端输出带临时访问密钥的链接。请勿转发或截图。停止进程后链接失效。
- 桌面入口为独立的 GPUI Kit 0.11 应用。工作台页面由原生 GPUI 绘制，文案、布局和数据与浏览器入口一致，仍通过本机 `/api` 读写。点击标题栏的「在浏览器中打开」可访问同一服务，关闭桌面窗口也会停止该服务。
- **今日** 显示待确认的分歧、普通建议、已采纳的知识和最近变化。选择时间线中的一条记录可以查看版本与原始证据。新规则与已知规则冲突时需单独确认替换，旧规则在确认后退出召回。
- **知识库** 提供「有用」「少推荐」两种反馈。再次点击取消。反馈只调整召回排序。收藏的已采纳摘要可在全局「个人收藏」查看，撤回、失效或被替代后不再出现在收藏列表中。项目检索不会自动引入其他项目的收藏。
- **资料库** 支持全文搜索、类型和 Agent 筛选。选中记忆后展开证据、查看历史，按需采纳、拒绝或撤回。用「多选」跨页选取原始观察，合并提炼成单独的候选。用 `/` 聚焦搜索框，方向键切换记录。
- **上下文** 输入任务或检索词，设定 UTF-8 字节预算。实际结果与 `memory.recall` 共用规则。勾选待审记录可以模拟它们参与排序时的输出。试算只影响预览，不会写入审核记录。点击命中项可回到审核详情。
- 两个入口都支持 `--db` 选择私有数据库。命令行也可用 `memora watch` 单独采集。

### 首次体验

从 0.0.1 升级时，请先手动替换一次应用。0.0.2 起可在设置中开启自动更新。

空库中点击 **查找最近项目**，Memora 会从 Codex、Claude Code、Pi 和 Qoder 最近修改的最多 128 个会话文件中读取首行，列出最多五个可打开的目录。选中 Git 项目后会在本机索引已跟踪的源码。导入会话需单独点击。

连接可信的本机离线模型后，选择 **导入并整理** 一次完成两步，或选择 **仅导入**。没有模型也可以导入并在资料库手动提炼。整理完成后，「今日」优先显示需要确认的分歧和最多三条普通建议。展开出处，核对后再采纳。

### 同步与接入

在 **项目记忆** 中打开 **同步与接入**。后台同步默认关闭，按项目保存。选择 1、5、15 或 60 分钟后，工作台会先检查一次，再按间隔增量导入。切换项目、关闭浏览器标签页都不影响后台任务。退出桌面程序或停止 Web 服务后暂停，下次启动会恢复。默认只同步记录。勾选 **有变化时自动整理** 后，首次整理会排队，之后有变化才会再次整理。任务会等待由 Memora 启动的对话模型就绪。建议留在待审核列表中，由你决定是否采纳。已导入记忆的向量仍需手动建立。

在 **本地模型** 中选择可信的本机 `llama-server`，也可以通过 PATH 或 `MEMORA_LLAMA_SERVER` 指定。选择支持结构化输出的对话 GGUF（分卷文件选第一卷），点击 **启动**。向量检索和重排可分别配置 Qwen3 和 BGE 模型。每个模型都可以单独勾选 **随工作台启动**。Memora 不会下载权重，退出时只停止自己启动的服务。

macOS 的 **桌面应用更新** 支持手动检查，默认关闭自动更新。开启后，已安装的应用会在启动时检查 GitHub 公开正式版，并下载符合本机架构的新版。请求不携带记忆内容。Memora 会对照 GitHub 元数据校验 SHA-256，并检查应用标识、版本、架构和代码签名，重启安装前需要你确认。临时签名无法证明发布者身份。直接运行开发二进制文件只能检查版本。

选择 Codex、Claude Code 或 Cursor，展开 **查看配置** 后点击 **创建项目配置**。对应文件为 `.codex/config.toml`、`.mcp.json` 和 `.cursor/mcp.json`。已有文件不会被覆盖，请仅合并 Memora 的服务条目。路径指向当前程序、项目和数据库，请勿提交配置。请先把桌面应用移到「应用程序」再接入，程序移动后需更新路径。

只连接可信客户端。重新加载项目，按客户端提示确认授权，让 Agent 调用 `memory.list` 后点击 **刷新**。最近调用时间只表示该客户端标签下曾有成功调用。要断开连接，删除配置中的 Memora 条目并重启客户端。客户端可能将已采纳的记忆发送给其模型服务商。

### 从核对原文到预览上下文

| 批量审核 | 解决冲突 |
| --- | --- |
| [![勾选两条建议并展开项目规则原文](docs/screenshots/review.jpg)](docs/screenshots/review.jpg) | [![对照两种批量导入策略和各自的原文](docs/screenshots/conflict.jpg)](docs/screenshots/conflict.jpg) |
| 展开发布检查清单的出处，核对后批量采纳。 | 超过 500 条记录时，对照原文决定提示拆分还是转入后台。 |

**上下文实验室**展示 Agent 能召回的内容。这里的发布任务在 512 字节预算内选入了两条已采纳规则，待审建议仍可单独试算。

![深色模式下的上下文实验室，两条发布规则共占 163 字节](docs/screenshots/context.jpg)

## 用本机模型整理

在「项目记忆 → 模型设置」中填写对话端口、对话模型 ID 和向量端口。同一数据库共用这些设置。模型 ID 留空时使用目录中的首个模型。自定义端口用于手动发起的任务。自动整理和代码向量只用 Memora 启动的服务，主端口分别为 `18884` 和 `18885`。代码索引的 CPU 辅助进程使用临时本机回环端口。进入或刷新项目时，工作台仅通过本机回环地址查询 `/v1/models`，检测时不发送记忆正文。未运行自动整理时也能进入知识库、查看时间线或手动提炼。`consolidate --port` 可临时覆盖保存的对话端口。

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

项目资料库的待审和已采纳搜索、Context Lab、MCP recall 和项目问答自动使用本机重排。每个候选池取前 16 条，最终展示 0 到 3 条。初排同时保留向量近邻与当前摘要，减少英文词项挤掉中文摘要的情况。短英文查询会用已有的双语检索词辅助本机打分。检索词不会进入证据或 Agent 上下文。弱匹配最多一条，低于门槛可返回空。重排服务不可用时取初排前三。未建索引时沿用词项检索。空搜索、全局浏览和按历史状态查档案不受精简限制。

### 英文长句检索

在已运行本机摘要模型（默认 18884）和向量服务（默认 18885）的情况下执行 `memora --project . embed --english`。这一步会为当前待审和已采纳的含中文摘要生成本地英文译文。已有向量可以复用。建过英文索引的项目在工作台点击「更新向量索引」也会补齐新增或变更的摘要。

长英文问题会分别对原文和有效译文打分，取较高分。两者占用同一个候选位，只返回原文。未生成译文或译文打分不可用时沿用原文分数。翻译只发生在建索引时。译文与模型缓存保存在同一个本机私有数据库，和原文一样请勿上传。

## ChatDock 与 ACP

底部「问 Memora」或 `⌘J` 打开输入栏。Enter 发送，Shift + Enter 换行。浏览器中可以收起、弹出、停靠右侧、拖动分隔线或全屏。原始记录与整理建议旁的「追问」附上该条正文，发送前可移除。本机项目对话可以带上匹配的已采纳记忆，或切换到待确认、决策历史和不附加。全局对话默认不附加，可手动选择个人收藏。切换范围只影响本次发送的资料，开始新对话可清空先前上下文。

有引用的本机项目回答可点「提炼为待审建议」。编辑文字、核对勾选原文后，可提交新建议或提出替换，由人审核后生效。Agent 无权执行审核。浏览器对话栏的时钟按钮可在数据库中手动保存、恢复或删除本机对话。恢复后首次发送会在新会话中带上最近最多 6 轮问答，合计最多 8,000 字节。

首次会话建立后，支持相应 ACP 能力的 Agent 可以切换模式。外部 Agent 还可切换其提供的模型选项。本机 OpenCode 锁定本机模型。需要认证时请通过对应客户端登录。

工作台启动时从 PATH 和常见安装目录查找 ACP 命令。首次发送时才启动 Agent，建立 ACP v1 会话。选择器中的「已连接」表示会话已建立，悬停可查看 Agent 返回的身份。全局、各项目、不同 Agent 分别维护会话。桌面直接使用 Pero 的原生 GPUI ChatPanel，只显示本机 Agent。可新建和切换对话，点击引用编号在左侧查看证据。原生会话仅保留在当前项目窗口内，切换项目会重置。浏览器的对话独立。

- macOS 检测到 OpenCode 和 sandbox-exec 时，默认使用「OpenCode · 本机」。Memora 启动 `opencode acp`，使用临时 HOME、空工作目录和仅允许回环连接的网络策略，模型来自设置中的本机对话服务（默认 `http://127.0.0.1:18884/v1`）。先启动上面的 llama.cpp 服务。未检测到该组合时默认使用「内置 · 本机」，也可手动切换。
- 只有浏览器项目视图可使用标为「外部」的 Agent。支持 OpenCode、Codex ACP、Cursor、Claude Code ACP、GitHub Copilot、Qoder、Qwen Code 和 Gemini CLI。设置 `MEMORA_ACP_AGENT` 可指定项目默认的 ACP stdio 命令。发现命令不代表已登录或能够推理。
- 外部 Agent 会收到项目路径和手动输入的问题。Memora 拒绝记忆附件和 ACP 授权请求，不提供终端、文件或 MCP 工具。外部进程自身仍可读写文件和访问网络，可能留存对话。请只选择可信的命令，避免输入私密内容。

## MCP 与库接入

每次连接首轮列出三个常用工具和 `tool.search`。默认是 `memory.search`、`memory.recall`、`memory.store`，启用 `--code` 后换成 `code.search`、`code.context`、`code.read`。

向 `tool.search` 传入 `{"query":"handoff."}`、完整工具名或英文关键词，每页最多返回八份工具定义。用 `next_offset` 作为下次的 `offset` 翻页。新发现的工具在当前连接内保持可见，服务端会发送 `notifications/tools/list_changed`。已知名称的客户端仍能直接调用已启用的工具。搜索不会开启代码访问。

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

Rust 消费方可用 `cargo add memora --path ../memora --no-default-features` 跳过 CLI、MCP 与 Web 依赖。`Center::open(db_path, project_dir)` 与 `MemoraService::open(db_path, project_dir)` 绑定项目。调用时传入 Unix 秒，示例见 [生命周期测试](tests/lifecycle.rs)。桌面端进程内调用 `MemoraService` 与 `WorkbenchHandle`，命令入口见 `desktop/src/studio/client.rs`。在浏览器打开当前会话时，仍使用回环工作台 URL。

## 隐私

- 数据库默认位于 `~/.local/share/memora/center.sqlite3`。可用全局参数 `--db` 指向其他私有目录。库包含明文历史、手动保存的问答、路径、模型输出缓存和 FTS 索引。不要放入代码仓库、云同步盘或公开 CI。
- Memora 不向外部服务上传记忆，也不改写原始 Agent 文件。MCP 客户端可能把**已批准的正文**发往其模型服务。审核时检查正文里的路径、账号及其他敏感信息。内置字符串过滤只覆盖部分常见凭据。
- 撤销、替代和来源下线只影响后续可见性。历史和审计仍保留。需销毁测试数据时，先退出相关进程，再删除专用测试目录。
- 面向单机可信用户。具有本机文件或 Shell 权限的进程仍能读数据库或运行 CLI。项目过滤与 Agent 标签不能提供多租户鉴权。

## 命令行

使用 Node.js 18 或更高版本，可以通过 [@phodal/memora](https://www.npmjs.com/package/@phodal/memora) 启动浏览器工作台。打开终端输出的本机链接，注意保密。

```sh
npx @phodal/memora web
```

从 [GitHub Releases](https://github.com/phodal/memora/releases) 下载适合系统的独立 CLI，并将可执行文件放到 PATH 中。支持 macOS、Linux（glibc）与 Windows 的 x64 和 ARM64。也可以从源码安装。

从源码安装需要支持 Rust 2024 的稳定版 Rust 和 C 编译器。

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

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
- `search` 是个人历史检索，包含待审和历史版本。`search --active` 与 `recall` 只取当前已批准项。`explain ID` 在本地展示原始路径、位置、审计及版本关系。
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

在 **本地模型** 中启动 `Qwen3-Embedding-0.6B-Q8_0`，向量端口保留 `18885`。勾选随工作台启动即可自动恢复。工作台默认生成符号和模块的短摘要向量。混合检索会为前 8 个结果中缺少向量的命中片段请求正文向量，后续查询可使用它们。`--lexical` 会跳过模型调用和正文请求。侧栏分开显示语义覆盖和正文片段数。

在兼容的 Apple Silicon 机器上，Memora 使用 Metal 批处理，大项目另启最多 6 线程的 CPU 辅助进程。设置 `MEMORA_INDEX_CPU_THREADS=0` 可关闭辅助推理。前台检索和本机对话优先。使用同一私有数据库的 Git 关联工作树可共享相同权重、相同表示和相同模型输入的向量，各自保留文件范围和行号。独立克隆不会共享。详见 [Pero 冷启动和召回实测](eval/indexing/README.md)。

单独使用 CLI 时，在 Git 项目根目录运行 `memora code-index`，改动后再次运行。只有使用 `--history` 联查会话时才需要先运行 `memora scan`。

```sh
memora code-index
memora code-deps crates/code/src/lib.rs
memora code "ContextEngine::simulate"
memora code "桌面端跨页合并为什么漏掉证据" --history
```

`code-deps` 接受项目相对路径，列出已解析的本地导入与反向依赖，包含导入行、别名和目标文件。移动模块或修改导入后需要重新索引。动态导入、包路径别名等写法可能无法识别。

`code` 分别给出定义和命中片段的起止行，还会标出可能的调用方、被调用方和调用行号。检索综合定义、片段、代码表达式、文件名和可选向量。可以在问题中指定相对路径，例如 `memora code "crates/code/src/lib.rs 里的 refresh"`。默认沿调用关系和导入关系反向查找一跳，能找到使用某类型或回调的代码。`--no-expand` 关闭两种排序扩展，仍保留调用信息。详见[跨仓库召回评测](eval/recall/README.md)。

`code` 分别给出定义和命中片段的起止行，还会标出可能的调用方、被调用方和调用行号。默认沿调用关系扩展一跳。调用位置和 `expanded_from` 中的 `resolution`、`confidence` 分别说明解析依据和排序权重。同名或动态方法推测可能指向错误的实现。查找实现时优先考虑被调用方，查找调用者、影响范围或测试时偏向调用方。使用 `--no-expand` 可保留调用信息并关闭图排序。升级后在每个项目重新运行 `code-index`，需要向量时加 `--embed`。

Rust 方法会参考局部类型标注、构造调用、参数和字段推断接收者。对通过 JSON POST 封装发送的固定操作名，若能匹配 Rust 命令枚举，`dispatches` 会给出一条候选路径，包含浏览器入口、请求封装、命令分支及实现。在本仓库可试 `memora code model_status --lexical`。索引读取 Git 跟踪的 Cargo 清单以识别本地路径依赖，只保留清单摘要，清单正文不参与检索或向量编码。推断范围和实测结果见 [P1 评测](eval/p1/README.md)。

工作台向量就绪后可试用扩展的模块召回，运行 `memora code "草稿的来源在哪里检查" --modules --limit 12`。每个命中的 `purpose` 包含从源码抽取的名称、注释、调用词或主题词。查询会参考文件与上级目录的语义，补充项目内的相关词。`--modules --lexical` 只加用途词项检索及标识符匹配。扩展模式在 [Pero 和 Entrix 的盲测](eval/modules/README.md)中降低了文件首位命中数，默认关闭。

启用 `memora mcp --code` 后，可用 `code.context` 在字节预算内获取关联文件、签名和位置，再用 `code.read` 按需读取经校验的源码区间。详见[代码导航与检索诊断](docs/code-navigation.md)。

`--history` 会显示未审核的本地会话和引用位置，可用 `memora session <occurrence>` 复核。默认 MCP 不开放代码工具。显式启动 `memora --project . mcp --code` 后，客户端可通过 `code.search` 读取绑定项目的源码片段，可能将它们转发给模型服务。该工具不返回会话历史。需要所有正文的向量时，可显式运行 `memora code-index --embed`。它沿用独立的全量索引路径。会话向量仍需手动运行 `memora embed --history`。

查找实际实现时，`implementation_basis` 会标出首位选择所依据的命令路径、测试调用的方法或与问题动作匹配的被调用方。语义查询可以分别编码测试描述和目标行为。可用 `--no-expand` 关闭这些图排序规则。

可运行 `memora code "桌面端更新失败时在哪里回滚" --rerank`。命令路径或测试调用已支持首位结果时，`rerank.status` 可返回 `graph`，省去聊天模型调用。其余符合条件的查询将最多八段压缩后的代码交给配置的本机聊天模型，从中选择一项移到首位。展示的源码片段保留原文。也可以改用 `--rerank-full` 比较完整候选片段，即使命令或测试已有匹配也会交给聊天模型。两者默认关闭，彼此互斥，不能与 `--lexical` 同用，模型调用失败时保留初排。详见[实现首位和延迟评测](eval/first/README.md)。

用 `memora code "桌面端更新失败时在哪里回滚" --rerank=auto` 开启按需重排。首位候选的向量相似度明显领先，且没有同名候选时，跳过聊天模型并返回 `rerank.status = "confident"` 和余弦相似度差值。两种模式共用已配置的本机聊天模型。详见[小模型与跨仓库评测](eval/cost/README.md)。

实验性 `--rerank=laya` 通过本机 R2 服务对前 12 个符号打分，`--rerank=gar` 还可以再查一轮调用图邻居。在 Pero 上两者的首位命中都低于初排，默认关闭。见[启动方法](tools/laya/README.md)和[中英文实测](eval/decision/README.md)。

加 `--features jev` 构建后，CLI 可选 `--rerank=bilingual` 在本地融合原文和中译英结果，或 `--rerank=jev` 在低置信度时将问题、译文、文件路径和代码片段发送给 TypeSafe。见[配置和 Pero 实测](eval/decision/routing.md)。

### 从源码运行 macOS 桌面端

若从源码启动桌面端，请在仓库根目录运行以下命令。

```sh
node desktop/cargo.mjs run --locked
```

桌面构建使用 Pero 的主题与 GPUI Kit 补丁脚本。请分别将 `PERO_PATH` 和 `PERO_GPUI_KIT_PATH` 指向 [Pero](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) 和 [GPUI Kit](https://github.com/longbridge/gpui-kit/tree/e97fe438129c5e4ccab504f2e6fafd9a4e396bba) 的本地检出目录。单独使用核心 crate 或浏览器无需这两个仓库。

## 贡献与验证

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

构建后运行 `python3 scripts/bench_context.py` 可在临时目录中导入 2 万条合成消息，测量历史搜索和会话定位的耗时。每项预热一次，统计 5 次本地 CLI 调用的中位数，包含进程启动时间。

安装 Playwright 1.57.0 和对应的 Chromium 后，可运行 `node scripts/check_workbench.cjs` 验证浏览器流程。CI 会将依赖安装在临时目录。

测试仅使用临时合成数据。最后一个脚本启动两个本地 MCP 进程，在它们保持连接时执行审核、替代与撤销。

## 许可证

Memora 采用 [MIT 许可证](LICENSE)。
