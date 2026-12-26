# Source、Memory 与 Context 的领域模型和架构调整

实现与迁移说明 · 重构基线 `c222bff` · [当前架构](architecture.md) · [任务上下文协议](task-context.md)

保留一个 Memora、一个项目入口和本地 SQLite，分开三种业务操作。**导入资料产生 Source 记录，提炼或主动提出经验产生 Memory 提案，提交任务产生 Context。** 用户可以只查源码，也可以在没有 Git 的目录里管理和召回经验。两条路径在任务组装时汇合。

| 领域 | 用户关心的问题 | 拥有的状态 | 何时改变 |
|---|---|---|---|
| **Source 信息源** | 这段内容来自哪里，当前还能读取哪个版本？ | 来源身份、记录版本、定位、可见范围、同步进度 | 增量同步、上游改写、删除、授权变化 |
| **Memory 记忆** | 我们决定长期沿用什么，凭什么，何时需要重新判断？ | 主张、依据、审核、有效期、替代关系、适用性与使用历史 | 提案、采纳、撤回、替代、依据变化、代码漂移 |
| **Context 上下文** | 在这次任务的权限和预算内，Agent 能拿到什么？ | 本次查询计划、入选片段、引用、覆盖情况、舍弃原因 | 按请求计算。需要交接时由 Handoff 固化快照 |

一个来源可以直接服务本次任务，也可以为多条经验提供依据。手写提案可以独立存在。记忆进入某次上下文，只表示这次选中了它，不能提高它的确认等级。

## 1. 用一条发布约定看边界

在空目录的 `AGENTS.md` 和 `CLAUDE.md` 各写一行 `Run cargo test before release.`。使用独立数据库和临时 home，本地 CLI 的行为变化如下。

| 操作 | 重构前 | 重构后 |
|---|---|---|
| 首次 `scan` | 2 个 observation，`inbox` 里 1 条 pending，`sources=2` | 2 个可追溯的 Source 记录，0 条待审记忆 |
| 把这条约定留给后续任务 | 可以直接批准扫描生成的 #1 | 在资料库选中这条记录，点「提议为记忆」，核对一句约定后采纳。保留直接使用原文的快捷操作 |
| 查询 `release` | 批准前 `recall` 为空，批准后返回 #1 | 只有已采纳且适用的约定参与默认记忆召回。若任务另选文档，可独立返回有权限的文档片段 |
| 依次移除两份文件并各扫描一次 | 移除第一份仍能召回，第二份移除后为空 | 同一主张的两份等价依据可以互相替代。最后一份失效后保留审核历史，停止默认交付 |
| 在该非 Git 目录只请求 `approved_memory` | `recall` 可用，`task-context --sources approved_memory` 因 `git rev-parse` 失败 | 仅调用记忆提供方，`head=null`。显式要求校验 Git 版本时仍须满足版本条件 |

另一个例子是“发布前跑测试，且必须离线”。如果“跑测试”和“离线”各有一条独立依据，少了任意一条都不能再完整支持这句话。迁移必须同时保持这两种语义。

## 2. 重构前的耦合与拆分位置

