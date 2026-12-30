# SpecMem 1.0 与 Memora / Oncery 架构调研

调研日期：2026-12-25

## 执行摘要

这次调研的直接结论是：Memora 已经有 SpecMem 1.0 所强调的核心原语。当前代码包含符号级代码锚点、工作树漂移检查、记忆适用性分类、过期记忆扣留、证据引用和待审提案。下一步的价值在于把这些原语组成一致的跨接口契约，并补齐“验证证据对应哪一版输入”和“任务作用域怎么延续”。

因此建议把工作重点放在三件事上。

1. 将审核状态、确认状态和当前适用性分别表达，并让所有 Context Pack 消费者看到相同信息。
2. 将测试结果绑定到确切的工作树输入和目标路径，再允许它成为长期可复用的验证记忆。
3. 将过期注入、有效记忆误挡和无关查询拒绝作为独立指标，避免只优化召回率。

不建议再建一套规范索引或另加一套代码漂移系统。Memora 已有的代码索引和 Domain IR 足以承载后续改造。

## 调研范围与证据等级

这份报告使用两类证据。

- 用户提供的 SpecMem 1.0 研究摘录，包含作者仓库源码核对、迁移文档、独立最小实验和公开评测复核摘要。
- 本地 Memora 当前工作树的 Rust 源码、schema、文档和测试。

没有在本地找到摘录提到的完整研究报告或验证 ZIP，也没有从公开网页成功取得 SpecMem 仓库的可核验源码页面。因此，SpecMem 侧的细节按用户提供的摘录引用，不把它扩展成未核验的外部事实。Memora 侧的判断来自本地代码。

## SpecMem 1.0 的架构内核

根据摘录，1.0 的关键对象是版本化记忆、代码证据及其召回时适用性，而不是旧版的 SpecIR 和规范覆盖率工具。它采用 SQLite 作为事实存储，FTS5 和词法检索为默认路径，向量是可选候选来源。召回时再按工作树证据过滤。

它把几个本应独立的判断拆开。

| 判断 | 回答的问题 |
| --- | --- |
| 相关性 | 记忆与当前任务是否有关 |
| 适用性 | 支撑记忆的代码证据是否还匹配当前工作树 |
| 正确性或确认状态 | 结论是否被测试、观察或用户确认 |
| 生命周期 | 记录是提案、已接受、被替代或撤回 |

摘录指出，SpecMem 的 Python 锚点当前按文件和整模块 AST 比较，而非宣传材料中容易被理解成的函数体级检查。它的测试记忆也要求成功记录时确实运行过测试，并确认运行前后相关输入未变化。

迁移原则方面，MCP 可以提出记忆，可信宿主负责批准和修改。Agent、项目、任务和工作树身份各自独立。公开评测方面，编码任务有单次运行和 beta 结果限制，检索数据有简单 FTS 基线胜出的结果，而且无关查询拒答是明显的评测缺项。

## Memora 现状核对

### 1. 记忆状态已部分分层

`crates/memory/src/domain.rs` 中的 `State` 表达 `pending`、`active`、`superseded`、`rejected`、`revoked`、`stale` 和 `expired`。这套状态已经承载审批和生命周期。

代码适用性另由 `crates/memory/src/applicability.rs` 表达为 `current`、`uncertain`、`stale` 和 `unchecked`。这正好避免把已批准误写成代码已核验。

缺少的是单独的确认状态，例如 `unverified`、`observed`、`user_confirmed`。当前 `Memory` 结构没有该字段。证据来源和角色有保存在 `evidence`，但并不等价于确认结论的强度。

### 2. Memora 的代码锚点比 SpecMem 摘录描述的检查粒度更细

`crates/memory/src/locus.rs` 和 `schema_core.sql` 保存路径、stable ID、符号名、body hash、文件摘要和签名。`crates/code/src/drift.rs` 会检查实际工作树，并通过 CodeIndex 查找符号移动、重命名和变化。

这比整模块 AST 能少挡住同文件无关函数变化。不过，函数体 hash 匹配仍不证明其外部依赖保持不变。函数引用的全局配置、类型语义、被调函数或导入契约变化时，现有单 locus 检查可能仍然过于乐观。

