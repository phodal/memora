# Project context evaluation

Offline runs use local indexes and MCP stdio. The agent pilots separately measure task success, tool responses, and model-reported usage. See the [follow-up experiments](follow-up.md) for test symbol indexing, real ADR recall, and structured handoff.

## Reproduce

From the Memora checkout, run the following commands. The protocol tests create their own repositories and SQLite stores. The navigation replay defaults to the existing CodeSearchNet fixture snapshots under `target/csn-230`. [Fixture identities](navigation-fixtures.tsv) give the source revisions, Git trees, and question hashes. A checkout recreated from the same contents can have the same tree with a different synthetic commit ID. Pass `--rebuild-index` to index the fixture trees in fresh temporary SQLite stores without embeddings.

```sh
cargo build --locked --bin memora
python3 eval/project_context/protocol.py
python3 eval/project_context/probe.py --binary target/debug/memora
python3 eval/project_context/navigation.py --corpus target/csn-230 --trace > /tmp/memora-navigation-4k.tsv
python3 eval/project_context/navigation.py --corpus target/csn-230 --trace \
  --location-budget 2048 > /tmp/memora-navigation-2k.tsv
python3 eval/project_context/lifecycle.py > /tmp/memora-lifecycle.tsv
python3 eval/project_context/lifecycle.py --query-only > /tmp/memora-lifecycle-query-only.tsv
python3 eval/project_context/navigation.py --corpus target/csn-230 --repo dev --budget 16384 > /tmp/memora-navigation-dev-16k.tsv
python3 eval/project_context/navigation.py --corpus target/csn-230 --repo dev --repo blind --trace --compare-search > /tmp/memora-navigation-search.tsv
python3 eval/project_context/navigation.py --corpus target/csn-230 --diagnose-order > /tmp/memora-navigation-order.tsv
python3 eval/project_context/navigation_structural.py --diagnose-tests > /tmp/memora-navigation-structural.tsv
python3 eval/project_context/agent_continuity.py > /tmp/memora-continuity-preflight.tsv
```

### Rebuild fixture trees

The two Python fixtures follow the [existing CodeSearchNet preparation](../evidence/codesearchnet/README.md). To recreate the six external fixture trees, provide the pinned language test parquets from CodeSearchNet revision `bd0cf261e357a3eb5c8fba490d23ec1a1cd59555` and the tarballs for the upstream commits in the manifest. The [input checksums](navigation-inputs.sha256) name the files relative to an input directory's `independent` subdirectory. Obtain the archives from the corresponding GitHub repositories. The script reads source without executing it. It checks both the question hash and the reconstructed Git tree.

```sh
(cd "$inputs/independent" && shasum -a 256 -c "$scripts/navigation-inputs.sha256")
uv run --no-project --python 3.12.16 --with duckdb==2.0.1 \
  --with tree-sitter==0.25.2 --with tree-sitter-python==0.25.0 \
  --with tree-sitter-go==0.25.0 --with tree-sitter-javascript==0.25.0 \
  python "$scripts/freeze_external.py" "$inputs" "$corpus/independent"
```

Set `scripts` to the absolute path to this directory. Set `inputs` to the archive and parquet directory and `corpus` to the directory with the two prepared Python fixtures. Run the navigation command with `--corpus "$corpus" --rebuild-index`. Rebuilding from the pinned local input files reproduced all eight recorded tree and question hashes.

## Navigation results

The replay alternates the order of baseline `code.task` and `locations_only=true` on identical queries and a shared code index. It checks the final wire byte count, source text against the fixture in the full arm and range coordinates in the location arm. Top-3 requires the target path and declaration line to agree with one of the first three handle-bearing intervals. It measures a declaration-location proxy. Interval length can change the score, and the replay does not validate edges or the agent's final answer. Bytes are the MCP text payload in UTF-8, excluding JSON-RPC framing and follow-up reads.

| Mode | Top-3 | Anywhere in reply | Total bytes | Fewer bytes vs. full | Top-3 gains / losses |
|---|---:|---:|---:|---:|---:|
| Full source, 4 KiB cap | 140/240 (58.3%) | 153/240 | 970,387 | — | — |
| Previous location projection, 4 KiB cap | 140/240 (58.3%) | 153/240 | 358,657 | 63.0% | 0 / 0 |
| Location-aware packing, 2 KiB cap | 153/240 (63.8%) | 178/240 | 465,742 | 52.0% | 13 / 0 |
| Location-aware packing, 4 KiB cap | 170/240 (70.8%) | 216/240 | 936,601 | 3.5% | 30 / 0 |

The prior location mode measured and selected full excerpts before removing them. The new mode prices the location records while selecting source. The lower cap trades some potential coverage for response size. Median represented source lines are 67 for full source, 166.5 for 2 KiB locations and 373 for 4 KiB locations. Each represented location still needs verification. At 4 KiB, 46 targets appear after rank three and 24 remain absent. Of those 24, 11 reach the ranked line plan and miss the budget, 11 have no candidate interval and two disappear during range ordering. Ranking the candidates that already reach the response is a separate problem from retrieving a larger set.

The full arm reproduced all 240 saved full-format ranks and byte counts at 4 KiB. See [4 KiB rows](navigation-native-4k.tsv) and [2 KiB rows](navigation-native-2k.tsv). The script's `--projection` check verifies identical selection when replaying an older projection-only binary. The full output mode remains the default. Location mode does not change caller-supplied caps.

### Prior ranking and projection results

The earlier experiment held ranges fixed while comparing excerpt and location replies. It also measured the effect of preserving planner priority on flat source records.