| 现有路径 | 具体耦合 | 调整 |
|---|---|---|
| [collect.rs](../crates/memory/src/collect.rs) 原有的 `ingest → observe`、[store.rs](../crates/memory/src/store.rs) 的 `insert` | 扫描先推断记忆类型，构造 `Proposal`，写入 memory、terms、audit，再挂 evidence | 提取输入解析与来源同步。仅在明确提议或整理时进入 Memory |
| [schema.sql](../crates/memory/src/schema.sql)、[session.rs](../crates/context/src/session.rs) | 正文在 memory，同文可共用 ID。会话窗口却需要独立的 `e.rowid`、角色和位置 | 记录身份与记忆 ID 分离，重复发言保留各自位置 |
| [reflection.rs](../crates/memory/src/reflection.rs)、[distill.rs](../crates/runtime/src/distill.rs) | 整理从 memory 与 evidence 联表取原文。自动模式提炼还依赖 checkpoint、代码位点及已批准记忆 | 前者消费经过授权的来源片段，后者保留各类依据及原有复核规则 |
| [context/lib.rs](../crates/context/src/lib.rs)、[context.rs](../crates/context/src/context.rs) | `ContextRequest → Context` 主要表达记忆候选、段落、字节数与扣留情况 | 命名为 `MemoryRecallRequest → MemoryRecallResult`，与跨来源结果分开 |
| [task.rs](../crates/runtime/src/task.rs)、[task_evidence.rs](../crates/runtime/src/task_evidence.rs)、[pack.rs](../crates/context/src/pack.rs) | 传统任务、显式多源任务、领域知识包分别做选择和装配。显式路径在分派前就打开 Git | 复用显式路径的计划、覆盖统计、预算与交付前复核，按输入需求打开资源 |
| [workbench.rs](../crates/runtime/src/workbench.rs) 的 `Command::Lab` | 通过 `simulate_with_filter` 试算记忆，界面称为「上下文」 | 保留记忆试算，增加与真实任务同一条组装路径的预览 |

## 3. 领域关系

下图表示业务数据流。编译依赖与事务分工见第 4 节。

```mermaid
flowchart LR
    subgraph S["Source · 让资料可查"]
        A["工作树 / Git / 文档 / 会话 / 连接器"] --> R["记录与版本"]
        R --> I["专用索引与原文定位"]
    end
    subgraph M["Memory · 让经验可治理"]
        P["提案与依据"] --> V["审核与替代"]
        V --> E["有效性与适用性检查"]
    end
    subgraph C["Context · 为一次任务选材"]
        Q["任务、权限、意图、预算"] --> B["选择、去重、计量"]
        B --> F["版本复核与输出"]
    end
    R -->|选取或提炼| P
    U["用户或 Agent 主动提议"] --> P
    I -->|允许读取的片段| B
    E -->|可交付的记忆片段| B
    F --> T["Agent / 本地预览 / Handoff"]
```

**对象关系与基数**

```text
Project       1 ── * SourceBinding  1 ── * SourceRecord  1 ── * RecordRevision
Project       1 ── * Memory         1 ── * SupportGroup  1 ── + SupportRef
Memory        1 ── * ReviewEvent
Memory        1 ── * CodeLocus
ContextResult 1 ── * ContextItem    1 ── 1 OriginRef
```

`*` 表示零到多个，`+` 表示至少一个。每条可交付记忆至少有一组有效依据。`SupportRef` 解释记忆的依据，`OriginRef` 标识本次实际返回的对象。例如，任务选中记忆 #17 的一段时，返回 `MemoryRef(project, id=17, content_digest, passage)`。即便该记忆由两条私有会话提炼，响应中也无需附带这两条原文。若任务选中代码，直接返回 `SourceRef`。领域节点用 `KnowledgeRef(project, node_id, revision)` 追溯。

### 3.1 Source

`Source` 表示在项目中绑定的一个信息源。例如一个工作树、一个 Agent 的会话目录、一个 GitHub 仓库连接。每个提供方决定怎样读取和索引。业务上统一引用方式，物理上保留代码索引、Git 对象和连接器快照各自的存储。

| 对象 | 身份与必要字段 | 规则 |
|---|---|---|
| `SourceBinding` | `project_id, source_id, kind, scope, generation, cursor?` | 同步一致性边界。别名用于展示，凭据由宿主管理。改变授权范围须重新校验缓存 |
| `SourceRecord` | `source_id, record_id, kind, revision, locator, visibility` | 优先用上游稳定 ID。文件用项目相对路径，提交用 SHA，会话优先用会话 ID 与消息 ID |
| `SourceRef` | `project_id, source_id, record_id, revision, anchor?` | 精确指向一次可核对的记录。定位可为行区间、消息位置、文档段落。内容摘要标识版本，不能单独充当记录身份 |
| `SourceHit` | `ref, excerpt, local_rank, provenance` | 一次检索的投影。向远端输出时仅暴露允许的定位信息 |

