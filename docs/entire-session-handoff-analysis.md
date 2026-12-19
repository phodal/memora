# Entire Session Handoff 实测分析

## 范围

本次分析基于 Entire CLI 源码和一次本地 Git 实验仓库。实验使用的 CLI 提交为 `3cbf471331f7add26eb291f7ae3790aff3051b5c`，构建版本为 `0.14.2-nightly.202612180614.30649b0a4.0.20261218232912-3cbf471331f7`。

已验证的内容包括 CLI 构建、`entire enable`、Codex hooks、Git commit、checkpoint ref、普通 `git push`，以及 Entire MCP 的 OAuth、工具列表、资源读取和 transcript/checkpoint 查询。

## CLI 上传链路

```text
agent hooks
  -> .git/entire-sessions/<session-id>.json
  -> prepare-commit-msg / commit-msg / post-commit
  -> checkpoint condensation
  -> refs/entire/checkpoints/<prefix>/<checkpoint-id>
  -> .git/entire-checkpoint-push-queue.jsonl
  -> pre-push
  -> remote checkpoint ref
```

`entire enable --agent codex --yes --telemetry=false --project` 会安装 Codex hooks 和 Git hooks。session 状态文件记录 session、agent、model、transcript 路径、base commit、phase、prompt、transcript offset、最近 checkpoint、文件状态和 token ledger。

提交时，Entire 用 staged/committed file overlap 将代码变更和 session 关联起来，在 commit message 中加入 `Entire-Checkpoint: <id>` trailer。checkpoint 以独立 Git ref 保存，不会新建代码分支上的提交。一次实测生成了如下关系：

```text
commit 4e64a5a41926b39eeab74d127fd87c4d36c4b347
trailer Entire-Checkpoint: 01MA69G7F94FTX7DK7CWRAE7D3
ref refs/entire/checkpoints/d3/01MA69G7F94FTX7DK7CWRAE7D3
```

checkpoint 内容包含 `metadata.json`、`prompt.txt`、`transcript.jsonl`、`full.jsonl` 和 `content_hash.txt`。metadata 中包含 CLI 版本、checkpoint ID、分支、文件、agent、model、session ID、turn 数量和脱敏统计。

`pre-push` 读取 queue 文件并将 checkpoint ref 推送到同一个 remote。也可以配置单独的 checkpoint remote，或者关闭 session checkpoint 推送。

## MCP handoff 组成

Entire MCP 的 `handoff_get` 不是恢复一个原始 session ID。它把以下信息组合成接手上下文：

- Trail 的计划和验收标准
- 当前 change 的 gates
- open findings
- 上一个 agent 的最后用户请求
- 上一个 session 的停止位置
- 分页读取的 transcript
- 当前 branch 的 compare 结果

MCP 还提供 `checkpoint_get`、`transcript_read`、`history_for`、`search`、`file_read`、`compare`、`repo_get` 和 `trail_get`。资源模板包含 change handoff、checkpoint transcript、session transcript 和 trail。

因此，Entire 的核心关系是：

```text
Git commit
  <-> Entire-Checkpoint trailer
  <-> checkpoint ref
  <-> checkpoint metadata
  <-> transcript
  <-> Trail / Change / Finding / Gate
  <-> MCP handoff_get
```

## 对 Memora 的结论

Memora 当前是 project-bound SQLite、MemoryStore、session evidence 检索和 stdio MCP。它没有 Entire 所依赖的远端 Git checkpoint ref、agent transcript 文件和 Git hook 生命周期。因此不应复制 Entire 的 Git 存储实现。

Memora 已新增 `memora-handoff` crate。它保存目标、摘要、决策、待办、阻塞、项目相对文件引用、artifact 引用、源 sequence 和可选 checkpoint 引用。它不保存 token、MCP 凭据、环境变量、原始系统提示词或完整 transcript。

MCP 工具为：

- `session_handoff.create`
- `session_handoff.list`
- `session_handoff.get`
- `session_handoff.accept`
- `session_handoff.consume`

handoff 状态为 `open -> accepted -> consumed`，也支持 `cancelled` 和 `expired`。创建支持幂等 key，接受时要求 successor runtime 已重新鉴权并独立装配能力。敏感字段、绝对路径和 NUL 字符会被拒绝。

## 验证边界

- CLI 已真实构建并运行。
- 本地 hooks、commit trailer、checkpoint ref 和 bare remote push 已真实验证。
- Entire MCP OAuth、tools/list、resources/read、checkpoint/transcript/history 查询已真实验证。
- 临时仓库没有上传到 Entire 云端 repository。
- 本次 hook 实验手工构造了 Codex hook 输入，没有通过真实 Codex UI 生成完整 transcript。
- `entire status --json` 将该实验仓库的 Codex hooks 标记为 `trust_review_needed`，因为这些 hook 事件是手工注入的，不能把它当成完整的真实代理运行证明。
- `gh/entireio/cli` 可以通过 MCP 查询，`gh/phodal/memora` 当时尚未登记到 Entire。