### 3. 召回已有默认 stale gate，但不同入口的返回信息不完全统一

`crates/runtime/src/applicability.rs` 计算适用性，并在 workbench 和 Context Pack 路径扣留 stale ID。`crates/context/src/context.rs` 支持 withheld 结果。`crates/context/src/pack.rs` 的 `MemoryAnchor` 有内容、段落、来源和 drift 字段。

但三个边界存在不一致风险。

- `memory.recall` 的普通 Context 结果和 `knowledge.recall` 的 Pack 返回字段不相同。
- `runtime/src/context_pack.rs::recall_memory` 把被选中的 memory evidence freshness 填成字面值 `current`。这个值是 memory 被批准且进入召回的结果标签，不是 `MemoryApplicability::Current` 的逐 locus 核验结果。接口读者容易把两者混成一件事。
- Context Pack 的 `MemoryAnchor` 没有直接携带 review state、确认状态和完整 applicability snapshot。

这是本轮在 Memora 中最值得优先处理的具体问题。建议审查并更名或重定义 handoff `EvidenceRef.freshness` 的 memory 分支，不能让它把“已批准并入包”表达成“工作树证据已核验”。

### 4. checkpoint validation 已提供写入晋升的原料，但没有完整输入绑定

`crates/handoff/src/checkpoint_schema.sql` 有 validation kind、command、check identity、status 和 target paths。`CheckpointValidation` 还包含 evidence reference。`crates/runtime/src/distill.rs` 会从 checkpoint 和会话生成 pending memory，并绑定 loci 和来源。

现有数据能回答跑了什么命令、结果如何以及目标路径是什么。仍需核实 validation 记录是否保存了执行前后工作树快照，或能通过 immutable source revision、文件摘要和报告引用复原同一输入。当前 checkpoint validation schema 中未见通用的 `input_digest`、`environment_digest` 或明确的报告哈希字段。因此，目前不宜把“状态为 passed”直接视为可移植的验证事实。

### 5. 中文处理不是从零开始

`crates/context/src/retrieval.rs::terms_from_chars` 将汉字相邻字符对纳入词项。`crates/memory/src/domain.rs` 的 FTS 构造也显式拆分汉字。测试 `cross_language_candidates_survive_literal_matches` 覆盖中英混合候选保留。

这些证据表明基础中文候选机制已有实现，但不代表所有记忆查询都通过了无锚点、纯中文场景。应单独建立记忆召回评测，别把 code retrieval 的中文表现当成 memory retrieval 的保证。

### 6. MCP 提案与可信审批边界已有实现

`src/mcp/handlers_memory.rs` 的 `memory.store`、`memory.update` 和 `memory.supersede` 都走 proposal。批准走 review 路径。这个边界和 SpecMem 的提案与审批分离方向相符，继续复用即可。

### 7. 任务 scope 是已存在但未必统一的问题

Memora 有 work item、handoff、session、worktree 和 project 概念。但它们分别服务协作和证据交接，不能自动视作统一的可延续 memory task ID。当前 `ContextRequest` 是查询输入，并没有通用 task ID 字段。

建议先区分两种需求，不要因为 SpecMem CLI 的行为直接增加 task scope 到所有记忆查询。

- 长期项目记忆跨任务召回，通常不应该限定为单一 task。
- task scoped 临时发现、未确认事实和执行中缓存需要跨 CLI 进程延续，并在 task 结束后退出普通召回。

前者是 Memory namespace。后者是 Execution scope。两者应分别建模。

## 面向 Memora 的目标契约

每个被交付的 MemoryAnchor 至少应有以下信息。

```text
memory_id
review_state
confirmation_state
applicability.status
applicability.reason
applicability.checked_loci[]
applicability.unchecked_loci[]
evidence_refs[]
delivery_reason
```

`review_state` 说明审核流程。`confirmation_state` 说明知识如何确认。`applicability` 是针对当前工作树在召回时计算的短期判定。三者需要各自独立。

适用性结果还需要绑定检查上下文。

```text
worktree_identity
base_revision
checked_at
checker_version
anchor_digest
dependency_digest
```

跨 worktree 或设备同步时，知识记录和证据引用可以共享。适用性快照需要在目标 worktree 重新检查。

