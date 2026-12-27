//! A separate, opt-in projection over the same verified working-tree search.
//! Only the final serialized page is authoritative for either budget.
use super::*;
use std::{collections::BTreeSet, sync::LazyLock};
mod assertion_paths;
mod blocks;
mod candidates;
mod chains;
mod continuity;
mod edit;
mod flow;
mod focus;
mod forwarding;
mod related;
mod repair;
mod routes;
mod slice;
mod structural;
mod suites;
pub(super) use structural::Layouts;
mod task;
mod tests_and_code;
pub use task::{TaskPlan, token_count};
mod graph;
mod packing;
mod property;
mod python;
mod rank;
pub(super) mod session;

static BPE: LazyLock<Option<tiktoken_rs::CoreBPE>> =
    LazyLock::new(|| tiktoken_rs::cl100k_base().ok());

pub fn fingerprint(path: &str, n: usize, line: &str) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(blake3::hash(path.as_bytes()).as_bytes());
    h.update(&n.to_le_bytes());
    h.update(line.as_bytes());
    h.finalize()
}

pub struct Budget {
    tokens: Option<usize>,
    bytes: Option<usize>,
}
impl Budget {
    pub fn new(tokens: Option<usize>, bytes: Option<usize>) -> Result<Self> {
        ensure!(
            tokens.is_none_or(|t| (128..=32768).contains(&t))
                && bytes.is_none_or(|b| (512..=65536).contains(&b)),
            "expected budget_tokens 128..32768 and budget_bytes 512..65536"
        );
        Ok(Self {
            tokens,
            bytes: bytes.or_else(|| tokens.is_none().then_some(8192)),
        })
    }
    fn fits(&self, page: &Compact) -> Result<bool> {
        let s = serde_json::to_string(page)?;
        Ok(self.bytes.is_none_or(|max| s.len() <= max)
            && self.tokens.is_none_or(|max| {
                BPE.as_ref()
                    .map_or(s.len(), |enc| enc.encode_ordinary(&s).len())
                    <= max
            }))
    }
}

#[derive(Serialize)]
pub struct Compact {
    pub context_id: String,
    pub entries: Vec<FileRanges>,
    semantic: bool,
    offline: bool,
    tokenizer: &'static str,
}
#[derive(Serialize)]
pub struct FileRanges {
    pub path: String,
    pub ranges: Vec<Span>,
}
#[derive(Serialize)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub handle: String,
}

struct File {
    path: String,
    hash: String,
    lines: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Definition,
    Use,
    Write,
    Read,
    Test,
    Call,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Search,
    Companion,
    Graph,
    Supplement,
    Explicit,
}
#[derive(Clone)]
struct Evidence {
    file: usize,
    start: usize,
    end: usize,
    symbol: String,
    role: Role,
    origin: Origin,
    confidence: f32,
    score: f32,
    cost: usize,
}

struct Plan {
    head: Option<String>,
    id: String,
    project: String,
    files: Vec<File>,
    items: Vec<Evidence>,
    // Diagnostics only: trace candidates must never enter the measured
    // candidate pool, or MEMORA_TASK_TRACE would change retrieval results.
    trace_items: Vec<Evidence>,
    limit: usize,
    semantic: bool,
    offline: bool,
}

impl Plan {
    fn file(
        &mut self,
        allowed: &HashSet<String>,
        path: &str,
        expected: Option<&str>,
    ) -> Result<Option<usize>> {
        if !allowed.contains(path) || path.len() > 512 {
            return Ok(None);
        }
        if let Some(i) = self.files.iter().position(|f| f.path == path) {
            return Ok(expected
                .is_none_or(|h| self.files[i].hash == h)
                .then_some(i));
        }
        if self.files.len() >= 64 {
            return Ok(None);
        }
        let Some(src) = read(Path::new(&self.project), path)? else {
            return Ok(None);
        };
        let hash = digest(&src);
        if expected.is_some_and(|h| h != hash) || !admissible(path, &src) {
            return Ok(None);
        }
        let i = self.files.len();
        self.files.push(File {
            path: path.to_owned(),
            hash,
            lines: redact_source(&src).lines().map(str::to_owned).collect(),
        });
        Ok(Some(i))
    }

    fn render(&self, order: &[(usize, usize)]) -> Result<Compact> {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        for &(i, _) in order {
            if !seen.insert(i) {
                continue;
            }
            let file = &self.files[i];
            let mut ranges = Vec::new();
            let mut numbers = order
                .iter()
                .filter_map(|&(j, n)| (i == j).then_some(n))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .peekable();
            while let Some(start) = numbers.next() {
                let mut end = start;
                while numbers.next_if_eq(&(end + 1)).is_some() {
                    end += 1
                }
                let text = file.lines[start - 1..end].join("\n");
                let digest = blake3::hash(&serde_json::to_vec(&(
                    &self.project,
                    &self.head,
                    &file.path,
                    &file.hash,
                    start,
                    end,
                ))?);
                // cl100k_base packs three decimal digits per token. Keep all
                // 128 bits and a distinct namespace from legacy hex handles.
                let key = u128::from_be_bytes(digest.as_bytes()[..16].try_into().unwrap());
                let handle = format!("r{key:039}");
                ranges.push(Span {
                    start,
                    end,
                    text,
                    handle,
                });
            }
            entries.push(FileRanges {
                path: file.path.clone(),
                ranges,
            });
        }
        Ok(Compact {
            context_id: self.id.clone(),
            entries,
            semantic: self.semantic,
            offline: self.offline,
            tokenizer: if BPE.is_some() {
                "cl100k_base"
            } else {
                "utf8_bytes_upper_bound"
            },
        })
    }

