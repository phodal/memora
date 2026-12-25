# Progressive symbol retention

This experiment checks whether a larger `code.task` response can keep complete
symbols that were present in a smaller response. It uses the captured 240
CodeSearchNet questions in `target/csn-230`, with the existing Top 12 search
hits and the captured native 2 KB and 4 KB JSON responses.

Run the wire-level simulation with:

```sh
python3 eval/context_budget/progressive_symbols.py --output-dir eval/context_budget/results
```

The simulation first reserves complete candidates from both captured responses
in search order. It then fills available bytes with non-overlapping ranges from
the 4 KB response. Sizes include the JSON envelope and `used_bytes` field. The
script checks the recorded wire sizes before computing any result. The TSVs in
`results/` contain per-question and per-repository measurements.

## Results

| Measure | 2 KB capture | 4 KB capture | Offline union simulation |
|---|---:|---:|---:|
| Complete retrieved symbols among Top 12 | 389 | 798 | 824 |
| All nonblank lines of the labeled function present | 146 / 240 | 190 / 240 | 191 / 240 |
| Auggie text prefix with all labeled nonblank lines present | 73 / 240 | 122 / 240 | — |
| Queries whose selected ranges changed | — | — | 194 / 240 |

The simulation restores 26 complete candidates that appear in the 2 KB capture
and disappear from the 4 KB capture. It retains every complete candidate from
either capture and introduces no candidate loss in this recorded candidate
view. One additional labeled function becomes fully covered. The mean response
size is 4,057.4 bytes for the captured 4 KB responses and 4,044.1 bytes for the
simulation. Mean covered source lines increase from 77.9 to 78.3.

| Repository | Complete symbols at 2 KB | at 4 KB | simulated | Labeled function complete at 2 KB | at 4 KB | simulated |
|---|---:|---:|---:|---:|---:|---:|
| Airflow development split | 71 | 160 | 165 | 34 / 48 | 38 / 48 | 39 / 48 |
| Pylint blind split | 90 | 164 | 170 | 37 / 48 | 44 / 48 | 44 / 48 |
| Badger | 51 | 90 | 92 | 13 / 24 | 14 / 24 | 14 / 24 |
| Node.js driver | 48 | 89 | 92 | 14 / 24 | 16 / 24 | 16 / 24 |
| librosa | 32 | 64 | 69 | 11 / 24 | 18 / 24 | 18 / 24 |
| Pannellum | 23 | 75 | 76 | 4 / 24 | 20 / 24 | 20 / 24 |
| Qiskit | 38 | 82 | 83 | 19 / 24 | 21 / 24 | 21 / 24 |
| Raft | 36 | 74 | 77 | 13 / 24 | 19 / 24 | 19 / 24 |

## Production MCP replay

The modified Rust MCP path was replayed on all 240 questions with lexical
retrieval and native 2 KB and 4 KB byte limits. Every response was checked
against `used_bytes`, non-redacted source rows were checked against the
checkout, and duplicate coordinates were rejected. Auggie was measured as a
complete-line UTF-8 byte prefix of its saved response for the same question.

| Budget | Baseline complete | Current complete | Gained | Lost | Target lines baseline → current | Auggie prefix complete |
|---|---:|---:|---:|---:|---:|---:|
| 2 KB | 84 / 240 | 89 / 240 | 5 | 0 | 904 → 940 / 2,689 | 73 / 240 |
| 4 KB | 141 / 240 | 145 / 240 | 4 | 0 | 1,606 → 1,633 / 2,689 | 122 / 240 |

The baseline was built from commit `536b3d2` with the same pre-existing local
`rerank.rs` file as the current build. The current run includes the progressive
budget changes in `definitions.rs` and `task.rs`, plus the current line-level
redaction fix in navigation. The aggregate is therefore a combined result and
does not isolate the contribution of either change. Both builds used the same
captured database copies, lexical mode, question order, and byte limits. The
paired per-question results are in `results/paired-lexical-details.tsv`.

At 2 KB, five questions gained labeled lines and none lost any. At 4 KB, four
questions gained labeled lines and none lost any. Total visible labeled lines
increased by 36 at 2 KB and 27 at 4 KB. These are combined results for
progressive symbol retention and line-level redaction. A separate ablation is
needed to isolate each change, and a new blind set is needed to test the
selection policy.

| Repository | 2 KB baseline → current | 4 KB baseline → current |
|---|---:|---:|
| Airflow development split | 22 → 25 / 48 | 31 → 33 / 48 |
| Pylint blind split | 28 → 28 / 48 | 35 → 36 / 48 |
| Badger | 5 → 6 / 24 | 9 → 9 / 24 |
| Node.js driver | 7 → 7 / 24 | 8 → 9 / 24 |
| librosa | 3 → 3 / 24 | 16 → 16 / 24 |
| Pannellum | 4 → 4 / 24 | 19 → 19 / 24 |
| Qiskit | 9 → 10 / 24 | 12 → 12 / 24 |
| Raft | 6 → 6 / 24 | 11 → 11 / 24 |

