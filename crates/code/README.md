# memora-code

`memora-code` 负责单个 Git 工作树的结构索引、向量绑定、任务排序和检索。它依赖 `memora-storage` 与可选的 `memora-model`，不依赖 `memora-memory`。跨记忆、代码与决策的结果融合由 `memora-context` 完成。[工作台宿主](../runtime/src/indexing.rs)负责项目切换、文件监听和轮询、模型进程和设备调度。所有持久状态都在本机 SQLite 中，数据库含源码片段，请按私有资料保管。

## 检索范围与刷新

解析器升级会批量删除并重新写入全文索引。显式刷新单项目库时，如果首次建库更新超过 32 个文件，或旧文件超过 32 个、过半缓存失效且本次更新超过 32 个文件，刷新会在提交前整理定义和正文两张 FTS5 表。工作台后台监听、普通保存和空刷新不自动整理，避免长时间占用前台写入所需的锁。设置 `MEMORA_INDEX_PROFILE=1` 可查看 `refresh.fts_optimize` 耗时。

已完成升级的旧库或多项目共享库可在空闲时运行一次 `memora code-index --optimize`。该命令先刷新当前项目，再合并整个数据库中 `code_terms` 和 `code_passages` 的分段。合并会占用写事务和额外磁盘空间，无需定期随保存执行。名称三元组索引、向量、分词规则和候选数量保持不变。

- 默认常驻矩阵仍计算全部点积。按定义合并正文和摘要，保留最接近的 1,536 个定义以及已有词项、精确名称和显式位置候选，再为相关文件计算模块相似度。显式模块检索、正文精排和 SQLite 流式路径不使用该裁剪。定位问句的 action 和 anchor 相似度复用同一份常驻矩阵，不再为这些附加查询从 SQLite 流式读取全部向量。矩阵未启用时仍走原来的全表扫描。
- 词项检索默认走与 FTS5 对齐的 MAXSCORE 剪枝；`MEMORA_MAXSCORE=0` 或 `--no-maxscore` 回退到完整 FTS5 匹配。定义和正文仍分别保留前 150 和 600 条。
- 文件级证据在结果页截断前聚合。调用、导入和测试邻接进入主排序，但不把一跳之外的新符号写入结果页。工作区若提供 `index.scip`，刷新时用 SCIP 引用升级未解析调用；`MEMORA_SIDECAR=lsp` 时再尝试 rust-analyzer / typescript-language-server / gopls，失败则保持 Tree-sitter 图。
- 常驻向量在不少于 4096 行时改用 int8 量化与分区探测，再用原始 FP32 重排；`MEMORA_INDEX_ANN=0` 恢复全量点积。
- 自然语言排序考虑明确的语言名、唯一标识符、数值与周围词项。多个嵌套方法共同命中时，包含它们的函数也能获得支持。语言偏好只调整排序，其他语言仍可返回。
- 工作台接收文件事件，合并 35 毫秒内的连续保存。每两秒仍会检查 Git 清单与文件状态。同一次监听中，Unix 文件的设备号、inode、修改时间、大小、非整秒 ctime 和库内摘要都一致时可跳过重复读取。显式刷新、重新打开和其他平台仍读取文件。命中时仍核验当前 Git 可见性和文件内容。
- 小批替换沿用原有导入绑定时，按新旧定义名、修改文件的调用点、别名和转发证据重新解析受影响的调用。目录摘要只重新汇总受影响的祖先目录，并保留同目录其他文件的贡献。新增或移除源码、导入或实现关系变化、清单变化以及超过 32 个源码文件的替换会触发全项目重新链接。
- Go 支持函数、方法、类型、接口与常量声明。支持同目录顶层调用和同一已跟踪 `go.mod` 下的显式包调用。没有可用模块声明时，显式导入可按目录后缀唯一匹配本地包。包的文件级代表按路径稳定选择，优先非测试文件，模块内调用单独解析到定义。`code-deps` 的 Go 依赖只展示存在已解析调用的文件。外部包、动态分派、构建标签和 `replace` 规则未解析。
- Markdown 与 MDX 仅进入独立的 SQLite FTS5 文本索引。命中需要核对当前文件内容和行号。建议用文件名或短原文片段，最多 12 个分词。文档不占用代码摘要队列。
- SQL、COBOL、GraphQL 与 Protobuf 走 Tree-sitter 结构索引。SQL 提取表、视图、函数、过程、触发器、索引、schema、类型和 CTE，并记录调用与表引用。COBOL 提取 `PROGRAM-ID`、`SECTION`、`PARAGRAPH`、顶层 `FD` 与 `01` 记录，并把 `COPY`、`CALL`、`PERFORM` 记为导入或调用。GraphQL 提取类型、接口、联合、枚举、输入、标量、指令、操作和片段，并记录 `implements`、类型引用和片段展开。Protobuf 提取 message、enum、service、rpc 与 oneof，并记录 `import` 以及字段和 RPC 请求/响应类型。
- 空库的首条名称匹配可附带声明预览，仍标为 `text`。默认查询只有在名称唯一、非生成代码、没有额外定位线索且首个结果通过当前文件校验时才跳过模型。显式模块或正文精排保留原检索流程。