- **采集**沿用现有前缀摘要、完整行、项目 cwd 过滤和敏感内容过滤。无稳定消息 ID 时按会话和位置定位，结合版本检查。文件重写后原位置内容变化，旧引用失效，不能拿新正文解释旧主张。
- **同步**对本地文件按文件提交记录、失效标记与检查点。外部分页同步在完整代次提交后才切换可见版本。局部失败不推断删除，权限失效立即停止使用受限缓存。派生索引未追上版本时应标明不可核验。
- **存储**首批只落库规则和会话。可按项目内摘要复用正文，仍分别保存出现位置、角色和时间。代码沿用 [CodeIndex](../crates/code/src/lib.rs) 与导航句柄，提交沿用 Git，文档复用 [Knowledge 的解析](../crates/knowledge/src/docs.rs)。[memora-session](../crates/session/src/lib.rs) 继续负责可移植会话转换。
- **SDK**映射 [ContextSource、SourceSnapshot、SourceDelta](../sdk/context/retrieval.ts) 与 [SourceState](../sdk/context/sources.ts) 的身份、增量和代次。保留现有摘要算法与协议，跨实现传递版本时注明算法。首阶段不要求把 TypeScript 缓存复制到 Rust 数据库。

### 3.2 Memory

`Memory` 是一条可单独审核的主张。保留现有 [Kind、Proposal、Review](../crates/memory/src/domain.rs)，包括 episodic。一次经历可以被主动记住，扫描到的每条消息默认留在 Source。

- **写入**有三条路径。用户或 Agent 主动提议，用户选中来源原文提议或提炼，整理任务从来源或已确认经验生成候选。三者均先进入 pending。相同输入重跑复用提案，尊重原有拒绝决定。
- **审核**保留 `pending → active / rejected`、撤回和重开语义。批准替代时在同一事务核对项目与 topic 当前所有者，更新旧记录为 superseded，写入新状态和双方审计。冲突时整笔回滚。
- **依据**用 `SupportGroup` 表示一个必需条件。组内任一有效引用即可，所有组都必须满足。等价副本由提炼操作或迁移映射明确分组，不能凭相似度自动替代。手写提案保留作者声明。普通摘要保留禁止摘要递归的约束，模式提炼单独允许依赖仍有效的已确认记忆。
- **失效**由 Memory 根据来源可用性判断。来源撤回不抹掉审核动作。重新绑定新版本需要核对，纯追加且原记录未变化不应造成失效。对旧扫描记录保留原有重新出现时的恢复语义，拒绝和撤销不会被扫描覆盖。

| 判断 | 所有者与已有实现 | 对默认交付的作用 |
|---|---|---|
| 是否采纳 | Memory 的持久化审核状态与 audit | 只有 active 能继续 |
| 依据是否有效、是否过期 | [supported_memory_v2](../crates/memory/src/sources.sql) 与 [SCOPED](../crates/memory/src/store.rs) 的有效状态 | 依据缺失或过期时扣留，兼容输出 stale / expired |
| 主张怎样被确认 | [ConfirmationState](../crates/memory/src/applicability.rs) | 记录确认方式。迁移不从 active 推断用户已核实事实 |
| 当前工作树是否适用 | [Runtime 位点检查](../crates/runtime/src/applicability.rs) | stale 扣留，uncertain / unchecked 保留提示。无锚点不宣称已核实 |
| 是否优先展示 | [Strength](../crates/memory/src/strength.rs)、[Lifecycle](../crates/memory/src/lifecycle.rs) 与反馈 | 在符合条件的候选中排序。重复消息与多次送达均不能替代审核 |

`Evidence` 保留为“某个引用如何支持一条主张”的关系语义，以及既有协议字段。Source 记录被检索过，不会自动成为某条记忆的依据。

### 3.3 Context

以一次任务请求为计算边界。对外沿用现有协议，内部用 `TaskContextRequest` 区别于旧的记忆请求 `ContextRequest`。以下为目标类型示意。

