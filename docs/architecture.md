# Memora 的边界、数据流与演进

## 一个项目，两种读者

人需要查找原始历史，判断证据是否充分。Agent 只需要获得这次任务可以使用的片段。两者共用一个绑定项目的运行时服务，开放的读取范围不同。多客户端只需各自运行 stdio 进程，使用同一 SQLite 文件。嵌入其他宿主时直接使用 Rust 库：兼容入口是 `Center`，统一入口是 `MemoraService`。

```mermaid
flowchart LR
    A[Agent logs and project rules] -->|read only| B[discover and scan]
    B --> C[(SQLite)]
    C --> D[Local search and explain]
    D --> E[Select observations and distill]
    E --> F[Pending]
    G[Agent proposal] --> F
    F --> H[Local review]
    H --> C
    C --> I[Project, state, validity, support]
    I --> J[FTS5 ranking and budget]
    J --> K[MCP clients]
    C -. rebuild .-> L[FTS5]
    L --> J
```

## 四层单向依赖

依赖只允许从高层指向低层。L1 的 `memora-code` 不依赖 `memora-memory`。L3 宿主不直接编排 sync、indexing、模型进程或 ACP。

```mermaid
flowchart TD
    subgraph L3[L3 宿主适配]
        CLI[CLI]
        MCP[MCP Server]
        WEB[Web HTTP]
        DESK[Desktop GPUI]
    end
    subgraph L2[L2 应用运行时]
        APP[memora-runtime]
    end
    subgraph L1[L1 领域引擎]
        CTX[memora-context]
        MEM[memora-memory]
        CODE[memora-code]
        DEC[memora-decision]
        HANDOFF[memora-handoff]
        SESSION[memora-session]
    end
    subgraph L0[L0 基础设施]
        STORE[memora-storage]
        LLM[memora-model]
    end
    CLI --> APP
    MCP --> APP
    WEB --> APP
    DESK --> APP
    APP --> CTX
    APP --> MEM
    APP --> CODE
    APP --> HANDOFF
    APP --> SESSION
    APP --> LLM
    CTX --> MEM
    CTX --> CODE
    CTX --> DEC
    CTX --> LLM
    MEM --> STORE
    CODE --> STORE
    HANDOFF --> STORE
    SESSION --> STORE
    MEM -.-> LLM
    CODE -.-> LLM
```

| 层 | crate / 入口 | 职责 | 对外入口 |
|---|---|---|---|
| L0 | [memora-storage](../crates/storage/src/lib.rs) | 共享 SQLite 连接、schema 应用、通用 ID、时间戳与敏感内容过滤 | `open` / `apply_sql` / `sensitive` |
| L0 | [memora-model](../crates/model/src/lib.rs) | 本机 llama-server 的 chat / embedding / rerank 客户端、归一化向量与本机端口配置 | `Client`、`Chat`、`Embed`、`Rerank`、`Unit`、`Settings` |
| L1 | [memora-memory](../crates/memory/src/lib.rs) | [采集](../crates/memory/src/collect.rs)、[领域规则](../crates/memory/src/domain.rs)、[证据与审核](../crates/memory/src/store.rs)、可选的本机整理和索引 | `MemoryStore` |
| L1 | [memora-code](../crates/code/src/lib.rs) | [语法解析](../crates/code/src/parse.rs)、增量索引、[符号与调用搜索](../crates/code/src/search.rs) | `CodeIndex` |
| L1 | [memora-decision](../crates/decision/src/lib.rs) | 无存储与运行时依赖的决策 / GAR 规则内核 | `DecisionLoop` |
| L1 | [memora-knowledge](../crates/knowledge/src/lib.rs) | Domain IR 节点与有向关系、来源与审核状态、从文档 / crate / 记忆 / 符号确定性抽取 | `KnowledgeStore` |
| L1 | [memora-context](../crates/context/src/lib.rs) | 跨 memory / code / knowledge / decision 的只读检索融合、排序、[字节预算](../crates/context/src/context.rs)、命中解释、试算、[历史会话](../crates/context/src/session.rs) 和任务驱动 Context Pack | `ContextEngine::for_store(&store)` |
| L1 | [memora-handoff](../crates/handoff/src/lib.rs) | Handoff 领域与持久化：WorkItem、SessionRef、ContextPack、审计事件、原生 work checkpoint 图，以及 session handoff 传输、envelope、工作区新鲜度与 Continue On 落地 | `HandoffStore`、`WorkStore`、`CheckpointStore`、`land_workspace` |
| L1 | [memora-session](../crates/session/src/lib.rs) | 通用 `memora.session/v1` JSONL，以及 Claude Code、Codex、Cursor、Pi、Omnigent、Orca 的导入导出与脱敏 | `convert_path`、`export_session` |
| L2 | [memora-runtime](../crates/runtime/src/lib.rs) | 项目绑定的 `MemoraService`；`workbench` 特性下的 sync、indexing、模型进程、ACP 会话、connect 与命令分发 | `MemoraService`、`Workbench` |
| L3 | [CLI](../src/main.rs) | clap 命令行，打开 `MemoraService` | `memora` 可执行文件 |
| L3 | [MCP](../src/mcp.rs) | stdio 工具与 schema，内部持有 `MemoraService` | `memory.*`、`knowledge.build` / `knowledge.query` / `knowledge.inspect` / `knowledge.expand` / `knowledge.recall`、`session_handoff.*`、`handoff.*`、`session.convert` / `session.continue`、`checkpoint.list` / `checkpoint.show` / `checkpoint.correlate` / `checkpoint.for_commit` / `checkpoint.for_pr` / `checkpoint.record`、可选 `code.search` 与 `code.def` / `code.explain` / `code.neighbors` / `code.impact` / `code.commit` / `code.diff` / `code.snapshot` / `code.symbols` / `code.edges` / `code.health` / `code.capabilities` |
| L3 | [Web](../src/web.rs) | 回环 HTTP、会话鉴权与静态资源，命令交给 runtime `Workbench` | `GET /`、`POST /api` |
| L3 | [desktop](../desktop) | 独立 workspace 的 GPUI 宿主，进程内调用 `MemoraService` 与 `WorkbenchHandle` | `desktop/src/studio/client.rs` |

### crate 依赖规则

