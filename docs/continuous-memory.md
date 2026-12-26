# 持续记忆

[路线图 #249](https://github.com/phodal/memora/issues/249) · [领域边界](source-memory-context.md) · [任务上下文](task-context.md)

同一仓库的两个工作树可以复用一条已审核规则。规则由创建它的工作树管理，接收方按自己的代码重新检查适用性。后台维护进程可以独立更新已选来源、发现可疑的规则组合，并留给人审核。

## 当前实现

```mermaid
flowchart TB
    A["选中的会话与项目规则"] -->|增量导入| S["Source 原始资料"]
    B["本地维护计划"] -->|定时扫描| A
    B -->|可选| I["当前工作树代码索引"]
    S -->|显式提议或本机模型整理| P["Memory 待审规则"]
    W["手写规则与作用域"] --> P
    P -->|人工批准| M["已采纳规则"]
    M -->|当前工作树可见的规则| Q["重复、条件变化、疑似冲突"]
    Q -->|核对引用与代码| R["复核建议"]
    R -->|确认引用和版本后人工批准| M
    Q -->|未决冲突只显示引用| C
    M --> G["目录私有或同仓可见"]
    G --> D["当前工作树适用性检查"]
    D --> C["Context 按任务预算选择"]
    I --> C
    M -->|历史主张| V["历史回归疑点与测试建议"]
    I -->|检查当前语法| V
    H["已确认 Checkpoint"] -->|独立任务的验证与失败记录| K["Skill 预览"]
    K -->|确认摘要| L["本地安装与使用回执"]
    M -->|可选依据| F["独立审核的个人或组规则"]
    F -->|修订、目标、渠道授权| C
    C --> E["CLI、MCP、Hook"]
```

### 在同仓工作树复用规则

在主工作树的 Git 根目录执行。下例假设两个工作树使用相同的本地数据库。自定义数据库时，两边均需在子命令前传入相同的 `--db` 绝对路径。

```sh
id=$(memora store 'When retrying payment, preserve the idempotency key.' \
  --scope repository --kind constraint)
memora explain "$id"
memora review "$id" approve
```

切到已有的 linked worktree 执行以下命令。

```sh
memora recall payment
memora task-context payment --sources approved_memory --lexical
```

- 默认 `--scope worktree` 保持目录隔离。历史记录、扫描到的原文和 Agent 写入的提案不会自动扩大范围。仓库级规则也必须先批准。
- 通过共同的 Git 元数据目录和工作树的双向登记识别同仓关系。相同远端的独立克隆没有共享权限。仓库迁移或重建后应重新核对身份。非 Git 根目录显式请求仓库范围会报错。
- 同一 topic 有当前工作树的有效决定时，优先使用本地决定。共享规则绑定了代码位置时，接收方按自己的文件和符号检查。代码漂移会将其从默认结果扣留。
- 接收方的 `explain` 隐藏原始证据、审核者、观察记录和后继记录。审核、撤回在原工作树执行。例如 `memora review "$id" revoke`。接收方下一次召回重新检查有效性。
- 同仓复用不向其他仓库授予读取权限。跨项目共享需独立授权。

本地小模型如果经常把数组或数字写成字符串，可使用 `memora mcp --tool-profile lean`。该模式只向模型展示 `memory.recall` 的必填字段 `task`。需要文件、符号、共享授权或预算参数时选择默认模式。服务端仍严格检查参数类型。

### 将一条规则授权给另一个项目

同一数据库内的个人经验和项目组约定有独立的正文与审核记录。以下示例从创建规则的项目执行。先将 `target` 指向实际目录。文件系统路径只用于本机选择目标，Git 目标的授权适用于该仓库的所有已验证工作树。

```sh
target=../billing-client
rev=$(memora shared propose '发布前先在隔离副本演练回滚。' \
  --when 发布 --topic release.rollback --group billing)
memora shared list
memora shared review "$rev" approve
memora shared join billing "$target"
memora shared grant "$rev" "$target" cli
memora --project "$target" recall '检查发布方案' --shared
memora shared withdraw "$rev" "$target" cli
```

- 省略 `--group` 创建个人规则，可跳过 `join`。两种作用域都要显式授权给目标和渠道。移出项目组用 `shared leave billing "$target"`，重新加入后需要重新授权。目标离线时可从 `shared list` 查出授权 ID，用 `shared withdraw-grant <授权ID>` 撤销。
- `--when` 按不区分大小写的子串匹配任务、文件或符号。可重复使用 `--support <本项目记忆ID>` 固定批准版本。撤回原依据后即使重新批准，旧授权仍不可用。用 `--replaces <共享修订ID>` 提交新修订，批准后需独立授权。用 `shared review "$rev" revoke` 停止整个修订的交付。
- CLI 使用 `recall --shared`，MCP 使用 `memory.recall` 的 `shared: true`，Hook 使用 `hook --shared pre-edit` 或 `hook --shared post-failure`。授权渠道分别为 `cli`、`mcp` 和 `hook`。这些开关只控制本节单独撰写的规则。工作台已授权的跨项目摘要沿用原渠道设置，不需要额外开关。
- 本地规则已命中、因代码漂移暂缓交付或超出预算时，不回退到共享规则。工作台授权摘要优先于本节规则。单独撰写的规则中，同一 topic 的组约定优先于个人经验，同级有不同正文时暂缓交付。共享规则受同一任务预算约束，以作用域和不透明引用标记，只有选中的条目计入本地回执。录入时请自行去除敏感细节。Agent 看不到原始会话、支持记录或项目组名。
- 当前由人撰写可共享的最小表述。当前共享流程不自动归纳多个项目的原文。跨设备传输需要单独使用下文的 Git 同步命令。

### 跨设备同步组规则

```mermaid
flowchart TB
    A["发送方批准的组规则"] -->|team push| R["Git 每条规则独立引用"]
    A -->|撤回后 team retract| T["撤回版本"]
    T --> R
    R -->|team pull| D{"接收方核对版本"}
    D -->|修订或撤回| X["停用上次接收的版本"]
    D -->|有新正文| P["本地待审与冲突提示"]
    P -->|人工批准| G["本地项目组"]
    G -->|加入项目并逐渠道授权| C["任务召回"]
    M["本地记忆的审核和健康变化"] -->|显式启用| E["仅元数据的事件队列"]
    E -->|webhook flush| H["签名 HTTP 请求"]
```

以下两端都需要配置指向同一个可信 Git 仓库的远端。远端名 `team` 仅作示例。请先检查共享正文和适用条件中有无内部信息。

```sh
# 发送方，使用上文已批准的组修订
memora team push "$rev" --remote team

# 接收方，检查 changes 中的 pending 和 conflict，再核对 shared list
memora team pull --remote team --group billing
memora shared list
memora shared review "$pending" approve
memora shared join billing .
memora shared grant "$pending" . cli
memora recall 发布 --shared

# 发送方若需撤回
memora shared review "$rev" revoke
memora team retract --remote team
# 接收方再次运行 team pull 同步撤回
```

- 仅传送已批准的组修订、版本和必要的契约字段。个人规则、本地授权、原会话和依据不进入包。接收方自选本地组，不能直接转发导入修订。
- 对比 Git 引用，只拉取有变更的规则流，每条变化的流需要取回其历史。默认每批 32 条，返回 `more` 时继续拉取。同一引用遵守版本顺序并校验祖先关系，发送失败可重试。远端 ACL 由团队负责。
- 接收到替换或撤回时立即停用旧版本。新版本要重新批准和授权。接收端离线时不会立即获知撤回。撤回不会清除 Git 历史，切勿用它传递密钥。

### 控制自动提炼集合

```sh
memora curate --limit 96 --per-topic 2
memora curate --limit 96 --per-topic 2 --apply
memora curate --reset
```

默认预览已批准的自动提炼模式和模型摘要。按绑定文件、主题或摘要标题分组，在总预算内每组优先保留一个带条件的例外，再按依据、反馈、Checkpoint 和生命周期评分选择普通条目。选项只影响本项目默认召回，不会删除原文。手写和固定的记忆不占配额。应用后通过再次应用或执行维护刷新集合。

### 查跨仓调用和测试

```sh
memora graph contracts --peer ../client --peer ../worker
memora graph contracts --base HEAD~1 --peer ../client
```

从提供方 Git 根目录运行，每次只读取明确指定的最多八个消费方。使用已提交源码，在返回前复查各仓库 HEAD。移除仓库或运行期间变更 HEAD 会导致本次查询失败。未提交改动不在本次分析内。结果不写入长期关系图。

- HTTP 匹配常见路由与请求函数的字面量方法和路径。GraphQL 匹配独立文档的根操作类型和顶层字段。消息匹配发布和订阅使用的字面量通道。匹配提供阅读线索，不能证明运行时一定连通。同名路径可能属于不同服务，动态拼接、跨文件注册和间接路由可能漏报。
- 指定基线时只列出仍有消费方引用的新增、变动和删除。比较声明及能定位的同文件处理函数。旧位置见 `previous`，当前提供方位置见 `provider`。沿可解析的调用边反查候选测试，每处最多八条，不自动运行测试。每仓 `skipped` 表示读取或解析跳过数，`truncated` 表示契约关联或位置超出返回上限。

### 发送签名事件

```sh
memora webhook configure https://receiver.example.invalid/memory
memora webhook status
# 通过本地密钥管理器向当前进程提供 MEMORA_WEBHOOK_SECRET
memora webhook flush
memora webhook disable
```

默认关闭，无历史回填。启用后，审核进入 active 产生 `recorded`，撤回或被替代产生 `retracted`，现有生命周期快照的健康、漂移或冲突状态变化产生 `refreshed`。只在显式 flush 时发送，每次最多 32 条，失败保留队首，接收方按事件 ID 去重。disable 会丢弃待发队列。端点须使用 HTTPS，纯 HTTP 仅限回环 IP。禁止重定向、URL 凭据和查询参数。

请求 JSON 只含 `id`、`memory_id`、`event` 和 `created_at`。发送端从环境读取至少 32 字节的共享密钥。接收方应校验 `Memora-Timestamp` 的时间窗口，再用原始字节计算 `HMAC-SHA256(secret, timestamp + "." + body)`，与 `Memora-Signature` 中 `sha256=` 后的小写十六进制摘要做恒定时间比较。确认持久化后返回 2xx。

### 从表格和幻灯片定位资料

```sh
memora knowledge build
memora knowledge query '幂等策略' --candidates
```

将 XLSX 和 PPTX 放入项目文档目录。可见工作表文本和幻灯片段落以待审概念进入知识库，来源包含 `交易策略!C7` 或 `slide-1-p1` 等位置。跳过隐藏工作表、隐藏行列、公式单元格和隐藏幻灯片，不读取演讲者备注、不访问外部关系、不执行公式。资料不会自动变为已批准的项目规则。

### 从历史检查当前代码

```sh
id=$(memora store '在 pay.rs 中保留 `if cancelled { state.key = fresh(); }`')
memora review "$id" approve
memora review --against-memory cancelled
memora review --against-memory --sessions --include-deleted
memora review --against-memory cancelled --location-only
```

评审读取当前工作树里的已跟踪文件，包含尚未提交的修改。可以通过绑定的代码位置或正文中唯一的文件路径定位。建议把历史表达式放在反引号内。默认只看当前目录及同仓可见的已审核规则。`--sessions` 还会检查本项目已导入、仍有效的原始会话。报告中的记忆 ID 可用 `explain` 核对，会话 occurrence 可用 `session` 核对。

检查覆盖简单赋值、显式的 if 条件和变量加字符串后缀被固定文本取代的情形。`--include-deleted` 还检查缺少写入但仍有字段引用的位置。每条疑点给出历史期望、当前文件行、置信等级和测试建议。`--location-only` 隐去代码及建议，便于盲测。不会执行测试或改动评审状态。

文件缺失、解析失败、多处赋值、疑似变量更名等情况可能计入 `inconclusive`。每类历史最多检查最近 4096 条及 8 MiB，最多比较 128 个文件，每个文件 32 个主张。结果最多 50 条疑点。达到上限时检查 `truncated` 和 `warnings`。空结果不能证明不存在回退。

### 将重复验证提炼为 Skill

```sh
memora patterns run
memora patterns skills
# 核对目标、历史成功与失败记录、Markdown 后，换成实际 ID 和摘要
memora review "$id" approve
memora patterns skills "$id" --install "$digest"
memora patterns skills "$id" --record "$new_checkpoint"
```

同一被跟踪文件需要至少两个独立任务的已确认原生 Checkpoint，且同一验证命令在两个任务的最后记录中均通过。按工作项区分任务，缺少工作项时使用唯一的会话 ID。重复保存同一会话不增加独立样本数。使用现有 `checkpoint create` 的 `--file`、`--session`、`--validation 'test:passed:cargo test retry'` 等参数记录实际结果，通过 `checkpoint review <id> --approve` 确认。命令需符合受支持的测试或检查命令形式。多条不同的成功命令不能当作同一次重复验证。

预览中的 `steps` 按验证时间和记录编号排列，至少两个独立任务必须支持同一段连续验证顺序。仅有两次相同命令集合、顺序相反或中间有未知结果时，不会据此生成 Skill。`recoveries` 记录同一任务中失败后紧接的已通过检查。每一步都带 Checkpoint、验证编号、命令和结果。遇到不安全命令、未知结果或目标不匹配时中断推断。比如全量测试失败后，某个定向测试通过，只能证明这一步通过，原失败还需单独验证。不会从未记录的编辑过程推测修复步骤。

安装前再次检查候选、证据和预览摘要。只在本项目 `.agents/skills/<名称>/SKILL.md` 新建文件，拒绝符号链接和已有文件。后续用新的已确认 Checkpoint 记录该版本的使用结果，同一 Checkpoint 只计一次。记录反映用户确认的检查结果，Memora 不执行保存的命令。修改或撤回来源后，已安装的本地文件仍需人工维护。

### 找出已批准规则中的矛盾

```sh
memora lifecycle sweep
memora reconcile
# 将 1 换成上一步输出的比较 ID，和记忆 ID 分开使用
memora reconcile --inspect 1
# 仅在确认这一对可以共存时执行
# memora reconcile --dismiss 1
```

审批前可使用 `memora reconcile --pending <记忆ID>`。它只读比较本项目的一条待审提案和当前工作树可见的已批准规则，按措辞和同名主题提示关联，不触发降权或排队。

比较只使用本工作树可见的记忆和同仓授权的有效规则。同一主题下，两个工作树都发布了仓库规则时，两条规则可以互相复核。普通召回仍优先选择本地规则，私有的本地覆盖也会在复核时屏蔽外部同主题规则。

比较会识别中英文规则中保留或更换的对象。例如，支付重试时「沿用原幂等键」和「使用全新的幂等键」可能冲突，「生成新的追踪 ID」则可以共存。若另一条规则只提到「新键」，需要同名主题或共同的任务描述来支持关联。带例外的简称会提示 `condition_change`，其余有依据的简称只提示 `related`。仅凭简称不会阻断交付。该方法只提取首个可识别的动作对象，复杂并列句仍需人工核对。

比较记录按本地项目、两条规则及其修订去重。接收方只检查公开的规则和当前工作树的适用性，不会读取对方私有来源。离线比较按中英文词项和主题建立倒排表。重复和条件变化候选每个词最多回看 64 条。无条件冲突另按动作方向和肯定、否定建立索引，避免被中间的同主题记录挤出。交付前会检查召回候选和全部可见规则之间的冲突，即使另一条规则没有命中查询。有本地嵌入缓存时，另取最多 512 个短文本向量，在相同权重空间中回看最多 64 个邻居，正文摘要必须匹配。该步骤不调用模型。规则根据措辞、否定、动作方向和条件标记提出复核问题。限定条件可能解释表面的冲突，系统不会据此选定赢家。离线规则仍可能误报、漏掉同义改写或跨语言冲突。

| 结果 | 操作 |
| --- | --- |
| `related` | 语义接近但证据不足，只供核对，不能将其判为冲突 |
| `duplicate` | 比较各自依据，必要时人工撤回冗余记录 |
| `condition_change` | 检查例外是否仍有效。两条规则也可能适用于不同场景 |
| `possible_conflict` | `reconcile` 列出待复核的一对规则。`lifecycle sweep` 只给本项目拥有的规则写入生命周期状态。未决冲突的正文暂缓交付 |

例如 A 批准「保留原幂等键」，B 批准「生成新幂等键」。如果两条都适用于当前代码并识别为冲突，CLI、MCP、任务上下文、Hook 和工作台自动召回显示类似 `[conflict #1 / #2]` 的提示。提示最多列出四对，受交付预算约束。自动召回会先为冲突提示预留文本预算。Context Pack 在 `coverage.gaps` 保留冲突编号，连必要提示都放不下时返回预算错误。无需先运行后台扫描。撤回或代码漂移后，下一次查询重新判断。只有一方带条件时优先提示核对条件，不会自动把例外当作无条件矛盾。

`--dismiss` 仅忽略本工作树当前两个版本的组合，保留原规则，允许两条重新进入候选。需要修订时，回到规则的原工作树，用 `memora store '完整的新规则' --replaces 旧记忆ID` 提出替代，核对作用域和例外后再批准。跨工作树共享的新版本需要显式指定 `--scope repository`。

**可选的本机模型预览**。在确认本机服务可以读取这些资料后执行 `memora reconcile --inspect 1 --chat-port 8080`。先比较两条主张。模型返回证据不足时，按需加入已绑定、允许读取的小文件及相关提交中的代码，再尝试提案固定的原始资料。每阶段最多请求一次，证据 JSON 总量上限为 24 KiB。仅使用回环地址，服务本身的外发策略由运行者控制。

响应需引用两条主张的原文。撤回和修订还要引用代码、提交或原始资料。修订的每一行必须逐字来自引用，并保留识别到的条件。缺失引用、捏造例外或删除条件时返回 `insufficient`，不展示无依据的修订。引用一致不能证明推断正确。输出为预览，不会创建或批准替代记录。

### 将有依据的建议送审

```sh
# pair 是比较编号，target 是本工作树拥有的目标记忆编号
memora reconcile --inspect "$pair" --chat-port 8080 --stage-for "$target"
memora reconcile --suggestions
# 核对目标、原文和引用后，选一项
memora reconcile --approve-suggestion "$suggestion"
# memora reconcile --reject-suggestion "$suggestion"
```

暂存需要显式指定本机模型和目标。确认后按建议保留两条、替代指定目标或撤回指定目标。替代沿用目标作用域、主题、有效期和代码锚点。仓库级修订只能逐行复用已共享的原文，其他措辞须重新显式提议。并发送审同一版本时只展示实际落库的建议。确认前重新核对版本、代码锚点哈希和可用证据，过期建议标记为 `stale`。拒绝只影响本次建议，冲突仍会被拦截。同一目标和证据再次送审时复用原结果，证据变化后可以重新提出建议。后台不自动调用模型决定取舍。

### 启动后台维护

```sh
memora init --sources code,project --seconds 300 --daemon
memora status
memora doctor
memora daemon stop
memora daemon once
memora daemon start
```

`init` 保存当前项目的计划并执行首次维护。默认不启动后台进程。修改计划前先停止原进程。后续命令使用相同的项目、数据库和 home。进程锁阻止两个维护任务同时运行，停止请求让当前轮次先结束。该进程独立于工作台运行。默认不注册登录项。明确需要重启恢复时，在稳定的可执行文件路径下执行 `memora daemon autostart`。macOS 写入用户 LaunchAgent，Linux 写入 systemd 用户服务，下次登录时运行 `daemon resume`。正常使用系统用户主目录时才由系统加载。其他平台可自行调用 `daemon resume`。它只恢复退出前仍启用的计划，`daemon stop` 后不会自行重启。用 `daemon autostart --remove` 移除登录配置，停止当前进程仍需 `daemon stop`。

| 选项 | 范围 |
| --- | --- |
| `--sources code` | 刷新 Git 跟踪文件及派生图 |
| `--sources project` | 仅扫描 AGENTS.md 和 .agents/skills 项目规则 |
| `--sources codex,claude,cursor,qoder,pi,opencode` | 按来源所有者选取现有采集器，包含各自支持的项目规则、笔记或会话。取消选择不会清除历史资料 |
| `--idle-seconds 120` | 后台轮询在本项目最近一次 MCP 调用、local 或 chat 审核等活动后等待 120 秒。默认 0。状态中可查看 deferred_until。首次运行和手动 once 不等待 |
| `--archives` | 包含选中来源支持的归档会话 |
| `--patterns` | 从项目已有记录中提炼重复模式，保持待审 |
| `--scan-limit 128` | 每轮最多导入的来源文件数。仍发现完整清单，避免将未轮到的文件误判为删除 |
| `--pattern-limit 32` | 每轮最多处理的模式候选数 |
| `--review-limit 256` | 每轮最多复查的可见规则数。与较早的规则比较时，按较大 ID 归属分页 |
| `--model-limit 12` | 一次模型整理最多发出的未缓存生成请求数。设为 0 禁用。到达上限只缓存中间结果，在下次允许整理时复用，保留现有简报 |
| `--project-chat-port 8080` | 授权本机模型整理该项目已导入的全部适用资料，包括此前导入的资料。每 24 小时最多尝试一次整理，一次整理可包含多次模型请求 |

`status` 的 `maintenance.result` 中，`used` 显示用量，`deferred` 给出推迟原因，`next` 保存下一轮的文件和模式偏移及上次检查的规则 ID。进程中断后从上次记录的进度重试。单个文件解析失败时保留错误并前进到下一页，扫描绕回后重试该文件，其他阶段保持原进度。预算限制实际导入、模式落库、规则复核和推理次数，不能限制全量目录发现、代码索引和候选检索的耗时。

`status` 显示最近尝试、最近成功、错误、有效来源和待审数量。源文件解析失败时，修复来源后可等待下一轮或停止进程后运行 `daemon once`。手动 `scan` 和工作台同步仍使用自己的来源范围。

## 验证

```sh
cargo test --locked --test repository_memory --test memory_reconciliation --test conflict_delivery --test maintenance_cli
cargo test --locked --test historical_review --test shared_cli --test skill_cli
cargo test --locked --test team_cli --test contracts --test curation
cargo test --locked -p memora-knowledge --test office
cargo build --locked
python3 scripts/check_mcp.py
python3 scripts/check_reconcile.py
python3 scripts/check_consolidation.py
python3 -B eval/continuous/conflicts.py target/debug/memora
python3 scripts/check_webhook.py
```

MCP 脚本通过同一 stdio 进程验证批准、代码漂移、恢复和撤回。调和脚本使用模拟回环服务检查请求阶段和错误处理。Webhook 脚本独立验签并检查失败重试。另见[配对验收与本机模型、OpenCode 实测](../eval/continuous/README.md)。
