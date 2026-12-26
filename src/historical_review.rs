//! Local-only review. Session evidence never enters an approved-memory channel.
use anyhow::{Result, ensure};
use memora::{
    MemoraService,
    code::{
        GitRepo, TrackedTree,
        invariants::{self, Assertion, Outcome},
    },
};
use memora_memory::retrieval::terms;
use rusqlite::params;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Default)]
struct Batch {
    assertions: BTreeMap<String, Vec<Assertion>>,
    evidence: BTreeMap<String, Vec<Value>>,
    examined: usize,
    ambiguous: usize,
    truncated: bool,
}

fn snippets(text: &str) -> Vec<&str> {
    let is_code = |s: &&str| s.len() <= 512 && (s.contains('=') || s.contains('+'));
    let quoted: Vec<_> = text
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(is_code)
        .collect();
    if !quoted.is_empty() {
        return quoted;
    }
    text.lines()
        .map(|s| s.trim().split_once(": ").map_or(s.trim(), |(_, rest)| rest))
        .filter(is_code)
        .collect()
}

impl Batch {
    fn gather(
        &mut self,
        service: &MemoraService,
        query: &str,
        session: bool,
        now: i64,
    ) -> Result<()> {
        let db = service.connection();
        let scope = memora_memory::repository::recall_scope(db, service.project())?;
        let sql = if session {
            "SELECT occurrence,content FROM source_messages WHERE project=?1 AND ?2 IS NOT NULL
             ORDER BY observed_at DESC, occurrence DESC LIMIT 4097"
                .to_string()
        } else {
            format!(
                "{scope}SELECT id,content FROM scoped WHERE status='active' ORDER BY id DESC LIMIT 4097"
            )
        };
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(params![service.project(), now])?;
        let filter = terms(query);
        let mut bytes = 0;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let text = row.get_ref(1)?.as_str()?;
            bytes += text.len();
            count += 1;
            if bytes > 8 * 1024 * 1024 || count > 4096 {
                self.truncated = true;
                break;
            }
            if !query.is_empty()
                && !text.to_lowercase().contains(&query.to_lowercase())
                && filter.is_disjoint(&terms(text))
            {
                continue;
            }
            if memora::sensitive(text) {
                continue;
            }
            self.examined += 1;
            let snippets = snippets(text);
            if snippets.is_empty() {
                continue;
            }
            let loci = if session {
                Vec::new()
            } else {
                service.loci(id)?
            };
            let (file, symbol) = if let [locus] = loci.as_slice() {
                (
                    locus.path.clone(),
                    (!locus.symbol_name.is_empty()).then(|| locus.symbol_name.clone()),
                )
            } else {
                let candidates: BTreeSet<_> = text
                    .split(|c: char| !(c.is_alphanumeric() || "./_-".contains(c)))
                    .map(|s| {
                        s.trim_end_matches('.')
                            .strip_prefix("./")
                            .unwrap_or(s.trim_end_matches('.'))
                    })
                    .filter(|s| {
                        s.len() <= 512
                            && TrackedTree::supports(Path::new(s))
                            && !memora::code::is_markdown(Path::new(s))
                    })
                    .collect();
                if candidates.len() != 1 || !loci.is_empty() {
                    self.ambiguous += 1;
                    continue;
                }
                (candidates.first().unwrap().to_string(), None)
            };
            if !self.assertions.contains_key(&file) && self.assertions.len() >= 128 {
                self.truncated = true;
                continue;
            }
            for snippet in snippets {
                let list = self.assertions.entry(file.clone()).or_default();
                if list.len() >= 32 {
                    self.truncated = true;
                    break;
                }
                list.push(Assertion {
                    snippet: snippet.into(),
                    symbol: symbol.clone(),
                });
                self.evidence
                    .entry(file.clone())
                    .or_default()
                    .push(if session {
                        json!({"source":"session","occurrence":id,"reviewed":false})
                    } else {
                        json!({"source":"memory","id":id,"reviewed":true})
                    });
            }
        }
        Ok(())
    }
}

pub fn run(
    service: &MemoraService,
    query: &str,
    sessions: bool,
    deleted: bool,
    location_only: bool,
    now: i64,
) -> Result<Value> {
    ensure!(query.len() <= 4096, "query exceeds 4096 bytes");
    let repo = GitRepo::open(service.project())?;
    let mut batch = Batch::default();
    batch.gather(service, query, false, now)?;
    if sessions {
        batch.gather(service, query, true, now)?;
    }
    let results = invariants::compare(&repo, &batch.assertions, deleted)?;
    let mut findings = Vec::new();
    let mut uncertain = batch.ambiguous;
    let mut intact = 0;
    let mut seen = BTreeSet::new();
    for (file, claims) in &batch.assertions {
        let Some(outcomes) = results.get(file) else {
            uncertain += claims.len();
            continue;
        };
        for (i, outcome) in outcomes.iter().enumerate() {
            let (kind, line, current) = match outcome {
                Outcome::Intact => {
                    intact += 1;
                    continue;
                }
                Outcome::Uncertain => {
                    uncertain += 1;
                    continue;
                }
                Outcome::Suspect {
                    kind,
                    line,
                    current,
                } => (*kind, *line, current),
            };
            let snippet = &claims[i].snippet;
            if !seen.insert((file, line, kind, snippet)) {
                continue;
            }
            if findings.len() >= 50 {
                batch.truncated = true;
                continue;
            }
            let evidence = &batch.evidence[file][i];
            let confidence = if kind == "missing_write" || evidence["reviewed"] == false {
                "low"
            } else {
                "medium"
            };
            let mut finding = json!({"file":file,"line":line,"kind":kind,"status":"suspected","confidence":confidence,"evidence":evidence});
            if !location_only {
                let test = match kind {
                    "condition_changed" => {
                        "Exercise both sides of the historical guard and assert when the write occurs"
                    }
                    "missing_write" => {
                        "Start from an unset field, run the operation, then assert its value before the surviving read"
                    }
                    "operand_changed" => {
                        "Supply two distinct non-default inputs and verify that each changes the result"
                    }
                    _ => {
                        "Choose inputs that distinguish both expressions and assert the resulting value"
                    }
                };
                finding["expected"] = json!(snippet);
                finding["current"] = json!(current);
                finding["suggested_test"] =
                    json!(format!("{test} at {file}:{line} against `{snippet}`."));
            }
            findings.push(finding);
        }
    }
    let mut warnings = Vec::new();
    if intact + uncertain + findings.len() == 0 {
        warnings.push("no comparable history");
    }
    if uncertain > 0 {
        warnings.push("some claims lack a unique, readable code witness or may be renames");
    }
    if batch.truncated {
        warnings.push("partial review: history, file, assertion or finding limit reached");
    }
    Ok(
        json!({"schema_version":1,"mode":"against_memory","sessions":sessions,"history_examined":batch.examined,"scanned_files":results.len(),"intact":intact,"inconclusive":uncertain,"truncated":batch.truncated,"findings":findings,"warnings":warnings}),
    )
}
