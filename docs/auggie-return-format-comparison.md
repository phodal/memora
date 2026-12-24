# Memora 与 Auggie 的原始返回格式对比

这份对比回答的是同一问题在两个 Context Engine 中返回了什么，以及这些返回在进入统一评测格式之前有什么差异。命中率和 Agent 作答结果只作为背景，不把归一化后的行列表误称为引擎原生协议。

## 证据边界

- Memora 的原始 MCP 响应在本地用 `target/debug/memora mcp --code` 实际采样，保留了 JSON-RPC 外层、`content` 文本块和内部 JSON。当前标准 `code.context` payload 的顶层字段是 `entries`、`omitted`、`semantic`、`offline`、`stale_count`、`scanned_text_files` 和 `text_scan_limited`。
- Auggie 的历史评测采集通过真实 MCP `codebase-retrieval`，采集器把 `result.content` 中的文本块拼成正文，再用 `^Path: (.+)$` 解析路径。历史公开文件保存的是解析后的行记录和请求日志，没有保留完整 Auggie JSON-RPC envelope。
- 已在独立的 librosa 工作区按局部实现、跨文件、实现与测试、无答案四种场景重新采样 Auggie 原始响应。四次成功调用的 JSON-RPC `result` 都只有一个 `content` 文本块。当前样本没有返回结构化区间、句柄、分页或预算字段。这个结论限定在已采样的 `codebase-retrieval` 响应，不推断服务端其他接口。

## 三层格式

### 1. MCP 线协议

两端都通过 JSON-RPC `initialize`、`tools/list` 和 `tools/call` 工作。Memora 的一次调用外层形态是：

```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [{"type": "text", "text": "{...}"}],
    "isError": false
  }
}
```

Auggie 的原始采样保留了完整 JSON-RPC 响应。成功调用的 envelope 包含 `jsonrpc`、`id` 和 `result.content`。错误调用仍返回 `content` 文本，并在参数校验失败时带 `isError: true`。未知工具错误样本没有 `isError` 字段。

### 2. 引擎 payload

Memora `code.context` 的文本块内部是结构化 JSON。一次标准采样的核心形态如下：

```json
{
  "entries": [
    {
      "path": "librosa/util/utils.py",
      "start": 175,
      "end": 233,
      "handle": "cc277353957575f267c4035cc3ffeaae6d6dde51bb8adbaf95784f5f4e70cc32",
      "via": "search",
      "outline": [
        {"name": "valid_intervals", "kind": "function", "start": 209, "end": 233}
      ],
      "excerpt_truncated": false
    }
  ],
  "omitted": 1,
  "semantic": false,
  "offline": false,
  "stale_count": 0
}
```

Memora 原生返回的定位信息包括：

| 字段 | 作用 |
|---|---|
| `entries[].path` | 相对路径 |
| `entries[].start/end` | 一基闭区间源码行号 |
| `entries[].handle` | 交给 `code.read` 精确回读的句柄 |
| `entries[].outline` | 区间内识别到的符号和签名 |
| `entries[].via` | 该区间的证据来源，例如 `search` 或调用图关系 |
| `omitted` | 未放入首轮返回的区间数量 |
| `semantic/offline` | 本次是否使用语义检索或离线回退 |

`code.read` 以 `handle` 回读，返回 `path`、`start`、`end`、`offset`、`page_start`、`next_offset` 和 `text`。当前标准响应没有 `context_id` 或 `tokenizer` 字段，预算字段也没有出现在这个 MCP payload 中。

Auggie 的采集路径是另一种形态。采集器将 `content` 文本块连接后，从形如下面的正文中抽取路径标题和带行号的源码行：

```text
Path: src/models/BaseModules.py
1    import numpy as np
2    import torch
3    import torch.nn as nn
...
```

这里的 `Path:`、行号和正文是已被评测解析器识别到的文本表示。四个场景的原始采样都只有一个 `text` block，正文以 `Path:` 分段，使用固定宽度行号和 `...` 表示省略的范围。当前样本没有结构化 `ranges`、`handle`、`context_id` 或服务端预算字段，因此这些字段不能与 Memora 的字段直接一一对应。

