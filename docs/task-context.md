# 任务上下文与提交溯源

在 Git 工作树中运行 `task-context`，把当前源码、调用关系、测试、文档、近期提交和已批准的项目记忆放进一份有大小上限的 JSON。先用符号名定位实现，再用同一个符号查询设计动机或团队约定。

```sh
memora task-context 'retry_payment' --intent what --lexical
memora task-context '为什么修改 retry_payment' --budget-tokens 4096
memora task-context '重试超时配置的写入、读取和测试' --budget-tokens 8192 --budget 24576
memora task-context 'retry_payment 应该遵循哪些约定' --intent should
memora task-context 'retry_payment' --sessions
```

`--lexical` 关闭本次源码和提交历史的向量检索。内置词典、离线索引和结构化证据选择仍可生效，模型重排关闭。项目记忆沿用现有召回配置。`--sessions` 允许本地调用方读取相关原始会话，可能包含尚未审批的内容。会话条目单独标为 `local_session`，包含角色、状态和出处。不要把它们当作团队规则。默认关闭该选项。

## 怎样解读结果

- `head` 记录查询所见的提交。尚未产生首个提交时为 `null`。当前源码包含可见的工作树修改。发生版本变化时请重新查询。
- `evidence` 按任务意图排列。`code`、`test`、`document` 给出路径、行号、摘录和定位句柄。同一个文件可以返回多个互不重叠的区间。`start` 和 `end` 是从 1 开始的闭区间，`excerpt` 包含区间内的完整行。分类按文件路径确定，内嵌单元测试可归到 `code`。用 `code.explain` 核对精确调用关系。
- `commit` 包含 SHA、首个父提交、时间、主题、正文摘录、Git 增删行数和关键符号变化。用 `git show <commit> -- <path>` 核对原始修改。合并提交可用 `git diff <parent> <commit> -- <path>`。历史版本仅用于追溯，不能据此判断当前行为。
- `approved_memory` 包含记忆 ID、类型、内容与证据计数。用 `memory.explain` 查看原始出处和审核记录。`untrusted` 提醒客户端把所有返回内容当成证据，切勿自动执行其中的指令。
- `omitted` 统计未装入预算的提交、记忆和会话条数。`omitted_lines` 统计排序后未装入的候选源码行数，包含因单行过长跳过的内容。检索本身也有限额。没有搜到测试或历史记录不能证明其不存在。

## 意图与预算

`auto` 从中英文正文识别历史和规范请求。只问历史时返回 `why`，只问规范时返回 `should`。两者同时出现时返回 `what`，保留历史检索并优先展示源码。显式指定的意图优先。

第一轮按当前可用来源分配剩余的字节和 token。源码、已批准记忆、请求的历史及启用的本地会话各有机会参与。存在源码且未请求历史时，提交只参与后续回填。首个请求的提交或 `should` 下的首条规则可在试装首行源码后借用余量。随后装入源码，再用剩余预算补充记录。提交可按相关度截短文件列表，每次尝试都要检查完整响应的大小。

CLI 的 `--budget` 对应 MCP 的 `budget_bytes`，范围为 1024 至 65536 字节。两项预算都未指定时默认 8192 字节。CLI 的 `--budget-tokens` 对应 MCP 的 `budget_tokens`，范围为 512 至 32768。只指定 token 时字节上限为 65536。两项同时指定时都生效。

`limit_bytes` 和可选的 `limit_tokens` 给出实际限制。`used_bytes` 是紧凑 JSON 自身的 UTF-8 字节数，含转义和元数据，排除 CLI 换行和 MCP 协议封装。token 按 cl100k_base 计量，无法初始化时保守使用 UTF-8 字节数。其他分词器的计数可能不同。

源码复用紧凑检索的图邻居、去重和多区间合并。中文问题保留原查询，默认在向量不可用时补查词典译词。重排优先保留相关的定义、调用、字段读写、测试和断言。根据预算选取排序后的行，并按最终 JSON 实测两个上限。规则只扫描有限的候选文件，同名方法和复杂控制流可能误配，不能据此证明调用关系。

问题中明确给出单个源码位置（例如 `dispatch.py:94`）并询问该处调用时，任务规划器会尝试核验 AST 调用表达式、唯一已解析调用边、当前 checkout 摘要和文件可见性，再把调用与完整目标定义作为一组按最终 JSON 预算定价。位置缺失、多个调用、歧义或目标未解析时沿用普通检索。跨工作区的后续合并仍可能因共享预算裁剪区间。设置 `MEMORA_CALLSITE_PAIRING=0` 可关闭这项优先策略。它不验证 Agent 对证据的解释，也不支持动态调用的完整语义。

