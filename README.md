# <img src="web/memora.svg" width="40" alt="" align="absmiddle"> Memora

**A local context engine for coding agents.** Give Memora a task and a token budget. It searches your repository for relevant code, tests, commits and approved project rules, with a source reference for each result.

[Try it](#quick-start) · [Agents](#connect-your-agent) · [Architecture](#architecture) · [Guide](docs/guide.md) · [简体中文](README.zh-CN.md)

## What your agent gets

> Can previewing a new rule change what my agent sees?

**No.** Here’s the evidence Memora found in its own code for `ContextEngine::simulate preview tests`.

- **[crates/context/src/lib.rs](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L170-L178)** — The engine computes the agent’s result first, then builds a [preview](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/crates/context/src/lib.rs#L204-L216) with the pending rule.
- **[tests/context.rs](https://github.com/phodal/memora/blob/e24ccf4bc817a44210b3965c79319b5628614a31/tests/context.rs#L37-L42)** — The rule appears in the preview. The agent’s result stays the same.

## Quick start

With Node.js 18 or later, start the local workbench from your project directory.

```sh
npx @phodal/memora web
```

Open the URL printed in your terminal. Keep it private while the server runs. The link grants access to the whole database. The [workbench](docs/guide.md#workbench) is in Simplified Chinese.

[Download the offline demo](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html) to explore a sample project in your browser without installing anything.

<details>
<summary><strong>Reproduce the code search above</strong> with the Rust CLI</summary>

Build from source for `task-context`. You’ll need Git, stable Rust with edition 2024 support and a C compiler. The example uses a macOS or Linux shell and a temporary database. It runs locally without a model, API key or session import.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
demo=$(mktemp -d)
db="$demo/memora.sqlite3"
memora --db "$db" task-context "ContextEngine::simulate preview tests" \
  --lexical --budget-tokens 8192 > "$demo/context.json"
echo "$demo/context.json"
```

Open the JSON file and look in `evidence` for `crates/context/src/lib.rs` and `tests/context.rs`. Each excerpt includes its path and line range. The links above point to the [indexed revision](https://github.com/phodal/memora/tree/e24ccf4bc817a44210b3965c79319b5628614a31). Results can change as the repository evolves.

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

For the CLI integrations below, [build Memora from source](docs/guide.md#build-from-source) and run `memora code-index` in the repository you want to search.

- **Codex or Cursor** — [Install the read-only code graph plugin](docs/guide.md#code-graph-plugin-for-codex-and-cursor) to trace callers and find tests.
- **Other MCP clients** — [Configure a project server](docs/guide.md#project-mcp-server). Use `memora mcp --code-only` for code search or `memora mcp --code --pin-tool code.task` to include Git history and approved rules.
- **TypeScript** — [Query a local workspace and a GitHub pull request together](sdk/context/README.md).

Your agent may send retrieved content to its model provider. [Privacy and data storage](docs/guide.md#privacy).

## Context Engine

[![Memora searches code, Git history and approved rules, then selects excerpts that fit the task budget.](docs/assets/memora-overview.svg)](docs/assets/memora-overview.svg)

Memora infers the intent of English and Chinese queries. Use `--intent what` for implementations and tests, `why` for recent changes or `should` for approved rules.

<details>
<summary>How does Memora choose what fits in 4,096 tokens?</summary>

[![Memora ranks 489 symbol candidates, combines two file rankings and packs 282 source lines into a 4,090-token response.](docs/assets/memora-algorithm.svg)](docs/assets/memora-algorithm.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [Calculations](docs/guide.md#context-engine) · [Compare budgets](docs/guide.md#compare-intent-and-budget)

</details>

<details>
<summary>How do optional local models change the ranking?</summary>

[![Lexical and vector search yield 355 distinct symbols. Reranking moves Context::trial to first place.](docs/assets/memora-fusion.svg)](docs/assets/memora-fusion.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html) · [Ranking formulas](docs/guide.md#vector-recall-and-reranking) · [Bilingual search](docs/guide.md#bilingual-file-fusion)

</details>

## Architecture

[![The CLI, coding agents and workbench share a runtime, domain engines, SQLite storage and optional local models.](docs/assets/memora-architecture.svg)](docs/assets/memora-architecture.svg)

[Runtime](crates/runtime/src/task.rs) · [Code](crates/code) · [Memory](crates/memory) · [Crate map](docs/guide.md#architecture) · [Architecture notes (中文)](docs/architecture.md)

<details>
<summary>Domain class diagram and proposed cross-project context</summary>

[ADR-0001](docs/adr/0001-cross-project-memory.md) proposes a `SharedContext` view of the items in a task that the agent may use across projects.

[![Domain classes for sessions, project sources, memories, task context and proposed sharing permissions.](docs/assets/shared-context-classes.en.svg)](docs/assets/shared-context-classes.en.svg)

</details>

## Resources

[Installation](docs/guide.md#installation) · [Releases](https://github.com/phodal/memora/releases) · [CLI reference](docs/guide.md#cli-reference) · [Evidence graph](docs/evidence-graph.md) · [Evaluations](eval/README.md) · [Development](docs/guide.md#development) · [CI](https://github.com/phodal/memora/actions/workflows/ci.yml)

[MIT + No Capture License (MITNC-1.1, source-available)](LICENSE) · [Query data (CC BY-SA 4.0)](crates/code/data/QUERY-GRAMMAR.md)
