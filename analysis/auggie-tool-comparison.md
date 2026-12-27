# Auggie 与 Memora MCP 工具对照

日期：2026-12-26

## 结论先行

Auggie 的强项是把代码库检索作为统一入口，并提供 MCP 工具延迟发现和可隔离的 subagent。Memora 的强项是项目决策、批准记忆、会话交接和 checkpoint 这些持久上下文。组合时应让 Auggie 处理通用代码探索，让 Memora 只处理已确认的项目知识和跨会话状态，避免两边同时做相同的代码定位。

## 工具机制

| 方面 | Auggie | Memora |
| --- | --- | --- |
| 代码上下文 | Augment Context Engine 通过 `codebase-retrieval` 暴露 MCP 代码检索 | `code.context`、`code.search`、`code.task`、`code.read` 提供源码、测试、文档、历史和批准规则检索 |
| MCP 初始工具 | 默认显示各 MCP 的工具。可开 MCP Tool Search，用 `find-tool` 和 `execute-tool` 两个 meta-tool 延迟暴露完整 schema | 默认显示三个核心工具加 `tool.search`。`--code` 切换为三个代码核心工具加 `tool.search` |
| Agent 分工 | subagent 有独立 context，可按 agent 限制工具，也可选择模型 | MCP schema 和工具窗口可按启动参数、task hint、profile 与 tool group 管理 |
| 发现成本 | Tool Search 用轻量模型查找工具，再调用目标工具。发现调用单独记费 | 默认 BM25 查询不需要远程模型。可选 embedding/rerank 会增加服务调用 |
| 结果控制 | 主要由 Agent 提示和 Augment 检索结果控制 | `memory.recall` 有 4 KiB 默认预算；`code.task` 可设置 token/byte budget；`code.read` 支持按 handle 分页 |

官方 Auggie 文档说明，MCP Tool Search 会用 `find-tool`、`execute-tool` 替代每个 MCP 工具的初始暴露，并且功能默认关闭。Auggie subagent 可以有独立上下文和定制工具集。见 [MCP Tool Search](https://docs.augmentcode.com/jetbrains/setup-augment/mcp) 与 [Subagents](https://docs.augmentcode.com/cli/v0/subagents)。

## 可借鉴的优化点

1. **分开代码检索和项目记忆**。Auggie 的 codebase retrieval 已处理一般实现定位。Memora Agent 优先只调用 `memory.recall` 或 `knowledge.recall`，回答项目规则、批准决策、作者来源和近期交接。只有需要跨代码、记忆、历史证据时才启用 `code.task`。
2. **用窄权限 subagent 读取 Memora**。建立一个专门的 Memora context subagent，只开放 recall/query 工具，不开放记忆内容写入，让它返回短摘要、记忆 ID、适用文件或符号。主 Agent 不加载 session、checkpoint、graph、写入等完整工具目录。Auggie 文档支持 subagent 独立 context 和工具限制。检索可能记录 memory vitality 作为后台使用遥测。
3. **让 Memora 端优先预加载任务工具**。对已知任务设置 `--tool-task`，使用 `--compact-tools` 和 `--tool-profile guided`，避免 Agent 先探索多个工具再挑选。不要同时 pin `code.search`、`code.context`、`code.task` 和 `code.read`，除非测例确实需要这些路径。
4. **收紧结果预算**。针对规则查询用 `memory.recall` 的 4 KiB 默认预算。代码证据任务传入较低的 `budget_tokens`，仅在结果带 handle 且最终答复需要源码细节时调用 `code.read`。
5. **检查 MCP 搜索是否划算**。Auggie 的延迟发现节省 schema 上下文，但增加查找步骤和单独的查找活动。单个、频繁使用的 `memory.recall` 可以直接暴露给专用 subagent。工具多且任务异构时再启用全局 MCP Tool Search。
6. **合并同一目标的读取**。一次 `code.task` 可能覆盖实现、测试、文档、历史和规则，减少逐个调用 `code.search`、`code.context`、`memory.search` 的机会。对于单纯记忆查询，不要让代码检索工具参与。

## 本地实测与已有评测

QoderCLI Explore + DeepSeek-Flash 的单任务运行中，关闭 Memora 时 context ratio 为 4.28%，开启 Memora 并调用 18 次工具时为 6.97%。QoderCLI 两边均返回 0 input/output token，因此不能将 ratio 转换成 token 节省。这个样例显示，把代码定位再交给 Memora 可能增加 schema 和工具交互成本。

为此新增了 `memora mcp --context-only`，MCP `tools/list` 的实测目录严格为 `code.read`、`code.task`、`knowledge.recall`、`memory.recall` 四项。和当时 `--code` 加 pin `code.task`/`code.read` 的 5 项初始列表相比，工具 schema JSON 从 4,624 字节降至 3,626 字节，约少 22%。

用相同的仓库追踪问题运行 QoderCLI Explore + DeepSeek-Flash，第一次 context-only 运行实际调用 `code.task` 两次、`code.read` 四次，没有 `tool.search` 或一般代码检索调用，报告 context ratio 为 3.3251%。重新构建 release 后重复运行，调用路径变为 `code.task` 三次、`knowledge.recall` 两次、`code.read` 四次，ratio 为 7.2231%。这说明固定目录减少了 schema 暴露，但模型的任务分解和调用次数仍会主导最终 context ratio。Qoder token usage 字段仍为 0，所以只能报告 ratio，不能宣称稳定的 token 节省。

仓库已有的 100 条合成双语任务评测显示，guided 工具路由的一版对比 baseline 将 MCP calls 从 317 降到 235，将文本输出从 209,343 字节降到 137,170 字节，证据通过数由 88/100 升到 98/100。该评测任务相互相关，不能直接外推到 Auggie 或独立真实仓库。详情见 [tool search efficiency](toolsearch/efficiency.md)。

## 下一轮建议实验

用一个 DeepSeek-Flash Auggie 主 Agent 和一个只开放 `memory.recall`、`knowledge.recall` 的 Memora subagent，对 20 个真实任务跑 paired A/B。两组保持相同提示词和代码工具。记录 Auggie `/context`、MCP/subagent 调用数、返回字节、最终正确率、调用费用和总时长。额外保留一个“Memora + code.task”组，区分项目记忆收益和重复代码检索成本。当前已验证的稳定指标只有 MCP schema 从 4,624 降到 3,626 字节，约减少 22%。

## 边界

本机没有安装 `auggie`，所以这里是基于 Auggie 官方文档与 Memora 仓库实测的机制对照，没有执行 Auggie 真实 side-by-side。