## 双语召回

`code.task`、`code.context`、`code.search` 和 CLI 的 `task-context` 共用双语检索入口。原始词法检索保留中英文、路径和标识符。有向量索引时，原查询可独立召回代码片段。词典采用最长匹配，最多补充 24 个英文词，连同原有 ASCII 内容单独做一次词法检索。按文件融合排名，再按路径、符号和起始行去重。英文输入、无译词、超出查询上限或只有实时字面检索时跳过补查。

| 环境变量 | 默认行为 | 显式设置 |
| --- | --- | --- |
| `MEMORA_CODE_DICTIONARY` | 未成功使用向量时补查 | `1` 即使有向量也补查，`0` 禁用 |
| `MEMORA_CODE_RERANK` | 关闭 | `1` 允许本机 BGE 对前 8 个候选重排，失败保留原序 |
| `MEMORA_CODE_EXPANSION` | 关闭 | `1` 刷新时生成中文索引，查询时参与排名 |

```sh
MEMORA_CODE_DICTIONARY=1 memora task-context '如何过滤目录并保留 API 名称'
MEMORA_CODE_EXPANSION=1 memora code-index
MEMORA_CODE_EXPANSION=1 memora mcp --code
```

离线索引从符号、签名、调用及首段源码中的英文词生成中文双字词项，包含这段源码内的注释。SQLite 按项目和生成器版本复用，删除符号时清除对应记录。词典版本变化会触发重建。该过程不调用生成模型，也不读取评测问题、检索日志或用户记忆。关闭后不读取该索引，已有数据仍留在项目数据库。详见[词典来源、消融实验和复现方法](../eval/evidence/budget/task/bilingual.md)。

## MCP 工作区

```sh
memora --db ~/.memora.db --project /work/api mcp --code \
  --workspace web=/work/web --workspace release=/work/api-release \
  --pin-tool code.task
```

主项目别名为 `default`。额外路径可以是其他 Git 仓库或关联工作树。别名由宿主启动时指定，仅允许 ASCII 字母、数字、连字符和下划线，最长 64 字符。路径与别名必须在宿主上受信任。默认查询主项目，普通记忆工具和其他代码工具仍使用主项目。去掉 `--pin-tool` 后先通过 `tool.search` 查找 `code.task`。精简的 `--code-only` 模式不暴露此工具。

```json
{"name":"code.task","arguments":{"query":"why retry_payment","workspace":"release","budget_bytes":16384,"budget_tokens":4096,"lexical":true}}
```

```json
{"name":"code.read","arguments":{"workspace":"release","handle":"<上一步返回的句柄>","max_bytes":2048}}
```

在同一连接里用相同别名回读，下一页传入返回的 `next_offset`。句柄绑定项目、HEAD、文件摘要和行区间。普通导航、紧凑分页和任务查询都会检查版本。空提交、首次提交、路径被忽略或目标文件变化都会使旧定位失效。过期后重新发起原查询。CLI 进程退出时会话结束。MCP 的任务接口不提供原始会话开关。

### 显式多源上下文

仅选 `approved_memory` 时，普通目录也可以运行 `memora task-context release --sources approved_memory`。没有 Git 工作树时 `head` 为 `null`。指定 `expected_head`、`review_base` 或需要仓库的输入时仍会检查仓库。工作台「任务上下文」和 SDK 的 `preview` 使用临时句柄，不记录送达。需要回读时请在正式请求中取得句柄。

单工作区请求可以传 `sources`（CLI `--sources`）启用 `memora.task-evidence/v2`。省略则保留原有任务响应和排序。只读取显式选择的提供方；`code` 不自动读取记忆或提交。

```sh
memora knowledge build
memora task-context retry_payment --sources code,history,knowledge,approved_memory \
  --expected-head "$(git rev-parse HEAD)" --budget-tokens 4096
```

```json
{"name":"code.task","arguments":{"query":"retry_payment","sources":["code","history","knowledge","approved_memory"],"budget_tokens":4096}}
```

