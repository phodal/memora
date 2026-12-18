<div align="center">

<img src="web/memora.svg" width="88" alt="Memora">

# Memora

**Local-first, project-scoped memory for coding agents.**

[![CI](https://github.com/phodal/memora/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/phodal/memora/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**English** · [简体中文](README.zh-CN.md)

[How it works](#how-it-works) · [Quick start](#quick-start) · [Installation](#installation) · [Workbench](#workbench) · [MCP](#connect-an-mcp-client) · [CLI](#command-line) · [Code search](#code-search) · [Local models](#optional-local-models) · [Privacy](#privacy)

</div>

Memora imports project rules and local coding sessions into a per-project SQLite database, keeps every imported record **pending** until you review it, and serves only **approved** memories to agents over MCP within a UTF-8 byte budget.

It ships as a Rust library, a CLI, an MCP server, a browser workbench, and a native macOS app. Records stay on your machine.

![Atlas project overview showing four suggestions, one conflict, and five approved memories](docs/screenshots/overview.jpg)

[Download the offline HTML tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) · [View source](docs/demo.html). Open the saved file in a browser and use ← and → to explore four read-only views. The screenshots and HTML snapshots come from a running workbench seeded with synthetic Atlas project rules; viewing them needs no model or server.

## How it works

1. **Import.** `discover` lists the sources Memora can read; `scan` imports them. Supported sources are selected local session formats from Codex, Claude Code, Cursor, Qoder, Pi and OpenCode, plus project files such as `AGENTS.md`, `CLAUDE.md`, `.cursorrules` and rule directories. All new records start **pending**.
2. **Review.** Inspect the original source, then approve, reject, revoke or reopen records. You can distill selected observations into a concise summary, or let a local chat model propose summaries. Conflicting proposals are listed separately and are never approved automatically.
3. **Recall.** Agents call `memory.recall` and receive current, approved memories for the bound project, packed into a UTF-8 byte budget. Pending, rejected, revoked, superseded and expired records are not returned.

```mermaid
flowchart LR
    A[Agent sessions and project rules] -->|discover / scan| B[(SQLite, per project)]
    B --> C[Local review in workbench or CLI]
    C -->|approve| B
    D[Agent proposals via MCP] -->|pending| C
    B -->|approved only, byte budget| E[MCP clients]
```

The core is split into [`memora-memory`](crates/memory) (import, storage, review), [`memora-code`](crates/code) (code index and graph search) and [`memora-context`](crates/context) (read-only retrieval, ranking and byte budget). The [`memora`](src/lib.rs) crate keeps the `Center` facade and hosts the CLI, MCP server and workbench. See [Architecture and source formats](docs/architecture.md) (in Chinese) for details.

## Quick start

Build the CLI from source (stable Rust with edition 2024 support and a C compiler):

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

Create a small project with one rule and walk it from import to recall:

```sh
mkdir demo && cd demo
echo 'Run cargo test before release.' > AGENTS.md

memora discover               # lists AGENTS.md as a "rules" source
memora scan                   # imports it; new records are pending
memora inbox --limit 5        # shows the pending record, id 1
memora recall "prepare release"   # returns empty text: nothing is approved yet

memora distill "Run cargo test before release" 1   # prints the new proposal id, e.g. 2
memora review 2 approve       # prints "active"
memora recall "prepare release"
```

The last command returns the approved summary:

```json
{
  "text": "[#2] Run cargo test before release\n",
  "selected": [2],
  "over_budget": [],
  "bytes": 35
}
```

`memora explain 2` shows the summary together with its evidence (`AGENTS.md`, line 1) and audit trail. Project commands default to the current directory; pass `--project <path>` to target another folder and `--db <path>` before the subcommand to use another database. No model is needed for this flow.

To do the same in the UI, open the folder in the [workbench](#workbench), click **导入项目记录**, distill the rule in **资料库**, approve the summary, and run **模拟召回** in **上下文**.

## Installation

| Method | Platforms | Notes |
| --- | --- | --- |
| Source build | macOS, Linux, Windows | Matches this branch. See [Quick start](#quick-start). |
| [GitHub Releases](https://github.com/phodal/memora/releases) | macOS, Linux (glibc), Windows; x64 and ARM64 | Standalone CLI archives. Put the executable on your `PATH`. |
| macOS app | macOS Apple silicon and Intel | [Apple silicon](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-arm64.zip) · [Intel](https://github.com/phodal/memora/releases/download/v0.0.2/Memora-0.0.2-darwin-x64.zip). Move `Memora.app` to Applications. The app is ad-hoc signed and not notarized, so macOS may block the first launch. |
| [`@phodal/memora`](https://www.npmjs.com/package/@phodal/memora) on npm | macOS, Linux (glibc), Windows; x64 and ARM64 | Requires Node.js 18 or later. Bundles prebuilt binaries, no postinstall download. Run `npx @phodal/memora web`. |

Memora is an early prototype. The latest release is v0.0.2. Features added on `main` after that release, such as code search and session search, are only available from a source build.

If you upgrade the macOS app from 0.0.1, replace it manually once; optional automatic updates start with 0.0.2.

## Workbench

The macOS app opens the workbench directly. For browser access on macOS, Linux or Windows, run `memora web` and open the private local URL it prints, then enter the absolute folder path on the machine running Memora. The interface is in Simplified Chinese.

Choose **打开文件夹** to select a project, then **导入项目记录** to read its rules and local coding sessions. Opening a folder only registers it; importing is a separate step.

| View | What you can do |
| --- | --- |
| 全局记忆 (Global memory) | Browse projects, search across the database, and revisit pinned summaries. |
| 项目记忆 (Project memory) | Review suggestions in batches, resolve conflicts individually, and trace changes on the timeline. |
| 资料库 (Library) | Filter by source or type, inspect evidence, and turn selected observations into a proposal. |
| 上下文 (Context Lab) | Compare actual MCP recall with a trial that includes selected pending records. Trials do not change approvals. |
| 问 Memora (Ask Memora) | Press ⌘J to ask a question, inspect citations, or turn an answer into a proposal for review. |

With a local chat model running, **开始整理** groups observations and proposes up to 24 ordinary suggestions per run, with conflicts listed separately. Check the evidence before approving with **采纳所选**.

| Review suggestions | Resolve a conflict |
| --- | --- |
| [![Select two proposals and inspect the original project rule](docs/screenshots/review.jpg)](docs/screenshots/review.jpg) | [![Compare two competing import policies and their sources](docs/screenshots/conflict.jpg)](docs/screenshots/conflict.jpg) |
| Check the source of a proposed release checklist before approving a batch. | Decide whether a large import should be split or processed in the background. |

**上下文** shows which approved rules fit a task. In this example, two release checks fit within a 512-byte budget.

![Context Lab in dark mode with two selected rules using 163 of 512 bytes](docs/screenshots/context.jpg)

### First run

In an empty workspace, **查找最近项目** checks the first line of up to 128 recently modified Codex, Claude Code, Pi and Qoder session files and lists up to five available folders. Selecting a folder registers it.

With a trusted offline model running, choose **导入并整理** or **仅导入**. Without a model, import and distill records manually in 资料库.

### Sync and connections

In **项目记忆 → 同步与接入**, choose a 1, 5, 15 or 60 minute interval. Sync is off by default, and each project remembers its setting. While the app or web server runs, sync imports changes even with the browser tab closed; quitting pauses it until the next launch. Sync alone only imports records. Enable **有变化时自动整理** to also queue model review, which waits for a chat model started by Memora. Suggestions stay pending until you decide. Vector indexing remains manual.

In **本地模型**, choose a trusted local `llama-server`, put it on `PATH`, or set `MEMORA_LLAMA_SERVER`. Select a chat GGUF with structured output support (the first shard for split files) and click **启动**. Qwen3 embeddings and BGE reranking are configured separately. Memora does not download weights; it stops its own servers on exit and leaves external services running.

On macOS, **桌面应用更新** offers manual checks or optional checks at launch; automatic updates are off by default. The installed app checks the public GitHub release and verifies SHA-256 against GitHub metadata, bundle identity, version, architecture and code signature before asking you to restart. An ad-hoc signature does not authenticate the publisher.

To connect an agent, select Codex (`.codex/config.toml`), Claude Code (`.mcp.json`) or Cursor (`.cursor/mcp.json`), preview the configuration, and choose **创建项目配置**. Existing files are never overwritten. The generated config contains local executable, project and database paths, so keep it out of version control.

## Connect an MCP client

Configure one stdio server per project. Use the same absolute project path and database across clients, and give each client a distinct `--agent` label. If your client cannot find `memora` on its `PATH`, use the absolute path to the executable.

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

The server does not scan on startup, and it exposes no scan or approval tools.

| Tool | Behavior |
| --- | --- |
| `memory.search`, `memory.list` | Read current, approved memories of the bound project. |
| `memory.recall` | Assemble approved task context within a UTF-8 byte budget (default 4096, capped at 32768). Optional `files` and `symbols` match approved memory text without opening those files. |
| `memory.explain` | Show an approved memory and contributing agent labels, without source paths or transcripts. |
| `memory.store`, `memory.update`, `memory.supersede` | Submit proposals. They stay pending until a human approves them. |

## Rust library

Rust hosts can use [`memora-memory`](crates/memory) for import and review, then attach [`memora-context`](crates/context) with `ContextEngine::for_store(&store)` for retrieval. Both crates work without a UI or a model service by default. See the [context tests](tests/context.rs).

To embed the core, run `cargo add memora --path ../memora --no-default-features` from a sibling crate. `Center::open(db_path, project_dir)` binds a project. See the [lifecycle tests](tests/lifecycle.rs) for a complete example.

## Command line

Run `memora --help` or `memora <command> --help` for all options.

```sh
cd /path/to/project
memora discover
memora scan
memora inbox --limit 5
memora web
```

| Task | Command |
| --- | --- |
| Include archived Codex sessions | `memora scan --archives` |
| Poll for changes in the foreground | `memora watch --seconds 60` |
| Check imported sources | `memora sources` |
| List pending records | `memora inbox --limit 5` |
| Search local history, including pending records | `memora search "release"` |
| Find messages in imported conversations | `memora sessions "release" --agent codex` |
| Inspect nearby and closing messages using a result's `occurrence` | `memora session 42 --before 3 --after 4` |
| Inspect a record and its evidence | `memora explain 42` |
| Combine observations into a proposal | `memora distill "Run tests before release" 42 57` |
| Approve, reject, revoke or reopen a record | `memora review 42 approve` |
| Preview approved context within a UTF-8 byte budget | `memora recall "prepare release" --budget 4096` |
| Explain matches for a task, file and symbol | `memora recall "adjust review" --file src/mcp.rs --symbol Recall --trace` |
| Propose summaries with a local chat model | `memora consolidate` |
| Build the local vector index | `memora embed` |

**资料库 → 历史会话** provides the same conversation search in the workbench. Repeated text has a separate occurrence in each conversation. Run `memora embed --history` to add local semantic matches. History and code search are local only and are not exposed over MCP.

## Code search

Code search is a local Context Engine feature on `main`.

```sh
memora code-index
memora code "ContextEngine::simulate"
memora code-deps src/main.rs
```

- `code-index` indexes tracked files in a Git working tree: Rust, JavaScript (`js`, `jsx`, `mjs`, `cjs`), TypeScript (`ts`, `mts`, `cts`, `tsx`) and Python. Rerun it after edits.
- `code` returns definitions, the best matching chunk, and likely callers and callees, with line ranges. Ranking expands one hop along calls by default, favoring callees for implementation queries and callers for usage, impact and test queries. Resolved links report a `resolution` basis and a heuristic `confidence`; treat inferred calls as navigation hints. `--no-expand` keeps the links without changing the ranking, `--lexical` skips model calls, and `--history` (after `scan`) adds local conversation messages, which may include unreviewed material.
- For Rust methods, receiver types are inferred from local annotations, constructor calls, parameters and fields. For a literal operation sent through a JSON POST wrapper to a tagged Rust command, `dispatches` can show the browser entry, wrapper, match arm and implementation. Try `memora code model_status --lexical` in this repository. See the [P1 evaluation](eval/p1/README.md).
- `implementation_basis` explains when a verified command path, a method called by a test, or a callee matching the requested action changed the ranking.
- `--rerank` and `--rerank-full` are opt-in and conflict with `--lexical`. With `--rerank`, a first result already supported by a matching command or test can be kept with `rerank.status` set to `graph` and no chat call. Otherwise up to eight compact excerpts go to the configured loopback chat model, which may move one result to first place. `--rerank-full` compares the original excerpts even when the graph suggests an answer. Both keep the original order on model failure. See the [first-hit and latency evaluation](eval/first/README.md).
- For semantic code search, run `memora code-index --embed` and `memora embed --history`. After upgrading, rerun `code-index` to rebuild the index.
- `code-deps` takes a project-relative file path and lists resolved local imports and reverse dependencies with source line, local alias and target file. Resolution is syntax-based and can miss dynamic imports and package aliases.

## Optional local models

Manual review, full-text search and keyword recall work without inference. For semantic retrieval, run the services you need in separate terminals, using trusted offline llama.cpp servers with weights kept outside the repository.

| Loopback port | Purpose | When needed |
| --- | --- | --- |
| `18884` | Chat, consolidation, English translations | Generating suggestions, asking questions, or building a bilingual index |
| `18885` | Qwen3 embeddings | Building or querying a vector index |
| `18886` | BGE reranking | Selecting up to three results from a pool of 16 |

In **项目记忆 → 模型设置**, set the chat port, exact chat model ID and embedding port for this database. A blank ID selects the first catalog entry. Custom ports apply to interactive tasks; background review always waits for a server launched by Memora on port `18884`. Use `consolidate --port` to override the saved chat port for one run.

For an authenticated local chat server such as oMLX, set `MEMORA_CHAT_KEY_FILE` to a private file containing only the bearer key and `MEMORA_CHAT_KEY_PORT` to the trusted port before launching Memora. The key is kept out of the database and browser, and local OpenCode is disabled when a key file is configured.

<details>
<summary>llama.cpp launch commands and model requirements</summary>

Use a chat model that supports JSON Schema output through `/v1/chat/completions`.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18884 \
  -m /path/to/chat-model.gguf -c 24576 -np 1 --reasoning off
```

For embeddings, use Qwen3-Embedding-0.6B Q8_0 with 1,024 dimensions and the exact alias shown here.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18885 \
  --alias Qwen3-Embedding-0.6B-Q8_0 -m /path/to/Qwen3-Embedding-0.6B-Q8_0.gguf \
  --embedding --pooling last -c 8192 -b 8192 -ub 8192 -np 1
```

For reranking, use a server with `/v1/rerank` support and BGE-reranker-v2-m3 Q8_0.

```sh
llama-server --offline --no-ui --host 127.0.0.1 --port 18886 \
  --alias bge-reranker-v2-m3 -m /path/to/bge-reranker-v2-m3-Q8_0.gguf \
  --reranking -c 8192 -b 8192 -ub 8192 -np 1
```

</details>

After scanning, run `memora consolidate` to propose summaries and `memora embed` to index approved records and current suggestions. Add `--history` to include pending observations, or `--english` to generate English translations of Chinese summaries for long English queries; translations affect scoring only, and results keep the source text.

Indexed projects combine lexical and vector matches. If the reranker is unavailable, Memora falls back to the first three candidates; if embeddings are unavailable, keyword retrieval still works.

### Agent Client Protocol

Memora starts an ACP session when you send a message in project chat. On macOS, the local OpenCode option uses a temporary home, an empty working directory, and a loopback-only network policy when `sandbox-exec` is available. The built-in agent uses the local chat model. Project chat recalls approved memories by default; you can explicitly attach a record for review.

## Privacy

- **Keep the database private.** The default is `~/.local/share/memora/center.sqlite3`. It contains plaintext history, paths, saved conversations, indexes and model caches. Keep it outside repositories and synced folders.
- **Protect the workbench URL.** Its temporary key grants access to the entire database. Stop the process to invalidate the URL.
- **Review what leaves your machine.** MCP clients may forward approved text to their model providers. External ACP agents in the browser receive your typed prompt and project path and may have independent filesystem and network access. A local proxy can also forward data remotely.
- **Revocation affects future recall.** It preserves history and audit records. Project scoping assumes a trusted local user; agent labels do not authenticate callers.

## Development

### Build the macOS app from source

The desktop app draws the workbench natively with GPUI, using the same copy, layout and loopback API as the browser, and keeps Pero's native ChatPanel. Building it requires Node.js and local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit). The CLI and browser build independently.

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run --locked
```

Tested with Pero `bab5d833` and GPUI Kit `e97fe438` (0.11.0). The wrapper applies Pero's patches to a build copy. The native panel supports local agents only. Switching projects resets native conversations. Browser conversations are separate.

### Checks

Use synthetic fixtures for issues, tests and screenshots. Include the command you ran, the expected result and the observed result. Do not attach real transcripts, workbench URLs or database files.

These checks match [CI](.github/workflows/ci.yml) and need Rust and Python 3:

```sh
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo test --workspace --locked --no-default-features
cargo build --locked
python3 scripts/check_consolidation.py
python3 scripts/check_acp.py
python3 scripts/check_mcp.py
```

After building, `python3 scripts/bench_context.py` imports 20,000 synthetic messages in a temporary directory and reports the median of five warmed CLI runs for history search and navigation, including process startup.

For browser regression tests, install Playwright 1.57.0 and its Chromium browser, then run `node scripts/check_workbench.cjs`.

Further reading (in Chinese): [Architecture and source formats](docs/architecture.md) · [Reference projects](docs/references.md) · [Evaluation results](eval/README.md) · [Releasing](docs/releasing.md).

## License

Memora is distributed under the [MIT License](LICENSE).
