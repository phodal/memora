# SpecMem 1.0 对 Memora / Oncery 的架构调整建议

## 结论

SpecMem 1.0 对 Memora 最有价值的部分是记忆适用性契约、证据约束写入和可复核评测。它不应被当成一套新的检索架构直接移植。

Memora 已经具备以下基础能力

| 能力 | 当前实现 |
| --- | --- |
| 代码锚点 | `memory_locus`，保存路径、稳定标识、符号名、函数体摘要、文件摘要和签名 |
| 工作树检查 | `crates/code/src/drift.rs` 在召回时读取实际工作树，支持文件缺失、符号移动、重命名、签名变化和函数体变化 |
| 适用性分类 | `current`、`uncertain`、`stale`、`unchecked` |
| 默认安全策略 | `stale` 代码记忆在默认召回和 Context Pack 中被扣留 |
| 生命周期 | `memory_lifecycle` 保存活跃度、漂移、冲突、降权和审核队列 |
| 中文检索 | `crates/context/src/retrieval.rs` 和 `crates/memory/src/domain.rs` 已有中文字符词项处理 |
| 提案晋升 | MCP 的 `memory.store`、`update`、`supersede` 先产生待审记录，审批仍由可信入口完成 |
| 测试与工作证据 | checkpoint validation 已保存命令、结果、目标路径和证据引用 |

下一步应补齐的是这些能力之间的统一契约。当前适用性、审核状态、证据强度和执行作用域仍分散在不同模块和输出中。

## 不应直接移植的部分

### 不迁移 SpecMem 0.2 的规范索引架构

Memora 已有 Tree-sitter 代码索引、调用关系、导入关系、Domain IR、SQLite FTS5、可选向量和 Context Pack。重新建立 SpecIR 或独立 specification index 会增加重复存储和边界冲突。

### 不把整文件 AST 变化作为唯一失效规则

SpecMem 1.0 当前实现对 Python 使用整模块 AST 指纹，解释简单但会把同一文件中无关函数的改动也判为失效。Memora 已经保存符号级 `body_hash`、`signature` 和稳定标识，更适合做分层检查。

### 不把 `current` 当成单一可信结论

无锚点记录没有代码证据可以检查。它可以继续参与历史召回，但输出必须显示为 `unchecked`，不能伪装成代码已核验。

## 目标架构

```text
Agent / CLI / MCP / ACP
            |
            v
      Context Contract
            |
   +--------+---------+
   |                  |
Memory Retrieval   Code Evidence
   |                  |
   +--------+---------+
            v
   Applicability Evaluator
            |
   review · evidence · scope
            |
            v
    Context Pack Delivery
```

核心原则是先得到候选，再由适用性评估器决定能否交付。检索分数不能绕过代码证据、审核状态和作用域检查。

## 需要新增的统一概念

### 记忆状态分层

保留现有 `State` 作为生命周期和审核状态。新增一个独立的确认状态，不要用 `active` 同时表示审核通过和事实已验证。

| 维度 | 建议值 | 含义 |
| --- | --- | --- |
| 生命周期 | `pending`、`active`、`superseded`、`rejected`、`revoked`、`expired` | 记录是否可以进入审核和召回 |
| 确认状态 | `unverified`、`observed`、`user_confirmed` | 记录结论是否被观察、测试或用户确认 |
| 适用性 | `current`、`uncertain`、`stale`、`unchecked` | 记录当前工作树证据是否仍匹配 |
| 作用域 | `project`、`role`、`task`、`run`、`worktree` | 记录知识归属和本次执行位置 |

建议把确认状态保存到新的 `memory_confirmation` 表，避免直接修改 `memory` 表造成旧数据库迁移风险。表中至少保存 `memory_id`、`state`、`source`、`checked_at`、`checker` 和 `evidence_json`。

### Evidence Contract

把目前分散的 `evidence`、`memory_locus` 和 checkpoint validation 统一成一个可序列化的证据集合。底层表可以继续保留，先统一 Rust 类型和 Context Pack 输出。

```text
EvidenceBundle
  memory_id
  project_identity
  worktree_identity
  observations[]
  code_anchors[]
  validation_runs[]
  derived_from[]
  checked_at
  checker_version
```

其中 `validation_runs` 至少包含测试或检查命令摘要、输入摘要、退出状态、目标路径、报告引用和执行环境摘要。原始报告可以留在 checkpoint 或外部 artifact 中，记忆只保存不可变引用和摘要。

### ApplicabilitySnapshot

每次召回都产生一个带依据的结果，而不是只返回字符串状态。

