# Expanded English OpenCode study

## Results from 180 fresh sessions

**Keep focus opt-in.** It returned the expected value on the first business call more often, but strict success stayed at 40/60. The default recovered some earlier English losses even though its initial catalog matched the PR base on every question. These are single model samples per arm and question.

| Set | Arm | First value | Supported value + file | Strict | No text | No terminal text |
|---|---|---:|---:|---:|---:|---:|
| New 40 | PR base | 29 | 34 | 27 | 11 | 11 |
| | Default | 27 | 32 | 27 | 8 | 10 |
| | Focus | 33 | 35 | 27 | 8 | 9 |
| Old 20 | PR base | 9 | 13 | 11 | 5 | 7 |
| | Default | 12 | 15 | 13 | 5 | 6 |
| | Focus | 15 | 17 | 13 | 4 | 5 |
| All 60 | PR base | 38 | 47 | 38 | 16 | 18 |
| | Default | 39 | 47 | 40 | 13 | 16 |
| | Focus | 48 | 52 | 40 | 12 | 14 |

All 180 first business calls completed. No session called tool.search, so this tests startup preloading. Requiring both answer and filename in text after the last tool gave the same strict counts. The value-plus-file column requires a single completed output containing both.

### Paired changes

The following changes compare default to focus. Percentile intervals resample whole tasks with replacement (5,000 draws, seed 292). They describe this task mix and omit model repeatability and project-level clustering. The overall first-value gain was 15 percentage points (12 gains, 3 losses, 95% interval +3.3 to +26.7). The strict difference was zero (95% interval −10 to +10). New and legacy strict differences were both zero (−15 to +15 each). No-text changed by −1.7 points (−8.3 to +5.0). New silences occurred on IDs 20 and 56. IDs 21, 42 and 51 recovered.

| Set | Strict, default → focus | Gained IDs | Lost IDs |
|---|---:|---|---|
| Agentless | 9 → 6 | — | 3, 6, 7 |
| Graphiti | 5 → 8 | 15, 16, 17 | — |
| mem0 CLI | 5 → 6 | 21 | — |
| graphify | 8 → 7 | — | 32 |
| Legacy | 13 → 13 | 42 | 47 |

None of the five strict losses were completely silent. IDs 3, 32 and 47 had supporting evidence and the expected answer, but the reply lacked the filename. ID 6 reached the evidence without citing either the expected value or file. ID 7 used repeated searches and context requests instead of the path tool and missed the evidence.

The seven questions with different startup tool sets (2, 9, 10, 15, 21, 35, 60) improved from 3 to 5 strict (+2/−0). The 53 with unchanged tool names and input schemas but different usage descriptions went from 37 to 35 (+3/−5). The groups were selected by the policy and differ in task mix. This does not isolate the causal effect of a descriptor.

All 60 PR-base and default tool lists were identical including descriptions. Even so, strict results flipped on 14 questions (+8/−6), and no-text outcomes flipped on 13 (8 recovered, 5 new). None used live discovery. This limits attribution of the English fluctuations to the preloader.

The earlier English strict losses from [run one](traces.tsv) (41, 45, 53) and [run two](followup.tsv) (44, 58) passed in all three arms here. Of the four new silences from run one, 41 and 53 received text everywhere, 51 was silent only under default and 57 only on the PR base. Run two had no new English silences relative to its own paired control.

### Why inspect the last step?

All 41 completely silent sessions reported a final OpenCode stop with one output token. 39 had four observed steps, two had five (ID 31 on the base and 13 with focus), despite four configured steps. Seven more sessions emitted text before the last tool call but none afterward. All seven also ended on one output token. The converse does not hold. Base ID 7 recorded text after its last tool and a one-token final step. Classify silence from text events, not a token threshold.

| Among 41 completely silent sessions | Failed tool observed | No failed tool observed |
|---|---:|---:|
| Matching value and citation already retrieved | 12 | 7 |
| No joint value and citation retrieved | 14 | 8 |

Across all arms, 113 sessions took two steps and 17 took three. All 130 emitted terminal text. Of the other 50, only two emitted terminal text. This association alone cannot distinguish a step-budget effect from hard tasks requiring more calls. There were 27 failed code.read events and five failed code.context events. On 24 sessions a read failed before any completed context or task provider. Arguments were discarded, so handle misuse is a hypothesis. In 19 silent sessions the tools had already returned matching evidence. Further retrieval alone would not guarantee an answer.

