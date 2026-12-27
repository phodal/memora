# Memora 如何把代码、项目决策和会话交接连起来

## 先解决一个具体问题

接手支付重试任务时，Agent 要知道改哪里、当时为什么这样设计、现在还有哪些事情没验证。三类信息的生命周期不同。建议复用现有 SQLite、代码索引和交接存储，以项目、工作区版本、符号和任务标识建立关联。只在请求时组合，避免把三份材料拼成一篇长期摘要。

### 可复现实验

评测脚本已迁到 companion 仓库 [phodal/memora-benchmarks](https://github.com/phodal/memora-benchmarks)。在该仓库检出后执行 `python3 project_context/probe.py --binary /path/to/memora/target/release/memora`。脚本需要已构建的 release CLI，也可指定 `--binary`。临时 Git 仓库中有一份 ADR、两个 Rust 函数、一条审批后绑定到符号的决策和一项交接。各次 CLI 调用使用独立进程和同一临时数据库。修改函数后没有提交，HEAD 保持不变。

| 查询 | 修改前 | 修改后 |
| --- | --- | --- |
| code neighbors | submit 调用 retry_limit，返回 3 | 调用关系不变，返回 5 |
| knowledge query | 能找到 ADR 和决策 | 仍能找到二者 |
| recall | 决策适用 | 锚点函数体变化，旧决策被排除 |
| context-pack | 包含决策 | 排除旧记忆，仍可查询文档意图 |
| handoff resume | aligned，上次记录为 3 | dirty，上次记录仍为 3，当前记忆中已移除旧决策 |

这是 CLI 跨进程验证。实验没有驱动两个真实模型会话，也没有证明通用矛盾识别能力。脚本只核对确定性字段。函数体变化只能说明需要重新验证，不能据此判定审批过的政策已经废止。

## 参考项目和可复用的设计

| 参考项目及核对入口 | 机制 | 对 Memora 的启发 |
| --- | --- | --- |
| [Serena 的符号工具](https://github.com/oraios/serena/blob/main/src/serena/tools/symbol_tools.py) | find_symbol 默认省略函数体，通过路径或重载序号消歧，引用可单独查 | 区分精确位置、候选和引用位置 |
| [Aider 的 Repository Map](https://aider.chat/docs/repomap.html) | 利用文件依赖图做相关性排序，按预算提供签名 | 没有明确入口时才生成局部仓库地图 |
| [SCIP 的索引协议](https://github.com/scip-code/scip/blob/main/scip.proto) | 文件中记录符号出现的位置和角色，跨文件复用符号标识 | 分开保存符号身份、出现位置和已解析关系 |
| [Graphiti 的 Context Graph](https://github.com/getzep/graphiti#what-is-a-context-graph) | 事实有生效区间和来源事件，可以回溯历史 | 将规则审批、证据适用性和生效时间分开 |
| [MADR](https://adr.github.io/madr/) | ADR 记录决定、理由和生命周期状态 | 接受状态由文档声明，读取任务上下文时再校验来源是否仍适用 |
| [ADRKit 的存储决策](https://github.com/mbeacom/adrkit/blob/6df07742914734ee353858607505f60b1ef931da/docs/adr/0004-git-is-source-of-truth-database-is-an-index.md) | Git 中的决策文档是权威来源，数据库用作派生索引 | 决策保留可定位的原文，检索时再校验当前状态 |
| [HydraFlow 的 ADR 索引](https://github.com/T-Rav/hydraflow/blob/f8e9f15722e0728edbd0d98dbd7045e453d9075a/src/adr_index.py) | 按文档目录缓存 ADR，支持按文件引用过滤，也可以只渲染标题 | 将文档索引、按任务找候选和渲染分开。Memora 交付前仍应核对当前内容及生命周期 |
| [Entire 的 Session Storage](https://docs.entire.com/guides/checkpoints/checkpoint-storage) | 检查点关联代码提交，项目记忆可结合代码地图 | 用符号、提交和任务定位历史原因 |
| [Keyturn 的任务状态文件](https://github.com/optiflowic/keyturn/blob/65c7735d19d77c4b98808f903c9288a1c245eb12/docs/adr/0011-task-state-file.md) | 固定字段保存当前步骤、未决问题和停工原因，接手时读取任务分支的状态 | 把交接重心放在 WorkItem，允许不同宿主接手同一任务 |
| [LangGraph 持久化](https://docs.langchain.com/oss/python/langgraph/persistence) | 检查点保存可恢复的任务状态，跨线程记忆有独立存储 | 保留交接检查点和项目知识的不同生命周期，兼容多个宿主 |
| [Beads 的任务与依赖](https://github.com/gastownhall/beads) | 单独保存任务状态和依赖，由 `bd ready` 找出没有未解决阻塞的任务 | 交接保存下一步和阻塞关系，保留会话证据作为引用 |
| [Claude-Mem 的 MCP Search Tools](https://docs.claude-mem.ai/usage/search-tools) | 先返回索引，再查时间线，最后按 ID 取详情 | 交接先给进度和引用，允许按需展开 |
| [LongMemEval](https://github.com/xiaowu0162/LongMemEval) | 分开考查跨会话检索、时间推理、知识更新与无法回答的情况 | 分开计分历史恢复、当前核验、撤销后的误用和无证据时的回答 |

## 当前实现

- `code.task` 将平铺的源码范围按检索时的优先级输出。`locations_only` 在选择阶段就按定位记录计费，省略已有读取句柄的工作树正文。相同上限下可能加入更多候选。处理常规检索时，可以显式设置较小的回复上限。Agent 可使用原生工具核对，或使用同一 MCP 连接的 `code.read` 展开。默认格式仍包含正文。
- `memory.anchored` 和 `graph.anchored` 通过同一条代码锚点精确反查。MCP 只交付仍获批准且代码锚点已验证的记录。文件中有多个同名声明时，按文件摘要校验名称锚点。调用方已经确认具体声明时，可以只传稳定符号 ID 建立更精确的绑定。项目知识查询继续支持历史和待审核记录的检查。
- `session_handoff.resume` 的 `brief_only` 交付当前工作区状态和上次任务状态，省略附加对话。当前分支延续交接提交时，列出其后净变化的提交路径。完整恢复也会排除时间无法确认的对话事件。

见[复现步骤和验收状态](https://github.com/phodal/memora-benchmarks/blob/main/project_context/README.md)。以下切片仍包含后续工作。

最新[对照实验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md)把问题定位得更具体。导航可以在已解析的测试体中补查候选，五个仓库的离线 Top‑3 从 10/15 升到 12/15，两轮真实 Agent 都未达到严格通过标准。项目知识把决策背景留在检索索引中，交付时保留决策本身和来源。状态段追加废止的真实案例已修复。交接完成了 100 条公开 Git 时间线和 300 个独立本地模型会话。显式标注旧验证的适用性消除了 16 次误报，但严格通过从 1/100 降到 0/100，因此保留原有默认回复。

## 实验之后的实现顺序

1. **把测试作为可解析符号。** 复用已有的语言解析器、测试标记和调用边。JavaScript 嵌套注册要在语言适配层识别框架绑定，再给回调内的调用保留测试身份。对已索引的测试，从明确的生产符号沿调用关系找测试候选，再用测试名、输入和断言区分同一入口的多种行为。关系不完整时交付候选和依据。当前结构验证里，调用点 5/5、实现 4/5、测试 3/5。下一轮应把明确的测试关系和词法候选做成可解释的两个入口，用独立问题检验同名与间接调用。
2. **用来源、适用性和有效期区分项目知识。** 让批准决策挂在已消歧的代码位置上，保留原始文档意图和显式替代记录。查询缺少位置时先按问题召回，再比较锚点和当前版本。五个验证仓库中，两个广义 recall 接口仅输入问题都能找到 20/20 条相关决策，各带出 12 条额外记录。已定位到代码时，锚点反查在同一套任务中交付 20/20，额外记录为零。下一轮用真实 ADR 和更难的反例验证排序及适用性。
3. **把交接的历史观察和当前状态做成独立字段。** 历史观察保留捕获时间和源码出处。测试结果记录对应版本和测试证据，接手时单独标注是否需要复验。当前任务给出受影响位置和可核验引用。局部追加新版本行号的试验把正确定位从 2/5 提升到 4/5，但发生了用新源码覆盖历史字段的错误。严格整任务通过数下降，试验已撤回。下一版先验证结构化字段能否防止覆盖。

## 建议的实现切片

优先把三种证据的交付边界定清楚。它们可以共用本地项目标识、版本和来源定位。对外继续使用已有的 MCP 工具。

| 查找入口 | 第一屏需要什么 | 后续怎么验证 |
| --- | --- | --- |
| 从任务找代码 | 最相关的符号或测试、文件范围、关系是否已解析、候选遗漏情况 | 宿主照常读源码。模糊关系只有候选位置，不能当成已证明的调用链 |
| 从问题找项目决策 | 当前决定、理由、审批或文档状态、原始出处 | 查当前工作区里的记录。失效记录留在历史检查入口，不能再作为当前规则 |
| 从任务 ID 恢复工作 | 目标、已完成与待处理事项、失败尝试、历史验证、工作区变更 | 绑定到明确的交接时间和版本。旧验证需要依据才可复用，当前源码由宿主核对 |

WorkItem 的验证段已支持显式提交历史报告，并在恢复时单独返回 Git 源码比较。
原报告的结果与出处保留在不可变 Pack 中。比较针对声明的文件或 Git 树，
有变化时指出复验范围，匹配时仍保留复验当前结果的义务。普通
`session_handoff.resume` 的默认内容保持原样。见[源码重放和同条件 Agent 对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#workitem-validation-receipts)。

总工具字节、模型报告的输入 token、成功率分别计量。缩小 Memora 的回复后，宿主可能进行更多有效核验。只有在任务成功率守住的同时，端到端工具字节下降才算达到效率目标。

[知识索引的分段实测](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#batch-full-text-index-writes-and-measure-decision-coverage-separately)确认了两个独立问题。批量写入消除了每个节点触发一次全文索引扫描的开销，已保留。扩大 ADR 覆盖后，主要成本来自重新扫描和解析 Markdown。两仓库验证找回 10/11 条当前来源，宿主对照严格通过仍为 0/12。建议按文件内容和解析版本缓存决策记录，将完整目录与较小的关系图分开，并在交付时用同样的当前文件和审核检查。编号靠后的文档不应因路径排序被丢弃。这项覆盖改造仍需独立验证。

[决策目录复测](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#catalog-coverage-with-digest-checked-reuse)验证了检索与关系图分开后可以找回 ObjectStack 的五条漏录决定。四个任务随后通过原生工具读到了当前状态和决定段，但最终仍未给出可核验的完整原文行。两组严格通过均为 1/13，候选总工具字节增加 22.8%。目录与缓存保留为评测补丁，生产代码只保留独立验证的 SQLite 语句复用。下一轮分别验证文档格式和证据粒度。前者需理解结构化生命周期及中文决策段，后者需把检索命中定位到能回答问题的原文范围，同时仍允许宿主自行核对。

[本地化决策评测](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#localized-decision-status-and-index-coverage)已验证两类文档格式。默认解析支持常见中文决策标题和状态标签，也区分 YAML 中的决策状态和交付进度。两仓库离线交付从 1/7 增至 5/7。扩大目录后交付 7/7，但两组 Agent 都没有给出通过严格核验的答案。结构化替代应优先用可核对的源文件路径和条款范围，遇到重复编号须消歧。索引扩容和更宽的状态词表仍只用于评测。

[固定召回的引文对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#exact-clause-citations-with-fixed-retrieval)没有提高宿主的证据核验质量。独立验证里，回复增加了候选原文，准确核验状态和条款的最终答案从 1/14 降为 0/14。另一个探针在同一源码行找到了仍有效的编码规定和被替换的刷盘规则。下一轮先验证如何分别交付这两个条款，并区分批准状态与实施声明。默认回复保持原样。

### Memora 能控制的部分

Memora 负责选择和标注证据。宿主可以独立读取和核验源码，读取次数只用于诊断。导航回复要说明路径和范围来自已解析的关系还是词法候选。知识回复要说明决定的批准状态、适用范围和所依据的版本，明确撤销的内容只留在历史中。交接回复要同时保住上次尝试及其结果，并指明当前需要复验的证据。三条路径共用项目、版本和可回查位置，继续使用已有索引与存储。

在[已核对独立会话的交接实验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#verifying-a-changed-source-observation)中，正确的 Git 范围不一定促成源码核验。给出明确的待核验步骤后，正确核验从 0/10 升到 9/10，历史字段恢复却从 89/90 降到 79/90。单独列出失败尝试也没有修复该回归。目前这些回复仍留在评测中。下一轮应把历史恢复和当前核验设为同时成立的验收条件，并记录旧验证被错误当成当前结果的次数。

独立复测进一步明确了这三条路线的优先级。先解决候选是否能被检索到，再判断回复是否方便宿主核验。

- **导航**先分开明确的符号关系和词法候选。新增的五仓库验证中，试验位置模式有 11/15 个 Top‑3 命中。两个漏掉的测试有符号记录，直接词法检索仍未取回。两种调用关系排序已完成独立复测。交替排序在首批问题上多命中一题，但在六题独立验证中丢掉了完整回复的唯一命中。保留分开的测试声明和命中片段也没有提高 Top‑3，三项试验都已撤回。下一轮要先查明测试名称、输入和断言能否区分同一入口下的不同场景，并单独衡量候选遗漏和预算淘汰。
- **项目知识**先交付当前决定、适用范围和来源，再按需查看理由与历史。新的 ADR 验证中，compact 同选择下交付 15/16 条来源，Memora 字节少 57.7%。同一批问题的本地 Agent 对照仍无严格通过，compact 组还出现一条无依据的审批结论。继续保留显式选择，先判断模型能否引用并核验返回的决策。新的[部分替代验证](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#partially-superseded-decisions)发现两个公开项目里有四条被部分替代的 ADR 仍作为当前来源返回。试验挡住了四条旧来源，但严格 Agent 通过从 2/4 降到 0/4，默认路径已恢复。四个问题中还有两个没有召回对应的新决定。下一轮应沿显式替代关系找到新决定，保留其决策段和状态的原文位置，遇到无法判定范围的旧条款时明确其适用性未知。
- **跨会话记忆**从有权限的工具事件提取可验证历史，配合 WorkItem 保存待办、失败尝试和历史验证。试验把准确历史原文从 13/15 提到 15/15，接手者对当前源码的核验仍为 0/15。第一屏应优先给出旧事实、已知的工作区变化和待核验事项，历史原文按需展开。保持宿主独立检查当前源码，分开衡量历史复现和当前工作状态。

### 1. 代码导航

从 [code.context 与 code.neighbors](../src/mcp/handlers_code.rs) 开始，增加可选的精简展示模式，保持现有默认响应。输入明确符号和文件时先解析定义，再取与问题方向一致的一跳边。仅在用户问完整路径时扩展图。缺少符号时先按词法、现有文件和依赖关系召回候选。区分提交视图和工作树视图，禁止把不同快照的边拼成已证实路径。

第一屏展示相对路径、行号、符号、边方向和解析状态。相同位置只列一次，未解析的同名调用保留为候选。需要解释行为时再加最小代码证据。沿用版本校验、授权边界和不可信标记。完整序列化后计费，预算不足时保留歧义和缺口。已有[离线拆分](session-memory-savings.md)只验证了简化 Python 函数链上的字节开销。

### 2. 项目知识

[知识提取](../crates/knowledge/src/extract.rs)保留文档章节、决策和代码来源。[现有正向关联](../crates/runtime/src/task_evidence/forward.rs)能从领域节点经 RealizedBy、EnforcedBy、AssertedByTest 到实现或测试。建议补齐符号入口的反向查询，优先匹配符号 ID 和文件，再取有依据的关系，不能只靠名称相似宣布某条规则由某函数实施。

[knowledge_query 和 context_pack](../crates/runtime/src/lib.rs)用途不同。前者查记录，后者用于任务交付。继续允许历史查阅，任务交付统一走[适用性校验](../crates/runtime/src/applicability.rs)。结果区分当前实现、文档意图、已审批决定、已被替代的记录。出现冲突就给出两边的引用和待核对事项。没有可比的结构化约束时只提示证据变化。

[编号条款试验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#numbered-clauses-in-an-amended-decision)说明评测需要同时核对文档和条款。候选找回了同一份公开 ADR 中两条仍适用的原文位置，并排除了被替代的条款，但两条仍适用的结果都未通过 Agent 核验。下一版应先把状态声明位置和决策段范围一起交付，让宿主有据可查。判断部分替代时只接受可定位的明确范围，无法定位的旧声明仍保留为历史。

### 3. 跨会话记忆

在任务结束、交接或已验证的里程碑上保存目标、已做变更、测试结果及对应版本、阻塞项、下一步。复用 [checkpoint](../crates/runtime/src/checkpoint_ops.rs) 和 [session_handoff](../src/mcp/handlers_workflow.rs)。会话观察先保留来源，长期规则沿用审核流程。不要因为出现多次就自动批准。

在 [handoff_resume_record](../crates/runtime/src/handoff_ops.rs) 中先检查目标工作区，按明确 handoff ID 取进度，按受影响符号重验知识。渲染时把上次会话的摘要标为历史，先显示发生变化的文件和失效证据，再给出待做事项。重用 [render_brief](../crates/handoff/src/lib.rs)，保留原始交接不变。缺少明确任务标识时只展示候选标题，不自动接管其他分支的任务。

### 4. 对外呈现与验证

下一步可以按任务组合三类证据，继续复用现有入口。下面是组合输出的示意，由实验结果手工整理。

```text
当前工作树   payments.rs:2 retry_limit() 返回 5，调用方 submit 在第 1 行
设计依据     docs/adr/001-retry.md 记载上限 3，目的是防止重复结算
上次进度     交接时上限为 3，工作树随后发生变化
需要核对     决策 #1 所绑定的函数已改变，尚无新审批证据
下一步       验证重复结算场景
```

测试分三组。导航测首个正确位置、错误关系和完整响应字节。知识测当前约束命中、过期建议误用、来源准确率。交接用先后两次独立会话，在中间引入无关修改、同符号变更、规则替代和跨分支任务。按时间隔离未来数据。对照组保持同一工具目录和代码快照，只改变能否访问历史，允许自由读取。报告任务通过率、过期结论误用率和每个成功任务成本。

## 下一轮按证据选择和验证拆分

本轮[替代决策试验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#following-declared-replacements)让模型收到正确 ADR 的比例从 7/10 升到 9/10，核对完整原文行的比例从 1/10 降到 0/10。优先展示替代关系还挤掉了两条低预算下原本能找到的决定。两种实现都已撤回。后续把候选召回、响应中保留的证据、宿主核验和最终答案分别计分。宿主保持原有读取权限和行为。

| 能力 | 实现切片 | 验证方式 |
| --- | --- | --- |
| 代码导航 | 参考 SCIP 和 Serena，继续复用现有符号索引。用符号身份和已解析的出现位置组装小范围关联。测试映射用测试名、调用和断言各自提供证据，只有解析确认的边才标为调用关系 | 固定回复预算，分别看测试是否进候选、正确位置是否进 Top‑3、宿主是否读到对应范围。分任务族报告实现、调用点和测试 |
| 项目知识 | 参考 MADR 和 ADRKit，保持 Git 文档为来源。显式替代关系保留声明行和受影响范围。把决定正文和状态的定位放在同一条结果。匹配不到受影响范围时保留不确定性，旧决定只从历史入口查看 | 测已索引但未召回、局部替代、撤销、工作树变化和当前决定被预算挤掉。模型引用单独核对原始行，不能用截断的工具回显通过完整行校验 |
| 跨会话记忆 | 参考 Beads、Entire 和 LangGraph，沿用 WorkItem 按任务保存目标、阻塞、待做事项和验证记录。把新工作树需要复核的位置放到交接首屏。旧观察保留版本并可按需展开 | 先用新的小规模时间线验证宿主是否完成当前源码核验，并保住历史事实恢复。小规模通过后再复用 100 条时间线的配对方法，在新仓库和新时间线上确认结果 |

### 先把历史封存、当前定位和核验结果分开

最新的 [Read 坐标对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#capture-historical-source-by-its-read-coordinate)
覆盖五个公开仓库的 15 条新时间线。前序会话已经读过目标行，按读取坐标
回取原文后，正确封存从 12/15 提升到 15/15。接手会话在获得 15 条
正确的当前定位后仍未打开源码，最终也没有报出正确的当前路径和内容。
三条新增的证据中，有一条在接手回答里再次丢失。这个切片应继续作为可独立
验证的封存能力，暂不改变默认交接。

三条主线都可以复用这套证据边界。代码导航先验证正确位置是否进入候选并
保留到 Top‑3。项目知识先验证当前来源和替代范围是否有可回查声明。
跨会话记忆先验证历史证据是否封存，再验证接手会话是否区分历史和当前。
响应中保留的路径和范围、宿主读取记录、最终引用和任务结果分别计分。
宿主可照常独立读源码，Memora 继续改进证据选择和可追溯性。

### 项目知识的适用范围精确到条款

[状态历史试验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#restore-decision-clauses-explicitly-retained-in-status-history)
覆盖一种明确的局部替代方式。旧 ADR 的状态历史标明被替代的编号条款，
并且声明其余条款继续适用。试验只返回其余条款的可定位证据。一个公开
开发仓库中，三个原先缺失的条款都成功召回，废止条款仍未作为当前证据
交付。两轮本地 Agent 对照都没有产生满足严格引用要求的答案。两种实现均
保留为评测补丁，默认路径未更新。后续需要在独立仓库确认同类声明，并分开
计量条款召回、当前适用性和引用准确性。无法对齐的部分替代声明仍然需要
清楚标为未确认。

在第二个公开仓库中，同一条款方案对召回没有帮助。实验发现按路径顺序
处理的 100 条 ADR 补录上限挡掉了两条现行决定。移除上限后，两条漏掉
的决定都被检索到，同时增加了一条明确被部分替代的旧来源。补上声明检查
后，4/4 个现行来源仍能返回，旧来源没有进入当前结果。建索引耗时中位数
由 136 ms 升到 419 ms。[对照记录](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#repository-validation-and-the-adr-index-cap)
支持先把文档覆盖和适用性一起验证，并控制索引成本。两组宿主均未打开
源码，结果还无法证明端到端成功率或上下文收益。

三个入口可以共享项目、版本、路径范围和符号标识。符号索引、已审批决策和任务交接各自保留生命周期。上下文预算优先留给可直接验证的证据，单看服务端回复大小不足以判断收益。

交接的[顺序和布局对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#pending-steps-before-workspace-details)把后续切片分清了。提前展示待办可以增加当前源码核验，但独立验证的历史事实恢复下降。把工作区和历史记录压缩成结构化交接，可以保留更多原有事实，却让全部十个后继会话在收到回复后直接结束。默认渲染已恢复。下一版应保留独立的历史记录和当前核验项。当前核验项从带来源的历史范围和新版 Git 差异推导，交付路径与范围供宿主核验。已有的失败尝试、目标和决策继续由历史记录交付。

[原文范围试验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#status-and-decision-verification-windows)进一步区分了范围交付、宿主阅读和最终引用。五个验证仓库中，两组都召回了 9/10 份正确文档，也都在 2/10 个任务中读到状态和决策两处原文。两组均没有给出通过核验的完整决策引用。额外范围已留在评测中。继续改回复前，应先在单独的校准任务上验证宿主能够完成同一引用要求。

[WorkItem 源码比较](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#git-clean-checkouts-with-different-input-bytes)已经修复显式文件输入的一类误判。Git 转换换行后可以仍显示干净，实际文件字节却已不同。五个公开仓库都复现了这个情况，修复后均提示工作树内容变化。整个 Git 树比较仍用原有方式，历史报告也仍需由接手者独立复验。

### 结构化 ADR 替代元数据

Vultron 的 Markdown ADR 会同时声明 `accepted` 和入向替代关系。Memora 现在识别
`superseded_by` 与 `partially_superseded_by`，并在索引和当前任务交付时复用同一判定。
部分替代的条款范围不明时，整份旧记录暂不作为当前证据，历史查询仍可找到它。
新记录自身的 `supersedes` 声明不会影响其审批状态。

[六题验证](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#structured-adr-replacement-metadata)
在 8 KiB 紧凑回复下把当前来源从 2/6 提升到 5/6，四份标注旧来源从 4/4 降到 0/4。
五个其他项目的 85 个配对结果完全一致。配对 Agent 两边严格成功都是 0/6，候选工具
字节多 9.3%，模型输入 token 多 8.5%。这项改动解决了一种旧知识误交付，尚未验证质量
或成本收益。只有正文叙述的局部替代和受影响条款的定位需要单独处理。

校准中，只给正确文档路径并调整引用提示，两组都没有调用原生 Read。补充人工标注的
状态行与决策范围后，六题都核验了两处原文，三题通过严格引用评分。校准没有使用 Memora，
所以这只能说明下一轮值得独立检验自动生成的定位是否足够精确，不能归因于检索或压缩。

### 自动定位和原生核验的配对结果

同一回复可用真实文件路径、起始行和行数给出核验位置。两组宿主继续使用相同的原生工具。
[新仓库对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#native-read-arguments-for-project-decisions)
的严格通过从 2/6 到 3/6，工具字节增加 5.7%，模型输入 token 增加 14.8%。
开发组少通过一题，五个旧验证仓库都未产生严格通过。原生参数只保留在评测。

另一个索引试验把 ADR 的文档级引用从误取的最后一节改成决策正文。它提升了正文定位，
但低预算下挤掉了正确文档，已撤回。下一次先固定候选集，再单测当前文件中能否找到真实
决策位置。两仓库的导航回放在两种格式下都是 5/6，紧凑格式连同脚本核验共用少 31.8%
的字节。[同批模型对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#navigation-in-the-two-new-repositories)
少传 24.9% 工具字节，模型报告的输入 token 增加 121.3%。原生读取覆盖了三个目标，
两组严格通过仍为零。后续应分别修复候选遗漏、关系表达和引用落点，再判断是否适合缩小默认回复。

### 检索后定位和重命名后的交接

固定候选后，用已召回 ADR 中唯一的正文位置作为备用定位。开发组多一题严格通过，
三个其他仓库没有新增正确范围，六题严格通过仍为零。备用定位留在评测，正文中的旧决策
失效声明仍需覆盖。[对照数据](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#locate-the-decision-after-document-retrieval)

交接时，目标源文件的完整内容若在前后 Git 树中各只出现一次，且确实移到了新路径，
可从旧行推出一个需要宿主读取的新坐标。旧坐标需要独立保留，否则模型可能用新路径
覆盖历史路径。七条时间线的开发组加入旧坐标后，关键状态从 77/84 到 82/84，
严格通过从 0/7 到 3/7，工具字节增加 8.1%。额外一条独立时间线验证了这类失误，
还需用不同任务族和工作区状态确认。[重命名试验](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#resume-after-a-byte-identical-source-move)

### 混合工作区时间线与实现优先级

[13 条公开时间线](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#workspace-transitions-with-edited-moves-and-divergence)
包含改名并编辑、原文件字节未变和分支分歧。Git 提出的改名需要核对提交关系和工作树字节，
通过后也只交付待核验的位置。离线定位覆盖 11/11，分歧时拒绝猜测 2/2。39 个独立模型会话中，
关键状态从 126/156 到 130/156，严格通过从 4/13 到 5/13。改名并编辑的六条时间线仍没有严格通过。
另有一个独立构造的反例，Git 把更相似的归档副本判成了改名目标。候选仅留在评测。

三类信息继续各用现有模型和存储，复用项目、版本及来源定位。

1. **代码导航。** 优先确认缺失测试是在索引、候选召回还是排序阶段丢失。已解析的调用、
   引用和测试关系用明确的关系类型及起止位置表达。用名称或正文找到的候选保留匹配依据，
   方便宿主核对。独立报告候选命中、原生读取覆盖及最终引用，避免用离线排名替代任务成功率。
2. **项目知识。** 先固定召回文档，再核对决定、状态和替代条款的来源范围。只有明确声明
   且可定位的替代关系才能使旧条款退出当前证据。无法确定替代范围时保留历史，明确适用性未知。
   新的验证题要覆盖同一份 ADR 中仍有效与已失效的条款。
3. **跨会话记忆。** 保持 WorkItem 的历史观察、任务状态和验证记录各自可追溯。优先验证
   原路径且文件字节未变的低歧义场景。改名并编辑时，需要额外的符号、引用或任务锚点来核对
   文件身份。证据不足时回复待确认事项，并保存上一次的路径和版本。

导航已补做两个区分召回和交付的对照。单独召回正文再合并排名，在四仓库验证上保持 5/8，
混合回归从 12/15 降到 11/15，已撤回。[排名对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#rank-test-bodies-separately-from-file-and-symbol-matches)
同一批已选范围改成原生 Read 参数后，独立验证的正确原生读取从 4/8 降到 3/8，严格通过仍为零。
[交付对照](https://github.com/phodal/memora-benchmarks/blob/main/project_context/follow-up.md#deliver-the-same-navigation-ranges-as-native-read-arguments)
两条结果都支持把后续工作集中到更具体的范围选择。在有可信符号或调用关系时，把声明、
调用点或断言的位置和宽范围候选分开交付。继续同时考查正确原生读取与最终引用。