- L0 不依赖 L1–L3。`memora-storage` 只管连接与共享原语；`memora-model` 收口本机 HTTP 模型协议。
- L1 默认无 UI、MCP、`clap`、`schemars`。`memora-memory` 与 `memora-code` 并列，共用 L0，彼此无直接依赖。`memora-code` 不得依赖 `memora-memory`。`memora-handoff` 与 `memora-session` 只依赖 `memora-storage`。`memora-knowledge` 读取 memory 与已建立的代码索引表，不反向写入审核记忆。`memora-decision` 保持零外部依赖。`memora-context` 融合只读检索并装配 Context Pack，不写审核状态。
- L2 `memora-runtime` 依赖 L1 与 L0。默认特性是 `workbench`，根 crate 以 `default-features = false` 引入，避免把 ACP 与模型进程泄漏进 `--no-default-features` 构建。
- L3 只做协议适配。CLI / MCP / Desktop 打开 `MemoraService`。Web 把 HTTP 译成 `Workbench` 命令。根 crate 继续导出 `Center`，其 `open` / `engine` / `recall` 转到 `MemoraService`。
- `desktop/` 与 `experiment/liquid-glass/` 留在根 workspace 的 `exclude` 列表中，单独构建。

### 原生 Checkpoint 与 Episode 关联

Memora 把一次工作记成 SQLite 证据图：intent / prompt → session → changes → validation → commit / PR。表名使用 `work_checkpoint*`，避免与采集进度表 `checkpoint` 冲突。检查点默认 `review_status = proposed`，确认或拒绝后才改变关联主张。提交关联分四档：提交说明中的 `Memora-Checkpoint` / `Harness-Session` / `Entire-Checkpoint` trailer 为 `explicit`；时间重叠且至少一条变更路径重合为 `high`；时间重叠且工作树 cwd 匹配为 `medium`；仅时间重叠为 `low`。启发式链接保持 proposed。启用 `code` 时，`memora-runtime` 用 `memora-code` 语义 diff 填充符号变更；`--no-default-features` 下降为文件级。`memora checkpoint import-entire` 只读本地 `entire/checkpoints/v1` 与 `refs/entire/checkpoints/*`，导入 metadata、prompt 摘录、`files_touched` 与 summary，不保存完整 transcript，也不改写 Git ref。

### 根 crate 特性矩阵

| 特性 | 启用内容 | 说明 |
|---|---|---|
| 默认 | `cli`、`web` | `cargo build` 得到带工作台的 CLI |
| `code` | `memora-context/code` | 代码索引与检索 |
| `local-model` | `memora-context/local-model`、`memora-model` | 本机向量、重排与整理 |
| `mcp` | `code`、`local-model`、`rmcp`、`tokio`、`schemars` | stdio MCP，不依赖 clap |
| `cli` | `mcp`、`clap` | `memora` 二进制 |
| `web` | `code`、`local-model`、`tiny_http`、`getrandom`、`memora-runtime/workbench` | 回环工作台 |

`cargo tree --no-default-features -e features` 不得启用 `local-model` 或 `code`。`cargo tree -p memora-code` 不得出现 `memora-memory`。

### 代码图查询、语义 diff 与影响分析

`memora-code` 在 Tree-sitter 索引上提供只读 Git 修订读取、跨版本稳定符号 ID、实体级语义 diff、影响分析和 NDJSON 快照。语言覆盖 Rust、JavaScript、TypeScript、Python、Go、Java、Kotlin、C 和 C++，提取器位于 `crates/code/src/lang`。SQLite 持久化 `CALLS`、`CONSTRUCTS`、`ASYNC_CALLS`、`IMPORTS`、`USES_TYPE`、`PARAM_TYPE`、`RETURNS_TYPE`、`IMPLEMENTS`、`EXTENDS`、`INHERITS`、`OVERRIDES`、`READS_FIELD`、`WRITES_FIELD`、`ACCESSES`、`DATA_FLOWS`、`HTTP_CALLS`、`HANDLES_ROUTE`、`EMITS`、`LISTENS_ON`、`HANDLES_TOOL`、`HANDLES_GRPC`、`HANDLES_GRAPHQL`、`HANDLES_TRPC`、`CONFIGURES`、`RESOURCE_DEPENDS_ON`、`SIMILAR_TO`、`FILE_CHANGES_WITH` 和 `TESTS`。参数和返回类型同时保留为 `USES_TYPE`，专用关系用于精确筛选。构造调用、显式 `await` 调用、直接参数转发、字面 HTTP/RPC 操作以及服务边界和事件模式只在明确的语法或字面模式证据下写入。`SIMILAR_TO` 只对同种类且 body hash 完全相同的符号生成有界克隆提示。 Terraform/HCL、Kubernetes/Compose YAML、Kustomize、Helm Chart 和 Dockerfile 由统一资源提取器写入 `resource` 或 `config` 符号，并用 `RESOURCE_DEPENDS_ON` 连接同一项目内可识别的资源，未解析的引用保留为 external resource endpoint。资源文件同时出现在 working-tree、revision graph、health 和 snapshot 视图中。关系提取、持久化、修订图和快照共用 `parse::relation_sites` 与关系注册表，避免工作树和提交视图漂移。交互式 `def`、`explain`、`neighbors` 和 `impact` 也可通过 `--head <revision>` 直接读取提交图，并在结果中标明 `committed_tree` 与解析后的 revision，不刷新工作树索引。`snapshot`、`symbols` 和 `edges` 支持 `--profile full|fast|syntax-only`，header 与 summary 会声明关系集合和跳过的关系族。L2 `MemoraService` 转发这些查询。CLI 使用 `memora code def|explain|neighbors|impact|commit|diff|snapshot|symbols|edges|health|capabilities|history`，原有 `memora code <query>` 检索保持不变。`memora code history <symbol>` 读取实体到修订的反向索引，按提交返回 `added`、`removed`、`renamed`、`moved`、`signature_changed` 和 `body_changed`。运行时还可附上同时段导入会话与已批准 Decision。MCP 在启用 `code` 且传入 `--code` 时注册 `code.def`、`code.explain`、`code.neighbors`、`code.impact`、`code.commit`、`code.diff`、`code.snapshot`、`code.symbols`、`code.edges`、`code.health`、`code.capabilities` 和 `code.history`，不重复注册 `code.search`。`code.neighbors` 的 `relation` 接受上述关系名以及 `ALL`。

提交图缓存位于 `code_revision_cache`。图缓存和 NDJSON 快照缓存都使用长度分隔的 BLAKE3 key，key 包含 linked worktree 共享的 Git common-directory 身份、完整提交 SHA、tree SHA、源文件集合、解析器和稳定 ID 版本、输出 profile、策略摘要以及快照使用的有界本地历史摘要。缓存 envelope 会重复保存这些字段，读取时逐项核对。缓存内容损坏、版本不匹配、策略变化或历史输入变化都会删除该条并走冷构建。工作树路径不参与 key，因此同一 Git 仓库的 linked worktree 可以复用提交图，未提交文件不会进入 committed-tree 查询。快照缓存按 profile 分开存储，`full`、`fast` 和 `syntax-only` 不会互相覆盖。