### 3. 评测归一化格式

两端最终都被转换成同一列表：

```text
Path: relative/path
12    source line
13    source line
```

统一格式只保留路径、行号和正文，目的是按源码行核对证据。它丢失了 Memora 的句柄、范围边界、符号提纲、来源关系和状态字段，也丢失了 Auggie 文本块之外的 MCP 元数据。这个列表适合做行级覆盖率，不适合反推引擎原生协议。

## 三个代表场景

数据来自 `/tmp/memora-crosscodeeval-prefix/holdout-memora.jsonl` 和 `holdout-auggie.jsonl`。两份文件都保存了解析后的 `(path, line, text)` 行记录，所以下表用于比较返回形态和返回量，不用于恢复 Auggie 的完整 wire envelope。

| 场景 | Memora 解析结果 | Auggie 解析结果 | 观察 |
|---|---:|---:|---|
| 单文件实现，`project_cc_python/2787` | 2 个文件，134 行，约 8.4 KB | 15 个文件，449 行，约 26.1 KB | Memora 以目标文件和一个依赖文件为主。Auggie 展开了更多包文件、示例和文档 |
| 跨文件实现，`project_cc_python/420` | 8 个文件，277 行，约 19.0 KB | 3 个文件，360 行，约 25.1 KB | Memora 的文件面更宽，Auggie 在少数文件中返回更长的连续正文 |
| 实现与测试，`project_cc_python/6935` | 8 个文件，126 行，约 8.7 KB | 6 个文件，440 行，约 27.9 KB | Memora 返回多个短范围，Auggie 更像按文件块输出完整片段 |

Memora 的一个查询可以返回多个不连续 `entries`，每个条目有独立行号和句柄。例如 `project_cc_python/420` 的 `BaseModules.py` 同时出现定义行、初始化片段、解码器定义和实现片段。Auggie 的同题结果按 `Path:` 分段，同一文件内部主要表现为连续编号文本，无法从已保存的行记录恢复原始片段边界。

### 四场景原始 MCP 探针

在同一个 librosa 独立仓库工作区中，Auggie 分别执行局部实现、跨文件关系、实现与测试、无答案四类查询，并保存完整 JSON-RPC 响应。四次成功调用都返回一个 `text` block。下面的行数只计算带行号的正文行，`ellipsis` 统计正文中的 `...` 省略标记。

| 场景 | 文件数 | 带行号行数 | `ellipsis` | 正文字符数 | 调用耗时 |
|---|---:|---:|---:|---:|---:|
| 局部实现 `S` | 6 | 914 | 14 | 19,860 | 3,883.86 ms |
| 跨文件关系 `X` | 7 | 927 | 14 | 19,909 | 1,550.74 ms |
| 实现与测试 `T` | 7 | 586 | 20 | 19,668 | 1,578.84 ms |
| 无答案 `N` | 6 | 860 | 14 | 20,000 | 1,934.29 ms |

这个探针说明 Auggie 的返回长度和文件面会随查询意图变化，但 wire payload 的组织形式保持一致。无答案查询仍返回多个相关文件和大段源码，因此需要把“返回了上下文”和“返回了目标证据”分开统计。

## 120 条同题的返回量

统计来自 [`eval/evidence/retrieval.tsv`](../eval/evidence/retrieval.tsv)，包含 3 个仓库、60 个问题的中英文问法，共 120 个引擎请求。`tokens` 是完整工具文本的 token 数，`source_tokens` 去掉 JSON 元数据后测量源码部分，`files` 是解析后首次出现的文件数。

| 指标 | Memora 中位数 | Auggie 中位数 | 解释 |
|---|---:|---:|---|
| 完整工具文本 token | 2,808.5 | 7,144.5 | Auggie 的一次响应更长 |
| 源码 token | 1,456.0 | 6,091.5 | Auggie 的文本块包含更多连续源码 |
| 文件数 | 8 | 8 | 文件数接近，片段长度差异更大 |
| 完整工具文本平均值 | 2,830.7 | 7,171.9 | Auggie 全部 120 题都比 Memora 更长 |
| 源码平均值 | 1,442.6 | 6,101.9 | 配对的 120 题全部是 Auggie 更长 |