```mermaid
flowchart TB
  subgraph host["工作台宿主 · crates/runtime/src/indexing，HTTP 适配在 src/web.rs"]
    open["桌面或 Web 打开项目、检测变更"]
    pool["后台批量队列与按需正文队列"]
    route{"查询时 GPU 忙且 CPU 辅助进程可用？"}
    cpu["CPU 查询 · 暂停领取后台批次"]
    helper["CPU 辅助批量推理"]
    gpu["主服务 · 支持时使用 Metal"]
    web["Web 查找代码"]
    mt["可选 CPU 本地中译英"]
    first["原文结果立即返回"]
    keep["保留原文结果"]
  end
  subgraph core["memora-code"]
    git["已跟踪文件减去 Git 忽略项"]
    key{"工作树内容是否变化？"}
    blob{"同仓库 Git Blob、内容摘要、语法和提取版本命中？"}
    parse["Tree-sitter 并行解析与分块"]
    bind["事务更新路径、符号、调用和导入"]
    docs["同仓库、同路径、同 Blob 共享定义、片段和标识符全文索引"]
    pos["按内容切段 · 只写缺失的正文 Trigram 段"]
    index["SQLite · BM25、位置 Trigram、结构关系"]
    queue["复用向量 · 缺失摘要按文件轮转、同层 PageRank"]
    vectors["校验作用域与输入后提交向量"]
    matrix["常驻矩阵或 SQLite 扫描"]
    rank["原文混合排序与可见性校验"]
    english["英文独立词项检索"]
    verify["用新 Git 清单复核首屏文件 · 复用重复候选"]
    rrf["按文件 RRF 融合并保留原首位"]
  end
  open --> git --> key
  key -->|新增或修改| blob
  key -->|删除或忽略| bind
  key -->|未变| queue
  blob -->|复用解析产物| bind
  blob -->|未命中| parse --> bind
  bind --> docs --> index
  parse --> pos --> index
  bind --> index --> queue --> pool
  pool -->|批量或按需| gpu
  pool -->|积压且空闲| helper
  helper --> vectors
  gpu -->|索引批次| vectors --> matrix
  web -->|原文| rank
  web -->|有向量| route
  route -->|是| cpu
  route -->|否| gpu
  cpu -->|失败或超时| gpu
  cpu -->|查询向量| matrix
  gpu -->|查询向量| matrix --> rank
  index --> rank --> first
  rank -->|前八条缺失正文| pool
  web -->|中文且已配置| mt --> english --> verify --> rrf
  first --> verify
  first -->|未配置、超时或不可用| keep
```