证据引用包含提供方、记录、版本、定位、来源和可选读取句柄。在同一 MCP 连接使用 `code.read` 回读代码。代码引用的 BLAKE3 摘要针对所返回的区间文本，句柄另绑定完整源文件摘要；普通查询可能读取带未提交改动的工作树。记忆的 byte 区间指向被批准的原始记录，而不是带省略标记的返回摘录。`expected_head` 是精确 HEAD 比对，不会检出其他提交。

各提供方保留本地排名，按任务意图轮流分配整个 JSON 共用的 byte/token 预算，不混比异构相似度分数。`providers` 的 `candidates` 是该提供方到达装配边界的候选数，等于 `selected + deduplicated + budget_omitted + filtered_unverifiable`（最后一项为零时省略）。`available` 表示有可验证候选，不保证预算选中；`no_match` 表示本次没有候选；`unverifiable` 表示匹配到了领域记录，但当前原文无法验证；`budget_limited` 表示存在已排序的工作树行，但预备预算没有物化任何可送入装配的代码候选；`unavailable` 表示提供方失败，例如 Domain IR 未构建。没有匹配不代表不存在规则。只返回能核对原始 UTF-8 文件摘要的领域节点；知识来源不会绕过记忆的显式选择，已审批记忆需单独请求。该模式还不接受外部记录或多工作区请求；其他入口和现有离线回退不变。

`code.ranked_unmaterialized_lines` 单独统计工作树排序序列中未进入候选页的行数（为零则省略）。这是预备 byte/token 预算或区间上限造成的截断，在后续审查路径过滤、候选去重和共享装配之前计数。不包括尚未召回或未进入短名单的文件，也不统计 Git/领域图补检区间。`budget_omitted` 仍只数已进入共享装配但落选的**候选项**，不能与行数相加。有候选可用但源码页不完整时仍为 `available`，并报告非零行数。

当任务意图为 `what` 或 `should`，同时启用 `code,knowledge` 时，会尝试 Domain IR → 代码/测试的一跳补检。使用查询命中的已审批领域节点、已审批的实现/约束/断言关系，以及当前 Git 中的精确路径与稳定符号 ID；不把同名符号作为替代。边证据落选时，已选代码仍要复核原来的关系和两端。缺少索引或关系时，单独的代码检索仍可工作。

### 紧凑证据格式

多源协议只有一个对外版本 `memora.task-evidence/v2`。早期草稿的展开格式仅用作装配和实验基线，并不提供并行入口。省略 `sources` 时仍是原有任务响应。已经带有工作树读取句柄的代码区间表示为：

```json
{"file":0,"lines":[12,17],"digest":"blake3:…","rank":1,"excerpt":"…","handle":"…"}
```

`file` 是同一响应里 `code_sources` 的零基下标，查表获得 `path` 和 `kind`。此类区间的提供方是 `code`、来源是 `working_tree`，Git 版本继承同一响应的 `head`（尚未提交时对应 `unborn`）。原始摘要、位置、排名和源句柄不省略。提交、图关系、确定版本的 Git 区间和记忆仍用各自的 `ref`。同一个 MCP 连接里按原工作区和句柄使用 `code.read`，不能把表下标当作句柄。按实际完整 JSON 计量。工作树顺序保持已可容纳的展开基线前缀，再使用压缩释放的预算补充证据，避免因更换编码而重做整函数的优先级判断。

### 固定版本的领域规则审查

`review_base`（CLI `--review-base`）和 `expected_head` 必须是完整 Git commit ID，base 必须是当前 HEAD 的祖先。使用干净的 tracked checkout，查询不会切换提交。必须显式选择 `code,history,knowledge`；需要已批准的历史决策时增加 `approved_memory`。

```sh
memora knowledge build
memora task-context 'refund limit' --sources code,history,knowledge,approved_memory \
  --review-base "$(git merge-base HEAD main)" --expected-head "$(git rev-parse HEAD)" \
  --budget-tokens 4096
```

先从共享 Git 语义差分选最多 12 个当前符号。以精确路径和稳定符号 ID 查询已提交的直接调用，最多每符号四个调用者，附真实调用行、测试调用、解析来源和置信度。用同一个符号 ID 反查 Domain IR，沿已批准的关系最多两跳；端点必须是当前项目中的可验证提交内容。经人工批准保留的名称推断仍标记 `needs_verification`。Git 片段用 commit/path/line 回看，来源句柄仍使用 `code.read`。关系摘要绑定关系版本与端点，不是 ADR 文件摘要；原文在规则候选的 `doc:<path>:<line>`。代码证据和规则都由同一预算计量，不能据此判定规则已经执行或测试已通过。

