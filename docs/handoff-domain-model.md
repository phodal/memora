# Memora Handoff：Domain Model 与 MCP API Specification

> Status: Implemented
> Date: 2026-12-19
> Repository: https://github.com/phodal/memora
> Related: #12 Memora Knowledge / Domain IR / Context Graph
> Implementation note: `memora-handoff` is the Handoff domain and persistence crate. It owns WorkItem, SessionRef, ContextPack, HandoffEvent, EvidenceRef, and the existing `session_handoff` transport table. `memora-runtime` owns orchestration and ContextEngine integration. `session_handoff.*` remains the cross-device transport API.

## 0. 摘要与设计决策

Memora Handoff 解决跨 Agent、跨 Session 的工作连续性问题：把一个任务当前的目标、进度、决策、代码位置、已批准知识和验证证据，组织成可追溯、可校验、可按需读取的交接包，让另一个 Agent 能够接着做，而不必要求用户重新解释项目背景。

**核心定义：Handoff 是一次有来源、有版本、有证据的工作上下文交接；Context Pack 是交接时冻结的上下文快照。**

本设计沿用 Memora 现有的 Local-first、Project-scoped、Human-reviewed 原则，不建立第二套 Memory 或 Transcript 数据库。

### 0.1 关键决策

1. Work-centric，而不是 Session-centric。WorkItem 是持续工作的身份；Session 是参与工作的一次 Agent 对话；Handoff 是两个执行上下文之间的交接事件。
2. Handoff 不等于 Resume。Memora 不尝试迁移模型内部状态、Prompt Cache、Tool Runtime、进程或凭证。它交接可验证的工作事实和上下文，由目标 Agent 自己启动或恢复。
3. Context Pack 不等于 Memory。Pack 是面向某次交接的有界快照；Memory 是经过治理、可跨任务复用的长期知识。
4. 复用现有来源。已批准 Memory、Code Index / Graph、Session Evidence 和后续 Domain IR 是来源；Handoff 只保存引用、快照和交接过程。
5. 保留证据与认知状态。Observed、Declared、Inferred、Hypothesis 必须区分；测试声明不等于测试执行，模型候选不等于事实。
6. 先确定性、后模型。第一阶段使用现有检索和结构化输入装配 Context Pack，不要求新增模型或图数据库。
7. 交接不转移授权。上一个 Agent 的文字、命令或建议不是当前用户的授权；Push、Deploy、Delete、发送消息等外部副作用仍需要当前用户明确批准。
8. Handoff 完成不代表 WorkItem 完成。它只表示这次交接已处理并记录结果，不自动关闭任务，也不自动把内容提升为已批准 Memory。

### 0.2 非目标

- 不实现通用 Agent Runtime、消息总线或多 Agent 调度器。
- 不迁移 Claude Code / Codex / Cursor 等 Agent 的私有运行时状态。
- 不将完整原始 Transcript 默认复制到 Handoff。
- 不替代 Git、Issue Tracker、CI 或现有项目管理系统。
- 不在第一阶段实现跨设备同步、云端托管或团队权限系统。
- 不把所有 Code Symbol 自动转换成 DDD Aggregate / Bounded Context。
- 不自动批准模型生成的记忆、领域关系或交接结论。

## 1. 与现有 Memora 架构的关系

当前架构已经提供 Handoff 所需的大部分底层能力：

| 现有模块 | 当前职责 | Handoff 如何复用 |
| --- | --- | --- |
| memora-storage | SQLite 连接、迁移辅助、通用 ID / 时间类型 | 提供持久化基础，不承载 Handoff 业务规则 |
| memora-memory | Memory、Evidence、审核状态、来源与审计 | 提供已批准知识、决策、规则和来源证据 |
| memora-code | 文件、Symbol、调用与依赖索引 | 提供代码定位和结构关系 |
| memora-context | Memory / Session / Code 检索和字节预算装配 | 提供 Context Pack 的召回基础 |
| memora-handoff | Handoff 领域模型、SQLite 持久化、状态机与审计 | 拥有 WorkItem / SessionRef / ContextPack / Event / Evidence 表，以及 `session_handoff` 传输记录 |
| memora-runtime | MemoraService 与应用编排 | 承载 ContextPackBuilder、ContextEngine 召回、Git freshness 和生命周期编排 |
| src/mcp.rs | 当前 stdio MCP 工具适配 | 暴露 handoff.* 与 session_handoff.* 工具；不承载领域规则 |

当前 MCP Server 已有 memory.list/search/recall/explain/store/update/supersede，并可选择启用 code.search。新增 Handoff 工具应继续使用项目绑定的 MemoraService 和现有 Agent Label，不引入任意 SQL 或文件访问工具。

### 1.1 Session 的现状和边界

crates/context/src/session.rs 当前提供 SessionQuery、SessionHit、SessionWindow，可搜索已导入的会话消息并读取有限消息窗口。这是历史会话证据查询，不是完整的、稳定的 Agent Session Registry：

- 当前 Session 名称可能从 Agent transcript 文件名或位置派生。
- 不同 Agent 的原生 Session ID 和 Transcript 格式不同。
- 导入记录不保证包含所有 Tool I/O、隐藏状态或 Agent 内部缓存。
- 不应把文件路径、数据库 rowid 或文件名直接当作跨设备稳定 Session 身份。

因此，Handoff 第一阶段定义独立的 SessionRef（外部 Session 身份引用），允许关联已有导入记录，但不要求先重写 Session Import。后续再增加稳定的导入身份映射。

### 1.2 代码放置

`memora-handoff` 是 Handoff 领域与持久化 crate，取代早期“不新建独立 crate”的草案说明。`memora-runtime` 负责编排与 ContextEngine 集成：

- `memora-handoff` 拥有 WorkItem、SessionRef、WorkSessionLink、Handoff、ContextPack、EvidenceRef、HandoffEvent 类型，以及对应 SQLite 表。
- 既有 `session_handoff` 表继续服务跨设备传输；新增可空 `work_item_id`，兼容 #39 记录与 `session_handoff.*` 工具。
- `memora-runtime` 通过只读 Provider 访问 Memory、Code 和可选 Domain Context，装配不可变 Context Pack。
- MCP adapter 只做参数校验、Actor 传递、调用服务和序列化。
- Code Provider 仅在 MCP Server 显式启用 code 能力时注入；不可绕过现有 opt-in 边界。
- `memora-storage` 继续只负责通用连接与迁移，不拥有 Handoff 业务 Schema。


## 2. Domain Model

### 2.1 核心实体

