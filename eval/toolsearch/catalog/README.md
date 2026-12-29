# MCP bilingual discovery and preloading

[Issue #287](https://github.com/phodal/memora/issues/287) compares release binaries built with the same Cargo flags at `2a0e545a` and `22e38ed7`. The downstream memory and code implementations are held fixed. Discovery uses stdio without model expansion, embeddings, feedback or reranking.

## Reproduce

Build each revision in a separate checkout with `cargo build --release --locked --bin memora`. From the candidate repo root set `BASE` and `NEW` to absolute binary paths. The replay needs Python with tiktoken 0.14 and the cached cl100k_base vocabulary.

```sh
python3 -B eval/toolsearch/relevance.py "$BASE" > /tmp/base.tsv
python3 -B eval/toolsearch/relevance.py "$NEW" > /tmp/new.tsv
python3 -B eval/toolsearch/catalog/replay.py "$BASE" "$NEW" /tmp/ranks.tsv
python3 -B scripts/check_mcp.py "$NEW"
python3 -B eval/toolsearch/profiles.py "$NEW"
```

[Per-query results](ranks.tsv) refer to the original suites and [paired questions](pairs.tsv) by 1-based data row. For positives the value is rank on the first page, or 0 for missing. For negatives it is 1 for an empty page. `initial` freezes baseline target visibility. Each `_task` column measures target visibility on a fresh connection with the question supplied through `--tool-task`. For negatives this column records total startup tools. The discovery client ignores change notifications. The protocol tests separately exercise refreshed lists, reconnects, pins, eviction, budget exhaustion, disabled catalogs, grants, service failure and delegation after preload. The replay never invokes a returned action. For matching, only tools in the row's target set are accepted. Every mutation is forbidden in these evaluations.

## Stdio results

The 11 historical suites served as development data. Their 363 positives include 35 initially visible targets. Discovery on the other 328 gives the following results.

| Hidden | Cases | Baseline first → candidate | Baseline page → candidate | Page gains / losses |
|---|---:|---:|---:|---:|
| Han | 152 | 3 → 56 | 5 → 67 | 62 / 0 |
| ASCII | 172 | 77 → 77 | 84 → 84 | 0 / 0 |
| Other | 4 | 0 → 0 | 0 → 0 | 0 / 0 |

Overall first place rose from 90 to 144 of 363 and first page from 99 to 162. Both returned 94 empty pages out of 98 negatives. All five configurations showed four initial tools, 632 cl100k_base tokens for the default list and 727 for `--code`, measured on compact UTF-8 JSON of the complete tools array.

The [paired set](pairs.tsv) was frozen in `e2daf7ec` before changing retrieval. It covers 66 positive intents and 30 unrelated requests, each asked in Chinese and English. All use `--code` and all accepted targets were hidden but enabled. This is a same-author holdout. It overlaps historical tool categories and lacks independent annotation or a separate blinded reviewer. No query-dependent hints or labels are sent.

| Configuration | Chinese Top 1 / 3 | Chinese task startup | English Top 1 / 3 | English task startup | Empty negatives |
|---|---:|---:|---:|---:|---:|
| Baseline | 0 / 0 | 0 | 57 / 57 | 57 | 59 / 60 |
| Both switches off | 0 / 0 | 0 | 57 / 57 | 57 | 59 / 60 |
| Search only | 40 / 42 | 0 | 57 / 57 | 57 | 59 / 60 |
| Preload only | 0 / 0 | 42 | 57 / 57 | 57 | 59 / 60 |
| Both | 40 / 42 | 42 | 57 / 57 | 57 | 59 / 60 |

The Chinese Top 3 change was +42/−0, +63.6 percentage points (95% percentile bootstrap +51.5 to +75.8). The English change was +0/−0 (0 to 0 observed). The same holds for task startup. Each language has one observation per intent. Resample whole intents with replacement, 5,000 draws, seed 287. The interval describes these tasks only. Chinese misses include definitions, paths and direct callers. Negative pair 83 in English added one unwanted startup schema under every configuration.

### Residual failures

The separate, pre-existing ignored Rust quality suite still fails. With both switches off, none of its 16 tests passed. With both on, only `localized_memory_query` passed. These tests include exact action ordering and multi-step prerequisites. No expectations were relaxed. First-page recall also does not measure distractors. For example, a request to list approved memories returns the correct first result plus unrelated alternatives, including a build operation. Use the fixed read-only profiles when the client must have no write tools.

```sh
for flag in 0 1; do
  MEMORA_TOOL_SEARCH_ZH=$flag MEMORA_TOOL_PRELOAD_ZH=$flag \
    cargo test --release --locked -p memora --lib mcp::search::tests::quality -- --ignored
done
```

## Latency

Time the warm stdio round trip including JSON decoding. After one warmup per query, alternate the first binary for ten pairs. Report percentiles across per-query medians in microseconds. These are single-machine measurements under shared load.

| Queries | Baseline P50 / P95 | Candidate P50 / P95 | P95 change |
|---|---:|---:|---:|
| Historical 461 | 33.94 / 61.42 | 34.52 / 57.94 | −5.7% |
| New 192 | 36.35 / 60.83 | 38.58 / 62.46 | +2.7% |

An earlier candidate under a different load had P95 changes of +9.4% and +22.2%. The final server serializes the page directly, avoiding a second copy of every property. Absolute times across those runs are not comparable.

## OpenCode

Run only with an existing local OpenAI-compatible server. The experiment used OpenCode 1.18.30, llama.cpp b12973, Qwen4-35B-A3B UD-Q4_K_M, the reference tool template with thinking disabled, a 24,576-token context and one slot. Some requests shared the server queue with another evaluation. The macOS sandbox allows loopback and denies other outbound network traffic. Each clean session gets the same isolated billing fixture, temperature 0, 384 output tokens per response, four steps, 90 seconds and a read-only tool allow-list. The raw prompt including a short answer-format instruction also supplies the MCP task hint. A fixed shuffle (287) interleaves both arms and languages. The script writes raw answers locally. Only [redacted tool traces](traces.tsv) are checked in.

```sh
python3 -B eval/toolsearch/catalog/agent.py "$BASE" "$NEW" /tmp/opencode-raw.tsv --port 18886
python3 -B eval/toolsearch/catalog/redact.py /tmp/opencode-raw.tsv /tmp/traces.tsv
```

The [20 paired probes](agent-cases.tsv) and scoring were frozen before the batch in `23bb1cb3`. One earlier smoke run is excluded. The candidate used for the batch preceded aggregate tracing and direct page serialization. Its decoded responses matched the final build on all 653 discovery requests and its initial tool schemas matched on all 40 agent prompts.

A trailing `!` marks an unsuccessful tool event. First completed means the first non-discovery tool event completed in OpenCode. First evidence also requires the expected literal in that tool output. Strict requires the literal and ledger.py in both the response and a completed business result. This is a substring and file attribution check. It cannot guarantee correct reasoning, unique evidence, correct line numbers or the absence of extra claims.

| 20 prompts per language | First completed | First evidence | Strict | Empty answer |
|---|---:|---:|---:|---:|
| Chinese | 18 → 18 (+2/−2) | 2 → 8 (+6/−0) | 5 → 6 (+2/−1) | 8 → 8 |
| English | 20 → 20 | 14 → 12 (+1/−3) | 13 → 12 (+2/−3) | 3 → 6 |
| Total | 38 → 38 | 16 → 20 | 18 → 18 | 11 → 14 |

Neither arm issued a discovery call in this experiment. It exercises task preloading, with no evidence of live refresh by OpenCode. No timeout or out-of-list tool event occurred and the fixture source stayed intact. A session can generate a plausible answer without tools, or complete a call without answering. First-call completion did **not** improve. The first evidence count rose, with three English regressions. Aggregate strict success was flat and empty answers increased. English ranking was unchanged in the protocol replay. These single runs do not establish causality for model variation. The issue's agent acceptance criterion remains open.
