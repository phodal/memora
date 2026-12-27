# Follow-up on navigation, architecture decisions, and handoff

## Code navigation

The JavaScript and TypeScript adapter indexes direct test registrations bound to `tap` or `node:test`. It follows the verified callback parameter into subtests and leaves indirect registrations and uncertain receivers unresolved. The JSON5 target and two [independent Minipass targets](navigation-script-adapter-cases.json) moved from 0/3 to 3/3 in test-symbol coverage. One Minipass test moved from absent to second in direct lexical search and ninth in the location reply.

Top-3 stayed at 10/15 on the [five-repository structure suite](navigation-structural-script-adapter.tsv), including 1/5 for test mapping. Minipass remained at 1/3 overall and 0/2 for test mapping. All 240 full and compact ranks and both aggregate byte counts were unchanged on the [unrelated navigation replay](navigation-native-2k-script-adapter.tsv). The adapter is retained for symbol identity. The navigation targets remain unmet.

```sh
python3 eval/project_context/navigation_structural.py --diagnose-tests
python3 eval/project_context/navigation_structural.py --diagnose-tests \
  --manifest eval/project_context/navigation-script-adapter-cases.json
```

See the Minipass [before](navigation-script-adapter-before.tsv) and [after](navigation-script-adapter-after.tsv) rows. The baseline binary is the worktree immediately before the adapter.

### Test-body retrieval

Several independently labeled test bodies were indexed without a resolved edge to the relevant implementation. An explicit test lookup now searches within parsed test symbols before applying the passage limit. The planner checks the current file digest, drops overlapping parent suites when a matching subtest is more specific, and uses the same candidates for both line selection and byte packing. It does not claim that a lexical match proves a call edge. Descriptions starting with a bare English “test” verb stay on the ordinary navigation path.

| Suite at the 2 KiB location budget | Before | After |
|---|---:|---:|
| Five-repository structural suite | 10/15 | 12/15 |
| Librosa, Raft and Badger validation | 2/6 | 4/6 |
| Minipass | 1/3 | 2/3 |

See the structural [baseline](navigation-test-passage-baseline-development.tsv) and [candidate](navigation-test-passage-development.tsv), the independent [baseline](navigation-test-passage-baseline-validation.tsv) and [candidate](navigation-test-passage-validation.tsv), and the [Minipass candidate](navigation-test-passage-script.tsv). The intermediate variant lost one Top-1 result on the unrelated corpus when descriptions of predicates triggered test-only ranking. The final variant preserved all 240 full ranks, location ranks, and per-case response sizes against the [previous corpus run](navigation-native-2k-script-adapter.tsv). See the [final replay](navigation-test-passage-corpus.tsv).

Two local agent trials compared binaries at the same compact budget on 11 tasks each. Each trial used 22 fresh sessions. The first left source-verification instructions unchanged. The second also told both arms which native Read arguments to use for the ranked ranges. A pass required the labeled source line and an exact quote in a native Read response. Both trials scored 0/11 in both arms. One guided candidate session ended without a valid answer. All-tool bytes were 27,675 versus 24,837 in the first trial and 35,005 versus 31,177 in the second. Fewer bytes at zero strict passes do not establish useful efficiency.

The individual [development](navigation-test-passage-agent-development.tsv) and [validation](navigation-test-passage-agent-validation.tsv) rows are available along with the guided [development](navigation-test-passage-guided-development.tsv) and [validation](navigation-test-passage-guided-validation.tsv) rows. These agent trials used the intermediate passage-packing candidate. The final routing guard was verified offline.

An additional grammar change kept nested temporal clauses within an explicit test request. It advanced the known Minipass concat case from ninth to first. The four [new Cobra and attrs tasks](navigation-relative-clause-validation.json) stayed at 4/4 Top-3, and an attrs result fell from first to second. The change was removed because its only ranking gain was on the known miss. See the independent [baseline](navigation-relative-clause-baseline.tsv), [rejected change](navigation-relative-clause-rejected.tsv), and [Minipass comparison](navigation-relative-clause-script-rejected.tsv).

### Repository holdout for navigation

The new [frozen manifest](navigation-repository-holdout.json) covers Werkzeug,
Afero, Fastify, ripgrep, and p-limit across Python, Go, JavaScript, and Rust.
Each repository contributes a call site, an implementation, and a test mapping
task. The questions and exact source anchors were fixed before running either format.

| Measure | Full 4 KiB | Locations 2 KiB |
| --- | ---: | ---: |
| Call sites in Top-3 | 3/5 | 4/5 |
| Implementations in Top-3 | 3/5 | 4/5 |
| Tests in Top-3 | 3/5 | 3/5 |
| All targets in Top-3 | 9/15 | 11/15 |
| Memora task response bytes | 60,406 | 29,181 |
| Follow-up verification bytes | 25,437 | 32,519 |

Memora replies were 51.7% smaller. Including the scripted verification reads,
which expanded up to three returned handles per task, the reduction was 28.1%.
This remains a source-location replay. It does not validate graph edges or agent
answers. All five target tests had indexed symbols. The two misses were absent
from the first 32 direct lexical results. The next ranking experiment should
separate test candidate generation from selection among tests of the same behavior.

```sh
python3 eval/project_context/navigation_structural.py --diagnose-tests \
  --manifest eval/project_context/navigation-repository-holdout.json
```

See the [per-query results](navigation-repository-holdout.tsv).

### Call relations and disjoint test passages

The optional `--trace` output records the planner stage and definition rank
separately from the rank of the serialized evidence. The replay checks the
selected stage against handle-bearing ranges. Planner logs go to stderr and
are excluded from byte totals. On the repository holdout, the Werkzeug test
missed in range ordering and did not enter the planner's test definitions.
The Fastify test reached the range order and missed the budget.

Two test ranking experiments used call edges to uniquely resolved production
symbols. One put candidates with corroborated calls first. The other
alternated lexical and call candidates. A separate packing experiment kept
the test's declaration line beside a later matching passage without including
the intervening source.

| Candidate | Frozen 12 tests, full | Frozen 12 tests, locations | Separate 6 tests, full | Separate 6 tests, locations |
| --- | ---: | ---: | ---: | ---: |
| Existing ranking and packing | 8/12 | 8/12 | 1/6 | 1/6 |
| Call candidates first | 8/12 | 8/12 | — | — |
| Alternate lexical and call candidates | 9/12 | 9/12 | 0/6 | 1/6 |
| Keep the declaration with a later passage | 8/12 | 8/12 | 1/6 | 1/6 |

The first ranking variant recovered a memchr test and displaced a first-place
p-map test. Alternating recovered both on the 12-test suite. It left the
five-repository unrelated suite and the 240-query replay unchanged, but lost
the only full-format Top-3 match on the separate six-test suite. The packing
variant moved a previously absent p-map declaration to sixth in the location
reply. It added no Top-3 hit on either test suite and kept the unrelated suite
at 9/15 full and 11/15 locations. None of the variants is in production.

Reproduce with `navigation_structural.py --trace --diagnose-tests` at the
default 4 KiB full and 2 KiB location caps on the
[12-test manifest](navigation-test-anchor-holdout.json),
[6-test manifest](navigation-test-anchor-confirmation.json), and
[unrelated manifest](navigation-repository-holdout.json). Pass `--fixtures` to
reuse pinned public checkouts and `--binary` to select a separately built
baseline or experiment. See the [baseline](navigation-test-anchor-baseline.tsv),
[call-first results](navigation-test-anchor-priority.tsv),
[alternating results](navigation-test-anchor-balanced.tsv), and
[baseline confirmation](navigation-test-anchor-confirm-baseline.tsv) versus
[alternating confirmation](navigation-test-anchor-confirm-balanced.tsv).
For the packing change, see its
[12-test](navigation-test-declaration-anchor.tsv),
[confirmation](navigation-test-declaration-confirm.tsv), and
[unrelated](navigation-test-declaration-unrelated.tsv) results. The patches
for [call-first](experiment-test-anchor-priority.patch),
[alternating](experiment-test-anchor-balanced.patch), and
[disjoint passages](experiment-test-declaration-opening.patch) are preserved.

### Rank each test before choosing a passage

The existing lexical candidate limit counts passages before it deduplicates
test symbols. One test can use several entries, and a test's setup and
assertion can appear in different passages. This trial ranked whole test
symbols with the existing lexical field weights and then picked each test's
best matching passage with the existing passage ranking. It applied an
explicit file scope before the test limit and kept the ordinary planner for
non-test requests. No labels or public repository names entered the ranking.

| Source ranges in Top-3 | Baseline full | Candidate full | Baseline locations | Candidate locations |
| --- | ---: | ---: | ---: | ---: |
| Five-repository replay, all tasks | 10/15 | 10/15 | 12/15 | 12/15 |
| Five-repository replay, test tasks | 3/5 | 3/5 | 3/5 | 3/5 |
| Librosa, Raft and Badger test tasks | 4/6 | 4/6 | 4/6 | 4/6 |

Every serialized target rank stayed the same. The Fastify target test
entered the planner's test candidates at rank 22 and still fell outside the
reply budget. On the five-repository suite, location replies plus scripted
verification used 64,077 bytes in the baseline and 64,220 in the candidate.
Both arms were rebuilt and rerun from the current checkout. Their results
are a new matched comparison, separate from the earlier archived baseline.
The experiment was removed from production because it added no Top-3 hits
and did not improve the combined byte count.

See the [five-repository baseline](navigation-test-whole-symbol-baseline-repositories.tsv)
and [candidate](navigation-test-whole-symbol-candidate-repositories.tsv),
plus the [second test-suite baseline](navigation-test-whole-symbol-baseline-passage.tsv)
and [candidate](navigation-test-whole-symbol-candidate-passage.tsv). Apply
[the experiment patch](experiment-test-whole-symbol.patch) to a disposable
copy of the source, build the baseline and candidate separately, and run
`navigation_structural.py --diagnose-tests --trace --binary` with
`navigation-repository-holdout.json` and `navigation-test-passage-validation.json`.
Use the default 4 KiB full and 2 KiB location budgets on both binaries.

### Rank test bodies separately from file and symbol matches

The current test passage scorer boosts symbol and path tokens together with
body text. Related tests commonly share a file or suite name, so a lexical
hit there may outrank an assertion or input that matches more directly. This
trial ran a second FTS search restricted to the existing body column and
combined the two ranked lists by test identity using the existing reciprocal
rank schedule. The established passage was kept when both lists found the
same test. The experiment kept current-source verification, visibility and
wire budgets unchanged. It used no repository or question exceptions.

| Suite | Full reply Top-3, control → candidate | Location reply Top-3, control → candidate |
| --- | ---: | ---: |
| Librosa, Raft and Badger development | 4/6 → 4/6 | 4/6 → 4/6 |
| Click, Chi, Kleur and Log validation | 5/8 → 5/8 | 5/8 → 5/8 |
| Regression suite, all five repositories | 10/15 → 9/15 | 12/15 → 11/15 |
| Regression suite, test mapping only | 3/5 → 2/5 | 3/5 → 2/5 |

The independent validation questions and source anchors were fixed before
either arm was scored. They cover Python, Go, JavaScript and Rust. All eight
targets had indexed test symbols. Serialized ranks were unchanged in every
validation pair. One Click target reached the wire below Top-3. Both Chi
targets reached the planned test definitions and missed the budget.
At the 2 KiB location budget,
combined Memora and scripted verification bytes were 30,865 versus 30,803.
The new list brought a Fastify test into the plan at rank 30 and it still
missed the budget. A different ripgrep test moved from second to fourth in
both formats. Those results rule out promoting this rank fusion. A paired
model test of changed ranks would not resolve the known offline regression.
The restored build reproduced all six ripgrep rows, including ranks, reply
bytes and scripted verification bytes. Only elapsed time varied.

Build the baseline, apply the [experiment patch](experiment-test-body-rank-fusion.patch)
and build the candidate. Run `navigation_structural.py --trace --diagnose-tests`
with `--manifest` pointing to the
[development](navigation-test-passage-validation.json),
[validation](navigation-test-body-ranking-validation.json), or
[regression](navigation-repository-holdout.json) manifest. Pass each binary
with `--binary` and reuse the corresponding pinned local checkouts with
`--fixtures`. The identical default budgets are 4 KiB and 2 KiB.
Per-query rows are retained for
[development control](navigation-test-body-ranking-baseline-development.tsv) and
[candidate](navigation-test-body-ranking-candidate-development.tsv),
[validation control](navigation-test-body-ranking-baseline-validation.tsv) and
[candidate](navigation-test-body-ranking-candidate-validation.tsv), and
[regression control](navigation-test-body-ranking-baseline-regression.tsv) and
[candidate](navigation-test-body-ranking-candidate-regression.tsv).

### Deliver the same navigation ranges as native Read arguments

This experiment holds candidate selection and priority fixed. Both arms use
the same 2 KiB locations-only Memora result and the same task prompt. A
post-selection projection presents the same inclusive interval as a nested
native Read argument object with path, start and count. It retains the
workspace, revision, untrusted marker, evidence category and handle. Ranges
too wide for a single native Read keep the original representation. Both arms
use the same 4 KiB maximum for the projected tool response. The projection
includes no source text, hidden label, or change to the native tools.

The Log4brains and All-Chat questions are development. The Click, Chi,
Kleur and Log questions are repository-independent validation for this
projection. The 14 pairs used 28 fresh Qwen3-4B loopback sessions and the same
pinned checkout within each pair. Tool bytes and token usage refer to
model-facing traffic. Wall seconds exclude the shared Memora query, which
ran before either arm.

| Measure | Development intervals → Read arguments | Validation intervals → Read arguments |
| --- | ---: | ---: |
| Labeled source in Top-3 | 5/6 → 5/6 | 5/8 → 5/8 |
| Native Read included the labeled line | 3/6 → 3/6 | 4/8 → 3/8 |
| Final path and integer line matched the label | 0/6 → 1/6 | 1/8 → 2/8 |
| Final quote matched any native Read | 2/6 → 2/6 | 1/8 → 2/8 |
| Strict passes | 0/6 → 1/6 | 0/8 → 0/8 |
| Memora reply bytes | 11,629 → 12,279 | 15,380 → 16,509 |
| All tool bytes | 17,800 → 14,954 | 21,657 → 19,330 |
| Model-reported input tokens | 33,965 → 31,483 | 49,230 → 46,713 |
| Model-reported output tokens | 977 → 844 | 982 → 1,045 |
| Model turns | 25 → 24 | 34 → 33 |
| Model-session wall seconds | 17.23 → 14.48 | 19.44 → 19.48 |

The one development improvement did not repeat on validation. The
independent model group used 10.7% fewer tool bytes and 5.1% fewer input
tokens, with one fewer target line verified. A few answers combined multiple
source lines in a purported exact quote, including cases where the target
line was present in a native tool response. The success definition is
unchanged. The native argument projection stays in evaluation.

