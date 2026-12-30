# 多路召回与第二轮跨仓库盲测

**上轮 9 道漏题有 5 道回到文件前五，全部进入了重排的前 8 个候选。** 新的 40 道盲题上，初排文件 Top 1 持平，前 8 个候选命中目标符号的题数由 25 升到 28。35B 按需重排后首个文件命中 24 题，旧版 22 题，Augment 17 题。收益主要体现在候选变好后，模型能把正确实现提到首位。

[逐题排名](results.tsv) · [汇总指标](summary.tsv) · [召回代码](../../crates/code/src/search/recall.rs) · [反向导入](../../crates/code/src/search/importers.rs)

固定回归门槛由 [`check_gate.py`](check_gate.py) 执行。它同时约束文件
Hit@1、Hit@3、Hit@5、MRR@5 和符号前 8、前 12 的最低值，避免文件数量
增加时关键行覆盖率下降。它还会读取逐题结果，要求 `current` 相对
`previous` 在文件前五和符号前十二上都不能出现命中回退。重算汇总后运行：

```sh
python3 eval/recall/check_gate.py
```

## 新题结果

每仓 20 题，首位列按仓库计数。其余列合计 40 题。三种关闭单项的对照均在新版初排上运行。

| 配置 | Entrix 首位 | Pero 首位 | 总 Top 1 | Top 3 | Top 5 | MRR@5 | 符号前 8 | 符号前 12 | 聊天调用 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 旧版初排 | 12 | 4 | 16 | 25 | 28 | 0.530 | 25 | 27 | 0 |
| 新版初排 | 11 | 5 | 16 | 28 | 29 | 0.548 | 28 | 29 | 0 |
| 关文件加分及路径召回 | 11 | 5 | 16 | 28 | 29 | 0.548 | 28 | 29 | 0 |
| 关反向导入 | 11 | 5 | 16 | 28 | 29 | 0.548 | 28 | 29 | 0 |
| 关图扩展 | 13 | 5 | 18 | 28 | 29 | 0.581 | 28 | 29 | 0 |
| 旧版 4B 按需 | 11 | 7 | 18 | 27 | 28 | 0.560 | 25 | 27 | 32 |
| 新版 4B 按需 | 13 | 8 | 21 | 28 | 30 | 0.621 | 28 | 29 | 32 |
| 旧版 35B 按需 | 14 | 8 | 22 | 28 | 28 | 0.621 | 25 | 27 | 32 |
| 新版 35B 按需 | 14 | 10 | 24 | 29 | 30 | 0.669 | 28 | 29 | 32 |
| Augment | 11 | 6 | 17 | 21 | 26 | 0.500 | - | - | - |

- 新版 35B 和 Augment 首位同时命中 16 题。仅 Memora 命中 Entrix 第 5、7、14 题和 Pero 第 8、9、12、13、16 题。仅 Augment 命中 Pero 第 7 题。配对的双侧精确 McNemar 检验未经多重比较校正，p ≈ 0.039。新版 35B 对旧版则为独占 3 比 1，p = 0.625。样本小且比较了多个配置，不能据此推断跨项目普遍优势。
- Pero 13 问如何检查物料层级深度。目标 `workspace.py` 中的 `parse` 从符号第 9 升到第 8，进入重排池后，4B 和 35B 都把它选到首位。Pero 16 问如何验证 `recordedAt` 的 UTC 格式，原目标未进前 12，新版排第 2，两种模型再次选中目标函数。
- 文件命中有时只定位到同文件中的相邻定义。按路径、短名和起始行同时匹配，35B 的首位符号命中从 14 升到 16。新初排仍有 11 道题的目标符号落在前 12 之外，全部来自 Pero。
- 4 道生成题提到“以下代码”或“下列代码”，检索时没有随附代码。全部保留原分。事后去掉 Entrix 第 3、13 题和 Pero 第 1、17 题，剩余 36 题中，新版 35B 命中 22，旧版 35B 命中 20，Augment 命中 15。
- 新题中，关闭文件级加分及路径召回影响了 9 题返回的文件列表，单独关闭反向导入影响了 1 题。两者均没有改变目标文件的汇总命中数。关闭全部图扩展后，Entrix 第 4、11 题初排升到首位。看到这一点后，额外用 `--no-expand --rerank=auto` 复查 35B。首位命中从 24 降到 23，Top 3 从 29 升到 30，Top 5 保持 30，模型调用从 32 升到 33。两道初排改善的题经重排后文件名次与开启扩展时相同。这组事后检查单列在[汇总表](summary.tsv)末尾。

## 旧题的 9 个漏检

初排覆盖了其中 **5 题**，其余 31 题没有掉出文件前五。40 题文件 Top 1 从 19 升到 24，Top 3 从 27 升到 32，Top 5 从 31 升到 36。目标符号进入前 8 的题数从 28 升到 35，进入前 12 的题数从 32 升到 35。