| Corpus slice | Cases | Top-3 before | Top-3 after | Full bytes | Location bytes |
|---|---:|---:|---:|---:|---:|
| Airflow development | 48 | 30 | 33 | 193,974 | 65,726 |
| Pylint validation | 48 | 34 | 34 | 194,444 | 64,659 |
| Badger | 24 | 6 | 7 | 97,274 | 39,677 |
| Node.js driver | 24 | 8 | 9 | 96,832 | 36,603 |
| librosa | 24 | 11 | 14 | 97,055 | 34,262 |
| Pannellum | 24 | 2 | 18 | 96,410 | 39,734 |
| Qiskit | 24 | 10 | 13 | 96,911 | 39,125 |
| Raft | 24 | 10 | 12 | 97,487 | 38,871 |
| **Total** | **240** | **111 (46.3%)** | **140 (58.3%)** | **970,387** | **358,657** |

Location mode reduced total response bytes by **63.0%**. The ranking change preserves the planner's source priority when converting file groups into flat evidence. It leaves selection and all response sizes unchanged in the replay. Thirty-five queries gained a Top-3 hit and six lost one. Pannellum contributed 16 of the net 29 gains.

After the ranking change, 13 targets appear below rank three and 87 are still missing. The stage trace attributes 74 of the 87 omissions to budget selection, 11 to absent candidate ranges and two to range ordering. In the [development budget sweep](navigation-dev-16k.tsv), raising the Airflow cap from 4 to 16 KiB recovered eight additional targets somewhere in the reply before the ranking fix. Top-3 stayed at 30 of 48 then.

See [before](navigation-stages.tsv), [after](navigation-ranked.tsv) and [direct lexical CLI comparisons](navigation-search-stages.tsv). The CLI searches a separate reference route. Latency includes normal tool execution, and the first call can pay cold-start costs. All eight upstream projects were used in previous evaluations. The historical corpus name `blind` identifies Pylint, which serves as validation here. This replay provides no fresh blind holdout.

### Ordering diagnosis and structural navigation

The [ordering diagnosis](navigation-rank-diagnostics.tsv) reuses the same 240 location replies at 4 KiB. Ranking complete declarations first produced 167 Top-3 hits, reciprocal-rank fusion produced 168, and preferring distinct files produced 170. The unchanged order produced 170. None of the alternatives recovered a new Top-3 target. They were kept as offline diagnostics.

The [structural suite](navigation-structural-cases.json) freezes 15 written queries on intact public snapshots of more-itertools, Boltons, pflag, bbolt and JSON5. The runner checks Git identity, an exact target line and the source returned by the first three handles. It can reuse pinned checkouts via `--fixtures`. A full public checkout is needed for each project. The default invocation fetches them with Git. See [results](navigation-structural-results.tsv).

| Measure | Full reply, 4 KiB cap | Locations, 2 KiB cap |
|---|---:|---:|
| Call site Top-3 | 5/5 | 5/5 |
| Implementation Top-3 | 1/5 | 4/5 |
| Test mapping Top-3 | 1/5 | 1/5 |
| **Total Top-3** | **7/15** | **10/15** |
| `code.task` UTF-8 bytes | 60,567 | 29,094 |
| Three verification reads per case | 26,166 | 35,851 |
| Combined bytes | 86,733 | 64,945 |

The location reply saves 52.0% on `code.task` alone and 25.1% when both arms perform the same number of capped verification reads. These reads exercise handles under a fixed protocol. A live agent can choose different ranges, tools, and calls. The independent data revealed that test mapping lags call sites and implementation lookup. The result score still checks coordinates and does not establish the correctness of a graph edge.

Reusing the existing test-focused planner for exclusively test-oriented queries kept Top-3 at 10/15 and dropped bbolt's target from rank 15 to absent. The experiment was reverted. See [rejected results](navigation-structural-rejected-test-focus.tsv). The two Python test targets missed the response budget in the baseline. bbolt and JSON5 targets were present below rank three. The [index diagnostics](navigation-structural-diagnostics.tsv) distinguish two underlying problems. The more-itertools, Boltons, and bbolt test symbols were indexed, but ranked 22nd, 31st, and 15th in direct lexical search. The JSON5 target was recoverable as source text, but the index had no test symbol at its nested registration. General range reordering cannot fix missing symbol identity or distinguish tests that cover different behavior on the same API. This suite is now validation data.

## Project knowledge and cross-session handoff

The protocol test uses a Python project with same-named functions in different files and a separately bound peer. The older Rust probe uses an ADR alongside an approved code-bound decision.

- Legacy, versioned and federated location replies preserve the selected ranges and support expansion through `code.read`. Tests reject a handle in the wrong workspace, in a new MCP process, and after an edit to its source.
- Knowledge recall finds an approved decision from an exact code anchor without relying on its text. Reverse lookup excludes a changed implementation and a revoked decision. The Rust probe checks that indexed design intent survives and that default delivery withholds outdated code-bound advice.
- A successor MCP process retrieves the prior objective, summary, decision, pending work, blocker and changed path. The compact reply fell from 3,894 to 1,209 bytes in this synthetic case. After a committed change, it lists net changed paths ahead of the historical task state. The Rust continuity test rejects a future handoff and omits attached events at or after the capture second and events without a usable time. Decision delivery excludes observations or approvals from after the evaluation cutoff. It does not reconstruct superseded database states.

### Lifecycle validation on independent repositories

