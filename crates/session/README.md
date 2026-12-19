# memora-session

`memora-session` converts native agent transcripts into `memora.session/v1` JSONL and exports that session back to Omnigent, Claude Code, or a bounded brief.

It depends only on `memora-storage` for secret redaction. It does not open SQLite, call MCP, or mutate Git. Workspace landing lives in `memora-handoff`; Continue On orchestration lives in `memora-runtime`.

See [docs/session-jsonl.md](../../docs/session-jsonl.md) for the schema, converters and Continue On mapping.
