# memora-handoff

`memora-handoff` 是 Handoff 领域与持久化 crate。它保存 WorkItem、SessionRef、不可变 Context Pack、追加式审计事件和原生 `work_checkpoint` 图，并继续提供 project-scoped 的结构化 session handoff，以及云端 / 远端 Agent 到本地 Memora 的跨端搬运。

它只传递接手任务所需的工作上下文，包括目标、摘要、决策、待办、阻塞、项目相对文件、artifact 引用和 Git 边界。凭据、环境变量、MCP 配置、原始系统提示词和完整 transcript 必须留在源运行时或受控的历史服务中。

## 从工作交接代码提取领域规则

接手人报告 `blocked` 后，原任务还开放吗？可以从 [WorkStore::complete](src/work.rs) 核对交接状态、版本与租约检查、事务写入和完成事件。[通用提取器](../knowledge/README.md) 从索引读取操作事实。下面的业务含义是审核时要检验的假设。

| 模式 | 审核时核对的依据 |
|---|---|
| `event` | 交接表更新后记录 `work_item_closed=false`。这是事件字段，不能单独证明所有工作项状态都不变。检查同事务的其他写入和调用的辅助函数 |
| `guarded_write` | 版本和租约持有者检查，以及条件更新中的谓词 |
| `branch_check` | 在 `refresh` 中核对两个互斥分支。已领取时检查租约，其他允许刷新的状态检查操作者 |

在 Memora 仓库根目录运行以下命令。默认构建的 CLI 会先刷新 Git 跟踪文件的代码索引。MCP 的 `knowledge.build` 只有开启 `--code` 才会刷新代码索引。

```sh
memora knowledge build
memora knowledge query 'WorkStore::complete' --candidates
memora knowledge inspect <候选ID>
```

核对 `source`、`evidence`、关联和摘要后，本地审核人用 `memora knowledge review <候选ID> approve` 采纳，或用 `reject` 拒绝。已采纳的规则可用 `revoke` 撤回，拒绝或撤回后可用 `reopen` 重新进入待审。每次动作记录审核人、时间和目标摘要。测试关联需要单独审核，只表示存在对应测试，无法证明本轮运行结果。

MCP 没有审核工具。候选可通过 `knowledge.query` 的 `include_candidates` 显式查看。日常使用 `knowledge.recall` 查询，或在 `handoff.prepare` 中传入以下请求，再用 `handoff.context` 读取 `domain_context` 和 `evidence`。

```json
{
  "work_item": {"title": "检查阻塞结果", "goal": "确认接手后的任务状态"},
  "reason": "review",
  "context_request": {
    "query": "WorkStore::complete 的 work_item_closed 如何记录？",
    "include_domain": true,
    "include_memory": false
  }
}
```

代码规则只在本地审核通过且证据仍有效时进入上述两条召回路径，不写入个人记忆。原有文档可以独立命中，`declared` 表示设计声明。判断现行实现时，查找带 `claim:` 来源、审核结果和代码位置的规则。

每次审核和读取都核对实现文件的内容摘要。即使没有提交或重建，修改、删除文件或撤回采纳也会让旧规则退出召回。旧快照保持不变，`handoff.get` 显示 `stale`，读取受影响的正文会返回 `stale_domain`。用当前版本执行 `handoff.refresh` 生成新包。再次构建后，通过旧 ID 仍能检查审核历史，变更后的候选需重新审核。按文件校验会让同一文件的无关编辑触发重审。单函数规则只核对所在文件，聚合和限界上下文会核对证据路径涉及的多个文件。

记忆被撤销、过期或失去来源支持后，旧包中的 `memory_context` 会返回 `stale_memory`。即使尚未构建知识图，引用这些记忆的 `domain_context` 也会返回 `stale_domain`。受影响的整包和证据读取需要先刷新，任务目标等独立章节仍可读取。

可在临时 Git 项目和独立数据库里复测整条路径，脚本会自动模拟本地审核、撤回和源码变更。

```sh
cargo build --locked --bin memora
python3 scripts/check_handoff_rules.py
```

## 会话搬运的生命周期

```text
open -> accepted -> consumed
```

`cancelled` 和 `expired` 是终止状态。创建支持 `idempotency_key`。`accept` 会校验 `allowed_agent_ids` 与 `required_capabilities`。

## 云端到本地

云端 Agent 与本地 Memora 不共享 SQLite。交接走仓库已有的 Git remote，或一份可离线传递的 envelope：

```text
cloud:  memora handoff create / export / push
          -> refs/memora/handoffs/<portable-id>
          -> optional .memora-handoff.json
local:  memora handoff pull / import
          -> freshness check
          -> accept / resume Context Pack
          -> consume
```

1. 在云端创建 handoff，写入 `source_runtime`、`git_branch`、`base_commit`、`head_commit`。
2. `export` 生成带 `content_hash` 和 envelope digest 的 `memora.handoff-envelope/v1`。
3. `push` 把 envelope 写到 `refs/memora/handoffs/<portable-id>` 并推到 `origin`。
4. 本地 `pull` 或 `import` 校验 schema、digest、secret 和路径后，幂等写入本地 SQLite。
5. `resume` / `accept` 对照本地分支、HEAD 和 `changed_files` 报告 behind / diverged / dirty，并装配可交给 Cursor、Codex 或 Claude Code 的 brief。
   Runtime 响应同时包含 `memora.handoff-context/v1` 结构化 Context Pack 摘要，列出任务、决策、待办、工作区状态、选中的本地 Memory ID、预算和警告。
   若同一 `source_session_id` 已通过 Continue On 写出 `.memora/sessions/*.jsonl`，resume 会附上脱敏后的对话摘录。

## Continue On

Cursor Continue On 把同一段对话迁到 This Mac、Worktree 或 Cloud。Memora 用 `memora continue` 对齐这三步，但不创建云端虚拟机：

```text
native JSONL -> memora.session/v1 -> local checkout | .memora/worktrees/<name> | portable bundle
```

`--on local` 留在当前检出。`--on worktree` 在 `.memora/worktrees/<name>` 建立隔离工作树。`--on bundle`（也接受 `cloud`）只写出可移植会话、brief 和 Git 边界，供另一台机器或另一个产品导入。脏工作区切换分支需要 `--dirty stash` 或 `--dirty keep`。`--include-uncommitted` 用 `git stash create` 把未提交改动带进新 worktree。

格式与转换见 [session JSONL](../../docs/session-jsonl.md)。

## 使用约束

- `changed_files` 必须是项目相对路径，拒绝绝对路径和 `..`。
- 文本字段会执行 NUL 与常见 secret marker 检查。
- successor runtime 必须独立完成鉴权和 MCP/tool capability 装配。
- 导入时校验 envelope digest 与 payload `content_hash`。

CLI：`memora handoff create|list|show|export|import|push|pull|accept|consume|cancel|resume`

MCP：`session_handoff.create|list|get|accept|consume|cancel|export|import|pull|resume`

WorkItem MCP：`handoff.prepare|get|accept|context|complete|list|reject|cancel|refresh|renew|recover`

`session_handoff.resume` 和 `session_handoff.accept` 返回的 `context_pack` 是当前本地恢复快照，并会写入不可变 `handoff_context_pack`。它不包含凭据、原始 transcript 或运行时 token。WorkItem 交接通过 `handoff.context` 按 section 和 cursor 读取已持久化快照。