稳定 ID 采用 `compound-v1`，由路径、种类和限定名构成，行号不参与。语义 diff 识别 `added`、`removed`、`renamed`、`moved`、`signature_changed` 和 `body_changed`。关系和变更带有 `extracted`、`inferred` 或 `ambiguous` 来源以及置信度。`dependents_count` 来自已解析的调用图，不是词法扫描。风险分为 `high`、`medium`、`low`，并列出可解释因素。评测入口是 `python3 scripts/eval_graph.py`。

### 桌面与外部宿主契约

`desktop/` 直接依赖 [`memora-runtime`](../crates/runtime)，通过 `MemoraService::open` 启动 `mcp` 子命令，通过 `MemoraService::open_workbench` 打开进程内 [`WorkbenchHandle`](../crates/runtime/src/host.rs)。原生页面不直接打开 SQLite。资料读写走 [`desktop/src/studio/client.rs`](../desktop/src/studio/client.rs)：把与浏览器相同的 runtime `Command` JSON（`op` 字段）交给 `WorkbenchHandle::dispatch_json`。

工具栏「在浏览器打开」需要回环 URL，因此桌面仍会启动 Web HTTP 适配层，并与原生 UI 共享同一个 `WorkbenchHandle`。浏览器契约保持不变：

- 工作台 URL 形如 `http://127.0.0.1:<port>/#<key>`。
- `POST /api`，JSON 体为 runtime `Command`（`op` 字段）。
- 请求头：`Host`、`Origin`、`X-Memora`（会话密钥）、`X-Memora-Project`（工作区 scope）。
- 成功返回 HTTP 200 JSON；鉴权失败 HTTP 403 `{"error":"Access denied"}`；命令失败 HTTP 422 `{"error":"..."}`。

外部 MCP 客户端只使用 stdio，不访问 `/api`。其他 Rust 宿主可调用 `Center` 或 `MemoraService`，或在启用 `web` 后自行实现同一 HTTP 契约。浏览器与 GPUI 通过相同的工作台命令读取结果。

核心 crate 默认都无 UI、MCP 和模型服务依赖。`memora-code` 负责代码索引与图检索原语；跨来源的历史关联、重排和决策调度留在 `memora-context`。启用 `memora-context/local-model` 时通过 `memora-model` 读取向量和本机配置。将来拆出记忆 UI 时，可以保留这套命令，单独移动视图与交互状态。

### 任务上下文

`ContextRequest` 接受任务、UTF-8 字节预算、可选条数上限、文件路径和符号。路径与标识符在记忆正文中按完整词匹配，区分大小写。它们作为额外排序信号，也会随任务交给已启用的本机模型。引擎不打开指定文件，也不解析仓库代码。每次最多传入 64 个提示，每个最多 1,024 字节。

`recall` 只返回选中的有效记忆、超出预算的 ID 和实际字节数。`inspect` 额外返回候选的词项排名、重合词数、文件和符号命中、模型分数及取舍原因。`simulate` 先计算真实结果，随后单独试算勾选的待审候选。评分只在单次请求内复用。MCP 不暴露试算和原始候选列表。

### 历史会话

资料库的「历史会话」和 `memora sessions` 在当前项目已导入的用户、助手消息中查找，包含未采纳的消息。关键词命中优先，`embed --history` 后还可以按向量补充已索引的待审和有效记录。向量服务离线时保留关键词结果。查询按消息出现的位置分页，默认 20 条，最多 100 条。正文相同的消息共享记忆 ID，仍可在不同会话中分别定位。

`memora session <occurrence>` 默认展示命中前 3 条、后 4 条，并补充窗口之外较晚的最后两条，便于核实后续修正。每侧最多 32 条。这里的顺序只涵盖导入且来源仍有效的文本。JSONL 按文件内字节位置排序，OpenCode 按会话 ID 分组后按时间与分片排序。`occurrence` 是当前数据库里的证据行号，适合临时跳转，重建数据库后应重新查询。来源撤回后无法继续打开。MCP 没有历史查询接口，人工批准单条消息仍会使该条正文可供 Agent 召回。

### 代码结构与会话关联

[索引与检索架构图](../crates/code/README.md)展示工作台与核心 crate 的边界、Git Blob 解析复用、文件覆盖和 PageRank 调度、位置 Trigram 以及中文双路检索。

桌面和 Web 共享[后台索引任务](../crates/runtime/src/indexing.rs)。用 `--project` 启动工作台、打开文件夹或从列表进入项目都会激活该项目。一个工作台只处理最后打开的项目。切换时取消旧任务，保留已提交的批次。仅轮询状态不会改变当前项目。非 Git 目录继续提供记忆功能。CLI 可单独执行 `code-index`。代码索引与会话导入、记忆审核及定时同步彼此独立。数据库含源码片段和检索词，应按私有资料保护。

[工作树扫描](../crates/code/src/tree.rs)只读取 Git 已跟踪的 Rust、JS、TS、JSX、TSX 和 Python 文件，包含已跟踪文件的未提交修改。在 `git ls-files --cached -z` 的结果中减去 `git ls-files --cached --ignored --exclude-standard -z` 的路径。后者包含嵌套的 `.gitignore`、否定模式、`.git/info/exclude` 和全局忽略规则。即使强制加入 Git 索引，命中规则的文件也不会进入可见清单。查询与扫描共用该清单，规则变更后先阻止返回，再由后台刷新删除索引项。跳过符号链接、超过 1 MiB 的文件和非 UTF-8 源码。启动时校验文件摘要，之后约每两秒检查跟踪列表、修改时间和长度，发现变化后重新校验摘要。最多四路并行解析，按 Git 路径顺序单线程写入。刷新会在同一事务中替换旧符号与全文记录，重连调用和导入，生成摘要。单文件编辑只重解析变更文件，并只重连该文件、其导入方、同名调用和失效目标上的边；Cargo 清单变化时才重连全项目。SQLite 使用 WAL，前台读取上次提交的快照。若工作台前台写入遇到锁竞争，后台扫描在下个检查点回滚并重试。

Tree-sitter 提取定义、限定名和调用位置。[分块器](../crates/code/src/chunk.rs)按语法边界切分长定义，必要时按行或 Unicode 字符切分，每块正文最多 1,100 字符。首块带相邻注释，后续块带定义首行作为检索前缀。前缀不占用返回的源码行号。升级后重开项目或运行 `code-index` 即可刷新。

#### 本地索引的三条查询路径