- [工作树与解析缓存](src/blob.rs)按实际工作区字节计算 Git Blob ID 和 BLAKE3，包含未提交修改。同一数据库内的关联工作树共享解析产物和正文位置表。路径、依赖边和搜索结果按项目重建。没有索引时可先查字面行。
- [全文索引复用](src/postings.rs)还要求相对路径一致，因为 BM25 文档包含路径词项。不同工作树的符号和片段指向同一批不可变文档。当前工作树若仍持有自己的文档，查询直接按 rowid 定位；若存在共享引用，则用项目列和表达式索引先限定作用域，再映射到本地符号。修改、改名或忽略文件只解除当前工作树的引用。最后一个引用删除时回收文档。删除供体后仅剩一棵树时，剩余投影仍走共享映射。标识符使用 FTS5 trigram。项目摘要、调用关系、向量绑定和可见性仍按工作树管理。
- [正文位置索引](src/trigram.rs)按片段内容选择段边界，每段最多 64 个片段。段内每六字节采样一次，三字节词项和两字节位置合计五字节。至少八字节的查询检查六种对齐并核对原文。编辑时只写同仓库缺失的段。旧位置表在项目首次刷新前仍可读，提取版本变化会触发该项目重建。
- [向量队列](src/automatic.rs)优先处理交互、变更和近期文件。默认只批量生成符号与模块摘要。冷启动先按文件顺序覆盖每个文件的首个符号，PageRank 只在这之后重排剩余符号。批次大小由延迟预算决定，不再只看 3,000 字节和 768 字节两档。`MEMORA_INDEX_PROFILE=1` 按摘要、模块、正文和查询记录字节、token、批大小、等待和推理耗时。已有正文参与后续查询。按需正文不阻挡任何就绪阶段。CLI 的 `code --refine` 可尝试在当次查询等待最多 16 个正文向量，详见[精排对照](../../eval/indexing/refinement.md)。阶段、阈值和回退见[渐进就绪](../../docs/progressive-indexing.md)。
- [设备路由](../runtime/src/indexing/router.rs)只用于工作台托管的模型。CPU 查询预算 180 ms，辅助服务失败后回到主服务。模型不可用时仍可查词项。macOS 常驻矩阵调用 Accelerate。独立 MCP 需显式启用 `mcp --code`，可复用矩阵。单次 CLI 直接读取 SQLite。两者均不借用工作台 CPU 端口。
- [中文扩展](../runtime/src/indexing/translate.rs)由 Web 界面分两次请求。配置可信的绝对路径 `MEMORA_MT_PYTHON` 和 `MEMORA_MT_ZH_EN` 后重启宿主。前者指向已安装 `ctranslate2` 和 `sentencepiece` 的 Python，后者指向本地 OPUS-MT zh-en CTranslate2 模型目录，含词表和 `source.spm`、`target.spm`。无自动下载。只向翻译进程传入问题。原文检索与翻译并行，英文只查词项，并使用与首屏相同的 BM25 排序。扩展请求重新获取 Git 可见文件清单，校验首屏与英文候选共用文件的摘要。重复命中直接沿用首屏片段和调用关系。两路按文件去重后以权重 1 和 0.75、常数 5 融合。300 ms 预算从翻译入队起算，只限制等待译文的时间。已经收到的有效译文会继续做英文检索和融合，即使它在截止时刻附近或刚过截止时刻到达。已经完成的有效融合结果不会因为越过墙钟而被丢弃。截止后仍未到达的译文不再等待，首屏保持不变，不强制中断在途计算。


## 修订图、语义 diff 与影响分析

`GitRepo` 只读提交、父提交、路径 diff、任意 ref 上的 blob 和共变历史。`compound-v1` 符号 ID 在换行和函数体编辑后保持不变。`commit` 与 `diff` 解析修订 diff 所需的 blob，跳过 `vendor/`，把解析产物写入按 parser version、语言和 blob SHA-256 寻址的 SQLite 缓存，输出实体级 `ChangeSet`。解析覆盖 Rust、JavaScript、TypeScript、Python、Go、Java、Kotlin、C、C++、SQL、COBOL、GraphQL 和 Protobuf。递归函数改名只掩码声明名和递归调用目标。跨文件移动并改名在规范化结构哈希唯一匹配时记为 `moved`。trait、impl 和 class 方法在 diff 输出中保留 `T::f`、`S::f` 或 `Class.method` 限定名。索引持久化 `CALLS`、`IMPORTS`、`USES_TYPE`、`IMPLEMENTS`、`READS_FIELD` 和 `TESTS`。`neighbors --relation` 接受上述类型以及 `ALL`。`impact` 沿已解析调用、导入、类型消费、实现者、字段读取、HTTP 路由、测试和同文件兄弟符号扩展，默认深度 2，并给出图支持的 `dependents_count` 与风险分。分析 `score_risk` 时会列出 `FileChange` 与 `RiskScore` 这类类型使用。调用解析会结合接收者类型、局部绑定、字段、构造返回值和 trait 实现，把 `obj.method()`、`self.method()` 与 `Type::method()` 连到定义。`snapshot` 导出 `file`、`external`、`symbol` 和 `relation` NDJSON，并在 header 中给出各关系计数、`calls_resolved` 与 `resolution_rate`；未解析的外部或内建调用记为 `unresolved_call` 诊断。`symbols` 和 `edges` 导出 NDJSON。`health` 对照工作区与 SQLite 报告未索引、解析失败和过期文件，`capabilities` 报告语言、关系和功能。单文件且仅函数体变化时，刷新只重解析该文件并重连受影响边。夹具与真实仓库评测见 [semantic-diff.md](../../eval/graph/semantic-diff.md) 和 `python3 scripts/eval_graph.py`。