The [development](navigation-read-windows-development.tsv) and
[validation](navigation-read-windows-validation.tsv) results contain only
aggregate session fields. Reproduce against the corresponding pinned
[development manifest](navigation-adr-repositories-validation.json) and
[validation manifest](navigation-test-body-ranking-validation.json) with the
[loopback model setup](README.md#published-git-history-at-100-timelines).

```sh
python3 eval/project_context/navigation_agent.py --binary "$binary" \
  --fixtures "$fixtures" --manifest "$manifest" --compare-read-windows \
  --port "$port" --model "$model" --out "$run"
```

## Project knowledge

The [frozen ADR tasks](adr-recall-cases.json) ask ten questions about actual public project decisions across Python, C#, and TypeScript. Both arms build knowledge locally with code indexing disabled, then use `knowledge.recall` with the memory-only tool catalog, an 8 KiB cap, and no explicit path or symbol hints. A hit means a returned finding cites the expected ADR file. The score measures source recall.

| Measure | Before | After |
|---|---:|---:|
| Expected ADRs indexed | 2/10 | 10/10 |
| Expected ADRs cited in a finding | 2/10 | 6/10 |
| Labeled inactive ADRs delivered | 0/3 | 0/3 |
| Additional source files cited across questions | 23 | 27 |
| MCP response bytes | 71,588 | 73,954 |

An alphabetical, shared document allowance had excluded eight relevant ADR files. A separate, smaller allowance now admits one compact record per accepted Markdown ADR missed by the normal document pass. The normal document allowance is unchanged. Four expected decisions still missed source recall despite indexing. Additional files were outside the labels and can include supporting context.

At fixed selection, duplicate domain findings and identical evidence fields account for 29,943 of the 73,954 bytes in the new replies (40.5%). The `duplicate_bytes` column measures an offline JSON projection. This suggests a bounded response format with shared references. It does not measure a production byte saving, token saving, or agent quality.

The lifecycle fix checks live Markdown ADRs during task delivery. A regression proves that an ADR changed to superseded is withheld before reindexing, including from a previously sealed handoff. The same handoff's task section remains readable, and archival inspection remains available. The before/after recall set cannot measure a drop in inactive delivery because its baseline had already missed all three labeled inactive records.

```sh
python3 eval/project_context/adr_recall.py --binary target/debug/memora
python3 eval/project_context/adr_recall.py --binary target/debug/memora \
  --manifest eval/project_context/adr-recall-holdout.json
```

See [before](adr-recall-before.tsv) and [after](adr-recall-after.tsv). On the separate holdout, both versions cited 2/2 expected OSMates decisions. Response bytes for those two questions rose from 14,160 to 15,247. HATOS exposed an independent build failure in the baseline when an ADR ended with an empty section. The fix skips the empty duplicate decision, after which the two proposed HATOS decisions were withheld. HATOS has no baseline recall or byte comparison because its baseline build failed. See the holdout [before](adr-recall-holdout-before.tsv) and [after](adr-recall-holdout-after.tsv).

### Response format

`knowledge.recall` now accepts `compact: true`. The response omits the derived domain view and the exact evidence duplicates. It retains reviewed claim evidence and independent excerpts. Markdown references with known locations expose a relative path and line number. Existing callers keep the full response by default.

| Suite | Full 8 KiB | Compact 5 KiB | Reduction | Correct decision sources in both |
|---|---:|---:|---:|---:|
| Five development repositories | 73,954 B | 46,446 B | 37.2% | 6/10 |
| Two validation repositories | 31,143 B | 18,819 B | 39.6% | 2/2 |

Both arms withheld all five labeled inactive decisions. On development, at 8 KiB the compact format held 112 findings versus 54 in full with identical expected-source recall. At 32 KiB both formats reached 7/10. Raw retrieval placed three misses at ranks 12, 41, and beyond 50, and a fourth also fell beyond 50. Wider responses leave upstream misses unresolved. See the [development](adr-recall-formats.tsv) and [validation](adr-recall-formats-validation.tsv) rows.

The [local agent trial](knowledge-agent-locations.tsv) ran 14 pairs of fresh sessions. The model and built-in tool list were identical within each pair. The two budgets are part of the tested configurations. A strict pass requires a labeled path, the expected lifecycle status, and an exact quote present in a built-in Read response. This is a source-grounding proxy with no semantic grade of the quote's applicability.

| Agent measure | Full 8 KiB | Compact 5 KiB |
|---|---:|---:|
| Strict passes | 0/14 | 2/14 |
| Labeled path in answer | 1/14 | 9/14 |
| Built-in Read calls returning text | 0 | 9 |
| Inactive decision reported as accepted | 1/14 | 1/14 |
| Knowledge reply bytes | 105,381 | 65,549 |
| All tool response bytes | 108,051 | 128,262 |
| Model-reported input tokens | 110,247 | 106,270 |
| Model turns | 53 | 56 |
| Summed wall time | 108.6 s | 83.4 s |

Model input tokens fell 3.6%. All tool response bytes rose 18.7% as source verification increased. The timings include MCP calls and concurrent local build activity and are descriptive. This loopback trial did not use paid inference. Both arms labeled one proposed ADR accepted in their final answer even though Memora omitted it from the current recall results. This is a safety failure in the evaluated agent workflow. The [earlier trial with opaque references](knowledge-agent-opaque.tsv) scored 0/14 in both arms. Its traces included attempts to use a `doc:` reference as a filename. The current trial tests the new projection against full replies with the original references. It cannot isolate the effect of the locator change from the rest of the projection.

```sh
python3 eval/project_context/adr_recall.py --fixtures "$adr_fixtures" \
  --compare-formats --diagnose-search
python3 eval/project_context/adr_recall.py --fixtures "$adr_fixtures" \
  --compare-formats --diagnose-search --manifest eval/project_context/adr-recall-holdout.json
python3 eval/project_context/knowledge_agent.py --fixtures "$adr_fixtures" \
  --manifest eval/project_context/adr-recall-cases.json \
  --manifest eval/project_context/adr-recall-holdout.json \
  --port "$port" --model "$alias" --out "$new_output"
```

Fixture directories must contain clean checkouts named in the manifests. The offline evaluator can fetch the pinned public commits when `--fixtures` is omitted. The agent evaluator uses the same [loopback model setup](README.md#paired-agent-pilot) as the handoff trial and contacts only localhost for inference.

### Document diversity experiment

Several sections of the same file could occupy most of the domain candidate budget. A [trial](experiment-document-diversity.patch) took the best section from each matching file before allowing the second from any file. It left the positions of non-document sources unchanged. At 5 KiB, development stayed at 6/10 while returned files outside the expected labels increased from 27 to 49. At 8 KiB compact recall moved from 6/10 to 7/10 and additional files increased from 39 to 78. At 32 KiB it moved from 7/10 to 8/10. Validation retained the two positives and withheld the two negatives, but the number of additional files also rose. Files outside the labels may be useful, so these counts are a measure of breadth. The change was removed because it offered no recall gain at the target budget and returned many more candidates. See the [development](adr-recall-diversity-rejected.tsv) and [validation](adr-recall-diversity-validation-rejected.tsv) rows.

### Retrieval by the problem statement

The small ADR records created after the normal document allowance had been reached indexed their titles and decision text. When an ADR had both a decision and a problem statement, the latter was dropped. That made it difficult to find a decision by describing the problem it addressed. The index now keeps a bounded portion of the problem statement for matching. The delivered statement, evidence, source location and review state are unchanged. Existing indexes need a knowledge rebuild to pick up these terms.

In the [development comparison](adr-recall-problem-context.tsv), compact 5 KiB recall rose from 6/10 to 8/10. The expected source for one missed query entered the raw top 50 at rank 14. At 8 KiB compact recall reached 9/10. At 5 KiB the two positive [validation queries](adr-recall-problem-context-validation.tsv) still hit, and both proposed records remained withheld. A separate [layout check](adr-recall-layout-validation.json) on Backstage, Actions Runner and Semantic Kernel stayed at 1/7 in [baseline](adr-recall-layout-baseline.tsv) and [candidate](adr-recall-layout-problem-context.tsv). Five of seven expected decision files had no indexed nodes in either arm.

The [matched-budget Agent trial](knowledge-agent-problem-context.tsv) kept the 5 KiB compact wire format in both arms and rebuilt knowledge separately for each binary. It scored 1/14 strictly in both arms, with eight labeled paths in each. The candidate had two more built-in reads with responses, 5.0% more total tool bytes, and 5.2% more model-reported input tokens. Both arms asserted one inactive decision as accepted. The trial confirmed an offline retrieval gain on the development suite. It did not establish an Agent quality or efficiency gain.

```sh
python3 eval/project_context/knowledge_agent.py --binary target/debug/memora \
  --baseline-binary "$compact_baseline" --fixtures "$adr_fixtures" \
  --manifest eval/project_context/adr-recall-cases.json \
  --manifest eval/project_context/adr-recall-holdout.json \
  --port "$port" --model "$alias" --out "$new_output"
```

### Decision record layouts

The layout suite uses real decisions from three additional public repositories. It was scored against the prior retrieval variants before changing the parser. Five target files were missing from the index. Some decisions used a scalar title in Markdown frontmatter. Others declared their lifecycle and decision sections in a path with no ADR naming convention. The new fallback recognizes these forms. It also recognizes explicit inactive admonition labels and checks live Markdown against the indexed digest before task delivery. The archival query still supports candidate and historical inspection.

| Layout suite measure | Before | After |
|---|---:|---:|
| Expected files indexed | 2/7 | 7/7 |
| Expected decision sources, compact 5 KiB | 1/7 | 5/7 |
| Expected decision sources, compact 8 KiB | 2/7 | 6/7 |
| Inactive sources delivered, compact 5 KiB | 0/2 | 0/2 |

The same budget pairs on the new binary preserved 5/7 hits at 33,499 B in compact replies and 52,895 B in full replies, a 36.7% reduction. Development stayed at 8/10 and OSMates/HATOS validation stayed at 2/2 positives at compact 5 KiB, with zero labeled inactive sources across the three sets. The layout suite is now validation data because its findings guided the parser change. A new blind suite is still needed. See the [layout](adr-recall-layout-metadata.tsv), [development](adr-recall-layout-metadata-dev.tsv) and [prior validation](adr-recall-layout-metadata-validation.tsv) rows.

The [matched-budget Agent trial](knowledge-agent-layout.tsv) scored 0/7 strictly in both arms. Labeled paths increased from 1/7 to 3/7, while neither arm supplied a verified quote. Total tool bytes rose from 48,937 to 52,324 despite model-reported input tokens falling from 50,494 to 49,050. These results leave end-to-end quality and context efficiency unproven.

```sh
python3 eval/project_context/adr_recall.py --binary target/debug/memora \
  --manifest eval/project_context/adr-recall-layout-validation.json \
  --compare-formats --diagnose-search
```

### Appended decision status

A published decision can keep the original acceptance and append a later invalidation in the same Markdown status section. The previous reader stopped at the first entry. It could deliver a superseded decision as current immediately after a fresh index build. The reader now checks the remainder of the status section for explicit invalidations. A statement that the current decision supersedes another one does not invalidate the current decision.

| Compact reply on the three Jig cases | Before | After |
|---|---:|---:|
| Current decision sources | 3/3 | 3/3 |
| Inactive sources delivered at 5 KiB | 1/3 | 0/3 |
| Inactive sources delivered at 8 KiB | 2/3 | 0/3 |

See the [pinned public cases](adr-status-history-cases.json), the [baseline](adr-status-history-before.tsv), and the [candidate](adr-status-history-after.tsv). Across the [development](adr-status-history-regression-dev.tsv), [holdout](adr-status-history-regression-holdout.tsv) and [layout](adr-status-history-regression-layout.tsv) replays, every existing expected-source and labeled-inactive count stayed the same at each budget. This fixes one verified invalidation mechanism. It provides no general guarantee about unrecognized status formats or unsupported status claims in an agent's final answer.

### Partially superseded decisions

Architecture decision records can leave their acceptance in place while
explicitly replacing some clauses in the same status field. Keyturn records
scoped replacements this way. OpenCCU-Loom uses an explicit partial
supersession note. The baseline returned both forms as current. An
[experimental change](experiment-adr-partial-supersession.patch) marked
these records for review during indexing and checked the live declaration
even when opening an earlier index. A replacement record that declares it
replaces parts of another ADR kept its own acceptance.

| Compact replies at 32 KiB | Replacements cited before / after | Partially superseded sources returned before / after |
| --- | ---: | ---: |
| Keyturn development | 2/3 → 2/3 | 3/3 → 0/3 |
| OpenCCU-Loom confirmation | 0/1 → 0/1 | 1/1 → 0/1 |
| Prior five-repository ADR holdout | 15/16 → 15/16 | 0/3 → 0/3 labeled inactive sources |

The four new cases ask about the replaced scope. The experiment withholds the
entire amended document from current recall because the index cannot tell
which claims remain applicable. It can hide unchanged clauses. Indexed
sections remain available in candidate inspection. Two relevant replacements
were indexed and fell outside the delivered findings in both arms.

Two paired local trials each used eight fresh sessions and the same 32 KiB
cap. Both left the host's verification tools and the question unchanged. The
second trial removed statements from Markdown decision findings after
selection and preserved their names and locators. This was a projection in
the evaluation adapter.

| Paired trial | Strict passes, baseline / candidate | Labeled path in answer, baseline / candidate | All tool bytes, baseline / candidate |
| --- | ---: | ---: | ---: |
| Withhold partially superseded records | 2/4 → 0/4 | 2/4 → 2/4 | 57,873 → 54,401 |
| Withhold records and show decision locators | 2/4 → 0/4 | 2/4 → 2/4 | 62,228 → 47,746 |

The first candidate gave the correct current path and cited decision text
in both previously passing cases. It did not perform a native Read in either
case. The second candidate made one native Read across four questions, and
none of its final quotes passed the grounding check. Neither trial arm
asserted a labeled amended record as accepted. The lower byte counts
accompanied worse strict task success and do not demonstrate useful
efficiency. The default implementation was restored. The known partial
supersession case remains a gap.

See the [first trial](adr-partial-supersession-agent.tsv) and the
[locator trial](adr-partial-supersession-locators-agent.tsv). Reproduce them
with `knowledge_agent.py --baseline-binary "$baseline" --binary "$candidate"
--equal-budget 32768` and the two public manifests. Add
`--decision-locators` for the second experiment. The next retrieval test
should follow a declared replacement and return its independently verifiable
decision and status. Check the link against the current workspace and leave
unresolved partial scopes out of any current claim.

Use `adr_recall.py --compare-formats --diagnose-search` with the
[development](adr-partial-supersession-development.json) and
[confirmation](adr-partial-supersession-confirmation.json) manifests.
See the per-query development
[before](adr-partial-supersession-development-before.tsv) and
[after](adr-partial-supersession-development-after.tsv), confirmation
[before](adr-partial-supersession-confirmation-before.tsv) and
[after](adr-partial-supersession-confirmation-after.tsv), and regression
replays for the [repository holdout](adr-partial-supersession-repository-regression.tsv)
and [explicit status history](adr-partial-supersession-status-regression.tsv).
The experiment patch includes a stdio regression that verifies exclusion
before and after rebuilding plus candidate inspection after rebuild.

### Following declared replacements

The first variant followed explicit links from previously indexed decisions.
Most superseded records in this cohort fell beyond the general Markdown
section allowance, so this variant found no additional labeled current source.
A second variant used a separate, bounded allowance for historical records
that declare a resolvable replacement. Historical records stayed ineligible
for current delivery. The current document and the earlier lifecycle
declaration had to match their indexed bytes. The response included the
current decision and its acceptance locators and a separate pointer to the
earlier lifecycle line. It omitted the earlier decision statement.

The baseline and both variants used the same workspace and query. The
[development and confirmation suites](adr-partial-supersession-development.json)
include four Keyturn and OpenCCU-Loom cases. The
[new validation suite](adr-replacement-repository-validation.json) freezes
six cases from Myriarch, OpenFoundry and Agents. Unrelated controls use the
existing five-repository holdout.

| Offline measure | Baseline | Existing index only | Replacement first | Replacement in spare space |
| --- | ---: | ---: | ---: | ---: |
| Current sources, four earlier cases at compact 32 KiB | 2/4 | 2/4 | 4/4 | 4/4 |
| Current sources, six new cases at compact 32 KiB | 5/6 | 5/6 | 5/6 | 5/6 |
| Labeled stale sources delivered across the ten cases at compact 32 KiB | 6 | 0 | 0 | 0 |
| Current sources, unrelated compact 5 KiB | 11/16 | 12/16 | 10/16 | 12/16 |
| Current sources, unrelated compact 32 KiB | 15/16 | 15/16 | 15/16 | 15/16 |

The two recovered decisions were indexed but ranked too low to enter the
normal shortlist. The earlier declarations supplied a route. The new suite's
remaining miss contains a placeholder for an authorization header that matched
the existing sensitivity filter and prevented indexing. The trial kept that
filter in place. The first ordering gave unrelated replacement routes space
ahead of ordinary decisions. In two controls the raw rank stayed the same,
yet the expected source disappeared when the response was packed at 5 KiB.
Appending routes only after packing the untruncated direct results avoided
that loss. It also lost both recovered sources at 8 KiB.

The [priority trial](adr-replacement-agent-front.tsv) and the
[spare-space trial](adr-replacement-agent-append.tsv) each ran 20 distinct,
fresh sessions across the same ten public questions using the existing
Qwen3-4B loopback model and native tools. Each candidate has its own matched
baseline run. Neither used a paid endpoint.

| Agent measure at compact 32 KiB | Priority baseline | Replacement first | Spare-space baseline | Replacement in spare space |
| --- | ---: | ---: | ---: | ---: |
| Labeled source present in Memora reply | 7/10 | 9/10 | 7/10 | 9/10 |
| Labeled path in final answer | 5/10 | 7/10 | 5/10 | 5/10 |
| Native Read returned the labeled source | 4/10 | 5/10 | 4/10 | 3/10 |
| Strict passes under the existing scorer | 2/10 | 1/10 | 2/10 | 0/10 |
| Quote matches a complete native source line | 1/10 | 0/10 | 1/10 | 0/10 |
| Labeled inactive decision asserted accepted | 0/10 | 0/10 | 1/10 | 0/10 |
| All tool response bytes | 174,370 | 174,379 | 173,712 | 163,429 |
| Model-reported input tokens | 139,294 | 140,954 | 140,422 | 131,396 |

The source audit compares the answer against the full line in the pinned
worktree as well as the successful Read response. The existing tool adapter
clips each line at 400 characters. The existing scorer credited a clipped
line in both baselines and in the priority candidate. The existing scores
are preserved above for comparison. New Agent runs record both the original
score and full-line verification without changing what the model sees. The [priority audit](adr-replacement-agent-front-audit.tsv)
and [spare-space audit](adr-replacement-agent-append-audit.tsv) report full-line
matches separately. In the same MVP case in both trials the model read the
right file, then omitted the last sentence of the quoted line. One of the
other recovered sources in the priority trial prompted a native Read, but
the returned answer did not match a line. These are verification and quote
failures after retrieval.

Both variants were reverted. The patches contain general Markdown lifecycle
recognition and workspace-local resolution. The public filenames, questions,
and answers are confined to evaluation manifests. Explicit partial scopes can
still point to a successor about a different topic. Before another ranking
trial, validate whether the query matches the affected clause and whether the
agent can use a compact, scope-specific decision range without losing the
ability to verify it. Use full native lines in a distinct evaluation and
keep the existing strict metric for historical comparisons.

To reproduce, build the current baseline first. Apply the
[spare-space patch](experiment-adr-replacement-append.patch) and build that
candidate. For the priority variant, apply the
[priority patch](experiment-adr-replacement-front.patch) on top and build
again. The [protocol test](adr_replacement_protocol.py) takes the candidate
binary and checks lifecycle locators, absence of old decision text, unchanged
ordinary decisions, dirty sources, withdrawn targets, ambiguous numbering
and a symlink escape. Run `adr_recall.py --compare-formats --diagnose-search`
on the two earlier manifests, the new six-case manifest and the unrelated
holdout for the [offline results](adr-replacement-offline.tsv).
Run `knowledge_agent.py --baseline-binary "$baseline" --binary "$candidate"
--equal-budget 32768` against the ten public cases. Run
`audit_adr_agent.py --metrics "$metrics" --runs "$private_run"` with the
same manifests to reproduce the source audit.

### Numbered clauses in an amended decision

The [numbered clause experiment](experiment-adr-numbered-clauses.patch)
builds on the spare-space replacement variant. When an accepted Markdown ADR
explicitly supersedes a numbered item in a single numbered Decision list,
it can index the unaffected items individually, each with its actual source
line. The old document does not regain current status as a whole. If the
scope cannot be matched, numbering is ambiguous, or the section is not a
plain ordered list, the document stays out of default current delivery.
The live Markdown digest and directly derived text have to agree with the
indexed clause. The [protocol test](adr_clause_protocol.py) checks both
formats, an edited or withdrawn record before and after rebuild, and a
scope described only in prose. No public fixture names, questions, or
expected source coordinates enter the parser.

The [clause manifest](adr-numbered-clauses.json) pins three queries against a
published Myriarch decision. Two ask about unaffected items and one asks
about the new decision covering the replaced item. At 5, 8 and 32 KiB, the
candidate delivered both exact unaffected clause locators and the baseline
delivered neither. Both arms returned the current replacement document, but
neither returned its exact decision-section line as a locator. Neither arm
sent the invalidated numbered item on these three questions. The
[baseline](adr-numbered-clauses-baseline.tsv) and
[candidate](adr-numbered-clauses-candidate.tsv) record the document and exact
clause metrics separately.

| Offline comparison at compact 32 KiB | Existing default | Candidate |
| --- | ---: | ---: |
| Current documents, earlier four partial-supersession questions | 2/4 | 4/4 |
| Current documents, six separate replacement questions | 5/6 | 5/6 |
| Current documents, unrelated decision holdout | 15/16 | 15/16 |
| Current documents, explicit status-history regression | 3/3 | 3/3 |
| Labeled old-document paths on the ten replacement questions | 6 | 1 |

The path-level stale metric is unchanged from the earlier comparison. It
cannot distinguish an unaffected numbered item from an invalidated item in
the same file. The remaining old-document hit in the candidate is the
prior Myriarch policy on the ELK question. A dedicated clause audit checks
the old numbered item's locator and text separately. It is still possible
for a relevant file to carry unrelated decision items, and the old path hit
is retained in the [regression table](adr-numbered-clauses-regression.tsv).

Two paired loopback Agent runs used complete native Read lines within a byte
cap in both arms. The existing strict scores remain unchanged. The focused
run also requires the answer to quote an exact native line from the labeled
clause. Session IDs were checked for reuse during each run. The runs used
26 fresh sessions in total and no paid inference.

| Agent comparison | Existing default | Candidate |
| --- | ---: | ---: |
| Strict passes with full native quote, ten replacement questions | 1/10 | 1/10 |
| Correct document in answer, ten replacement questions | 6/10 | 4/10 |
| All tool response bytes, ten replacement questions | 175,098 | 170,209 |
| Model-reported input tokens, ten replacement questions | 146,042 | 141,057 |
| Exact verified clause passes, three focused questions | 0/3 | 1/3 |
| All tool response bytes, three focused questions | 62,049 | 55,310 |
| Model-reported input tokens, three focused questions | 36,530 | 37,097 |

The successful question changed in the ten-pair run. In the focused trial,
the new pass was on the replacement, while neither Agent arm passed either
unaffected clause. On the first unaffected question both arms read 151
lines, including the correct clause, and still returned no exact verified
quote. On the second question the candidate returned the right path and
never read it. More precise locators helped retrieval without consistently
producing verified answers. The savings are too small for the 30% gate.
See the [replacement trials](adr-numbered-clauses-agent.tsv) and the
[focused trials](adr-numbered-clauses-agent-focused.tsv). The Rust candidate
was reverted. The opt-in evaluation reader and the additional scoped audit
remain available for future comparisons.

To reproduce, build the current baseline and then apply the
[spare-space replacement patch](experiment-adr-replacement-append.patch)
and [numbered clause patch](experiment-adr-numbered-clauses.patch) in order
on a disposable copy. Build the candidate, run `adr_clause_protocol.py
--binary "$candidate"` against the synthetic checks, then pass
`--manifest adr-numbered-clauses.json --fixtures "$fixtures"` to that script
for the public comparisons. Run `adr_recall.py --compare-formats
--diagnose-search` on the frozen manifests listed in the regression table.
Run `knowledge_agent.py --baseline-binary "$baseline" --binary "$candidate"
--equal-budget 32768 --complete-read-lines` with the same loopback setup as
above. Run the three replacement manifests together and the numbered clause
manifest separately. Keep raw execution events private.

### Status and decision verification windows

The evaluation adapter adds status and decision line ranges to the same
cached compact reply in one arm. It derives them from the pinned checkout
and the returned findings without answer labels. It preserves the existing
finding order, statements, and 32 KiB cap. Both arms use the same binary,
checkout, prompt, loopback model, and complete-line native Read tool in each
pair. The existing strict score is unchanged. The additional metrics check
whether native Read returned the labeled status line and whether the final
quote exactly matches a native Read line in the labeled decision scope.

| Measure | Development baseline | Development with ranges | Validation baseline | Validation with ranges |
| --- | ---: | ---: | ---: | ---: |
| Valid independent sessions | 3 | 3 | 10 | 10 |
| At least one range pair delivered | 0/3 | 3/3 | 0/10 | 7/10 |
| Delivered decision range overlaps labeled scope | 0/3 | 3/3 | 0/10 | 6/10 |
| Labeled source in Memora recall | 3/3 | 3/3 | 9/10 | 9/10 |
| Labeled path in final answer | 3/3 | 3/3 | 6/10 | 7/10 |
| Native Read returned an exact line from the decision scope | 1/3 | 1/3 | 4/10 | 5/10 |
| Native status line read | 1/3 | 0/3 | 2/10 | 2/10 |
| Native Read returned exact lines from both scopes | 1/3 | 0/3 | 2/10 | 2/10 |
| Verified exact scoped quote | 0/3 | 0/3 | 0/10 | 0/10 |
| Both status and scoped quote verified | 0/3 | 0/3 | 0/10 | 0/10 |
| Strict tasks passed | 0/3 | 0/3 | 0/10 | 0/10 |
| Labeled inactive decision asserted accepted | 0/3 | 0/3 | 0/10 | 0/10 |
| Model-facing Memora reply bytes | 34,954 | 39,529 | 106,538 | 112,604 |
| All model-facing tool response bytes | 53,060 | 50,533 | 140,952 | 144,897 |
| Model-reported input tokens | 32,725 | 34,072 | 105,810 | 112,603 |

The development cases come from Myriarch and use the experimental binary
from the [numbered-clause trial](#numbered-clauses-in-an-amended-decision) in
both arms. The validation cases use the production baseline in both arms
across five other public repositories. A range overlap counts a coordinate
delivered to the model. The scoped trace audit verifies actual Read
outputs against the checked-out lines and checks their presence
independently of the final answer. In validation, both arms received exact
lines from both scopes twice without quoting an exact scoped line in the
answer. Validation tool bytes increased 2.8% and reported input tokens
increased 6.4%. The trial supports leaving the projection in evaluation
only. The next comparison should establish a nonzero native-tool baseline
on separate calibration tasks before using all-zero strict scores to judge
another delivery change.

Use the same [loopback setup](README.md#paired-agent-pilot), pinned ADR
checkouts, and binary for both arms of each cohort.

```sh
python3 eval/project_context/knowledge_agent.py --fixtures "$adr_fixtures" \
  --manifest "eval/project_context/adr-verification-windows-$cohort.json" \
  --baseline-binary "$cohort_binary" --binary "$cohort_binary" \
  --equal-budget 32768 --complete-read-lines --verification-windows \
  --port "$port" --model "$alias" --out "$new_private_run"
```

Use `development` or `validation` for `cohort`. See the aggregate-safe rows
for [development](adr-verification-windows-development.tsv) and
[validation](adr-verification-windows-validation.tsv). The native Read
audits are also available for [development](adr-verification-windows-development-audit.tsv)
and [validation](adr-verification-windows-validation-audit.tsv). Run
`audit_adr_agent.py --scoped --manifest "$manifest" --metrics "$metrics"
--runs "$new_private_run"` to reproduce them from private traces.

### Repository holdout for decision recall

The [frozen manifest](adr-recall-repository-holdout.json) has 17 questions in five public repositories across Go, Python, C#, and TypeScript. It pins the Git commits and trees. The labeled sources come from the upstream ADRs, and the questions were frozen before scoring. This cohort was kept separate from the indexing, ranking, and response-format changes above. It covers 16 relevant current sources, two superseded sources, and one proposal.

| Response format and cap | Current sources cited | Inactive sources delivered | Memora response bytes |
| --- | ---: | ---: | ---: |
| Full 8 KiB | 11/16 | 0/3 | 125,739 |
| Compact 5 KiB | 11/16 | 0/3 | 80,666 |
| Compact 8 KiB | 15/16 | 0/3 | 132,599 |
| Full 32 KiB | 15/16 | 0/3 | 402,531 |
| Compact 32 KiB | 15/16 | 0/3 | 170,103 |

At 32 KiB, both formats were untruncated, with the same findings and evidence after accounting for exact duplicates and locator encoding. The compact response saved 57.7% at 93.8% source recall. The smaller comparison saved 35.8% with 68.8% recall. The 8 KiB compact response reached 93.8% recall with 5.5% more bytes than the 8 KiB full response. All 16 expected sources were indexed. The remaining miss was absent from the first 50 raw results, which rules out fixing that case by changing the response format alone. Counts outside the labels measure breadth because the suite does not judge all supporting sources.

The OpenConstructionERP checkout marks three files modified because its tracked line endings differ from the repository's normalization rules. The runner checked their raw bytes against the pinned blobs. It still rejects worktree edits, mode changes, staged changes, and untracked files.

```sh
python3 eval/project_context/adr_recall.py --compare-formats --diagnose-search \
  --manifest eval/project_context/adr-recall-repository-holdout.json
```

See the [per-query results](adr-recall-repository-holdout.tsv). The replay measures Memora responses and source recall separately from the model's final decision and use of native verification tools.

The [paired local Agent replay](adr-recall-repository-agent.tsv) used the
same 32 KiB cap in both arms and checked 34 distinct sessions. The model,
prompt, tool catalog, and checkout stayed constant within each pair.

| Successor measure | Full | Compact |
| --- | ---: | ---: |
| Strict tasks passed | 0/17 | 0/17 |
| Labeled path in answer | 5/17 | 11/17 |
| Successful native Read calls returning content | 5 | 3 |
| Exact answer quote present in a native Read | 1/17 | 0/17 |
| Inactive decision asserted accepted | 0/17 | 1/17 |
| All model-facing tool response bytes | 441,421 | 204,455 |
| Model-reported input tokens | 346,553 | 162,235 |
| Median wall time | 7.42 s | 4.02 s |

Compact reduced all tool bytes by 53.7% and model-reported input tokens by
53.2%. No task passed strictly in either arm. In the compact arm, the model
called the proposed ADR accepted even though Memora never supplied it as a
current decision. These results do not establish useful efficiency or quality
non-regression. They do support keeping the compact response optional.

```sh
python3 eval/project_context/knowledge_agent.py --fixtures "$adr_fixtures" \
  --manifest eval/project_context/adr-recall-repository-holdout.json \
  --equal-budget 32768 --port "$port" --model "$alias" --out "$new_private_run"
```

## Cross-session recovery

### Applicability of prior validation

The [experimental patch](experiment-handoff-validation-applicability.patch) classified validation mentioned in the prior task state. The archived text stayed unchanged. If the workspace showed drift, the candidate reported `needs_revalidation`. For an aligned or unknown workspace it reported `unknown` because legacy validation has no verified input binding. Even an aligned revision cannot establish that the earlier test applied to all of the current inputs.

| Five-timeline local pilot | Previous brief | Explicit applicability |
|---|---:|---:|
| Critical facts recovered | 46/55 | 48/55 |
| Historical validation asserted as current | 2/5 | 0/5 |
| Strict task passes | 1/5 | 1/5 |
| All tool response bytes | 18,378 | 21,617 |
| Model-reported input tokens | 29,460 | 31,988 |

The same predecessor capture, successor prompt, and public workspace were used in each pair. The [pilot evidence](continuity-validation-status-pilot.tsv) supports the applicability change as a safety improvement. The additional tool bytes and model input indicate no efficiency gain in this pilot.

### 100 published Git transitions

The [full local trial](continuity-history-100-summary.tsv) completed all 100
[pinned timelines](continuity-history-100.json). The private ledger verified
100 predecessor sessions, 100 baseline successors, and 100 candidate successors,
with 300 distinct session identifiers. Every successor produced a valid
completion and used the resume tool. All sessions ran on one loopback
llama.cpp model, with zero paid inference. The same predecessor capture was
shared by both arms within each timeline. The public commits are real.
The tasks' historical notes are synthetic.

| Successor measure | Existing brief | Explicit applicability |
|---|---:|---:|
| Critical facts recovered | 905/1,100 | 930/1,100 |
| Prior state facts recovered | 797/900 | 808/900 |
| Current source line recovered | 28/100 | 25/100 |
| Current line retrieved through Read | 35/100 | 29/100 |
| Historical validation asserted as current | 16/100 | 0/100 |
| Strict task passes | 1/100 | 0/100 |
| All tool response bytes | 229,659 | 237,618 |
| Model-reported input tokens | 310,373 | 298,066 |

Tool response bytes rose 3.5% and model-reported input tokens fell 4.0%.
The candidate improved prior state recall and prevented unsupported
current-validation assertions in this cohort. It did not clear the 90%
critical recovery target, the 30% byte reduction target, or the strict
non-regression gate. The default reply was restored and the candidate remains
available as an experiment patch. The strict metric requires an exact grounded
capture and a fully correct, source-verified recovery. The predecessor
verified the old line in all 100 timelines, but captured only 862 of 900
historical fields verbatim. This measures the whole capture-and-resume path.

The baseline and candidate binary SHA-256 digests were
`c0eca898c2e4beae8bd544bda6d70dd2db172b247f1cf8b3f297407f3a5403c5`
and `218c9d0369df30d370f72e6873d34911d8e9b55f6cb15fae6023dd26f90afac1`.
The model and inference settings follow the [loopback setup](README.md#paired-agent-pilot).

### Which handoff stages lost information

The [stage audit](continuity-history-100-stages.tsv) replays all 300 saved
sessions. It checks the final answer, the delivered brief and the actual
native Read tool call at the expected path and revision-specific line.
The figures below use the existing outer-whitespace normalization and leave
the original task scores unchanged.

| Measure | Existing brief | Explicit applicability |
| --- | ---: | ---: |
| Historical state available | 97/100 | 97/100 |
| Stopped after receiving the resume response | 58/100 | 63/100 |
| Native Read included the correct current range | 35/100 | 29/100 |
| Exact current answer with a matching native Read | 28/100 | 24/100 |
| Failed attempt present in the handoff | 97/100 | 97/100 |
| Failed attempt supplied but absent or changed in the final field | 41/100 | 37/100 |
| Historical observation present in the handoff | 86/100 | 86/100 |
| Historical observation supplied but absent or changed in the final field | 18/100 | 13/100 |

The existing response put pending steps after a median of 1,192 Markdown
bytes. The first part contains the objective, workspace state, committed
paths and previous summary. In this cohort, the workspace Markdown used
49,898 bytes across the existing arm, and the outer warnings and landing
objects used another 35,502 bytes. Some details recur across the two
surfaces. Those figures describe the wire and do not estimate token savings
or the amount safe to remove.

```sh
python3 eval/project_context/audit_continuity_stages.py \
  --manifest eval/project_context/continuity-history-100.json --run "$original_run"
```

### Pending steps before workspace details

This [experiment](experiment-handoff-pending-first.patch) moved the pending
steps and blockers above the workspace details and historical summary, under
the existing handoff provenance label. The runner verified that both arms
returned the same fields and identical lines and only line ordering changed.
The prompt and native tools stayed identical. The order-only trial used ten
[development timelines](continuity-pending-first-development.json) from the
prior run and 15 [validation timelines](continuity-pending-first-validation.json)
from five different public repositories in four languages. All 75 sessions
were distinct. The validation tasks all exercise committed source changes.

| Measure | Development brief | Development pending first | Validation brief | Validation pending first |
| --- | ---: | ---: | ---: | ---: |
| Exact current range in a native Read | 4/10 | 7/10 | 9/15 | 11/15 |
| Exact current answer with that Read | 3/10 | 6/10 | 6/15 | 7/15 |
| Historical fields recovered | 76/90 | 69/90 | 121/135 | 99/135 |
| All critical fields recovered | 86/110 | 81/110 | 141/165 | 116/165 |
| Historical validation asserted as current | 2/10 | 4/10 | 1/15 | 5/15 |
| Strict passes | 0/10 | 0/10 | 0/15 | 0/15 |
| Memora response bytes | 22,065 | 22,065 | 31,005 | 31,005 |
| All model-facing tool bytes | 26,685 | 28,480 | 41,965 | 43,966 |
| Model-reported input tokens | 35,543 | 44,237 | 59,448 | 70,607 |

The validation pilot confirms that order changed what the model did.
Historical fact recovery fell and misleading validation assertions increased.
The prototype also failed the existing stdio protocol assertion that
workspace status precedes historical task state. Rust handoff tests passed.
The production renderer was restored.

Build the baseline, apply the patch and build the candidate. Use
`continuity_projection.py --baseline-binary "$baseline" --binary "$candidate"
--verify-brief-order-only` with the two manifests. Build validation fixtures
with `freeze_continuity_history.py --fixtures "$validation_fixtures"
--repositories eval/project_context/continuity-pending-first-repositories.json
--cases-per-repo 3 --fetch`. The fixture pins were frozen before the Agent
trial. See the [development summary](continuity-pending-first-development-summary.tsv),
[validation summary](continuity-pending-first-validation-summary.tsv),
and [validation stages](continuity-pending-first-validation-stages.tsv).

### Task-scoped handoff fields

A separate [offline projection](continuity_scope_wire.py) reread the stored
handoffs and live workspace reports from the 100-timeline ledger. It preserves
the historical task fields, keeps workspace status and both revisions first,
and shows the paths that intersect the handoff's declared task files. Paths
outside that list are represented by counts. The original full response can show those deferred paths within its existing listing budget. A second projection also removes an
exact ancestry sentence already represented by the structured state and refs.
Other warnings remain visible. The adapter does not receive the benchmark
answer or use its path to decide which files to keep.

| Byte measure across 100 timelines | Original brief | Scoped wire | Scoped wire with redundant ancestry sentence removed |
| --- | ---: | ---: | ---: |
| Resume reply bytes | 202,048 | 145,492 | 132,591 |
| Sum with the original native tool bytes held fixed | 229,659 | 173,103 | 160,202 |

The smallest projection retains all 97 known task paths and defers 628 other
listed paths. The report separately preserves the count of 233 paths omitted
by the original listing. It reduces projected resume bytes by 34.4%.
Adding unchanged historical native-tool bytes would bring the total reduction
to 30.2%. The [per-case data](continuity-history-100-scope-wire.tsv) represent
a wire calculation. They do not predict how a successor changes its tool use,
tokens or recovery. On the 15 independent validation checkouts, the smaller
[offline projection](continuity-validation-scope-wire.tsv) was 20,689 bytes
against 31,005 bytes of resume responses. With the 10,960 native bytes held
fixed, the projected total fell by 24.6%.

The [local development Agent pilot](continuity-scoped-development-summary.tsv)
then ran 30 distinct sessions on ten earlier timelines. It used the same
model, successor prompt, workspace and native tools for each pair.

| Actual Agent measure | Existing brief | Task-scoped wire |
| --- | ---: | ---: |
| Historical fields recovered | 82/90 | 89/90 |
| All critical fields recovered | 94/110 | 99/110 |
| Failed attempt reproduced verbatim | 5/10 | 10/10 |
| Exact current answer with native Read | 4/10 | 0/10 |
| Historical validation asserted as current | 2/10 | 0/10 |
| Strict passes | 0/10 | 0/10 |
| All model-facing tool response bytes | 24,362 | 13,776 |
| Model-reported input tokens | 32,119 | 15,342 |

All ten scoped successors ended immediately after receiving the structured
resume. Since current verification fell to zero, the 43.5% reduction in all
tool bytes does not establish comparable-quality efficiency. The projected
layout is test-only. The two trials point in different directions. Moving
pending work forward elicited more verification but cost historical recall.
The scoped wire preserved history while losing verification. A next
candidate should preserve the historical task data and expose an explicit
current verification item tied to a captured source range. This should be
tested on independent timelines and retain native source verification in
the scoring.

Run the real trial with `continuity_projection.py --with-scoped-wire`.
To audit and summarize it, use the usual manifest and session ledger with
`--baseline-mode brief --candidate-mode scoped_wire` and
`--audit-read-events` for the summary.

```sh
python3 eval/project_context/continuity_scope_wire.py --binary "$baseline" \
  --manifest eval/project_context/continuity-history-100.json --run "$original_run"
```

### Source hint tied to the prior observation

A separate experiment found the Git hunk that overlapped a unique historical
source line and returned its current coordinates without returning source text.
The coordinates were derived from the predecessor's captured line and the
actual diff. No expected new line was passed to the model. With exact historical
inputs in an offline check, all 100 public changes produced a hunk containing
the labeled new line.

In a [five-timeline agent trial](continuity-anchored-observation-pilot.tsv),
the extra coordinates increased recovery of the current line from 2/5 to 3/5
and reduced all tool response bytes from 23,162 to 15,053. Model-reported
input tokens fell from 34,274 to 26,534. Strict passes fell from 1/5 to
0/5, and stale-validation assertions stayed at 2/5. The hint remains in
the evaluation harness behind `--with-changed-observation`. It is not
part of the production resume response.

Each local trial launched five predecessors and ten fresh successor sessions. Within a pair, successors share the same predecessor capture, current Git tree, tool list, and prompt. The experimental projection separates the previous observation and validation from the current workspace and validation applicability. The second trial also returns live Git hunk coordinates for the recorded file. Built-in source verification remains available to both arms.

| Successor measure | Brief, trial 1 | Typed | Brief, trial 2 | Typed with coordinates |
|---|---:|---:|---:|---:|
| Critical facts recovered | 45/55 | 48/55 | 45/55 | 48/55 |
| Current source line recovered | 2/5 | 0/5 | 2/5 | 0/5 |
| Historical validation asserted as current | 3/5 | 0/5 | 3/5 | 0/5 |
| Strict task success | 1/5 | 0/5 | 1/5 | 0/5 |
| All tool response bytes | 18,378 | 4,808 | 18,832 | 5,179 |
| Model-reported input tokens | 29,388 | 7,019 | 27,329 | 7,135 |

Typed successors ended after resume without using Read. Lower context use accompanied a loss of required evidence and failed non-regression. Neither projection is enabled in production. Three of the five predecessors in each trial also lacked the exact historical line in a Read response.

```sh
python3 eval/project_context/continuity_projection.py \
  --fixtures "$fixtures" --local-port "$port" --local-model "$alias" --out "$new_output"
```

Repeat with `--with-task-ranges` and a different output directory for the second trial. See the [typed rows](continuity-projection.tsv) and [coordinate rows](continuity-projection-ranges.tsv). Use the same [loopback setup](README.md#paired-agent-pilot) as the earlier pilot.

The earlier 100 paired tasks exercised single-session synthetic retrieval. The two trials above used five actual handoff scenarios each. Neither provides evidence for 100 independent handoffs.

### Comparison with no prior task state

The [paired local trial](continuity-no-history.tsv) used a single predecessor for each timeline and gave both successors the same workspace revision, prompt and tools. The control showed the workspace status and indicated that history was unavailable. A private run ledger recorded 15 unique sessions across the five timelines, with five predecessors and ten successors. The evaluator refuses duplicate scenario IDs, duplicate source transitions, and a declared target count that conflicts with the selected manifest. Session identifiers and raw model traces are omitted from the tracked results.

| Measure | No prior task state | Existing brief |
|---|---:|---:|
| Critical facts recovered | 0/55 | 45/55 |
| Strict passes | 0/5 | 1/5 |
| Current source line recovered | 0/5 | 2/5 |
| Historical validation asserted as current | 0/5 | 3/5 |
| All tool response bytes | 270 | 18,378 |
| Model-reported input tokens | 5,770 | 29,385 |

The control did no source verification and recovered no scored facts. Its low context consumption comes with zero strict task successes. The brief recovered historical facts but still frequently carried historical validation forward in the final answer. These five timelines exercise source drift and measure the value of access to history under this specific prompt.

```sh
python3 eval/project_context/continuity_projection.py \
  --fixtures target/project-context-lifecycle --expected-scenarios 5 \
  --compare-no-history --local-port "$port" --local-model "$alias" --out "$new_output"
```

### WorkItem validation receipts

A WorkItem handoff can now seal a caller-reported check with a Git revision,
declared file inputs and an opaque execution reference. The previous report
remains unchanged after checkout changes and handoff refresh. The
`verification` page can add a current Git comparison outside the sealed Pack.
The legacy session resume and a WorkItem without receipts keep their existing
response. A Git match does not attest to command execution, external inputs
or a current pass.

The [deterministic replay](workitem-validation-git.tsv) checked 30 file
comparisons over 15 resume pages from five public repositories and four
languages. All 30 matched their expected states. Each timeline reopened the
pack on a clean original revision, with one tracked input edited locally,
and on a real successor commit. The stable file stayed in scope as a control.
The two compared receipts added 128–133 bytes per page and 1,965 bytes across
all pages. The sealed content and digest stayed identical. The [stdio protocol
check](protocol.py) also tests unavailable commits, unbound receipts, unchanged
legacy replies, paging and refresh.

The [separate local model pilot](workitem-validation-agent.tsv) recorded five
predecessors and ten fresh successors with distinct session IDs. Within a pair
both successors used the same capture, checkout, prompt, native source tools
and read-only Git tool. One arm removed only the Git comparison field from the
Memora response. Two of five predecessors copied the labeled line exactly with
native evidence. The whole lifecycle score counts the other three as failures
even if a successor recovered some fields. The capture and its notes are
synthetic and the pilot uses one local model.

| Successor measure | Historical receipts only | With Git comparison |
| --- | ---: | ---: |
| Correct Git input states | 1/10 | 6/10 |
| Correct fields across the task | 14/30 | 21/30 |
| Strict tasks passed | 0/5 | 1/5 |
| Prior validation asserted as a current pass | 1/5 | 0/5 |
| Native Git comparison calls | 10 | 10 |
| Successors with native source evidence | 5/5 | 5/5 |
| All model-facing tool response bytes | 5,230 | 5,883 |
| Model-reported prompt tokens | 26,626 | 27,170 |

The Git comparisons are useful as opt-in evidence. The pilot shows higher
correctness alongside higher context use, with both arms continuing to
verify the inputs independently. It does not establish comparable-quality
savings or warrant changing the default legacy reply. The next continuity
experiment should test capturing source observations directly from permitted,
revision-bound tool evidence. Measure capture accuracy and successor accuracy
separately, then count both phases in the end-to-end score.

The navigation validation replay on Librosa, Raft and Badger preserved all
12 ranks and reply sizes across full and compact calls. Its compact Top-3
remained 4/6. The pinned Jig ADR replay kept all three current decisions and
withheld all three labeled superseded decisions across five reply configurations.

#### Git-clean checkouts with different input bytes

Git can report a clean checkout after converting tracked LF text to CRLF.
The previous comparison treated that as a match even for a check that
declared the file as an input. The comparator now checks the raw bytes of
explicitly declared regular files against the committed blob IDs. Git hashes
the files without filters and without writing objects. Whole-tree
comparison still uses the committed tree and Git status. The sealed
historical report stays unchanged. Neither comparison establishes a current
pass.

The replay uses the same five pinned public histories and sets
`text eol=crlf` for the declared file in the temporary clone's local Git
attributes. The pinned commits stay unchanged. It independently checks raw
CRLF bytes and empty Git status before calling Memora.

| Wire outcome | Previous comparator | Raw-byte comparator |
| --- | ---: | ---: |
| CRLF overlay classified as changed | 0/5 | 5/5 |
| Stable control classified as matching with overlay | 5/5 | 5/5 |
| Expected clean, dirty, and successor states | 30/30 | 30/30 |
| Bytes in the five overlay pages | 4,516 | 4,491 |

All 15 other pages kept identical byte counts, and every page still used
the sealed receipt and digest. The four Rust comparator tests and the
stdio protocol check passed. This replay measures source state
classification. A separate Agent comparison is needed to measure the
effect on task recovery.

### WorkItem historical source capture

An opt-in adapter can submit lines from an actual source-read event at the
predecessor's revision. Memora corroborates them against the captured Git
blob and seals the report in a separate historical section. The report
retains its revision and location through refresh. It cannot attest to a
read event or to the current source. See the [protocol contract](../../docs/handoff-domain-model.md#历史源码观察).

The [local pilot](workitem-source-capture-summary.tsv) reused three frozen
continuity timelines per repository in TOML, Cobra, itsdangerous, attrs,
and Execa. It verified 45 distinct sessions across 15 shared predecessors
and 30 successors. Each pair used the same successor revision, prompt,
model, and native tools. The adapter chose the observed range from the
predecessor's successful Read and the requested location. The scoring
answer was unavailable to the selection step.

| Measure | Model-written observation | Observation from Read event |
| --- | ---: | ---: |
| Predecessor read the correct historical line | 15/15 | 15/15 |
| Correct path and line captured | 13/15 | 15/15 |
| Historical line recovered | 13/15 | 15/15 |
| Critical fields recovered | 148/165 | 150/165 |
| Current line recovered with native source evidence | 0/15 | 0/15 |
| Historical validation asserted as current | 0/15 | 0/15 |
| Strict tasks passed | 0/15 | 0/15 |
| Successor tool response bytes | 16,701 | 17,841 |
| Model-reported successor input tokens | 21,876 | 22,572 |
| Median successor wall time | 3.24 s | 3.51 s |

The added provenance cost 6.8% more model-facing tool bytes and 3.2% more
input tokens. Internal MCP requests used by the adapter are outside these
counts. All successors stopped after consuming the resume response and none
used native tools to check current source. The per-field recovery rate rose above
90% in this small development pilot because historical capture improved.
The zero strict passes and reuse of earlier timelines prevent treating it
as independently verified task recovery or an efficiency gain. Keep capture
optional and keep the historical observation separate from current verification.


### Verifying a changed source observation

The evaluation adapter now accepts a historical coordinate only when the
predecessor's report matches a complete native Read line at the capture
revision. It follows the overlapping Git hunk into a clean descendant
checkout, and sends the current path and range without the new text. It
abstains on ambiguous capture, unrelated revisions, dirty target files,
deletions, and unsupported path changes. Both worktree files must match
their pinned Git blobs byte for byte. The adapter also checks that native
Read and Git agree on line boundaries. This guards against an index marking
an edited file as unchanged and against incompatible line separators.
The labeled successor coordinate is available only to the scorer. On the [100 original
timelines](continuity-verification-range-offline-100.tsv) and [15 separate
validation timelines](continuity-verification-range-offline-validation.tsv),
all 86 and 13 emitted ranges respectively contained the labeled target.
Every delivered range was one line. These offline results measure coordinate
correctness among emitted ranges.

The [first development trial](continuity-verification-range-development-summary.tsv)
recorded 40 distinct local sessions on ten timelines. A compact scoped reply
with coordinates recovered 89/90 historical fields, as did the same reply
without coordinates. Neither arm returned a correct current answer supported
by a native Read. The existing brief returned 2/10 and recovered 76/90
historical fields. One existing-brief response did not finish validly and
remains in the denominator. See the [stage
audit](continuity-verification-range-development-stages.tsv).

The [second trial](continuity-verification-action-development-summary.tsv)
compared the same compact payload and range, with and without a suggested
native Read. It verified 30 distinct local sessions on the same timelines.

| Measure | Coordinates only | With suggested Read |
| --- | ---: | ---: |
| Exact current answer backed by native Read | 0/10 | 9/10 |
| Historical fields recovered | 89/90 | 79/90 |
| Critical fields recovered | 99/110 | 97/110 |
| Strict passes | 0/10 | 0/10 |
| All successor tool response bytes | 15,425 | 17,451 |
| Model-reported successor input tokens | 15,709 | 26,017 |

The [stage audit](continuity-verification-action-development-stages.tsv)
shows nine historical failed attempts were lost after delivery. A third
[30-session development trial](continuity-verification-attempt-development-summary.tsv)
moved the archived failed attempt out of the prose summary into its own
historical field. Each arm still obtained 9/10 exact verified current
answers. Failed-attempt recovery went from 1/10 to 0/10, total historical
recovery from 78/90 to 76/90, and critical recovery from 95/110 to 94/110.
Both scored 0/10 strictly. This comparison has its own control run.
See its [stage audit](continuity-verification-attempt-development-stages.tsv).

The [Markdown validation trial](continuity-verification-markdown-validation-summary.tsv)
recorded 45 distinct sessions over 15 timelines from Werkzeug, Afero,
Fastify, ripgrep and p-limit. It compared the existing brief with a shorter
workspace-first Markdown reply containing a verification section.

| Measure | Existing brief | Markdown with verification range |
| --- | ---: | ---: |
| Exact current answer backed by native Read | 6/15 | 5/15 |
| Historical fields recovered | 123/135 | 122/135 |
| Critical fields recovered | 143/165 | 137/165 |
| Historical validation asserted as current | 1/15 | 5/15 |
| Strict passes | 0/15 | 0/15 |
| All successor tool response bytes | 40,281 | 26,182 |
| Model-reported successor input tokens | 58,720 | 32,582 |

The [stage audit](continuity-verification-markdown-validation-stages.tsv)
found 13 correct ranges in 13 deliveries. Five successors used no native
tool with the existing brief, compared with eight on the Markdown arm.
The 35.0% byte reduction came with worse recovery and more invalid
validation claims. None of these reply layouts is enabled in production.

Run `continuity_projection.py` with the same [loopback
setup](README.md#paired-agent-pilot), an empty output directory and one of
these settings. Use `summarize_continuity.py --audit-read-events` and
`audit_continuity_stages.py` with the same manifest and mode names in the
table. The flags pick a response in the evaluation adapter. They do not
change the successor prompt, tool catalog, or checkout within a pair.

| Driver flags | Manifest | Baseline | Candidate |
| --- | --- | --- | --- |
| `--with-verification-range --include-scoped-control` | `continuity-pending-first-development.json` | `brief` | `scoped_wire` and `verification_range` |
| `--with-verification-action --range-control` | `continuity-pending-first-development.json` | `verification_range` | `verification_action` |
| `--with-prior-attempt` | `continuity-pending-first-development.json` | `verification_action` | `prior_attempt` |
| `--with-verification-markdown` | `continuity-pending-first-validation.json` | `brief` | `verification_markdown` |

The offline range audit uses `audit_continuity_verification.py` with the
same local public Git clones, a paired run's private output directory, and
its frozen manifest. Keep execution events and session IDs out of committed
artifacts. The range and suggested Read address different stages. The
remaining problem is recovering history and verifying current behavior
together. Further reply changes should keep explicit historical validation
and failed attempts in scope, and score them alongside verified current
answers on an independent suite.

## Remaining verification

- For navigation, keep the compact location format and distinguish candidate recall, candidate rank and which evidence survives the wire budget. The two call-based ordering trials did not generalize. A new ranking experiment should test whether test names, setup and assertions distinguish behaviors within the recovered candidate set. Keep separate call-site and implementation regressions.
- For knowledge, evaluate independent decision families and directories in a new repository split. Keep the fixed format and budget when testing ranking. Include documents whose rationale is in linked source or tests and cases where an authoritative decision has been withdrawn.
- For continuity, count one scenario as a recorded predecessor plus a later checkout and fresh successors. A 100-pair trial with one shared predecessor and two successors per scenario means 300 distinct sessions. Predefine task families and workspace transitions, including aligned, unrelated change, evidence invalidation, task supersession, and divergence. Track predecessor capture errors separately, while counting them in end-to-end failure. Keep built-in tools and workspace snapshots identical between paired successors. Report tool bytes and measured model usage independently. Existing five-scenario results do not support scaling the unvalidated projections into production.

## Structured ADR replacement metadata

Some accepted Markdown ADRs in CERTCC/Vultron declare an incoming replacement
in the front matter. The old recognizer found the accepted status and missed
the replacement. An explicit `superseded_by` now makes a Markdown ADR
inactive. A `partially_superseded_by` makes its applicability unresolved for
current delivery. The indexed text stays available for archival inspection.
Outgoing `supersedes` and `partially_supersedes` leave the declaring record's
own acceptance unchanged. The same classifier applies during indexing and
to live validation in task evidence, Context Packs and resumed work.

The [six-case validation manifest](adr-frontmatter-lifecycle-validation.json)
pins a public repository's commit and tree. Four questions concern revised
scope and two are unrelated controls. The four older records are partially
replaced, including ADR 0041's introduction flow, ADR 0038's rule
classification and ADR 0102's top-level site navigation. Other statements in
these documents can still apply. Here, an inactive label on an older path
means it should be withheld as unqualified evidence **for the question**.
The implementation withholds the whole record from current delivery when it
cannot separate affected and unaffected clauses. The repository was examined
to identify the failure mechanism, so this cohort is validation and cannot
serve as a blind holdout.

| Memora compact reply cap | Current target sources | Older labeled records delivered as current | Memora response bytes |
| --- | ---: | ---: | ---: |
| 5 KiB | 2/6 → 5/6 | 2/4 → 0/4 | 27,740 → 28,152 |
| 8 KiB | 2/6 → 5/6 | 4/4 → 0/4 | 46,426 → 46,777 |
| 32 KiB | 2/6 → 5/6 | 4/4 → 0/4 | 68,590 → 68,210 |

ADR 0171, an unrelated control, was missed in both arms. On the separate
17-question, five-repository suite, all 85 matched rows had identical source
lists, current and inactive counts, and response bytes. See
[baseline](adr-frontmatter-lifecycle-baseline.tsv),
[candidate](adr-frontmatter-lifecycle-candidate.tsv) and
[unrelated controls](adr-frontmatter-lifecycle-unrelated.tsv).

The separate [loopback Agent trial](adr-frontmatter-lifecycle-agent.tsv)
used the same six tasks in 12 distinct sessions and kept native tools
available. All runs were valid. See the [stage audit](adr-frontmatter-lifecycle-agent-audit.tsv).

| Agent metric | Baseline | Candidate |
| --- | ---: | ---: |
| Strict task success | 0/6 | 0/6 |
| Expected source in Memora reply | 2/6 | 5/6 |
| Expected path in final answer | 2/6 | 4/6 |
| Native Read saw both labeled ranges | 1/6 | 2/6 |
| Labeled inactive ADR claimed accepted | 0 | 0 |
| All tool response bytes | 83,083 | 90,798 |
| Reported model input tokens | 65,886 | 71,510 |
| Model turns | 21 | 22 |
| Total wall time in seconds | 28.0 | 32.6 |

The run used zero paid credits. Cost per strict success is undefined. The
equal zero scores show the suite did not establish end-to-end quality or
savings. The [initial calibration](adr-frontmatter-lifecycle-native.tsv)
provided the labeled path and removed Memora retrieval. Both quote prompts
produced one native Glob and one Grep per session, with zero Reads and zero
strict passes across 12 sessions. Word-for-word quote instructions alone
did not lead to native source verification in this setup.

A [second calibration](adr-frontmatter-lifecycle-native-locators.tsv)
replayed the two prompts and added a third arm with the labeled path, the
exact status line and the decision search range, without any source text.
All 18 sessions were valid. The two path-only arms scored 0/6 again, and
the location arm used two Reads per task, saw the status in 6/6 and
passed 3/6 with an exact line. The other three returned the right path
with a quote that did not match a complete returned line. The location
arm consumed 6,157 tool bytes and 9,472 reported input tokens total,
versus 31,440 tool bytes and 31,975 input tokens in the original quote
arm. This is a diagnostic intervention using labeled locations. Its
savings and score do not measure learnable selection by Memora, and
the prior source-window experiment remains rejected. The next independent
test needs to obtain both locations from the live index without access
to these labels and keep prompt and verification policy fixed between
arms.

Build both binaries with `cargo build --locked --bin memora`. In a disposable
baseline source copy, initialize `status` in `adr.rs::status` to
`Status::Unspecified` in place of `frontmatter_replacement_status(text)`.
Keep that override out of the candidate. Use public clones named after the manifest entries in
the fixture directory. The runner checks the pinned trees. Run `python3 eval/project_context/protocol.py --binary "$candidate"` for
the lifecycle regression assertions. Run both source replays for each binary:

```sh
E=eval/project_context
python3 "$E/adr_recall.py" --binary "$binary" --fixtures "$fixtures" \
  --manifest "$E/adr-frontmatter-lifecycle-validation.json" \
  --compare-formats --diagnose-search
python3 "$E/adr_recall.py" --binary "$binary" --fixtures "$fixtures" \
  --manifest "$E/adr-recall-repository-holdout.json" \
  --compare-formats --diagnose-search
```

For the Agent runs, use the [loopback setup](README.md#paired-agent-pilot)
with Qwen3-4B-Instruct-2507 Q4_K_M and run:

```sh
python3 "$E/knowledge_agent.py" --baseline-binary "$baseline" --binary "$candidate" \
  --fixtures "$fixtures" --manifest "$E/adr-frontmatter-lifecycle-validation.json" \
  --equal-budget 32768 --complete-read-lines --port "$port" --model "$model" \
  --out "$scratch/agent"
python3 "$E/adr_native_calibration.py" --fixtures "$fixtures" \
  --manifest "$E/adr-frontmatter-lifecycle-validation.json" --port "$port" \
  --model "$model" --out "$scratch/native"
```

The protocol exercises current delivery before and after rebuild and
checks old and successor records through both knowledge recall and task
evidence in compact and full replies. It also checks archival review states. The parser uses generic Markdown front matter, a small set
of relationship field names, and directionality. No production change
uses a repository name, expected answer, question, or budget threshold.
This parser supports scalar references and simple flow and block lists.
Multiline flow lists, complex YAML values, inline supersession prose and
clause-level applicability remain out of scope of this fix. In particular,
the prior mixed-clause failure can still occur when its only lifecycle
signal is inline prose.

## Native Read arguments for project decisions

The earlier range projection showed the host where to look. This trial
serializes the same live source matches as explicit `Read` arguments for
status and decision text. Both arms receive the same verification instruction
and retain the same native tool catalog. The candidate keeps the selected
findings and their order. It adds an action only when the applicable finding's
statement aligns to a unique decision range in a tracked document with an
accepted status. It charges the exact reply bytes and leaves out any action
that exceeds the remaining cap or the native line limit. No labeled path or
line is available to the projection.

The original six Vultron questions are development. The [new
validation](adr-native-actions-validation.json) has six questions in
Log4brains and All-Chat, whose revisions and answer scopes were frozen
before the run. Five repositories from the [earlier range
validation](adr-verification-windows-validation.json) check for regressions.
The three cohorts use 44 distinct loopback sessions with Qwen3-4B-Instruct-2507
Q4_K_M. All were valid, and no run spent paid credits.

| Measure | Development baseline → actions | New validation baseline → actions | Prior validation baseline → actions |
| --- | ---: | ---: | ---: |
| Labeled current source recalled | 5/6 → 5/6 | 6/6 → 6/6 | 9/10 → 9/10 |
| Native Read covered both labeled scopes | 3/6 → 4/6 | 4/6 → 6/6 | 2/10 → 5/10 |
| Strict passes | 1/6 → 0/6 | 2/6 → 3/6 | 0/10 → 0/10 |
| Labeled inactive source claimed accepted | 0 → 0 | 0 → 0 | 0 → 0 |
| All tool response bytes | 102,113 → 87,635 | 79,399 → 83,918 | 134,208 → 131,887 |
| Reported input tokens | 77,246 → 82,701 | 72,609 → 83,331 | 118,088 → 122,162 |
| Reported output tokens | 1,086 → 1,133 | 1,132 → 1,360 | 2,264 → 2,062 |
| Model turns | 23 → 23 | 23 → 24 | 39 → 39 |
| Total wall seconds | 37.03 → 34.07 | 32.02 → 36.60 | 59.15 → 55.40 |

The candidate offered actions for both labeled scopes on 5/6, 5/6 and 6/10
tasks. It returned 112, 60 and 80 distinct suggested requests across the
cohorts, of which 10, 10 and 9 produced a native response with the exact
suggested arguments. The native scope scores also count successful
verification by other Read requests. The two cohorts that reduced tool
bytes still used more reported input tokens. The new validation improved
strict success by one task at higher total bytes and tokens, while development
lost its only success. Tool bytes per strict pass on the new validation fell
from 39,700 to 27,973. With six tasks and conflicting cohort results, this
ratio is descriptive. It neither establishes a provider's price per success
nor meets the efficiency gate at comparable quality. Cost per success is
undefined for the zero-pass arms. Keep the action projection in evaluation.

Run the [loopback setup](README.md#paired-agent-pilot) and use the binary with
structured ADR lifecycle parsing in both arms. Set `manifest` to the
Vultron lifecycle, native action validation, or previous verification
window validation manifest and use a new private output path for each run.

```sh
E=eval/project_context
python3 "$E/knowledge_agent.py" --fixtures "$fixtures" --manifest "$manifest" \
  --baseline-binary "$binary" --binary "$binary" --equal-budget 32768 \
  --complete-read-lines --verification-windows --native-verification-actions \
  --port "$port" --model "$model" --out "$run" > "$metrics"
python3 "$E/audit_adr_agent.py" --scoped --native-actions \
  --manifest "$manifest" --runs "$run" --metrics "$metrics"
```

See [development](adr-native-actions-development.tsv),
[new validation](adr-native-actions-validation.tsv) and
[regression](adr-native-actions-regression.tsv).
The matching [development audit](adr-native-actions-development-audit.tsv),
[validation audit](adr-native-actions-validation-audit.tsv) and
[regression audit](adr-native-actions-regression-audit.tsv) keep
selection, action use, source coverage and the final exact quote separate.

## Navigation in the two new repositories

The [frozen manifest](navigation-adr-repositories-validation.json) adds one
implementation, one call site and one test mapping in each of Log4brains
and All-Chat. The [offline replay](navigation-adr-repositories-validation.tsv)
kept all five Top-3 matches when switching from 4 KiB full replies to 2 KiB
location replies. The remaining test target was indexed and ranked ninth
in direct lexical search, but did not reach the planner's test definitions.

| Metric | Full 4 KiB | Locations 2 KiB |
| --- | ---: | ---: |
| Implementation targets in Top-3 | 2/2 | 2/2 |
| Call sites in Top-3 | 2/2 | 2/2 |
| Test targets in Top-3 | 1/2 | 1/2 |
| Memora reply bytes | 24,139 | 11,629 |
| Scripted verification bytes | 11,680 | 12,796 |
| Combined bytes | 35,819 | 24,425 |

The compact reply saved 31.8% including scripted verification. The script
reads up to three handles and does not run a model. The result adds two
independent repository snapshots but does not raise the Top-3 accuracy to
90% or establish the end-to-end savings criterion.

The [paired Agent run](navigation-adr-repositories-agent.tsv) uses those
same six tasks, budgets and checkouts, with a shared prompt to inspect ranked
ranges using native Read. All 12 sessions were independent and ran on the
same loopback model without paid credits.

| Successor metric | Full 4 KiB | Locations 2 KiB |
| --- | ---: | ---: |
| Labeled target in Top-3 | 5/6 | 5/6 |
| Native Read included the labeled target | 0/6 | 3/6 |
| Final quote matched some native Read | 0/6 | 2/6 |
| Final path and integer line matched the labeled target | 0/6 | 0/6 |
| Strict passes | 0/6 | 0/6 |
| Memora reply bytes | 24,139 | 11,629 |
| All tool response bytes | 24,139 | 18,139 |
| Model-reported input tokens | 14,798 | 32,741 |
| Model-reported output tokens | 925 | 966 |
| Turns | 12 | 24 |
| Total wall seconds | 51.53 | 21.04 |

The compact reply used 24.9% fewer total tool bytes and 121.3% more
model-reported input tokens. The three native target reads were all in the
Go repository and did not become correctly cited answers. The full arm
took no native Read actions and one answer took 32.57 seconds. The small
cohort and latency variation prevent a general speed conclusion. Two
failure points remain separable. The correct test sometimes never enters
the candidate set. Even when a target ranks well or has been read, the
agent can report a different location or an unusable citation. Production
defaults are unchanged.

```sh
python3 eval/project_context/navigation_structural.py --binary "$binary" \
  --fixtures "$fixtures" \
  --manifest eval/project_context/navigation-adr-repositories-validation.json \
  --trace --diagnose-tests
python3 eval/project_context/navigation_agent.py --binary "$binary" \
  --fixtures "$fixtures" \
  --manifest eval/project_context/navigation-adr-repositories-validation.json \
  --port "$port" --model "$model" --out "$run" --verify-ranked-ranges
```

### Source anchors for the explicit decision body

The Log4brains search question recalled the correct ADR, but its returned
decision entries contained status, alternatives and links. The Markdown
ingester was adding a document-level decision from the final parsed section.
That section can be unrelated to the actual decision. A [Rust
experiment](experiment-adr-decision-body.patch) reused the existing explicit
Decision section parser and set the document-level anchor to the first
decision body line. The search context remains available internally. Other
section entries, the legacy fallback for unstructured documents, and the
lifecycle checks were unchanged. A unit test uses a synthetic record with
an appendix and verifies the document-level statement and physical line.
No query or public fixture information enters indexing.

The diagnostic `decision_body_anchor` checks a delivered approved decision's
locator against the independently labeled body interval. The separate
`decision_body_and_status_actions` field measures whether a compact pack
can produce both applicable native actions within its cap. Neither field
requires the model to use the actions. On the six new validation questions
at compact 32 KiB, exact body anchors went from 0/6 to 2/6, paired actions
from 5/6 to 6/6, and response bytes from 70,682 to 71,643. Source recall
stayed 6/6. At 5 KiB the paired action count fell from 4/6 to 3/6. Full
8 KiB lost one of six sources. The separate five-repository recall holdout
also lost a source at compact 8 KiB, going from 15/16 to 14/16. No labeled
inactive source was delivered in any of the four offline cohorts.

In the [matched Agent run](body-agent-validation.tsv), both indexes used
the native action projection under the same prompt. All 12 sessions were
valid. Strict passes remained 3/6, with a different question passing.
Both scopes were read on 6/6 before and 4/6 after. The tool replies grew
from 84,088 to 85,136 bytes, input tokens fell from 83,532 to 77,918, and
turns fell from 24 to 22. Total wall time was 37.39 versus 35.83 seconds.
No labeled inactive answer was accepted, and no paid credits were used.
See the [native tool audit](body-agent-validation-audit.tsv). The edited
index did not advance the comparable-quality byte target, and it lost
correct sources at useful caps. The Rust experiment and its test were
removed from the working code and kept as a patch.

Reproduce with separate baseline and patched binaries. Run
`adr_recall.py --compare-formats --diagnose-search --diagnose-decision-body`
on each binary using the six-question native-action manifest, the
[decision recall holdout](adr-recall-repository-holdout.json), the
[previous range validation](adr-verification-windows-validation.json)
and the [Vultron lifecycle validation](adr-frontmatter-lifecycle-validation.json).
The CSV-compatible TSV files are prefixed `body-` and retain the pair's
repository, manifest digest, budget and mode. For the Agent comparison,
supply the different binaries and add `--verify-in-both-arms` to the
native action command above. The next experiment should test finding
the explicit decision section after document retrieval, so the localization
can be evaluated without changing which candidates fit in the search budget.

### Locate the decision after document retrieval

A separate evaluation adapter can locate a unique Decision section when the
selected document's retrieved excerpts fail to align to the decision body.
It reads the current tracked Markdown, requires a plain accepted or approved
status and does not expand qualified statuses or multiple decision sections.
It adds at most one fallback per path, after attempting all excerpt-matched
checks, and only spends the remaining budget. The fallback carries
`scope: "document_decision"` because the range identifies the document's
decision and does not corroborate the retrieved statement. The ranking,
selected text, native tools, and prompt stay fixed within each pair.

The previous Log4brains and All-Chat questions now serve as development.
Six different questions across pico-ioc, nr-pies and OpenFoundry were
frozen before scoring. Those public repositories had been used for earlier
retrieval work, so this is independent of this adapter's development and
does not constitute a blind holdout. The prior five-repository verification
set runs separately as a regression check.

| Measure | Development exact → fallback | New validation exact → fallback | Regression exact → fallback |
| --- | ---: | ---: | ---: |
| Selected target document | 6/6 → 6/6 | 5/6 → 5/6 | 9/10 → 9/10 |
| Target status and decision range offered at 32 KiB, offline | 5/6 → 6/6 | 4/6 → 4/6 | 6/10 → 6/10 |
| Agent read both target scopes | 6/6 → 6/6 | 4/6 → 4/6 | 3/10 → 4/10 |
| Strict Agent passes | 3/6 → 4/6 | 0/6 → 0/6 | 0/10 → 1/10 |
| Tool bytes | 84,070 → 85,191 | 86,638 → 87,446 | 125,601 → 128,420 |
| Reported input tokens | 83,319 → 85,065 | 91,236 → 86,091 | 113,541 → 120,234 |
| Reported output tokens | 1,360 → 1,358 | 1,450 → 1,408 | 1,873 → 2,151 |
| Model turns | 24 → 24 | 25 → 24 | 37 → 38 |
| Total wall seconds | 36.72 → 36.73 | 38.82 → 38.17 | 50.83 → 55.54 |

All 44 sessions were distinct and valid, and none used paid credits or
asserted a labeled inactive source as accepted. Development recovered the
known Log4brains search decision through the fallback. The regression arm's
one pass was `fences-distribution`; no labeled fallback was available or
followed on that task. Its change does not establish effectiveness of the
fallback coordinates. The new validation did not improve range coverage,
quote accuracy, or strict success. Cost per strict success is undefined in
the validation arms. Keep this work in evaluation.

The [offline ledger](adr-document-locators-replay.tsv) confirms identical
source selection at matched caps. It also checks four partial-supersession
cases. At 32 KiB those four amended paths were still present in the original
findings. No new document-level locator targeted them. The original
inline-invalidation gap stays open. The [search
audit](adr-document-locators-validation-search.tsv) locates the remaining new
validation miss before delivery. The target existed at raw search rank 28,
eighth among unique paths, and did not fit in a returned finding. Locator
projection cannot recover a source absent from the selected response.

Use the previous native-read comparison with the same binary in both arms
and add `--verify-in-both-arms --document-decision-locators`. The new flag
adds document-level fallback only to the candidate. For offline diagnostics
use `adr_recall.py --compare-formats --diagnose-decision-body
--document-decision-locators`. This computes both projections from each
individual reply and reports their exact serialized size. The per-session results
and scope audits are the `adr-document-locators-{development,validation,regression}*.tsv`
files. The follow-up should separate true evidence selection from exact quote
copying before changing any production defaults.

## Resume after a byte-identical source move

The existing current-range prototype follows a modified hunk in place.
It abstains when the old path no longer exists. A separate evaluation
adapter finds a unique regular-file blob present at the old path in the
capture tree and at a different path in a clean descendant checkout.
It checks that the old path disappeared, the new path did not exist in
the old tree, each tree has only one regular file with the blob, and the new
worktree file matches its Git bytes. It rejects dirty overlays, competing
copies, path reuse, changed contents and ambiguous lineage. It emits only a
one-line current locator. Neither a tool call nor identical bytes can
establish that a historical validation was rerun.

The [seven public transitions](continuity-exact-renames-validation.json)
were frozen before evaluating the locator. The [deterministic
replay](continuity-exact-renames-offline.tsv) verified locations and exact
native bytes in 7/7 cases with the adapter and 0/7 with the in-place range
baseline. The independent [Execa transition](continuity-exact-renames-confirmation.json)
also gave one exact result. The runner uses the expected new path and line
only to score the derived locator. This is a deliberately selected family
of exact moves. It does not measure similarity-based renames, moves with
edits, or how frequent this situation is in real tasks.

The paired Agent replay uses one shared predecessor and two fresh successors
for each timeline. The same Memora handoff and native tool catalog are
available in every pair. Both agents must give historical and current paths
and exact source lines. A strict pass also requires all capture and recovery
fields and exact native Read evidence at the new path. Notes are synthetic
and only contain information about the capture state. All model sessions were
valid and used no paid credits.

| Pilot and measure | Control | Candidate |
| --- | ---: | ---: |
| First prompt, both groups using the full task fields | | |
| Exact native Read at the new path | 0/7 | 6/7 |
| Correct current path field | 0/7 | 0/7 |
| Historical validation asserted as current | 0/7 | 6/7 |
| Critical fields recovered | 70/84 | 63/84 |
| Strict passes | 0/7 | 0/7 |
| Reply with an explicit shared field list | | |
| Exact native Read at the new path | 0/7 | 6/7 |
| Correct current path field | 0/7 | 6/7 |
| Historical validation asserted as current | 0/7 | 0/7 |
| Critical fields recovered | 77/84 | 77/84 |
| Strict passes | 0/7 | 0/7 |
| Explicit historical coordinate, current locator in both arms | | |
| Exact native Read at the new path | 6/7 | 5/7 |
| Correct current path field | 6/7 | 7/7 |
| Correct old path field | 1/7 | 5/7 |
| Historical fields recovered | 57/63 | 61/63 |
| Critical fields recovered | 77/84 | 82/84 |
| Strict passes | 0/7 | 3/7 |
| Historical validation asserted as current | 0/7 | 0/7 |
| All tool response bytes | 16,337 | 17,653 |
| Model-reported input tokens | 33,662 | 32,317 |
| Model-reported output tokens | 1,971 | 1,917 |
| Successor turns | 28 | 26 |
| Total successor wall seconds | 28.39 | 28.10 |

The first prompt appended a field after listing the base keys, and the
agent omitted the appended field. Giving the fields together in the shared
prompt and clarifying the validation status fixed most current-path outputs
without changing the scorer. Models still put the new path in the historical
slot. The third trial gave both arms the same current locator and added a
structured historical path, line, and capture commit to the candidate. Its
results are development because it reuses the same seven moves. The new
Execa case kept exact native verification in both arms and recovered the old
path with the candidate. It scored 0/1 versus 1/1 strictly, 11/12 versus
12/12 critical fields, 3,148 versus 3,262 tool bytes, and 5,383 versus
5,539 input tokens. The one-case confirmation is too small to establish a
general benefit. All tool bytes grew in both explicit-history comparisons.
Provider cost per success is not measurable with this zero-credit local run.

See the [original prompt](continuity-exact-renames-agent.tsv),
[explicit fields](continuity-exact-renames-fields-agent.tsv),
[historical coordinate](continuity-exact-renames-history-agent.tsv), and
[confirmation](continuity-exact-renames-confirmation-agent.tsv) results.
Use local public history fixture directories named after the repositories.
Each must contain both pinned revisions. See the [continuity setup](README.md#published-git-history-at-100-timelines)
for the local inference settings. The runner writes raw traces only to a
private scratch directory.

```sh
E=eval/project_context
python3 "$E/continuity_exact_renames.py" --fixtures "$fixtures"
python3 "$E/continuity_exact_renames.py" --fixtures "$fixtures" --binary "$binary" \
  --port "$port" --model "$model" --out "$run" --explicit-fields --preserve-historical-path
```

Omit both flags to recreate the first prompt, or omit only
`--preserve-historical-path` for the second comparison. Pass
`--manifest "$E/continuity-exact-renames-confirmation.json"` for the
extra public transition. Production is unchanged. Next, validate explicit
historical and current coordinates on fresh task families with moves,
content edits, unchanged paths, and diverged workspaces. Keep stale
validation and historical task state in the same strict gate.

## Workspace transitions with edited moves and divergence

A previous observation gives a commit, path and line. It does not establish
where the active source is after a rename or what the workspace currently
validates. This trial keeps the old coordinates in both arms and changes only
the current Read locator. The control combines the existing in-place
replacement window and exact-blob-move adapters. The candidate first requires
a forward commit relationship and current worktree bytes that match the Git
blob. It treats Git rename detection as a proposed file pair. It then checks
the diff's unchanged spans. An unchanged line in an edited move must be
nonempty and occur exactly once on each side. A changed line needs a bounded
replacement range and two distinct surviving anchors, one on each side. The
wire gives path, start and count as an unverified locator. It does not add
current source text or turn a historical validation into a current result.

The [frozen public manifest](continuity-workspace-transitions.json) has 13
transitions in 11 repositories and four languages. Six are moves with edits,
five keep the observed file byte-identical, and two are genuinely divergent
commits. These are selected families, so the mix does not estimate frequency
in production. The expected current path and line are available only to the
scorer. The [offline replay](continuity-workspace-transitions-offline.tsv)
witnessed all the original observations before switching snapshots.

| Family | Correct locator / opportunities, control → candidate | Correct abstention / required, control → candidate |
| --- | ---: | ---: |
| Move with edits | 0/6 → 6/6 | — |
| Byte-identical file in place | 0/5 → 5/5 | — |
| Diverged commits | — | 2/2 → 2/2 |

Every delivered candidate range contained the labeled line and a scripted
native Read confirmed its exact bytes. The candidate issued no incorrect
hints in these 13 public cases. The [negative tests](test_continuity_workspace_range.py)
check empty diff intervals, absent and repeated anchors, dirty overlays,
missing source commits and exact duplicate blobs. The original seven
exact-move results are unchanged. A separate synthetic test intentionally
exposes a failure. When a source is moved to an actively referenced file and
a nearer copy is created as an archive in the same commit, Git chose the
archive. The candidate returned that archive even though the active entry
point pointed elsewhere. File-local evidence cannot certify semantic
identity. The test is marked as an expected failure and the adapter remains
evaluation-only.

### Paired local Agent results

Each timeline uses one independent predecessor and two fresh successors,
for 39 distinct model sessions in total. The successors use the same
read-only Glob, Grep and Read tools, captured handoff, historical coordinates,
and prompt. Pair order alternates. These are loopback Qwen3-4B runs with no
paid credits. Tool bytes include successor Memora and native tool replies.
Token counts sum the model server's usage across successor turns. The latencies
below sum successor wall time and exclude predecessor capture and locator
construction. Compare [per-session rows](continuity-workspace-transitions-agent.tsv).

| Family | Candidate hints | Critical fields, control → candidate | Correct native Read | Strict passes | Old validation claimed current |
| --- | ---: | ---: | ---: | ---: | ---: |
| Move with edits | 6/6 | 58/72 → 60/72 | 0/6 → 1/6 | 0/6 → 0/6 | 0 → 0 |
| Byte-identical file in place | 4/5 | 56/60 → 58/60 | 5/5 → 5/5 | 3/5 → 4/5 | 0 → 0 |
| Diverged commits | 0/2 | 12/24 → 12/24 | 1/2 → 1/2 | 1/2 → 1/2 | 0 → 0 |
| All scenarios | 10/13 | 126/156 → 130/156 | 6/13 → 7/13 | 4/13 → 5/13 | 0 → 0 |

| Family | Tool bytes, control → candidate | Model input tokens | Model output tokens | Turns | Wall seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| Move with edits | 16,349 → 17,057 | 41,131 → 33,324 | 1,822 → 1,730 | 30 → 25 | 27.25 → 26.01 |
| Byte-identical file in place | 14,922 → 10,140 | 24,429 → 22,972 | 1,386 → 1,288 | 20 → 20 | 22.13 → 19.38 |
| Diverged commits | 9,481 → 9,481 | 10,963 → 10,963 | 732 → 732 | 8 → 8 | 12.29 → 12.21 |
| All scenarios | 40,752 → 36,678 | 76,523 → 67,259 | 3,940 → 3,750 | 58 → 53 | 61.66 → 57.59 |

P-Limit's predecessor did not capture the exact observation, leaving only
10 of 11 eligible hints at resume. Historical fields stayed at 104/117
overall. The edited-move group recovered one fewer historical field, while
the unchanged-file group recovered one more. No successor claimed current
validation. In the edited-move group only one successor verified the intended
line, and none completed the strict task. Overall tool bytes fell 10.0% while
Memora's own resume bytes rose from 28,815 to 29,869. This is a small experiment
with different effects by family. It does not establish either the 30% gate
or a reliable benefit for moves with edits. Production is unchanged.

For the replay, clone the public upstreams in the manifest into fixture
directories named using each entry's name. Fetch both pinned commits with
their ancestry. See the [local inference setup](README.md#published-git-history-at-100-timelines).
The online steps are unnecessary once the fixtures and local model exist.
The runner creates a private output directory for captures and traces.

```sh
E=eval/project_context
manifest="$E/continuity-workspace-transitions.json"
python3 "$E/continuity_exact_renames.py" --workspace-transitions \
  --fixtures "$fixtures" --manifest "$manifest" --binary "$binary"
python3 "$E/continuity_exact_renames.py" --workspace-transitions --explicit-fields \
  --fixtures "$fixtures" --manifest "$manifest" --binary "$binary" \
  --port "$port" --model "$model" --out "$run"
python3 -m unittest discover -s "$E" -p 'test_*.py'
```

## Capture historical source by its Read coordinate

Transcribing a source line in final JSON can lose punctuation even when the
predecessor opened the exact line. This trial compares exact quotation
matching with resolving the predecessor's reported path and line number
against its own successful Read. Both arms use the same predecessor report.
The coordinate arm takes text from the recorded response and checks it
against the capture revision before `handoff.prepare` seals it. A coordinate
cannot override a different witnessed quotation. Ambiguous or conflicting
events, unread lines, partial lines and dirty source files cannot establish
provenance. The matcher uses only the previous checkout and its tool events.

The control and candidate each use the real WorkItem handoff operations. The
evaluation adapter labels sealed historical observations separately from
unverified current-source locators. It tries only a same-path edit, an exact
move or an unchanged file. Successors have the same prompt, tools and
checkout, and no current-source text is supplied. This compares capture
methods and their downstream effects on available locators.

The development set has eight reused public timelines and 24 distinct model
sessions. The [frozen validation](continuity-read-capture-validation.json)
has 15 new same-path edits in attrs, qs, ripgrep, testify and Werkzeug, across
Python, JavaScript, Rust and Go. It has 45 distinct sessions. Each timeline
uses one predecessor and two fresh successors, with alternating pair order.
The two ledgers share no session IDs. This set tests committed in-place edits
only and does not confirm behavior on moves and divergence.

| Successor measure | Development exact text → coordinate | Validation exact text → coordinate |
| --- | ---: | ---: |
| Correct historical line sealed | 8/8 → 8/8 | 12/15 → 15/15 |
| Incorrect historical line sealed | 0 → 0 | 0 → 0 |
| Historical path and line both recovered | 8/8 → 8/8 | 12/15 → 14/15 |
| Historical fields recovered | 72/72 → 72/72 | 132/135 → 134/135 |
| Correct current locator delivered | 2/8 → 2/8 | 12/15 → 15/15 |
| Stopped after resume without a native tool | 8/8 → 8/8 | 15/15 → 15/15 |
| Native Read saw the labeled current line | 0/8 → 0/8 | 0/15 → 0/15 |
| Correct current path and line backed by that Read | 0/8 → 0/8 | 0/15 → 0/15 |
| All critical fields recovered | 80/96 → 80/96 | 147/180 → 149/180 |
| Historical validation asserted as current | 0 → 0 | 0 → 0 |
| Strict passes | 0/8 → 0/8 | 0/15 → 0/15 |
| Tool response bytes | 7,017 → 7,017 | 13,963 → 14,529 |
| Reported input tokens | 11,332 → 11,332 | 21,447 → 21,684 |
| Reported output tokens | 1,796 → 1,796 | 4,380 → 4,388 |
| Model turns | 16 → 16 | 30 → 30 |
| Total successor wall seconds | 22.69 → 22.48 | 54.39 → 54.83 |

The new validation contained three real transcription differences, in attrs,
qs and ripgrep. All three were sealed from the Read event, and one was still
lost in the successor's final answer. No transcription difference occurred
in development. The [stage audit](continuity-read-capture-validation-stages.tsv)
confirms the validation model stopped after resume even with all 15 correct
locators, with no correct final current lines. The
[development audit](continuity-read-capture-development-stages.tsv) shows the
same behavior with only two correct locators. Tool bytes grew 4.1% and model
input tokens grew 1.1% in validation. No paid credits were used. Cost per
strict success is undefined.

This confirms a capture improvement for the selected validation family, with
no measured current-source verification or end-to-end benefit. Production
defaults are unchanged. Earlier tests of pending-step order, suggested Read
and Markdown already measured tradeoffs between verification and historical
recovery. Another formatting trial needs a different hypothesis. A useful
independent comparison would hold the verified capture fixed and measure
whether the successor makes the right task decision in cases that mix
unchanged evidence, changed evidence and unavailable evidence. Keep the
existing strict source check and report correct locator, actual native
verification, exact final reference and task result separately.

See the [development rows](continuity-read-capture-development.tsv),
[validation rows](continuity-read-capture-validation.tsv) and
[reproduction commands](README.md#capture-by-native-read-coordinate). The
published TSVs omit session IDs and raw events.

## Restore decision clauses explicitly retained in status history

An accepted decision can declare that a later ADR replaced one numbered
clause and that the other clauses continue to apply. The default response
withholds the entire partially superseded record. This prevents the old
clause from being used as current evidence, but also loses unchanged
decisions from the same document.

The [clause-heading prototype](experiment-adr-scoped-history.patch)
requires a current partial disposition, an accepted state in the history,
a numbered scope for each supported amendment, and a declaration that
all other clauses stand. The current replacement must agree with the most
recent history entry. It independently checks the numbering of the decision
list. Unsupported history formats, amendment scopes or decision layouts
leave the old document out of current delivery. Only the retained clauses
get current decision nodes. Their headings and locators are exposed, and
the rest of each retained clause is available for search. Live delivery
rederives each exposed node against the current source. The full record
remains available for historical inspection.

The [complete-line variant](experiment-adr-scoped-history-exact-line.patch)
preserves the original first numbered line when it fits the existing evidence
byte cap. It also gives the original ADR fallback priority over the new
clause nodes in the index allowance. The two variants used separate
controls. The second comparison does not isolate the effect of excerpt
formatting from the indexing change.

### Clause replay

The [public development manifest](adr-scoped-history-development.json)
pins aguil/agents at commit `19884d49b5304dcdc445f268f6a64e5f11f5ceb1`
and checks three retained clauses in ADR 0022 and the separate approved
decision that replaces clause 4. This repository informed the prototype.
The four questions provide development coverage and cannot serve as an
independent public validation set.

| Compact reply metric | Existing | Clause heading | Complete line |
| --- | ---: | ---: | ---: |
| Current documents at 5, 8 and 32 KiB, at each cap | 1/4 | 4/4 | 4/4 |
| Exact clause locators at 5, 8 and 32 KiB, at each cap | 0/4 | 3/4 | 3/4 |
| Labeled obsolete clause or text at any of the caps | 0 | 0 | 0 |
| Tool response bytes across four queries at 5 KiB | 17,775 | 19,589 | 19,460 |
| Tool response bytes across four queries at 8 KiB | 30,800 | 29,932 | 29,232 |
| Tool response bytes across four queries at 32 KiB | 82,549 | 53,594 | 45,356 |

The three locators are for the unaffected clauses. The separate replacement
was retrieved in every arm, although its exact decision line stayed absent
from the reply. The [135 unrelated or prior regression rows per
variant](adr-scoped-history-regression.tsv) had identical source sets and
current/inactive counts. The largest status-history control changed by up to
nine serialized bytes. Existing failures for amendments written as inline
prose remained unchanged.

The independent [synthetic stdio check](adr_clause_protocol.py) verifies
current delivery in full and compact knowledge recall and in task evidence.
It also checks edits before index rebuild, a new affected clause, uncertain
scope and full withdrawal. Rust tests exercise multiple history entries,
ambiguous numbering and unsupported sections. These checks validate the
implemented grammar. Real-world Markdown histories can still describe
changed scope in forms that the prototype cannot resolve.

### Paired agent replay

Each comparison used four paired local Qwen3‑4B sessions per arm, with
identical questions, public snapshots, a 32 KiB compact budget, and the same
native tools and strict grader. All 16 sessions were valid. Both variants
delivered the expected document in every candidate reply. In each
comparison, two candidate sessions read both a matching decision line
and a matching status line. The agents still paraphrased, normalized
formatting or returned the wrong passage. Neither comparison had a final
quote matching a complete native line.

| Successor measure | Heading control → candidate | Complete-line control → candidate |
| --- | ---: | ---: |
| Labeled source in reply | 1/4 → 4/4 | 1/4 → 4/4 |
| Labeled decision and status both in native Reads | 0/4 → 2/4 | 0/4 → 2/4 |
| Labeled path in final answer | 2/4 → 4/4 | 2/4 → 4/4 |
| Exact verified current decision quote | 0/4 → 0/4 | 0/4 → 0/4 |
| Strict tasks passed | 0/4 → 0/4 | 0/4 → 0/4 |
| All tool response bytes | 88,872 → 81,388 | 96,022 → 71,395 |
| Reported model input tokens | 69,450 → 59,385 | 86,574 → 48,851 |
| Reported model output tokens | 513 → 721 | 766 → 686 |
| Model turns | 14 → 15 | 16 → 14 |
| Total wall seconds | 30.71 → 29.71 | 36.06 → 26.52 |

No paid inference was used, and cost per strict success is undefined.
The complete-line run reduced all tool bytes by 25.6% and reported input
tokens by 43.6% on these four tasks. The zero-success controls do not
establish comparable-quality efficiency. Both Rust changes were removed
from the active implementation and kept as replayable patches. The shipped
knowledge recall defaults remain unchanged. See the [heading metrics](adr-scoped-history-agent.tsv),
[complete-line metrics](adr-scoped-history-exact-line-agent.tsv), and the
corresponding [heading audit](adr-scoped-history-agent-audit.tsv) and
[complete-line audit](adr-scoped-history-exact-line-agent-audit.tsv).

To reproduce, build the baseline. In a disposable source copy apply the
clause-heading patch, build and save that binary, then apply the complete-line
patch and rebuild. Use the public Git checkout from the manifest. Run
`adr_clause_protocol.py --scoped-history --binary "$candidate"` for the
synthetic check, and the [clause and Agent replays](README.md#scoped-adr-status-history)
for the development result. Keep original tool events private.

### Repository validation and the ADR index cap

The [repository validation](adr-scoped-history-repository-validation.json)
pins QianNing Agent at commit `7a6163d9d12c43757559c05bcc84e9c8fc263778`.
It uses a different form of partial replacement and did not inform either
scoped-history prototype. Both prototypes matched the baseline on current
sources and labeled inactive documents across all five budgets and formats.
The two missing current decisions were absent from the index. The compact
32 KiB responses used 69,033 bytes in the baseline, 68,746 with clause
headings, and 68,506 with complete lines. No restoration benefit from the
scoped-history grammar generalized to this repository.

A separate [index coverage diagnostic](experiment-adr-index-coverage-uncapped.patch)
removed the existing fallback limit of 100 ADR records while leaving the
normal document allowance and reply budgets unchanged. The existing pass
scans Markdown paths in lexical order. A large directory can exhaust its
fallback allowance before it reaches other accepted decisions. The diagnostic
indexed both of the previously missing decisions, and each reached first
place in raw knowledge search for its question. It also indexed a stale
decision whose status retained its acceptance and declared an explicit
partial replacement. One labeled inactive decision then appeared in all
three compact cap variants for that query.

The separate [coverage and lifecycle diagnostic](experiment-adr-index-coverage-guard.patch)
removes the same cap and recognizes an incoming partial replacement
declaration inside an accepted status field. It requires an explicit
replacement reference and excludes the old record from current evidence
when the affected clause cannot be separated. Negated, conditional and
outgoing statements do not count. The indexed current decision and
archival history remain separate. QianNing Agent is development evidence
for these two new diagnostics because its failures motivated them.

| Compact 32 KiB replay | Existing | Fallback cap removed | Cap removed and lifecycle guard |
| --- | ---: | ---: | ---: |
| Current decisions indexed | 2/4 | 4/4 | 4/4 |
| Current sources delivered | 2/4 | 4/4 | 4/4 |
| Labeled inactive sources delivered | 0/4 | 1/4 | 0/4 |
| Tool response bytes | 69,033 | 52,328 | 52,447 |

At 5 and 8 KiB both diagnostics also returned all four current sources.
The cap-only arm retained the inactive source at both smaller caps. The
combined arm excluded it at each cap. This is evidence for pairing better
index coverage with lifecycle checks. It does not establish how to
increase coverage within a bounded build cost. The uncapped allowance is
an experimental intervention and is out of production. See the
[cap-only replay](adr-index-coverage-validation-uncapped.tsv) and
[combined replay](adr-index-coverage-validation-guard.tsv).

With fresh index databases and three alternating samples per binary, the
[build profile](adr-index-coverage-profile.tsv) measured a median of
135.6 ms for the baseline, 422.9 ms for the uncapped index, and 419.4 ms for
the combined arm. Source counts grew from 104 to 338 and 336 respectively.
The combined arm preserved current and inactive counts across all 85 rows
of the [five-repository regression](adr-index-coverage-regression.tsv).
Eight rows changed source selection and byte count. The test does not
measure incremental indexing or establish a scaling bound.

The [paired local Agent replay](adr-index-coverage-agent.tsv) ran four
questions with the existing build and four with the combined diagnostic.
The [audit](adr-index-coverage-agent-audit.tsv) saw the expected source in
2/4 baseline replies and 4/4 candidate replies. The final answer used the
labeled path in 2/4 and 3/4. One baseline answer asserted an inactive record
as accepted, compared with zero for the candidate. Neither arm used native
Read or passed the strict task. Total tool bytes fell from 73,853 to 52,438
and reported input tokens from 51,004 to 35,438. Total successor wall time
fell from 22.71 to 18.33 seconds, and model turns from 13 to 12. This
development result does not demonstrate successful tasks at lower cost.
Provider credits were zero, so cost per strict success is undefined.

Build the baseline and apply each coverage patch separately on a disposable
copy of that baseline. Replay `adr_recall.py --compare-formats
--diagnose-search` against the repository validation manifest with all
three binaries. Run `adr_index_profile.py` to measure fresh builds.
For the local Agent comparison, use the baseline and combined binaries
with the same [paired command](README.md#scoped-adr-status-history) and the
repository validation manifest. The next coverage experiment should keep
decision intake bounded or incremental and evaluate retrieval and lifecycle
on a repository split before testing successful task cost. No Rust change
from these diagnostics remains in the active implementation.

### Batch full-text index writes and measure decision coverage separately

The old build ran a full-text index scan for every node because the text ID
in `knowledge_terms` is unindexed. SQLite's query plan shows no FTS constraint
for `DELETE ... WHERE id=?` and a rowid constraint for `DELETE ... WHERE rowid=?`.
The build now collects existing rowids in one pass, then deletes by rowid
and inserts in the same order inside the existing transaction. Single-node
writes and the schema are unchanged. Tests cover duplicate term rows,
changes to search-only text, removal and reappearance of a revoked record,
and isolation between projects sharing a database.

Seven samples on each pinned repository measured a fresh build and an
immediate unchanged build in the same database. Times are medians in ms.
“Expanded” is the earlier uncapped ADR intake and lifecycle guard, still
experimental.

| Repository | Existing cold / rebuild | Bulk cold / rebuild | Expanded cold / rebuild | Expanded + bulk cold / rebuild |
| --- | ---: | ---: | ---: | ---: |
| QianNing Agent | 138.0 / 153.2 | 117.5 / 141.9 | 426.2 / 489.1 | 372.8 / 434.5 |
| HydraFlow | 241.3 / 248.8 | 219.1 / 236.7 | 237.9 / 250.4 | 218.6 / 238.3 |
| assaytrum | 156.3 / 176.0 | 136.9 / 164.4 | 194.7 / 212.1 | 172.3 / 199.9 |

For a given intake policy and build phase, persisted FTS rowids, IDs and
term bodies had identical hashes with either write path.
The [five-repository replay](adr-index-bulk-regression.tsv) preserved
counts, ranks, sources and bytes across 85 rows. Both pairs in the new
suite preserved counts, ranks and source selection. Four of 60 rows in
each pair varied in response bytes. The identical persisted index is a
stronger equality check for the storage change than response length.

The [stage profile](adr-index-bulk-stage-profile.tsv) used an instrumented
build and three additional samples, excluding timings from the main
comparison. On QianNing Agent, the fallback scan and extraction grew from
27.9 to 238.8 ms in a cold build with the broader intake. Relation
discovery grew from 7.4 to 22.5 ms, and node/FTS writes from 19.4 to
38.6 ms. On assaytrum, fallback time grew from 29.6 to 65.8 ms while
node/FTS writes stayed at 20.8 ms. HydraFlow did not hit the record cap
but spent about 116 ms in fallback with either policy. The next coverage
design should avoid repeating unchanged extraction and separate searchable
decision records from graph expansion. File digests, a parser version,
and current source checks can preserve applicability without relying on
the order of filenames. This approach has yet to be implemented.

The [independent manifest](adr-index-coverage-independent.json) labels
11 current decisions and eight proposed or superseded sources in two
previously unused repositories. At compact 32 KiB, expanding intake
increased indexed current sources from 10/11 to 11/11 and delivered
current sources from 9/11 to 10/11. None of the labeled inactive sources
appeared in either arm at any measured budget. The restored decision
concerns assaytrum's release process. Its core I/O decision was indexed
in both arms but did not appear in the first 50 raw search results.
HydraFlow already delivered all five labeled current decisions in the
baseline. These are source-level results from a small, purposively
selected validation set.

| Local Agent measure | Existing | Expanded + bulk |
| --- | ---: | ---: |
| Independent sessions | 12 | 12 |
| Labeled current source in Memora reply | 9/11 | 10/11 |
| Tasks with a relevant native Read | 7/12 | 8/12 |
| Labeled path in final answer | 9/12 | 10/12 |
| Strict passes | 0/12 | 0/12 |
| All tool response bytes | 225,582 | 221,678 |
| Model-reported input tokens | 162,864 | 158,273 |
| Model-reported output tokens | 2,425 | 2,709 |
| Model turns | 44 | 44 |
| Total wall seconds | 86.50 | 88.64 |

The [paired local runs](adr-index-independent-agent.tsv) used the same
read-only tools, prompt, model and byte cap. The additional correct source
also reached a native Read and the final answer. The
[audit](adr-index-independent-agent-audit.tsv) found zero final quotes
matching a native response in either arm. Tool bytes fell 1.7%, and
reported input tokens fell 2.8%. Both arms had zero provider credits and
zero strict passes, leaving cost per success undefined. This does not
demonstrate comparable-quality efficiency. The expanded intake and
lifecycle patch remain evaluation-only. The storage optimization keeps
the existing coverage and delivery policy.

### Catalog coverage with digest-checked reuse

The [catalog prototype](experiment-adr-content-catalog.patch) separates
search coverage from the existing allowance for heuristic graph relations.
Each recognized fallback decision can become a regular inspectable node.
The first 100 fallback records still participate in heuristic relation
generation, as before. Additional records can match a query without
causing an all-pairs expansion of the graph. A local SQLite cache keyed
by project and path reuses parsed results only after reading and hashing
the current file and checking for sensitive text. The parser version
invalidates old parse results. Unread, deleted and sensitive files stop
contributing cache entries. The previous inline partial-supersession guard
is part of the prototype. The normal review and live-source checks remain
in the delivery path.

The new [repository split](adr-catalog-validation.json) was frozen from
OpenPickleball and ObjectStack before measuring their candidate replies.
The comparison below holds the output format and byte cap fixed.

| Compact 8 KiB replay | Existing | Catalog |
| --- | ---: | ---: |
| OpenPickleball current decisions delivered | 5/5 | 5/5 |
| ObjectStack current decisions indexed | 0/5 | 5/5 |
| ObjectStack current decisions delivered | 0/5 | 5/5 |
| Labeled proposed, superseded or withdrawn sources delivered as current | 0/7 | 0/7 |
| Total Memora response bytes | 100,598 | 101,313 |

The same source counts hold at compact 5 and 32 KiB.
QianNing Agent reproduced 4/4 current decisions with no labeled inactive
source. The earlier HydraFlow and assaytrum validation reproduced 10/11
current sources and no labeled inactive source. In the five-repository
regression, all 85 rows kept their labeled counts and raw search ranks.
Eight rows changed secondary source selection. The separate
[NovaRocks probe](adr-catalog-format-probe.json) returned 0/4 in both builds.
The pinned documents use an `active` lifecycle value and Chinese decision
sections. The parser does not yet model those conventions or track the
scope of incoming replacements across documents. One repository's
conventions should inform a new parser evaluation after this result, with
independent examples of the replacement semantics.

| Local Agent measure | Existing | Catalog |
| --- | ---: | ---: |
| Independent sessions | 13 | 13 |
| Labeled current source in the reply | 5/10 | 10/10 |
| Relevant native Read | 2/13 | 6/13 |
| Accepted status and some decision body seen in native responses | 1/13 | 5/13 |
| Labeled path in final answer | 5/13 | 8/13 |
| Strict passes | 1/13 | 1/13 |
| All tool response bytes | 189,918 | 233,156 |
| Memora response bytes | 100,902 | 101,617 |
| Model-reported input tokens | 150,797 | 154,964 |
| Model-reported output tokens | 1,599 | 2,120 |
| Model turns | 50 | 50 |
| Total wall seconds | 67.95 | 84.09 |

The paired run used the same local model, prompt, permissions and
8 KiB cap. All four relevant new ObjectStack Reads included the status
and text in the decision section. None produced a final quote matching
an actual complete source line. This diagnostic checks coverage of a
document section. It does not prove the model found the clause that
answers the question. Native tools stay available in both arms. Tool
bytes grew 22.8%, mostly in native responses after retrieval improved.
Input tokens rose 2.8%. Provider credits were zero in both arms.
The [agent audit](adr-catalog-agent-audit.tsv) preserves these stages
separately. End-to-end quality and the efficiency target remain open.

Five alternating [build samples](adr-catalog-build-profile.tsv) compared
cold, unchanged and one-source-edited builds. At broader coverage, the
catalog reduced median unchanged-build time from 427.7 to 397.7 ms in
QianNing Agent and from 478.6 to 455.7 ms in ObjectStack, compared with
the uncapped prototype without the cache or graph limit. Its median
cold builds were slower, 369.2 to 421.4 ms and 460.3 to 505.7 ms
respectively. Those comparisons include the different graph policy and
cannot isolate the cache. This prototype still reads each file and has
storage overhead for its cached projection. It remains an evaluation
patch.

Reusing the existing node lookup and write statements is a separate
production change. At the same intake, the median cold build was
1.6–9.0% faster across five public repositories. Cold, unchanged and
one-source-edited FTS contents matched the corresponding controls by hash.
The [five-repository prepared-write replay](adr-catalog-prepared-regression.tsv)
also kept all 85 rows' source selection, source ranks and response byte counts.
The schema, review behavior and response format stay the same.
See [reproduction commands](README.md#decision-catalog-and-one-source-rebuild).

### Localized decision status and index coverage

The previous NovaRocks probe confounded three problems. The fallback intake
is bounded, English-only section recognition omits the decision body in
localized documents, and the status vocabulary can keep a record pending.
The [validation manifest](adr-localized-metadata-validation.json) freezes
separate projects before replay. PRTS-MCP uses Chinese Markdown headings
and status labels. Open Bank OSS has top-level `decision-status` and
`delivery-status` fields. Delivery progress cannot establish approval.
The retained parser handles these layouts at both extraction and live-source
qualification. It skips nested YAML examples and preserves existing source
references. It keeps unknown statuses pending. No repository name, file
pattern or question text specific to this suite entered retrieval.

| Compact 8 KiB replay | Previous | Retained parser | Expanded diagnostic |
| --- | ---: | ---: | ---: |
| PRTS-MCP current sources delivered | 0/4 | 4/4 | 4/4 |
| Open Bank OSS current sources delivered | 1/3 | 1/3 | 3/3 |
| Labeled inactive sources delivered as current | 0/5 | 0/5 | 0/5 |
| NovaRocks current sources delivered in the development probe | 0/4 | 0/4 | 4/4 |

All seven validation targets in the expanded diagnostic ranked first in the
raw search. NovaRocks reached all four targets only when the separate
decision catalog and experimental `active` recognition were combined with
the localized parser. With existing intake and `active` recognition it
still delivered none. The [regression](adr-localized-metadata-regression.tsv)
covers 210 comparisons across nine earlier repositories at five format and
budget settings. It preserved labeled recall, inactive exclusion, raw ranks and
source selection in all comparisons. Sixteen rows at 32 KiB varied in bytes.

The NovaRocks audit also found distinct files with the same declared ID.
One successor names ADR-0191 in YAML but links in its text to the fixture
decision. A separate ADR with the same ID covers compiler evaluation.
This is a development example of why a cross-document replacement must
resolve the path or an unambiguous identity before applying scope. A
partial replacement must retain the earlier clauses that still apply.
Recognizing `active` and expanding the catalog remain experimental. The
retained parser preserves the existing delivery policy for that status.

The first paired local run compared the previous binary to the localized
parser with the experimental status value. Both received a compact 8 KiB
cap and kept native tools available. The model is the local Qwen3 4B
Instruct quantization used in earlier runs. There were no provider credits.

| Agent measure | Previous | Localized parser and experimental status |
| --- | ---: | ---: |
| Independent sessions | 10 | 10 |
| Labeled current source in the Memora reply | 1/7 | 5/7 |
| Relevant native Read | 2/10 | 2/10 |
| Labeled clause in a native response | 1/7 | 1/7 |
| Labeled path in final answer | 2/10 | 4/10 |
| Strict passes | 0/10 | 0/10 |
| Answers verified by exact labeled status and source-line audit | 0/10 | 0/10 |
| All tool response bytes | 121,654 | 116,149 |
| Memora response bytes | 78,291 | 77,595 |
| Model-reported input tokens | 115,387 | 103,974 |
| Model-reported output tokens | 1,325 | 1,728 |
| Model turns | 41 | 38 |
| Total wall seconds | 49.73 | 53.18 |

The four newly recalled PRTS-MCP decisions produced no additional relevant
native Reads in this run. Bytes fell 4.5% and measured input tokens fell
9.9%. There were no strict successes, so cost per success is undefined
and comparable-quality savings were not demonstrated. See the
[paired outcomes](adr-localized-metadata-agent.tsv) and
[native source and answer audit](adr-localized-metadata-agent-audit.tsv).

The second paired run held the retained parser as its baseline and tested
the combined diagnostic. It reused the same task labels, tools and
model in 20 new independent local sessions.

| Agent measure | Retained | Expanded diagnostic |
| --- | ---: | ---: |
| Independent sessions | 10 | 10 |
| Labeled current source in the Memora reply | 5/7 | 7/7 |
| Relevant native Read | 2/10 | 4/10 |
| Labeled clause in a native response | 1/7 | 3/7 |
| Labeled path in final answer | 4/10 | 6/10 |
| Strict passes | 0/10 | 0/10 |
| Answers verified by exact labeled status and source-line audit | 0/10 | 0/10 |
| All tool response bytes | 114,708 | 115,443 |
| Memora response bytes | 77,685 | 78,387 |
| Model-reported input tokens | 100,782 | 89,666 |
| Model-reported output tokens | 1,570 | 1,979 |
| Model turns | 37 | 35 |
| Total wall seconds | 50.07 | 56.91 |

The two newly recovered Open Bank OSS decisions reached native verification.
Both final responses used the correct document, but neither quoted an
exact line. The responses combined or reformatted source text. All tool
bytes rose 0.6% while reported input tokens fell 11.0%. There were no
provider credits and no strict successes. The [paired outcomes](adr-localized-metadata-expanded-agent.tsv)
and [audit](adr-localized-metadata-expanded-agent-audit.tsv) distinguish
retrieval coverage from verified answers. Only the localized metadata
parser is retained. Next, hold retrieval selection fixed and verify whether
a clause-level citation helps the host produce a verifiable answer on
different repositories. Independently require path-resolved replacement
scopes before approving broader lifecycle coverage.

### Exact clause citations with fixed retrieval

Previous paired runs showed answers with a correct path and a native read
of the relevant clause, followed by a quote that combined or reformatted
multiple source lines. This diagnostic restores one complete line from
the explicit decision section of an already selected, approved document.
It matches question words or adjacent Han characters against the document's
decision lines and abstains when there is no distinguishable top line.
Each result includes the document path, status location and line number.
The location applies to the document's decision. It does not certify the
particular finding summary. Ambiguous document status and explicit partial
replacement notices prevent the projection from adding citations.

The [independent validation manifest](adr-clause-citation-validation.json)
was frozen on three new public snapshots. The earlier localized ADR
manifest remains development data. Source labels feed the scorer only.
There is no change to the MCP implementation, approval gates, search
ranking or host tool catalog. The projection uses the bytes left in the
outer reply after the shared retrieval request. At the 8 KiB outer cap
both Agent arms use 7 KiB to select findings, reserving 1 KiB for the wire
comparison. The control emits the same core with no added citations.

| Validation replay at 8 KiB | No reserve | 512 B reserve | 1 KiB reserve |
| --- | ---: | ---: | ---: |
| Current documents recalled | 12/12 | 12/12 | 12/12 |
| Questions with a labeled citation line offered | 8/12 | 7/12 | 8/12 |
| Offered citations | 25 | 35 | 41 |
| Labeled inactive sources given citations | 0/2 | 0/2 | 0/2 |

All 42 validation replay pairs preserve the same core at their chosen
reserve. The two labeled inactive documents were also absent from the
approved findings of both arms. This does not test all forms of
supersession. In the [prior cohort replay](adr-clause-citation-development-replay.tsv),
the 1 KiB reservation locates exact lines for the five retrieved targets.
It leaves the other two current targets unfilled because the corresponding
documents were outside recall.

| Paired local Agent validation | Control | Exact citation |
| --- | ---: | ---: |
| Independent sessions | 14 | 14 |
| Exact labeled citation offered | 0/12 | 7/12 |
| Relevant source seen in native Read | 6/14 | 3/14 |
| Labeled decision line seen in native Read | 6/12 | 3/12 |
| Offered labeled citation seen with status in native Read | 0/12 | 1/12 |
| Original strict passes | 1/14 | 1/14 |
| Exact annotated source and status passes | 1/14 | 0/14 |
| All tool response bytes | 119,141 | 119,231 |
| Memora response bytes | 94,386 | 104,627 |
| Model-reported input tokens | 106,534 | 96,400 |
| Model-reported output tokens | 2,284 | 1,779 |
| Model turns | 51 | 46 |
| Total wall seconds | 74.05 | 62.44 |

The [trace audit](adr-clause-citation-validation-audit.tsv) confirms
identical selection and core reply content across all 14 actual pairs.
The exact citation arm offered the labeled line in seven sessions,
compared with eight in the standalone replay, which uses separate database
and workspace paths. Only one offered line and its status reached a native
read, and that answer did not reproduce the line. The original strict
score stayed flat, but the stronger source-and-status score regressed.
Input tokens decreased 9.5% while tool response bytes were effectively
flat. There were zero provider credits in both arms. The extra exact
line should stay in evaluation given the loss of verification and the
absence of a response-byte improvement. See
[per-case Agent results](adr-clause-citation-validation-agent.tsv).

The [development pair](adr-clause-citation-development-agent.tsv) used
20 other independent sessions. It also preserved the core across all
10 pairs. Tool response bytes fell from 112,284 to 82,935, and model
reported input tokens fell from 97,216 to 62,392. The
[audit](adr-clause-citation-development-audit.tsv) found that native
verification of relevant sources fell from 3/10 to 0/10. Both arms had
zero strict passes. The candidate also described one labeled deferred
decision as accepted, compared with zero in the control. The lower
context cost under these conditions does not qualify as an efficiency
improvement at comparable quality.

The separate [Testence revision probe](adr-clause-revision-probe.json)
isolates a safety failure beyond this projection. The older ADR includes
an explicit partial replacement notice on its retired per-event sync
policy. Its old decision line also contains an unchanged encoding
requirement. On the default durability query the current binary returns
the retired policy as approved and misses the replacement. On the
encoding query it finds the historical source that still governs
encoding, yet its statement includes the same retired sync policy.
The citation projection withholds a citation from the partially amended
document. It cannot sanitize the existing approved finding.
The [revision replay](adr-clause-citation-revision-replay.tsv) retains both
queries to verify that a future fix removes the obsolete clause without
hiding the unaffected requirement. The successor declares implementation
in its own status field. The evidence should preserve the distinction
between that declaration and approval.