1. 首次结构索引提交前，`code` 使用[并行字面检索](../crates/code/src/search/literal.rs)。最多四个 CPU 线程各自保留前 K 个匹配行，合并后优先显示声明，跳过敏感行。查询不依赖额外安装的 ripgrep。返回值 `literal_only` 为真时，坐标仅表示文本行。
2. 结构索引提交后，FTS5、调用和导入关系即可独立检索。显式 `--lexical`、无向量、模型离线、敏感查询均不派发正文任务。
3. [语义检索](../crates/code/src/search.rs)在首批向量提交后即可混合排序。每个定义取符号短摘要和已有正文片段的最高余弦，正文同分取较小的片段 ID。直接扫描向量，避免为 BLOB 构造临时排序表。管理式索引默认交替取两组语义候选，一组按定义相似度，一组按定义与所属文件相似度的均值。直接候选先取，每个定义只投一票。仍保留原始余弦给置信度和片段选择。`--modules` 单独开启下文的扩展词实验。

#### 双队列与设备

[结构索引提交](../crates/runtime/src/indexing.rs)后，调度器查询本项目的空向量槽。首轮依次覆盖最近文件、各文件首个定义、文件与目录摘要、其余定义。符号摘要由文件名主干、限定名和最多 10 个词组成。候选词来自前三个调用词和主题词，跳过名称中已有的词与重复词。编辑触发刷新，缺失的变更摘要优先。没有默认的全正文队列。

成功的混合查询只为前 8 个返回结果中实际显示的片段请求正文。SQLite 的 `code_ref.wanted` 在工作台和 CLI 之间传递请求，按绑定去重，每项目最多 256 个，不记录问题。调度器约每 100 毫秒取一次请求，优先投到主服务。请求入队限时等待写锁 15 毫秒，繁忙或只读时保留搜索结果，后续查询可重试。退出或项目切换后，未处理的请求与空摘要槽供下次恢复。改动会撤销被替换的绑定。

[推理工作线程](../crates/runtime/src/indexing/pool.rs)各有一个有界通道和最多一个在途请求。只有调度器读写 SQLite，模型计算期间没有写事务。记忆检索、本机对话和记忆整理占用模型时，工作台暂停新批次。兼容的 [llama-server](../crates/runtime/src/models/workers.rs) 使用统一 KV 池、32 槽、8,192 上下文，最多 32 条输入，按实际耗时调整约 3,000 UTF-8 字节的组批预算。较长的单条输入独立处理。缺少相应参数时继续用单槽自适应小批次。

macOS 主进程请求 Metal 卸载。在至少 8 个 CPU 核心的 Apple Silicon 上，积压超过 320 个任务时额外启动回环 CPU 服务，线程上限为核心数的一半且不超过 6。环境变量 `MEMORA_INDEX_CPU_THREADS` 可再降低上限，设为 0 关闭辅助推理。两者共用 GGUF、last pooling、1,024 维和单位化处理。CPU 的后台批次只接短摘要，主服务独立领取下一批。辅助失败时交回待办，清空积压、切换项目或停止模型后释放进程。自动索引仅使用工作台启动、模型目录检查通过的服务，主端口为 `18885`。自定义端口只供手动任务。

[工作台查询调度](../crates/runtime/src/indexing/router.rs)按当前项目隔离。只有索引主服务正忙，辅助进程已验证、仍存活且未接批次时，查询才可使用 CPU。最近一次查询后的 650 毫秒内暂停辅助进程领取后台批次，GPU 可以继续。CPU 请求预算 180 毫秒，进程缺失、权重文件变化或请求失败时走已配置的主端口。没有积压时释放辅助服务，单次查询不会启动辅助进程。会话和其他记忆查询沿用既有路径。CLI 和独立 MCP 不获得工作台的临时 CPU 端口。

[常驻向量矩阵](../crates/code/src/search/matrix.rs)以数据库、工作树、模型命名空间、作用域和绑定版本为键。每次短读事务核对 `code_revision` 和 `code_filled` 的提交序号。新增向量只追加本工作树涉及的行，解除绑定或替换已有向量则使该快照失效。矩阵只存向量和行号，不保存查询、源码或最终结果。macOS 使用 Accelerate，其他平台采用标量计算。查询重新读取 Git 的跟踪与忽略清单，展示前校验文件摘要。未提交的改动不会因命中内存向量而绕过校验。

#### 工作树隔离与向量复用

[缓存](../crates/code/src/automatic/cache.rs)使用同一私有 SQLite 库中的三张表。`code_scope` 为项目记录规范 Git 公共目录的摘要和当前模型命名空间。在 Unix 上目录身份也包含设备号与 inode。命名空间包括 GGUF 内容的 BLAKE3 指纹、模型 ID、池化、维度和格式版本。分片权重按顺序校验并计入所有分片的长度和内容。`code_vector` 按命名空间、表示类别和实际输入的 BLAKE3 键只存一份向量。`code_ref` 把工作树自己的定义、模块、正文绑定到输入。通过 `git worktree` 关联的目录可以复用。相同远端、相同提交或相同文件名均不足以跨独立克隆共享。

工作树先读取自己的可见文件，按当前内容构造输入，过滤敏感文本，再查共享键。正文键覆盖相对路径、限定名、前缀和正文，行号不参与。数据库外键级联撤销删除的绑定，模块摘要变化会解除原绑定。重新绑定完成后只回收本次释放且无其他引用的键。写回校验项目、命名空间、不可复用的绑定编号和完整输入键，任何一条过期都会回滚该批。已有手动向量保留在原表中，在所属项目内照常可用。旧记录没有权重指纹，不会被导入共享缓存。

显式 `code-index --embed` 保留[完整片段路径](../crates/code/src/vectors.rs)。替换文件时，先校验本项目同路径的模型标识与向量长度，再复用完全相同的输入。`reused_vectors` 统计这种旧片段保留数量，`cache_hits` 统计新绑定命中的向量引用，`primary_vectors` 与 `cpu_vectors` 统计本次项目激活期间实际完成的推理条数。相同输入在一次批处理里也会去重，引用数和推理条数可能不同。

