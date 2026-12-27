# Paired retrieval evaluation

The published [paired rows](runs.tsv) and [local budget sweep](budgets.tsv) contain only numeric features, arm labels and metrics. The [analysis](../../analysis/session-memory-savings.md) describes the limits of transferring these results to real sessions.

## Running the experiment

Run from the repository root with Python 3.10+, Git, a release build and an authenticated Qoder CLI. The second Python command **spends Qoder credits**. Choose a new private output directory outside the source tree. The default sample reads uncompressed rollout files through December 25, 2026 by filename. The cutoff does not filter later events appended to those files. The file set can change as Codex archives logs.

```sh
out=$(mktemp -d)
python3 eval/session_pairs/sample.py > "$out/sample.json"
python3 eval/session_pairs/run.py "$out" --binary target/release/memora --end 100 --jobs 5
python3 eval/session_pairs/score.py "$out" > "$out/runs.tsv"
python3 eval/session_pairs/budgets.py "$out" --binary target/release/memora > "$out/budgets.tsv"
```

Only run.py contacts Qoder. Keep local events and temporary repositories private. For a fixed sample without any local logs, recreate the same inputs from the published numeric columns before running run.py in a new output directory.

```sh
python3 - <<'PY' > "$out/sample.json"
import csv, json
with open("eval/session_pairs/runs.tsv") as stream:
    rows = list(csv.DictReader(stream, delimiter="\t"))
print(json.dumps({"scenarios": [{k: int(row[k]) for k in ("depth", "files", "scale", "hops")}
                               for row in rows if row["arm"] == "A"]}))
PY
```

## Offline projection

Run `python3 eval/session_pairs/projection.py "$out"` against the original events and the matching runs.tsv beside the script. It does not contact Qoder. The [observed and projected byte counts](projection.tsv) keep all other tool results fixed. Selection follows direct calls in the synthetic Python snippets before checking the answer key. The kept column measures the original envelope after filtering records by path, without recomputing its counters. The excerpt and nav columns measure hypothetical compact JSON payloads without expansion handles. These are byte estimates only.

## Interpretation

- The sampler groups user rollouts by session ID and extracts literal shell commands heuristically. Dynamic wrappers may be missed. Compound calls include other output. Four bounded integers determine file count, depth, filler functions and chain length. Neither the original prompt nor any original file or command is passed to Qoder.
- A uses built-in retrieval. B adds guided context-only Memora with an isolated index. The prompt is identical and asks for Memora first when available. Odd pairs start with A, even pairs with B. Wall time excludes index construction.
- The score checks an ordered list of paths and one literal via regular expressions. It ignores punctuation and whitespace around identifiers. Repeated paths fail the strict check. The facts column allows repeats. Grounding requires each function signature and the literal in successful tool text. A pass also requires the expected model and catalog, successful completion, permitted tools and no permission denial. Errors recovered during a run count toward cost.
- The first_complete flag checks the exact two-line definition and return expression in each target file in the first successful code.task response. extra_reads counts later Read calls to those same files when that flag is set. tool_bytes sums UTF-8 tool result text including errors. It excludes schemas, requests, prompts, model output and re-sent history. ratio is the final Qoder usage field. first_ratio uses the first assistant usage record.
- The offline sweep uses the first successful query and the same indexed repository via the existing code.task benchmark server. It checks source coverage without rerunning the model. An extra record is one whose path is outside the known chain. The sweep cannot measure answer quality at a smaller budget.
