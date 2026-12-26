# 100 个 Codex 会话的上下文占用估算

## 口径

分析 `/Users/phodal/.codex/sessions` 中按文件名排序后最新的 100 个会话，并排除正在进行的当前会话。样本时间范围为 2026-12-23 11:48 至 2026-12-25 23:39。统计只保留聚合数字，不复制会话文本。

这里的 memory 指发送给模型的上下文 token，不是机器 RAM。会话记录里的 `token_usage_record` 用于描述真实输入 token；shell 输出的 token 量因日志没有 tokenizer 计数，按 UTF-8 字节数除以 4 粗估。命令结果分类根据调用脚本中的命令文本匹配，因此含多个 shell 命令的调用可能同时计入多个类别。

## 观测数据

| 指标 | 结果 |
| --- | ---: |
| 本地会话文件总数 | 350 |
| 分析会话数 | 100 |
| 有 token 用量记录的会话 | 96 |
| token 用量记录数 | 17,373 |
| 每轮实际 input tokens 中位数 | 127,167 |
| 每轮实际 input tokens P90 | 200,335 |
| shell 执行数 | 15,291 |
| `find` 命令调用 | 526 |
| `rg --files` 命令调用 | 96 |
| `ls` 命令调用 | 2,807 |
| `echo` 命令调用 | 401 |
| `bash` 命令调用 | 389 |

`find`、`rg --files`、`ls` 这类文件发现调用共有 3,239 次，相关结果约 16,272,415 字节，折算约 4,068,103 tokens。70 个会话出现了这类结果。每个会话结果体积的中位数为 33,719 字节，P90 为 385,162 字节，最大值为 2,308,386 字节。

其他 shell 结果也较多。含 `cat` 的调用共 4,348 次，对应结果约 22.0 MB；含 `git` 的调用共 4,983 次，对应结果约 19.8 MB。这些与前面的发现类结果存在重叠，而且很多内容需要真实源码或命令输出，不能直接当成可由记忆替代的 token。

## Memora MCP 的节省情景

Memora 的 `memory.recall` 默认上下文预算为 4,096 UTF-8 字节，`code.task` 和 `code.read` 可以在预算内收集任务相关代码证据。若 QoderCLI 在任务开始时先调用 Memora，再减少重复的目录枚举和文件定位输出，按发现类结果的 25%、50%、75% 被压缩或免去估算：

| 假定可替代比例 | 100 会话合计估算节省 | 平均每会话 | 中位会话估算 |
| ---: | ---: | ---: | ---: |
| 25% | 约 1.02M tokens | 约 10.2K | 约 2.1K |
| 50% | 约 2.03M tokens | 约 20.3K | 约 4.2K |
| 75% | 约 3.05M tokens | 约 30.5K | 约 6.3K |

实际应把 25% 到 50% 作为更稳妥的初始预期。`ls`、`find` 和 `rg --files` 的重复探索更可能被任务相关检索压缩。Memora 无法替代必须核对的源码范围、实时 Git 状态、构建日志和测试输出。MCP 工具 schema 与 Memora 返回内容本身也会占用上下文，所以净节省会低于表中的毛估算。

DeepSeek Flash 作为模型不会自行减少输入上下文。若 QoderCLI 每轮仍发送同一段会话历史，模型切换只改变模型处理这些 token 的方式。节省主要来自减少进入后续轮次的冗长工具结果，并用有预算的 Memora 检索补充已确认的项目知识。

## 结论与限制

对这 100 个会话，合理的实验目标是验证每会话中位节省约 2K 到 4K 输入 tokens，较高档位约 6K。总体 100 会话可按约 1M 到 2M tokens 的保守区间规划，3M 属于较积极的情景。

这是从 Codex 历史记录推演出来的反事实估算，不是 QoderCLI + DeepSeek Flash + Memora 的实测结果。工具替代率、DeepSeek tokenizer、QoderCLI 的历史截断策略和 MCP schema 开销都会改变最终数字。建议随后选 10 个新任务做 A/B，记录每轮 input tokens、发现类 shell 输出字节数和 Memora 调用返回字节数，再校准替代率。

## 本机 QoderCLI 冒烟运行（2026-12-26）

随后实际运行了 QoderCLI 1.1.81，显式选择 `DeepSeek-Flash`，用本地 release 构建的 Memora MCP 服务回答仓库结构问题。通过 stdio 代理核实，该请求实际调用 Memora 的 `code.context`、`code.search`、`code.read` 共 12 次。QoderCLI JSON 结果报告了 `context_usage_ratio = 0.050284`，但 `input_tokens` 和 `output_tokens` 都返回 0，因此本次拿不到可比较的真实 token 计数。

这只能证明组合能实际连接和工作，不能证明节省了上下文。此前单独跑过一条没有 Memora 的相似问题，QoderCLI 报告 `context_usage_ratio = 0.034542`，但两次提示词、可用工具和执行路径并未严格匹配。比例也不是 token 用量。当前没有有效的实测 A/B 节省结果，前面的 102 万至 203 万 tokens 仍然只是历史日志的情景估算。

## Qoder Explore Agent + DeepSeek-Flash 对照（2026-12-26）

按用户补充的工作流，另跑了同一仓库问题的两组非持久化任务，均使用 QoderCLI 1.1.81、内置 `Explore` agent 和 `DeepSeek-Flash`。基线关闭 MCP，处理 7 轮，Qoder 报告 `context_usage_ratio = 0.042779`。Memora 组开启本地 MCP，并要求先用 Memora 代码工具，处理 6 轮；stdio 代理记录到 18 次 Memora 工具调用，Qoder 报告 `context_usage_ratio = 0.069698`。

普通 Memora 代码目录组没有显示上下文下降。报告的 ratio 反而从 4.2779% 增至 6.9698%，相对高约 62.9%。这说明在该任务中 MCP schema 和 18 次工具交互带来的上下文成本超过了可能的文件探索节省。

之后新增 `--context-only` 固定目录并复测。初始工具数为 4，schema JSON 为 3,626 字节。相同仓库任务实际调用 `code.task` 两次和 `code.read` 四次，报告 ratio 为 3.3251%。相较普通 Memora 代码目录组的 6.9698% 低约 52%，相较无 MCP 基线的 4.2779% 低约 22%。这证明缩小工具面改善了本次测例的上下文比率，但 Qoder 的 token usage 字段仍为 0，不能换算为真实节省 tokens。该结果仅是单任务观测，不能替代 100 个会话的 A/B。
