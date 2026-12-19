# Universal session JSONL

Memora Continue On moves a conversation onto the current checkout, an isolated worktree, or a portable bundle. Different agents keep different native transcripts, so Memora first normalizes them into `memora.session/v1`.

The format is implemented by [`memora-session`](../crates/session). It is separate from the audited Handoff Context Pack: the pack still carries task intent, decisions and Git freshness, while the session JSONL carries the redacted conversation.

## Records

Each line is one JSON object.

The first record is the session header:

```json
{"schema":"memora.session/v1","record":"session","id":"ses_0123456789abcdef","provider":"claude","native_session_id":"a1b2c3d4-1234-5678-9abc-def012345678","product":"claude-code","title":"inspect TODO.md","workspace":{"branch":"main","head":"abc123"},"warnings":[]}
```

Later records are items:

| Field | Meaning |
| --- | --- |
| `kind` | `message`, `tool_call`, `tool_result`, `reasoning`, `compaction`, or `system` |
| `role` | `user`, `assistant`, `tool`, or `system` |
| `text` | Message, result, reasoning or compaction text |
| `call_id` / `name` / `input` | Tool pairing copied from Claude, Codex, Omnigent or Orca |
| `seq` | 1-based order inside the converted session |

Portable export drops absolute `cwd` values. Likely secrets are replaced with `[redacted]` and the header records `redacted_secret`. Credentials, environment variables and MCP configuration are not part of the format.

## Native inputs

`memora-session` detects and converts:

| Provider | Native shape |
| --- | --- |
| Claude Code | `type` + `message`, including `tool_use` / `tool_result` |
| Codex | `session_meta`, `response_item`, `event_msg` |
| Cursor | role/message transcript lines |
| Pi | `type=session` plus `type=message` |
| Omnigent | `record_type` `session_meta` / `item`, including `function_call` |
| Orca | adapter journal `meta` / `dispatch` / `frame` |
| Universal | `memora.session/v1` itself |

Export targets are `universal`, `omnigent`, `claude` and `brief`.

## Continue On mapping

Cursor Continue On migrates one conversation across This Mac, Cloud and Worktrees. Memora maps those targets without provisioning a cloud VM:

| Cursor target | Memora |
| --- | --- |
| This Mac | `memora continue --on local` |
| Worktrees | `memora continue --on worktree` |
| Cloud | `memora continue --on bundle` writes portable JSONL, a brief, and the Git branch/commit for another machine or product |

A dirty local checkout refuses to switch branches unless `--dirty stash` or `--dirty keep` is set. `--include-uncommitted` copies the current diff into a new worktree with `git stash create` and leaves the source checkout unchanged.

CLI paths may point at a transcript file. MCP `session.convert` and `session.continue` accept inline JSONL only.

## Commands

```sh
memora session-convert path/to/session.jsonl --to universal --portable
memora continue --from path/to/session.jsonl --on worktree --name review --include-uncommitted
memora handoff resume <id>
```

If a converted session was written for the handoff's `source_session_id`, resume appends the conversation brief so the successor sees both the work packet and the prior turns.