模型选择器继续支持标准文件名。如果已把权重改成短文件名，[检查器](../crates/runtime/src/models/gguf.rs)只读取前 8 MiB，按 [GGUF 格式](https://github.com/ggml-org/ggml/blob/master/docs/gguf.md)核对小端 v3 元数据中的模型系列、参数规模、维度及 Q8_0 量化类型。元数据缺失、格式不支持或超过读取范围时，仍需按标准文件名选择可信的模型。检查用于识别角色，模型来源与权重完整性应另行确认。

[用途与模块索引](../crates/code/src/modules.rs)复用 v3 定义及已过滤的片段词项。首次 `code-index` 补齐旧定义，复用未变的片段和向量。`code_purpose` 按定义保存限定名、最多 12 个调用词和 28 个主题词，删除定义会触发清理。文件按名称、调用和主题的 5、2、1 权重取前 42 词。各级非空父目录汇总每个文件的摘要和文件名，每个摘要词每文件只计一次。没有定义的文件不参与汇总。`modules` 统计文件与目录的总行数。变动时重新汇总本项目，仅变更的路径摘要需要重算向量。用 `--embed` 将路径和词项发给本机向量服务，报告中的 `embedded` 仍只计新增片段向量。

`code --modules` 启用[模块检索](../crates/code/src/search/routing.rs)。原始问题与扩展词各查用途索引，分别取前 120 个定义。使用已有问题向量查找相似模块，取前 128 条，父目录权重逐级乘 0.55，取最强匹配。前 12 条摘要提供词汇，前 24 个语义候选经工作树校验后投票。扩展词需至少两个候选支持，缺少模块词汇支持时至少四个，按跨模块频率降权后取前六个。对两路候选和语义前 160 个定义，检查同一定义中的多词匹配。模块模式也降低重名标识符权重，检查大写常量。`--lexical` 不使用向量和反馈，仍可查用途词项。`--no-expand` 控制图扩展，与模块开关独立。

命中通过文件校验后才组装 `purpose`。它是限定名、可用注释、调用词和主题词的摘录，可能缺少实现细节。注释和推断词不能充当源码坐标或调用证据。查询不增加聊天模型调用或额外的问题向量请求。扩展词仍需显式开启，选择依据见[模块评测](../eval/modules/README.md)。

[代码检索](../crates/code/src/search.rs)复用现有索引。[多路召回](../crates/code/src/search/recall.rs)分别取完整定义的前 150 个 FTS5 命中、片段和代码表达式各前 600 个命中，以及按定义取最高相似度的向量结果。片段可以直接引入完整定义排名之外的候选，同一定义在每一路只投一次票。额外检索的表达式包括点号访问、组合标识符、英文相邻词和连写的字节容量，例如 `48MiB` 可以匹配 `48 * 1024 * 1024` 或对应的字节整数。含中文的问题还会查找多个拉丁词在同一片段中的共同出现。容量或共同出现条件命中不超过 32 个定义时，提高该路的权重。问题中的带引号键名和点号访问在片段正文中另做核对。

各路用倒数排名融合。文件按每一路最强的定义汇总证据，再把汇总分的一小部分加回同文件候选，避免文件因定义数量多而反复加分。指定相对文件路径或唯一文件名可直接召回其中的定义。除非问题提到测试、指定文件、精确命中或带有历史引用，测试文件的权重会降低。精确限定名、标识符和可选的历史引用继续参与排序。每个定义只返回一次，`start/end` 指向定义，`snippet_start/snippet_end` 指向片段。历史引用行优先定位片段。已有 v3 索引可直接复用。

[导入提取](../crates/code/src/imports.rs)与定义提取共用一棵语法树。SQLite 的 `code_import` 记录文件级导入的本地名、原名、模块路径、行号和可空的目标文件。新版本首次执行 `code-index` 会重建当前项目的旧索引。后续只重新解析有变更的文件，有文件增删或修改时在同一事务内重连全项目，保留未能解析的显式绑定。大仓库的重连成本仍与调用点总数相关。

[路径解析](../crates/code/src/resolve.rs)只检查同项目已索引路径。Rust 支持常规 `src` 布局、`mod`、`crate/self/super`、分组导入、别名、一层具名转导出和显式导入同一类型的独立 `impl`。JS/TS 支持相对 ESM 具名导入、命名的默认导出、命名空间与目录入口。Python 支持项目根绝对导入、包内相对导入、别名和 `__init__.py`。未模拟编译器和包管理器，宏展开、嵌套作用域、动态派发、跨 crate 包名、路径映射和多层转导出仍可能漏判。Rust 通配导入只记录文件依赖。

`code-deps <项目相对路径>` 返回已解析的 `imports` 和 `imported_by`，同一文件的不同绑定分开列出。未解析的外部包不计入 `linked_imports`。若文件发生变动，查询会跳过过期端点并列在 `stale` 中。中间模块变化需要重新索引。

[调用关系](../crates/code/src/graph.rs)限定在项目和语言内，JS 与 TS 共用候选。先匹配导入的文件、符号和接收者。显式绑定无法定位时不再猜测全局同名定义。无绑定时保留作用域和名称启发式，最高优先级并列时保留调用名并跳过连边。查询已被调用的导入别名也能定位实际定义。每个定义最多记录 1,024 个调用位置，同行同名同接收者合并。

默认从初排前 12 个定义向调用方和被调用方各取最多 8 个邻居。`expanded_from` 标明来源定义、方向和调用行。[反向导入扩展](../crates/code/src/search/importers.rs)从同一批定义出发，查询每个定义最多 16 个已解析的本地导入，每个导入最多检查 32 个包含本地名称的片段，保留最多 8 个不同的使用方。具名导入按本地别名核对，命名空间要求限定访问，例如 `api.Receipt`。跳过裸通配、同名冲突和过期端点。`imported_from` 给出导入文件、导入行、本地名、原名和目标文件。这是基于导入和文本的使用线索，注释或字符串也可能命中，不能据此确认调用。两类扩展都只走一跳，按邻居数平方根衰减，仅保留最强贡献。`--no-expand` 关闭两种排序扩展。返回和扩展前均复核文件摘要，已变更的候选会进入 `stale`，需重新索引。

设计参考了 [CodeGraph 的导入解析](https://github.com/colbymchenry/codegraph/blob/572d22bfbe82602080e457bec655f72e3314f9ef/src/resolution/import-resolver.ts)和 [GitHub Stack Graphs](https://github.com/github/stack-graphs) 的按文件增量分析思路。Memora 在现有 Tree-sitter 和 SQLite 上实现直接依赖，不需要单独运行图服务。索引解析和检索排名分别验证，见[纯代码盲测](../eval/blind/README.md)。

[候选重排序](../crates/context/src/code/rank.rs)由 `code --rerank` 或 `ContextEngine::code_reranked` 显式启用。先完成原有检索，再从前 8 个符号中选出一个提到首位，最后按调用方的 `limit` 截断。`--limit 1` 仍会比较多个候选。模型只能返回已有编号，其余候选和证据原样保留。

按需模式可通过 `code --rerank=auto` 或 `ContextEngine::code_with_rerank_policy` 的 `RerankPolicy::Auto` 开启。混合初排第一名与前 8 项中其余有向量分的候选比较，领先其中最高分至少 0.03 时才允许跳过模型。缺少可比较分数时继续重排。若其余候选有同名实现，也继续重排。比较短名称时去掉 `::` 前的限定名和下划线，忽略 ASCII 大小写。跳过时返回 `confident`、`candidates` 和 `cosine_lead`，差值只表示向量分差。阈值来自 [Memora 开发集](../eval/cost/README.md)，更换向量模型后需要重新验证。

[本机模型客户端](../crates/memory/src/models.rs)向已配置的回环聊天端口提交问题、候选路径、限定名和命中片段，不附加会话正文。启用 `--history` 时历史仍会影响初排。重排序不写入会话或记忆。返回的 `rerank.status` 为 `selected` 时，`original_rank` 是被提到首位的符号原排名，`candidates` 是比较的符号数。命中精确符号、候选不足、检测到敏感内容时分别返回 `exact`、`insufficient`、`sensitive`。服务异常、回复不完整或编号不合法时返回 `unavailable` 并保留原排名。向量服务状态仍由 `semantic` 和 `offline` 表示。

[代码与历史关联](../crates/context/src/code.rs)由 `code --history` 显式开启。仅当消息片段和任务相关，且引用的路径与行号能映射到项目内的定义时，才增加该定义的分数。文件名缩写需要在项目里唯一才能回查子目录。每个引用带有消息位置与行号，可用 `session` 复核。历史行号可能因代码演进而漂移，不能保证仍是同一个符号。会话查询不向 MCP 开放。仅在启动时显式传入 `mcp --code` 才会注册 `code.search`。该工具可返回绑定工作树的源码，不返回会话、记忆或其他项目。

## 采集契约

当前以 `Center::discover(home, archives) -> Inventory` 探测来源，以 `scan(home, archives, now) -> Scan` 返回处理统计与失败列表。每个 `Source` 标明 Agent、路径和格式。解析产出内部 `Record`，包括角色、位置、原始时间、正文和可选类型。新格式先加真实结构的合成样例，再加解析分支。独立进程插件如有需求，可沿用 Source、Record 和 Checkpoint 做版本化协议。

| 来源 | 读取范围 | 归属与限制 |
|---|---|---|
| Codex | `.codex/sessions`，可选 `archived_sessions` 和 `.jsonl.zst` | 先核对首行 cwd，再按 turn_context 更新。取 response_item.message 的用户和助手文本，忽略事件副本和工具输出 |
| Codex 记忆 | `.codex/memories/MEMORY.md` | 按任务组要求单一、精确的 applies_to cwd，排除冲突的 rollout cwd，只读选定知识小节的列表项 |
| Claude Code | `.claude/projects/<slug>` 的顶层 JSONL、memory，项目 CLAUDE.md 与 rules | 会话逐行检查 cwd，忽略侧链、请求快照及非文本块 |
| Qoder | `.qoder/projects/<slug>`、transcript、memory，项目 QODER.md 与 rules | 读取带 cwd 的会话。跳过可能重复的 conversation-history 缓存 |
| Cursor | `.cursor/projects/<slug>/agent-transcripts`、.cursorrules 与 rules | 转录只带角色时使用精确目录名。路径压平可能重名，需由人核对，未读编辑器全局数据库 |
| Pi | `.pi/agent/sessions` | 核对 session.cwd，只取用户和助手消息，跳过思考与工具结果 |
| OpenCode | `.local/share/opencode/opencode.db` | 只读连接，session.directory 精确匹配，按 session、message、part 关联，忽略合成消息和非文本 part |
| 项目 | AGENTS.md、.agents/skills 中的 Markdown | 逐行生成候选，不能保留所有跨行语义。未执行技能脚本 |

默认按目录绝对路径精确隔离。不会按项目名、正文提及、远程仓库 URL 或相邻 worktree 推断项目归属。Cursor 等目录映射具有歧义的来源，未来应加入显式目录确认。个人范围与全局范围需要单独的授权和检索入口，禁止自动放宽查询。

### 进度与恢复

1. 普通或解压后的 JSONL 只处理以换行结束的前缀，位置为解压后字节偏移。尾行暂存于源文件。完整行 JSON 损坏会令该来源本次失败。
2. BLAKE3 摘要相同则跳过。已处理前缀一致时，恢复 cwd，仅解析后缀。截断、重写、Markdown 或 OpenCode 投影变动时，按来源撤下旧证据再写入当前快照。删除文件在复扫时撤下。
3. 每个来源一次事务，证据、正文、FTS 和检查点共同提交。失败保留最近一次成功快照，其他来源继续。失败报告需要处理，当前版本没有在每次召回时重读外部文件。
4. 文件仍按单文件读入内存并复算摘要。OpenCode 重读项目文本投影以捕获原地修改。这里的增量体现在解析与写入。大库下一步按块读取、记录文件身份和块摘要，SQLite 按稳定主键与更新时间复查并周期性对账。
5. Watch 复用 scan。未来 Hook 仅通知来源发生变化，交给同一个扫描入口推进检查点。无需把私有事件透传给 MCP。

## 记忆模型与治理

[SQLite 表定义](../crates/memory/src/schema.sql) 是持久化契约。

| 对象 | 责任 |
|---|---|
| memory | 项目、指纹、六类记忆、正文、可选单值主题、状态、首次观察时间、有效期及替代目标 |
| evidence | Agent、文件、位置、角色、原始事件时间、提取文本摘要、是否仍在快照中。会话通常由文件名标识，OpenCode 用 session 与 part ID |
| support | 人工摘要到一条或多条原始观察的引用。避免摘要互相引用 |
| checkpoint | 每个项目、Agent、来源的摘要、偏移与最后 cwd |
| work_checkpoint | 原生工作检查点：意图、分支、审核状态与来源。与扫描偏移表 checkpoint 分开 |
| work_checkpoint_slice | 检查点内的会话 / 提示切片，支持一场会话多轮提示 |
| work_checkpoint_change | 文件与可选符号级变更 |
| work_checkpoint_validation | 测试、构建、lint、verify、review 记录 |
| work_checkpoint_commit | 提交链接与 explicit / high / medium / low 置信度 |
| work_checkpoint_pr | 一等 PR 链接，不只从分支推断 |
| audit | 提议、批准、拒绝、撤回、替代事件及执行者和记录时间 |
| terms | FTS5 派生索引。清空后可以由正文重建 |

`Kind` 分为 episodic、semantic、procedural、decision、preference、constraint、closed_negative。`closed_negative` 记录已否决方案及重新考虑条件。会话用有限关键词分类，原始文本仍需审核。相同项目、来源类别、正文与属性的提议按指纹复用 ID，多条证据独立保存。相近表达和不同条件不能靠字面去重解决。记忆可绑定可选代码位点（路径、`stable_id`、符号名、`body_hash`、文件摘要）。`memory.recall` 与 `knowledge.recall` 只把位点漂移作为结构化提示返回，不改审核状态。`memora verify` 把证据锚点分成 `verified`、`stale`、`orphaned`、`unverifiable_here`，并做存储完整性核对后写入 audit。`memora hook pre-edit` 与 `memora hook post-failure` 只返回已批准记忆，空结果保持沉默，失败也以 0 退出。

- 扫描或写入产生 pending。人可以拒绝、直接批准，或用 distill 写一个新的候选。审核发生在本机工作台或 CLI。
- 一个主题表达一个可替代属性。已存在 active 值时，必须指向当前 ID。批准替代项的事务同时关闭旧项有效期并激活新项。审核旧提案时再次核对当前版本。无 topic 的自然语言冲突仍靠人判断。
- 失去所有直接证据的导入记录显示 stale。摘要任一支持项失去全部证据或被拒绝、撤回、替代时，摘要也停止召回。来源恢复时会重新按证据判断，永久停止使用应主动撤回。
- `observed_at` 指首次入库，`valid_from` 指批准时刻，`valid_until` 为开区间上界。审核历史保留。当前支持查询现在的状态，完整双时间历史回放需要记录每次来源上线、下线的时间区间。

## MCP 与 Context Lab

项目由启动参数绑定，工具不接收项目路径。写入返回候选 ID。错误通过 MCP 工具错误返回。可信本地调用方可以通过 CLI 查看完整来源。

| 方法 | 输入 | 结果 |
|---|---|---|
| memory.list | limit | 已批准的当前记录，最多 50 条 |
| memory.search | query、limit | 按 BM25 排序的当前记录 |
| memory.recall | task，可选 budget、files、symbols | text、selected、over_budget、bytes，以及可选 drift 提示 |
| memory.verify | 无 | 四态核验计数、逐条结论与存储完整性 |
| memory.explain | id | 当前记录及去重后的 Agent 标签，不返回源路径字段 |
| memory.store | kind、content，可选 topic、valid_until | 新建或复用候选 |
| memory.update | id、content | 保留原类型、主题和失效时间的修订候选 |
| memory.supersede | replaces、kind、content，可选 topic、valid_until | 显式替代候选，不会自行生效 |

[retrieval.rs](../crates/context/src/retrieval.rs) 供 MCP recall、上下文试算与本机项目问答共用。召回结合 FTS5、中文双字与英文词项、核对阶段生成的双语检索词和显式反馈。检索词保存在 recall_hint，仅用于排名，不作为证据或输出。[embedding.rs](../crates/memory/src/embedding.rs) 按模型和内容摘要复用 SQLite 中的 1024 维归一化向量。每条取前 640 个字符，每批 8 条。查询时对范围内向量计算余弦相似度，门槛为 0.44，最多补入 64 个语义候选。当前待审摘要和已生效摘要可以在 0.40 以上单独竞争 4 个位置，与相似度至少 0.44 的前 4 个向量近邻合并去重。保留混合初排前三，随后优先排列上述语义候选，再按原顺序填满重排池。项目资料库按语义候选顺序筛选，Context Lab 的实际注入和 Agent 召回只在已生效记录中分配候选位。向量查询使用本机 IPv4 回环地址，默认端口 18885，超时或响应异常时回退到词项检索。项目问答默认最多附加 8 条、6,000 字节。全局问答只有在显式选择个人收藏时才会附上已收藏且仍有效的摘要。

[rerank.rs](../crates/context/src/rerank.rs) 在初排后用 BGE 对问题和候选正文联合打分。按每批 8 条请求固定回环端口 18886，问题取前 256 个字符，正文取前 480 个字符。对于含拉丁字母、不超过 8 个空白分词的 ASCII 查询，只在送入重排模型的临时副本末尾追加双语检索词，仍按 480 字符截断。分数是 llama.cpp 返回的原始 logit，不能当作正确率。低于 -2 的候选淘汰，第一名低于 0 时只取一条，否则保留与最高分相差不超过 1 的前三条。切换模型或使用输出概率的服务时需要重新校准。

对于包含超过 8 个带 ASCII 字母的空白分词的问题，BGE 先给原文打分，再给候选中可用的英文译文打分。每个 ID 取较高的原始分数后统一筛选。翻译不参加初排，也不单独占用返回位置。第二次模型请求失败时保留原文分数。查询不调用翻译模型。

`embed --english` 由本机整理模型翻译当前待审与已生效的中文摘要，按记录 ID 和原文 BLAKE3 摘要增量维护 `english_summary`。重排只读取原文摘要仍一致的译文。展示、审核、证据和 Agent 上下文都使用原文。

Context Lab 先单独计算可注入记忆，再针对人工试算的候选重排。两次计算在同一请求内复用重叠条目的分数，待审批内容不参与实际注入的竞争。评估时分别检查目标摘要在第一名和前三名的命中率、返回条目的相关比例、无答案问题误命中和请求时延。目标命中与内容相关性应分开报告，因为原始证据也可能答对同一个问题。

全文查询对空白分隔的短语做 OR，汉字按单字建索引、短语连续匹配。项目与有效状态在取前 100 项前过滤。按 UTF-8 字节预算整条装入，计入 ID 与换行，跳过过长项。空结果允许返回空上下文。预算不能换算成精确模型 token。MCP 只返回获准共享的数据，本地实验室允许试算待审项，其他历史状态可在资料库查看。

## 项目记忆

[reflection.rs](../crates/memory/src/reflection.rs) 通过 `local-model` 特性启用。整理只取当前项目内仍有原始证据的待定或有效观察。去掉会话包装，按长度和角色过滤，合并忽略大小写与空白差异的重复文本。超过 1,800 字的节选保留首尾各 900 字，每批约 13,500 个字符。分批提取的候选必须引用本批真实 ID，跨批归并只允许选择候选 ID。模型再对照原话筛选证据。任一方缺乏支持的冲突不会变成单方建议。这个流程无法保证语义正确或覆盖全部记录。

[decisions.rs](../crates/memory/src/reflection/decisions.rs) 以两侧原始证据的集合匹配历史分歧，允许顺序和文字改变。同一组材料可能涉及多个决定，匹配仍有误判风险。核对时把最近 48 条有效摘要作为对照，单条截取 240 字。明确矛盾的建议带上同一主题和替代目标，审核通过时在一个事务中关闭旧版本并启用新版本。对话提出的待审修改保留独立排序位置。

按节选、重复映射、模型标识和整理规则计算整轮指纹。输入不变时直接复用现有决定，保留审核记录。输入变化时按项目和完整模型请求的摘要缓存响应，模型别名相同而权重变更时可复用旧缓存。结果用一次事务写入 `brief_run`、`brief_item` 和普通的 `memory`、`support`。相同内容和来源沿用旧 ID。采纳、归档、修改、冲突选择均由本机人操作。模型无工具，无法修改审核状态。后台整理使用单独连接，工作台仍可查阅前次结果。

参考实现包括 Aletheia 的并排对照、Memorix 的跨记录合并以及 memhub 的历史展开。这里将原始队列放到资料库，默认阅读摘要，分歧双方的原话直接展开。

## 工作台与 Context Lab

`web` 特性把工作台的 HTML、CSS 和脚本编入二进制，运行时不需要 Node、CDN 或外部模型。`desktop/` 是独立的 macOS 桌面入口。GPUI 负责窗口、标题栏、系统模糊背景、工作台页面，以及在外部浏览器打开的操作。原生页面进程内调用 runtime 命令，浏览器继续使用同一套文案和本机 `/api`。液态玻璃风格由半透明叠层、背景模糊、边缘高光、指针光斑和动态轨迹组成，支持深浅外观与减少动态效果。原生面板构建使用 Pero 的主题与 GPUI Kit 补丁，不启动 Pero Host。

本机工作台绑定一个数据库和回环端口。`workspace` 以规范化目录保存项目和最近打开次序。全局查询通过独立的只读操作访问该数据库。每个标签页独立选择项目，切换时清空原项目的选择、编辑和试算状态。扫描与整理进度按项目分开。MCP 不提供目录切换、全局读取或扫描能力。每次启动生成内存密钥，入口脚本从 URL 片段读取密钥，移除片段并在该标签页的 sessionStorage 中保留。数据请求使用同源 POST、会话头和 Origin 校验。正文按文本渲染，页面不加载远程资源。这个入口属于本机审核人，禁止配置为 Agent 工具或对外代理。

| 操作 | 数据与边界 |
|---|---|
| projects / open_folder / browse | 读取项目列表、登记目录和跨项目搜索 |
| code_status | 查询当前项目的源码索引进度、向量覆盖和复用数量。进入已登记项目时传 `activate: true` |
| scan | 后台导入当前项目的可归属记录，不运行模型 |
| brief / consolidate / progress | 读取项目建议、启动本机整理、查询批次和错误 |
| adopt / revise | 原子采纳普通摘要，或用相同出处生成修改稿并采纳 |
| inbox | 每页 40 条，按状态、类型、来源及全文交叉过滤。优先展示提炼摘要与带主题的候选，其余按类型交错。列表只给出正文摘录 |
| detail | 当前项目下的完整记忆、来源定位、支持关系、版本和审核历史 |
| distill / review | 经 runtime 工作台调用提炼与审核事务。确认采纳前检查整段正文是否适合给 Agent 使用 |
| lab | 使用 MCP 的有效项检索和 Context::assemble，另外读取最多 100 条跨状态命中作为诊断样本。试算将勾选的待审样本临时纳入相关性排序，仍只对前 100 项分配预算。它不会执行冲突覆盖或版本替代，也不改变可见性 |

## 完整产品的下一步设计

以下是待实现范围。先验证可追溯性和许可，再扩大自动化程度。

| 工作台页面 | 数据与操作 | 验收 |
|---|---|---|
| Overview | 按来源、类型、有效状态和日期汇总，分开计量观察与去重后的记忆 | 可下钻到形成汇总的记录 |
| Explorer | 搜索、时间线、观察到摘要及替代关系、文件定位 | 从任一结论回到原始位置与摘要指纹 |
| Sources | 最近成功扫描、错误、积压、显式项目绑定与重新扫描 | 单个来源失败不显示全局成功 |


1. **采集补全**。为 Git 增加 commit 与 blob 锚点，文档记录标题层级、条件和区间。变更触发待复查，不凭文件变化判定事实错误。为敏感数据加入来源选择、预览和可验证的删除流程。
2. **知识整理**。同一范围内先按主题与字面相似度聚类。可选本地 embedding 按模型版本建立可删除的派生索引，和 FTS 排名融合。离线抽取只产出包含来源 ID、适用条件、有效期、置信依据的候选。冲突检测单独处理否定、数量和版本。重复成功经验可生成为 Skill 草稿，要求人检查操作步骤与成功证据。
3. **质量验证**。固定合成多语言语料、候选数与预算，对比 FTS、向量、混合召回的 Recall@K、错误注入、无答案误命中、延迟与磁盘成本。跨项目、未批准、撤销、过期内容的注入数必须为零。无收益时保持现有检索。
4. **分享与同步**。分开本地原文与分享版本。先显式预览并导出选定已批准摘要，默认剔除路径、会话标识、正文中的秘密与原始观察。每个导出项分配跨设备稳定 ID、版本摘要、前序摘要和撤回事件。接收方显式映射项目，导入为待审，分叉进入冲突队列。可选用 Git 或 SSH 传输筛选后的文件，禁止同步 SQLite 和 WAL。撤回不能收回已泄露的副本。
5. **多人协作**。由受信任宿主绑定用户、设备和项目，按读、写候选、审核、导出分配能力，每次操作复核授权。当前 Agent 标签只做追踪。团队同步和个人全局记忆在实现身份与撤销之前保持关闭。

## ChatDock 和 ACP

`crates/runtime/src/chat_dock.rs` 移植自 Pero 的 `crates/pero-ui/src/chat_dock.rs`。Rust 维护收起、输入、浮窗、侧栏与全屏之间的转换。浏览器使用 `web/chat.js`。桌面由 `desktop/src/native.rs` 在工作台旁挂载 Pero ChatPanel，绑定 HostCommand 和 HostEvent。`crates/runtime/src/native.rs` 只接受本机 Agent，按会话复用 ACP 进程，使用只读连接解析引用，正文不会随跳转传入 URL。

`crates/runtime/src/agents.rs` 只发现已安装的候选命令，首次提问时按所选模式启动进程。`crates/runtime/src/chat.rs` 使用 agent-client-protocol SDK 建立会话、接收增量消息和取消生成。工作台按项目和 Agent 隔离对话。[context.rs](../crates/runtime/src/context.rs) 在宿主侧按用户选择组装资料，ACP 进程只收到选定文本。仅本机模式允许自动召回和显式引用。saved_chat 按项目与 Agent 保存用户手动选择的会话快照。恢复对话时新建 ACP 会话，不依赖供应商会话恢复。外部命令的文件及网络访问由命令本身控制。

执行 `cargo build && python3 scripts/check_acp.py` 可在临时数据库上用测试进程检查 stdio 多轮对话、增量消息、拒绝授权与附件隔离。真实推理另需启动本地模型并选择「OpenCode · 本机」。
