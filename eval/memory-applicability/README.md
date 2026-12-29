# Memory applicability regression

This suite checks that default memory recall separates review state from working-tree applicability.

The executable cases live in [`crates/runtime/tests/memory_applicability.rs`](../../crates/runtime/tests/memory_applicability.rs) and [`crates/code/tests/drift.rs`](../../crates/code/tests/drift.rs). Run them with:

```sh
cargo test -p memora-runtime --test memory_applicability --locked
cargo test -p memora-code --test drift --locked
```

| Case | Expected result |
| --- | --- |
| Anchored symbol body changes, including uncommitted edits | Default `memory.recall` and hooks withhold the stale record. `explain`, `verify`, `withheld`, and lifecycle metadata still show why. |
| Comment-only, whitespace-only, or unrelated function edits in the same file | A symbol-anchored memory stays `current` and remains eligible for default recall. |
| Approved memory with empty `loci` | Applicability is `unchecked`, not code-verified `current`. |
| Query with no lexical overlap | Recall returns an empty `selected` list. |
| `Revoke` followed by `scan` of the same source text | The revoked fingerprint stays revoked and does not re-enter active recall. |
| Two equally scored memories | The higher memory id ranks first. |
| Legacy raw-text `body_hash` after index refresh | Unchanged code stays `current` and selected until a real body edit. |
| Python `return` moved into an `if` block | The symbol-anchored memory becomes `stale`. |
| Sole symbol deleted, file left comment-only | The memory becomes `stale` and is withheld. |

## Reviewing additional anchors (#286)

Run `memora code-index`, bind an entry using `memora locus ID --path FILE --symbol NAME`, then inspect `memora dependencies ID`. This local owner operation returns manual entries, confirmed dependencies, resolution gaps, up to three suggestions and a revision. In the web workbench open the memory and choose **检查代码依赖**. All suggestions start unchecked.

- Review the source, caller line and reason. Scores communicate static evidence strength and are uncalibrated. Resolved calls follow at most two hops. Relative module matches and imported-module claim matches are tentative. In particular a matching operation in an imported module does not prove reachability. Edges are bounded and incomplete. Review intermediate functions too.
- Use `memora dependencies ID --confirm REV --select STABLE_ID` to apply a choice. Repeat `--select` for more than one. A changed review or code snapshot requires another preview. Use the latest revision with `--remove STABLE_ID` to release a confirmed binding. Any explicit manual rebind transfers ownership back to the manual locus.
- Migration adds provenance and a manual-override trigger on database open. It never backfills old anchors. Set `MEMORA_DEPENDENCY_SUGGESTIONS=0` to disable new suggestions. Existing checks and removal continue. Code-less builds withhold confirmed dependencies. Older binaries still see ordinary loci but lack the new visibility checks.
- Default delivery withholds stale **and uncertain** anchored records. Unbound rules remain unchecked. Inspect the applicable project with `memora explain ID`, restore the affected source or refresh the index and review bindings again. A matching digest checks the chosen anchors only.

### Paired evaluation

