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

```json
{"schema":"memora.session/v1","record":"item","id":"itm_1","seq":1,"kind":"message","role":"user","text":"inspect TODO.md"}
{"schema":"memora.session/v1","record":"item","id":"itm_2","seq":2,"kind":"tool_call","role":"assistant","call_id":"toolu_read_1","name":"Read","input":{"file_path":"TODO.md"}}
```

| Field | Meaning |
| --- | --- |
| `schema` / `record` | `memora.session/v1` and `item` |
| `id` / `seq` | Item id and 1-based order inside the converted session |
| `kind` | `message`, `tool_call`, `tool_result`, `reasoning`, `compaction`, or `system` |
| `role` | `user`, `assistant`, `tool`, or `system` |
| `text` | Message, result, reasoning or compaction text |
| `call_id` / `name` / `input` | Tool pairing copied from Claude, Codex, Cursor, Omnigent or Orca |
| `timestamp` / `model` / `is_error` | Optional native metadata when the source transcript has it |

Portable export drops absolute `cwd` values. Likely secrets are replaced with `[redacted]` and the header records `redacted_secret`, including universal JSONL input and header fields such as `title`. Credentials, environment variables and MCP configuration are not part of the format.

Session `id` values must be a non-empty filename of at most 128 bytes using only `[A-Za-z0-9_-]`. Continue On writes `.memora/sessions/{id}.jsonl` and `.brief.md` only after that check, and it refuses a symlinked `.memora`, `.memora/sessions`, or target file.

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

Export targets are `universal`, `omnigent`, `claude`, `codex`, `cursor` and `brief`.

## Continue On mapping

Cursor Continue On migrates one conversation across This Mac, Cloud and Worktrees. Memora maps those targets without provisioning a cloud VM:

| Cursor target | Memora |
| --- | --- |
| This Mac | `memora continue --on local` |
| Worktrees | `memora continue --on worktree` |
| Cloud | `memora continue --on bundle` writes portable JSONL, a brief, and the Git branch/commit for another machine or product |

A dirty local checkout refuses to switch branches unless `--dirty stash` or `--dirty keep` is set. `--include-uncommitted` copies tracked changes with `git stash create` and also copies untracked non-ignored files into the new worktree, leaving the source checkout unchanged. Ignored files stay behind, and an untracked symlink that resolves outside the repository is refused.

Native JSONL conversion skips a non-empty line that is not valid JSON and records `malformed JSONL line N: skipped invalid JSON` in `warnings`.

CLI paths may point at a transcript file. MCP `session.convert` and `session.continue` accept inline JSONL only.

## Commands

```sh
memora session-convert path/to/session.jsonl --to universal --portable
memora continue --from path/to/session.jsonl --on worktree --name review --include-uncommitted
memora handoff resume <id>
```

If a converted session was written for the handoff's `source_session_id`, resume appends the conversation brief so the successor sees both the work packet and the prior turns. Resume always reports the current branch and commit. `memora handoff resume <id> --on worktree --name review` lands the workspace first, then returns the same conversation and landing report.
