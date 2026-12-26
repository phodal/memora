<p align="center">
  <img src="web/memora.svg" width="72" alt="Memora">
</p>

<h1 align="center">Memora</h1>

<p align="center"><b>A local-first context engine for coding agents.</b></p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#from-a-question-to-a-project-rule">Walkthrough</a> ·
  <a href="#context-engine">Context Engine</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#connect-your-agent">Integrations</a> ·
  <a href="docs/guide.md">Guide</a> ·
  <a href="https://github.com/phodal/memora/releases">Releases</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

[![Memora selects evidence from a Git checkout and reviewed project memory for a coding agent.](docs/assets/memora-overview.svg)](docs/assets/memora-overview.svg)

## Quick start

Git · stable Rust (edition 2024) · C compiler

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

[Installation](docs/guide.md#installation) · [Workbench tour](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html)

## From a question to a project rule

### Can my agent see a memory I’m only previewing?

```sh
db=$(mktemp)
memora --db "$db" task-context "ContextEngine::simulate preview tests" \
  --lexical --budget-tokens 4096
```

[![Two excerpts from the query show where Memora computes the actual result and which test checks that pending memory stays in the preview.](docs/assets/memora-evidence.svg)](docs/assets/memora-evidence.svg)

[Implementation](crates/context/src/lib.rs) · [Regression test](tests/context.rs)

### Preview locally → approve → recall

[![The workbench can preview a pending rule locally. Agent recall returns no records before approval and the test command after approval.](docs/assets/memora-review.svg)](docs/assets/memora-review.svg)

<details>
<summary>Run the walkthrough in the same shell (macOS or Linux)</summary>

```sh
cargo test --locked --test context
memora --db "$db" store "When changing recall, run cargo test --test context." --kind procedural
memora --db "$db" recall "changing recall"  # selected = []
memora --db "$db" inbox
```

Optional [workbench](docs/guide.md#workbench) preview with `memora --db "$db" --project "$PWD" web` → **上下文** → `changing recall` → **模拟召回** → **试算**. Stop with Ctrl+C.

Confirm that #1 is your proposal before approving it.

```sh
memora --db "$db" review 1 approve
memora --db "$db" recall "changing recall"  # selected = [1]
```

</details>

## Context Engine

### BM25 → call graph → file fusion → token budget

[![Memora ranks 489 symbol candidates, combines two file rankings and packs 282 source lines into a 4,090-token response.](docs/assets/memora-algorithm.svg)](docs/assets/memora-algorithm.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [Calculations](docs/guide.md#context-engine) · [Budgets](docs/guide.md#compare-intent-and-budget)

### Vector recall and reranking

[![65 lexical and 352 vector matches yield 355 distinct symbols. Context::trial ranks fourth by score, third on the shortlist and first after reranking.](docs/assets/memora-fusion.svg)](docs/assets/memora-fusion.svg)

[Interactive replay](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html) · [Fusion formulas](docs/guide.md#vector-recall-and-reranking) · [Bilingual RRF](docs/guide.md#bilingual-file-fusion)

## Architecture

[![Four layers connect CLI, MCP, ACP, web and desktop to the project runtime, domain engines, SQLite and optional local models.](docs/assets/memora-architecture.svg)](docs/assets/memora-architecture.svg)

[Hosts](src/lib.rs) → `MemoraService::open` → [Runtime](crates/runtime/src/task.rs) → [Code](crates/code) · [Memory](crates/memory)

### Domain model and shared context

A task can use source code, documentation and approved project memories. [ADR-0001](docs/adr/0001-cross-project-memory.md) proposes a `SharedContext` view of the items in `TaskContext` that the agent may use across projects.

[![Domain class diagram showing how agents, sessions, project sources and memories relate to task context and proposed cross-project access.](docs/assets/shared-context-classes.en.svg)](docs/assets/shared-context-classes.en.svg)

[Crate map](docs/guide.md#architecture) · [Design notes (中文)](docs/architecture.md) · [Evidence graph](docs/evidence-graph.md) · [Evaluations](eval/README.md)

## Connect your agent

| Integration | Entry point |
| --- | --- |
| [Codex or Cursor](docs/guide.md#code-graph-plugin-for-codex-and-cursor) | Read-only code graph plugin |
| [MCP](docs/guide.md#project-mcp-server) | `memora mcp --code --pin-tool code.task` |
| [TypeScript](sdk/context/README.md) | Local workspace + GitHub PR |

Keep the workbench URL private. Agents may send retrieved code and conversations to model providers. [Privacy](docs/guide.md#privacy)

[CLI reference](docs/guide.md#cli-reference) · [Development](docs/guide.md#development) · [CI](https://github.com/phodal/memora/actions/workflows/ci.yml) · [MIT + No Capture License (MITNC-1.1, source-available)](LICENSE) · [Query data (CC BY-SA 4.0)](crates/code/data/QUERY-GRAMMAR.md)