## Return format comparison

The actual current Memora responses and saved Auggie responses were compared
for the same 240 questions at 2 KB and 4 KB. Memora was replayed through its
lexical MCP path. Auggie was measured as a UTF-8 byte prefix of its saved text
response. Both sides were normalized into source rows, paths, and contiguous
fragments. Source-byte share counts decoded source text plus one line break per
row. The detailed records and repository summaries are in
[`format-comparison-details.tsv`](results/format-comparison-details.tsv) and
[`format-comparison-summary.tsv`](results/format-comparison-summary.tsv).

| Budget | Memora mean rows | Auggie mean rows | Memora mean files | Auggie mean files | Memora mean fragments | Auggie mean fragments | Memora source share | Auggie source share | Complete labeled functions |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 2 KB | 34.6 | 64.6 | 3.48 | 1.16 | 5.25 | 1.63 | 51.3% | 72.4% | 89 / 240 vs 73 / 240 |
| 4 KB | 79.7 | 127.9 | 5.55 | 1.65 | 9.73 | 2.77 | 58.9% | 74.7% | 145 / 240 vs 122 / 240 |

The paired median difference in visible rows was 24 more for Auggie at 2 KB
and 40 more at 4 KB. Memora usually spread its response across more files and
more disjoint ranges. Auggie usually packed longer sections from fewer files.
Both response shape and retrieval strategy contribute to this result.

Memora returns a JSON object with workspace and revision metadata, intent,
budget and omission counts, then an `evidence` array. Each source record has a
path, start and end lines, excerpt, source kind, and compact handle. Auggie
returns plain text with an introductory sentence, `Path:` headings, and
numbered source lines. Its fixed byte prefix ended inside a line in 234 of 240
responses at 2 KB and 235 of 240 at 4 KB. The comparison counted complete
numbered lines in those prefixes. Mean row counts include empty excerpt lines.
Memora responses remained valid JSON and within the requested byte limit.

The comparison describes the combined effects of response encoding and
retrieval. Memora used lexical retrieval while saved Auggie responses came
from its normal `codebase-retrieval` path. Equal byte limits do not imply equal
token capacity. These measurements describe returned context shape and labeled
source coverage, not downstream answer quality.

The Airflow `get_tunnel` case also confirms the sensitive-line fix. The
baseline rejected the file because its implementation contains `ssh_password=`.
The current 2 KB and 4 KB responses both include the complete labeled function
at `airflow/contrib/hooks/ssh_hook.py:20-29`; the matching line is rendered as
`[redacted]`. The complete returned range is lines 19-30, including the blank
line before the definition. Wire sizes were 2,009 and 4,083 bytes.

Current mean response sizes are 2,014.4 and 4,054.7 bytes. Mean returned
source lines are 34.6 and 79.7. Current completeness is higher than the saved
Auggie text prefixes in this set, though the retrieval modes differ: Memora
was replayed with lexical retrieval, while the saved Auggie responses came
from its normal `codebase-retrieval` path. These byte-limited coverage counts
do not measure answer quality or equal token capacity.

The older wire simulation uses a saved semantic-mode candidate list and
reaches 191 / 240 at 4 KB. It is a separate estimate and is not the result of
the lexical production replay above. A semantic-mode 240-question replay is
still needed to validate the offline estimate against that candidate set.

## Limits

- The saved candidate list contains at most 12 hits per question. Runtime
  planning can see a wider list, so these counts describe this saved candidate
  view rather than all available symbols.
- The offline simulation reuses serialized ranges from two captured responses.
  Production now re-renders the merged line selection against one verified
  task plan and measures its actual JSON and token costs. The simulation is
  therefore evidence that the candidate union can fit in the recorded
  responses, not an end-to-end measurement of the new Rust path.
- The Auggie number is a byte prefix of its saved text response. Memora's
  limit applies to its structured JSON response. Equal bytes do not imply
  equal token counts or equal source-only capacity.
- These questions are development and held-out evaluation data, not a fresh
  blind set. No answer-generation quality result is claimed.

The production path trials a window using half of the source budget remaining
after already selected non-source evidence. It records only declarations that
fit completely, merges those declarations with the final plan in candidate
order, and accepts each merged range only after measuring the real response.
Tests cover restoration of the original plan, preservation of current complete
symbols, and rollback when a complete union does not fit. The full lexical
MCP replay verifies budgets and source provenance across all 240 questions.