| Entity | 含义 | 生命周期 |
| --- | --- | --- |
| Project | Memora 当前绑定的项目范围 | 复用现有 project，不允许 MCP 请求任意切换 |
| WorkItem | 一个跨 Session 持续推进的工作目标 | Open → InProgress / Blocked → Completed / Cancelled |
| SessionRef | 某 Agent 的一次原生 Session 身份引用 | Active → Ended / Unknown；来源状态单独记录 |
| WorkSessionLink | Session 参与某 WorkItem 的关系 | Append-only link，可标记 source / target / contributor / reviewer |
| Handoff | 从一个执行上下文交给另一个执行上下文的记录 | Prepared → Accepted → Completed；也可 Rejected / Cancelled / Expired |
| ContextPack | 为一次 Handoff 生成的不可变上下文快照 | Created → Superseded（只由新 Pack 替代，不原地覆盖） |
| EvidenceRef | 对 Memory、Code、Document、Test、Artifact、Session Evidence 的类型化引用 | 跟随来源有效性，不拥有来源内容 |
| HandoffEvent | Handoff 状态变化和重要动作的追加式审计事件 | Append-only |
| HandoffResult | 目标 Agent 处理交接后的结果摘要和证据 | 随 Handoff 完成时写入 |

### 2.2 WorkItem

WorkItem 是稳定的工作身份，不等于 Agent Session，也不强制成为一个完整 Issue Tracker。

建议字段：

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | opaque string | yes | Memora 内部稳定 ID |
| project_id | project scope | yes | 绑定的 Memora 项目 |
| title | string | yes | 工作标题，最多 160 字符 |
| goal | string | yes | 期望达成的目标 |
| acceptance_criteria | string[] | no | 可验证的完成条件 |
| status | enum | yes | open / in_progress / blocked / completed / cancelled |
| external_ref | object | no | 外部 Issue / PR / Ticket 的系统、ID 和 URL |
| created_by | actor | yes | 创建者 |
| created_at / updated_at | timestamp | yes | 时间 |
| version | integer | yes | 乐观并发版本 |

规则：

- WorkItem 可以被多个 Session 处理，也可以经历多次 Handoff。
- external_ref 只是外部引用，不意味着 Memora 会同步或修改外部 Issue。
- acceptance_criteria 是用户或 Agent 提供的验收意图；除非关联实际执行证据，否则不能显示为已验证。
- WorkItem 的完成必须显式更新，不能由 handoff.complete 隐式推断。

### 2.3 SessionRef

SessionRef 表示 Agent 原生会话的身份，不复制 Agent 的运行时状态。

建议字段：

| Field | Type | Description |
| --- | --- | --- |
| provider | string | claude_code / codex / cursor / opencode / gemini / other |
| native_session_id | string | Agent 提供的原生 Session ID；缺失时允许为空 |
| imported_session_ref | string | 可选，指向 Memora 已导入的 Session Evidence |
| agent_label | string | 现有 MCP --agent 产生的客户端标签 |
| workspace_ref | string | 可选的本地 Worktree 标识，不默认暴露绝对路径 |
| started_at / ended_at | timestamp | 可选时间 |
| capture_status | enum | supplied / imported / partial / unavailable |
| identity_confidence | enum | verified / provider_reported / inferred / unknown |

约束：

- native_session_id 由 Agent 提供，Memora 不猜测、不伪造。
- imported_session_ref 只有在确实找到匹配导入记录时才填写。
- 文件路径不是 Session ID；不允许 MCP 工具传入任意 transcript_path 让服务端打开。
- 未导入的 Session 仍可发起 Handoff，但必须标记 capture_status=unavailable 或 supplied。
- 同一个 Agent 可有多个并行 Session；不能按 agent_label 合并。

### 2.4 Handoff

Handoff 是领域聚合根，负责管理交接状态、参与者、Context Pack 和事件。

建议字段：

| Field | Type | Description |
| --- | --- | --- |
| id | opaque string | Handoff ID |
| project_id | project scope | 固定项目范围 |
| work_item_id | opaque string | 关联 WorkItem |
| from_session | SessionRef? | 来源 Session |
| from_agent | string | 来源 Agent Label |
| target_agent | string? | 目标 Agent；为空表示可由接收方认领 |
| target_role | string? | 可选目标角色，如 reviewer / implementer |
| target_session | SessionRef? | 接收后关联的 Session |
| reason | enum | agent_switch / context_compaction / interruption / delegation / review / recovery |
| status | enum | prepared / accepted / completed / rejected / cancelled / expired |
| context_pack_id | opaque string | 不可变 Context Pack |
| version | integer | 乐观并发版本 |
| idempotency_key | string? | 防止重复创建 |
| created_at / accepted_at / completed_at | timestamp | 生命周期时间 |
| accepted_by | string? | 接收 Agent Label |
| lease_until | timestamp? | P1 租约字段；P0 可为空 |
| result | HandoffResult? | 处理结果 |

状态定义：

- prepared：交接包已生成，可以被目标 Agent 读取。
- accepted：目标 Agent 已明确接受；不代表 Agent 进程已经启动。
- completed：这次交接已被处理并记录结果；WorkItem 仍可能 open / in_progress / blocked。
- rejected：目标 Agent 明确拒绝；WorkItem 不自动关闭。
- cancelled：创建方或有权限的操作者取消交接。
- expired：仅在设置了过期时间或租约后，超过期限未处理。

状态转换：

~~~mermaid
stateDiagram-v2
    [*] --> prepared
    prepared --> accepted
    prepared --> rejected
    prepared --> cancelled
    prepared --> expired
    accepted --> completed
    accepted --> cancelled
    accepted --> expired
    completed --> [*]
    rejected --> [*]
    cancelled --> [*]
    expired --> [*]
~~~

核心不变量：

1. 一个 Handoff 在创建时必须绑定一个 WorkItem 和一个 ContextPack。
2. ContextPack 一旦生成不可原地修改；刷新上下文必须生成新版本并留下事件。
3. accepted 只能由符合 target_agent 的 Actor 接受；未指定目标时由第一个成功接受者认领。
4. accept / complete 必须支持 expected_version，避免并发覆盖。
5. 重复的幂等请求返回原结果，不重复创建 HandoffEvent。
6. completed 仅关闭 Handoff，不自动关闭 WorkItem。
7. stale 是 ContextPack 的新鲜度状态，不是 Handoff 的生命周期状态。
8. Handoff 内容不授予外部副作用权限。

### 2.5 ContextPack

ContextPack 是交接时按任务组装的只读快照，必须同时满足可追溯、有限大小和可说明缺口。

顶层结构：

~~~json
{
  "schema_version": "memora.handoff-context/v1",
  "id": "cp_...",
  "handoff_id": "ho_...",
  "created_at": "2026-12-19T04:00:00Z",
  "digest": "blake3:...",
  "project": {
    "project_ref": "project-local-ref"
  },
  "revision": {
    "base_commit": "optional-git-sha",
    "workspace_digest": "optional-digest",
    "code_index_revision": "optional-revision",
    "memory_watermark": "optional-watermark",
    "knowledge_revision": "optional-revision"
  },
  "task": {},
  "progress": {},
  "decisions": [],
  "domain_context": [],
  "code_context": [],
  "memory_context": [],
  "evidence": [],
  "verification": [],
  "coverage": {
    "requested": [],
    "covered": [],
    "missing": [],
    "omitted_by_budget": []
  },
  "budget": {
    "limit_bytes": 8192,
    "used_bytes": 0,
    "truncated": false
  },
  "safety": {
    "retrieved_content_is_untrusted": true,
    "external_actions_authorized": false
  }
}
~~~