在相同题目和语言配对后，Auggie 相对 Memora 的完整文本 token 中位数多 4,336，源码 token 中位数多 4,598.5。这个差异同时包含引擎返回策略和评测保存的响应长度，不能单独解释为召回质量差异。

另一组 65 题的函数预算评测也呈现同一结构差异。Auggie 的保存结果包含 874 个 `Path:` 段和 53,397 行带行号文本。Memora 的对应结果包含 2,301 个结构化范围和 33,931 行源码。这个统计来自[函数预算评测说明](../eval/evidence/budget/task/definition-budget.md)，它支持“文本块对结构化范围”的格式判断，但不等价于两端内部候选数量。

对已经保存的行记录，可以用 [`eval/format_report.py`](../eval/format_report.py) 重算文件数、范围碎片化、重复坐标和配对差值：

```sh
python3 eval/format_report.py \
  /tmp/memora-crosscodeeval-prefix/holdout-memora.jsonl \
  /tmp/memora-crosscodeeval-prefix/holdout-auggie.jsonl
```

### 按场景拆分

正式评测把 60 道原题各问中文和英文，分成单文件或局部实现 `S`、跨文件关系 `X`、实现与测试 `T`，以及没有标注答案的负例 `N`。下表的中位数来自 `eval/evidence/retrieval.tsv`，每个场景同时包含两种语言和两个引擎的同题请求。

| 场景 | Memora 完整文本 token | Auggie 完整文本 token | Memora 源码 token | Auggie 源码 token | Memora 文件数 | Auggie 文件数 |
|---|---:|---:|---:|---:|---:|---:|
| 局部实现 `S` | 2,826.5 | 7,075.5 | 1,497.0 | 6,147.5 | 7 | 7 |
| 跨文件关系 `X` | 2,978.5 | 7,248.0 | 1,459.5 | 6,152.0 | 7 | 8 |
| 实现与测试 `T` | 2,734.5 | 7,382.5 | 1,337.5 | 6,264.0 | 7.5 | 5 |
| 无答案负例 `N` | 2,071.0 | 6,963.0 | 1,295.5 | 5,890.5 | 8 | 14 |

这组数据说明返回策略的差异随场景变化。跨文件关系中 Auggie 多返回一个文件且源码量约为 Memora 的四倍。实现与测试中 Auggie 文件数较少，但每个文件的连续文本更长。负例中 Auggie 仍返回较大的源码面，不能把这些额外文本解释成已验证的答案证据。

### 统一格式能比较什么

归一化到 `(path, line, text)` 后，可以直接比较目标行覆盖、文件数量、路径切换、片段数量、重复坐标和字节数。当前 120 条正式配对评测的证据完整性是 Memora 52/100、Auggie 98/100，原始完整文本的中位数分别为 2,808.5 和 7,144.5 token。这个比较适合衡量首轮返回是否带上标注行，不能说明某一端内部是否保留了符号、范围或续读状态。

Memora 的结构化返回还保留 `start/end`、`handle`、`via`、`outline` 和省略计数。Auggie 的历史持久化结果只保留从 `Path:` 文本块解析出的路径和行，四场景原始探针也没有观察到句柄、分页或服务端预算字段。这个结论仍限定在已采样的 `codebase-retrieval` 响应。

## 独立仓库复核

为了避免把三个主评测仓库的结果当成单一项目特征，另外核对了已经保存的 Pero 和 Entrix 盲测，以及同批 Requests、Cobra、Express 返回。不同评测的路径上限和题目定义不同，下面只在各自评测内比较。