```text
TaskContextRequest
  task, intent, files, symbols
  scope           项目、已授权工作区、调用渠道、可见范围
  inputs          Source 绑定与检索能力 / 已采纳记忆 / 领域知识投影
  constraints     expected_head?、review_base?、来源版本
  budget          bytes、tokens?
  mode            Preview | Deliver

ContextItem
  origin          SourceRef | MemoryRef | KnowledgeRef
  excerpt         精确片段、区间、摘要
  selection       提供方内排名、入选理由、适用性提示

ContextResult
  snapshot        项目、可选 HEAD、实际使用的版本
  items           有序的 ContextItem
  coverage        各提供方的命中、舍弃、无法核验与不可用情况
  usage           最终字节数、可选 token 计量
```

**输入类型与信息源身份分开。** 例如 `code` 和 `history` 可以来自同一 Git 仓库，`approved_memory` 则是审核后的记忆读取能力。保留 CLI 的 `--sources` 和 MCP 的 `sources`，在适配层译为 `inputs`。内部不为 Memory 虚构一个仓库。知识图继续由 Knowledge 管理，保留其独立的节点审核和来源标记。

一次请求按下列顺序执行。

1. **确定范围。** 宿主根据当前项目、工作区别名和渠道约束生成授权范围。调用方的选择只能缩小范围。拒绝越权或矛盾参数。未选择的提供方不执行，跨项目必须显式授权。
2. **按需准备。** `what` 优先当前实现，`why` 优先历史，`should` 优先已采纳约定。意图只影响已选输入的次序。仅代码、历史、要求核验工作树的知识以及 Git 版本约束需要相应仓库能力。记忆按需核验位点，无位点时不要求 Git。显式版本条件不满足则拒绝请求。
3. **本地排序。** 复用 [providers.rs](../crates/runtime/src/retrieval/providers.rs) 中的读取逻辑。Memory 先筛选审核状态、支持条件、项目和适用性，再提供可选段落。代码保留整函数、调用点和测试的关联。各提供方的原始分数只在本方比较。
4. **统一选择。** 同一引用的重叠区间去重，不折叠同文但不同出处的记录。Knowledge 中由 Memory 投影的节点不能绕过 `approved_memory` 选择与审核。复用 [BudgetAllocator](../crates/runtime/src/task_evidence/budget.rs) 和[完整响应计量](../crates/context/src/budget.rs)，包括转义、元数据与句柄。保留 `no_match`、`budget_limited`、`unverifiable`、`unavailable` 的差别。
5. **交付前复核。** 对入选项复核当前权限、版本、摘要、适用性和审核状态。并发撤回或版本漂移时丢弃本次结果并重新计算一次，仍不一致则返回过期错误。禁止换用未授权来源补位。临时句柄通过检查后才发布，回读再次核验。
6. **区分预览与交付。** 预览共用选择逻辑，使用隔离的临时导航会话，不写送达回执。待审试算另走本地 `simulate`，不能传进正式请求。Runtime 在最终响应确定后仅为实际返回的记忆记录 vitality，按调用去重。回执只表示服务端选入输出，不推断 Agent 采纳了建议。

## 4. 代码与接口边界

### 模块归属

保留[当前四层依赖规则](architecture.md)。先在现有模块抽出接口。开始独立写入来源记录时引入一个 L1 `memora-source`，让扫描、增量和原文查询可以脱离 Memory 单独测试。三个领域不需要三个进程。