| 旧题 | 目标函数 | 原符号排名 | 新符号排名 | 新文件排名 |
|---|---|---:|---:|---:|
| Entrix 2 | `_count_symbol_commits` | 9 | 5 | 4 |
| Entrix 12 | `run_fitness` | 10 | 3 | 3 |
| Entrix 20 | `report_to_dict` | — | 8 | 5 |
| Pero 9 | `costs` | 10 | 1 | 1 |
| Pero 17 | `ComputerClient::start` | — | 8 | 5 |
| Pero 1 | `apply` | — | — | — |
| Pero 10 | `action_btn` | — | — | — |
| Pero 19 | `frame` | — | — | — |
| Pero 20 | `_chart` | — | — | — |

表中破折号表示符号未进前 12 或文件未进前 5。旧题见 [Entrix](../cost/entrix.tsv) 和 [Pero](../cost/pero.tsv)。

- Entrix 20 同时提到字符串键 `'state'` 和 `result.state`，可以在一个片段里核对。Pero 9 的 `part` 和 `base` 在同一函数中出现。Pero 17 的 `16MB` 在实现中写成了 `16 * 1024 * 1024`，单纯拆词会漏掉这个条件。
- 余下 4 题分别询问 Open 操作、按钮悬停、皮肤背景色、生成文档的 `schemaVersion`。这些行为在多个组件里都能找到，题目缺少页面或模块线索。目标函数均未进前 12，8 选 1 的重排无法补救。
- 反向导入对 Entrix 19 有帮助。关掉这一路时 `report_to_dict` 所在文件排首位。打开后，通过 `entrix/reporters/json_reporter.py` 第 8 行的导入找到 `JsonReporter`，目标文件从第 2 升到第 1。该题原本已在前五。

### 开发集各配置

| 配置 | Entrix 首位 | Pero 首位 | 总 Top 1 | Top 3 | Top 5 | MRR@5 | 符号前 8 | 符号前 12 | 聊天调用 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 旧版初排 | 10 | 9 | 19 | 27 | 31 | 0.593 | 28 | 32 | 0 |
| 新版初排 | 13 | 11 | 24 | 32 | 36 | 0.710 | 35 | 35 | 0 |
| 关文件加分及路径召回 | 13 | 11 | 24 | 32 | 36 | 0.711 | 34 | 35 | 0 |
| 关反向导入 | 12 | 11 | 23 | 32 | 36 | 0.699 | 35 | 35 | 0 |
| 关图扩展 | 13 | 11 | 24 | 33 | 36 | 0.718 | 35 | 35 | 0 |
| 旧版 4B 按需 | 15 | 12 | 27 | 29 | 31 | 0.711 | 28 | 32 | 30 |
| 新版 4B 按需 | 16 | 13 | 29 | 35 | 36 | 0.797 | 35 | 35 | 28 |
| 旧版 35B 按需 | 14 | 11 | 25 | 29 | 31 | 0.682 | 28 | 32 | 30 |
| 新版 35B 按需 | 15 | 11 | 26 | 35 | 36 | 0.755 | 35 | 35 | 28 |
| Augment | 13 | 7 | 20 | 24 | 28 | 0.565 | - | - | - |

## Memora 回归

[80 道旧题的逐题结果](memora.tsv)中，初排文件 Top 1 保持 45/80，4B 按需从 51 升到 54，35B 按需从 61 升到 63。三组文件 Top 5 均从 72 升到 73。两种按需模型各调用 62 次，原来各 63 次。初排首位答对的题目有 5 道新增、5 道退步，总数相同。

## 方法

2026-12-18 在同一台 Apple M4 Max 上，沿用[上轮](../cost/README.md)的公开快照、向量模型和本机聊天模型。每次查询只检索一个仓库的源码。排除 Git 历史、工作树修改、会话和记忆。