## 推荐的架构边界

```text
Proposal / imported evidence
            |
            v
      Evidence bundle
            |
      trusted promotion
            |
  review + confirmation state
            |
            v
Memory retrieval candidates
            |
Code locus + dependency check
            |
 permission and scope filter
            |
            v
 Context Pack with applicability
```

检索负责候选生成和排序。资格层负责生命周期、权限、scope 和 applicability。证据层负责能否解释结论来自哪里。Context Pack 负责完整序列化这些决定。模型重排不能推翻资格层的扣留结果。

## 分阶段改造建议

### P0 修正 delivery freshness 语义

1. 审查 `crates/runtime/src/context_pack.rs::recall_memory` 的 `freshness: "current"`。
2. 将“已审核可交付”和“代码锚点经本工作树核验”分别序列化。
3. 让 Context Pack memory anchor 携带完整 applicability snapshot。
4. 为 stale、uncertain、unchecked、current 四种输入各建接口测试。

这批变更不需要数据库迁移，风险和依赖最低。

### P1 统一证据类型并复用 checkpoint

新增 Rust 领域类型，先不复制数据表。

```rust
struct ValidationEvidence {
    command_summary: String,
    check_identity: Option<String>,
    status: ValidationStatus,
    target_paths: Vec<String>,
    input_digest: Option<String>,
    report_ref: Option<String>,
    environment_digest: Option<String>,
}
```

现有 checkpoint row 映射到该类型。若缺少输入摘要，保留为 observed evidence，不升级成强验证证据。后续再通过 schema migration 加字段。

### P2 确认状态和 promotion gate

新增独立确认状态，并记录状态变更审计。建议让普通 `review approve` 继续表示人为接受一条规则。严格 promotion gate 作为可选入口，供 AIWO 或自动知识治理使用。

不建议把“必须有代码锚点”设为所有记忆批准的通用条件。用户偏好、团队流程和领域知识可能没有代码锚点。应按记忆种类定义证据要求。

### P3 依赖变化先降为 uncertain

从已解析的 call/import graph 生成有限的一跳依赖证据。目标函数自身 hash 变化时维持 stale。依赖变化时第一版标成 uncertain，再通过独立评测决定是否对特定记忆种类扣留。

### P4 再决定 task scope 存储

明确 memory namespace 和 execution scope 的关系后，再添加 schema 和 CLI/MCP 字段。task scope 记忆可通过 expiry 或显式 task closure 清理，但撤回、拒绝和删除 tombstone 必须能阻止旧 bundle 重导入复活。

## 评测设计

建立小而严格的固定集。每个案例包含 query、预期记忆、代码快照、工作树改动、最终 Context Pack 和判断原因。

| 组别 | 变化或查询 | 核心指标 |
| --- | --- | --- |
| 真正过期 | 目标函数实现、签名或文件删除 | stale injection rate |
| 仍然有效 | 注释、空白或同文件无关函数变化 | false stale block rate |
| 依赖变化 | 被调用函数、导入契约或配置变化 | dependency detection precision/recall |
| 未提交变化 | commit 不变但工作树编辑 | working tree drift detection |
| 无代码锚点 | 项目流程、偏好和长期决策 | unchecked labeling correctness |
| 无关问题 | 与所有记忆无关的任务 | empty result rate、false positive rate |
| 中文查询 | 纯中文和中英混合 | candidate recall、MRR、空结果率 |
| scope 切换 | CLI 重开、MCP、ACP、worktree、harness 切换 | continuity and isolation |
| 撤回再导入 | 旧 bundle replay | resurrection rate |
| 确定性 | 改变 UUID 和写入顺序 | ordered output equality |

每个配置至少重复多次，并分别报告候选召回和最终上下文交付。纯词法、向量和重排模式分开记录，避免把检索改善和资格过滤改善混在一个总分里。

## 对 Memora、Oncery 和 AIWO 的分工建议

### Memora

负责项目知识事实存储、代码锚点、工作树适用性和 Context Pack。P0 先解决交付契约及 freshness 标签歧义。

### Oncery

负责跨 harness 的知识 namespace、producer、execution scope 和权限映射。将 MCP/ACP/CLI 等入口的身份来源规范化，但不复制 Memora 的代码漂移算法。