交互式 `def`、`explain`、`neighbors` 和 `impact` 支持 `--head <revision>`。这条路径直接读取 `RevisionGraph`，不会刷新或读取工作树索引，结果包含 `view: "committed_tree"` 和解析后的完整提交 SHA。未传 `--head` 时结果标记为 `working_tree`。

`snapshot`、`symbols` 和 `edges` 支持 `--profile full|fast|syntax-only`。输出 header 和 summary 会声明 `profile`、`profile_limits`、`relation_set` 与 `skipped_relation_families`。`full` 保留全部已实现关系，`fast` 保留高精度调用和边界/资源关系，`syntax-only` 在工作树和提交视图中直接构建文件与符号清单，输出 `DEFINES` 和同文件的 `CONTAINS` 结构关系，跳过语义提取、链接和 Git 历史扫描。提交视图为语法清单和完整图使用独立缓存。

三条导出命令都接受可重复的 `--ignore-file` 和 `--include-file`。规则文件的相对路径以项目根目录为基准。MCP 对应参数为 `path_rules.exclude` 和 `path_rules.include`。工作树导出按当前 Git 跟踪清单选文件，再应用规则。包含规则可以恢复被 Git 忽略或额外规则排除的跟踪文件。带路径规则的 `full` 和 `fast` 导出在独立索引中解析选中的文件。

详见[宿主架构](../../docs/architecture.md)和[分阶段实测](../../eval/indexing/scheduling.md)。

各方案的实测收益、退化与选择依据见 [Pero 索引与检索算法复盘](../../docs/pero-indexing-retrospective.md)。

## 架构分析与社区演进

Graph Studio、CLI 和 MCP 共用 `memora_code::architecture`。架构分析基于指定提交的解析关系，将已解析的跨目录调用和导入投影为带权图。Louvain 式聚类可调整 resolution、歧义关系权重和高连接节点排除百分位。目录依赖计数、代表目录和循环依赖证据均来自原始有向关系。

同一提交、路径策略和分析参数可直接读取 SQLite 中的架构投影。打开新提交时，沿有界的第一父提交历史寻找已有分析，拓扑相同则复用社区划分，拓扑变化则重新聚类，并根据目录成员重叠进行一对一社区 ID 继承。缓存由解析器版本、分析实现、路径策略、参数和 Git 树标识约束，损坏缓存会重新计算。未经缓存的历史修订无需提前构建。

```sh
memora code architecture --head HEAD --format summary
memora code architecture --head HEAD --format markdown --output architecture.md
memora code architecture --head HEAD --wiki ./architecture-wiki --format summary
memora code architecture --head HEAD --resolution 1.2 --ambiguous-scale 0.3 --exclude-hubs-percentile 99
memora code path Caller Callee --head HEAD
memora code outline src/main.rs --head HEAD
memora code callers SYMBOL --head HEAD
memora code pr-overlap --base MAIN_SHA --head PR_1_SHA --head PR_2_SHA
```

Wiki 导出在指定目录下按提交和拓扑指纹创建索引及社区页面，包含跨社区依赖图和目录循环证据。MCP 的 `code.architecture` 返回有界概览，也接受 community ID 查看成员和边界关系。其他新增工具为 `code.path`、`code.outline`、`code.callers` 和 `code.pr_overlap`，均通过 `mcp --code` 的现有发现流程启用。

路径查询默认沿调用方向，允许显式指定其他关系或双向搜索，返回每跳真实来源与最弱置信度。路径、文件大纲和调用点复核共用修订导航索引，首次缺失索引时从完整修订图构建，后续查询按需读取 SQLite。Caller 查询提供 AST 未解析的同名调用点供复核。PR 对照要求共同的本地 Git base，依据语义 diff、文件变更、社区和直接依赖交集生成风险证据。社区 ID 继承和 PR 重叠不代表已确认的业务边界或 Git 合并结果。