| 数据集 | 请求数 | Memora 文件面 | Auggie 文件面 | Memora Top 1 | Auggie Top 1 | Memora P50 | Auggie P50 |
|---|---:|---:|---:|---:|---:|---:|---:|
| Pero 独立盲测 | 48 | 8.0 | 14.0 | 24 | 27 | 220 ms | 1,978 ms |
| Pero 预算视图 | 20 | 5.0* | 5.0* | 9 | 7 | 893 ms | 2,431 ms |
| Entrix 预算视图 | 20 | 5.0* | 5.0* | 10 | 13 | 209 ms | 1,773 ms |
| Requests 双语证据 | 40 | 6.5 | 7.0 | — | — | 26 ms | 1,630 ms |
| Cobra 双语证据 | 40 | 7.0 | 7.0 | — | — | 26 ms | 1,607 ms |
| Express 双语证据 | 40 | 8.0 | 9.0 | — | — | 22 ms | 1,734 ms |

带星号的文件面来自 `files5`，两端都被评测器截到前五个文件，因此只用于说明归一化视图的上限。Pero 独立盲测保留了完整路径数组，能看到 Auggie 返回的文件面更宽。Requests、Cobra、Express 的结果还保留了源码 token，Auggie 的中位源码 token 分别约为 Memora 的 3.4、4.5 和 4.9 倍。

这几组独立结果支持两个工程判断。Auggie 的连续文本返回通常消耗更多上下文，文件首位优势随仓库和题型变化。Memora 的结构化范围更紧凑，适合在预算内保留多个局部证据，但在测试和跨文件问题上仍需要优先保证目标行进入首轮范围。

## 预算行为的格式影响

- Memora 的预算约束作用于结构化 JSON 序列化结果。当前 payload 没有携带 tokenizer 名称。条目选择可以保留多个文件的多个区间，预算不足时仍能留下可回读的句柄。
- Auggie 本轮 `codebase-retrieval` 没有向调用方暴露 token 预算字段。评测先保存完整文本，再用同一 tokenizer 对两端做 2K、4K、8K 前缀截断。这个过程是评测层的二次预算，不是 Auggie 服务端的动态规划证明。
- 因此，2K/4K/8K 的差异要分成两类。Memora 是原生预算响应，Auggie 是一次完整文本响应的统一截断。两者的源文本比例、片段完整性和尾部证据位置不能只看统一格式后的行数。

## 对 Agent 的实际影响

1. Memora 的 `handle` 和 `start/end` 让 Agent 可以在同一会话中精确回读一个区间。评测若只保留行列表，会低估这种续读能力。
2. Auggie 的 `Path:` 文本更容易直接放入模型上下文，但当前证据只能确认文本块顺序，不能确认是否支持等价的句柄续读。
3. Memora 的多范围结构更适合区分“一个文件中的多个证据片段”和“完整文件块”。Auggie 的归一化行列表会掩盖这两种组织方式的差异。
4. 仅比较 `raw2048/src2048` 等行级字段，会把引擎返回格式、评测截断和源码覆盖混在一起。格式评测应同时保留原始 payload、解析后的范围和最终模型上下文三个版本。

## 下一轮采集要求

为了完成批量的 envelope 级对比，下一轮应为两端各保存一份脱敏的原始 `tools/call` 响应，并至少记录：

- JSON-RPC `result` 的所有顶层字段
- `content` block 数量和类型
- 路径标题、范围或行号的原始表达
- 服务端返回字节、token、截断和分页字段
- 句柄、续页标识和错误 payload
- 进入 Agent 前的完整文本，以及 2K、4K、8K 截断后的文本

Auggie 采集器现在支持在评测时保存完整请求和响应：

```sh
python3 eval/compare.py --auggie --raw-dir /tmp/auggie-wire
```

每个文件同时包含 `request`、`response` 和该 RPC 的 `elapsed_ms`，初始化、工具列表、预热和正式查询使用不同文件名。默认不启用该选项，现有排名评测的输出保持不变。

四场景原始探针已经确认 Auggie 成功响应的基础形态是一个 `text` block，内容由 `Path:`、固定宽度行号、源码和 `...` 省略标记组成。剩余工作是将同样的 wire 采集扩展到完整配对题集，并把每题的 envelope 字段与归一化证据逐题关联。当前没有修改生产检索逻辑。
