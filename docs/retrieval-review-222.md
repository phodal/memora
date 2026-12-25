# Memora 检索改进记录与实验计划 · PR #222

2026-12-23 · 代码审查截至 `36c2c51` · 评测快照 `9818c6e` · 实测候选 `27eb4e8`

**下一步先追踪中文跨文件候选在哪一步消失，再单独优化小预算下的证据选择。** 同一批 26 道题在四种预算下都有候选遗漏。另一方面，把上限从 2K 提到 8K，60 道只在预算阶段遗漏的题有 57 道恢复。两种现象需要不同的对照实验。

## 过程和证据边界

| 阶段 | 观察和决定 | 尚未证明的部分 |
|---|---|---|
| `ddd109b` → `cb4b1f6` | 函数与独立语句开始按字节和 token 的实际占用借用空余预算。与固定平分版本相比，2K 从 121 降到 120，逐题限长保持 175。 | 取消固定配额本身不能保证覆盖率提升。 |
| `421f4ed` → `1f0e81f` | 提交按本地词频、路径和语义证据排序。自动意图改用生成词表和语法上下文，移除 11 个手写回退词。 | 单提交快照无法验证多提交排序。生成词表仍可能误判修饰关系。 |
| `27eb4e8` → `9818c6e` | 长查询保留后段线索，重叠命中按独立线索计数。后一个提交仅更新评测。合成末尾线索测试中英文各从 0/4 到 4/4。 | 300 个不同标识符的诊断耗时从 28.4 到 36.7 ms，需隔离负载复测。 |
| `e415107` | 修复同时请求历史和规范时丢提交的问题。保留对外的 `what`，分配时单独保留历史请求。中英文、无提交、已批准规范、显式模式均有测试。 | 隔离副本的 18 项集成测试通过。1,024 字节用例可同时给出源码、规范和提交。长首行、长规范和多会话竞争仍需压力测试。 |
| `36c2c51` | 评测子进程清理未记录的 `MEMORA_*` 覆盖项，允许显式记录的三种二值开关。文档说明 Cursor 规则按需使用。 | 旧 TSV 无法追溯未记录的环境变量。新环境下须重新采集基线和候选。 |

查阅[原始实验记录](../eval/evidence/budget/task/rank-fusion.md)、[混合请求实现](../crates/runtime/src/task.rs)、[集成测试](../tests/task_context.rs)和[评测环境](../eval/evidence/budget/task/stages.py)。本次只复算已有结果，后续两个提交及本地未提交的重排实验没有计入下表。

## 215 道同题的遗漏分布

原始表有 1,124 条测量。取有 Auggie 记录的 860 条，按题集和题号配对。每题所有标注行都出现才算完整。[诊断逻辑](../eval/evidence/budget/task/check.py)把遗漏归给最早丢失的阶段。C 表示目标行没有进入候选区间，R 表示在候选中却未进待选行序列，B 表示已进序列但未进入返回范围。下表按题计数，C 和 B 同时出现的题单列。该子集未观测到 R，排序仍可通过改变入选顺序影响 B。

| token 上限 | 基线完整 | 候选完整 | Auggie 完整 | 候选只缺 C | 只缺 B | 同时缺 C、B |
|---|---:|---:|---:|---:|---:|---:|
| 2,048 | 119 | 129 | 70 | 19 | 60 | 7 |
| 4,096 | 158 | 164 | 112 | 21 | 25 | 5 |
| 8,192 | 183 | 186 | 156 | 24 | 3 | 2 |
| 按各题 Auggie 输出长度设上限 | 173 | 176 | 156 | 24 | 13 | 2 |

Auggie 固定档取已保存输出的前缀，Memora 会按上限重新规划。逐题限长也仅对齐上限。两边都完整 139 题，仅 Memora 完整 37 题，仅 Auggie 完整 17 题，均未找齐 22 题。仅 Auggie 完整的 17 题中 8 题缺候选、9 题受预算影响。结果只反映已保存样本的源码覆盖，无法推断当前在线产品的回答正确率。

### 新发现一：跨文件是中文候选遗漏的集中点

按[同一份标注](../eval/evidence/budget/cases.tsv)配对 Rust 的 75 道中英文问题，用标注路径数区分单文件与跨文件。每种预算下，涉及 C 的问题分布相同。

| 标注范围 | 中文有候选遗漏 | 英文有候选遗漏 |
|---|---:|---:|
| 跨文件 47 题 | 18/47 | 6/47 |
| 单文件 28 题 | 1/28 | 0/28 |