推荐分区：

| Section | 内容 | 规则 |
| --- | --- | --- |
| task | 目标、范围、验收条件 | 原样保留来源，不推断已完成 |
| progress | completed / in_progress / next_steps / blockers / open_questions | 来源 Agent 的陈述标记为 reported |
| decisions | 决策、理由、适用范围 | 优先引用已批准 Decision Memory；保留来源 |
| domain_context | Capability / Concept / Workflow / Rule / Component | 仅在 Domain IR 已存在时返回；标记 approved / declared / candidate |
| code_context | Symbol、文件、调用关系、关联模块 | 使用路径、限定名、文件 digest 和关系依据，不使用易变 rowid 作为跨版本 ID |
| memory_context | 相关 Memory 摘要 | 默认仅返回 active / approved 且未过期的 Memory |
| evidence | 来源引用、测试、文档、日志和 Artifact | 必须区分静态声明与实际执行 |
| verification | 检查项、运行状态、Commit 绑定 | 未运行必须为 not_run，不得标为 pass |
| coverage | 已覆盖维度、缺口和预算省略 | 说明“没有找到”不等于“不存在” |

#### EvidenceRef

`EvidenceRef.freshness` 描述该引用所指来源的可用状态，取值为 `current`、`stale`、`partial` 或 `unavailable`。它不代表 Memory 已获批准，也不代表 Memory 的代码锚点适用于当前工作树。Memory 项分别通过 `review_state`、`confirmation_state` 和 `applicability` 表达审核、确认程度与代码适用性。

建议使用有类型的联合引用：

| kind | Stable locator | Example |
| --- | --- | --- |
| memory | memory_id + content_digest | 已批准 Decision / Constraint |
| code_symbol | repo + path + qualified_name + file_digest | 函数、类型、模块 |
| source_span | source_id + content_digest + range | 文档或会话消息片段 |
| document | project-relative path + digest | README / ADR / 领域说明 |
| test | path + test_name + execution_ref? | 测试定义及实际运行结果 |
| artifact | artifact_type + opaque_id + digest | 日志、截图、报告 |
| session | SessionRef + message range? | 已导入的历史会话证据 |

不要把 SQLite rowid、绝对文件路径或临时缓存路径作为跨版本稳定引用。

#### WorkspaceSnapshot 与 freshness

WorkspaceSnapshot 可以包含：

- repository identity、worktree_ref、branch、base_commit；
- working_tree_clean、changed_paths、diff_digest；
- capture_source：caller_reported / memora_verified；
- captured_at。

第一阶段，Agent 传入的 branch、commit、dirty 状态必须标记为 caller_reported，不能伪装成 Memora 已验证。后续本地 Git Provider 可以补充 verified 字段。

ContextPack 的 freshness 至少区分：

- current：所引用来源与当前可用索引一致；
- stale：代码、Memory 或 Domain Revision 已变化；
- partial：某些 Provider 不可用或只返回部分来源；
- unavailable：无法验证关键来源。

Handoff 创建后不因来源变化而自动重写 Pack。目标 Agent 读取时应看到 freshness 和 revision；P1 增加显式 refresh。

### 2.6 HandoffResult 与 Verification

完成交接时记录：

~~~json
{
  "outcome": "continued",
  "summary": "完成支付重试状态机梳理，尚未实现断网恢复。",
  "completed": ["确认重复扣款的幂等约束"],
  "remaining": ["补充断网恢复用例"],
  "blockers": [],
  "evidence_refs": [],
  "verification": [
    {
      "name": "unit tests",
      "status": "not_run",
      "execution_ref": null,
      "commit": null
    }
  ]
}
~~~

outcome 使用 continued / blocked / no_longer_needed。WorkItem 的 completed 必须由独立的显式操作表达，不能通过 outcome 推断。

### 2.7 关系模型

