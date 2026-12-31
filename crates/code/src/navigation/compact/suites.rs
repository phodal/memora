//! Keep the original search ranking competitive with line-level hints.
//! Bound each scan to already verified test files, and avoid treating a
//! neighboring test's assertions as part of the matched example.
use super::{candidates::Seed, *};

fn title(line: &str) -> Option<&str> {
    let s = line.trim_start();
    if let Some(test) = s.strip_prefix("test(").or_else(|| s.strip_prefix("it(")) {
        let (title, _) = test.split_once(',')?;
        return Some(title);
    }
    s.strip_prefix("def test_")
        .or_else(|| s.strip_prefix("func Test"))?
        .split_once('(')
        .map(|p| p.0)
}

fn end(lines: &[String], start: usize) -> Option<usize> {
    let header = &lines[start];
    let indent = header.len() - header.trim_start().len();
    let python = header.trim_start().starts_with("def ");
    for (i, line) in lines.iter().enumerate().skip(start + 1).take(96) {
        if line.trim().is_empty()
            || line.len() - line.trim_start().len() > indent
            || (python && line.trim_start().starts_with('#'))
        {
            continue;
        }
        if python {
            return Some(i);
        }
        if matches!(line.trim(), "}" | "});" | "})") {
            return Some(i + 1);
        }
        if title(line).is_some() {
            return None;
        }
    }
    (python && lines.len() - start <= 96).then_some(lines.len())
}

// Single-digit aliases come from the pinned ECDICT and Unicode numeric data.
// Keep a leading Han digit attached to its noun. Inside prose, require
// nonnumeric Han neighbors on both sides of a standalone digit.
// Do not match part of an identifier or a sequence of adjacent digits.
fn numeric_inputs(query: &str) -> HashSet<&str> {
    let mut numbers = HashSet::new();
    let aliases = include_str!("../../../data/digits.tsv");
    let digits: String = aliases
        .lines()
        .filter_map(|line| line.chars().last())
        .collect();
    for token in query.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if token.is_empty() {
            continue;
        }
        if token.bytes().all(|b| b.is_ascii_digit()) {
            numbers.insert(token);
            continue;
        }
        // Keep Arabic decimal runs adjacent to Han prose intact.
        for run in token.split(crate::search::han) {
            if !run.is_empty() && run.bytes().all(|b| b.is_ascii_digit()) {
                numbers.insert(run);
            }
        }
        for row in aliases.lines() {
            let mut fields = row.split_whitespace();
            let (Some(number), Some(word), Some(glyph)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let prose = |c: char| crate::search::han(c) && !digits.contains(c) && !c.is_numeric();
            if token == word
                || token == glyph
                || token.match_indices(glyph).any(|(i, _)| {
                    token[..i].chars().next_back().is_some_and(prose)
                        && token[i + glyph.len()..].chars().next().is_none_or(prose)
                })
            {
                numbers.insert(number);
            }
        }
    }
    numbers
}