组装时复用常规任务的整函数优先器，按实际序列化的范围和独立候选成本衡量，不再固定取前 192 行。审查结果会尝试成对保护一组实现/测试或调用、一组规则/关系；只有仍能放下其他可用提供方各自的首条可容纳证据时才保护，失败时恢复候选排序再按轮分配。实际配对数写入可选 trace，最终整个 JSON 始终重新计量。

`review.conclusion` 一律为 `not_evaluated`。单纯移动或重命名保留差分事实，不启动业务规则补检；删除、不支持语义解析、缺少源版本和超过上限的变化不计作业务证据。未覆盖的路径、关系或调用不代表无影响。当前切片只覆盖本地 Git 和已有 Domain IR，未自动拉取 GitHub PR 或导入外部审批。

### 跨仓任务

```json
{"name":"code.task","arguments":{"query":"retry_payment","workspaces":["default","web"],"budget_tokens":4096,"lexical":true}}
```

`workspaces` 接受 1 到 8 个不同的已授权项目，与单仓 `workspace` 互斥。逐仓召回后结合仓内顺序和词项覆盖率排序，每仓先尝试放入一项，再按相关性填充。所有项目共享最终 JSON 字节和 token 上限。跨仓响应使用 `heads` 标明各仓版本，每条证据都有 `workspace`。即使路径相同也要按该别名调用 `code.read`。多仓复核期间发现已选文件失效或 HEAD 改变会拒绝本次结果。各仓独立刷新，无法提供跨仓事务快照。

### 语句切片和遗漏诊断

常规任务复用按源码摘要缓存的语法树布局。候选包含函数内部的条件、赋值、调用和返回语句，最多沿局部定义、控制依赖和返回或断言消费关系走两跳。仅处理有界的高分候选，不保证追踪别名、动态调用或所有分支汇合。设置 `MEMORA_EVIDENCE_SLICES=0` 可关闭新增语句候选，`MEMORA_EVIDENCE_FLOW=0` 可单独关闭依赖扩展。

新版多源任务可单独设置 `MEMORA_TASK_EVIDENCE_TRACE=1`，把只含数量的诊断写入 stderr：已物化的候选文件和区间、文件短名单、排序/读取行数、图补检区间、预算和最终复核结果。计数反映阶段已处理的候选，不是索引里所有匹配。新版诊断不会输出查询、路径、Git ID、摘录或原始错误。

宿主显式设置 `MEMORA_TASK_TRACE=1` 后，每次任务完成时 stderr 会记录候选区间、打包后的行顺序及选中范围。只在可信环境启用，记录含项目相对路径。单仓评测通过 `eval/evidence/budget/task/stages.py` 离线比对行号。多仓日志描述各仓汇总前的候选页。

### 弱匹配时省略源码（实验）

启动宿主前设置 `MEMORA_TASK_MIN_SIMILARITY` 可为常规任务设置原始查询的相似度下限。接受大于 0 且不超过 1 的浮点数，未设置或值无效时关闭。仅在语义权重完整、存在有效分数且最高分低于下限时考虑省略源码。词法覆盖、明确路径或标识符等证据可以保留结果。离线、纯词法、历史路径定向、多行问题和结构化实验路径不参与判断。不会清空独立召回的历史、记忆或会话。

分值依赖嵌入模型与仓库。建议先用相关和无关问题分别测量误拒和漏拒。小样本中出现过中文跨文件问题被误拒，详见[对照结果](../eval/evidence/budget/task/relevance.md)。

## 索引与证据边界

1. 每次任务检索刷新当前工作树，复用已有解析结果。查询结束时再次检查工作树与 HEAD。提交摘要按项目、提交和可见文件集合缓存。新增或删除文件可能触发重算。
2. 读取 HEAD 可达的最近 32 个提交。每个提交最多分析 16 个当前可见的文本路径，按首个父提交比较。当前已删除、被忽略或触发敏感内容过滤的文件不参与召回。支持解析且前后合计不超过 256 KiB 的文件最多列出 8 项符号变化。返回的提交数及每个提交显示的文件数由共享预算决定。每条提交证据至少保留一个已验证的文件。文件列表有省略时 `partial` 为真。
3. 历史排序结合查询词、提交说明、路径、符号和当前文件命中。历史问题可根据命中路径再补查一次。主题及正文各保留最多 240 个字符。`rationale` 来自正文首条通过筛选的非空行，可能只是一段说明。缺少动机时保持为空。摘要由主题、正文摘录、路径、增删行数和符号变化拼接，最多 2048 字节，不用生成式模型推断动机。

   开启本地模型且请求历史时（包括自动识别的混合请求），检索会尝试对查询和提交摘要编码。SQLite 按项目和提交存储向量，复用前还会比较模型、端口、命名空间与摘要内容的哈希值。每批最多编码 8 个缺失摘要，历史向量缓存不存查询。敏感摘要跳过编码。成功时 `history_semantic` 为真，提交中的 `similarity` 表示相似度，有多个有效分数且存在差异时，按分数分布选出较高的一组参与排序。仅有语义支持的提交可以进入历史结果，选择源码检索起点还需词法证据。禁用模型、模型离线、编码失败或没有候选提交时，`history_semantic` 为假，仍可使用词法和路径匹配。
