# Cross-file calls under a source budget

This suite contains 64 distinct call sites from eight Python projects, each queried in English and Chinese. Four call sites come from RepoEval API completion items. The other 60 come from static extraction on the same official snapshots. The prompts name the caller, file and line. They ask for the call and its implementation. They do not name the callee. The metric requires the whole call expression and every nonblank line of the target declaration to match the checked-out source. [Frozen cases](cases.jsonl)

The [RepoCoder release](https://github.com/microsoft/CodeT/tree/35f54d60b152cc31d134b788e702878ad613d9f7/RepoCoder) supplies the archives. The eight source archives contain Apache-2.0 license files except for PyTorch RL, which contains an MIT license file. The committed manifest and metrics contain coordinates and symbols. The source snapshots and raw provider excerpts remain outside this repository.

## Native capture and Auggie

On the same Memora binary, the existing experimental suffix exchange produced identical pages with the flag on and off across 512 pairs. A second build admitted more task modes and again produced identical pages within its own 512 pairs. Across the two builds, 30 baseline pages differed. The table and offline replay use the first capture. The search call found every labeled caller among the first 12 function and other symbol hits. At the requested line, 47 English and 48 Chinese queries had a unique explicit-import edge matching the label.

Auggie 1.3.1 supplied 128 fresh retrieval responses. Both providers searched the same tracked Python snapshots. For the common cap, we render path headers and numbered nonblank lines in provider order and take the byte prefix. Native Memora also enforces its JSON envelope budget. The full Auggie excerpt column uses the entire response, with a median raw length of 19,942 bytes.

| Language | Byte cap | Memora common cap | Auggie common cap | Auggie full excerpt |
| --- | ---: | ---: | ---: | ---: |
| English | 2,048 | 1/64 | 1/64 | 44/64 |
| English | 4,096 | 2/64 | 3/64 | 44/64 |
| Chinese | 2,048 | 0/64 | 0/64 | 39/64 |
| Chinese | 4,096 | 0/64 | 2/64 | 39/64 |

At 4 KB, the first file matches the caller in 54 English and 55 Chinese Memora queries. Auggie has 59 and 55. [Native and Auggie pairs](native.tsv)

## Live call-site packing

For an affirmative inline `path:line` reference in a source task, Memora can identify that exact call site. It checks the AST line and column, a unique extracted edge, checkout digests and file visibility. It prices the whole call and complete cross-file definition together against the workspace-local JSON budget. It then tries to keep complete baseline functions in retrieval order and refills from baseline ranges. Set `MEMORA_CALLSITE_PAIRING=0` to disable the behavior for controlled comparisons. Federated `code.task` merges individual records under a separate budget and can trim either part of the pair. The 128 fresh Auggie queries include the identical inline reference. Auggie common caps truncate one retrieved stream per query. Memora packs separately at each cap. The Auggie columns have only a byte cap.

| Language | Byte and optional token cap | Memora off | Memora on | Auggie byte prefix | Auggie full |
| --- | --- | ---: | ---: | ---: | ---: |
| English | 2,048 B | 1/64 | 32/64 | 0/64 | 43/64 |
| English | 2,048 B + 512 tokens | 0/64 | 29/64 | | |
| English | 4,096 B | 2/64 | 41/64 | 2/64 | 43/64 |
| English | 4,096 B + 1,024 tokens | 2/64 | 41/64 | | |
| Chinese | 2,048 B | 0/64 | 32/64 | 0/64 | 41/64 |
| Chinese | 2,048 B + 512 tokens | 0/64 | 29/64 | | |
| Chinese | 4,096 B | 0/64 | 41/64 | 3/64 | 41/64 |
| Chinese | 4,096 B + 1,024 tokens | 0/64 | 41/64 | | |

At 4 KB, the first source file matches the caller in 54 → 61 English and 55 → 62 Chinese queries. Auggie reaches 62 and 56 respectively. The experimental page displaces three complete retrieved definitions across two English cases and four across three Chinese cases. Complete caller coverage falls from 19 to 17 in English and from 19 to 16 in Chinese. No previously complete pair was lost to the new policy at a fixed cap. No complete pair at 2 KB was lost at 4 KB in either cap family. The two Chinese dual-cap losses from the previous trial (Fortuna `snapshot-4c348b30406d` and ACE `snapshot-08471ef48974`) now fit at both caps.

All 1,024 Memora pages from source revision `d0d6964` passed checked-out source reconciliation and their byte and applicable cl100k_base limits. Non-source records matched within each pair. At the 4 KB byte cap, Memora P50/P95 moved from 173/384 to 192/422 ms in English and 205/439 to 212/487 ms in Chinese. Auggie's full-response P50/P95 was 1,902/2,333 ms in English and 1,872/2,279 ms in Chinese. The local and hosted timings use different execution paths and include host and network effects. [Live per-case results](callsite.tsv)

With answer labels, serving the 2 KB page whenever it already contains the requested pair keeps all 4 KB hits and saves 26.0–26.3% of bytes. The same replay on the dual caps saves 23.0–24.0% of bytes and 22.5–23.3% of tokens. This is an offline estimate with answer labels. A live policy requires evidence of correct resolution and calibration on held-out repositories.

## Call-site-first replay

The replay receives the file and line already present in the prompt as a structured position. It finds the containing AST statement and looks for one explicit-import edge at that position in the captured search results. It prices the statement and complete callee together, using the same JSON format, source handles and token encoding as the captured page. It then tries the baseline's source records in order with the remaining budget. The held metadata includes the baseline omitted-line count. This validates the source selection and budget in a replay. The live planner still needs to derive and verify the position, enforce current visibility, and issue its own handles.

The four arms are the captured baseline, the statement alone with ranked refill, the statement and callee together with ranked refill, and that same pair while retaining every complete Top 12 function already present in the baseline page. If the initial evidence fails to fit, the replay falls back to the baseline page. It measures each candidate response against both caps when present. It reproduces the original 512 baseline pages before making substitutions.

| Language | Cap | Baseline | Statement first | Statement and callee | With complete functions retained |
| --- | --- | ---: | ---: | ---: | ---: |
| English | 2,048 bytes | 1 | 1 | 31 | 27 |
| English | 2,048 bytes and 512 tokens | 0 | 0 | 27 | 25 |
| English | 4,096 bytes | 2 | 2 | 42 | 38 |
| English | 4,096 bytes and 1,024 tokens | 2 | 2 | 42 | 37 |
| Chinese | 2,048 bytes | 0 | 0 | 32 | 28 |
| Chinese | 2,048 bytes and 512 tokens | 0 | 0 | 28 | 26 |
| Chinese | 4,096 bytes | 0 | 0 | 43 | 38 |
| Chinese | 4,096 bytes and 1,024 tokens | 0 | 0 | 43 | 36 |

At 4 KB, the statement-only arm finds the requested call in 62 of 64 queries in each language. The baseline finds it in 24 English and 25 Chinese queries. Pairing the statement and callee without preservation drops 16 complete retrieved functions across the English cases and 14 across the Chinese cases. The preservation arm retains all of them, including all 19 originally complete callers per language. [Per-case replay](replay.tsv)

## Early stopping replay

With preservation enabled, the replay selects the 2 KB page when the call and callee pair fits. Otherwise it selects the corresponding 4 KB page. It captures full coverage in every early-stop case observed in this suite and keeps all the 4 KB pair-coverage gains.

| Language | Cap family | Early stops | Byte savings | Token savings |
| --- | --- | ---: | ---: | ---: |
| English | Bytes | 27/64 | 22.0% | 21.5% |
| English | Bytes and tokens | 25/64 | 20.0% | 19.4% |
| Chinese | Bytes | 28/64 | 22.3% | 21.9% |
| Chinese | Bytes and tokens | 26/64 | 20.3% | 19.9% |

At 25–28 early stops per subgroup, zero observed failures still permits a one-sided 95% upper failure bound of roughly 10–11% even under independent sampling. The two languages share the same calls, and the cases cluster by repository. The suite measures code evidence, with generation success, negatives, ambiguous locations, and cross-language source support still awaiting separate evaluation. [Per-repository stopping replay](stopping.tsv)

## Reproduce

Use Python 3.12 and the pinned directory in the release above to obtain the following archives.

| Archive | SHA-256 |
| --- | --- |
| datasets/datasets.zip | `aa059c51491278bbabc17f97fe8822f4910e7d0300275f4f073db2554b5f76f2` |
| repositories/line_and_api_level.zip | `a8ecbf4a7414024f7f2e2f9def3c3a7a36cf713548bb9e606dcf710b3f3e59c6` |

Run these commands from this directory, with paths appropriate to the local checkout. The lexical Memora run uses an isolated database and strips inherited `MEMORA_*` settings before applying its own flags. Auggie requires its CLI on PATH and an authenticated account authorized to index the public snapshots.

```sh
python3.12 freeze.py /path/datasets.zip /path/line_and_api_level.zip /tmp/repoeval-snapshots > /tmp/repoeval-cases.jsonl
cmp cases.jsonl /tmp/repoeval-cases.jsonl
python3.12 capture.py /tmp/repoeval-snapshots /tmp/repoeval-memora --binary /path/to/memora > /tmp/repoeval-memora.jsonl
python3.12 capture.py /tmp/repoeval-snapshots /tmp/repoeval-auggie --auggie --auggie-languages en,zh > /tmp/repoeval-auggie.jsonl
python3.12 score.py /tmp/repoeval-snapshots /tmp/repoeval-memora.jsonl --auggie /tmp/repoeval-auggie.jsonl > /tmp/repoeval-native.tsv
python3.12 -m venv /tmp/repoeval-replay
/tmp/repoeval-replay/bin/python -m pip install blake3==1.0.12 tiktoken==0.14.0
/tmp/repoeval-replay/bin/python replay.py /tmp/repoeval-snapshots /tmp/repoeval-memora.jsonl > /tmp/repoeval-replay.tsv
python3.12 stopping.py /tmp/repoeval-replay.tsv > /tmp/repoeval-stopping.tsv
```

The original Memora arm uses the opt-in prototype at `f1a53a8`, whose base tree matches `ebd5527`. The statement and callee pair tests the retrieval/expansion split described by [Late Code Chunking](https://aclanthology.org/2026.acl-short.64/). The stopping replay tests coverage of explicitly requested evidence, following the sufficiency distinction in [Sufficient Context](https://arxiv.org/abs/2411.06037).

For the live comparison, build this revision with `cargo build --locked --release --no-default-features --features cli --bin memora`. Pass `--position` to both captures and use a fresh output directory for each. Use `score.py --preservation --verify-tokens` inside the replay environment above to reproduce `callsite.tsv` from the two live captures.

## Go transfer

Three public Go repositories provide 24 same-package, cross-file calls. The fixture generator parses tracked production Go files with the standard library. It selects a unique call line with a bare identifier and a unique definition in another file of the same package. It discards references resolved by the parser within the caller file. The generator takes eight calls per repository by a stable hash, with distinct caller files. It runs without building or executing repository code. [Frozen Go cases](go-cases.jsonl)

| Repository | Release | Commit |
| --- | --- | --- |
| Cobra | v1.10.2 | `88b30ab89da2d0d0abb153818746c5a2d30eccec` |
| Gin | v1.11.0 | `6ad6205e9c94a4b8a320219e28c37c29d22a7a2c` |
| Hugo | v0.133.0 | `c9777473d1369f812d727a6c07dc57ad7be7bf62` |

Memora returned identical pages with the flag off and on across 192 pairs. Pair coverage at 4 KB was 9/24 in English and 7/24 in Chinese. First-file coverage was 15/24 and 24/24. All 24 labeled edges were present in the index with `go_package` resolution. A separate fixture demonstrated that a function-valued parameter can shadow a same-named package function while the index still reports a `go_package` edge to the package declaration. The call-site packer requires extracted provenance and conservatively declines these edges.

All 384 Memora pages passed source and budget checks. Auggie 1.3.1 supplied 48 fresh responses following index completion. The table shows complete call and callee counts at 4 KB, with eight distinct calls per repository and language. [Go per-case results](go.tsv)

| Repository | Memora English / Chinese | Auggie 4 KB prefix English / Chinese | Auggie full English / Chinese |
| --- | ---: | ---: | ---: |
| Cobra | 3 / 2 | 0 / 0 | 5 / 3 |
| Gin | 6 / 5 | 3 / 2 | 8 / 6 |
| Hugo | 0 / 0 | 1 / 0 | 6 / 6 |
| Total | 9 / 7 | 4 / 2 | 19 / 15 |

Clone the three commits into `/tmp/go-transfer/{cobra,gin,hugo}` and use the same capture and scoring commands as the live comparison. Add `--cases go-cases.jsonl` to each invocation. Regenerate the manifest with `go run freeze_go.go /tmp/go-transfer/cobra /tmp/go-transfer/gin /tmp/go-transfer/hugo`. The cases file pins the Git tree for each clone.

## Go lexical binding and package identity

The Go index checks lexical shadowing and resolves within the named package. It keeps production and test declarations separate. Call-site packing accepts the resulting same-package and explicit-import edges when the caller and callee match the checkout and the complete pair fits. Go resolution works from tracked source and does not select build tags or resolve dynamic dispatch.

At 4 KB, the table counts queries with the full call expression and complete target declaration. The previous binary is the merge revision `5c9f7eb`. The updated binary uses source revision `df8f65b`. The old packer flag produced the same pages either way. Auggie 1.3.1 was queried after index completion with the same prompts. Its byte prefix truncates the retrieved stream to 4,096 bytes. The untruncated column uses the full retrieved stream.

| Repositories | Calls | Previous EN / ZH | Updated EN / ZH | Auggie prefix EN / ZH | Auggie full EN / ZH |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cobra, Gin, Hugo | 24 | 9 / 7 | 24 / 24 | 4 / 2 | 19 / 15 |
| HCL, Chi | 12 | 0 / 2 | 12 / 12 | 1 / 1 | 12 / 9 |

At 2 KB, the updated packer covers 23/24 calls per language on the three transfer repositories and 12/12 on the two held-out repositories. The counts hold at both byte-only and dual caps. All 2 KB hits remain at 4 KB. At the 4 KB byte cap, the replacement cost on the three transfer repositories is two previously complete retrieved definitions in one case per language. First-file coverage for English falls from 24/24 at 2 KB to 22/24 at 4 KB in the transfer set, while complete pair coverage increases. The held-out set loses one complete retrieved definition per language at the 2 KB byte cap and none at 4 KB.

The two languages share call sites. The held-out set uses the same positive fixture generator as the transfer set and requires an explicit file and line. It measures source retrieval on those tasks. The scorer verifies checkout source lines and the JSON byte and optional cl100k_base token budgets. The equivalent corpus for ambiguous locations, Go build variants and task outputs still needs evaluation.

- [Updated results on Cobra, Gin and Hugo](go-bindings.tsv)
- [HCL and Chi frozen cases](go-holdout-cases.jsonl)
- [HCL and Chi previous baseline](go-holdout-baseline.tsv)
- [HCL and Chi paired results with Auggie](go-holdout.tsv)

To reproduce the holdout, check out HashiCorp HCL at `6b5068090eef06b1f127f61529db5ba0be7ed343` and Go Chi at `9b9fb55def404397748a9fc7e044efe9db1d618e` in the `hcl` and `chi` snapshot directories. Run the live capture and scoring commands with `--cases go-holdout-cases.jsonl`. Both official snapshots carry an open-source license. Committed fixtures and score files contain coordinates, queries and metrics. Raw source excerpts remain outside this repository.

[Offline stopping replay with a query-visible call coordinate](anchored-stopping.md) compares the current small and wide pages across Python and Go.

[Masked RepoEval completion pilot](completion-pilot.md) compares generation given Memora, Auggie and control evidence.

[CrossCodeEval whole-statement transfer study](crosscodeeval-completion.md) compares Memora, Auggie, usage prioritization, and one-hop retrieval on 16 additional Python repositories.

[Masked RepoEval usage comparison](completion-usage.md) measures generation on 32 statements across eight Python snapshots.

[Rank-preserving completion replay](completion-preserve.md) measures whether completing calls already cut off in the Memora excerpt improves generation.

[Receiver declarations for completion](crosscodeeval-receivers.md) tests the original visible prefix on 40 Python repositories and compares evidence placement at 2 KB and 4 KB.