impl Plan {
    pub(super) fn focus_tests(&mut self, query: &str, cache: &Layouts) {
        let first = self.items.len();
        self.focus(query, cache);
        let lower = query.to_ascii_lowercase();
        let numbers = numeric_inputs(&lower);
        let mut suites = vec![];
        let mut bytes = 1024 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(24) {
            if !supplement::test_file(&f.path) {
                continue;
            }
            for (i, line) in f.lines.iter().enumerate() {
                bytes = bytes.saturating_sub(line.len() + 1);
                if bytes == 0 {
                    break;
                }
                let Some(name) = title(line) else { continue };
                let Some(stop) = end(&f.lines, i) else {
                    continue;
                };
                let body = &f.lines[i..stop];
                if body.iter().any(|s| s.len() > 512) {
                    continue;
                }
                let named = crate::search::terms(name)
                    .split_whitespace()
                    .filter(|t| t.len() >= 4 && lower.contains(t))
                    .take(4)
                    .count();
                let inputs = body
                    .iter()
                    .skip(1)
                    .filter(|s| continuity::matches_input(s, &lower))
                    .take(3)
                    .count();
                let key = name.to_ascii_lowercase();
                let exact = key.len() >= 4 && lower.contains(&key);
                if named == 0 && inputs == 0 && !exact {
                    continue;
                }
                // A number alone is too generic. Use it only to distinguish
                // already relevant examples with the same operation.
                let number = !numbers.is_empty()
                    && body.iter().any(|line| {
                        line.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|part| numbers.contains(part))
                    });
                let score =
                    usize::from(number) * 4 + named * 2 + inputs * 3 + usize::from(exact) * 5;
                suites.push((std::cmp::Reverse(score), file, i, stop));
            }
        }
        if suites.is_empty() {
            return;
        }
        // Broad properties can match dozens of unrelated files. Give the
        // original high-ranked files priority over such secondary matches.
        // Apply the same cap on both sides. Unbounded production hints
        // otherwise exhaust the file limit before the first test is selected.
        for e in &mut self.items[first..] {
            e.score = e.score.min(155.) - if e.file < 4 { 45. } else { 85. };
        }
        suites.sort_unstable();
        let paired = suites
            .iter()
            .take(2)
            .map(|(_, file, _, _)| *file)
            .collect::<HashSet<_>>();
        for (_, file, start, stop) in suites.into_iter().take(2) {
            let seed = Seed {
                file,
                start: start + 1,
                end: stop,
                role: Role::Test,
                origin: Origin::Companion,
                score: 145.,
                confidence: 1.,
                symbol: String::new(),
            };
            self.offer(&seed, seed.start, seed.end, seed.score);
            let f = &self.files[file];
            if let Some(base) = f.path.strip_suffix("_test.go") {
                let path = format!("{base}.go");
                if let Some((file, src)) = self
                    .files
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.path == path)
                    .filter(|(_, src)| src.lines.len() <= 96)
                {
                    let seed = Seed {
                        file,
                        role: Role::Definition,
                        ..seed
                    };
                    self.offer(&seed, 1, src.lines.len(), 135.);
                }
            }
        }
        self.keep_production(&lower, first, &paired);
    }

    fn keep_production(&mut self, query: &str, first: usize, suites: &HashSet<usize>) {
        let terms = supplement::words(query);
        let suite_paths = suites
            .iter()
            .map(|&file| self.files[file].path.clone())
            .collect::<Vec<_>>();
        for e in &mut self.items[..first] {
            let path = &self.files[e.file].path;
            if supplement::test_file(path)
                || !suite_paths.iter().any(|test| related_source(test, path))
            {
                continue;
            }
            let lines = &self.files[e.file].lines;
            let matched = (e.start..=e.end.min(lines.len())).any(|n| {
                lines.get(n - 1).is_some_and(|line| {
                    line.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|word| word.len() >= 4 && terms.contains(&word.to_ascii_lowercase()))
                })
            });
            if matched {
                e.score = e.score.max(115.);
            }
        }
    }
}