[`lifecycle-cases.json`](lifecycle-cases.json) freezes five public checkouts and distinct task families across Python, Go and JavaScript. The script verifies Git trees, uses fresh SQLite stores and runs a predecessor, a supersession check and a successor in separate MCP processes. It does not execute upstream code. Pass `--fixtures DIRECTORY` to reuse local pinned clones. The normal invocation fetches public Git data. The task scenarios, decisions, validation notes and intervening edits are synthetic. They do not claim to be upstream project decisions or actual test runs.

| Surface | Relevant decisions or critical facts delivered | Extra decisions | Invalid decisions delivered as current |
|---|---:|---:|---:|
| `memory.recall` | 20/20 | 15 | 0 |
| `knowledge.recall` | 20/20 | 15 | 0 |
| `memory.anchored` | 20/20 | 0 | 0 |
| `graph.anchored` | 20/20 | 0 | 0 |
| Full resume | 55/55 | — | 0 |
| Brief resume | 55/55 | — | 0 |

The handoff briefs total 9,525 bytes versus 32,983 for full resume, a 71.1% reduction. The score verifies presence and placement of facts explicitly captured by the predecessor. It does not score whether an agent can infer, recover or act on them when the capture is incomplete. All recall tasks supply a known file and symbol. The broad recall surfaces also deliver eligible but irrelevant sibling decisions. The exact reverse lookup is useful when the code locus is already known.

A [separate replay](lifecycle-query-only.tsv) withheld the explicit file and symbol fields from both broad recall surfaces. Each still found 20/20 relevant decisions, with 12 extras instead of 15 and no invalid decisions returned as current. These synthetic questions can name the relevant symbol in their text. This shows that supplying structured hints is unnecessary for recall on these cases. It does not establish natural-language recall when the user cannot name the implementation.

The frozen suite first found that a named locus in Click matched multiple declarations in the same file. Binding the first declaration let a changed implementation appear current. Before the fix, the two stale decisions reached all four recall surfaces and both resume formats. After the fix, the same suite withheld both from every scored surface. When name resolution is ambiguous, new bindings keep file-level evidence without choosing an arbitrary definition. Existing named bindings that still match multiple declarations also compare the file digest. A caller with a verified stable ID can bind the exact definition by supplying that ID alone. See [before](lifecycle-before-ambiguity-fix.tsv) and [after](lifecycle-results.tsv). This suite was used to diagnose and verify the fix, so it is a validation suite.

### Paired agent pilot

The [agent runner](agent_continuity.py) compares full and brief Memora handoff delivery in five public repositories from the lifecycle suite. Both arms launch a predecessor on the original revision, apply the same intervening change, and launch an independent successor on the resulting tree. The predecessor captures historical task state and checks the source before it changes. The successor gets the same prompt and tool catalog in both arms. Its single resume tool returns the selected Memora format. Built-in search and reads stay available. The scorer distinguishes historical accuracy, verified current source, stale validation claims, and task success. It logs tool bytes, elapsed time, turns, credits, and model usage when the CLI reports it. It counts a missing or invalid capture against end-to-end recovery.

The default command runs a local preflight with deterministic captures. It does not launch a model or spend credits. It verified all five full and brief replies, the identical application tool schema, the intervening source change, and the historical context. The adapter returned 23,762 bytes in full mode and 8,915 bytes in brief mode, 62.5% fewer. See the [preflight rows](agent-continuity-preflight.tsv). This is a comparison between response formats. It cannot show the benefit of memory compared with zero history.

The local agent mode runs with a loopback llama.cpp server and uses the runner's read-only Glob, Grep, Read and resume tools. Run with `--local-port PORT --local-model ALIAS --out <new-private-directory>`. The recorded pilot uses Qwen3-4B-Instruct-2507 Q4_K_M, quantization revision `ae44f08e1392f39c0e474af10c3ff8355c8b6688`, GGUF SHA-256 `2fde00ce69dd4899c70d020845e2638353015bba0fdf161b3eb965f2bca4464e`, llama.cpp build `1579b0254`, context size 24,576 and temperature 0. The runner sums prompt and completion tokens reported by the inference API across all turns. This counts repeated prompt context and does not represent uncached GPU computation or a remote provider's bill.

The [baseline](agent-continuity-local-baseline.tsv) and [changed-line trial](agent-continuity-local-ranges.tsv) each launched 20 independent sessions. Each predecessor started from the same original checkout in its arm and each successor started with an empty chat on the revised checkout. The exact-line scoring key comes from applying the fixture's edit to the full source. This corrected an early Kleur fixture assumption that a replacement substring occupied the whole line. Both variants were rerun after fixing the scoring key.

| Successor measure | Full baseline | Brief baseline | Brief with changed lines |
|---|---:|---:|---:|
| Critical facts recovered | 43/55 | 46/55 | 49/55 |
| Historical facts recovered | 41/45 | 41/45 | 41/45 |
| Exact current source line | 0/5 | 2/5 | 4/5 |
| Strict paired task success | 0/5 | 1/5 | 0/5 |
| Historical validation asserted as current | 3/5 | 2/5 | 1/5 |
| Resume response bytes | 23,911 | 8,918 | 9,451 |
| All tool response bytes | 23,911 | 21,689 | 12,332 |
| Model-reported input tokens | 13,496 | 31,972 | 24,047 |
| Model-reported output tokens | 951 | 1,353 | 1,255 |
| Median successor wall time | 4.58 s | 6.10 s | 5.12 s |

