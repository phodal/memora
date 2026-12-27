# 代码导航、项目知识和跨会话记忆的实现路线

## 结论先行

Memora 当前的主要问题不是宿主重复调用 `Read`。宿主本来就应该独立核验源码。Memora 应该优化的是证据选择和证据标注，让宿主更快知道：

- 哪个符号或文件最可能相关
- 这个关系是已解析事实还是词法候选
- 这条项目规则来自哪里、是否仍适用
- 上一次工作做到哪一步、哪些结论只适用于旧版本

因此三项能力应共用项目、版本、路径和符号身份，但保留三套生命周期。

```text
代码导航       当前快照中的符号、出现位置、关系和局部代码证据
项目知识       Git 文档、ADR、测试和实现之间的可追溯事实
跨会话记忆     WorkItem、检查点、历史观察、验证结果和未完成事项
```

不要把三者合并成一个大摘要，也不要把历史会话文本直接当成当前项目事实。

## 相关项目的可复用机制

| 项目 | 解决的问题 | 对 Memora 的可复用点 |
| --- | --- | --- |
| [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) | 多语言增量语法树 | 继续作为语言适配层。解析结果按文件内容摘要缓存，编辑后只重算受影响文件 |
| [SCIP](https://github.com/scip-code/scip/blob/main/scip.proto) | 跨文件符号身份、定义、引用和包版本 | 将 `stable_id`、定义位置、出现位置和解析关系分开保存。关系必须带快照和置信度 |
| [Sourcegraph Code Navigation](https://sourcegraph.com/docs/code-navigation) | 精确导航和搜索回退 | 精确索引与词法搜索并存。精确索引缺失时返回候选，不能把空结果解释成“没有引用” |
| [Aider Repository Map](https://aider.chat/docs/repomap.html) | 在有限预算内给模型一个仓库骨架 | 用依赖图做预算化的符号地图。只有没有明确入口时才生成局部仓库地图，不能默认发全仓库摘要 |
| [Serena](https://github.com/oraios/serena) | 面向 Agent 的符号级查找和引用 | 优先提供符号、重载消歧、引用和局部范围。正文按需展开 |
| [Continue Context Providers](https://docs.continue.dev/customize/deep-dives/custom-providers) | 将文件、代码、Git diff、树和外部 MCP 作为不同上下文入口 | Memora 的工具应按证据类型分入口，返回可以继续展开的 handle，而不是一个不可解释的混合文本块 |
| [MADR](https://adr.github.io/madr/) 与 [ADRKit](https://github.com/mbeacom/adrkit) | 决策正文、理由和生命周期 | Git 文档仍是权威来源，SQLite 只保存派生索引。状态、决策段、替代范围和来源位置必须同时返回 |
| [Graphiti](https://github.com/getzep/graphiti) | 带来源和有效区间的时间知识图 | 对决策、实现和会话事实保存 `valid_from`、`valid_until`、来源事件和适用范围 |
| [LangGraph Persistence](https://docs.langchain.com/oss/python/langgraph/persistence) | 当前线程恢复和跨线程长期记忆 | 检查点保存当前工作状态，长期记忆保存跨会话事实。两者不能混成一个会话摘要 |
| [Beads](https://gascity.com/beads/) | 任务、依赖、阻塞和下一项可执行工作 | WorkItem 保留任务图和阻塞关系。恢复时先返回未完成任务和阻塞，再展开历史证据 |
| [Letta](https://docs.letta.com/v1-sdk/memory/archival-memory) | 固定在上下文中的核心记忆和按需检索的归档记忆 | 只把极少量稳定项目约束放到首屏，其余内容使用可检索归档。不要把所有会话都固定到上下文 |
| [Mem0](https://docs.mem0.ai/core-concepts/how-it-works) | 从会话中提取事实、去重、检索和更新 | 可借鉴“提取候选 → 去重 → 显式更新/撤销 → 检索”的流程，但项目规则仍要经过本地审核 |

## 统一数据模型

### 1. 项目快照

所有结果都必须绑定：

```text
ProjectSnapshot {
  project_id
  workspace_path
  head_commit
  worktree_digest
  index_revision
  captured_at
}
```

同一个文件名、同一个符号名在不同提交或工作树状态下不是同一证据。`memora-code` 已有文件摘要、稳定符号 ID 和 revision 视图，应把快照字段提升为所有跨域结果的共同字段。

### 2. 证据卡片

三种能力最终都交付相同形状的证据卡片：

```text
EvidenceCard {
  claim                  // 可以被回答的短主张
  source_kind            // code | doc | decision | test | session | checkpoint
  source_id
  project_snapshot
  locator                // path + line/range, symbol_id, section, or event id
  lifecycle              // current | historical | pending | amended | unknown
  grounding              // observed | declared | approved | inferred
  confidence
  freshness
  verification_required
}
```

`claim` 只能由 `locator` 支撑。没有可定位来源的摘要不能进入“当前事实”区。`verification_required=true` 时，结果必须明确提示宿主核验，不能用“已找到”代替“已证实”。

## 能力一：代码导航

### 当前实现应保留的部分

- Tree-sitter 多语言解析和增量刷新
- `code_symbol`、`code_call`、`code_rel`、`stable_id`
- `code.task`、`code.read`、`code.neighbors`、`code.impact`
- 工作树和 Git revision 分开查询
- 预算化 `Navigation` 和可继续读取的 handle

### 建议的查询流程

```text
1. 识别查询意图
   definition | references | callers | callees | implementation | tests | impact
2. 解析锚点
   stable_id > qualified name + file > name + language > lexical text
3. 生成候选
   精确关系、测试关系、导入关系、词法命中分别保留
4. 排序
   身份匹配、关系方向、任务意图、快照一致性、测试相关性
5. 预算打包
   第一屏只发路径、符号、范围、关系、解析状态和少量签名
6. 展开
   宿主用 handle 请求选定范围。Memora 返回原始快照和 digest，供宿主核验
```

### 需要补的关键能力

1. **测试是独立的关系族。** `TESTS`、测试声明、调用关系和断言位置分别计分。不能因为测试调用了生产函数，就把所有测试都当作等价候选。
2. **已解析边和词法候选分栏。** `resolved_call`、`candidate_call`、`same_name` 不能用同一个字段表达。
3. **跨版本位置转换要保守。** 文件移动、编辑和分支分歧时保留旧位置，并标记新的位置需要复验。无法证明身份时返回不确定性。
4. **仓库地图只做冷启动。** 有明确符号或文件时直接走索引。没有明确入口时才使用 Aider 风格的预算化地图。
5. **工具输出默认是结构，而不是源码。** 目标是让模型选对下一步证据，不是把模型上下文变成第二份编辑器缓冲区。

### 对应 Memora 的最小改动

- 扩展 `Hit`、`Entry` 和 `CodeAnchor`，加入 `relation_kind`、`resolution`、`snapshot` 和 `verification_required`
- 为测试关系添加单独的候选来源和排序分
- 在 `code.task` 返回中固定 `resolved`、`candidate`、`omitted` 三个区段
- 保持 `code.read` 作为源码核验入口，不改变宿主原生读取能力

### 已落地的一项改进

测试查询现在除了检索测试正文，还会沿当前索引中已解析的
`test -> production` 调用边生成候选。只有 `code_call.target` 已解析、目标符号
属于当前项目且测试文件仍可见时才使用这条路径。未解析的同名调用不会升级为关系。

这解决了“测试符号已入库，但自然语言检索排名过低”的通用问题。`memora-code`
的 302 个单元测试和集成测试全部通过。独立的五仓库导航 holdout 中，2 KiB
location 模式的 Top-3 从历史 11/15 提升到 15/15，五个测试映射目标全部进入
Top-3。该结果只证明候选和位置选择改善，仍不等同于 Agent 最终任务成功率。

## 能力二：项目知识

### 当前实现应保留的部分

- Git 文档作为来源，SQLite 作为索引
- Domain IR、knowledge relation 和 evidence
- ADR 状态、替代关系、审核状态和当前性检查
- `knowledge.recall` 的预算和 grounding
- 代码符号、测试、决策之间的跨域图

### 建议的数据流

```text
Git 文档 / ADR / RFC / 测试 / 实现
        ↓
结构化解析：标题、状态、决定、理由、范围、替代声明
        ↓
事实和关系：declared / approved / implemented / tested / superseded
        ↓
当前性检查：快照、文件摘要、符号位点、生命周期
        ↓
任务检索：先固定候选，再按覆盖和预算交付
        ↓
证据卡片：决定 + 状态 + 原文位置 + 适用性 + 历史入口
```

### 关键规则

1. `accepted` 只表示文档审批状态，不能直接证明代码已经实施。
2. `implemented` 可以作为实施证据，不能自动升级为架构批准。
3. `amended` 或 `superseded` 的文档默认不能作为当前事实。
4. 部分替代只有在替代条款和保留条款都能定位时才细粒度处理。范围无法定位时，旧文档进入历史，适用性标为未知。
5. 当前决定、状态行和受影响条款的位置必须一起返回。只返回文档路径会把核验工作重新推给宿主。
6. 发现候选数和最终交付数分开计量。不能用“索引里存在”替代“任务拿到了正确证据”。

### 对应 Memora 的最小改动

- 让 `knowledge_node` 和 `knowledge_relation` 保存 section/line locator，而不只保存文件路径
- 给替代关系增加 `affected_scope`，支持条款、章节、符号和路径四种范围
- 将 `Amended`、`Implemented`、`Accepted` 显式区分为 lifecycle 和 grounding 两个字段
- `knowledge.recall` 固定输出 `current`、`historical`、`pending`、`gaps` 四个区段
- 对同一文档中“仍有效”和“已失效”的条款建立独立节点，避免整份文档只能全收或全拒

## 能力三：跨会话记忆

### 三层记忆

```text
Thread state      当前会话的临时上下文、工具游标、未完成调用
WorkItem state    任务目标、约束、待办、阻塞、已完成和验收条件
Project memory    已审核决策、长期约束、稳定项目知识
```

`Thread state` 可以被压缩或丢弃。`WorkItem state` 需要跨会话恢复。`Project memory` 需要版本、审核和撤销生命周期。

### 会话结束时保存什么

只自动保存可验证的结构化事件：

- 目标和约束
- 修改过的文件、符号和提交
- 测试命令、版本和结果
- 失败尝试及其原因
- 未完成事项和阻塞项
- 需要下一次会话复验的证据
- 产生这些记录的 session、checkpoint 和 workspace snapshot

模型摘要可以作为候选，但不能直接变成 approved memory。Mem0 的“提取和去重”思路适合候选生成，审核和撤销仍应走 Memora 的本地流程。

### 恢复时的第一屏

```text
当前任务
- WorkItem、目标、验收条件、阻塞

当前工作区
- head commit、dirty files、受影响符号、与上次快照的差异

历史事实
- 上次做过什么、失败过什么、测试证据来自哪个版本

需要复验
- 哪些旧结论已因源码或决策变化失效
- 哪些结论只有历史来源，没有当前证据

按需展开
- session transcript、原始命令输出、完整 Context Pack
```

历史事实和当前工作区必须分开显示。把新路径覆盖旧路径、把旧验证结果当成当前结果，都是跨会话记忆的核心错误。

### 对应 Memora 的最小改动

- 复用 `WorkItem`、`session_handoff`、`checkpoint` 和 `handoff_context_pack`
- 给每个验证结果绑定 `head_commit`、工作树摘要和证据 locator
- `resume` 默认先做工作树 freshness 检查，再渲染历史摘要
- 将 `historical_observation`、`current_verification`、`pending_step` 作为不同字段
- 增加 `work_item.next_ready` 查询，沿用 Beads 的阻塞依赖思路
- 只把少量稳定约束放到首屏，完整会话通过 ID 分页读取

## 统一检索和预算算法

不要把所有结果混成一个 embedding 排名。建议采用四阶段：

```text
candidate generation
  code / knowledge / memory 各自生成带来源的候选

applicability filter
  project、snapshot、lifecycle、review、scope、sensitivity

intent-aware rank
  identity > relation > currentness > task fit > lexical/semantic score

coverage-aware packing
  在预算内覆盖 required facets，保留缺口和不确定性
```

一个候选的排序分可以表示为：

```text
score = identity + relation + currentness + task_fit + evidence_quality
        - stale_penalty - ambiguity_penalty - duplicate_penalty
```

这不是让模型读取更少，而是让每个传入上下文的字节承担更高证据价值。字节压缩必须在质量持平之后才计入收益。

## 实现优先级

### P0：证据契约，不改工具面

- 统一 `ProjectSnapshot` 和 `EvidenceCard`
- 所有结果带来源、版本、范围和生命周期
- 将当前事实、历史事实和候选结果分栏
- 增加缺口和需核验标记
- 先在离线回放和现有 Rust 测试中验证

### P1：代码导航质量

- 测试关系单独建模
- 精确边和词法候选分开排序
- 稳定符号 ID、路径和 revision 共同消歧
- 冷启动时才使用预算化 repository map
- 验收 Top-3、候选覆盖、宿主核验和最终引用，分开统计

### P2：项目知识适用性

- ADR 条款级节点和定位
- 部分替代的 affected scope
- `accepted`、`implemented`、`amended` 分开
- 当前决定优先，历史决定按需展开
- 验收当前来源召回、失效知识误用率和原文引用准确率

### P3：跨会话恢复

- 会话结束自动写结构化 checkpoint
- WorkItem 保存任务图、阻塞和验收条件
- resume 先检查工作区变化，再显示历史和复验项
- 会话正文按时间线分页，不默认塞入首屏
- 验收历史恢复、当前状态恢复、未来信息泄漏和失效结论误用

### P4：端到端 Agent 配对

- 至少五个独立仓库和三种语言
- 同一任务、同一快照、同一模型和权限
- Memora 组和基线组都允许宿主正常使用 Read
- 统计任务成功率、证据正确率、工具字节、模型输入 token、成本、延迟和 stale misuse
- 只有在质量不下降时才报告效率收益

## 不建议现在做的事情

- 不要继续以“减少宿主 Read 次数”作为主要优化目标
- 不要把所有会话压成一个自动批准的长期摘要
- 不要用 embedding 相似度覆盖版本、审核和适用性
- 不要先做新的向量数据库或外部图数据库。当前 SQLite、FTS5、Tree-sitter、Domain IR 和 handoff 已足够承载下一轮验证
- 不要用单任务的 context ratio 或字节估算宣称 token 节省
- 不要为了命中已知评测题添加关键词、文件名或答案规则

## 当前建议的下一步

1. 先实现 P0 的证据契约和分栏输出。
2. 用现有五仓库验证集检查没有把 `Implemented` 错当成 `Approved`，也没有把历史条款交付为当前事实。
3. 构造独立的测试导航集，优先解决测试候选遗漏和精确边/词法候选混排。
4. 构造新的两会话时间线，验证历史观察和当前复验项不会互相覆盖。
5. 通过小规模质量门槛后，再做 100 个会话的 paired Agent 实验。100 个历史会话本身只能提供基线分布，不能证明 Memora 的端到端收益。