fn related_source(test: &str, production: &str) -> bool {
    let stem = |path: &str| {
        path.rsplit('/')
            .next()
            .unwrap_or(path)
            .trim_end_matches(".ts")
            .trim_end_matches(".js")
            .trim_end_matches(".py")
            .trim_end_matches(".go")
            .trim_start_matches("test_")
            .trim_end_matches("_test")
            .trim_end_matches(".test")
            .trim_end_matches(".spec")
            .to_ascii_lowercase()
    };
    let test = stem(test);
    let production = stem(production);
    test.len() >= 4 && (production.contains(&test) || test.contains(&production))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, lines: &[&str]) -> File {
        File {
            path: path.into(),
            hash: "test".into(),
            lines: lines.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    fn item(file: usize, start: usize, end: usize, score: f32, role: Role) -> Evidence {
        Evidence {
            file,
            start,
            end,
            symbol: String::new(),
            role,
            origin: Origin::Search,
            confidence: 1.,
            score,
            cost: 8,
        }
    }

    fn plan(files: Vec<File>, items: Vec<Evidence>) -> Plan {
        Plan {
            head: None,
            id: "suites".into(),
            project: "/tmp".into(),
            files,
            items,
            trace_items: vec![],
            limit: 8,
            semantic: false,
            offline: false,
        }
    }

    fn visible_lines(plan: &Plan) -> HashSet<(String, usize)> {
        plan.order()
            .into_iter()
            .map(|(file, line)| (plan.files[file].path.clone(), line))
            .collect()
    }

    #[test]
    fn focus_tests_keeps_matched_suite_bodies() {
        let mut plan = plan(
            vec![
                file(
                    "tests/test_basic.py",
                    &[
                        "def test_static_url_path():",
                        "    app.static_url_path = '/foo/'",
                        "    assert rv.status_code == 200",
                        "    assert rv.headers['Location'].endswith('/foo/index.html')",
                    ],
                ),
                file(
                    "src/flask/sansio/scaffold.py",
                    &[
                        "def _static_url_path(self, value):",
                        "    self._static_url_path = value.rstrip('/')",
                    ],
                ),
            ],
            vec![item(1, 2, 2, 100., Role::Definition)],
        );
        plan.focus_tests(
            "With static_url_path set to /foo/ including the final slash, what status and generated URL does the test assert for index.html", &Layouts::default(),
        );
        let lines = visible_lines(&plan);
        assert!(
            lines.contains(&("tests/test_basic.py".into(), 3)),
            "{lines:?}"
        );
        assert!(
            lines.contains(&("src/flask/sansio/scaffold.py".into(), 2)),
            "{lines:?}"
        );
    }

    #[test]
    fn focus_tests_keeps_paired_production_after_suite_boost() {
        let files = vec![
            file(
                "test/browser.ts",
                &[
                    "test('unrelated browser', async () => {",
                    "  t.true(true);",
                    "});",
                ],
            ),
            file(
                "test/fetch.ts",
                &[
                    "test('unrelated fetch', async () => {",
                    "  t.true(true);",
                    "});",
                ],
            ),
            file(
                "test/headers.ts",
                &[
                    "test('unrelated headers', async () => {",
                    "  t.true(true);",
                    "});",
                ],
            ),
            file(
                "test/hooks.ts",
                &[
                    "test('unrelated hooks', async () => {",
                    "  t.true(true);",
                    "});",
                ],
            ),
            file(
                "test/prefix-url.ts",
                &[
                    "test('prefixUrl accepts unicorn without trailing slash', async () => {",
                    "  t.is(await ky('unicorn', {prefixUrl: 'https://example.com/api'}).text(), 'rainbow');",
                    "  t.throws(() => ky('/unicorn', {prefixUrl: 'https://example.com/api'}));",
                    "});",
                ],
            ),
            file(
                "source/types/options.ts",
                &["export type Options = {", "  prefixUrl?: string;", "};"],
            ),
            file(
                "source/core/Ky.ts",
                &[
                    "if (typeof options.prefixUrl === 'string') {",
                    "  if (options.prefixUrl.endsWith('/')) {",
                    "    options.prefixUrl = options.prefixUrl.slice(0, -1);",
                    "  }",
                    "  this._input = `${options.prefixUrl}/${input}`;",
                    "}",
                ],
            ),
        ];
        // Production implementation starts after several test files so the old
        // file-index cut would push Ky.ts below the rank floor.
        let mut plan = plan(
            files,
            vec![
                item(4, 2, 2, 110., Role::Test),
                item(5, 2, 2, 108., Role::Write),
                item(6, 2, 5, 104., Role::Definition),
            ],
        );
        plan.focus_tests(
            "For input unicorn with a string prefixUrl ending in /api without a final slash, what text is asserted, which assertion method checks a leading slash in the input, which method tests for a final slash on the prefix in production, and which field receives the concatenation?", &Layouts::default(),
        );
        let lines = visible_lines(&plan);
        assert!(
            lines.contains(&("test/prefix-url.ts".into(), 2)),
            "suite body missing: {lines:?}"
        );
        assert!(
            lines.contains(&("source/core/Ky.ts".into(), 2))
                && lines.contains(&("source/core/Ky.ts".into(), 5)),
            "paired production displaced: {lines:?}"
        );
        assert!(
            plan.order().len() < 4096,
            "ranking dropped remaining budget evidence"
        );
    }

    #[test]
    fn numeric_aliases_require_word_boundaries() {
        for (i, row) in include_str!("../../../data/digits.tsv").lines().enumerate() {
            for token in row.split_whitespace() {
                assert_eq!(
                    numeric_inputs(token),
                    HashSet::from([i.to_string().as_str()])
                );
            }
        }
        assert!(
            numeric_inputs("someone zeroed eight_bit 一些 一二 为零一时 x零时 为零_x").is_empty()
        );
        assert_eq!(numeric_inputs("值为零时"), HashSet::from(["0"]));
        assert_eq!(
            numeric_inputs("three 数值为17时 为七"),
            HashSet::from(["3", "17", "7"])
        );
    }

    #[test]
    fn matching_numeric_input_breaks_title_ties_even_with_a_tight_file_limit() {
        for q in ["limit zero", "limit 为零", "limit 为零时", "limit 0"] {
            let files = vec![
                file(
                    "test/large.ts",
                    &["test('limit', t => {", "  t.is(limit(10), 10);", "});"],
                ),
                file(
                    "test/small.ts",
                    &["test('limit', t => {", "  t.is(limit(1), 1);", "});"],
                ),
                file(
                    "test/empty.ts",
                    &["test('limit', t => {", "  t.is(limit(0), 0);", "});"],
                ),
                file("src/unrelated.ts", &["const limit = 0;"]),
            ];
            let mut p = plan(files, vec![item(3, 1, 1, 91., Role::Definition)]);
            p.limit = 2;
            p.focus_tests(q, &Layouts::default());
            assert!(p.order().contains(&(2, 2)), "{q}");
            assert_eq!(p.items[0].score, 91.);
        }
    }

    #[test]
    fn python_suite_range_keeps_assertions_after_column_zero_comments() {
        let lines = [
            "def test_value():",
            "    setup()",
            "# note",
            "    assert value() == 1",
            "def test_other():",
            "    assert False",
        ]
        .map(str::to_owned);
        assert_eq!(end(&lines, 0), Some(4));
        assert_eq!(title(&lines[4]), Some("other"));
    }
}