逐题限长时，英文完整、中文只缺 C 的 13 题全部跨文件。由于两种语言的上限可能不同，再用相同的 8K 检查，仍有 13 道跨文件题符合条件，另有 1 道单文件题。样本来自同一 Rust 仓库，题目结构和语言也可能相关。仅凭这些数字无法把原因归给词典。

例如 `rust22zh` 要求串起默认值、转发实参和写入字段，结果为 `+CC`，英文为 `+++`。日志需要区分目标文件从未出现、文件出现但符号缺失、符号出现但片段边界漏行。题号只用于离线核查，不进入生产逻辑。

### 新发现二：2K 的缺口主要发生在证据选择

逐题从 2K 对到 8K，129 道完整题全部保持。60 道只缺 B 的题中 57 道恢复，3 道仍缺 B。7 道同时缺 C、B 的题中 5 道仅剩 C。四种预算中涉及 C 的 26 个题集与题号组合完全相同。增加预算能恢复的数量只能用来估计排查优先级，不能当作同预算算法的预期收益。

## 论文如何转化为可证伪的实验

以下均为待验证方案。每项单独比较，避免把多处变化归功于同一个算法。

### 1. 先区分双语召回、文件融合和跨文件关系

[LocAgent，ACL 2025](https://aclanthology.org/2025.acl-long.426/) 用带类型和方向的依赖图定位代码。[混合检索融合研究](https://arxiv.org/abs/2210.11934)比较按名次融合与归一化后的分数加权，提示 RRF 对参数也会敏感。两篇论文的任务与本项目不同，先借用对照方法。

- 在[双语检索](../crates/code/src/search/bilingual.rs)分别记录原文、译文、文件融合、符号截断、关系扩展后的路径与符号。标注只在检索结束后关联。若两路并集都没有目标，调整融合权重无法恢复它。
- 固定相同候选池，分别取消译文 0.75 权重、前五个文件优先和首位保护。首位保护原本用于已展示的流式结果，实验仅改变尚未展示的批量任务。另测等权 RRF 与在独立仓库上拟合的分数融合。只在融合后丢失的子集上解释效果。
- 若只找到调用方，沿已解析的调用、委托或引用补入定义，与同等候选数量的纯文本扩展比较。若定义已到而语句未到，转查分片。统计跨文件候选完整率、最终完整率、错误扩展数、候选数和 P95。额外候选只增加噪声时保留原策略。

### 2. 小预算优先保留互补证据

[cAST，EMNLP Findings 2025](https://aclanthology.org/2025.findings-emnlp.430/) 按语法树递归拆分过大的节点并合并相邻兄弟节点。[Lin 与 Bilmes，ACL 2011](https://aclanthology.org/P11-1052/)用边际收益递减建模摘要的覆盖和多样性。

固定同一份候选，做四组回放，分别为现有方案、只改语法边界、只改选择顺序、两者结合。对一个待选片段，统计它新增覆盖的查询标识符、已验证关系及用户明确请求的来源。同一线索只计算一次。把新增收益除以合并区间后新增的最大资源占比，分别按字节和 token 上限归一化。零增量且有收益的片段优先合并。最后按真实 JSON 再计费，检查源码坐标和句柄。

重点记录 2K 完整题净变化、原来 129 题中的损失、重复行占比和 P95。另用 1,024/2,048 **字节**的混合意图用例检查三类来源。两套预算单位不同。区间合并和双重成本会改变边际成本，不能直接沿用摘要论文的近似保证。

### 3. 检查排除条件与长查询中的硬编码

[ExcluIR，AAAI 2025](https://arxiv.org/abs/2404.17288) 用一条排除式查询和正负文档评估检索。可迁移的是配对设计。以下用例应作为独立回归集，同时报告正向请求被误伤的比例。

| 观察位置 | 控制变量与反例 | 衡量方式 |
|---|---|---|
| 语言推断与词法召回 | Python、Rust 各定义同名函数，交换先后和排除对象。与“比较两种实现”及引用内出现否定词对照。先从肯定正文推断语言，再独立检查排除范围，保留显式代码标识符。 | 记录被排除项排第一的次数、目标召回和比较请求双命中率。 |
| [文档补查和默认值](../crates/code/src/search/documents.rs) | 同义问法跨过 12 词边界，移动限定词位置。比较按稀有词定位再验证连续片段。默认值用赋值节点和作用域核验，区分引用、否定、比较表达式和真实赋值。 | 单独记录补查命中率、错误提升和扫描行数。对无解析器语言保留词法对照。 |
| [标识符收集](../crates/code/src/search.rs) | 重复同一符号后插入新标识符。比较先去重再限量、按文档频率选取与现状。将重复序列和全异长序列分开测。 | 分别报告该分支和合并后的召回、P95 与峰值内存，防止其他通道掩盖截断。 |

### 4. 让重排允许维持原序

[SelectiveNet，ICML 2019](https://proceedings.mlr.press/v97/geifman19a.html) 将预测风险和选择覆盖率放在一起评估。这里借用这个评价方法，先不训练新模型。

[首位分组](../crates/code/src/search/first.rs)可接受单个正分数。[提交排序](../crates/code/src/lineage/rank.rs)先要求多个有限分数，再对正分数组做分组。两处条件不同。进入分组也不代表一定改变最终首位。分别测单个弱正分、一个正分加多个非正分、全体相同、深排名弱证据，以及没有定位意图的单行问题。

对照原序、现有相对分组和要求独立路径或符号佐证的策略。记录提名、实际改动首位、改对、改错、两边都错五项。画出改变首位的比例与原本正确却被改错的比例，另报候选处理成本。对 [focus](../crates/code/src/search/focus.rs) 的错误词及标题偏好、[companions](../crates/code/src/search/companions.rs) 的字符串控制流识别分别做移除实验。测试时把相同词放进注释、字符串和真实语法节点，验证判定来源。

### 5. 验证 AI 实际使用证据的效果

[CodeRAG-Bench，NAACL Findings 2025](https://aclanthology.org/2025.findings-naacl.176/) 分开衡量检索和最终代码生成。在 Memora 上可使用可核对的仓库问答。固定模型、任务、工具权限及预算，分别改变检索版本和工具使用指引，形成四组。用相同问题随机化运行顺序，盲评答案中的文件和行号、因果解释、错误断言及无证据时是否承认不确定。同步记录调用次数和总 token。这样能区分检索收益与提示词引导的影响。

## 后续采集和决策

- 先在相同环境重测两版，记录提交、二进制与索引摘要、模型版本、开关和预算。保留失败样本及逐题新增与丢失，避免只报净增量。
- 已用于选型的题只作回归。在新仓库留出独立验证集，同一题的翻译、改写、预算变体留在同组。比较不确定性时按仓库和题组重采样。单仓结果只描述该仓库。
- 若离线召回改善而最终回答或时延明显退步，保留对照实现并报告代价。字节和 token 上限、源码可见性、句柄有效性及已批准记忆边界单独验证。任何拟合参数都记录训练来源与适用范围。

## 复算方法

在包含 `9818c6e` 的仓库根目录运行。脚本只读取 Git 对象中的[逐题结果](../eval/evidence/budget/task/rank-fusion.tsv)和标注。它不会重建索引、访问模型或请求 Auggie。

```sh
python3 -B - <<'PY'
from collections import Counter
import csv
from io import StringIO
from subprocess import check_output

def read(path):
    raw = check_output(["git", "show", "9818c6e:eval/evidence/budget/" + path])
    return list(csv.DictReader(StringIO(raw.decode()), delimiter="\t"))

rows = read("task/rank-fusion.tsv")
assert len(rows) == 1124
data = {(r["variant"], r["suite"], r["key"]): r for r in rows if r["auggie"]}
assert len(data) == 4 * 215 == sum(bool(r["auggie"]) for r in rows)

def full(bits):
    return set(bits) == {"1"}

def stage(r):
    return "".join(sorted(set(r["candidate_stages"]) - {"+"})) or "+"

cases = [c for c in read("cases.tsv") if ("matched","rust","rust"+c["id"]+"en") in data]
multi = {c["id"] for c in cases
         if len({p.rsplit(":", 1)[0] for p in c["refs"].split()}) > 1}
assert len(cases) == 75 and len(multi) == 47
keys = {(s,k) for v,s,k in data if v == "matched"}
assert len(keys) == 215
missing = set()
for v in ("task-2048", "task-4096", "task-8192", "matched"):
    group = [data[v,s,k] for s,k in keys]
    print(v, [sum(full(r[x]) for r in group) for x in ("base","candidate","auggie")],
          Counter(map(stage, group)))
    current = {(s,k) for s,k in keys if "C" in stage(data[v,s,k])}
    assert len(current) == 26 and (not missing or current == missing)
    missing = current
    pairs = [(data[v,"rust","rust"+c["id"]+"zh"], data[v,"rust","rust"+c["id"]+"en"],
              c["id"] in multi) for c in cases]
    print("zh-only C / en complete, by cross-file",
          Counter(m for zh,en,m in pairs if stage(zh) == "C" and stage(en) == "+"))
    print("zh/en", Counter((stage(a),stage(b)) for a,b,_ in pairs))
    print("C by scope", Counter((m,lang) for a,b,m in pairs
                                for lang,r in (("zh",a),("en",b)) if "C" in stage(r)))
    print("against Auggie", Counter((full(r["candidate"]),full(r["auggie"])) for r in group))
    print("Auggie only",Counter(stage(r) for r in group
                              if full(r["auggie"]) and not full(r["candidate"])))
print("2K to 8K",Counter((stage(data["task-2048",s,k]),stage(data["task-8192",s,k]))
                         for s,k in keys))
PY
```

## 2026-12-23 第一轮实验 · d304711

**保留默认规划器。** 对 Rust ignore 的 75 题分别用中英文询问，每档 150 道题、450 处标注。这是独立词法实验，与前面的 215 题向量评测分开统计。未覆盖后续提交。

| 模式 | 2K 完整 /150 | 8K 完整 /150 | 2K 中文跨文件 /47 | 8K 中文跨文件 /47 |
|---|---:|---:|---:|---:|
| 默认规划器 | 58 | 106 | 9 | 21 |
| 结构化规划器关图 | 36 | 66 | 2 | 7 |
| 结构化规划器开图 | 36 | 73 | 2 | 9 |
| 开图并扩展有向路径 | 39 | 72 | 2 | 9 |

结构化规划器开图后，2K 新增 2 题、损失 2 题，8K 新增 9 题、损失 2 题。中文跨文件题在 2K 下有 19 处标注由 C 恢复到候选，17 处变成 B，只有 2 处真正返回。再加有向路径，2K 新增的 3 题全是英文，8K 丢了 1 题。默认规划器已有路径扩展，只能在相同结构化规划器内部估计图的贡献。

默认方案有 C 的 18 道中文跨文件题中，8K 开图的结构化方案有 6 道不再缺候选，其中 2 道关图时就已不缺候选。开图额外恢复候选的 4 道均未找齐。例如 `rust40zh` 从 `++C` 变为 `++B`，第三处编译器设置方法已进序列但没有返回。下一轮建议固定默认规划器，将已验证的调用点与定义成对选取，记录新增证据挤掉的原有命中。

额外重取默认 8K 输出，150 题命中位图均与首轮一致。保留原完整片段，按 2K 重新选取。按返回顺序挑能放下的片段完整命中 31 题，按查询词 IDF 除以片段 token 成本选取为 24 题，再把每个词的收益除以 1 加已选片段中含该词的次数为 23 题。最后一组相对顺序选择新增 14 题、损失 22 题。中文用项目词典最长匹配扩词，IDF 取 ln((片段数 + 1) / 含词片段数)。该回放只测试整段选择，不能推断按语法节点切片的效果。

[逐题结果](retrieval-review-222.tsv)前四组是阶段串，`+` 为命中，`C/R/B` 分别为候选、排序、预算丢失。`order/idf/coverage` 为离线回放位图，`1/0/-` 分别为行命中、仅文件命中、文件缺失。`NA` 表示未跑该档。每组附最终 JSON token 数。

使用保存的 `d304711` 二进制，SHA-256 为 `9557c3d6130c470d004571d57aca7fc3ebd8e8daef2783b578db0d3009b2157a`。源码树为 `a73e86cf81ef5eef16713ccacaf15c1fcb1ebb6a`。在 [check.capture](../eval/evidence/budget/task/check.py) 中用非空标注、两种语言、`semantic=False`、`trace=True`、`audit=True`、`wire=True`，预算为 `task-2048` 和 `task-8192`。每组新建数据库，清理继承的 `MEMORA_*`，只开启 `MEMORA_TASK_TRACE=1` 及对应开关。

| 模式 | MEMORA_EVIDENCE_STRUCTURAL | MEMORA_EVIDENCE_GRAPH | MEMORA_EVIDENCE_ROUTES |
|---|---|---|---|
| default | 未设置 | 未设置 | 未设置 |
| off | 1 | 0 | 未设置 |
| graph | 1 | 1 | 未设置 |
| route | 1 | 1 | 1 |

共核验 1,200 条主实验响应、150 条 8K 重采样与 450 条离线重组结果。检查了源码坐标、重复行、序列化字节和 cl100k_base 预算。离线重组没有重发句柄，无法验证后续导航。未比较并发负载下的耗时，未测试 AI 最终作答。