```text
ApplicabilitySnapshot
  status            current | uncertain | stale | unchecked
  reason
  checked_loci[]
  stale_loci[]
  unchecked_loci[]
  checked_at
  checker_version
  worktree_identity
```

`MemoryApplicability` 已经接近这个模型。建议继续扩展它并把快照放进 `MemoryAnchor`、`Explanation`、`ContextPack` 和 MCP 返回值，保证每个被交付的记忆都能解释为什么被选中。

## 分层漂移检查

在 `crates/code/src/drift.rs` 基础上采用三层策略。

### 第一层是符号自身

优先检查稳定标识、路径、名称、签名和 `body_hash`。这是默认强证据，适用于绑定到函数、类型或方法的决策。

### 第二层是直接依赖

新增 `memory_locus_dependency`，记录该结论依赖的导入符号、被调用符号、配置项或类型契约。依赖由现有 code graph 提取，并保存稳定标识和摘要。依赖发生变化时将适用性降为 `uncertain` 或 `stale`，由策略决定是否扣留。

### 第三层是文件或资源

没有可解析符号时继续使用 `file_digest`。文档、配置和脚本可以使用资源摘要。该层不应声称已经核验了某个函数。

建议的默认判定如下

| 检查结果 | 默认交付行为 |
| --- | --- |
| 所有强锚点和直接依赖匹配 | 交付，标记 `current` |
| 只有部分锚点可检查 | 可交付但显式标记 `uncertain` |
| 关键锚点或依赖变化 | 默认扣留，标记 `stale` |
| 没有锚点 | 可按历史知识交付，标记 `unchecked` |

## 证据晋升流程

```text
观察或 Agent 提案
        |
        v
    pending
        |
  evidence gate
   /          \\
失败或缺证据      满足条件
   |              |
 pending       review / trusted host
                  |
                  v
               active
                  |
           recall-time applicability
             /       |        \\
        current  uncertain   stale
```

### 写入阶段

`memory.store` 继续只创建 proposal。写入时同时接收可选的代码锚点和证据引用，统一经过 `populate_locus`，避免调用方自己计算摘要。

### 晋升阶段

新增一个可信入口操作，可以命名为 `memory.promote` 或作为 `review approve` 的严格模式。它检查以下内容

1. 提案包含至少一个可解释的观察、代码锚点或验证运行。
2. 代码锚点能在当前工作树解析，或者明确标记为 `unchecked`。
3. 验证运行成功时，运行前后的输入摘要与锚点摘要一致。
4. 冲突记录已经解决，或由审批者明确选择替代关系。

MCP 仍然只负责提案和查询。晋升、撤回、纠正和删除继续由 CLI、工作台或可信宿主完成。

### 验证证据复用

不要另造一套测试记录。把 `work_checkpoint_validation` 映射成 `validation_runs`，并在记忆与 checkpoint 之间保存关系。这样已有 checkpoint hook、导出和同步能力都能继续使用。

## Context Pack 契约调整

`MemoryAnchor` 当前有内容、段落、来源和漂移，但没有完整的审核和适用性元数据。建议增加以下字段。

```rust
pub review_state: String;
pub confirmation_state: String;
pub applicability: MemoryApplicability;
pub evidence_refs: Vec<String>;
pub delivery_reason: String;
```

预算压缩时，正文可以缩短，`applicability`、`review_state` 和 `evidence_refs` 必须保留。这样 Agent 即使只拿到短摘要，也知道这条建议的证据强度。

`GroundingBuckets` 建议增加记忆维度，或者改成带来源类型的 ID。当前 `verified_current` 主要服务 Domain IR，不能让调用方猜测某个 memory anchor 是否经过工作树检查。

## 作用域和跨 Agent

把知识归属和本次执行分开。

| 概念 | 建议含义 |
| --- | --- |
| knowledge namespace | 个人、项目、团队或角色共享的知识集合 |
| producer | Claude、Codex、人工、CI 等产生来源 |
| execution scope | 当前 task、run、session、worktree 和设备 |
| authority | 读取、提案、批准、撤回和同步权限 |

新增 `execution_scope` 表，并让 MCP 常驻进程、ACP 会话和 CLI 都能显式传入 `task_id` 或 `run_id`。CLI 应提供 `--task-id`，没有传入时可以从环境变量读取。独立 CLI 命令不能每次随机生成一个不可延续的 task 标识。

共享记忆只共享知识命名空间。适用性结论必须在当前 worktree 重新检查，不能从另一个 clone 或设备直接继承。

## 检索调整

保留现有 SQLite FTS5、词项、向量候选和重排路径。新增的重点是结果资格而不是新的召回通道。

### 查询候选阶段