| 层 / 模块 | 目标职责 | 迁移要点 |
|---|---|---|
| L0 `memora-storage` | 项目身份、连接、底层过滤与 schema 原语 | 保留 [ProjectId](../crates/storage/src/id.rs)，来源记录 ID 和记忆 ID 使用不同类型 |
| L1 `memora-source` | 来源绑定、记录版本、同步检查点、规则与会话检索 | 从 collect 分离解析器，从 session 查询分离 occurrence 与窗口。只依赖 L0 和通用库 |
| L1 `memora-memory` | 提案、依据、决策、生命周期、记忆候选排序与段落 | [记忆检索](../crates/memory/src/retrieval.rs) 与 Memory 一起维护。通过只读输入接收支持状态和位点结果，避免依赖具体代码索引 |
| L1 `memora-code / knowledge / session / handoff` | 各自维护代码、领域知识、可移植会话、交接生命周期 | 保留专用算法与现有 [Knowledge 只读入口](../crates/memory/src/knowledge_read.rs)。Handoff 保存交接时的包和版本，恢复时检查漂移 |
| L1 `memora-context` | 任务计划、候选合并、片段选择、预算、覆盖与解释 | 提取可独立测试的纯计算。保留 code 特性门控。会话搜索在兼容视图上合并召回结果，窗口由 Source 读取 |
| L2 `memora-runtime` | 装配提供方、事务、授权、版本核验、导航会话、回执 | `MemoraService` 继续是宿主入口，按需构建能力。Git、模型、连接器和读写事务留在此层协调 |
| L3 CLI / MCP / Web / Desktop | 参数翻译、兼容序列化、展示 | 共用 Runtime 用例。宿主不自行补查记忆或重新拼装正文 |

**依赖方向。** Runtime 依赖各 L1。`memora-source` 只依赖 L0 和通用库。`memora-memory` 的 [兼容适配器](../crates/memory/src/collect.rs) 单向调用 Source，保留原有 `MemoryStore::scan` 及 `Center` 接口。审核和支持资格由 Memory 管理，Source 不读取审核状态。Context 新核心面向候选，不调用 Runtime。现有 [EvidenceProvider](../crates/context/src/evidence.rs) 可以继续适配不同查询与结果类型。Code 保持不依赖 Memory。

**事务边界。** Source 写入提交记录版本、有效性和游标。Memory 提案事务核对所引用版本并写入主张、依据和审计。审核事务复核依据并处理同主题替代。跨域读取时从同一 SQLite 读快照取得最新支持状态，外部来源在输出前再验权限与版本。后台投影延迟不得使失效记录继续可见。Context 不写审核状态，Runtime 负责送达记录。

### 现有入口如何过渡

| 入口 | 保持的语义 | 目标实现 |
|---|---|---|
| `scan`、工作台「导入项目记录」 | 发现和同步本地资料 | 切换后仅写 Source。自动整理仍由独立设置触发，扫描统计与提案数分列 |
| `store / review / recall`、`memory.*` | 提议、可信审核、记忆读取。MCP 无采纳权 | 沿用 Rust `MemoraService::recall`，旧 [Center](../src/lib.rs)、`ContextRequest`、`Context` 与 `MemoraService::context` 保留兼容入口 |
| `code.context`、`code.read` | 代码定位与同会话回读 | 保持快速代码路径和既有句柄校验。`--code-only` 不开放记忆或混合任务入口 |
| `task-context`、[code.task](../src/mcp/handlers_code.rs) | 省略 sources 走传统输出，显式选择走 `memora.task-evidence/v2` | 分别保留排序与计量策略，逐步共享核心。多工作区和显式来源的现有限制不放宽 |
| `context-pack`、[knowledge.recall](../src/mcp/handlers_memory.rs) | 领域路径、grounding、来源与覆盖 | 复用选择和资格检查，保留专有 JSON。MCP 继续拒绝候选试算 |
| [Hook](../crates/runtime/src/hook.rs)、[ACP](../crates/runtime/src/acp.rs)、[交接包](../crates/runtime/src/context_pack.rs) | 各自的渠道过滤、大小限制和快照语义 | 只在获准片段内裁剪，避免 Hook 取完整正文、交接包最终裁剪前记送达等差异 |
| [TypeScript SDK](../sdk/context/retrieval.ts) | 来源和工作树联合检索 | 保持现有接口，先对齐引用与版本语义。无须安装记忆库即可使用 |

原始会话窗口继续限于本地授权查询。传统 CLI 的 `--sessions` 需要显式启用，多源 v2 和 MCP 的 `code.task` 不增加会话入口。`memory.explain` 沿用脱敏输出。引用不可直接转换为读取权限。知识图、日志和错误信息同样遵守这些限制。

### 工作台

