# Memora guide

[Home](../README.md) · [Installation](#installation) · [Workbench](#workbench) · [Project memory](#project-memory) · [Context Engine](#context-engine) · [MCP](#mcp-integration) · [CLI](#cli-reference) · [Graph](#markdown-and-code-graph) · [Code search](#code-search) · [Local models](#local-models) · [Architecture](#architecture) · [Privacy](#privacy) · [Development](#development)

Run build commands from the Memora checkout. Run project commands in the repository you want to inspect.

## Installation

| Method | Platforms | Notes |
| --- | --- | --- |
| Source build | macOS, Linux, Windows | The quickest way to use the current branch |
| [GitHub Releases](https://github.com/phodal/memora/releases) | macOS, Linux, Windows | Standalone CLI archives for x64 and ARM64 |
| [`@phodal/memora`](https://www.npmjs.com/package/@phodal/memora) | macOS, Linux, Windows | Node.js 18+. Try project memory with `npx @phodal/memora --project . web`. Version 0.0.1 lacks code search. |
| macOS app | macOS Apple silicon and Intel | Download `Memora.app` from the release assets |

The [v0.1.0 release](https://github.com/phodal/memora/releases/tag/v0.1.0) includes `task-context` and workbench code search. For Node.js 18+, download `phodal-memora-0.1.0.tgz` from that release and run `npm install -g ./phodal-memora-0.1.0.tgz`.

### Build from source

Requirements are stable Rust with edition 2024 support and a C compiler.

```sh
git clone https://github.com/phodal/memora.git
cd memora
cargo install --path . --locked
```

### Import a rule without a model

Use a fresh database so the record IDs in this example refer only to the demo. Check the IDs and contents in the inbox before approving.

```sh
cd "$(mktemp -d)"
db="$PWD/demo.sqlite3"
echo 'Run cargo test before release.' > AGENTS.md

memora --db "$db" discover
memora --db "$db" scan
memora --db "$db" inbox --limit 5
memora --db "$db" recall "prepare release"

memora --db "$db" distill "Run cargo test before release" 1
memora --db "$db" inbox --limit 5
memora --db "$db" review 2 approve
memora --db "$db" recall "prepare release"
```

The final command returns the approved summary. Use `memora --db "$db" explain 2` to inspect its evidence and audit trail.

## Workbench

> **Product tour**
> Open the [offline HTML tour](demo.html) locally, or [download it from GitHub](https://github.com/phodal/memora/raw/refs/heads/main/docs/demo.html). It is a read-only demo and does not need a model, server or database.

Run the following command to start the browser workbench.

```sh
memora web
```

Open the private local URL printed by the command. With v0.1.0 or later, the workbench opens the root of the current Git worktree. For a new project, try a suggested question or enter a symbol name in **在项目中查找代码**. Each example has already returned a matching definition in local lexical search. Select one to run the search again and inspect the source. Projects with fewer matches show fewer examples.

Use `memora --project /path/to/project web` to choose a folder explicitly. Outside Git or with `memora web --all-projects`, choose **打开文件夹** to register one folder, or **发现本机会话** to find conversations across projects. From an existing library, choose **发现会话**.

Discovery reads up to 32 lines or 256 KiB per unarchived Codex, Claude Code, Pi or Qoder JSONL file and lists OpenCode session metadata. Cursor transcripts are matched to unambiguous known folder slugs. The local header cache stores paths, file stamps and session identifiers. A project can have multiple working directories, including linked Git worktrees. Each directory is selected independently.

Choose **导入所选会话** to import the selected directories in the background. This leaves code and rule files alone. Repeating the import checks for appends, rewrites and removed files. Search across the library and inspect a match under **资料库 → 历史会话**. **撤回** deactivates non-archived session evidence for that directory and retains original files and historical database rows for audit. Disable scheduled project sync before withdrawing. A later import can restore this evidence. Imported messages require review before agent recall.

### Review common practices across projects

In **发现会话**, select imported directories from at least two projects and choose **提炼共同经验**. The offline rules compare explicit preferences, constraints, decisions and a small set of recurring practices. The scan considers up to 5,000 recent eligible user messages per directory, each up to 4 KiB. It skips assistant replies and probable secrets. A repository and its linked worktrees count once. Copies with a common provider session ID count once.

1. Open **查看上下文** to check a lead. A lead alone has no effect on retrieval.
2. **采纳为项目记忆** approves the displayed summary for one project. That project's Agent can now recall it. At least two independent, live project approvals are required before the separate cross-project review.
3. Choose **采纳为个人记忆** or **采纳到来源项目组**. The group starts with the supporting repositories. Open **跨项目记忆** to change its members or withdraw the decision. Changes to membership are versioned separately. Rejected items stay hidden for the same evidence and wording.

This workbench feature adds no cross-project Agent access. A shared item is shown only while its exact source occurrences and project approvals still support it. Revoking a shared decision preserves the project approvals. The proposal for future delivery controls is in [ADR-0001](adr/0001-cross-project-memory.md).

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

## Project memory

Memora stores project rules and coding sessions in local SQLite. Only approved memories for the selected project enter agent recall.

1. **Import** rules and supported local sessions with `discover` and `scan`.
2. **Review** the imported evidence in the workbench or CLI. Approve, reject, revoke or reopen records. Distilled summaries and model-generated proposals remain pending until you decide.
3. **Recall** approved context through `memory.recall` or the CLI. Pending, rejected, revoked, superseded and expired records are excluded. Review state stays separate from working-tree applicability: default recall withholds approved memories whose code anchors are stale, and reports `current`, `uncertain`, `stale`, or `unchecked` for each delivered or withheld record.

```mermaid
flowchart LR
    A[Project rules and agent sessions] -->|discover / scan| B[(SQLite database)]
    B --> C[Review in workbench or CLI]
    D[Agent proposals via MCP] -->|pending| C
    C -->|approve| B
    B -->|approved context| E[MCP clients]
```

Current project context also checks Markdown architecture decisions against
their source. An incoming `superseded_by` reference excludes the replaced
decision. An incoming `partially_superseded_by` reference withholds the whole
record from current evidence while the affected scope is unresolved. The
archival knowledge query can still show previous and pending records.

## Context Engine

[Lexical replay](context-engine.html) · [Download HTML](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-engine.html) · [Vector recall and reranking](#vector-recall-and-reranking)

The replay shows how `task-context` budgets an entire task response. For ranked source excerpts from `code.context` on a `--code-only` server, see [Code search](#code-search).

### Reproduce the example

<details>
<summary>What · 4,096 tokens · lexical CLI commands</summary>

The [README diagram](../README.md#context-engine) uses a lexical query at [3d19c5d](https://github.com/phodal/memora/tree/3d19c5deb31643c9bfaaff225a8739ff140549ce), with one manually approved rule in an empty database. Run from a Memora checkout on macOS or Linux with a CLI built from the same revision.

```sh
db=$(mktemp)
memora --db "$db" store "When changing recall, run cargo test --test context." --kind procedural
memora --db "$db" review 1 approve
memora --db "$db" task-context "ContextEngine::simulate recall preview tests" \
  --lexical --intent what --budget-tokens 4096
```

Nine CLI outputs matched the diagnostic build, excluding session handles. No models or imported sessions.

</details>

### 1. Rank symbols and follow calls

[SQLite FTS5](../crates/code/src/postings.rs) ranks definitions and body passages separately with BM25. [Rank fusion](../crates/code/src/search/recall.rs) converts each one-based rank to `R(r) = 10 / (9 + r)`. For the two symbols below, the lexical contribution is `0.8 R(definition) + 0.2 R(passage)`. The best vote per channel in the same file contributes another `0.08 × (0.8 + 0.2 + 0.423) ≈ 0.114`. Other queries can activate additional channels.

| Symbol | Definition / passage rank | Lexical | File | Exact name | Call | Score |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `simulate` | 3 / 3 | 0.833 | 0.114 | 10 | 0 | **10.947** |
| `simulate_with_filter` | 1 / 1 | 1.000 | 0.114 | 0 | 1.504 | **2.618** |

The qualified symbol wins. Its [call to the helper](../crates/context/src/lib.rs) also carries weight. [One-hop expansion](../crates/code/src/search/expand.rs) checks Git visibility and digests, freezes the seed scores and normalizes outgoing support. Here the single neighbor has weight `0.9 × (1.114 + 1) ≈ 1.902`. Its bonus is `10.947 × 1.902 / (1 + 10.947 + 1.902) ≈ 1.504`. The [initial sort](../crates/code/src/search/pipeline.rs) adds the larger of the best link and route scores.

### 2. Select files by reciprocal rank fusion

The [planner](../crates/code/src/navigation/compact/task.rs) turns 32 search hits and related evidence into candidate blocks. [File fusion](../crates/code/src/navigation/compact/rank.rs) takes one vote per file from each of two rankings. With 16 distinct files competing for 12 slots, each vote is `1 / (12 + rank)`. A missing entry contributes zero.

| File | Statement rank | Function rank | Vote | Result |
| --- | ---: | ---: | ---: | --- |
| `tests/context.rs` | 1 | 2 | 0.1484 | Kept |
| `crates/context/src/lib.rs` | 2 | 1 | 0.1484 | Kept |
| `crates/code/tests/relations.rs` | 9 | — | 0.0476 | Kept, last slot |
| `crates/runtime/src/drift.rs` | 10 | — | 0.0455 | Excluded |

With **Why**, [history ranking](../crates/code/src/lineage/rank.rs) counts each matching term once per commit and sums `ln(1 + N / df)`, where N is the number of commits considered and df counts commits matching the term. The leading change supplies an explicit file path. In this run the path [bypasses the function shortlist](../crates/code/src/navigation/compact/task/definitions.rs), so there is no two-list vote.

### 3. Select complementary blocks

[Block selection](../crates/code/src/navigation/compact/rank.rs) uses greedy maximal marginal relevance. A block receives a new score based on its [origin and role](../crates/code/src/navigation/compact/candidates.rs). After each pick, the planner discounts lines already covered and recomputes the gain.

```text
gain = base + pair + novelty + graph adjustment
       − 9 × overlap − 0.48 × √(remaining cost + overhead)
```

A new role earns 5. A complementary role earns 6 for the same symbol or 2 across symbols. A graph block adds `25 × (confidence − 1) − 14`. Each uncovered line costs `1 + floor(UTF-8 bytes / 3)`. A separate range adds 40 units. Overlap is the fraction of original cost already covered.

In round 2, a test gains `160 + 2 + 5 − 0.48√541 ≈ 155.84`. Another definition gains `154 − 0.48√74 ≈ 149.87`. The test wins. Selection stops below gain 12, on an empty queue or at the loop’s line cap. This run produced 283 blocks covering 1,238 lines. [Function prioritization](../crates/code/src/navigation/compact/task/definitions.rs) can still rearrange the plan once the source budget is known.

### 4. Find the prefix that fits

The [runtime](../crates/runtime/src/task.rs) reserves space for eligible records, then binary-searches the ranked lines. Each probe serializes the JSON and checks [both limits](../crates/context/src/budget.rs), including handles and metadata. The token ceiling here is 4,096 and the byte ceiling is 65,536.

| Decision | Source lines | Tokens | Bytes |
| --- | ---: | ---: | ---: |
| Largest passing prefix | 281 | 4,096 | 14,578 |
| Next probe exceeds the limit | 282 | 4,107 | 14,615 |
| Return to a complete block boundary | 280 | 4,035 | 14,355 |
| Repack and measure the final response | 282 | 4,090 | 14,545 |

### 5. Spend the last 61 tokens

The [0/1 knapsack](../crates/code/src/navigation/compact/packing.rs) examines up to 32 later blocks. It measures incremental bytes and tokens after merging touching ranges. Weight is the larger fraction of remaining bytes or tokens, rounded up to units of 1/256. Gain is `(32 − zero-based index) × (1 + min(nonblank lines, 6))`. Each block can be taken once.

| Competing selection | Estimated extra tokens | Weight / 256 | Gain |
| --- | ---: | ---: | ---: |
| [Three lines starting at 230 in the preview implementation](../crates/context/src/lib.rs) | 57 | 240 | 84 |
| [Test assertion at 499](../crates/code/tests/p1.rs) + [fixture line at 114](../crates/code/tests/languages.rs) | 6 + 51 | 26 + 215 | **62 + 26 = 88** |

The two test lines win by four points. They concern unrelated fixtures, so a higher packing score can still leave out more useful code. The runtime rechecks the complete JSON after packing. The final count can differ from the sum of per-block estimates.

### Compare intent and budget

[![Three recorded queries at 4,096 tokens show how intent changes evidence order.](assets/memora-context-engine.svg)](assets/memora-context-engine.svg)

Memora infers intent from English or Chinese keywords. Use `--intent` to control how it allocates the budget.

| Question | Intent | Evidence given priority |
| --- | --- | --- |
| What does this code do? | `what` | Current definitions, callers, tests and documentation |
| Why did it change? | `why` | Recent commits, changes to symbols and any rationale in the commit message |
| What rules should a change follow? | `should` | Approved project decisions and constraints |

The token or byte budget covers the entire JSON result, including metadata. Check `omitted_lines` and `omitted` to see what didn't fit. For MCP, start `memora mcp --code --pin-tool code.task`, then use `code.task` to gather evidence and `code.read` to read a source range by handle in the same session.

In the [December 21, 2026 bilingual regression run](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/evidence/budget/task/README.md), `code.task` returned every required source line in the first response for **100 of 150 queries at 4,096 tokens** and **119 of 150 at 8,192 tokens**. These figures measure evidence coverage on the cases used for tuning. See [task context and budgets](task-context.md) for details.

### Vector recall and reranking

[Interactive replay](context-fusion.html) · [Download HTML](https://github.com/phodal/memora/raw/refs/heads/main/docs/context-fusion.html) · [Reproduce](#reproduce-the-vector-traces)

**Can pending rules leak into agent recall?** · [`Context::trial`](https://github.com/phodal/memora/blob/66e9543073abf7622c363147dbb01d81e57071d7/crates/context/src/context.rs#L84-L111) · `crates/context` only

#### 1. Vector recall

| Qwen3 | Operation | Result |
| --- | --- | --- |
| [Index](../crates/code/src/vectors.rs) | `path name\nprefix\nbody` → [L2 normalization](../crates/model/src/unit.rs) | 436 × 1,024 |
| [Scan](../crates/code/src/search.rs) | `cosine = unit(query) · unit(chunk)` | 436 scores |
| [Group by symbol](../crates/code/src/search/dense.rs) | Max cosine, then lowest chunk ID | 381 maxima |
| Filter | `s ≥ 0.30` or `σ > 0 and s > max(0, μ + 2σ)` | μ = 0.38352, σ = 0.06252 → 352 pass |
| [Union by ID](../crates/code/src/search/pipeline.rs) | 65 BM25 + 352 dense − 62 shared | **355 symbols** |

<details>
<summary>Candidate limits and missing vectors</summary>

Ordinary scan · top 1,536 by cosine, then symbol ID, plus passing IDs already recalled. Missing or incompatible vectors leave lexical retrieval available.

</details>

#### 2. Five channel votes

[Rank fusion](../crates/code/src/search/recall.rs) · `R(r) = 10 / (9 + r)` · ranks start at 1 · missing = 0

| Channel | Default vote | Rank | Vote |
| --- | --- | ---: | ---: |
| Definition | `0.80 R(definition)` | 34 | 0.18605 |
| Passage | `0.20 R(passage)` | 39 | 0.04167 |
| Phrase | `w × (0.55 R(phrase) + 0.45 c R(local))` | – | 0 |
| Dense | `1.50 c R(dense)` | 5 | 1.07143 |
| [Chinese gloss](../crates/code/src/search/offline.rs) | `R(gloss)` | – | 0 |

<details>
<summary>Local rank, constraint weight and index coverage</summary>

| Parameter | Calculation |
| --- | --- |
| Local vector rank | Replay 02 · `simulate_with_filter` ranks #1 among phrase matches and #2 globally → 1.000 phrase + 1.364 dense |
| Constraint weight `w` | Precise match on `0 < m < n` candidates → `1 + ln(n/m) / ln(n)`, otherwise 1 |
| Coverage `c` | Manual runs = 1. Incomplete automatic index without manual vectors = indexed briefs / total symbols |
| [Partial fusion](../crates/code/src/search/fusion.rs) | At 50% coverage, rank 5 → 0.536 by default, 0.789 with continuous fusion using `1.50 × 10 / (9 + r/c)` |
| Offline gloss | `MEMORA_CODE_EXPANSION=1` + indexed bilingual terms |

</details>

#### 3. Calibration, file votes and graph

[Calibration](../crates/code/src/search/rerank.rs) · exact name, named file or reference → use `L` directly. Otherwise use the following calculation.

| Signal | Formula | Replay 01 |
| --- | --- | ---: |
| Lexical | `L = definition + passage` | 0.22771 |
| Fields | `F = ‖[signature, implementation, calls, docs]‖₂ / 2` | 0.41614 |
| Top 10 cosines | `Δ = best − floor`, `a = c × min(Δ / 0.05, 1)` | Δ = 0.08197, a = 1 |
| Text | `L + F − a × min(L, F)` | 0.41614 |
| Relative cosine | `z = max(0, s − floor) / max(0.05, Δ)` | 0.21500 |
| Similarity | `c × (z + z²)` | +0.26123 |
| Dense rank | `1.50 R(5)` | +1.07143 |
| File support | `0.08 × sum(channel maxima)` | +0.12533 |
| [One hop](../crates/code/src/search/expand.rs) | `max(link, route)` | +0.23460 |
| **Total** | **#4 of 356 after graph expansion** | **2.10873** |

<details>
<summary>Field normalization, file maxima and role weighting</summary>

- Per field · top 64 by BM25 → `(relevance / best) × R(rank)` → `[0, 0.15247, 0, 0.81820]`.
- No cosine → `z = 0`. Below the floor, the dense rank vote still counts.
- File pool · 194 exact, named or ≥ 0.08 candidates → `context.rs` maxima `[0.400, 0.09524, 0, 1.07143, 0]`.
- Nonpreferred role without named file or references → multiply the pre-graph subtotal by `h / (h + 1)`, where `h = sum(votes)² / sum(vote²)` or 1 for zero votes.
- [File diversity](../crates/code/src/search/recall.rs) · two leading hits in `pack.rs` → defer the repeat → `trial` moves from #4 to #3.

</details>

#### Bilingual file fusion

`预览待审核的记忆会改变实际召回的上下文吗` · [Dictionary](../crates/code/src/dictionary.rs) enabled with `MEMORA_CODE_DICTIONARY=1`

[One vote per file per branch](../crates/code/src/search/bilingual.rs) · 8 original files → `Σ 1 / (8 + rank)`

| File | Original | English | Sum | Merged |
| --- | ---: | ---: | ---: | ---: |
| `lib.rs` | 1 | 1 | 0.2222 | 1 |
| `pack.rs` | 2 | 2 | 0.2000 | 2 |
| `context.rs` | 4 | 3 | 0.1742 | 3 |
| `retrieval.rs` | 3 | 5 | 0.1678 | 4 |
| `rerank.rs` | 6 | 6 | 0.1429 | 5 |

Pin explicit target → interleave hits → promote five file representatives → deduplicate by path, name and start line → truncate. [Planner RRF](#2-select-files-by-reciprocal-rank-fusion) runs later.

#### 4. BGE reranking

`MEMORA_CODE_RERANK=1` · 34 verified hits → [8 query–snippet pairs](../crates/model/src/rerank.rs) → [stable sort by descending logit](../crates/code/src/search/bilingual.rs) · 26 unchanged

| Replay 01 | Dense rank | Score rank | Before BGE | Logit | After BGE |
| --- | ---: | ---: | ---: | ---: | ---: |
| `Context::trial` | 5 | 4 | 3 | −7.451 | **1** |
| `stale_vitality_demotes_confirmed_recall` | 1 | 3 | 2 | −8.648 | 2 |
| `pending_unreviewed_count` | 3 | 1 | 1 | −8.910 | 3 |

<details>
<summary>BGE inputs and fallback</summary>

- Pair · query × (path + symbol + first 768 snippet characters).
- Skip · lexical-only, structural, literal-only, sensitive, fewer than two hits, query over 1,024 UTF-8 bytes or exact first name.
- Preserve order · request failure, wrong model, invalid indices or nonfinite scores.
- Next · [source preference and packing](../crates/code/src/navigation/compact/task.rs).

</details>

#### Reproduce the vector traces

<details>
<summary>Models, fixture and CLI commands</summary>

Use a default-feature CLI built at [66e9543](https://github.com/phodal/memora/tree/66e9543073abf7622c363147dbb01d81e57071d7). The captures used isolated loopback ports with `llama-server` b12973, eight slots and an 8,192-token context. For a fresh database use the [default ports](#local-models) if free, or save your own ports in that database’s workbench.

| Service | GGUF | Server options |
| --- | --- | --- |
| Embedding | [Qwen3-Embedding-0.6B Q8_0](https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/blob/370f27d7550e0def9b39c1f16d3fbaa13aa67728/Qwen3-Embedding-0.6B-Q8_0.gguf) | `--embedding --pooling last --alias Qwen3-Embedding-0.6B-Q8_0` |
| Reranking | [BGE reranker v2 m3 Q8_0](https://huggingface.co/gpustack/bge-reranker-v2-m3-GGUF/blob/3093af03b1a635e67b084b1d8c03c5f5e020fd05/bge-reranker-v2-m3-Q8_0.gguf) | `--reranking --alias bge-reranker-v2-m3` |

From the Memora checkout, with both services running and `memora` on your path, create the same small corpus in a temporary directory.

```sh
work=$(mktemp -d)
mkdir "$work/repo" "$work/home"
git archive 66e9543 crates/context | tar -x -C "$work/repo"
(
  cd "$work/repo" || exit 1
  git init -q
  git add crates/context
  git -c user.name=Replay -c user.email=replay@example.org commit -qm fixture
  replay() { memora --home "$work/home" --db "$work/test.db" "$@"; }
  replay code-index
  replay code-index --embed
  export MEMORA_CODE_RERANK=1
  replay task-context 'Can pending rules leak into agent recall?' --intent what --budget-tokens 4096
  replay task-context 'Can previewing a pending rule change the actual context?' --intent what --budget-tokens 4096
  MEMORA_CODE_DICTIONARY=1 replay task-context '预览待审核的记忆会改变实际召回的上下文吗' --intent what --budget-tokens 4096
)
```

| First range · query 01 | CLI result |
| --- | --- |
| Lexical or hybrid | `pack.rs:367–368` |
| Hybrid + BGE | `context.rs:84–111` |

All three diagnostic traces matched the unmodified CLI on paths, ranges and excerpts. Scores depend on the corpus and model build.

</details>

## MCP integration

### Code graph plugin for Codex and Cursor

The [Memora plugin](../plugins/memora) bundles the [memora-graph skill](../plugins/memora/skills/memora-graph/SKILL.md) and a local `mcp --code-only` server. Its three tools return definitions, search results and source excerpts. The skill uses the CLI for callers, test relationships and revision comparisons. Index data stays on disk. Your agent may send retrieved source to its model provider.

For cross-file questions, the skill links to [query patterns](../plugins/memora/skills/memora-graph/references/query-patterns.md), [architecture](../plugins/memora/skills/memora-graph/references/architecture-analysis.md), [impact](../plugins/memora/skills/memora-graph/references/change-impact.md) and [revision analysis](../plugins/memora/skills/memora-graph/references/revision-analysis.md). For [counterfactual checks](../plugins/memora/skills/memora-graph/references/counterfactual-verification.md), it traces when a test captures the result and checks whether the proposed change would alter that value.

Build from this checkout or use a compatible `memora` on your agent's PATH. Run the install commands from the Memora repository.

```sh
cargo build --locked --release --bin memora
export PATH="$PWD/target/release:$PATH"
export MEMORA_AGENT="$PWD/scripts/memora_agent.py"
codex plugin marketplace add "$PWD"
codex plugin add memora@memora-local
```

Run `memora code-index` in the target Git root before the first query and after source changes if the workbench is not maintaining the index. An unindexed checkout can return empty, literal-only results.

Start a new Codex session in the target Git root and ask `$memora-graph Which callers and tests depend on this function?`

For Cursor Agent, skip the two Codex commands. From the target repository, run `"$MEMORA_AGENT"`. It resolves guide paths inside a temporary plugin copy and forwards arguments unchanged.

To make optional guidance available to Cursor without applying it to every request, install the [Cursor rule](../plugins/memora/rules/repository-analysis.mdc) once, then ask a normal question.

```sh
"$MEMORA_AGENT" --install-rule
"$MEMORA_AGENT" --mode ask -p "Which callers would break if this API returned an empty list? Which assertions would catch it?"
```

The installer adds `.cursor/rules/memora-graph.mdc` and a snapshot of the skill and guides under `.cursor/memora/skills/memora-graph/` at the Git root. These paths stay valid across sessions. The installer stops on conflicting files. To upgrade, review and move aside the previous rule and snapshot, then rerun the installer. Remove the rule to disable automatic selection and delete the snapshot when no longer needed. For a one-off investigation, skip installation and explicitly request the memora-graph skill and MCP.

The plugin resolves the project from the server's working directory. For hosts that start elsewhere, configure the project explicitly as below.

For other hosts, the following optional instruction in the target project’s `AGENTS.md` can help the agent discover Memora.

> For questions about repository behavior across files, use the memora-graph skill and its local MCP server first. Verify decisive lines in source and tests.

### Project MCP server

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

#### Prompt-time recall

For an agent that only needs approved context, use `memora --project /path/to/project --db /path/to/memora.db mcp --recall-only`. This optional fixed catalog exposes just `memory.recall`. It rejects code, workspace and discovery options. Keep the usual server if the agent also needs search or proposals.

To let the model answer from a reviewed summary on its first turn, grant the target project access on the **Hook** channel in the workbench. Merge this entry into the project's [Codex hooks](https://developers.openai.com/codex/hooks/) in `.codex/hooks.json` or [Claude Code settings](https://code.claude.com/docs/en/hooks) in `.claude/settings.local.json`. Substitute absolute paths and quote them for your shell. Review and trust the hook in the client. No hook is installed by default.

```json
{
  "hooks": {
    "UserPromptSubmit": [{
      "hooks": [{
        "type": "command",
        "command": "'/path/to/memora' --project '/path/to/project' --db '/path/to/memora.db' hook prompt-submit",
        "timeout": 2
      }]
    }]
  }
}
```

The client sends each prompt to the local command. Semantic matching uses the configured local models when enabled. The hook requires an exact working directory match. It stays silent for sensitive or oversized prompts, local memory candidates, conflicts or missing matches. Only approved shared summaries and their conditions and references can enter model context. An empty hook result leaves the normal tools available. MCP fallback requires its own grants. See the [paired measurements](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/agent-latency.md).

With `--recall-only`, look up only the missing part of a request. Omit `budget` to use the default 4096 UTF-8 bytes. An empty result with sufficient budget and no reported conflicts or withheld records can include a `follow_up` hint to skip repeated searches for that topic. Clients decide whether to follow the hint. See [follow-up tests](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/memory-recall/follow-up.md).


#### Tool discovery

By default each new session lists three core tools plus `tool.search`. The default set is `memory.search`, `memory.recall` and `memory.store`. With `--code` the core set becomes `code.search`, `code.context` and `code.read`.

For a dedicated context agent, start `memora mcp --context-only`. This fixed retrieval catalog exposes only `code.task`, `code.read`, `memory.recall` and `knowledge.recall`. It enables code evidence for `code.task` and `knowledge.recall` without exposing general code search, graph exploration, memory content writes or tool discovery. Use it as a separate MCP server when the main agent already has its own codebase retrieval.

```json
{
  "mcpServers": {
    "memora-context": {
      "command": "memora",
      "args": ["--project", "/path/to/project", "mcp", "--context-only", "--tool-profile", "guided"]
    }
  }
}
```

`code.task` can retain version-bound handles for optional `code.read` follow-up during the connection. Task and memory recall can record vitality receipts for returned memories, so this profile still has bookkeeping side effects. The default task evidence budget remains 8 KiB unless the caller supplies a budget.

Call `tool.search` with `{"query":"handoff."}`, an exact name or keywords from the enabled catalog. A namespace prefix returns up to eight definitions per page. Natural-language queries return up to three, with optional `more_names` hints. Search a hint by exact name to load its schema. Pass `next_offset` as `offset` for more. By default, discovered tools stay listed for this connection. Changes to the visible set trigger `notifications/tools/list_changed`.

If a client caches its initial list, pin frequently used tools by exact name. For example, `memora mcp --code --pin-tool code.def --pin-tool code.impact` starts with six tools. Pins stay visible outside the discovery window. Duplicate names count once. Unknown or disabled names fail at startup. Pinning only changes visibility. Calling a pinned tool through `tool.search` still requires both an explicit grant and a search on that connection.

When the host starts a connection for a specific task, try `memora mcp --code --tool-task "code.explain" --compact-tools`. The host supplies a short hint (1–256 UTF-8 bytes). Keep secrets out of command lines. Up to three results enter the discovery window before the first list. They still require an explicit search for delegated reads.

For a static client, choose a launch configuration and reconnect after changing it.

| Task | Command |
|---|---|
| Recall conventions only | `memora mcp --recall-only` |
| Code and supporting knowledge | `memora mcp --context-only` |
| General code navigation | `memora mcp --code` |
| Keep the complete task entry visible | `memora mcp --code --pin-tool code.task` |

Both discovery and task preloading can match Chinese terms derived locally from the enabled tool names and descriptions. For example, try `memora mcp --tool-task "列出已采纳的记忆"`. This lookup is conservative. A single noun may return nothing. To roll back independently set `MEMORA_TOOL_SEARCH_ZH=0` for search or `MEMORA_TOOL_PRELOAD_ZH=0` for startup. Set both to disable the additional evidence. A configured external reranker keeps its existing candidate pool. Local matching applies on reranker failure.

To try the optional symbol task planner, set `MEMORA_TOOL_TASK_FOCUS=1` when starting `memora mcp --code --tool-task "函数定义"`. A symbol cue and a unique operation can add a read with one required string input named `symbol`. If the matching read is already among alternatives, the planner can keep it alone. Literal and multi-step requests still use the existing plan. The same option explains when a source handle is required. It leaves the initial list unchanged on connections without a task. Unset it or use `MEMORA_TOOL_TASK_FOCUS=0` to revert. `MEMORA_TOOL_PRELOAD_ZH=0` also disables this extension. Reconnect after changing the environment.

For local diagnostics set `MEMORA_TOOL_TRACE=1` before launching the server. On stderr compare the enabled catalog size and lexical overlap with ranked counts. Check visible and later-page counts, then look for a list request after a change notification. A missing request can indicate a cached client. Counts cannot identify a particular disabled tool. Check that tool against the selected launch profile separately. Exact names and prefixes bypass relevance filtering. [Bilingual evaluation and replay](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/toolsearch/catalog/README.md)

- Repeat `--tool-group` to pin curated sets. Choose `code` (requires `--code`), `memory`, `session` (portable handoffs), or `graph` (domain knowledge plus four Markdown and code queries when `--code` is enabled). Groups and individual pins share one permanent list.
- `--compact-tools` drops the repeated schema dialect declaration and shortens discovery help. With no grants, both modes require `query` and hide the delegated inputs `call` and `arguments`. Server validation stays in place.
- Errors point to the input schema or tool discovery. Selected successful calls include read suggestions in `_meta["memora.dev/nextTools"]`. Clients decide whether to show them. Suggestions never run or load a tool.
- Task discovery can add a prerequisite when one read in the same namespace declares a matching output field and type and needs no arguments. Text-only responses do not establish this link. Use `--tool-task-tokens N` with `--tool-task` to limit extra schemas. The estimate rounds each four JSON bytes up to one token. A low cap can omit a prerequisite.
- Optional query expansion uses `--tool-expansion-cache PATH --tool-expansion-port PORT --tool-expansion-model ID`. A trusted local chat server receives one public tool definition at a time and generates ten search phrases. Add `--tool-expansion-only` for a separate cache build before starting a client. An incomplete build fails explicitly. See the [evaluation and commands](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/docs/mcp-toolsearch-audit.md).
- For offline BM25 with Re-Invoke phrases, use only `--tool-expansion-cache PATH --tool-expansion-model ID` after building the cache. This opens an existing SQLite file read-only. Uncached definitions use their native fields. No generation service is contacted.
- Optional `--tool-rerank-port PORT --tool-rerank-model ID` sends the search text or task hint and up to ten public candidate definitions to a trusted loopback chat model. It may return zero to three candidates. Startup verifies the model ID. A failed request or invalid selection falls back to retrieval. This adds a model call to natural-language discovery and does not grant execution rights.
- `--tool-feedback` reorders ambiguous single-page reads using recent call outcomes and consecutive repeated searches. Counters and the last query digest expire with the connection.
- Choose `--tool-profile guided` for clients needing explicit field and retry instructions, or `lean` for shorter hints. Both plan up to three reads with `--tool-task`, compact schemas and omit null object fields in selected read results. The default `standard` keeps the original response shape. [Profile evaluation](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/toolsearch/efficiency.md)
- In `guided`, use `knowledge.query` with `memory:*` to browse approved memory sources or `memory:42` to find the node for memory 42. Pass the integer `memory_id` to `memory.explain` for contributors and the node `id` to `knowledge.inspect` for provenance.
- `--tool-history PATH` enables feedback and saves aggregate successful read transitions in a dedicated SQLite file. Use separate paths to isolate projects and clients. No query, argument or result text is saved there.
- `tool.search` uses fielded BM25 over the enabled names, public titles and descriptions, input and output metadata, and any generated phrases. Discovery includes writes. Delegation still requires an explicit grant and prior discovery. Schema dependencies are added only to task plans.
- Optional `--tool-embedding-port PORT` sends these fields and natural-language searches, including task hints, to a trusted loopback Qwen3-Embedding-0.6B-Q8_0 server. Sparse and dense recall run independently with reciprocal rank fusion. `--tool-rrf` is accepted for compatibility. Exact names and dotted prefix browsing bypass embeddings. Errors preserve lexical ordering. Hybrid searches return at most three tools without pagination. Lowering `--tool-min-cosine` from 0.70 increases recall and false positives.

If the host knows the task before the first model request, it can call `tool.search` with a short task query and then fetch `tools/list` on the same connection. This lets the model start with relevant tools without permanently pinning a whole group.

For long sessions, `memora mcp --tool-window 8` keeps the four core tools, any pins and up to eight discovered tools in `tools/list`. A successful call helps a listed tool stay visible. This preference fades as new tools are discovered. The minimum window is eight so a full page fits. Search an older tool by exact name to list it again. Enabled tools remain directly callable by name. Discovery never enables code access. Use the window with clients that refresh their list on notifications.

#### Delegated reads

To delegate a read through `tool.search`, grant it at startup. For example, run `memora --project /path/to/project mcp --code --allow-tool-call code.def`. Send both requests to `tool.search` on the same connection.

1. Send `{"query":"code.def"}` and check that `callable` includes `code.def`.
2. Send `{"call":"code.def","arguments":{"symbol":"OrderFactory"}}` to get the direct handler's result. Repeat reads while the tool remains listed on this connection. If the window evicts it, search again before using `call`.

**Only grant reads that may share the approval for `tool.search`.** The client sees the outer call and can skip the target's separate approval. Omit the flag to keep discovery only. Repeat it for each allowed target. Supported names are `memory.list` and, with `--code`, `code.def`, `code.explain`, `code.neighbors` and `code.impact`. A grant covers that tool's full input schema, including supported revisions. Unsupported or disabled names fail at startup. Grants apply only to calls through `tool.search`. Direct calls still follow client policy.

#### Tool catalog

The server does not scan or approve records.

| Tool | Purpose |
| --- | --- |
| `code.task`, `code.read` | With `--code`, gather task evidence within a token or byte budget and read verified source ranges |
| `memory.search`, `memory.list` | Read approved memories for the bound project |
| `memory.recall` | Assemble approved context within a UTF-8 byte budget, with applicability, withheld stale anchors, and optional drift hints |
| `memory.lifecycle`, `memory.lifecycle_sweep` | Inspect confirmed-memory health and queue drifted or stale records for review without deleting them |
| `memory.anchored`, `graph.anchored` | List approved memories and decisions anchored to a file path or symbol |
| `memory.verify` | Check evidence hashes, code loci and store integrity without changing review state |
| `memory.explain` | Show an approved memory and its contributing agent labels |
| `memory.store`, `memory.update`, `memory.supersede` | Submit proposals that stay pending until review |
| `knowledge.build` | Extract Domain IR from project docs, crates, memories and indexed symbols |
| `knowledge.query`, `knowledge.inspect`, `knowledge.expand` | Search and inspect eligible Domain IR nodes and typed paths |
| `knowledge.recall` | Assemble a task Context Pack with coverage gaps and grounding. Set `compact: true` to use the compact schema. |
| `session_handoff.*` | Create, transfer, accept and resume structured session handoffs |
| `session.convert`, `session.continue` | Convert inline transcripts and continue them on local, worktree, or a portable bundle |
| `handoff.*` | Prepare, accept, read and complete WorkItem handoffs with immutable Context Packs. `handoff.context` supports cursor-based UTF-8 paging |
| `checkpoint.list`, `checkpoint.show` | Read native work checkpoints as an intent → session → change → validation → commit/PR graph |
| `checkpoint.record`, `checkpoint.correlate` | Record a proposed checkpoint or correlate commits. Heuristic links stay proposed until review |
| `checkpoint.for_commit`, `checkpoint.for_pr`, `checkpoint.for_symbol` | Open the same graph from a commit SHA, pull request number, or symbol |
| `checkpoint.export` | Export a redacted evidence packet of confirmed checkpoints |
| `graph.backfill`, `graph.traverse` | Rebuild and walk persisted cross-domain edges from a symbol, file, checkpoint, or other typed node. `graph.traverse` stays inside the bound project unless `cross_repo` is set |
| `graph.build`, `graph.query`, `graph.path`, `graph.chain`, `graph.communities` | With `--code`, refresh working-tree evidence, explore multiple hops, follow directed calls, find paths and inspect communities |

Use `handoff.prepare` with `progress.failed_approaches` to record an approach
and an optional reason it was abandoned. The successor can read those fields
in the `progress` section of `handoff.context`. These are statements from the
originating session. Record prior checks separately with `historical_validation`
so their inputs can be compared against the successor's workspace.

`knowledge.recall` with `compact: true` returns `memora.context-pack-compact/v1`.
Use `findings` for both domain and code findings. Each Markdown line reference is an
object with a project-relative `path` and a one-based `line`. Other source references
remain strings. The `evidence` list retains distinct excerpts and reviewed claim
proof. A finding already carries the source, statement, modality, and grounding
for any ordinary evidence excerpt identical to it. Memory applicability, gaps,
paths, and safety metadata retain their existing meanings. The budget counts
the final UTF-8 JSON text.

## CLI reference

Run `memora --help` or `memora <command> --help` for all options.

```sh
memora discover
memora scan
memora inbox --limit 5
memora web
memora acp
```

| Task | Command |
| --- | --- |
| Serve ACP to an IDE or coding agent | `memora acp` |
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
| Trace a change across code and Git history | `memora task-context "why retry_payment" --budget-tokens 4096` |
| Verify evidence hashes and store integrity | `memora verify` |
| Inspect or sweep memory lifecycle health | `memora lifecycle status` / `memora lifecycle sweep` |
| Show semantic history for a symbol | `memora code history retry_payment` |
| Rebuild the cross-domain graph | `memora graph backfill` |
| Walk two hops from a symbol | `memora graph traverse --stable-id <id> --depth 2` |
| Walk into linked registered projects | `memora graph traverse --stable-id <id> --cross-repo` |
| Find memories anchored to a file | `memora anchored --path src/retry.rs` |
| Preview [domain candidates](../crates/knowledge/README.md) from indexed Rust operations | `memora knowledge discover --scope crates/memory` |
| Build Domain IR from project sources | `memora knowledge build` |
| Assemble a task Context Pack | `memora context-pack "prepare release"` |
| Hand off a cloud session to local Memora | `memora handoff pull` then `memora handoff resume <id>` |
| Continue a conversation on a worktree | `memora continue --from session.jsonl --on worktree --name review` |
| Convert a native transcript | `memora session-convert session.jsonl --to universal --portable` |
| Record a native work checkpoint | `memora checkpoint create "Add retry helper" --session sess-1 --file src/retry.rs` |
| Correlate commits with sessions | `memora checkpoint correlate --limit 32` |
| Review a proposed checkpoint | `memora checkpoint review <id> --approve` |
| Import Entire checkpoints | `memora checkpoint import-entire` or `memora checkpoint import-entire --remote origin` |
| Publish confirmed checkpoint evidence | `memora checkpoint push <id> --remote origin` |
| Pull checkpoint evidence for local review | `memora checkpoint pull <id> --remote origin` |
| Print a commit trailer | `memora checkpoint trailer <id>` |
| Install optional capture hooks | `memora checkpoint hook install` |
| Publish reviewed checkpoints after pushes to a chosen remote | `memora checkpoint hook install --publish-remote origin` |
| Export confirmed checkpoint evidence | `memora checkpoint export --format markdown` |
| Propose summaries with a local model | `memora consolidate` |
| Build the vector index | `memora embed` |

Checkpoint push and pull use a dedicated Git ref per checkpoint. Publishing requires a confirmed checkpoint and includes its confirmed commit and PR links. The evidence packet omits prompts, transcripts, and local paths. Pull preserves the remote revision and creates a proposed local checkpoint for review. Pulling the same revision again leaves the local review intact.

Automatic publication is opt-in. The hook waits in the background for the configured push URL to advertise the expected branch tip, then publishes confirmed local checkpoints linked to commits reachable from that tip. A later branch update can retry publication. Use `memora checkpoint push <id> --remote origin` to publish after a push with no branch updates or to retry directly. Background failures are written to `memora-checkpoint-push.log` in the resolved Git hooks directory. `memora checkpoint hook uninstall` removes the managed hook blocks.

## Markdown and code graph

Start with a section in a tracked document and follow its references into the implementation. Run these examples in a Memora checkout.

```sh
memora graph build --format graphify --output graph.json
memora graph query --seed 'README.md#architecture' --depth 2 --direction out
memora graph path 'README.md#architecture' 'crates/memory/src/store.rs::MemoryStore::connection' --relation REFERENCES,CALLS --weighted --html path.html
memora graph chain 'src/lib.rs::Center::open' 'crates/memory/src/store.rs::MemoryStore::connection'
memora graph communities --limit 5
```

Each command refreshes the current project's index. A path reports each edge's source file, line, resolution and confidence. Use `--with-source` to include verified source lines in an offline HTML view. Keep exports private when the project contains sensitive data. The optional local model requires explicit CLI opt-in, and its proposed relations require review. See the [graph guide and implementation plan](evidence-graph.md) and [reproduction checks](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/graph/evidence.md).

## Code search

Run `memora code setup` to install project guidance for Graph. Run `memora memory setup` to add Context Pack and memory retrieval to the same guide. Either order produces one guide under `.memora/agent-guide.md` with pointers in `AGENTS.md` and `CLAUDE.md`. Both commands share the repository mode. With `--normal`, the agent can choose its sources and reading order. Use `--strict` to require the guided workflow. Use `memora code agent-guide` or `memora memory agent-guide` to preview without writing files.

Use `memora mcp --code-only` for a fixed, read-only catalog of `code.search`, `code.def` and `code.context`. This mode disables memory, handoff and tool discovery routes. In this mode `code.context` requires `query` and returns source directly, with up to four distinct target files, up to four definitions named in the query and one matching test file. Related excerpts can also include a short branch or a helper from a selected file.

For natural-language requests, compact context can search up to 48 symbol candidates using bilingual retrieval. For lexical implementation questions, it combines evidence from matching functions, paths and source text. Distinct query terms in the selected excerpts help [rank the files](../crates/code/src/search/context_files.rs). Single identifiers and explicit file requests retain the direct search path.

Keep the quantity and its purpose in the query. For example, `32 KiB` can match `32<<10`, `32 * 1024` or `32_768`. The words `bearer token file` help distinguish the size check from unrelated buffers. When one constraint is clear and the surrounding terms agree, Memora can put the file first after verifying the expression in the working tree. `MiB` and explicit byte counts require an exact value. `MB` also allows the common binary interpretation. Durations such as `1.95 seconds` can match `1950` milliseconds.

The default 8 KiB source budget excludes metadata. A verified file or function can fit in one excerpt, up to 3 KiB. For longer functions, Memora can center the excerpt on a verified limit or a condition that changes a value. A short wrapper can lead to a single [same-file branch](../crates/code/src/search/context/layout.rs) in `related_definitions`, up to five lines and 512 source bytes. Explicit test requests also check tracked test files for anonymous assertions when no matching indexed test is available. Empty test results do not establish that no tests exist.

With spare bytes, the default planner can follow a resolved call between two selected files or locate a method on a named type. It adds at most one [helper](../crates/code/src/search/context/links.rs) of up to 48 lines, using at most 1,536 bytes of the shared budget. It can also surface a caller’s default assignment when the selected function reads that field. See the [evidence and question replay](context-evidence.md).

Omit `source_bytes` for compact results. Passing any integer from 1,024 to 24,576, including `8192`, enables wider excerpts in the same verified files. Additional ranges can share a file rank and have an empty `name`. Use `path`, `start` and `end` to identify each range. The limit covers source bytes only.

In a [3,504-request replay](context-quantities.md), passing `8192` explicitly covered all required lines on five additional requests at a cost of 714,662 extra tokens. Across the replay, three responses with that setting exceeded 4,096 tokens.

With `memora mcp --code`, use `code.context` to locate related files and signatures within a byte budget. Pass a returned handle to `code.read` in the same session to read verified source. See the [navigation guide](code-navigation.md).

Code search indexes tracked files in a Git working tree. Supported languages include Rust, Go, JavaScript, TypeScript, Python, Java, Kotlin, C, C++ and SQL. Markdown and MDX get a separate text index with source line numbers. Go calls can be resolved within a package and through explicit imports in the same tracked Go module. Dynamic dispatch and external dependencies are not resolved.

The workbench watches for file changes and also polls every two seconds. An unambiguous identifier can return a verified definition without running the embedding model. During the initial scan, the first matching declaration may include a bounded preview even while the response is marked `literal_only`.

The CLI enables [SQLite WAL](https://www.sqlite.org/wal.html) during `code-index` so local MCP readers can keep searching during refresh. WAL persists in the database. For a database on a network filesystem, use `code-index --keep-journal-mode` from the first run to retain its original journal mode.

```sh
memora code-index
memora code "ContextEngine::simulate"
memora code-deps src/main.rs
```

`code` returns definitions, matching code and likely callers or callees with line ranges. Use `--lexical` to skip model calls, `--no-expand` to disable graph expansion, `--history` to include imported conversations and `--rerank` to opt into local reranking. `code-deps` lists resolved local imports and reverse dependencies. `memora code history <symbol>` lists chronological semantic changes for that symbol.

Build with `--features jev` for two optional CLI modes. `--rerank=bilingual` fuses the original query with an offline English translation. `--rerank=jev` can send uncertain queries, translations, file paths and code excerpts to TypeSafe. See [setup and Pero measurements](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/decision/routing.md).

Semantic search requires a local embedding service. Re-run `code-index` after changing source or upgrading the index format. See the [code index guide](../crates/code/README.md) and [evaluation notes](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/README.md).

The [code search benchmark report (中文)](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/docs/code-search-benchmarks.md) tracks ranking quality, multi-file coverage and latency across versions. It separates regression results from blind tests.

The [Pero indexing retrospective](pero-indexing-retrospective.md) compares cold starts, CPU/GPU scheduling, worktree reuse, retrieval quality and latency.

## Local models

Manual review, full-text search and keyword recall work without inference. Optional loopback services add consolidation, embeddings and reranking.

| Default port | Service | Used for |
| --- | --- | --- |
| `18884` | Chat | Suggestions, consolidation and project chat |
| `18885` | Qwen3 embeddings | Vector indexing and semantic retrieval |
| `18886` | BGE reranking | Selecting the best results from a candidate pool |
| `18887` | Laya Code R2 | Optional local code reranking |

These defaults can be changed in the workbench model settings and are stored with the shared database. Memora-started `llama-server` processes bind the saved chat, embedding and rerank ports. Automatic consolidation and code indexing use those Memora-started services. A custom embedding port with no Memora-started embedding process remains available for manual tasks.

Memora does not download model weights. Configure trusted local `llama-server` instances in the workbench or with environment variables. For an authenticated local server such as oMLX, set `MEMORA_CHAT_KEY_FILE` and `MEMORA_CHAT_KEY_PORT` before launching Memora.

## Architecture

The [architecture diagram](../README.md#architecture) shows how the four layers fit together.

- [`memora-storage`](../crates/storage) and [`memora-model`](../crates/model) provide shared SQLite access and local model clients.
- [`memora-memory`](../crates/memory) stores imported evidence, proposals and review history in SQLite.
- [`memora-code`](../crates/code) builds a local source index and resolves code relationships. It does not depend on `memora-memory`.
- [`memora-decision`](../crates/decision) decides when to expand or reorder a set of retrieval candidates.
- [`memora-knowledge`](../crates/knowledge) stores Domain IR nodes and typed relations with provenance and review state.
- [`memora-context`](../crates/context) ranks approved memories, explains selections and assembles Context Packs with domain knowledge and code references.
- [`memora-handoff`](../crates/handoff) stores structured session handoffs, native work checkpoints, and portable envelopes through Git refs.
- [`memora-session`](../crates/session) converts Claude Code, Codex, Cursor, Pi, Omnigent and Orca transcripts into `memora.session/v1`. See [session JSONL](session-jsonl.md).
- [`memora-harness`](../crates/harness) owns ACP transport, agent discovery, chat sessions, and dock state. `memora-runtime` enables it with the `workbench` or `acp` feature. `memora acp` serves project memory and code-graph context over stdio ACP.
- [`memora-runtime`](../crates/runtime) owns `MemoraService`, [task context assembly](../crates/runtime/src/task.rs) and workbench orchestration.
- [`src/lib.rs`](../src/lib.rs) keeps the `Center` facade. CLI, MCP, the web adapter and the desktop app call `MemoraService`.
- [`desktop/`](../desktop) is a separate workspace. The native UI dispatches workbench commands in-process through [`desktop/src/studio/client.rs`](../desktop/src/studio/client.rs). Opening the current session in a browser still starts the loopback HTTP adapter on the same runtime handle.

Rust hosts can depend on `memora` with `--no-default-features` and bind a project with `Center::open` or `MemoraService::open`. See [architecture and source formats](architecture.md), [reference projects](references.md) and [evaluation results](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/eval/README.md) for deeper details.

## Privacy

- The default database is `~/.local/share/memora/center.sqlite3`. It contains local history, paths, saved conversations, indexes and model caches.
- The workbench URL contains a temporary key with access to the selected database. Stop Memora to invalidate it.
- MCP clients can forward approved text to their model providers. Review connected clients and local proxy settings before use.
- Revoking a memory changes future recall and preserves its history and audit record.

## Development

Keep evaluation scripts, benchmark drivers, results and frozen datasets in [memora-benchmarks](https://github.com/phodal/memora-benchmarks). Ordinary builds and unit tests run here. For the full evaluation suite, follow the [pinned worktree instructions](https://github.com/phodal/memora-benchmarks/blob/7c41f9c8bd92588db771e0a085177e04fdefcba9/README.md#running-the-imported-suites). CI stages the same revision in a disposable checkout.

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

### Build the macOS app from source

The native macOS app additionally needs local checkouts of [Pero](https://github.com/phodal/pero) and [GPUI Kit](https://github.com/longbridge/gpui-kit).

```sh
export PERO_PATH=/path/to/pero
export PERO_GPUI_KIT_PATH=/path/to/gpui-kit
node desktop/cargo.mjs run --locked
```

### Browser and Windows checks

For browser regression tests, install Playwright 1.57.0 and Chromium, then run `node scripts/check_workbench.cjs`.

Windows CI compiles the workspace and smoke-tests the release CLI.