All 180 terminal reasons were stop. There were no timeouts, recorded process/client errors, explicit length finishes or explicit tool truncation markers. The largest reported per-step output was 119 tokens against 384 configured, with zero reasoning tokens reported. No out-of-list tool event or source file change was observed. This does not rule out provider behavior outside the recorded event stream.

## Frozen protocol

Run all [40 new tasks](english.tsv) and all 20 original English tasks, including prior regressions, in fresh OpenCode sessions. The new questions cover function signatures and defaults, caller/callee navigation, and intermediate nodes of source-level call paths. Use the Python source files in the four [pinned package trees](projects.tsv) excluding test paths, without executing the packages. Preserve relative paths and use one fresh isolated Git project per session. Send only the question plus “Reply with the answer and filename only.” The same prompt is the startup hint. Provide no labels to the runtime or model. These developer-written tasks have no independent blind labels.

Compare the original main binary, previous default behavior in the guarded build and the same guarded build with symbol task focus enabled. Shuffle task order and independently shuffle the three arms within each task using seed 292. Retain all outcomes. Keep the prior model, permissions, 384 token response limit, temperature zero, four steps and 90 second process timeout. Use one loopback server and at most two simultaneous sessions. Keep event traces free of raw prompts, tool inputs, file contents, reasoning and answer text.

The primary paired comparison is default versus focus. Report new and old tasks separately. Strict success requires the expected value and source basename in the answer and together in a completed business output. Match new values with identifier boundaries, old values as before. Also measure text after the last tool event, first business completion, first evidence, missing text, stop reasons, output tokens, errors and elapsed time. Empty means no non-whitespace text event. Distinguish missing terminal text from complete silence. Classify missing text by timeout, process/provider error, explicit length stop, tool-call stop at the step budget, earlier tool-call stop, normal stop or unknown. Report evidence and failed-tool counts independently. A tool failure alone cannot establish a cause. Use paired counts and intent bootstrap intervals. Do not enable focus based solely on this study.

## Reproduction

`main` in the trace means **the original PR base** `2a0e545a27d1098154f8b78986b588ac33ec1bfc`, before PR #290. It does not track later changes to the main branch. `default` and `focus` both use the guarded binary from this PR at `48cfafde2cef9c4bdbd00c2b5fbc06ed3dd38d82`. The focus arm adds only `MEMORA_TOOL_TASK_FOCUS=1` to the MCP process. Both binaries were built with `cargo build --release --locked --bin memora`. The follow-up changes evaluation code and documents only.

Use local Git checkouts named like the first column of [projects.tsv](projects.tsv) under a single sources directory. Each must contain the pinned revision. The runner reads Git archive contents and leaves these working copies untouched. It creates a fresh temporary repository for each session with a single synthetic commit. The result covers cross-file analysis within each package, without full repository context, build artifacts or original history. The public package code is not included in the traces.