- **资料库（Source）** 按来源浏览、同步、搜索、回到原文。多选记录后可提炼或直接提议。显示同步失败、已撤回及版本变化。
- **项目记忆（Memory）** 分开待审主张、已采纳、冲突和需复核。详情显示依据分组、适用性和替代历史。现有「上下文实验室」中的待审试算移到这里，标为「记忆召回预览」。
- **任务上下文（Context）** 输入任务，选择已授权来源、是否使用记忆、意图和预算。展示实际输出片段、各来源覆盖和省略原因。点击代码回到行号，点击记忆回到审核详情。可切换是否使用记忆，对比同一版本下本次多了什么、挤掉了什么。

## 5. 存储演进与旧数据迁移

[来源 schema](../crates/source/src/schema.sql) 与 [Memory 支持关系](../crates/memory/src/sources.sql) 使用同一个 SQLite 文件。

| 表 | 身份与用途 |
|---|---|
| `source_binding`、`source_cursor` | 项目、Agent、文件路径。代次用于阻止并发旧扫描覆盖新快照。游标记录摘要、已读偏移和 cwd |
| `source_document`、`source_terms`、`source_embedding` | 项目内按类别与摘要复用正文。来源单独索引，向量只在显式索引历史时写入 |
| `source_record` | 每个 occurrence 保存项目、Agent、路径、位置和 revision。正文、类别、角色或时间改变会得到不同版本 |
| `library_identity` | 给资料与记忆分配不冲突的本地链接 ID。直接提议保留原 ID，提炼摘要分配新 ID |
| `memory_support`、`memory_source_ref` | 每个摘要输入形成一组，组内固定提案时可用的 occurrence。直接提议同样固定版本。作者声明、旧依赖和模式依据继续由 evidence 与 support 表达 |
| `legacy_observation_map`、`source_migration` | 旧记忆 ID 与 Agent、路径、位置映射至 occurrence，迁移标记与统计随回填一起提交 |

原有 memory、audit、brief、feedback、pin、locus、vitality 与 lifecycle 保持 ID 连续性。Context 默认不增设永久结果表。Handoff 仍持有自己的版本和快照。

### 迁移规则

1. **先分类。** 旧 [insert](../crates/memory/src/store.rs) 把 `origin` 计入指纹，却没有单独存列。使用旧版序列化规则重算 scan 指纹，结合 agent、role、path、position、审核历史和引用关系验证。先跑只读清单，列出未归类行。不能仅凭 pending 或 kind 批量搬迁。不能把 `proposal/author` 或 `distill/pattern` 的合成行当文件导入。
2. **逐个位置回填。** 一条旧扫描记忆对应 N 个 evidence 位置时写 N 个 Source 引用，保留 live、时间和角色。保留 OpenCode 的会话边界。旧 `e.rowid` 只作为过渡期本库窗口定位，持久映射使用复合键。缺失或无法核验的引用不提高可见性。反复运行应得到同一结果。
3. **保留人工判断。** 已审核、被替代、已撤回、已拒绝、参与待审建议或有人工操作的行原位保留。仅将能确定是未处理扫描原文的行从新版记忆收件箱中移出。旧 ID 仍可在授权的本地详情查到来源。无法判定时保留原路径并列入迁移报告。
4. **转换依赖。** 旧扫描内容的多个出处形成一个组。旧 `support(summary, observation)` 每个 observation 各建一个组，保留对原记录拒绝、撤回和缺失的判断。模式提炼依赖的已确认决策必须继续为 active。旧主题冲突、过期时间和拒绝去重保持原样。
5. **切换全部读者。** 对照 [会话搜索](../crates/context/src/session.rs)、整理、Strength、[跨域图](../crates/runtime/src/graph)、来源核验、记忆解释、全文与向量索引、工作台计数和旧 `Center`。检查 `supported_memory` 及下游查询，新来源支持不能因没有旧 evidence 行而被判成零支持。旧和新依据不能重复计数。

### 升级与回滚

升级前停止同库旧进程，保存一致的 SQLite 备份。对每个项目可先只读运行下列命令。输出包含识别出的旧扫描文档数量、保留原状的未归类 ID 和安装状态，不输出正文。