- 保留当前中英文词项处理，增加纯中文、混合中英文和路径查询的固定回归样例。
- 为每个候选记录命中的词项、路径、符号和向量来源。
- 把无关查询返回空结果作为明确目标，不以“总有一条 active 记录”作为成功。

### 资格阶段

- 先过滤生命周期和权限。
- 再计算 applicability。
- 再根据确认状态和风险策略决定是否交付。
- 最后进行预算打包和稳定排序。

### 稳定性

排序键使用来源键、摘要和稳定 ID。写入顺序、随机 UUID 和向量不可用都不应改变同一输入的基本顺序。

## 模块落点

| 模块 | 调整 |
| --- | --- |
| `crates/memory` | 新增 Evidence Contract、确认状态、execution scope 的持久化和迁移 |
| `crates/code` | 扩展 drift 检查，增加依赖锚点和 checker version |
| `crates/context` | 将 applicability、确认状态和证据引用纳入 `MemoryAnchor` 与 `ContextPack` |
| `crates/runtime` | 统一 proposal 晋升、checkpoint validation 绑定和召回过滤 |
| `src/mcp` | 增加 task/run scope 字段，限制提案入口，暴露证据依据 |
| CLI | 增加 `--task-id`、严格审批或 promote 操作、适用性审计输出 |
| `eval` | 增加过期注入、有效误挡、无关拒绝和作用域连续性指标 |

## 分阶段实施

### P0 统一输出契约

先不改数据库语义。

1. 扩展 `MemoryAnchor` 和 `ContextPack`，返回审核状态、确认状态、适用性快照和证据引用。
2. 让 `memory.recall`、`knowledge.recall`、ACP 和工作台共用同一序列化结构。
3. 增加纯中文、工作树未提交变更、无锚点和 stale 扣留测试。

### P1 证据晋升

1. 新增 `memory_confirmation` 和 `memory_validation` 表。
2. 将 checkpoint validation 投影为 validation evidence。
3. 增加严格审批路径，缺少证据时只能保持 pending。
4. 记录 checker version、工作树身份和检查时间。

### P2 作用域连续性

1. 新增 `execution_scope`。
2. MCP、ACP 和 CLI 传递同一个 task/run 标识。
3. 增加任务重开、harness 切换和 worktree 切换的隔离测试。

### P3 依赖感知适用性

1. 从现有 code graph 生成直接依赖锚点。
2. 先采用 `uncertain` 降级，再根据评测结果决定哪些变化需要直接扣留。
3. 保留文件级 fallback，支持无法解析的语言和资源。

### P4 评测和默认策略

将以下指标加入 `eval`，并按记忆类型和语言分桶。

| 指标 | 目标 |
| --- | --- |
| stale injection rate | 过期代码建议进入最终上下文的比例 |
| valid recall rate | 仍适用记忆被成功交付的比例 |
| false stale block rate | 有效记忆被错误扣留的比例 |
| unrelated empty rate | 无关查询返回空结果的比例 |
| uncommitted drift detection | commit 不变但工作树变化时的识别率 |
| Chinese candidate recall | 纯中文和中英混合查询的候选召回率 |
| scope continuity | 跨 CLI、MCP、ACP 和 harness 的任务延续率 |
| resurrection safety | 撤回或遗忘后旧 bundle 重新导入的复活率 |
| ordering stability | 相同输入、不同 UUID 和写入顺序下的排序一致性 |

## 建议的第一批 issue

1. `ContextPack` 为每个 memory anchor 输出 `review_state`、`confirmation_state`、`applicability` 和 `evidence_refs`。
2. 把 `work_checkpoint_validation` 适配成统一的 `ValidationEvidence`，先只读投影，不改变 checkpoint 表。
3. 给 CLI 和 MCP 增加可延续的 `task_id`，并为独立命令补充跨进程测试。
4. 为 `memory_locus` 增加 checker version 和 worktree identity 的审计信息。
5. 增加 SpecMem 对照评测集，至少覆盖 stale filtering、valid retention、irrelevant empty 和中文检索。

## 风险和取舍

- 适用性检查越细，误挡风险越高。第一版应把依赖变化标成 `uncertain`，不要直接全部视为 `stale`。
- 没有锚点的项目决策无法自动证明代码一致性。保留 `unchecked` 是诚实的产品行为，不能用默认值掩盖证据缺失。
- 验证运行的原始输出可能含有秘密或巨大日志。记忆只保存摘要、摘要哈希和受控 artifact 引用。
- 跨设备同步只能同步知识和证据引用，不能同步当前 worktree 的适用性结论。
- SpecMem 的公开 beta 评测只有一次运行，不能直接作为 Memora 的收益承诺。应先建立本地对照集，再比较默认策略变化。
