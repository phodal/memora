# memora-handoff

`memora-handoff` 是 Handoff 领域与持久化 crate。它保存 WorkItem、SessionRef、不可变 Context Pack 和追加式审计事件，并继续提供 project-scoped 的结构化 session handoff，以及云端 / 远端 Agent 到本地 Memora 的跨端搬运。

它只传递接手任务所需的工作上下文，包括目标、摘要、决策、待办、阻塞、项目相对文件、artifact 引用和 Git 边界。凭据、环境变量、MCP 配置、原始系统提示词和完整 transcript 必须留在源运行时或受控的历史服务中。

## 生命周期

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

## 使用约束

- `changed_files` 必须是项目相对路径，拒绝绝对路径和 `..`。
- 文本字段会执行 NUL 与常见 secret marker 检查。
- successor runtime 必须独立完成鉴权和 MCP/tool capability 装配。
- 导入时校验 envelope digest 与 payload `content_hash`。

CLI：`memora handoff create|list|show|export|import|push|pull|accept|consume|cancel|resume`

MCP：`session_handoff.create|list|get|accept|consume|cancel|export|import|pull|resume`

WorkItem MCP：`handoff.prepare|get|accept|context|complete|list|reject|cancel|refresh|renew|recover`

MCP 可用 `memora mcp --agent codex --session <native-session-id>` 注入当前运行时的原生 Session ID。省略 `source_session` 或 `target_session` 时，WorkItem handoff 会自动绑定该 SessionRef。CLI 的 `handoff context` 支持 `--cursor` 和 `--max-bytes` 继续读取分页 Context Pack。

`session_handoff.resume` 和 `session_handoff.accept` 返回的 `context_pack` 是当前本地恢复快照，并会写入不可变 `handoff_context_pack`。它不包含凭据、原始 transcript 或运行时 token。WorkItem 交接通过 `handoff.context` 按 section 和 cursor 读取已持久化快照。