4. `strength` 只使用仍有效的来源，按来源路径去重，OpenCode 同一数据库内按会话区分。用户或文档中的明确指令由中英文关键词识别，普通提问按间接证据处理。两个以上独立助手来源可增加排序分数，同一会话重复出现只计一次。明确信号优先，间接信号不加分。所有信号均受人工审批、撤销、有效期和来源状态约束。
5. SQLite 保存解析与向量数据。启用本地模型时，常驻读取端可保留一个项目的向量矩阵。追加向量按填充序号读取，结构变化时比较引用 ID 和填充序号，仅装载新绑定或改写的向量。项目或模型命名空间切换会更换矩阵。工作台在搜索开放和队列排空时尝试预热，前台请求优先。每个读取端的 FP32 向量预算最多 512 MiB，按系统或容器的内存上限与可用空间下调，无法取得总量时最多 256 MiB。可用 `MEMORA_INDEX_MATRIX_MIB` 进一步限制。超限或设置 `MEMORA_INDEX_MATRIX=0` 时使用 SQLite 扫描。详见[容量边界与回退实测](../eval/indexing/matrix.md)。

## 验证

[固定题集回归报告](../eval/evidence/budget/task/README.md)包含默认字节预算和两档 token 预算的实测数据与复核脚本。

```sh
cargo test --locked --test task_context
cargo test --locked -p memora-code --features local-model --lib warm_only_loads
cargo build --locked
python3 scripts/check_mcp.py
```

测量冷启动和复用时使用独立临时数据库，对同一工作树连续运行两次相同的查询。第一次包含建索引成本，第二次仍需验证工作树。记录构建模式、检索选项和 JSON 大小，并对照两次证据。单次运行时间不能代表其他项目的性能。

## 结构化证据实验

默认使用原有检索与证据排序。设置 `MEMORA_EVIDENCE_STRUCTURAL=1` 可为普通的索引查询启用实验路径，影响 `code.task` 和 `task-context`。修复请求沿用原路径。关闭实验只需去掉这个变量并重新启动进程。实验路径仍存在跨文件证据缺失，见[预算回归对照](../eval/evidence/budget/task/structural.md)。

```sh
MEMORA_EVIDENCE_STRUCTURAL=1 memora task-context '重试超时配置在哪里读取' --lexical --budget-tokens 4096
```

实验路径用 Tree-sitter 对校验过的文件分块，按本次候选块的词频计算 BM25。它会扩展一跳的索引关系，查找同一字段的读写位置，并依据局部依赖和 token 成本选择证据。长函数、动态派发和分支合流仍可能丢失关联。会话只缓存结构位置与成本，文件摘要改变后重新解析。

- 设置 `MEMORA_EVIDENCE_AST=0`、`MEMORA_EVIDENCE_GRAPH=0`、`MEMORA_EVIDENCE_FLOW=0` 或 `MEMORA_EVIDENCE_MMR=0` 可分别关闭结构分块、图及测试元数据、局部依赖传播或覆盖率与去重打分。AST 和 FLOW 共用解析缓存。
- 设置 `MEMORA_EVIDENCE_ROUTES=1` 可在图扩展时加入较长的调用路径。
- 词法或离线查询默认使用内置 ECDICT 扩展中文词义。设置 `MEMORA_CODE_DICTIONARY=0` 可禁用，设为 1 可在向量召回可用时也同时做词法扩展。
- 设置 `MEMORA_EVIDENCE_RERANK=1` 可让本地 BGE 模型对最多 12 个候选块重排。需要启用 local-model 和语义检索。默认关闭，调用失败时保留原始分数。