The baseline brief reduced resume bytes by 62.7% and all tool bytes by 9.3% compared with full replies. Its model input tokens rose by 136.9%. The changed-line trial sent current-revision coordinates for clean task paths without sending source text. Against the baseline brief, it reduced all tool response bytes by 43.1% and model input tokens by 24.8%, while losing the one strict task pass. In that case the successor copied the current line into the historical slot. The trial also produced one fully correct successor whose predecessor had never retrieved the exact source in a Read response. Strict scoring therefore did not pass that pair. Historical prose delivery and current source discovery need separate measures.

The trial is **not enabled**. Its [patch](experiment-handoff-task-ranges.patch) can be applied on a disposable copy of the current source using `git apply eval/project_context/experiment-handoff-task-ranges.patch`. Build the baseline and experiment as separate binaries, rerun the same local command with `--binary`, and use `--require-task-ranges` in the experiment's offline preflight. [Preflight rows](agent-continuity-ranges-preflight.tsv) confirm that the experiment delivered the intended locations. A follow-up should structure historical observations, current revision, and validation applicability as separate fields before testing more broadly.

To run the paid Qoder pilot after authorization, add `--run-paid --out <new-private-directory>`. The full pilot attempts up to 20 model launches. It uses the same pinned public checkouts and synthetic task notes, and saves raw model logs in the output directory. Do not commit those logs. The local and paid modes reuse validation scenarios. A fresh blind set and a separately scoped no-history control remain necessary.

### Published Git history at 100 timelines

The [frozen history manifest](continuity-history-100.json) uses a distinct public
first-parent transition per scenario. There are 20 transitions each from TOML,
Cobra, itsdangerous, attrs, and Execa, across Go, Python, and JavaScript. The
older snapshot supplies synthetic task notes and the predecessor's source.
The successor only reads the new checkout. Its prompt lacks the new source
line and any future commit message. Native Glob, Grep, and Read remain
available in both arms. They cannot inspect the Git object store.

The harness launches one predecessor and two successor sessions per timeline.
It alternates arm order and mounts the same historical handoff and successor
tree in an arm pair. If capture fails, it still launches both successors with
history unavailable and counts both as strict failures. This is a repeatable
committed-change cohort. It does not cover unchanged, divergent, or blocked
workspaces, or real user-authored task notes.

```sh
python3 eval/project_context/freeze_continuity_history.py --fetch \
  --fixtures "$public_histories" > "$new_manifest"
cmp "$new_manifest" eval/project_context/continuity-history-100.json
python3 eval/project_context/continuity_projection.py \
  --manifest eval/project_context/continuity-history-100.json \
  --expected-scenarios 100 --fixtures "$public_histories" \
  --binary "$candidate_binary" --baseline-binary "$baseline_binary" \
  --local-port "$port" --local-model "$alias" --out "$new_private_run"
python3 eval/project_context/summarize_continuity.py \
  --manifest eval/project_context/continuity-history-100.json --run "$new_private_run" \
  --audit-read-events
```

The report refuses incomplete runs, reused session IDs, repeated timeline
transitions, and mismatched revisions. Keep the private metrics ledger, session
ledger, and inference traces outside the repository. Share the report, which
contains no session IDs or generated answers.

The [completed run](continuity-history-100-summary.tsv) verified 300 distinct
model sessions across the 100 timelines. The exact Read audit matched each
native tool response to the pinned path, line, and quote. It reproduced the
stored summary, including one strict baseline pass and no candidate passes.
The candidate in that comparison is preserved as an
[experiment patch](experiment-handoff-validation-applicability.patch).

### WorkItem historical validation receipts

This suite exercises the structured WorkItem tools separately from
`session_handoff.resume`. It uses an immutable `handoff.prepare` receipt
and reopens the same `verification` section in independent stdio processes.
The [public manifest](workitem-validation-cases.json) pins both commits and
trees for five repositories across Rust, Python, JavaScript and Go. The
published commits and tracked files provide these test histories. The prior
reports and the uncommitted changes are constructed for the evaluation.

```sh
python3 eval/project_context/workitem_validation.py \
  --fixtures "$public_workitem_histories" --fetch
python3 eval/project_context/workitem_validation_agent.py \
  --fixtures "$public_workitem_histories" --port "$port" --model "$alias" \
  --out "$new_private_run"
```