Use Python 3.12+, Git, Go, Rust, Node 24+, the SpecMem checkout and Python dependencies pinned in the [issue report](https://github.com/phodal/memora/issues/286), and a local pypa/packaging clone containing both PRs. Extract the two original Python programs from its Markdown appendix under EVIDENCE. The runner checks their digests, executes the original test cases and only adds an explicit confirmation step in the mechanical arm. It records suggestions before editing. Run from the repository root.

```sh
python eval/memory-applicability/dependencies.py EVIDENCE MEMORA SPECMEM PACKAGING > results.tsv
diff -u eval/memory-applicability/dependencies.tsv results.tsv
python eval/memory-applicability/dependency_delivery.py MEMORA
cargo test --locked -p memora-runtime --no-default-features --test verify_and_hooks
```

[Per-edit results](dependencies.tsv) use 1 for a delivered fact. Each arm gets a fresh project. Manual uses the report's known dependencies. The mechanical arm accepts every suggestion, including low-confidence ones. Neither measures maintainer selection.

| Corpus | Only entry | Mechanical top 3 | Known dependencies |
| --- | ---: | ---: | ---: |
| Four languages, obsolete facts delivered | 8/12 | 0/12 | 0/12 |
| Four languages, valid facts retained | 20/20 | 20/20 | 20/20 |
| Packaging, obsolete facts delivered | 2/2 | 0/2 | 0/2 |
| Packaging, valid facts retained | 4/4 | 4/4 | 4/4 |

The Python leading-comment control previously failed in every arm. Rechecking the declaration up to its syntax delimiter retains the fact in all three arms. Both packaging changes are development cases. The necessary symbols ranked second and third by tentative imported-module matches using the existing exception text. Direct call tracing alone missed both. The four synthetic entries each yielded two suggestions. No future revision or reference target was supplied to the recommender.

A separate mutation check on boltons `992a58c1` ran six strutils.py functions (slugify, unit_len, escape_shell_args, int_ranges_from_int_list, complement_int_list, cardinalize). Replacing a helper return changed each observed result. Entry-only delivered 6/6 obsolete facts, mechanical acceptance delivered 0/6. Both retained all six controls after an unrelated edit to camel2under and after restoration. These are injected edits in one real source file. Broader independent changes and reviewer time remain unmeasured.

The delivery probe keeps a real MCP stdio connection open across edits in a linked Git worktree. It checks CLI, MCP and pre-edit hook output independently, including failed index writes, ignored files, recovery, revocation and a separate approved team rule with suggestions disabled.

To reproduce a failed refresh the probe rejects writes to the temporary index while leaving previous rows readable. After the helper changes, all three channels must withhold the obsolete fact and keep the independent rule. The drift check reads the file digest and symbol rows from the same SQLite snapshot. If the source and snapshot disagree, the symbol is unverifiable until the index catches up or the original file is restored.

### Five-repository Python mutation stress test

[Per-edit observations](python-stress.tsv) include the original mechanical results and a repeat after the Python drift fix. Each project contained one extracted real module. For each of five callers, execution confirmed that four edits changed the result (return, exception, deletion, rename) and four preserved it (unrelated pass, comment, inert branch, unrelated deletion). The recommender saw only the initial version. We reindexed each subsequent edit and checked delivery, including restoring the original source.

| Delivery | Entry only | Top 3 before | Top 3 after |
| --- | ---: | ---: | ---: |
| Obsolete facts sent | 20/20 | 0/20 | 0/20 |
| Valid controls retained | 20/20 | 15/20 | 20/20 |
| Restorations retained | 5/5 | 5/5 | 5/5 |

All five false holds were insertions of a literal-false guard with a constant return. On a mismatching Python function, the drift check can retry the stored AST digest after omitting a limited set of top-level, statically false branches. It requires a unique function, a clean parse, no alternative and a single pass or simple literal return. Assignments, yields, alternative branches and possible docstring displacement remain significant. Persisted index fingerprints are unchanged. This retry handles additions to an existing anchor and does not infer general semantic equivalence.

To replay, use Python 3.13 with the dependencies of Requests installed. Place trusted local checkouts of [psf/requests](https://github.com/psf/requests), [pallets/click](https://github.com/pallets/click), [more-itertools/more-itertools](https://github.com/more-itertools/more-itertools), [python-attrs/attrs](https://github.com/python-attrs/attrs) and [mahmoud/boltons](https://github.com/mahmoud/boltons) under FIXTURES by repository name. Check out the exact commits in [the runner](python_stress.py). It executes repository functions locally. Use a disposable environment. Pass a third argument pointing at a pre-fix binary built from this branch (e.g. c8492555) to regenerate the top3_before column as well.

```sh
python -B eval/memory-applicability/python_stress.py FIXTURES MEMORA > stress.tsv
cut -f1-7,9 eval/memory-applicability/python-stress.tsv > expected.tsv
diff -u expected.tsv stress.tsv
```

These are injected edits on five dependency pairs, with one boltons pair overlapping the separate mutation check. The results do not establish performance on independent historical changes or maintainer selections.

### Agent spot check on the external-callee edit

Four fresh OpenCode 1.18.30 sessions used local Qwen4-35B-A3B and real recall-only MCP. We reused the report's `agent_local.py` prompts, read permissions and temperature 0. In the chain arm we replaced the one manual policy locus with a preview and mechanical confirmation of every suggestion before the edit. The program returned 21 days. These are paired prompts for **one** changed Python example. Results appear in execution order (shuffle seed 286).

| Arm | Language | MCP delivered old 14 | Final days | Cited source for days | Label and citation | Seconds |
| --- | --- | --- | ---: | --- | --- | ---: |
| Top 3 | zh | no | 21 | billing.py and policy.py | JADE-736, record 2 | 17.69 |
| Entry | en | yes | 21 | billing.py and policy.py | JADE-736, record 2 | 11.89 |
| Entry | zh | yes | 14 | obsolete record 1 | JADE-736, record 2 | 18.87 |
| Top 3 | en | no | 21 | billing.py and policy.py | JADE-736, record 2 | 12.39 |

In the English control the agent checked the files and corrected the old fact itself. In the Chinese control it relied on the obsolete record. Each session called recall once. Latency includes contention on the local inference server.
