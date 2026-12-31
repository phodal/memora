# Query grammar

`query-grammar.tsv` is generated offline. Its two columns are a surface form and a grammatical or graph label. It contains no benchmark prompts, expected paths, model completions or application-specific action sequences. The binary reads the compiled resource without a Python dependency.

## Inputs and attribution

The grammatical annotations are derived from the following [Universal Dependencies 2.16](https://universaldependencies.org/) training splits. The generated grammar and function-word list are shared under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). The transformation reduces token annotations to majority tags, then combines those tags with dictionary morphology. No treebank sentences are distributed here.

- [English EWT](https://github.com/UniversalDependencies/UD_English-EWT/tree/r2.16) by Silveira, Dozat, Manning, Schuster, Chi, Bauer, Connor, de Marneffe, Schneider, Bowman, Zhu, Galbraith, Bauer and collaborators.
- [Chinese GSDSimp](https://github.com/UniversalDependencies/UD_Chinese-GSDSimp/tree/r2.16) by Peng Qi and Koichi Yasuoka, derived from Chinese GSD.
- [ECDICT](https://github.com/skywind3000/ECDICT/tree/bc015ed2e24a7abef49fc6dbbb7fe32c1dadaf8b) supplies inflections and Chinese glosses. See [its MIT license](ECDICT-LICENSE). English roots use [Snowball](https://snowballstem.org/algorithms/english/stemmer.html) at generation time.

## Reproduction

Run from the repository root with the pinned ECDICT CSV at `$ECDICT`. The [generator](../../../scripts/build_query_grammar.py) checks the hashes of the requested inputs. The function-word and finite-verb lists use only the two treebanks. The task tables are compiled into the CLI.

```sh
dir=$(mktemp -d)
for pair in English-EWT/en_ewt-ud-train Chinese-GSDSimp/zh_gsdsimp-ud-train; do
  curl -fsSL "https://raw.githubusercontent.com/UniversalDependencies/UD_${pair%/*}/r2.16/${pair#*/}.conllu" -o "$dir/${pair#*/}.conllu"
done
uv run --no-project --with snowballstemmer==3.0.1 python -B scripts/build_query_grammar.py "$dir" "$ECDICT" > "$dir/generated.tsv"
cmp "$dir/generated.tsv" crates/code/data/query-grammar.tsv
uv run --no-project --with snowballstemmer==3.0.1 python -B scripts/build_query_grammar.py "$dir" "$ECDICT" --function-words > "$dir/words.txt"
cmp "$dir/words.txt" crates/code/data/function-words.txt
uv run --no-project --with snowballstemmer==3.0.1 python -B scripts/build_query_grammar.py "$dir" "$ECDICT" --finite-verbs > "$dir/verbs.txt"
cmp "$dir/verbs.txt" crates/code/data/finite-verbs.txt
raw=https://raw.githubusercontent.com
curl -fsSL "$raw/edvardsr/cc-cedict/ee762cc50ceb279d891d503460eddec065be8668/data/dictionary.json" -o "$dir/cedict.json"
curl -fsSL "$raw/words/moby/62b916d83a13324094c16c0e7a0fe9c6c8caeb61/words.txt" -o "$dir/moby.txt"
curl -fsSL "$raw/git/git/v2.50.0/Documentation/git-bisect-lk2009.adoc" -o "$dir/git-bisect-lk2009.adoc"
curl -fsSL "$raw/torvalds/linux/v6.12/Documentation/admin-guide/reporting-regressions.rst" -o "$dir/reporting-regressions.rst"
for n in 0008 0387; do
  curl -fsSL "$raw/python/peps/d4e9da7d3c2412dcafc583e93f0f0b52f57fe8c2/peps/pep-$n.rst" -o "$dir/pep-$n.rst"
done
uv run --no-project --with snowballstemmer==3.0.1 python -B scripts/build_query_grammar.py "$dir" "$ECDICT" --task-roles "$dir" > "$dir/tasks.tsv"
cmp "$dir/tasks.tsv" crates/runtime/data/task-roles.tsv
```

## Interpretation and limits

The generator counts annotated negation, interrogatives, auxiliaries, coordinating conjunctions, adpositions, classifiers and relative markers. It requires a majority over all uses, with repeated observations except for interrogatives. English and Chinese share seven graph concepts specified by the generator. The compiler also checks preposition definitions for negative glosses, learns the modal plural suffix, and aligns active and passive technical compounds with the same noun. Passive auxiliaries and nominalizing suffixes help distinguish the caller from the callee. The graph uses these concepts to infer test, implementation, caller and impact requests. An isolated call verb has no inherent direction.

During search the parser matches complete Latin tokens and the longest known Han form. A projected question can select a span in the original query, preserving quoted symbols. A negated mention does not cancel a positive mention in another clause. Within test results the excluded modifier can lower the preference for a matching path, while preserving evidence for inspection. A relative marker can close a negated predicate, while a negated modal may still govern the object. These are approximations. A surface form can have multiple syntactic roles, and long-distance negation, nested questions and unobserved paraphrases remain ambiguous. The grammar is used for ranking only. It cannot establish a source dependency.

## Source roles

[source-roles.tsv](source-roles.tsv) records the repository conventions used by the source prior. A field ending in a slash matches a complete directory component. A field beginning with a dot matches a filename suffix. The first field names the role. The generator reads the same table as the Rust matcher. It starts with role names and directory names, then uses ECDICT to recover noun forms, computing senses and Chinese glosses. A related noun must share a translation with the seed and use it in its definition. For compounds without a computing gloss, the compiler accepts a head when both parts occur in the UD training data. Ambiguous labels are discarded and existing grammatical or graph tags take precedence.

These conventions and the seven graph concepts remain explicit assumptions. The generated vocabulary has gaps. A request containing only a synonym such as “minified” or “打包” may no longer select artifacts. A word like “generated” can refer to a runtime operation. An exact file reference applies only to that path. A basename can nominate symbols when it resolves to one indexed file in the project. Paths in Markdown code blocks, quotes and link targets do not nominate files. A single supported path in inline code can nominate a file, including a Unicode name. In ordinary text, Han characters delimit paths to avoid consuming the surrounding sentence. Use inline code for a path containing Han characters.


## Function words

[function-words.txt](function-words.txt) is a lexical filter derived separately for each training language. Among alphabetic forms, count auxiliaries, coordinating conjunctions, determiners, case markers, clause markers and interrogatives. Require a strict majority of grammatical uses, then keep forms whose grammatical count exceeds the mean among these majority forms. A majority of interrogative uses also qualifies a form regardless of frequency. This can retain rare spellings and may miss unannotated question forms.

The full-text query protects parts of compound identifiers, qualified names, calls and backtick-delimited tokens. If filtering would empty the lexical query, it falls back to the original normalized tokens. The grammar and relational analysis still see the prose before filtering. The filter uses exact normalized tokens, so a Han bigram spanning a word boundary can survive.

## Task evidence

The [task role table](../../runtime/data/task-roles.tsv) maps each surface form to an evidence mode and a grammatical role. Its seed concepts are the protocol modes `why` and `should` and their evidence types `history` and `rule`. The generator uses the pinned treebanks and ECDICT above. Additional sources supply evidence for the following transformations.

- [CC-CEDICT contributors](https://www.mdbg.net/chinese/dictionary?page=cc-cedict), [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), via the [JSON export](https://github.com/edvardsr/cc-cedict/tree/ee762cc50ceb279d891d503460eddec065be8668). Reverse translations corroborate modal and noun senses. The generated lists are shared under CC BY-SA 4.0.
- [PEP 8](https://peps.python.org/pep-0008/) and [PEP 387](https://peps.python.org/pep-0387/) contribute guideline heading terms. Require noun usage, agreement with the [Moby and OpenOffice thesaurus](https://github.com/words/moby/tree/62b916d83a13324094c16c0e7a0fe9c6c8caeb61) on the normative seeds, and a reciprocal translation or a computing gloss matching a noun sense.
- Christian Couder’s [Fighting regressions with git bisect](https://github.com/git/git/blob/v2.50.0/Documentation/git-bisect-lk2009.adoc) and The Linux kernel developers’ [Reporting regressions](https://git.kernel.org/pub/scm/linux/kernel/git/torvalds/linux.git/plain/Documentation/admin-guide/reporting-regressions.rst?h=v6.12) ([CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)) supply intersecting title terms and participles found in sentences mentioning commits. Require a computing gloss for title nouns and majority past-tense or participial use for the verbs.

Explicit hints take precedence. Automatic mode selection reads affirmative prose without restoring code names. A singular noun followed by another open-class word may be a modifier. A grammatical boundary or a [finite verb](finite-verbs.txt) supports a noun reading. Finite forms need repeated observations and a strict majority in the training data. Conflicting evidence falls back to neutral order.

The source selection and grammatical tests are engineering choices informed by the old positive and negative examples. The tables contain no benchmark questions. This is a lexical classifier with limited context. Unseen verbs can suppress a genuine request, ambiguous terms can still switch modes, and the heuristic for singular nouns does not apply to plurals. The English and Chinese resources differ in coverage.

## Software term table

`software-terms.tsv` is generated by `scripts/build_software_terms.py` from the
same pinned ECDICT CSV and CC-CEDICT JSON used in the reproduction steps above. It keeps computing
senses and independently corroborated technical glosses only. It contains no
repository paths, benchmark questions, expected answers or product names.

```sh
uv run --no-project python -B scripts/build_software_terms.py \
  "$ECDICT" "$dir/cedict.json" > "$dir/software-terms.tsv"
cmp "$dir/software-terms.tsv" crates/code/data/software-terms.tsv
```

The generator checks both SHA-256 revisions before writing the table. The
runtime scans the whole request and deduplicates glosses within the 4096-byte
query budget. Software senses and the full vocabulary are searched separately
when they differ. Compact context also preserves repetition and adjacent
concepts in the original question when scoring function bodies.