```sh
memora --db "$DB" --project "$PROJECT" source-inventory
```

首次正常打开旧库会对**整个库**执行一次事务迁移。任一步失败都会回滚新增来源表、视图、映射和状态变更，下次打开重试。旧扫描原文在旧表保留 ID，未处理的标记为 `source`。新扫描只写 Source，游标与已提议记录的兼容依据在同一事务同步。新读取使用独立的 `supported_memory_v2`，保留旧名供兼容查询。

本版本保留兼容写入。旧二进制不了解代次、版本绑定与新分组，不能混用旧写入方。回退前冻结写入，保存并核对升级后的审核与增量，恢复升级前备份，再按需重放增量。删除旧表或停写兼容投影需要单独的版本升级。

## 6. P0–P2 实现入口

| 阶段 | 入口与约束 |
|---|---|
| P0.1 | [任务计划](../crates/context/src/task.rs) 区分输入与意图。仅选择 `approved_memory` 且没有版本约束时允许非 Git 目录，Git 项目仍检查 HEAD |
| P0.2 | [preview_task 和 task_evidence](../crates/runtime/src/task_evidence.rs) 共享选择和序列化预算，最终复核失败重试一次。预览丢弃临时导航会话，不写回执 |
| P1.1 | [SourceStore](../crates/source/src/collect.rs) 与[迁移适配器](../crates/memory/src/collect.rs) 分开。兼容期保留旧 ID、旧审核状态与合成依据 |
| P1.2 | `scan → search → propose-source → review`，也可用整理或 `distill` 产生摘要。直接审核原文是本地快捷操作 |
| P2 | [多工作区](../src/mcp/federation.rs) 在联合预算后复核。Knowledge Pack 单列已批准的记忆。Hook 按最终行、ACP 按实际发起的调用、Handoff 按实际读到的内容计回执。相同请求沿用已有 60 秒去重窗口 |
| P2 客户端 | Web 与 Desktop 保留记忆试算，新增词项检索任务预览。SDK 的 `preview` 与 `assemble` 使用同一任务选择，原生引擎在最终版本复核后只发布正式入选项。SDK 与原生引擎应配套升级 |

### 验收基线

在仓库根目录运行核心用例。另见[跨域与旧库回归](../tests/source_memory.rs)、[交接回归](../crates/runtime/tests/work_handoff.rs) 和 [SDK 用例](../sdk/test/workspace.test.mjs)。

```sh
cargo test --locked --offline --test source_memory --test scan --test context --test lifecycle --test task_context
```

| 场景 | 已有测试入口 | 验收关注点 |
|---|---|---|
| Source 同步 | [scan](../tests/scan.rs)、[context](../tests/context.rs) | 畸形尾行回滚、同文多位置、文件改写、权限撤销、跨项目隔离，且扫描新增提案数为 0 |
| Memory 有效性 | [lifecycle](../tests/lifecycle.rs)、[scan](../tests/scan.rs) | 组内任选与组间必需、旧拒绝不重提、模式依赖撤销、同主题并发替代、无代码锚点 |
| Context 选择 | [task_context](../tests/task_context.rs) | 无 Git 只读记忆、无记忆只读代码、知识投影不能绕过授权、序列化边界、复核时并发撤销、预览与交付回执 |
| 跨版本迁移 | 新增旧库 fixture | 原文、手写、摘要、模式、失效记录混合，回填两次结果一致。模拟中断与恢复，对比旧 ID、审核链、可召回集合和真实差异 |
| 对外行为 | [MCP 检查](../scripts/check_mcp.py)、[工作台检查](../scripts/check_workbench.cjs) | 真实 stdio 请求、工作台本地试算、Hook 与 Handoff 裁剪后回执、Desktop 入口分别验证 |

性能对照固定仓库快照、查询、权限、模型与预算，分别记录来源同步耗时与库大小、记忆候选及失效率、任务片段覆盖和 P50/P95。移出原文可能改变 FTS 排名，逐题检查新增与丢失片段。权限扩大、丢失审核、错误恢复已撤销记忆或越过预算均阻止切换。
