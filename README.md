# <img src="web/memora.svg" width="40" alt="" align="absmiddle"> Memora

**Local context for coding agents.** Memora finds code, tests and approved project rules that fit your token budget.

[Try it](#quick-start) · [Agents](#connect-your-agent) · [Context Engine](#context-engine) · [Architecture](#architecture) · [中文](README.zh-CN.md)

<picture>
  <source media="(max-width: 600px)" srcset="docs/assets/memora-preview-mobile.svg">
  <img src="docs/assets/memora-preview.svg" width="100%" alt="Will my agent see a rule I’m previewing? No. With an 8,192-token budget, Memora finds the separate agent and preview results in lib.rs and the regression test in context.rs.">
</picture>

[Agent result](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L170-L178) · [Preview](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L204-L216) · [Test](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/tests/context.rs#L37-L42)

## Quick start

Download the [v0.1.0 CLI](https://github.com/phodal/memora/releases/tag/v0.1.0) or [build from source](docs/guide.md#build-from-source). Run this anywhere in a Git worktree.

```sh
memora web
```

Open the URL printed in your terminal. **Keep it private.** It grants access to the entire database.

The [workbench](docs/guide.md#workbench) (简体中文) indexes tracked code locally. Select a suggested question or search for a function name to see its file, line number and source. No model or session import is needed.

For project memory only, run `npx @phodal/memora --project . web` with Node.js 18+ (npm 0.0.1), or [try the offline tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html).

<details>
<summary>Reproduce the search with the Rust CLI</summary>

To reproduce the exact revision, you’ll need Git, stable Rust with edition 2024 support and a C compiler. The example uses a macOS or Linux shell and a temporary database. It runs locally without a model, API key or session import.

```sh
git clone https://github.com/phodal/memora.git
cd memora
git checkout --detach e24ccf4bc817a44210b3965c79319b5628614a31
cargo install --path . --locked
demo=$(mktemp -d)
db="$demo/memora.sqlite3"
memora --db "$db" task-context "ContextEngine::simulate preview tests" \
  --lexical --budget-tokens 8192 > "$demo/context.json"
echo "$demo/context.json"
```

Open the JSON file and look in `evidence` for `crates/context/src/lib.rs` and `tests/context.rs`. Each excerpt includes its path and line range. The links above point to the [indexed revision](https://github.com/phodal/memora/tree/e24ccf4bc817a44210b3965c79319b5628614a31). The command checks out that revision to keep the line numbers stable.

This earlier [4,096-token example](https://github.com/phodal/memora/tree/34d04e9) shows how to compare the two excerpts. Line numbers and coverage depend on the revision and budget.

[![Code and test excerpts from an earlier revision.](docs/assets/memora-evidence.svg)](docs/assets/memora-evidence.svg)

</details>

<details>
<summary>Check what changes when you approve a rule</summary>

Continue in the same shell with the temporary database above.

[![Agent recall is empty before approval and returns the rule after approval.](docs/assets/memora-review.svg)](docs/assets/memora-review.svg)

```sh
cargo test --locked --test context
memora --db "$db" store "When changing recall, run cargo test --test context." --kind procedural
memora --db "$db" recall "changing recall"
memora --db "$db" inbox
```

The first lookup returns `"selected": []`. Check that inbox item **1** is the rule you just added before approving it.

```sh
memora --db "$db" review 1 approve
memora --db "$db" recall "changing recall"
```

Now `selected` contains `1` and `text` includes the test command. [Review rules in your project](docs/guide.md#project-memory).

</details>

## Connect your agent

Install the CLI, then run `memora code-index` in your repository.

[Codex and Cursor plugin](docs/guide.md#code-graph-plugin-for-codex-and-cursor) · [MCP server](docs/guide.md#project-mcp-server) · [TypeScript SDK](sdk/context/README.md)

<details>
<summary>Choose what your MCP client can search</summary>

- `memora mcp --code-only` searches code.
- `memora mcp --code --pin-tool code.task` also searches Git history and approved rules.
- `memora mcp --recall-only` exposes just `memory.recall`. [Prompt hooks](docs/guide.md#prompt-time-recall) can supply authorized summaries before the first model turn.
- `memora mcp --context-only` exposes the fixed retrieval catalog `code.task`, `code.read`, `memory.recall` and `knowledge.recall` for a delegated context agent. Task and memory recall can still record vitality receipts for returned memories.
- Set `locations_only` on `code.task` for source navigation. It keeps ranked ranges and read handles while leaving other evidence intact.
- Set `compact: true` on `knowledge.recall` for a byte-budgeted pack with one copy of each finding and source locations for Markdown documents.
- Set `brief_only` on `session_handoff.resume` for a compact workspace and task brief without attached conversation history.
- `memora mcp --memory-only` exposes only `memory.recall` and `knowledge.recall` for a memory subagent when the main agent owns code retrieval.

</details>

Your agent may send results to its model provider. [Privacy and storage](docs/guide.md#privacy)

## Context Engine

**For a task brief**, use `task-context` (CLI) or `code.task` (MCP). Code, tests, Git history and approved rules share one budget, including JSON metadata. The diagram follows [one task with a 4,096-token budget](docs/guide.md#reproduce-the-example).

<picture>
  <source media="(max-width: 700px)" srcset="docs/assets/memora-overview-mobile.svg">
  <img src="docs/assets/memora-overview.svg" width="100%" alt="Memora combines BM25 and optional vector search, follows verified calls, fuses file ranks and selects complementary blocks. Code, Git history, approved rules and opt-in CLI session excerpts share one JSON budget. A lexical search returned 282 source lines in 4,090 tokens.">
</picture>

[Query intent](docs/guide.md#compare-intent-and-budget) · [Symbol search](crates/code/src/search/pipeline.rs) · [File and block ranking](crates/code/src/navigation/compact/rank.rs) · [Packing](crates/code/src/navigation/compact/packing.rs) · [Response limits](crates/runtime/src/task.rs)

<details>
<summary>Lexical search · How do 489 candidates become 282 source lines?</summary>

[![Memora ranks 489 symbol candidates, combines two file rankings and packs 282 source lines into a 4,090-token response.](docs/assets/memora-algorithm.svg)](docs/assets/memora-algorithm.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [Calculations](docs/guide.md#context-engine) · [Compare budgets](docs/guide.md#compare-intent-and-budget)

</details>

<details>
<summary>Hybrid search · How does Context::trial move from definition rank 34 to first place?</summary>

[![Lexical and vector search yield 355 distinct symbols. Reranking moves Context::trial to first place.](docs/assets/memora-fusion.svg)](docs/assets/memora-fusion.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html) · [Ranking formulas](docs/guide.md#vector-recall-and-reranking) · [Bilingual search](docs/guide.md#bilingual-file-fusion)

</details>

**For source excerpts**, start `memora mcp --code-only` and call `code.context` with just `query`. Up to four target files, related definitions and tests share an **8 KiB source budget**. Metadata is extra. Setting [`source_bytes`](docs/guide.md#code-search), even to `8192`, opts into additional excerpts from the same files.

<details>
<summary>How does a search for 32 KiB find a check written as 32&lt;&lt;10?</summary>

With Memora [built from source](docs/guide.md#build-from-source), run `memora code-index` in [this Pero checkout](https://github.com/phodal/pero/tree/bab5d83356144475b18861f72b718d992dbc7770). Then pass these arguments to `code.context`.

```json
{"query":"Where is the 32 KiB size limit on the bearer token file enforced?"}
```

The first result contains [`len(token) > 32<<10`](https://github.com/phodal/pero/blob/bab5d83356144475b18861f72b718d992dbc7770/server/cmd/pero-artifact-collector/main.go#L130-L140). Memora verifies the expression in source and uses the surrounding terms to distinguish it from other 32 KiB buffers. Ask where `SessionMaxBytes` gets its default and Memora can follow a wrapper to [the zero check and assignment in the same file](https://github.com/phodal/pero/blob/bab5d83356144475b18861f72b718d992dbc7770/agent/harness/go/tool/spill_local.go#L48-L55).

| Retrieval within 4,096 tokens | Memora #301 | Memora #302 | Auggie |
|---|---:|---:|---:|
| Target file ranked first | 141/216 | 143/216 | 119/216 |
| Target file in the first four | 185/216 | 186/216 | 171/216 |
| Target file at any rank | 185/216 | 186/216 | 188/216 |
| Required lines found on 48 Pero questions | 77/92 | 82/92 | 71/92 |

The [December 31, 2026 comparison](docs/context-quantities.md) scored the first 4,096 tokens of each response on the same source snapshots, using a live Auggie run. These development questions measure retrieval only.

The [follow-up evaluation](docs/context-evidence.md) measures how often the response includes all required lines and checks answers on six additional public repositories.

</details>

## Architecture

<picture>
  <source media="(max-width: 700px)" srcset="docs/assets/memora-architecture-mobile.svg">
  <img src="docs/assets/memora-architecture.svg" width="100%" alt="Hosts call MemoraService, which uses domain engines, SQLite and optional local models. ADR-0001 proposes sharing a reviewed rollback rule from projects A and B with project C over MCP. SharedContext references only the authorized items in this TaskContext. The transcripts stay in A and B.">
</picture>

[Runtime](crates/runtime/src/task.rs) · [Code](crates/code) · [Memory](crates/memory) · [Crate map](docs/guide.md#architecture) · [Shared context proposal](docs/adr/0001-cross-project-memory.md) · [Architecture notes (中文)](docs/architecture.md)

<details>
<summary>Domain class diagram · How does SharedContext relate to TaskContext?</summary>

The local workbench can grant a reviewed summary to a registered project on one channel. Project memories take priority. A single-project request can receive up to three distinct shared summaries within its budget. Keyword matching is the default. Opting into semantic matching supports [Chinese and English queries](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/bilingual.md), including [requests with several actions](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/intents.md). For 30 seconds the same service can [reuse scores](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/query-cache.md) for identical tasks after checking authorization again. Memora [precomputes](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/prewarm.md) approved trigger and summary vectors in the background after each semantic grant, clears them on revocation and keeps keyword matching available offline. If the local BGE reranker is running, [a second pass](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/two-stage.md) can check uncertain matches against the approved wording.

Give competing recommendations the same decision topic. The trigger serves as the topic when left blank. A group rule takes precedence over personal rules for that topic. If the highest-priority summaries disagree, the workbench flags the conflict and withholds the topic until you resolve it. Unrelated topics remain available.

[![Domain classes for sessions, project sources, memories, task context and proposed sharing permissions.](docs/assets/shared-context-classes.en.svg)](docs/assets/shared-context-classes.en.svg)

</details>

## Resources

[Guide](docs/guide.md) · [Installation](docs/guide.md#installation) · [Releases](https://github.com/phodal/memora/releases) · [CLI reference](docs/guide.md#cli-reference) · [Evidence graph](docs/evidence-graph.md) · [Evaluations](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/README.md) · [Development](docs/guide.md#development) · [CI](https://github.com/phodal/memora/actions/workflows/ci.yml)

[MIT + No Capture License (MITNC-1.1, source-available)](LICENSE) · [Query data (CC BY-SA 4.0)](crates/code/data/QUERY-GRAMMAR.md)
