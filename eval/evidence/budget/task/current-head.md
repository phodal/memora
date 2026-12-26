# 当前 HEAD 跨文件任务复测

2026-12-26。Memora 构建来源为 HEAD `75e97227263c46a5d15c76ce40e991f517a8b1d7`，未提交修改摘要由工作树提供，二进制 SHA-256 `91b0bf15e04c7b4dcbf06e719a14583209f6f92d6d8c18759b9b209818e777b1`。词法模式，清理继承的 `MEMORA_*` 后仅启用阶段 trace。没有运行 Auggie 云端。

## 冻结回归

使用 75 道 Rust ignore 冻结题的英文问法，快照树为 `a73e86cf81ef5eef16713ccacaf15c1fcb1ebb6a`，每题 3 个标注位置，均在 4096-token 上限下实测完整 JSON。采集及坐标、行内容、去重和预算验证使用 `eval/evidence/budget/task/check.py`。单档复核另行校验记录数量和阶段位图，因为原检查器要求三档完整数据。

| 结果 | 数值 |
| --- | ---: |
| 完整题目 | 52 / 75 |
| 关键行 | 191 / 225 |
| 跨文件任务完整 | 28 / 47 |
| 跨文件关键行 | 121 / 150 |
| 候选阶段遗漏 C | 9 |
| 排序阶段遗漏 R | 0 |
| 最终预算遗漏 B | 25 |
| 目标文件未返回（位图 `-`） | 0 |
| 目标文件已返回、关键行未返回（位图 `0`） | 34 |

跨文件任务有 7 题至少出现 C 遗漏，15 题至少出现 B 遗漏。题型分布为单函数 9/10、跨文件 13/20、配置 7/10、实现测试 9/15、接口实现 10/10、三跳 4/10。

逐题结果在运行产物 `/private/tmp/memora-current-frozen-en-4096.tsv`，SHA-256 `ba309653cc438d2a043a472d44d00ff8e20cbc57ba0090784ca6533674a6ad96`。它保留 `hits` 位图和 trace 的 `stages` 位图。旧题发布版 4K 是中英各问的 150 条记录，完整 100/150、366/450 行，不能直接和此处 75 条英文子集混为同一分母。当前 HEAD 相对最新历史版的全套三档双语回归仍未完成。

## 迁移集与新任务

PyDash 8.0.5 是旧迁移数据里的同一组 24 题，因此本轮 `/private/tmp/memora-current-pydash-en-4096.tsv` 只能算当前版本迁移复测，结果 19/24 完整、56/71 关键行，含 5 个预算遗漏和 5 个候选遗漏。不得称为独立新盲测。

另冻结 cachetools v7.3.6，HEAD `8e10b9f976bae42836de97fd41f699f4635d331f`，树 `0c77b4d0eda4f6b2f51ca29d8e5e008110c4b7f2`。采集 4 个英文跨文件调用—实现问题，验证共用 wrapper、LRU 装饰器工厂及实现位置，问题未包含目标实现行。4096 tokens 下 3/4 完整、6/9 关键行，三个未命中行都已进入排序但被预算排除。该批仅 4 条，查询与人工审查场景贴合，虽源码路径和坐标在采集前固定，仍不能代表广泛未参与调优的新题基准。原始记录在 `/private/tmp/memora-current-cachetools-fresh-4096.tsv`，SHA-256 `3951177b0b9f6b9be548907ad02a277334d1733b00b5742f5e186526a9961701`。

## 调整

将已有“单个显式路径与行号 → AST 调用位置 → 唯一已解析边 → 当前摘要和可见性”成对保护逻辑默认启用，优先在真实 JSON 预算中同时保留调用表达式与完整目标定义。`MEMORA_CALLSITE_PAIRING=0` 可用于对照。既有 128 条跨文件 RepoEval 结果中，英文 4K 完整配对由 2/64 提高到 41/64，中文由 0/64 到 41/64。Go HCL/Chi 保留题英文和中文在 2K、4K 均为 12/12。普通无位置查询仍走原排序路径。多仓总装仍有可能裁掉配对。

验证命令通过 `cargo fmt --all -- --check` 和 `git diff --check`。调用点定向测试 `task_pairs_a_verified_call_position_with_its_complete_dependency` 与 `task_pairs_a_go_package_call_but_does_not_expand_a_shadowed_call` 均通过，`memora-runtime` 92 项测试通过，MCP `context_only_catalog_keeps_only_bounded_read_tools` 通过。完整 `cargo test --workspace` 在将 `refinement_goes_past_eight_and_shares_the_completed_body_set` 的测试等待上限从 3 秒调整为 60 秒后通过，`code_indexing` 26 项、`memora-code` 327 项、任务上下文 28 项及其余 workspace 测试均无失败。该调整只改变并行 SQLite 竞争下的测试等待容忍度，不改变索引逻辑。新增 `--context-only` 的 macOS 启动路径也已纳入 Git 搜索准备。该更改未实现外部来源持久索引、同步删除对账或权限变更失效。