| Python package slice | Files | New tasks |
|---|---:|---:|
| [Agentless](https://github.com/OpenAutoCoder/Agentless/tree/5ce5888b9f149beaace393957a55ea8ee46c9f71/agentless) | 15 | 10 |
| [Graphiti](https://github.com/getzep/graphiti/tree/736cc2a1bf96a375242c94d2642b5ecb1b1fe1e2/graphiti_core) | 182 | 10 |
| [mem0 CLI](https://github.com/mem0ai/mem0/tree/cae3d8cda89437863e047a311688d7f44cceef60/cli/python/src/mem0_cli) | 25 | 10 |
| [graphify](https://github.com/Graphify-Labs/graphify/tree/05849b4d4fca94a4cba8b70501346720246106ed/graphify) | 112 | 10 |

The study uses OpenCode 1.18.30 on macOS and llama.cpp b12973 with Qwen4-35B-A3B UD-Q4_K_M, the reference tool template, thinking disabled and 24,576 tokens per slot. Launch a local server with the model and template already available on disk. The sandbox limits OpenCode outbound traffic to loopback. OpenCode receives the same tool permissions as the earlier crossover. The script compares each staged source file against its input after execution. One separate ledger prompt verified CLI event fields before the batch.

```sh
llama-server --model "$GGUF" --alias Qwen4-35B-A3B \
  --host 127.0.0.1 --port 18887 --ctx-size 49152 --parallel 2 \
  --n-gpu-layers 99 --jinja --chat-template-file "$TEMPLATE" \
  --chat-template-kwargs '{"enable_thinking":false}'
```

In another shell at the repository root, set `SOURCES`, `BASE` and `GUARDED` to the absolute paths of the sources directory and the two release binaries. `OUT` should be a fresh directory. The aggregate script can also run directly on the checked-in TSVs with no model.

```sh
P=eval/toolsearch/catalog
python3 -B "$P/test_expanded.py"
python3 -B "$P/english_catalogs.py" "$BASE" "$GUARDED" > "$OUT/english-catalogs.tsv"
python3 -B "$P/expanded.py" "$SOURCES" "$BASE" "$GUARDED" "$OUT/english-traces.tsv"
python3 -B "$P/english_report.py" "$OUT"
```

## Reading the evidence

[Per-session outcomes](english-traces.tsv) are in seeded job order. IDs 1–40 point to [new questions](english.tsv) and IDs 41–60 to [legacy questions](agent-cases.tsv) with 40 added to their row IDs. The `file` label identifies the source. Only its basename is required for the citation check. The labels include some short literals, and matching a value and file cannot prove semantic correctness or exact line attribution. Neither the new nor the legacy prompts contained their expected value under the corresponding matcher.

The [startup snapshot](english-catalogs.tsv) is a separate stdio replay of the same hints. Each hash is SHA-256 of compact UTF-8 JSON with sorted object keys. `schema_hash` includes tool names and their input schemas. `catalog_hash` includes complete tools/list entries in returned order. A host may filter or format this list differently.

A trailing `!` marks an unsuccessful tool event. `first_evidence` requires the expected value in the first completed business result at position one. `evidence` requires both value and file in one completed result anywhere. `strict` counts matching evidence plus value and file anywhere in text events. `final_strict` restricts the text check to events after the last tool. `final_empty` includes prefaces without a terminal answer. The comma-separated `reasons`, `output_tokens` and `reasoning_tokens` are step_finish data reported by OpenCode. They are not a direct capture of backend responses. `truncated_tools` counts explicit boolean truncation markers only. `stop_empty` means a reported normal stop without visible text. A one-token normal stop cannot by itself identify why generation stopped.

## Four versus six configured steps

This diagnostic changes only the OpenCode step setting on the default PR binary. We selected two fixed positions (3 and 8) per new project and six earlier ledger prompts that were silent at least twice across the four historical English runs. This deliberately overrepresents difficult questions. The subset was chosen during the 180-session run, before the additional 28 sessions. Each question gets two fresh sessions in random order, with the same local model, two parallel slots, read-only tools and 90-second timeout. A configured step count can differ from the actual number of step events.

Run from the repository root with the same source directories, server and guarded CLI as above.

```sh
python3 -B eval/toolsearch/catalog/step_budget.py "$SOURCES" "$GUARDED" /tmp/step-budget.tsv --port 18887
```

[Paired observations](step-budget.tsv) include tool outcomes, stop reasons, text after the last tool and actual step counts. The [runner](step_budget.py) uses the same scoring as the larger comparison.

| Default PR, 14 questions | Strict | No text | No terminal text | Evidence | Median seconds |
|---|---:|---:|---:|---:|---:|
| 4 configured steps | 7 | 6 | 7 | 11 | 8.3 |
| 6 configured steps | 9 | 4 | 5 | 12 | 8.5 |

Both strict gains (IDs 38 and 60) finished within two and four steps respectively. No strict pass was lost. The eight real-project questions went from 5 to 6 strict passes, with two silent runs in each arm. The six ledger questions went from 2 to 3 strict passes, with silence falling from 4 to 2. ID 56 gained only a preface and ID 33 lost only a preface. Both still lacked terminal text.

All five sessions that actually ran past step four lacked a terminal answer. Four were silent and one emitted a preface. Both arms had six failed tool events and no process timeouts. This small selected sample cannot establish a benefit from a higher limit. Keep the default step budget. A follow-up should test whether the agent can stop searching and cite the filename once the value and file are available.
