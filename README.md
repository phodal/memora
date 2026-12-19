<p align="center">
  <img src="web/memora.svg" width="88" alt="Memora">
</p>

<h1 align="center">Memora</h1>

<p align="center">Local-first, project-scoped memory for coding agents.</p>

<p align="center">
  <a href="https://github.com/phodal/memora/actions/workflows/ci.yml"><img src="https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  ·
  <a href="https://github.com/phodal/memora/releases">Releases</a>
  ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

Memora imports project rules and local coding sessions into a SQLite database. New records stay pending until you review them. Agents receive only approved memories for the selected project, packed into a configurable UTF-8 byte budget.

Everything runs locally. Memora includes a Rust library, CLI, MCP server, browser workbench and native macOS app.

> **Product tour**
> Open the [offline HTML tour](docs/demo.html) locally, or [download it from GitHub](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html). It is a read-only demo and does not need a model, server or database.

## Contents

- [How it works](#how-it-works)
- [Quick start](#quick-start)
- [Installation](#installation)
- [Workbench](#workbench)
- [MCP integration](#mcp-integration)
- [CLI reference](#cli-reference)
- [Code search](#code-search)
- [Code search benchmarks (中文)](docs/code-search-benchmarks.md)
- [Local models](#local-models)
- [Architecture](#architecture)
- [Privacy](#privacy)
- [Development](#development)

## How it works

Memora keeps the review boundary explicit.

1. **Import** rules and supported local sessions with `discover` and `scan`.
2. **Review** the imported evidence in the workbench or CLI. Approve, reject, revoke or reopen records. Distilled summaries and model-generated proposals remain pending until you decide.
3. **Recall** approved context through `memory.recall` or the CLI. Pending, rejected, revoked, superseded and expired records are excluded.

```mermaid
flowchart LR
    A[Project rules and agent sessions] -->|discover / scan| B[(SQLite database)]
    B --> C[Review in workbench or CLI]
    D[Agent proposals via MCP] -->|pending| C
    C -->|approve| B
    B -->|approved context| E[MCP clients]
```

The workspace is a four-layer stack. Dependencies point downward only.

| Layer | Crates | Responsibility |
| --- | --- | --- |
| L0 Foundation | [`memora-storage`](crates/storage), [`memora-model`](crates/model) | Shared SQLite access and local model clients |
| L1 Domain engines | [`memora-memory`](crates/memory), [`memora-code`](crates/code), [`memora-decision`](crates/decision), [`memora-knowledge`](crates/knowledge), [`memora-context`](crates/context), [`memora-handoff`](crates/handoff) | Import and review, code index and search, decision rules, Domain IR, retrieval and byte-budget packing, structured session handoff |
| L2 Application runtime | [`memora-runtime`](crates/runtime) | `MemoraService` plus workbench orchestration |
| L3 Host adapters | [`memora`](src/lib.rs), [`desktop/`](desktop) | CLI, MCP, Web HTTP, and the native desktop app |

`memora-code` does not depend on `memora-memory`. The root crate keeps the `Center` compatibility facade and opens projects through `MemoraService`.

## Quick start

Requirements are stable Rust with edition 2024 support and a C compiler.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

Try the complete import, review and recall flow without a model.

```sh
mkdir demo && cd demo
echo 'Run cargo test before release.' > AGENTS.md

memora discover
memora scan
memora inbox --limit 5
memora recall "prepare release"

memora distill "Run cargo test before release" 1
memora review 2 approve
memora recall "prepare release"
```

The final command returns the approved summary. Use `memora explain 2` to inspect its evidence and audit trail.

## Installation

| Method | Platforms | Notes |
| --- | --- | --- |
| Source build | macOS, Linux, Windows | The quickest way to use the current branch |
| [GitHub Releases](https://github.com/phodal/memora/releases) | macOS, Linux, Windows | Standalone CLI archives for x64 and ARM64 |
| [`@phodal/memora`](https://www.npmjs.com/package/@phodal/memora) | macOS, Linux, Windows | Requires Node.js 18 or later. Run `npx @phodal/memora web` |
| macOS app | macOS Apple silicon and Intel | Download `Memora.app` from the release assets |

The latest tagged release is **v0.0.2**. Features added after that release are available from a source build.

## Workbench

Start the browser workbench with:

```sh
memora web
```

Open the private local URL printed by the command and choose **打开文件夹**. Registering a folder and importing its records are separate actions. The interface is in Simplified Chinese.

| View | Purpose |
| --- | --- |
| 全局记忆 | Browse projects, search the database and revisit pinned summaries |
| 项目记忆 | Review suggestions, resolve conflicts and inspect the timeline |
| 资料库 | Filter by source or type, inspect evidence and create proposals |
| 上下文 | Preview the context that a task would receive within a byte budget |
| 问 Memora | Ask a local agent question and turn a cited answer into a proposal |

Opening a Git project also starts local indexing of tracked source files. Import session history with **导入项目记录**. If a trusted local chat model is available, **开始整理** proposes summaries and keeps conflicts separate for review.

Sync is disabled by default. In **项目记忆 → 同步与接入**, choose a 1, 5, 15 or 60 minute interval. Sync imports changes while Memora is running. **有变化时自动整理** also queues model review. Suggestions remain pending until you approve them.

The workbench can create project configuration for Codex, Claude Code or Cursor. Existing configuration files are never overwritten.

## MCP integration

Configure one stdio server per project. Use an absolute project path and give each client a distinct `--agent` label.

```json
{
  "mcpServers": {
    "memora": {
      "command": "memora",
      "args": ["--project", "/path/to/project", "mcp", "--agent", "editor"]
    }
  }
}
```

Each new session lists three core tools plus `tool.search`. The default set is `memory.search`, `memory.recall` and `memory.store`. With `--code` the core set becomes `code.search`, `code.context` and `code.read`.

Call `tool.search` with `{"query":"handoff."}`, an exact name or keywords. Each page returns up to eight definitions. Pass `next_offset` as `offset` for more. Newly discovered tools stay listed for this connection and trigger `notifications/tools/list_changed`. Clients can also call enabled tools by name directly. Discovery never enables code access.

The server does not scan or approve records. The available operations include the following.

| Tool | Purpose |
| --- | --- |
| `memory.search`, `memory.list` | Read approved memories for the bound project |
| `memory.recall` | Assemble approved context within a UTF-8 byte budget, with optional code-locus drift hints |
| `memory.verify` | Check evidence hashes, code loci and store integrity without changing review state |
| `memory.explain` | Show an approved memory and its contributing agent labels |
| `memory.store`, `memory.update`, `memory.supersede` | Submit proposals that stay pending until review |
| `knowledge.build` | Extract Domain IR from project docs, crates, memories and indexed symbols |
| `knowledge.query`, `knowledge.inspect`, `knowledge.expand` | Search and inspect eligible Domain IR nodes and typed paths |
| `knowledge.recall` | Assemble a task Context Pack with coverage gaps and grounding |
| `session_handoff.*` | Create, transfer, accept and resume structured session handoffs |
| `handoff.*` | Prepare, accept, read and complete WorkItem handoffs with immutable Context Packs |
| `checkpoint.list`, `checkpoint.show` | Read native work checkpoints as an intent → session → change → validation → commit/PR graph |
| `checkpoint.record`, `checkpoint.correlate` | Record a proposed checkpoint or correlate commits; heuristic links stay proposed until review |
| `checkpoint.for_commit`, `checkpoint.for_pr` | Open the same graph from a commit SHA or pull request number |
| `checkpoint.export` | Export a redacted evidence packet of confirmed checkpoints |

## CLI reference

Run `memora --help` or `memora <command> --help` for all options.

```sh
memora discover
memora scan
memora inbox --limit 5
memora web
```

| Task | Command |
| --- | --- |
| Include archived Codex sessions | `memora scan --archives` |
| Poll for changes | `memora watch --seconds 60` |
| Check imported sources | `memora sources` |
| Search local history | `memora search "release"` |
| Search imported conversations | `memora sessions "release" --agent codex` |
| Inspect a conversation occurrence | `memora session 42 --before 3 --after 4` |
| Inspect a record and its evidence | `memora explain 42` |
| Create a proposal from observations | `memora distill "Run tests before release" 42 57` |
| Approve a record | `memora review 42 approve` |
| Preview approved context | `memora recall "prepare release" --budget 4096` |
| Verify evidence hashes and store integrity | `memora verify` |
| Show semantic history for a symbol | `memora code history retry_payment` |
| Preview [domain candidates](crates/knowledge/README.md) from indexed Rust operations | `memora knowledge discover --scope crates/memory` |
| Build Domain IR from project sources | `memora knowledge build` |
| Assemble a task Context Pack | `memora context-pack "prepare release"` |
| Hand off a cloud session to local Memora | `memora handoff pull` then `memora handoff resume <id>` |
| Record a native work checkpoint | `memora checkpoint create "Add retry helper" --session sess-1 --file src/retry.rs` |
| Correlate commits with sessions | `memora checkpoint correlate --limit 32` |
| Review a proposed checkpoint | `memora checkpoint review <id> --approve` |
| Import local Entire checkpoints | `memora checkpoint import-entire` |
| Print a commit trailer | `memora checkpoint trailer <id>` |
| Install optional capture hooks | `memora checkpoint hook install` |
| Export confirmed checkpoint evidence | `memora checkpoint export --format markdown` |
| Propose summaries with a local model | `memora consolidate` |
| Build the vector index | `memora embed` |

## Code search

With `memora mcp --code`, use `code.context` to locate related files and signatures within a byte budget. Pass a returned handle to `code.read` in the same session to read verified source. See the [navigation guide](docs/code-navigation.md).

Code search indexes tracked Rust, Go, JavaScript, TypeScript, Python, Java, Kotlin, C and C++ files outside vendor directories in a Git working tree. Markdown, MDX and SQL get a separate text index with source line numbers. These documents do not generate code vectors. Go calls can be resolved within a package and through explicit imports in the same tracked Go module. Dynamic dispatch and external dependencies are not resolved.

The workbench watches for file changes and also polls every two seconds. An unambiguous identifier can return a verified definition without running the embedding model. During the initial scan, the first matching declaration may include a bounded preview even while the response is marked `literal_only`.

```sh
memora code-index
memora code "ContextEngine::simulate"
memora code-deps src/main.rs
```

`code` returns definitions, matching code and likely callers or callees with line ranges. Use `--lexical` to skip model calls, `--no-expand` to disable graph expansion, `--history` to include imported conversations and `--rerank` to opt into local reranking. `code-deps` lists resolved local imports and reverse dependencies. `memora code history <symbol>` lists chronological semantic changes for that symbol.

Build with `--features jev` for two optional CLI modes. `--rerank=bilingual` fuses the original query with an offline English translation. `--rerank=jev` can send uncertain queries, translations, file paths and code excerpts to TypeSafe. See [setup and Pero measurements](eval/decision/routing.md).


Semantic search requires a local embedding service. Re-run `code-index` after changing source or upgrading the index format. See the [code index guide](crates/code/README.md) and [evaluation notes](eval/README.md).

The [code search benchmark report (中文)](docs/code-search-benchmarks.md) tracks ranking quality, multi-file coverage and latency across versions. It separates regression results from blind tests.

The [Pero indexing retrospective](docs/pero-indexing-retrospective.md) compares cold starts, CPU/GPU scheduling, worktree reuse, retrieval quality and latency.

## Local models

Manual review, full-text search and keyword recall work without inference. Optional loopback services add consolidation, embeddings and reranking.

| Port | Service | Used for |
| --- | --- | --- |
| `18884` | Chat | Suggestions, consolidation and project chat |
| `18885` | Qwen3 embeddings | Vector indexing and semantic retrieval |
| `18886` | BGE reranking | Selecting the best results from a candidate pool |

Memora does not download model weights. Configure trusted local `llama-server` instances in the workbench or with environment variables. For an authenticated local server such as oMLX, set `MEMORA_CHAT_KEY_FILE` and `MEMORA_CHAT_KEY_PORT` before launching Memora.

## Architecture

- [`memora-storage`](crates/storage) and [`memora-model`](crates/model) provide shared SQLite access and local model clients.
- [`memora-memory`](crates/memory) stores imported evidence, proposals and review history in SQLite.
- [`memora-code`](crates/code) builds a local source index and resolves code relationships. It does not depend on `memora-memory`.
- [`memora-knowledge`](crates/knowledge) stores Domain IR nodes and typed relations with provenance and review state.
- [`memora-context`](crates/context) retrieves approved memories and packs them into a byte budget.
- [`memora-handoff`](crates/handoff) stores structured session handoffs, native work checkpoints, and portable envelopes through Git refs.
- [`memora-runtime`](crates/runtime) owns `MemoraService` and workbench orchestration.
- [`src/lib.rs`](src/lib.rs) keeps the `Center` facade. CLI, MCP, the web adapter and the desktop app call `MemoraService`.
- [`desktop/`](desktop) is a separate workspace. The native UI dispatches workbench commands in-process through [`desktop/src/studio/client.rs`](desktop/src/studio/client.rs). Opening the current session in a browser still starts the loopback HTTP adapter on the same runtime handle.

Rust hosts can depend on `memora` with `--no-default-features` and bind a project with `Center::open` or `MemoraService::open`. See [architecture and source formats](docs/architecture.md), [reference projects](docs/references.md) and [evaluation results](eval/README.md) for deeper details.

## Privacy

- The default database is `~/.local/share/memora/center.sqlite3`. It contains local history, paths, saved conversations, indexes and model caches.
- The workbench URL contains a temporary key with access to the selected database. Stop Memora to invalidate it.
- MCP clients can forward approved text to their model providers. Review connected clients and local proxy settings before use.
- Revoking a memory changes future recall and preserves its history and audit record.

## Development

Build the CLI and run the checks used by CI.

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_code_modules.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

The native macOS app additionally needs local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit).

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run --locked
```

For browser regression tests, install Playwright 1.57.0 and Chromium, then run `node scripts/check_workbench.cjs`.

## License

Memora is distributed under the [MIT License](LICENSE).