    fn page(&self, budget: Budget, order: &[(usize, usize)]) -> Result<Compact> {
        // A single oversize source line must not hide every later candidate.
        let mut start = 0;
        while start < order.len()
            && start < 64
            && !budget.fits(&self.render(&order[start..=start])?)?
        {
            start += 1
        }
        let order = &order[start..];
        let mut low = 0;
        let mut high = order.len().min(4096);
        // Adjacent spans sometimes merge and decrease cost. Never return an
        // unmeasured estimate, even at a non-monotone merge boundary.
        let mut best = self.render(&[])?;
        ensure!(budget.fits(&best)?, "budget too small for context metadata");
        while low < high {
            let mid = (low + high).div_ceil(2);
            let page = self.render(&order[..mid])?;
            if page.entries.iter().map(|e| e.ranges.len()).sum::<usize>() <= 256
                && budget.fits(&page)?
            {
                best = page;
                low = mid;
            } else {
                high = mid - 1
            }
        }
        Ok(best)
    }
}

impl NavigationSession {
    pub fn compact(
        &mut self,
        mut index: CodeIndex<'_>,
        query: &str,
        o: NavigationOptions,
        budget: Budget,
    ) -> Result<Compact> {
        let q = query.trim();
        ensure!(
            (1..=24).contains(&o.limit)
                && !q.is_empty()
                && q.len() <= 4096
                && !memora_storage::sensitive(q),
            "invalid limit or sensitive query"
        );
        let head = crate::GitRepo::open(index.project)?.head()?;
        let allowed = visible(index.project)?;
        index.evidence_pool = true;
        let test_query = o.supplement && focus::test_intent(&q.to_ascii_lowercase());
        let mut expanded = q.to_owned();
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let (mut result, prompt) = index.evidence_search(q, 32, o.semantic)?;
            expanded = prompt;
            result.prefer_source(q);
            Some(result)
        } else {
            None
        };
        let nonce: i64 = index.db.query_row("SELECT random()", [], |r| r.get(0))?;
        let mut plan = Plan {
            head,
            id: format!("{:020}", nonce as u64),
            project: index.project.into(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: o.limit,
            semantic: result.as_ref().is_some_and(|r| r.semantic),
            offline: result.as_ref().is_some_and(|r| r.offline),
        };
        plan.collect(
            &index,
            &expanded,
            q,
            &allowed,
            result.as_ref(),
            o.supplement,
            std::env::var("MEMORA_TASK_CANDIDATE_EXPANSION").as_deref() != Ok("0"),
            std::env::var("MEMORA_TASK_CROSS_FILE_EVIDENCE").as_deref() != Ok("0"),
        )?;
        let mut pair = vec![];
        let order = if test_query && result.as_ref().is_some_and(|r| !r.literal_only) {
            plan.focus_tests(&expanded);
            pair = plan.python_pairs(&index, &allowed, q)?;
            plan.continuous_order(&index, &expanded.to_ascii_lowercase())?
        } else {
            plan.order()
        };
        self.start(plan, budget, order, &pair)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distant_statements_share_a_file_without_the_gap_or_oversize_prefix() -> Result<()> {
        let mut lines = vec!["irrelevant".to_owned(); 600];
        lines[0] = "界".repeat(680);
        lines[3] = "if ready { commit(); }".into();
        lines[599] = "fn commit() {}".into();
        let mut plan = Plan {
            head: None,
            id: "001".into(),
            project: "/tmp".into(),
            files: vec![File {
                path: "lib.rs".into(),
                hash: "test".into(),
                lines,
            }],
            items: vec![],
            trace_items: vec![],
            limit: 1,
            semantic: false,
            offline: false,
        };
        for (n, score) in [(1, 200.), (4, 90.), (4, 80.), (600, 50.)] {
            plan.items.push(Evidence {
                file: 0,
                start: n,
                end: n,
                score,
                cost: 1 + plan.files[0].lines[n - 1].len() / 3,
                symbol: "commit".into(),
                origin: Origin::Search,
                role: Role::Definition,
                confidence: 1.,
            });
        }
        let order = plan.order();
        assert_eq!(order, [(0, 1), (0, 4), (0, 600)]);
        let page = plan.page(Budget::new(Some(256), Some(512))?, &order)?;
        assert_eq!(
            page.entries[0]
                .ranges
                .iter()
                .map(|r| r.start)
                .collect::<Vec<_>>(),
            [4, 600]
        );
        assert!(serde_json::to_vec(&page)?.len() <= 512);
        Ok(())
    }
}
