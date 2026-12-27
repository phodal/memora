# Memora 项目智能路线图

这份路线图把代码导航、项目知识和跨会话记忆看成三个生命周期不同的系统。它延续
`analysis/related-projects-implementation.md` 的调研，并结合当前代码和评测结果给出实现顺序。

## 外部项目形成的共同模式

| 项目 | 可复用机制 | Memora 应采用的边界 |
| --- | --- | --- |
| [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) | 增量语法树和容错解析 | 作为语言适配层，按文件摘要和解析版本复用结构结果 |
| [SCIP](https://scip-code.org/) | 稳定符号身份、定义和引用 | 把符号身份、出现位置、解析关系和快照分开存储 |
| [Sourcegraph Code Navigation](https://sourcegraph.com/docs/code-navigation) | 精确索引优先，搜索或语法结果回退 | `resolved`、`candidate`、`unavailable` 分栏，空结果不能表示没有引用 |
| [Aider Repository Map](https://aider.chat/docs/repomap.html) | 依赖图排序后的预算化符号地图 | 只有冷启动或没有明确入口时生成仓库地图 |
| [Serena](https://github.com/oraios/serena) | 符号级查询、引用和局部展开 | 让 Agent 先选符号和范围，再用 `code.read` 验证正文 |
| [Continue Context Providers](https://docs.continue.dev/customize/deep-dives/custom-providers) | 文件、代码、Git diff、树和 MCP 入口分离 | 让工具按证据类型分路由，不返回无法解释的混合摘要 |
| [MADR](https://github.com/adr/madr) | 决策、理由、状态和确认章节 | 文档状态与代码实施证据分开保存，并返回章节定位 |
| [Graphiti](https://github.com/getzep/graphiti) | 来源事件和事实有效区间 | 给项目事实保存来源、适用范围、`valid_from` 和 `valid_until` |
| [LangGraph Persistence](https://langchain-ai.github.io/langgraph/concepts/persistence/) | thread checkpoint 与跨 thread store 分离 | Thread state、WorkItem state、Project memory 分层 |
| [Beads](https://github.com/gastownhall/beads) | 任务依赖和可执行任务发现 | 恢复时先给未完成任务、阻塞关系和下一项可执行工作 |
| [Letta Archival Memory](https://docs.letta.com/v1-sdk/memory/archival-memory) | 少量常驻记忆加按需归档 | 首屏只放稳定约束，其余记忆通过查询展开 |
| [Mem0](https://github.com/mem0ai/mem0) | 候选事实的提取、更新、撤销 | 只借鉴候选生成，项目规则仍要经过本地来源和审核门槛 |

## 统一交付对象

三类查询最终都应该交付可定位的证据卡片，而不是大段摘要。

```text
EvidenceCard {
  claim
  source_kind       // code | doc | decision | test | session | checkpoint
  source_id
  project_snapshot  // project, head, worktree digest, index revision
  locator           // path + line/range, symbol id, section, or event id
  lifecycle         // current | historical | pending | amended | unknown
  grounding         // observed | declared | approved | inferred
  confidence
  freshness
  verification_required
}
```

没有 `locator` 的摘要不能进入当前事实区。`verification_required=true` 的结果必须要求宿主
核验，不能把检索命中写成已证实事实。

## 三条实现流水线

### 1. 代码导航

查询流程应固定为：

1. 识别意图，例如 definition、references、callers、implementation、tests 或 impact。
2. 按 `stable_id > qualified name + file > name + language > lexical text` 解析锚点。
3. 分别生成已解析关系、测试关系、导入关系和词法候选。
4. 按身份、关系方向、快照一致性、任务意图和测试相关性排序。
5. 首屏只返回路径、符号、行范围、关系类型、解析状态和必要签名。
6. 通过 handle 展开选中的源码范围，返回快照和 digest 供宿主核验。

当前代码已经有 Tree-sitter、多语言符号图、稳定 ID、快照校验、`code.task`、`code.read`、
`code.neighbors`、`code.impact` 和 `locations_only`。测试查询也已沿已解析的
`test -> production` 调用边生成候选。下一步应继续做两件事：

- 在响应协议里显式区分 `resolved`、`candidate` 和 `omitted`，避免把词法候选伪装成关系。
- 把测试入口、测试调用点、断言位置和被测实现作为独立关系族评分，避免同一 API 的所有测试混成一个候选。

版本化 `code.task` 响应现在还会在每个 provider 的 coverage 中返回 `lifecycle`、`grounding`
和 `verification_required`。这一步先把核验责任显式化，候选级别的 resolved/candidate 区分仍需继续补齐。

代码导航的主指标应是目标位置、关系正确性、验证后任务成功率和响应字节。宿主是否再次读取源码
不是服务端可以单独控制的质量指标。

### 2. 项目知识

数据流应为：

```text
Git 文档 / ADR / RFC / 测试 / 实现
        -> 结构化章节和生命周期
        -> declared / approved / implemented / tested / superseded 关系
        -> 快照和适用性校验
        -> current / historical / pending / gaps 分栏交付
```

关键判定：

- `accepted` 只代表文档审批状态，不代表代码已经实施。
- `implemented` 是实施证据，不自动升级为架构批准。
- `amended` 或 `superseded` 默认不能作为当前事实。
- 部分替代只有在受影响条款可定位时才局部移除。范围不明时保留历史并标记未知适用性。
- 决定、状态、确认或测试证据需要同时返回原文位置。

当前实现已经把 ADR 生命周期、来源定位、审核状态、代码锚点和 stale 过滤接入知识检索。
剩余高价值工作是条款级替代范围和更严格的决策引用评分。应固定候选文档集合后再做定位，
避免为了找到正文位置而挤掉本来正确的文档候选。

### 3. 跨会话记忆

使用三层状态：

```text
Thread state    当前会话临时上下文和工具游标
WorkItem state  目标、约束、进度、阻塞、验证和下一步
Project memory  已审核的稳定规则和长期项目知识
```

会话结束时只自动记录可验证事件：目标和约束、改动文件和符号、测试命令及结果、失败原因、
未完成事项、阻塞、需要复验的证据、session/checkpoint 和 workspace snapshot。模型摘要只能是候选。

恢复首屏固定为：

1. 当前 WorkItem、验收条件和阻塞。
2. 当前工作区的 head、dirty files、受影响符号和相对上次快照的变化。
3. 历史观察和上次验证结果，并明确它们所属版本。
4. 需要复验的旧结论、过期风险和缺口。
5. 原始 transcript、命令输出和完整 context pack 的按需句柄。

当前 `WorkItem`、handoff、checkpoint、freshness、validation receipt 和 memory applicability 已经
提供了这条链路。下一步应优先把 `historical_observation`、`current_verification` 和 `pending_step`
做成独立字段，并在 `resume` 中先做工作树 freshness 检查，再渲染历史摘要。

## 统一检索管线

三类来源分别生成候选，然后执行：

```text
candidate generation
  -> applicability filter
  -> snapshot / lifecycle validation
  -> diversity and evidence coverage selection
  -> byte and token budget packing
  -> progressive disclosure handles
```

不要把代码、决策和会话摘要合并成一个 embedding 排名。相同项目、版本、路径和符号身份可以
作为连接键，生命周期、审核和时效性必须独立判断。

## 推荐实施顺序

### P0：证据协议先稳定

- 给导航、知识和交接响应统一增加 locator、snapshot、lifecycle、grounding、freshness 和 verification 字段。
- 默认返回证据卡片和句柄，源码正文只在取证模式展开。
- 记录候选命中、最终交付、宿主原生读取和最终答案引用四组指标。

### P1：先做代码导航的测试关系

- 保留已解析调用边和未解析词法候选的区别。
- 为测试声明、调用点、断言和生产实现建立独立 relation kind。
- 在五个以上独立仓库和三种语言上测 Top-3、关系精度和最终任务成功率。

### P2：做条款级项目知识

- ADR 节点保存 section/line locator 和 replacement scope。
- `accepted`、`implemented`、`tested` 分别建模。
- `current`、`historical`、`pending`、`gaps` 固定分栏，旧条款没有明确替代范围时只能进入历史区。

### P3：做真实跨会话配对

- 同项目、不同 session、同一工作区时间线，比较无历史、brief handoff、full handoff 三组。
- 允许宿主正常使用 Glob、Grep、Read，评估关键状态恢复、过期结论误用、任务成功率、工具字节和成本。
- 另设 unchanged、edited、renamed、diverged、blocked 五类工作区状态。

## 当前结论

现有 100 对匿名任务证明了 Memora 可以减少部分模型轮数，但没有证明上下文节省，也没有覆盖跨会话记忆。
在当前数据里，Memora 组的工具文本总量更高，不能再用“减少重复 Read”作为主要优化方向。下一轮应
围绕证据卡片、关系正确性、条款适用性、恢复后的过期判断和每个成功任务的成本做配对评测。