| 仓库 | 文件 | 符号 | 片段 | 已解析导入 |
|---|---:|---:|---:|---:|
| [Pero bab5d83](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770) | 3,307 | 40,675 | 58,663 | 11,057 |
| [Entrix 17a3c1d](https://github.com/phodal/entrix/tree/17a3c1dd0643696a26cbe036db51b57f680e6151) | 58 | 630 | 936 | 242 |

- `dev` 为第一轮的 40 道题，包含用于改进召回的 9 道漏题。旧版和 Augment 成绩从上轮逐题记录读取。另用 Memora 自身的 80 道题检查回归。开发集成绩只用于诊断。
- `blind` 为本轮[Pero 新题](pero.tsv)和[Entrix 新题](entrix.tsv)。[生成器](generate.py)用新盐值对路径、符号和行号做 SHA-256 排序。排除上次的路径和符号组合，过滤测试目录、常见测试命名和 Rust 内嵌测试标记。Entrix 可用文件较少，首次按 12 至 90 行抽取只够 19 题，最终两仓统一用 8 至 110 行的函数。每仓 20 个不同文件，题目可来自上轮文件中的其他函数。本机 Llama 3.1 8B 根据函数正文生成，每仓中文、英文各 10 题。自动拒绝直接写出函数名或文件名、语言不符及过短的问题。题集在评分前封存，排序实现冻结后才运行新题对照，没有根据成绩替换问题。
- 两版使用同一份 Qwen3-Embedding-0.6B-Q8_0 索引。两次检索的上限都是 12 个主符号。文件排名取首次出现的五个不同文件，关联边不另算。符号命中要求路径、短名和起始行一致。Symbol@8 表示目标能否进入重排池。Top 5 和 MRR@5 衡量目标文件，超出窗口记零。重排只移动前 8 个符号中的一个到首位，不能调入池外函数。
- `previous` 为 `42d952d`，`current` 为本次实现。`none` 是初排，4B、35B 均使用原有 `--rerank=auto` 的提示词及阈值。Qwen3-4B Q4_K_M 和 Qwen4-35B-A3B UD-Q4_K_M 分别在本机运行。关掉聊天提示缓存。早期部分测试和 Pero 建向量共用 GPU，耗时仅供诊断。
- `no-files` 仅关闭指定文件路径召回和跨符号汇总加分，保留原有 FTS 路径列。`no-imports` 仅取消反向导入扩展，保留原本的双向调用。`no-expand` 同时关闭反向导入和调用扩展，调用邻居仍作为证据展示。前两项通过[临时构建](ablations.sh)运行，不增加产品开关。
- Auggie 1.3.0-prerelease.202612140912 通过 MCP 的 `codebase-retrieval` 检索同一份公开源码。独立生成临时项目，等待索引完成确认，排除预热请求，按 `Path:` 原顺序去重。对方未返回统一符号坐标，只比较文件指标。
- 这套测试衡量单一指定文件的定位能力。生成题有上下文不充分、保留代码词汇或存在其他合理答案的可能。样本不能代表所有仓库或真实开发者提问分布。

## 复算

```sh
python3 eval/recall/compare_runs.py | diff -u eval/recall/summary.tsv -
shasum -a 256 crates/code/src/search.rs crates/code/src/search/*.rs crates/context/src/code/rank.rs src/main.rs | shasum -a 256
shasum -a 256 eval/recall/entrix.tsv eval/recall/pero.tsv
```

冻结值依次为 `83afcf1a7a8ca371dc67e14c406e67ebaa24360fbeb9f3db17230d9813145287`、`1aa199424cca6454b9bfcb5854b7d84bd281067be9c08b87685dd1201966e19b`、`63582c2c34d051652b72bdcc525fae325bdf32c8cb7b357f0e2e2864c753a5c3`。

## 重跑

按[上轮说明](../cost/README.md)准备公开仓库、独立临时目录 `work` 和端口 19385 的向量服务，运行相同的 `index` 命令。可复用同一个快照的完整索引。下面的 Bash 命令从仓库根目录执行，需要 Python 3.11 以上。

```sh
set -eu
mkdir "$work/previous-src"
git archive 42d952d | tar -x -C "$work/previous-src"
cargo build --release --locked --manifest-path "$work/previous-src/Cargo.toml" --target-dir "$work/previous-target"
cp "$work/previous-target/release/memora" "$work/previous"
cargo build --release --locked
cp target/release/memora "$work/current"
bash eval/recall/ablations.sh "$work"

measure() {
    local split="$1" repo="$2" engine="$3" model="$4" mode=base
    local bin="$work/$engine"
    local flags=(--work "$work" --embedding 19385)
    if [ "$split" = blind ]; then flags+=(--cases "eval/recall/$repo.tsv"); fi
    if [ "$engine" = no-expand ]; then bin="$work/current"; flags+=(--no-expand); fi
    if [ "$model" != none ]; then mode=auto; flags+=(--chat "$PORT" --label "$model"); fi
    python3 eval/cost/bench.py "$repo" "$mode" --binary "$bin" "${flags[@]}" \
        > "$work/$split-$repo-$engine-$model.tsv"
}
for repo in entrix pero; do
    measure blind "$repo" previous none
    for split in dev blind; do
        for arm in current no-expand no-imports no-files; do
            measure "$split" "$repo" "$arm" none
        done
    done
done
```

依次启动与上轮配置相同的 4B 和 35B 聊天模型。将 `PORT` 和 `MODEL` 设为实际端口及标签 `4B` 或 `35B`，每个模型执行一次下列循环。

```sh
for repo in entrix pero; do
    measure dev "$repo" current "$MODEL"
    measure blind "$repo" previous "$MODEL"
    measure blind "$repo" current "$MODEL"
    if [ "$MODEL" = 35B ]; then measure blind "$repo" no-expand 35B; fi
done
```

下面的 Auggie 命令将固定公开源码发给外部检索服务。需已登录的 Auggie CLI。`--collect` 核对结果和路径后替换本目录 `results.tsv`，单独运行脚本只读取已有数据。

```sh
for repo in entrix pero; do
    src="$PERO"
    if [ "$repo" = entrix ]; then src="$ENTRIX"; fi
    python3 eval/cost/bench.py "$repo" augment --cases "eval/recall/$repo.tsv" \
        --source "$src" > "$work/blind-$repo-Augment-mcp.tsv"
done
python3 eval/recall/compare_runs.py --collect "$work" > "$work/summary.tsv"
cp "$work/summary.tsv" eval/recall/summary.tsv
```