### AI Workforce

负责 Agent 产生候选、测试或 QA 任务执行、报告收集和晋升提案。成功测试要附输入摘要和执行报告引用。批准权按 workspace policy 交给人或受约束的可信宿主。

## 首批可拆任务

| 优先级 | 任务 | 验收条件 |
| --- | --- | --- |
| P0 | 消除 memory `EvidenceRef.freshness=current` 的歧义 | 无锚点 memory 不显示代码已核验；Context Pack 能解释每条 memory 的状态 |
| P0 | MemoryAnchor 输出 review、confirmation、applicability | memory.recall 和 knowledge.recall 语义一致 |
| P1 | checkpoint validation 映射统一 ValidationEvidence | passed 记录包含输入版本或明确标为未绑定输入 |
| P1 | 按记忆类别定义 promotion policy | 不强制所有类型都有代码锚点，缺证据时保持对应低确认状态 |
| P2 | 设计 execution scope | 任务作用域跨 CLI 进程可续接，跨项目/worktree 隔离明确 |
| P3 | dependency-aware applicability | 自身变化与依赖变化区分，依赖变化不会误报 fully current |
| P4 | 专项 eval | 过期过滤、有效保留、无关拒绝和中文检索分别报告 |

## 最终判断

SpecMem 1.0 对 Memora 的价值是校准架构边界和检查流程。它提醒我们：审核批准、证据被观察、代码仍匹配不是一回事；测试通过也必须绑定输入；高相关性不代表高适用性。

Memora 已经拥有核心代码检查机制。最优先的工作是统一下游交付语义，尤其是 review state、confirmation state、applicability 和 `EvidenceRef.freshness`。在这个契约稳定后，再做测试证据绑定和依赖级失效判断。Oncery 应处理跨 harness 的身份和 scope，AIWO 应提供候选与验证运行证据，三者共用同一 Evidence Contract。

## 本轮实现与验收边界

本轮工作树已将这些状态接入工作台 memory pack 和 handoff evidence。`MemoryAnchor.review_state` 表示审核生命周期，`confirmation_state` 明确为 `unverified`，`applicability` 则来自当前工作树的 locus 检查。无代码锚点返回 `unchecked`，不因已批准而推断代码当前有效。memory 支持证据的 `EvidenceFreshness` 返回 `unavailable`，因为批准和召回没有验证原始证据当前仍可访问；代码、文件及知识证据继续按各自检查结果标记。

旧 Context Pack 缺少新增字段时，审核状态按其 active-only 的 memory anchor 契约回填为 `active`，确认状态回填 `unverified`，适用性回填 `unchecked`。旧 handoff evidence 缺少 freshness 时回填 `unavailable`，未知未来枚举值也降为 `unavailable`。这保留 JSON 可读性，但旧 anchor 的兼容适用性占位 ID 为 0，不应当作重新计算过的逐 memory 结果。

`ConfirmationState` 当前只是交付类型，数据库没有持久确认字段或用户确认工作流。所有当前 memory pack 固定输出 `unverified`，不会从 review approval 推导成 `observed` 或 `user_confirmed`。持久确认及其审计仍是后续工作。

验证已覆盖 Context 与 handoff 的定向序列化测试、workbench 的 current/stale/unanchored 路径以及完整 `cargo test --workspace --locked`。`eval/evidence/report.py` 与 `eval/graph/report.py` 可在本地离线复算已冻结结果。它们是既有公开快照的检索评测，不是本次改动的前后对照，也不验证跨文件召回的新提升。未调用 Auggie、模型服务或 oMLX。

SDK 现有实现包括工作树索引、会话内 `ContextSource` 快照、generation 校验和有授权条件的外部来源缓存。`openDirect`、通用 `DirectWriter`、独立持久化版本发布与同步 runner 仍只在 SDK/API 提案中，当前源码没有这些契约。本轮没有增加持久 Direct Index 原型，避免另起数据模型而让其与提案 API、权限边界及已有 SDK 句柄语义不一致。现有 `npm test` 只验证已交付的 SDK 与 connector 契约，不能证明 Direct Index 已实现。
