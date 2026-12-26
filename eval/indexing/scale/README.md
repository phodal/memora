# Cold-start, RSS and query P95

Reproducible gate for a synthetic multi-file tree. The generator writes
independent source files; it does not reuse evaluation questions.

```sh
cargo build --release --locked --bin memora
python3 eval/indexing/scale/bench.py --binary target/release/memora --files 10000 --queries 40
```

`--files 400` is the CI smoke size. The 10k-file first-ready target is 5 seconds
for lexical readiness after `code-index`. Steady-state query P95 target is 80 ms
on a warm process. RSS is the peak resident set of the indexer and the query
process. Each CLI query currently includes process startup; compare P95 against
that overhead when reading the JSON.

Set `MEMORA_MAXSCORE=0` to measure the FTS5 fallback. Dense ANN is exercised
only when a local embedding service is configured; this script stays lexical
so it can run offline.
