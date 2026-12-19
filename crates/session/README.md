# memora-session

`memora-session` converts native agent transcripts into `memora.session/v1` JSONL and exports that session back to Omnigent, Claude Code, Codex, Cursor, or a bounded brief.

It depends only on `memora-storage` for secret redaction. Conversion redacts native and universal transcripts, including header titles, and rejects session ids that are not safe filenames. It does not open SQLite, call MCP, or mutate Git. Workspace landing lives in `memora-handoff`; Continue On orchestration lives in `memora-runtime`.

See [docs/session-jsonl.md](../../docs/session-jsonl.md) for the schema, converters and Continue On mapping.