Use the [same loopback model setup](#paired-agent-pilot) for the second command.
It compares the same receipts with and without the live Git comparison field.
The native tools, prompt and checkout remain identical within each pair.
The [deterministic replay](workitem-validation-git.tsv) and [paired agent
pilot](workitem-validation-agent.tsv) answer separate questions. Keep
the session ledger and inference traces in the private output directory.
See the [results and limitations](follow-up.md#workitem-validation-receipts).

To reproduce the Git-clean CRLF regression, use two binaries that both
support historical validation receipts. Use the comparator without the
raw-byte check for the first run and the current comparator for the second.

```sh
python3 eval/project_context/workitem_validation.py \
  --fixtures "$public_workitem_histories" --binary "$baseline" --newline-overlay legacy
python3 eval/project_context/workitem_validation.py \
  --fixtures "$public_workitem_histories" --binary "$candidate" --newline-overlay raw
```

See the [previous](workitem-validation-newlines-baseline.tsv) and
[current](workitem-validation-newlines-candidate.tsv) comparisons.

### WorkItem historical source capture

Run the [source-capture pilot](follow-up.md#workitem-historical-source-capture)
with the same [pinned public Git histories](#published-git-history-at-100-timelines)
and loopback model as the earlier continuity replay. In each pair the
successors share the same predecessor. One arm preserves the model's
transcription, and the other obtains the historical lines from a permitted
tool event and corroborates them through `handoff.prepare`.

```sh
python3 eval/project_context/workitem_source_capture.py \
  --fixtures target/continuity-public-history --per-repo 3 \
  --port "$port" --model "$alias" --out "$new_private_run"
```

Keep the trace and session ledger in the private output directory. The
[aggregate results](workitem-source-capture-summary.tsv) exclude both.

### Capture by native Read coordinate

Use the [loopback model setup](#paired-agent-pilot) and local public clones
named as in each manifest. The clone must contain both pinned commits and
their ancestry. The development run reuses eight entries from the
[workspace transitions](continuity-workspace-transitions.json) manifest.
The [validation manifest](continuity-read-capture-validation.json) pins 15
unseen edits. Pass the path to the WorkItem-enabled Memora binary.

```sh
E=eval/project_context
development="$E/continuity-workspace-transitions.json"
validation="$E/continuity-read-capture-validation.json"
python3 "$E/continuity_read_capture_agent.py" --manifest "$development" \
  --fixtures "$fixtures" --binary "$binary" --port "$port" --model "$alias" \
  --repo afero --repo cobra --repo fastify --repo itsdangerous --repo log --repo p-limit \
  --out "$scratch/development" > "$scratch/development.tsv"
python3 "$E/continuity_read_capture_agent.py" --manifest "$validation" \
  --fixtures "$fixtures" --binary "$binary" --port "$port" --model "$alias" \
  --out "$scratch/validation" > "$scratch/validation.tsv"
python3 "$E/audit_continuity_read_capture.py" --manifest "$development" \
  --results "$scratch/development.tsv" --run "$scratch/development"
python3 "$E/audit_continuity_read_capture.py" --manifest "$validation" \
  --results "$scratch/validation.tsv" --run "$scratch/validation"
```

The audit checks the session ledger and score rows against the pinned Git
trees and the saved tool traces. It distinguishes delivered locators, native
Reads and final citations. Keep the run folders private. See
[results and limitations](follow-up.md#capture-historical-source-by-its-read-coordinate).

### Scoped ADR status history

Build the existing source as the baseline. On a disposable copy, apply
the [heading experiment](experiment-adr-scoped-history.patch) and build a
candidate. Apply the [complete-line experiment](experiment-adr-scoped-history-exact-line.patch)
on top of that copy to build the second candidate. Use a local public Git
checkout named `agents` at the pinned revision in the
[development manifest](adr-scoped-history-development.json).

```sh
E=eval/project_context
manifest="$E/adr-scoped-history-development.json"
python3 "$E/adr_clause_protocol.py" --scoped-history --binary "$candidate"
python3 "$E/adr_clause_protocol.py" --binary "$candidate" --manifest "$manifest" --fixtures "$fixtures"
python3 "$E/knowledge_agent.py" --baseline-binary "$baseline" --binary "$candidate" \
  --manifest "$manifest" --fixtures "$fixtures" --port "$port" --model "$alias" \
  --equal-budget 32768 --complete-read-lines --out "$scratch/agent" > "$scratch/agent.tsv"
python3 "$E/audit_adr_agent.py" --manifest "$manifest" --runs "$scratch/agent" \
  --metrics "$scratch/agent.tsv" --scoped
```

Run the clause replay on the baseline as well. Run the Agent comparison
separately for each candidate with the [loopback setup](#paired-agent-pilot)
and a new private output directory. See the
[experimental results](follow-up.md#restore-decision-clauses-explicitly-retained-in-status-history).

The repository split additionally supports the
[index coverage diagnosis](follow-up.md#repository-validation-and-the-adr-index-cap).
Build [cap-only](experiment-adr-index-coverage-uncapped.patch) and
[cap-plus-guard](experiment-adr-index-coverage-guard.patch) candidates
separately from the same baseline on disposable copies. Replay with the
public repository validation manifest, using a local clone named
`qianning-agent`. To inspect index build time separately from reply bytes,
profile each binary with a fresh database on every sample.

```sh
manifest="$E/adr-scoped-history-repository-validation.json"
python3 "$E/adr_index_profile.py" --manifest "$manifest" --fixtures "$fixtures" \
  --binary "baseline=$baseline" --binary "uncapped-index=$uncapped" \
  --binary "uncapped-guard=$guard"
```

### ADR index write profile and independent coverage

Use locally pinned checkouts for the [development](adr-scoped-history-repository-validation.json)
and [validation](adr-index-coverage-independent.json) manifests. Build four
binaries in disposable source copies. The existing baseline precedes the
batch FTS write change. The bulk binary uses the batch change. Apply
[expanded intake plus lifecycle guard](experiment-adr-index-coverage-guard.patch)
separately to each source to build the other two arms. Run these commands
from the repo root with absolute paths for the binaries and fixture root.

```sh
E=eval/project_context
for manifest in "$E/adr-scoped-history-repository-validation.json" \
                "$E/adr-index-coverage-independent.json"; do
  python3 "$E/adr_index_profile.py" --rebuild --check-terms --samples 7 \
    --manifest "$manifest" --fixtures "$fixtures" \
    --binary baseline="$baseline" --binary bulk="$bulk" \
    --binary expanded="$expanded" --binary expanded_bulk="$expanded_bulk"
done
python3 "$E/adr_recall.py" --manifest "$E/adr-index-coverage-independent.json" \
  --fixtures "$fixtures" --binary "$expanded_bulk" --compare-formats --diagnose-search
python3 "$E/knowledge_agent.py" --manifest "$E/adr-index-coverage-independent.json" \
  --fixtures "$fixtures" --baseline-binary "$baseline" --binary "$expanded_bulk" \
  --port "$port" --model "$alias" --equal-budget 32768 --complete-read-lines \
  --out "$new_private_run" > "$agent_metrics"
python3 "$E/audit_adr_agent.py" --manifest "$E/adr-index-coverage-independent.json" \
  --metrics "$agent_metrics" --runs "$new_private_run"
```

Run the recall command with each binary. The [profile](adr-index-bulk-profile.tsv)
includes FTS row hashes collected after timing. To reproduce the
[stage breakdown](adr-index-bulk-stage-profile.tsv), apply the
[instrumentation](experiment-adr-index-phases.patch) to the bulk source
with each intake policy and pass `--phase-trace --rebuild --samples 3`
to the profiler with the resulting binaries. Keep Agent event logs private.
See the [results](follow-up.md#batch-full-text-index-writes-and-measure-decision-coverage-separately).

### Decision catalog and one-source rebuild

Use the production build with prepared node writes. Reverse the
[prepared-write patch](experiment-knowledge-prepared-writes.patch)
in a disposable copy to build the reference without statement reuse.
Apply [the catalog patch](experiment-adr-content-catalog.patch) to that
reference to reproduce the Agent candidate. The same patch applied
to the production build reproduces the catalog with prepared writes.
Apply [the uncapped guard patch](experiment-adr-index-coverage-guard.patch)
separately to the reference build to reproduce the uncached expanded arm.

```sh
E=eval/project_context
manifest="$E/adr-catalog-validation.json"
python3 "$E/adr_recall.py" --manifest "$manifest" --fixtures "$fixtures" \
  --binary "$catalog" --compare-formats --diagnose-search
for cases in "$E/adr-scoped-history-repository-validation.json" \
             "$E/adr-index-coverage-independent.json" "$manifest"; do
  python3 "$E/adr_index_profile.py" --rebuild --edit-one --check-terms --samples 5 \
    --manifest "$cases" --fixtures "$fixtures" --binary baseline="$baseline" \
    --binary prepared="$prepared" --binary expanded="$expanded" \
    --binary catalog="$catalog" --binary catalog_prepared="$catalog_prepared"
done
python3 "$E/knowledge_agent.py" --manifest "$manifest" --fixtures "$fixtures" \
  --baseline-binary "$baseline" --binary "$catalog" --port "$port" --model "$alias" \
  --equal-budget 8192 --complete-read-lines --out "$new_private_run" > "$agent_metrics"
python3 "$E/audit_adr_agent.py" --manifest "$manifest" --metrics "$agent_metrics" \
  --runs "$new_private_run" --document-read-spans
```

Run the recall command with both binaries and each recorded manifest.
The [format probe](adr-catalog-format-probe.json) is separate from the
Agent suite. The build profiler appends a comment to one pinned current
source in a disposable checkout, times one rebuild, then restores the
source. Tool traces remain private. See [results and limitations](follow-up.md#catalog-coverage-with-digest-checked-reuse).

### Localized decision metadata and index coverage

Use the pinned [PRTS-MCP and Open Bank OSS snapshots](adr-localized-metadata-validation.json).
The [Agent manifest](adr-localized-metadata-agent.json) uses the same questions
with source coordinates for the separate answer audit. NovaRocks is a
development probe. Rebuild each arm in a disposable worktree. Reverse
[the localized metadata change](experiment-adr-localized-metadata.patch)
for the reference arm. The default build is the retained metadata arm.
Apply [the active status patch](experiment-adr-active-status.patch) for the
initial Agent candidate. For the expanded diagnostic, also apply the earlier
catalog excluding its old ADR parser hunk, then add the combination patch.

```sh
E=eval/project_context
git apply "$E/experiment-adr-active-status.patch"
git apply --exclude=crates/knowledge/src/adr.rs "$E/experiment-adr-content-catalog.patch"
git apply "$E/experiment-adr-active-catalog-combination.patch"
```

The combination preserves the earlier catalog's inline qualification and bumps
its cache parser version. Compare binaries built with the same Cargo features.
Use release binaries and public fixtures with the recorded HEAD and tree.

```sh
E=eval/project_context
python3 "$E/adr_recall.py" --binary "$binary" --fixtures "$fixtures" \
  --manifest "$E/adr-localized-metadata-validation.json" --compare-formats --diagnose-search
python3 "$E/knowledge_agent.py" --binary "$candidate" --baseline-binary "$baseline" \
  --manifest "$E/adr-localized-metadata-agent.json" --fixtures "$fixtures" \
  --equal-budget 8192 --complete-read-lines --port "$port" --model "$alias" \
  --out "$private_runs" > "$metrics"
python3 "$E/audit_adr_agent.py" --manifest "$E/adr-localized-metadata-agent.json" \
  --metrics "$metrics" --runs "$private_runs" --scoped
```

The added audit keeps the original scorer unchanged. It checks that the
native Read returned the labeled status and that the final quote is exactly
one labeled line from the pinned source. The labels are used only by the
audit. Run the recall command on the NovaRocks probe and the three prior
manifests for the offline regression. See [results and limitations](follow-up.md#localized-decision-status-and-index-coverage).

### Exact clause citations with fixed retrieval

Use the retained production binary in both arms and keep the model,
prompt and native tools unchanged. The [new validation manifest](adr-clause-citation-validation.json)
pins Mozilla Add-ons, Testence and TolokaForge. The earlier PRTS-MCP and
Open Bank OSS [manifest](adr-localized-metadata-agent.json) is the development cohort.
The offline replay sweeps citation headroom separately from the local
Agent experiment. The latter uses 1 KiB at the shared 8 KiB cap, leaving a
common 7 KiB for retrieval. The candidate adds only complete lines that
fit the remaining serialized budget.

```sh
E=eval/project_context
manifest="$E/adr-clause-citation-validation.json"
python3 "$E/adr_clause_citation_replay.py" --binary "$binary" --fixtures "$fixtures" \
  --manifest "$manifest" --reserve 0 --reserve 512 --reserve 1024
python3 "$E/knowledge_agent.py" --binary "$binary" --baseline-binary "$binary" \
  --manifest "$manifest" --fixtures "$fixtures" --equal-budget 8192 \
  --clause-citations --citation-reserve 1024 --complete-read-lines \
  --port "$port" --model "$alias" --out "$private_runs" > "$metrics"
python3 "$E/audit_adr_agent.py" --manifest "$manifest" --metrics "$metrics" \
  --runs "$private_runs" --scoped --clause-citations
```

The replay asserts that removing the added citations recovers the same
selection and serialized core. The trace audit checks that equality by
hash and requires the native tool to return both the exact line and the
status before it credits use of an offered citation. For the separate
[revision probe](adr-clause-revision-probe.json), use the same replay
command with Testence available under the fixture root. It checks for
retired text in approved findings alongside document recall. See
[results and limitations](follow-up.md#exact-clause-citations-with-fixed-retrieval).

## Acceptance status and next experiment

| Goal | Status |
|---|---|
| At least 30% fewer response bytes at comparable quality | Compact navigation saves 52.0% of Memora bytes in the 240-query offline replay. At matching selection on the new ADR repository holdout, compact replies save 57.7% of Memora bytes. The scoped handoff pilot reduced actual tool bytes by 43.5% at the cost of all native current-source verification. The [Markdown validation](follow-up.md#verifying-a-changed-source-observation) saved 35.0% of all successor tool bytes with fewer verified answers and more outdated validation claims. The [two-repository navigation replay](follow-up.md#navigation-in-the-two-new-repositories) saved 31.8% of combined Memora and scripted verification bytes at equal Top-3 coverage. End-to-end savings at comparable quality remain unproven. |
| At least 90% Top-3 navigation accuracy | The [repository holdout](follow-up.md#repository-holdout-for-navigation) reached 11/15 at 2 KiB locations. A [fresh matched replay](follow-up.md#rank-each-test-before-choosing-a-passage) reached 12/15 in both arms. The structural development suite reached 12/15 and the 240-query corpus reached 153/240. The two new Go and TypeScript repositories reached 5/6 in both formats. |
| At least 85% project decision recall | The [new repository holdout](follow-up.md#repository-holdout-for-decision-recall) reaches 15/16 sources with compact 8 KiB or untruncated replies. Compact 5 KiB reaches 11/16. This is source recall without inference. |
| At least 90% critical task-state recovery | The 100-timeline paired run scored 905/1,100 in the baseline and 930/1,100 with explicit validation applicability. The source-capture development pilot reached 150/165, with no strict passes or native successor verification. The [stage audit](follow-up.md#which-handoff-stages-lost-information) traces losses after Memora delivered the exact historical notes. The [task-scoped wire](follow-up.md#task-scoped-handoff-fields) reached 99/110 in development, with no native current-source verification. The Markdown validation fell from 143/165 to 137/165 on 15 separate timelines. A suggested Read recovered 9/10 current answers in development, with worse historical recovery. The [exact-move development](follow-up.md#resume-after-a-byte-identical-source-move) trial improved from 77/84 to 82/84 with separate historical coordinates and more bytes. The only independent confirmation is one timeline. The gate remains unverified. |
| End-to-end non-regression | Explicit validation applicability scored 0/100 strictly against 1/100 for the existing brief and stayed out of the default response. The independent ADR Agent replay scored 0/17 strictly in both formats. The compact arm made one unsupported acceptance claim. The [replacement trials](follow-up.md#following-declared-replacements) regressed from 2/10 to 1/10 and 0/10. The [verification windows](follow-up.md#status-and-decision-verification-windows) covered 6/10 labeled scopes, with 0/10 strict passes in either arm and 6.4% more input tokens in the candidate. The [structured replacement Agent trial](follow-up.md#structured-adr-replacement-metadata) scored 0/6 in both arms with 9.3% more tool response bytes in the candidate. The [native Read action](follow-up.md#native-read-arguments-for-project-decisions) trials scored 1/6 → 0/6 in development, 2/6 → 3/6 in new validation and 0/10 → 0/10 on prior validation. The documented body-anchor index trial did not generalize and was reverted. The [document-level fallback](follow-up.md#locate-the-decision-after-document-retrieval) delivered no additional labeled coordinates on its new validation or regression suites and remained in evaluation. No overall non-regression has been demonstrated. |
| Explicitly invalidated knowledge kept out of current facts | Memora delivered none of the three labeled inactive sources on the repository holdout. The [partial supersession trial](follow-up.md#partially-superseded-decisions) found four further leaks. The [numbered clause experiment](follow-up.md#numbered-clauses-in-an-amended-decision) preserved two exact unaffected locators and withheld the invalidated item in one public repository. It did not substantiate better overall Agent quality and was reverted. The [structured replacement fix](follow-up.md#structured-adr-replacement-metadata) removed all four labeled older records from current evidence at 8 and 32 KiB in the Vultron validation cohort. Inline partial supersession remains open. Separately, the [raw-byte comparison](follow-up.md#git-clean-checkouts-with-different-input-bytes) corrected all five false file matches on Git-clean CRLF checkouts. |
| At least five repositories and three languages | Covered by offline navigation, ADR validation, and 100 matched local handoff timelines. Coverage does not establish that the other thresholds passed. |

Two later paired checks leave the gates open.

| Trial | Observed result | Effect on acceptance |
|---|---|---|
| [Navigation in Log4brains and All-Chat](follow-up.md#navigation-in-the-two-new-repositories) | 5/6 Top-3 in both arms. Compact delivery yielded three exact native target reads, 24.9% fewer tool bytes and 121.3% more measured input tokens. Strict passes stayed at 0/6. | Byte reduction and independent verification are encouraging at this size. Accuracy, successful use and comparable-quality efficiency remain unverified. |
| [Test-body ranking](follow-up.md#rank-test-bodies-separately-from-file-and-symbol-matches) | The four-repository validation stayed at 5/8 Top-3. Compact regression fell from 12/15 to 11/15. | The change was reverted. |
| [Navigation Read arguments](follow-up.md#deliver-the-same-navigation-ranges-as-native-read-arguments) | The validation group used 10.7% fewer tool bytes and 5.1% fewer input tokens. Labeled native reads dropped from 4/8 to 3/8 and both groups had zero strict passes. | The projection remains evaluation-only. |
| [Mixed workspace transitions](follow-up.md#workspace-transitions-with-edited-moves-and-divergence) | 13 public timelines, 11 repositories, four languages and 39 independent local sessions. Recovery rose from 126/156 to 130/156. Strict passes rose from 4/13 to 5/13, with no passes on edited moves. Bytes fell 10.0%. The synthetic archive case shows a wrong current locator. | Below the recovery and byte targets. The algorithm remains evaluation-only. |
| [Capture by native Read coordinate](follow-up.md#capture-historical-source-by-its-read-coordinate) | 15 fresh validation timelines in five repositories and four languages. Accurate sealing improved from 12/15 to 15/15. Neither arm used a native tool after resume. Strict passes remained 0/15. Bytes grew 4.1%. | Evidence capture improved on same-path edits. Critical recovery reached 149/180 and no end-to-end benefit was established. The adapter remains evaluation-only. |
| [Scoped ADR status history](follow-up.md#restore-decision-clauses-explicitly-retained-in-status-history) | Three of three retained clauses recovered at each cap in one public development repository. The invalidated clause stayed out. The complete-line Agent run used 25.6% fewer tool bytes and scored 0/4 strictly in both arms. | Retrieval improved in development. Independent public confirmation and comparable-quality efficiency remain unverified. Both prototypes were removed from the default implementation. |
| [ADR index coverage](follow-up.md#repository-validation-and-the-adr-index-cap) | Removing the 100-record fallback cap restored two missing accepted sources in a separate public repository. It also introduced one old source at each tested cap. The combined lifecycle diagnostic removed that source and retained all four targets. Both Agent arms scored 0/4. | Coverage and lifecycle need joint validation. Uncapped builds took roughly three times as long in this project. No default behavior changed. |
| [Batch FTS writes and independent ADR coverage](follow-up.md#batch-full-text-index-writes-and-measure-decision-coverage-separately) | Batch writes cut the index-only cold build by 9–15% across three repositories and preserved FTS contents. Expanded intake raised independent source recall from 9/11 to 10/11. Both Agent arms scored 0/12 strictly. | Kept the storage improvement. Expanded intake is still experimental. Agent quality and context efficiency remain unverified. |
| [Digest-checked decision catalog](follow-up.md#catalog-coverage-with-digest-checked-reuse) | Recovered five omitted ObjectStack decisions and preserved all five OpenPickleball hits. The separate Chinese-format NovaRocks probe remained at 0/4. Both local arms passed 1/13 strictly, while total tool response bytes grew 22.8%. | Kept prepared writes only. The catalog remains optional through an evaluation patch. Neither cross-format recall nor comparable-quality efficiency is established. |
| [Localized decision metadata](follow-up.md#localized-decision-status-and-index-coverage) | Retained parser delivered 5/7 current sources, up from 1/7. The expanded diagnostic reached 7/7 and delivered three labeled clauses to native reads, up from one. All four Agent arms scored 0/10 strictly. | Kept localized parsing and separate decision and delivery statuses. Kept catalog expansion and broader status recognition in evaluation. Comparable-quality efficiency is still open. |
| [Exact citations with fixed retrieval](follow-up.md#exact-clause-citations-with-fixed-retrieval) | Same core in all 24 pairs. In independent validation, stronger source verification fell from 1/14 to 0/14 while tool bytes stayed flat. Development had one new unsupported acceptance claim. A separate probe exposes a retired claim co-located with an unaffected requirement. | Exact quotations remain evaluation-only. Comparable-quality savings and partial replacement safety remain open. |

Freeze the next suites by public repository, task family and timeline before scoring. Use intact repository snapshots for symbol ambiguity, callers, tests and rename tasks. Record approval, supersession and source snapshots separately for decision scoring. Run a preceding and successor Agent session for both arms of continuity tasks. Keep built-in code tools available on both arms and keep tool catalogs, permissions, model and successor prompt identical. Vary only the information supplied by Memora. Report source and task success independently from bytes, measured tokens, cost, and elapsed time. The [earlier 100 pairs](../session_pairs/README.md) are single-session synthetic location tasks and cannot stand in for this evaluation.
