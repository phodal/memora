# memora-handoff

`memora-handoff` 提供 project-scoped 的结构化 session handoff。

它只传递接手任务所需的工作上下文，包括目标、摘要、决策、待办、阻塞、项目相对文件和 artifact 引用。凭据、环境变量、MCP 配置、原始系统提示词和完整 transcript 必须留在源运行时或受控的历史服务中。

## 生命周期

```text
open -> accepted -> consumed
```

`cancelled` 和 `expired` 是终止状态。创建支持 `idempotency_key`，用于避免重复创建 successor session。

## 使用约束

- `changed_files` 必须是项目相对路径。
- 文本和列表项会执行 NUL 与常见 secret marker 检查。
- successor runtime 必须独立完成鉴权和 MCP/tool capability 装配。
- `source_sequence` 和 `source_checkpoint` 用于检测源会话的版本边界。

MCP 层通过 `session_handoff.create/list/get/accept/consume` 暴露这些操作。