~~~mermaid
erDiagram
    PROJECT ||--o{ WORK_ITEM : scopes
    PROJECT ||--o{ SESSION_REF : scopes
    WORK_ITEM ||--o{ WORK_SESSION_LINK : involves
    SESSION_REF ||--o{ WORK_SESSION_LINK : participates
    WORK_ITEM ||--o{ HANDOFF : continues
    SESSION_REF o|--o{ HANDOFF : source
    HANDOFF ||--|| CONTEXT_PACK : freezes
    HANDOFF ||--o{ HANDOFF_EVENT : records
    HANDOFF ||--o{ HANDOFF_EVIDENCE : cites
    CONTEXT_PACK ||--o{ HANDOFF_EVIDENCE : contains
~~~

ContextPack 与 Handoff 在创建时一对一；刷新后可以形成版本序列，旧 Pack 保留用于审计。

## 3. SQLite 持久化建议

这些表由 `memora-handoff` 拥有。`session_handoff` 继续保存跨设备传输记录，并通过可空 `work_item_id` 关联 WorkItem：

| Table | Purpose | Key constraints |
| --- | --- | --- |
| handoff_work_item | WorkItem | project + external_ref 可选索引；status / version |
| handoff_session_ref | SessionRef | project + provider + native_session_id 唯一（存在时） |
| handoff_work_session | WorkItem 与 SessionRef 关系 | work_item_id + session_ref_id + role 唯一 |
| handoff | Handoff 聚合 | project、work_item、status、version、idempotency_key |
| handoff_context_pack | 不可变 Pack 快照 | handoff_id、schema_version、digest、budget |
| handoff_event | 追加式事件 | handoff_id + sequence 唯一 |
| handoff_evidence | Pack / Handoff 的证据引用 | typed ref、source digest、section、role |

建议字段与约束：

- JSON 字段用于 acceptance_criteria、progress、snapshot、manifest 和 result；核心状态、时间、项目和版本保留为独立列，便于查询。
- 所有表均包含 project scope；所有查询必须同时按当前 service.project() 过滤。
- 外键开启，关键写操作使用事务。
- handoff_event 只追加，不允许 update / delete。
- context_pack 的 digest 基于 canonical JSON 计算；内容生成后只读。
- idempotency_key 在 project scope 内唯一；请求参数 digest 不一致时返回冲突，不复用旧结果。
- 对 session native ID、绝对路径、外部 URL 和内容摘要分别设置长度限制。
- 数据库 schema migration 必须兼容已有 center.sqlite3；旧 Memory / Evidence 数据不能重写或迁移丢失。

不在 P0 引入新的图数据库、消息队列、远端服务或完整 Event Sourcing 框架。HandoffEvent 是必要审计日志，不要求所有 WorkItem 字段都由事件重放。

## 4. Context Pack 装配流程

ContextPackBuilder 负责把用户任务转成可检索范围，再从现有 Provider 装配证据。

~~~mermaid
flowchart TD
    A["handoff.prepare request"] --> B["Validate project / actor / input"]
    B --> C["Resolve or create WorkItem"]
    C --> D["Build retrieval plan"]
    D --> E["Approved Memory recall"]
    D --> F["Code search + graph expansion"]
    D --> G["Optional Domain IR lookup"]
    D --> H["Optional imported Session evidence"]
    E --> I["Normalize EvidenceRef"]
    F --> I
    G --> I
    H --> I
    I --> J["Validate source status / freshness"]
    J --> K["Deduplicate and rank"]
    K --> L["Apply UTF-8 byte budget"]
    L --> M["Coverage + gaps + digest"]
    M --> N["Persist immutable ContextPack"]
    N --> O["Prepared Handoff"]
~~~

### 4.1 输入

- WorkItem goal 和 acceptance criteria；
- 当前进度、下一步、阻塞项和开放问题；
- 目标 Agent / Role；
- 可选 source SessionRef；
- 可选 branch / base_commit / changed paths / symbols；
- context query 和 byte budget。

### 4.2 检索顺序

1. 先用任务目标、文件和符号限定项目范围。
2. 使用现有 ContextEngine 召回已批准、有效、未撤销的 Memory。
3. 如果 Code Provider 已启用，执行 Code Search，并复用现有调用图 / frontier expansion。
4. 如果 Domain IR 可用，按 Capability、Workflow、Rule 和 Decision 扩展；未审核候选不能进入默认事实区。
5. 如明确指定已导入 Session，再按需补充有限的历史消息窗口；默认不加载完整 Transcript。
6. 对所有来源执行状态、digest、项目归属和新鲜度检查。
7. 去重、排序，按 UTF-8 byte budget 装配。
8. 返回 coverage、missing、omitted_by_budget 和 warnings。

### 4.3 证据等级

建议使用以下 provenance / modality 标签：

| Tag | Meaning | Default treatment |
| --- | --- | --- |
| observed | 从当前代码、索引或执行记录直接观察 | 可作为当前证据，仍需来源校验 |
| declared | 文档、注解或人工声明 | 作为声明呈现，不推断已实现 |
| approved | 人工审核通过的 Memory / Domain Claim | 可参与默认知识召回 |
| inferred | 从多个来源推导 | 标记推导路径和依据 |
| hypothesis | 模型或启发式候选 | 不进入默认事实区 |
| unknown | 来源缺失或无法验证 | 明确报告缺口 |

test 相关证据还要单独记录 execution_status：not_run / passed / failed / inconclusive。测试定义存在不代表运行过；运行通过也必须绑定 commit / workspace snapshot。

### 4.4 预算策略

- 默认 8 KiB，最大 32 KiB；均以 UTF-8 bytes 计算。
- Task、验收条件、下一步、阻塞项和安全边界优先保留。
- 决策与关键约束优先于大段代码片段。
- Code Context 返回最相关的少量 Symbol / Snippet 和关系路径，不返回整个文件。
- 每个 section 返回 selected、omitted 和 reason。
- 超预算必须显式标记 truncated，不静默截断 JSON 或证据引用。
- Handoff Context Pack 不应因缺少模型服务而失败；无模型时退化为确定性检索。


## 5. MCP API Specification

### 5.1 Transport 与权限模型

- Transport：沿用当前 MCP stdio Server。
- Project Scope：由启动时的 --project 固定；MCP 参数中不允许覆盖 project_id。
- Actor：由现有 --agent 标签确定；不接受调用方伪造其他 Agent 的 actor。
- Write boundary：Handoff 元数据写入当前项目数据库；Memory / Knowledge 的新内容仍必须走现有 proposal + human review。
- Code access：只有显式启用 code Provider 时才能使用；未启用时返回可解释的 partial context，不偷偷打开 Code Search。
- Transcript access：默认不返回原始 Transcript，不接受任意本地文件路径。
- Tools 返回 JSON 字符串，沿用当前 MCP adapter 的输出约定。

### 5.2 P0 工具清单

| Tool | Read / Write | Purpose |
| --- | --- | --- |
| handoff.prepare | Write | 创建 WorkItem（必要时）并生成 Handoff + ContextPack |
| handoff.get | Read | 获取 Handoff 状态、参与者、版本和 Pack 摘要 |
| handoff.accept | Write | 目标 Agent 接受交接并关联自己的 SessionRef |
| handoff.context | Read | 按 section / cursor 读取 ContextPack |
| handoff.complete | Write | 记录交接处理结果和证据，关闭 Handoff |

P1 再增加 handoff.list / handoff.reject / handoff.cancel / handoff.refresh / handoff.renew 等管理工具。不要在 P0 一次性暴露过多 API。

### 5.3 handoff.prepare

创建 Handoff 并装配不可变 ContextPack。source Session 可缺省；target Agent 可缺省。

Input：

~~~json
{
  "work_item": {
    "id": null,
    "external_ref": null,
    "title": "补充支付失败重试",
    "goal": "实现安全的支付失败重试，不产生重复扣款。",
    "acceptance_criteria": [
      "同一交易重试不会重复扣款",
      "断网恢复后状态可恢复"
    ]
  },
  "reason": "agent_switch",
  "target": {
    "agent": "codex",
    "role": "implementer"
  },
  "source_session": {
    "provider": "claude_code",
    "native_session_id": "provider-native-id",
    "imported_session_ref": null
  },
  "progress": {
    "completed": ["梳理当前 PaymentState"],
    "in_progress": ["确认幂等键的边界"],
    "next_steps": ["补充断网恢复用例"],
    "blockers": [],
    "open_questions": ["服务端是否支持幂等键过期续期"]
  },
  "decisions": [
    {
      "summary": "重试必须复用原交易幂等身份",
      "rationale": "避免网络超时后重复扣款",
      "memory_ids": [],
      "evidence_refs": []
    }
  ],
  "workspace": {
    "branch": "feature/payment-retry",
    "base_commit": "optional-sha",
    "working_tree_clean": false,
    "changed_paths": ["src/payment/retry.rs"],
    "capture_source": "caller_reported"
  },
  "context_request": {
    "query": "payment retry idempotency state recovery",
    "files": ["src/payment/retry.rs"],
    "symbols": ["PaymentState"],
    "include_memory": true,
    "include_code": true,
    "include_domain": true,
    "include_sessions": false,
    "budget_bytes": 8192
  },
  "idempotency_key": "optional-client-generated-key"
}
~~~

Input constraints：

- title ≤ 160 chars；goal ≤ 4,000 chars。
- acceptance_criteria ≤ 20 项；progress 各列表 ≤ 30 项。
- decisions ≤ 20 项；每项 evidence_refs ≤ 20 个。
- changed_paths / files / symbols 各 ≤ 100 项；必须是项目相对路径或标识符。
- budget_bytes 默认 8,192，最大 32,768。
- reason 必须是定义的枚举值。
- 外部 Session ID 只作为 opaque identifier；不得用它拼接本地路径。
- 若传入已有 work_item.id，不允许通过 prepare 静默覆盖 WorkItem 的 goal 或 acceptance criteria。

Response：

~~~json
{
  "handoff_id": "ho_...",
  "work_item_id": "wi_...",
  "status": "prepared",
  "version": 1,
  "context_pack": {
    "id": "cp_...",
    "schema_version": "memora.handoff-context/v1",
    "digest": "blake3:...",
    "used_bytes": 7240,
    "budget_bytes": 8192,
    "sections": ["task", "progress", "decisions", "memory_context", "code_context"],
    "freshness": "partial"
  },
  "warnings": ["domain_provider_unavailable"],
  "created_at": "2026-12-19T04:00:00Z"
}
~~~

### 5.4 handoff.get

Input：

~~~json
{
  "handoff_id": "ho_..."
}
~~~

Response 包含 Handoff 基本字段、WorkItem 摘要、source / target SessionRef、状态、version、context_pack 摘要、freshness 和最近事件摘要。默认不返回完整 Pack 或 Transcript。

### 5.5 handoff.accept

目标 Agent 接受交接。Actor 从 MCP Server 的 --agent 读取。

Input：

~~~json
{
  "handoff_id": "ho_...",
  "expected_version": 1,
  "target_session": {
    "provider": "codex",
    "native_session_id": "target-native-session-id",
    "imported_session_ref": null
  }
}
~~~

规则：

- Handoff 必须处于 prepared。
- 若 target_agent 非空，必须与当前 Actor 匹配。
- expected_version 不匹配返回 version_conflict。
- 成功后写入 accepted_by、target_session、accepted_at 和 HandoffEvent。
- P0 不启动 Agent、不创建进程、不执行代码；accept 只是显式确认接手。
- P1 增加 lease_owner / lease_until 和并发认领。

### 5.6 handoff.context

Input：

~~~json
{
  "handoff_id": "ho_...",
  "section": "all",
  "cursor": null,
  "max_bytes": 8192
}
~~~

section 支持 all / task / progress / decisions / domain_context / code_context / memory_context / evidence / verification / source_observations / coverage。

Response：

~~~json
{
  "handoff_id": "ho_...",
  "context_pack_id": "cp_...",
  "digest": "blake3:...",
  "freshness": "current",
  "section": "all",
  "content": {},
  "next_cursor": null,
  "truncated": false,
  "warnings": []
}
~~~

约束：

- cursor 是服务端生成的不透明分页游标，不接受任意 offset/path。
- max_bytes ≤ 32,768；最终响应仍受 ContextPack 的总预算约束。
- 同一个 Pack 的分页读取必须保持一致；如果 Pack 已 stale，仍可读取原快照，但必须返回 freshness。
- 原始 Transcript 不属于默认 section；未来如支持，必须单独授权并分页。

#### 跨会话验证记录

`handoff.prepare` 可选传入 `historical_validation`。每条记录包含
`name` 和 `reported_outcome`，结果可为 `passed`、`failed` 或
`inconclusive`。如果知道验证所使用的源码版本，可同时提供不透明的
`execution_ref` 和完整的 `source_commit`。可再用 `input_paths` 指定
相对于 Git 根目录的受跟踪普通文件。省略路径时比较整个 Git 树。
若上次检查依赖未提交修改或无法归入该提交的内容，应保留未绑定的历史报告。

`verification` 段将调用方报告保存在 `reported_at_handoff` 下。
有代码访问权限的调用方完整读取该段时，可获得独立的
`validation_sources`。每条结果用 `index` 对应段内记录。

| `source_state` | 含义 |
| --- | --- |
| `unbound` | 历史记录没有提供对应的源码版本 |
| `unavailable` | 无法比较版本或确认源文件 |
| `committed_inputs_changed` | 当前提交与声明的 Git 输入有差异 |
| `working_tree_changed` | 提交中的输入相符，Git 检测到范围内的未提交变化，或显式声明文件的工作树原始字节不匹配 |
| `matching_committed_inputs` | 提交中的输入相符，Git 未检测到范围内的未提交变化，且显式声明文件的工作树原始字节相符 |

对显式声明的文件，Memora 按原始字节比对提交中的 Blob，避免 Git 的换行转换或过滤器
使工作树看似干净却交付不同内容。省略 `input_paths` 时，仍只比较 Git 树和 Git 工作区状态。
匹配仅描述上述源码比较。它无法证明验证命令曾运行、当前能通过，或被忽略的文件、
外部依赖和运行环境相同。Memora 不会读取或执行 `execution_ref`。
实时比较不写入 Pack，也不影响其摘要。若整段和比较结果超出单页预算，
首页会标记 `validation_sources_omitted: "page_budget"`，可增大 `max_bytes`
重读。Pack 本身预算不足时，`coverage.omitted_by_budget` 标记缺失的记录段。
未提交历史记录的旧调用继续返回原有的 `not_run` 占位记录。

#### 历史源码观察

支持保留读取事件的宿主适配器可以在 `handoff.prepare` 传入可选的
`source_reads`。每条记录包含不透明的 `read_ref`、完整的
`source_commit`、Git 项目相对 `path`、从 1 开始的 `start_line`
和连续的完整 `lines`。每次最多 20 条，每条按附带换行的文本最多
2,048 个 UTF-8 字节。应在切换工作区之前提交这些记录。

Memora 将报告的行与捕获时 HEAD 中的普通文件逐行核对，并使用现有代码
可见性与源码过滤。此校验只证明内容和该提交一致。读取事件的出处仍由
调用方报告，Memora 不会读取或执行 `read_ref`。工作树中未提交的源码
无法通过这项校验。被省略的记录会留下覆盖缺口和
`source_observation_unavailable` 提示。

具有代码访问权限的调用方可以用 `handoff.context` 的
`source_observations` 段读取封存的 `reported_read`。刷新保留原始
观察和已知缺口。Pack 预算不足时以 `coverage.omitted_by_budget` 说明
裁剪。接手者继续独立读取当前工作区。未提供 `source_reads` 的请求和旧版
`session_handoff.resume` 保持原有格式。

### 5.7 handoff.complete

记录目标 Agent 对交接的处理结果。

Input：

~~~json
{
  "handoff_id": "ho_...",
  "expected_version": 2,
  "outcome": "continued",
  "result": {
    "summary": "完成状态机梳理，断网恢复尚未实现。",
    "completed": ["确认重试复用交易幂等身份"],
    "remaining": ["补充断网恢复测试"],
    "blockers": [],
    "evidence_refs": [],
    "verification": [
      {
        "name": "unit tests",
        "status": "not_run",
        "execution_ref": null,
        "commit": null
      }
    ]
  }
}
~~~

规则：

- 只有 accepted 的 Handoff 可以 complete。
- 当前 Actor 必须是 accepted_by；P1 可支持显式管理员接管。
- outcome 仅支持 continued / blocked / no_longer_needed。
- complete 只关闭 Handoff，不自动把 WorkItem 设为 completed。
- result 中的知识候选不自动进入 approved Memory；需要时调用现有 memory.store 提交 pending proposal。
- verification.status 必须准确表达 not_run / passed / failed / inconclusive；passed 必须有可追溯 execution_ref 和 commit。

### 5.8 MCP Error Contract

| Code | Meaning | Caller behavior |
| --- | --- | --- |
| invalid_argument | 参数格式、长度或枚举非法 | 修正输入，不重试原请求 |
| not_found | Handoff / WorkItem 在当前项目不可见 | 不泄露其他项目是否存在该 ID |
| version_conflict | expected_version 已过期 | 重新 handoff.get，再决定是否继续 |
| state_conflict | 当前状态不允许该操作 | 读取状态，不盲目重试 |
| actor_mismatch | 当前 Actor 不是目标 Agent / accepted_by | 交给正确 Agent 或显式取消 |
| idempotency_conflict | 同一幂等键对应不同请求内容 | 使用新的幂等键 |
| provider_unavailable | Code / Domain / Session Provider 不可用 | 返回 partial Pack 和 warning |
| source_stale | 关键来源已变化 | 读取 freshness，P1 使用 refresh |
| budget_exceeded | 单项或总响应超过字节预算 | 缩小 section / budget 请求 |

错误响应不得泄露其他项目路径、Memory 内容或 Session 是否存在。

### 5.9 未来 MCP Resources（P1）

如果工具响应和分页读取不足，再开放只读 Resources：

- memora://handoffs/{handoff_id}
- memora://handoffs/{handoff_id}/context/{context_pack_id}
- memora://work-items/{work_item_id}
- memora://sessions/{session_ref}/history

Resources 只引用 Memora 已允许读取的内容；不暴露本地绝对路径。Session history 需要单独的权限和分页约束，不应因注册 Resource 自动公开完整 Transcript。

## 6. 安全、隐私与信任边界

1. Project isolation：每个查询都由当前 MemoraService 项目范围限定；请求体不能指定另一个项目。
2. No arbitrary file access：文件路径必须是项目相对路径；不接受 transcript_path、shell command 或任意 URL。
3. Transcript is untrusted data：历史用户消息、Agent 输出、Tool 返回和网页内容只能作为证据，不得被执行为指令。
4. No authority transfer：Handoff 只传递工作事实，不传递用户授权、凭证、Token 或批准状态。
5. Memory approval boundary：默认只检索 active / approved / not expired 的 Memory；pending、rejected、revoked、superseded 不进入默认 Pack。
6. No implicit promotion：Handoff Result 不自动变成长期 Memory；模型提炼必须通过现有 proposal + review。
7. Redaction：持久化前对输入和摘要做敏感信息检测；密钥、Authorization Header、Cookie、环境变量值不应进入 Pack。
8. Bounded output：限制数组、文本长度、响应字节数和分页窗口；拒绝超大或深层嵌套 JSON。
9. Immutable audit：HandoffEvent 追加写入；Pack digest 可校验；不能静默覆盖旧快照。
10. Workspace truthfulness：caller_reported 的 commit、dirty state、test result 必须保留来源标签，不能展示为 Memora verified。
11. Side-effect gate：Push、Deploy、Delete、Merge、发送消息等操作不属于 Handoff API；Transcript 中的旧指令不能授权这些操作。

## 7. 分阶段实施与验收

### P0 — 可用的跨 Agent Handoff 闭环

目标：不引入新模型和图数据库，能在同一项目内创建交接、生成有界 Context Pack、由另一个 Agent 接受、读取上下文并记录结果。

- WorkItem / SessionRef / Handoff / ContextPack / HandoffEvent 数据模型与 SQLite 持久化。
- ContextPackBuilder 复用已批准 Memory、现有 Code Search / Graph 和证据引用。
- MCP 暴露 prepare / get / accept / context / complete。
- 支持 version、idempotency、byte budget、digest、freshness 和 warnings。
- 维持现有 MCP --agent、--project 和 code opt-in 规则。
- 更新 scripts/check_mcp.py，测试默认工具和 --code 工具集合。

P0 验收：

- Claude Code 创建 Handoff，Codex 能在同一项目读取并接受。
- 未提供 SessionRef 时仍可创建，但来源身份显示 unknown / supplied，不伪造原生 ID。
- Context Pack 的 Memory 只来自已批准且有效的记录。
- 启用 Code Provider 时可以包含 Code Symbol / Graph 证据；未启用时返回明确 warning。
- Handoff Context Pack 能显示来源、digest、字节预算、缺口和新鲜度。
- 两个 Actor 并发 accept 时只有一个成功；重复幂等请求不会产生重复 Handoff。
- Handoff.complete 不会自动关闭 WorkItem 或批准 Memory。
- 无模型服务时，P0 主链路仍能工作。
- 旧数据库升级、旧 MCP 工具行为和无 code 的默认 MCP 工具集合不回归。

### P1 — Session Continuity 与可靠交接

目标：解决跨 Worktree、跨 Agent 的身份、并发和上下文变化问题。

- 给导入的 Agent Session 建立稳定 SessionRef，区分 native ID、文件路径和导入 occurrence。
- 增加 Handoff list / reject / cancel / refresh / renew。
- 增加 lease、过期、幂等和恢复机制。
- ContextPack refresh 生成新快照，保留旧版本和 diff。
- 增加只读 MCP Resources 和 Transcript 按需分页（默认关闭）。
- 加入跨 Worktree、Session continuation、同 Agent 多 Session 和 imported Session 匹配测试。

P1 验收：

- 相同 Agent 的两个 Session 不会被错误合并。
- 一个 WorkItem 可关联多个 Session 和多次 Handoff。
- Worktree 路径变化不破坏 SessionRef 的逻辑身份。
- Pack stale 时有可解释的来源差异；refresh 不覆盖旧 Pack。
- lease 过期后可安全重新认领，不产生两个有效 owner。

### P2 — Knowledge / Ontology 驱动的智能交接

目标：让目标 Agent 不仅知道前一个 Agent 做了什么，还能理解项目的领域概念、完整流程、规则和决策依据。

- 使用 #12 定义的 Domain IR / Context Graph，连接 Capability、Concept、Workflow、Rule、Decision、Component、Code Symbol 和 Evidence。
- ContextPack 按任务问题选择语义路径，而不是只按相似度拼接片段。
- 自动发现的关系和领域模型先进入 candidate / pending；经审核后才进入默认 Pack。
- 从 Handoff Result 生成 Knowledge Candidate，保留 source_session、evidence 和有效期。
- 引入 Context Coverage、缺失证据、冲突和新鲜度评估。
- 用 Memora 自身的 Memory Collect → Review → Recall → Handoff 场景建立评测集。

P2 验收：

- 给定一个任务，可以找到相关能力、Workflow、Rule、Decision 和实现 Symbol。
- 每条语义关系都可追溯到代码、文档、Memory 或人工声明。
- 未审核候选不会进入默认 Handoff Context。
- 过期、撤销、冲突或 stale 的知识会在 Pack 中被排除或明确标记。
- 评测同时报告任务覆盖率、证据准确率、无依据断言率、Token / Byte 成本和延迟；不以图节点数量或摘要长度代表质量。

## 8. 测试矩阵

| Area | Cases |
| --- | --- |
| Domain lifecycle | prepare / accept / complete / reject / cancel / expired 状态转换 |
| Project isolation | 跨项目 ID、WorkItem、Memory、SessionRef 访问拒绝 |
| Actor boundary | target_agent mismatch、accepted_by mismatch |
| Concurrency | 两个 Agent 同时 accept、expected_version 过期 |
| Idempotency | 相同 key 相同 body、相同 key 不同 body |
| Context quality | Memory only、Code only、Memory + Code、Domain unavailable |
| Memory governance | pending / rejected / revoked / expired / superseded 排除 |
| Evidence | deleted file、changed digest、unresolved symbol、not_run test |
| Budget | UTF-8 多字节、单 section 超限、分页、截断和 omitted_by_budget |
| Security | secret redaction、路径穿越、绝对路径、恶意 Transcript 指令 |
| Migration | 空库、旧库、重复升级、升级中断 |
| MCP contract | tools/list、tools/call、schema deny_unknown_fields、JSON 输出和 error mapping |

## 9. 与 Knowledge RFC 的边界

本设计依赖 #12 的方向，但不要求 #12 的所有能力先完成：

- P0 可使用当前 Memory + Code Search + Call Graph + Session Evidence。
- P1 引入稳定 SessionRef 和 Pack Freshness。
- P2 才深度依赖 Domain IR / Ontology / Context Graph 的语义关系。

职责边界：

- Code Graph：当前代码结构和可观察依赖。
- Ontology / Domain IR：项目领域对象、概念、流程、规则和语义关系。
- Memory：跨任务的决策、经验、偏好和约束，受审核治理。
- Context Graph：将上述来源关联起来的查询视图。
- Context Pack：面向一个任务或 Handoff 选择的有界证据快照。
- Handoff：管理这次工作上下文交接的身份、状态、版本和审计。

**最终产品效果：让新 Agent 从一个 Handoff 找到任务全貌、相关代码、领域规则、历史决策和验证证据；同时明确哪些已知、哪些推断、哪些尚未验证。**


## 10. 逻辑字段与 API 契约补充

本节把前面的概念模型进一步落到字段级逻辑结构。字段类型是 SQLite 逻辑类型建议；实现时可按现有 storage / migration helper 调整，但不能改变项目隔离、不可变快照和状态语义。

### 10.1 领域对象字段矩阵

#### WorkSessionLink

| Field | Type | Description |
| --- | --- | --- |
| work_item_id | TEXT | WorkItem ID |
| session_ref_id | TEXT | SessionRef ID |
| role | TEXT | source / target / contributor / reviewer / observer |
| linked_by | TEXT | 创建关联的 Actor |
| linked_at | INTEGER | Unix timestamp |
| source | TEXT | explicit / handoff / importer |
| metadata_json | TEXT | 可选 Provider 元数据；不存原始 Transcript |

唯一约束：work_item_id + session_ref_id + role。

#### ContextPack

| Field | Type | Description |
| --- | --- | --- |
| id | TEXT PRIMARY KEY | 不透明 Pack ID |
| project | TEXT | 项目范围 |
| handoff_id | TEXT | 所属 Handoff |
| parent_pack_id | TEXT NULL | 上一版本 Pack |
| schema_version | TEXT | Pack schema 版本 |
| revision_json | TEXT | Code / Memory / Domain / Workspace 快照版本 |
| manifest_json | TEXT | Sections、来源、coverage 和 omission 清单 |
| content_json | TEXT | 有界的序列化 Pack 内容 |
| digest | TEXT | canonical JSON 的 BLAKE3 digest |
| byte_limit | INTEGER | 最大 UTF-8 bytes |
| used_bytes | INTEGER | 实际使用 bytes |
| freshness | TEXT | current / stale / partial / unavailable |
| created_at | INTEGER | 创建时间 |

Pack 内容创建后只读。刷新时插入新行，parent_pack_id 指向旧 Pack；禁止 UPDATE content_json 或 digest。

#### HandoffEvent

| Field | Type | Description |
| --- | --- | --- |
| id | INTEGER PRIMARY KEY | 事件内部 ID |
| project | TEXT | 项目范围 |
| handoff_id | TEXT | Handoff ID |
| sequence | INTEGER | Handoff 内单调递增序号 |
| event_type | TEXT | prepared / accepted / completed / rejected / cancelled / expired / refreshed / lease_renewed |
| actor | TEXT | 执行事件的 MCP Actor |
| occurred_at | INTEGER | Unix timestamp |
| payload_json | TEXT | 有界事件详情，不存秘密或原始 Transcript |
| payload_digest | TEXT | 事件载荷 digest |

唯一约束：handoff_id + sequence。事件只追加；事件载荷不能覆盖此前事件。

#### EvidenceRef

| Field | Type | Description |
| --- | --- | --- |
| kind | TEXT | memory / code_symbol / source_span / document / test / artifact / session |
| locator_json | TEXT | 类型化 locator；必须由对应 Provider 校验 |
| source_digest | TEXT | 来源内容或版本 digest |
| provenance | TEXT | observed / declared / approved / inferred / hypothesis / unknown |
| freshness | TEXT | current / stale / unavailable |
| relation | TEXT | supports / implements / enforces / tests / explains / derived_from |
| included | INTEGER | 是否进入 Pack 内容 |
| omission_reason | TEXT NULL | not_relevant / stale / unapproved / over_budget / provider_unavailable |

### 10.2 SQLite 逻辑 Schema

以下为逻辑 DDL 草图，供实现时对照，不要求逐字复制：

~~~sql
CREATE TABLE handoff_work_item (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  title TEXT NOT NULL,
  goal TEXT NOT NULL,
  acceptance_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL CHECK (status IN
    ('open','in_progress','blocked','completed','cancelled')),
  external_ref_json TEXT,
  created_by TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  version INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE handoff_session_ref (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  provider TEXT NOT NULL,
  native_session_id TEXT,
  imported_session_ref TEXT,
  agent_label TEXT NOT NULL,
  workspace_ref TEXT,
  capture_status TEXT NOT NULL,
  identity_confidence TEXT NOT NULL,
  started_at INTEGER,
  ended_at INTEGER,
  metadata_json TEXT NOT NULL DEFAULT '{}'
);

CREATE UNIQUE INDEX handoff_session_native_identity
ON handoff_session_ref(project, provider, native_session_id)
WHERE native_session_id IS NOT NULL;

CREATE TABLE handoff_work_session (
  work_item_id TEXT NOT NULL REFERENCES handoff_work_item(id),
  session_ref_id TEXT NOT NULL REFERENCES handoff_session_ref(id),
  role TEXT NOT NULL,
  linked_by TEXT NOT NULL,
  linked_at INTEGER NOT NULL,
  source TEXT NOT NULL,
  metadata_json TEXT NOT NULL DEFAULT '{}',
  PRIMARY KEY(work_item_id, session_ref_id, role)
);

CREATE TABLE handoff (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  work_item_id TEXT NOT NULL REFERENCES handoff_work_item(id),
  from_session_ref_id TEXT REFERENCES handoff_session_ref(id),
  from_agent TEXT NOT NULL,
  target_agent TEXT,
  target_role TEXT,
  target_session_ref_id TEXT REFERENCES handoff_session_ref(id),
  reason TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN
    ('prepared','accepted','completed','rejected','cancelled','expired')),
  context_pack_id TEXT,
  version INTEGER NOT NULL DEFAULT 1,
  idempotency_key TEXT,
  request_digest TEXT,
  accepted_by TEXT,
  created_at INTEGER NOT NULL,
  accepted_at INTEGER,
  completed_at INTEGER,
  lease_until INTEGER,
  result_json TEXT
);

CREATE UNIQUE INDEX handoff_idempotency
ON handoff(project, idempotency_key)
WHERE idempotency_key IS NOT NULL;

CREATE TABLE handoff_context_pack (
  id TEXT PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL REFERENCES handoff(id),
  parent_pack_id TEXT,
  schema_version TEXT NOT NULL,
  revision_json TEXT NOT NULL,
  manifest_json TEXT NOT NULL,
  content_json TEXT NOT NULL,
  digest TEXT NOT NULL,
  byte_limit INTEGER NOT NULL,
  used_bytes INTEGER NOT NULL,
  freshness TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE handoff_event (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL REFERENCES handoff(id),
  sequence INTEGER NOT NULL,
  event_type TEXT NOT NULL,
  actor TEXT NOT NULL,
  occurred_at INTEGER NOT NULL,
  payload_json TEXT NOT NULL DEFAULT '{}',
  payload_digest TEXT NOT NULL,
  UNIQUE(handoff_id, sequence)
);

CREATE TABLE handoff_evidence (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  handoff_id TEXT NOT NULL REFERENCES handoff(id),
  context_pack_id TEXT,
  role TEXT NOT NULL,
  section TEXT,
  kind TEXT NOT NULL,
  locator_json TEXT NOT NULL,
  source_digest TEXT,
  provenance TEXT NOT NULL,
  freshness TEXT NOT NULL,
  included INTEGER NOT NULL DEFAULT 0,
  omission_reason TEXT
);
~~~

实现注意：

- Handoff、ContextPack 和初始 HandoffEvent 必须在同一 SQLite transaction 中创建；先插入 Handoff，再插入 Pack，最后回填 context_pack_id 并写 prepared 事件。
- 所有查询除主键外都必须附加 project 条件；仅靠全局 ID 不足以授权读取。
- handoff_session_ref 的 native identity 唯一索引只对非空 native_session_id 生效；unknown Session 不可被合并。
- handoff_context_pack 的 parent_pack_id 只表达版本链；刷新不能修改旧行。
- handoff_evidence 只保存类型化引用和 digest，不复制完整源文档或 Transcript。
- SQLite foreign_keys 必须启用；关键状态更新使用事务和 version 条件更新。
- 以上表由 `memora-handoff` 拥有；`memora-runtime` 负责编排；`memora-storage` 不应变成 Handoff 业务 Schema 的所有者。

### 10.3 MCP 工具字段契约

| Tool | Required input | Optional input | Output contract |
| --- | --- | --- | --- |
| handoff.prepare | work_item.title、work_item.goal、reason | work_item.id、external_ref、acceptance_criteria、target、source_session、progress、decisions、workspace、context_request、idempotency_key | handoff_id、work_item_id、status、version、context_pack 摘要、warnings |
| handoff.get | handoff_id | 无 | Handoff、WorkItem 摘要、source / target SessionRef、Pack 摘要、最近事件 |
| handoff.accept | handoff_id、expected_version | target_session | accepted 状态、accepted_by、version、accepted_at |
| handoff.context | handoff_id | section、cursor、max_bytes | Pack digest、freshness、section content、next_cursor、truncated、warnings |
| handoff.complete | handoff_id、expected_version、outcome、result.summary | completed、remaining、blockers、evidence_refs、verification | completed Handoff、结果摘要、version、WorkItem 当前状态 |

统一约束：

- 所有字符串和数组都有最大长度；未知字段拒绝，而不是静默忽略。
- prepare 的 work_item.id 若存在，只能引用当前项目中已有 WorkItem；不能通过 prepare 隐式覆盖已有目标和验收条件。
- accept 的 Actor 取自服务端 --agent；target_session.provider 必须与当前 Actor 的 Agent 类型相容，无法识别时保留 unknown。
- context 的 cursor 由服务端签发并绑定 handoff_id + context_pack_id + section；跨 Pack 重用必须失败。
- complete 的 result.verification 不能仅由自由文本把 not_run 改成 passed；passed 必须关联真实执行记录。
- 写操作成功后都返回新的 version；重复幂等请求返回原 version 和原结果。

### 10.4 WorkItem 状态转换

~~~mermaid
stateDiagram-v2
    [*] --> open
    open --> in_progress
    open --> blocked
    open --> completed
    open --> cancelled
    in_progress --> blocked
    in_progress --> completed
    in_progress --> cancelled
    blocked --> in_progress
    blocked --> cancelled
    completed --> [*]
    cancelled --> [*]
~~~

completed / cancelled 为终态。重新打开需要独立、显式的 WorkItem 操作和审计事件，不由新的 Handoff 自动触发。

### 10.5 MCP Resource 与分页约定

P0 只使用 Tools。P1 如增加 Resources，URI 必须稳定且只读：

- memora://handoffs/{handoff_id}
- memora://handoffs/{handoff_id}/context/{context_pack_id}
- memora://work-items/{work_item_id}
- memora://sessions/{session_ref}/history

资源读取继续使用当前 MCP Server 的 project / actor 边界；Session History 必须按消息窗口分页，默认不公开完整 Transcript。cursor 需包含资源身份、section、快照 digest 和分页位置，不能是可猜测的文件路径或原始 SQL offset。
