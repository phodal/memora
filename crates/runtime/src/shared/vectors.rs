//! Reusable vectors belong to one reviewed grant. Queries and scores are transient.
//! A fixed probe in the same batch detects replacement of a loopback model even
//! when its port and advertised alias have not changed.
use super::{Rule, actions::recurring_event};
use anyhow::{Result, ensure};
use memora_model::{DIM, Unit};
use rusqlite::{Connection, params};
use std::time::{Duration, Instant};

pub(super) const PROBE: &str = "Memora";
pub(super) const BUDGET: Duration = Duration::from_millis(750);
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS shared_vectors(
 grant_id INTEGER PRIMARY KEY REFERENCES shared_grant(id) ON DELETE CASCADE,
 identity BLOB NOT NULL, probe BLOB NOT NULL, vectors BLOB NOT NULL);
CREATE TRIGGER IF NOT EXISTS shared_vectors_revoke AFTER UPDATE OF revoked ON shared_grant
 WHEN new.revoked IS NOT NULL BEGIN
 DELETE FROM shared_vectors WHERE grant_id=new.id;
 END;";

pub(super) struct Vectors {
    pub original: [Unit; 3],
    pub contextual: Option<[Unit; 2]>,
    pub event: Option<[Unit; 2]>,
}

impl Vectors {
    fn take(rows: &mut impl Iterator<Item = Unit>, english: bool, event: bool) -> Self {
        // Both callers check the exact vector count before decoding.
        Self {
            original: std::array::from_fn(|_| rows.next().unwrap()),
            contextual: english.then(|| std::array::from_fn(|_| rows.next().unwrap())),
            event: event.then(|| std::array::from_fn(|_| rows.next().unwrap())),
        }
    }
}

struct Entry {
    probe: Vec<u8>,
    vectors: Vectors,
}

fn identity(port: u16, rule: &Rule, event: bool) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    if event && !rule.english() {
        hash.update(b"shared-v5-han-event");
    } else if event {
        hash.update(b"shared-v4-event-pair");
    } else if rule.english() {
        hash.update(b"shared-v3-purpose");
    } else {
        hash.update(b"shared-v1");
    }
    hash.update(&port.to_le_bytes());
    for s in [
        memora_model::MODEL,
        &rule.reference,
        &rule.condition,
        &rule.content,
    ] {
        hash.update(s.as_bytes());
        hash.update(&[0]);
    }
    *hash.finalize().as_bytes()
}

#[cfg(feature = "workbench")]
pub(super) fn cached(db: &Connection, port: u16, rule: &Rule) -> bool {
    read(db, port, rule).is_some()
}

fn read(db: &Connection, port: u16, rule: &Rule) -> Option<Entry> {
    let event = recurring_event(rule).is_some();
    let mut stmt = db
        .prepare_cached("SELECT probe,vectors FROM shared_vectors WHERE grant_id=? AND identity=?")
        .ok()?;
    let (probe, raw): (Vec<u8>, Vec<u8>) = stmt
        .query_row(params![rule.id, identity(port, rule, event)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .ok()?;
    let english = rule.english();
    let count = 3 + 2 * usize::from(english) + 2 * usize::from(event);
    if raw.len() != count * DIM * 4 || probe.len() != DIM * 4 {
        return None;
    }
    let vectors = raw
        .as_chunks::<{ DIM * 4 }>()
        .0
        .iter()
        .map(|bytes| {
            let values = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| f32::from_le_bytes(*v))
                .collect();
            Unit::new(values).ok()
        })
        .collect::<Option<Vec<_>>>()?;
    let vectors = Vectors::take(&mut vectors.into_iter(), english, event);
    Some(Entry { probe, vectors })
}

// A revoke can race inference. Guard publication with the same grant ID,
// reference and opt-in inside the write transaction. Cache failures are soft.
fn publish(db: &Connection, port: u16, probe: &Unit, updates: &[(&Rule, &Vectors)]) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)?;
    let probe = probe.bytes();
    for (rule, vectors) in updates {
        let bytes = vectors
            .original
            .iter()
            .chain(vectors.contextual.iter().flatten())
            .chain(vectors.event.iter().flatten())
            .flat_map(Unit::bytes)
            .collect::<Vec<_>>();
        tx.execute(
            "INSERT OR REPLACE INTO shared_vectors
        SELECT g.id,?1,?2,?3 FROM shared_grant g JOIN shared_policy p ON p.grant_id=g.id
        WHERE g.id=?4 AND g.reference=?5 AND g.revoked IS NULL AND p.semantic
        AND g.trigger_text=?6 AND g.summary=?7",
            params![
                identity(port, rule, vectors.event.is_some()),
                probe,
                bytes,
                rule.id,
                rule.reference,
                rule.condition,
                rule.content
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn encode(
    db: &Connection,
    port: u16,
    queries: &[&str],
    rules: &[&Rule],
) -> Result<(Vec<Unit>, Vec<Vectors>, Unit)> {
    batch(db, port, queries, rules, |inputs, remaining| {
        let client = memora_model::client_with_timeout(remaining);
        memora_model::encode(&client, port, inputs)
    })
}

// A user may ask about the qualifying event or the desired outcome, not
// the name of the rule. Only derive this view from the approved wording.
#[derive(Clone, Copy)]
pub(super) enum Focus<'a> {
    Event(&'a str),
    Goal(&'a str),
    Action(&'a str),
}

impl Focus<'_> {
    fn text(self) -> String {
        match self {
            Self::Event(text) => text.to_owned(),
            Self::Goal(text) => format!("目标：{text}"),
            Self::Action(text) => format!("开发任务：{text}"),
        }
    }
}

pub(super) fn focus(summary: &str) -> Focus<'_> {
    let lower = summary.to_ascii_lowercase();
    for sep in [
        " whenever ",
        " when ",
        " before ",
        " after ",
        " during ",
        " to ",
        " for ",
    ] {
        if let Some((prefix, suffix)) = lower.rsplit_once(sep)
            && !prefix.ends_with(" not")
            && suffix.split_whitespace().count() >= 3
        {
            let text = &summary[summary.len() - suffix.len()..];
            return if sep == " to " {
                Focus::Goal(text)
            } else {
                Focus::Event(text)
            };
        }
    }
    Focus::Action(summary)
}

fn batch(
    db: &Connection,
    port: u16,
    queries: &[&str],
    rules: &[&Rule],
    mut infer: impl FnMut(&[&str], Duration) -> Result<Vec<Unit>>,
) -> Result<(Vec<Unit>, Vec<Vectors>, Unit)> {
    let start = Instant::now();
    let mut cached = rules.iter().map(|r| read(db, port, r)).collect::<Vec<_>>();
    loop {
        // Allocate the formatted strings only on misses, including retries.
        let statements = rules
            .iter()
            .zip(&cached)
            .filter(|(_, hit)| hit.is_none())
            .map(|(r, _)| {
                let statement = format!("{} — {}", r.condition, r.content);
                let contextual = r.english().then(|| {
                    [
                        format!("适用条件：{}。工作约定：{}", r.condition, r.content),
                        focus(&r.content).text(),
                    ]
                });
                let event = recurring_event(r).map(|event| {
                    let completed = if r.english() {
                        format!("已完成：{event}")
                    } else {
                        format!("We just finished {event}")
                    };
                    [event.to_owned(), completed]
                });
                (r, statement, contextual, event)
            })
            .collect::<Vec<_>>();
        let mut inputs = queries.to_vec();
        inputs.push(PROBE);
        for (rule, text, contextual, event) in &statements {
            inputs.extend([
                rule.condition.as_str(),
                text.as_str(),
                rule.content.as_str(),
            ]);
            inputs.extend(contextual.iter().flatten().map(String::as_str));
            inputs.extend(event.iter().flatten().map(String::as_str));
        }
        let remaining = BUDGET.saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero(), "shared embedding deadline");
        let mut encoded = infer(&inputs, remaining)?;
        ensure!(
            encoded.len() == inputs.len(),
            "unexpected shared vector count"
        );
        let mut fresh = encoded.split_off(queries.len() + 1).into_iter();
        let probe = encoded.pop().unwrap();
        if cached
            .iter()
            .flatten()
            .any(|entry| !probe.similarity(&entry.probe).is_some_and(|v| v >= 0.999))
        {
            // At most one retry, using no cached vectors from the old space.
            cached.fill_with(|| None);
            continue;
        }
        let mut result = Vec::with_capacity(rules.len());
        let mut misses = vec![];
        let mut uncached = statements.iter();
        for (i, entry) in cached.into_iter().enumerate() {
            result.push(match entry {
                Some(hit) => hit.vectors,
                None => {
                    misses.push(i);
                    let (_, _, contextual, event) = uncached.next().unwrap();
                    Vectors::take(&mut fresh, contextual.is_some(), event.is_some())
                }
            });
        }
        let updates = misses
            .into_iter()
            .map(|i| (rules[i], &result[i]))
            .collect::<Vec<_>>();
        let _ = publish(db, port, &probe, &updates);
        return Ok((encoded, result, probe));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Result<(Connection, Rule)> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE shared_grant(id INTEGER PRIMARY KEY,reference TEXT,revoked INTEGER,trigger_text TEXT,summary TEXT);
        CREATE TABLE shared_policy(grant_id INTEGER,semantic INTEGER);
        INSERT INTO shared_grant VALUES(1,'one',NULL,'before merge','Run the checks');
        INSERT INTO shared_policy VALUES(1,1);")?;
        let rule = Rule {
            id: 1,
            reference: "one".into(),
            condition: "before merge".into(),
            content: "Run the checks".into(),
            semantic: true,
            topic: String::new(),
            group: false,
        };
        Ok((db, rule))
    }

    fn encoded(texts: &[&str], axis: usize) -> Result<Vec<Unit>> {
        texts
            .iter()
            .map(|_| {
                let mut row = vec![0.; DIM];
                row[axis] = 1.;
                Unit::new(row)
            })
            .collect()
    }

    #[test]
    fn purpose_keeps_the_approved_text_and_ignores_short_suffixes() {
        assert_eq!(
            focus("Review BEFORE changing the API").text(),
            "changing the API"
        );
        assert_eq!(
            focus("Check inputs to prevent bad imports").text(),
            "目标：prevent bad imports"
        );
        assert_eq!(
            focus("Review before release").text(),
            "开发任务：Review before release"
        );
    }

    #[test]
    fn only_current_grant_vectors_are_reused_and_a_model_change_rebuilds_once() -> Result<()> {
        let (db, rule) = fixture()?;
        batch(&db, 123, &["first"], &[&rule], |texts, _| {
            assert_eq!(
                texts,
                [
                    "first",
                    PROBE,
                    "before merge",
                    "before merge — Run the checks",
                    "Run the checks",
                    "适用条件：before merge。工作约定：Run the checks",
                    "开发任务：Run the checks"
                ]
            );
            encoded(texts, 0)
        })?;
        batch(&db, 123, &["second"], &[&rule], |texts, _| {
            assert_eq!(texts, ["second", PROBE]);
            encoded(texts, 0)
        })?;
        assert!(read(&db, 234, &rule).is_none());
        assert!(
            read(
                &db,
                123,
                &Rule {
                    reference: "new".into(),
                    ..rule.clone()
                }
            )
            .is_none()
        );
        assert!(
            read(
                &db,
                123,
                &Rule {
                    content: "New approval".into(),
                    ..rule.clone()
                }
            )
            .is_none()
        );
        let mut counts = vec![];
        let (_, vectors, _) = batch(&db, 123, &["third"], &[&rule], |texts, _| {
            counts.push(texts.len());
            encoded(texts, 1)
        })?;
        assert_eq!(counts, [2, 7]);
        assert_eq!(vectors[0].original[2].values()[1], 1.);
        assert_eq!(
            read(&db, 123, &rule).unwrap().vectors.original[0].values()[1],
            1.
        );
        // An old four-vector entry is a miss even if its identity is supplied.
        db.execute(
            "UPDATE shared_vectors SET vectors=substr(vectors,1,16384)",
            [],
        )?;
        assert!(read(&db, 123, &rule).is_none());
        db.execute("UPDATE shared_vectors SET vectors=zeroblob(20480)", [])?;
        assert!(read(&db, 123, &rule).is_none());
        Ok(())
    }

    #[test]
    fn recurring_event_is_cached_separately_from_its_goal() -> Result<()> {
        let (db, mut rule) = fixture()?;
        rule.content = "Save a snapshot with each API rollout to support fast recovery".into();
        db.execute("UPDATE shared_grant SET summary=?1", [&rule.content])?;
        batch(&db, 123, &["first"], &[&rule], |texts, _| {
            assert_eq!(
                &texts[6..],
                [
                    "目标：support fast recovery",
                    "API rollout",
                    "已完成：API rollout"
                ]
            );
            encoded(texts, 0)
        })?;
        let (_, hits, _) = batch(&db, 123, &["again"], &[&rule], |texts, _| {
            assert_eq!(texts, ["again", PROBE]);
            encoded(texts, 0)
        })?;
        assert!(hits[0].event.is_some());
        db.execute(
            "UPDATE shared_vectors SET vectors=substr(vectors,1,20480)",
            [],
        )?;
        assert!(read(&db, 123, &rule).is_none());
        Ok(())
    }

    #[test]
    fn a_partial_hit_keeps_rule_order_even_when_cache_writes_fail() -> Result<()> {
        let (db, first) = fixture()?;
        db.execute_batch(
            "INSERT INTO shared_grant VALUES(2,'two',NULL,'deploy','Take a backup');
            INSERT INTO shared_policy VALUES(2,1);",
        )?;
        let second = Rule {
            id: 2,
            reference: "two".into(),
            condition: "deploy".into(),
            content: "Take a backup".into(),
            ..first.clone()
        };
        batch(&db, 123, &["first"], &[&first], |texts, _| {
            encoded(texts, 0)
        })?;
        db.execute_batch("PRAGMA query_only=ON;")?;
        let (_, result, _) = batch(&db, 123, &["second"], &[&second, &first], |texts, _| {
            assert_eq!(
                texts,
                [
                    "second",
                    PROBE,
                    "deploy",
                    "deploy — Take a backup",
                    "Take a backup",
                    "适用条件：deploy。工作约定：Take a backup",
                    "开发任务：Take a backup"
                ]
            );
            let mut out = encoded(&texts[..2], 0)?;
            out.extend(encoded(&texts[2..], 1)?);
            Ok(out)
        })?;
        assert_eq!(result[0].original[2].values()[1], 1.);
        assert_eq!(result[1].original[2].values()[0], 1.);
        assert!(read(&db, 123, &second).is_none());
        Ok(())
    }

    #[test]
    fn mixed_cache_formats_decode_in_grant_order() -> Result<()> {
        let (db, first) = fixture()?;
        db.execute_batch(
            "INSERT INTO shared_grant VALUES(2,'two',NULL,'提交变更','需要评审');
            INSERT INTO shared_policy VALUES(2,1);",
        )?;
        let second = Rule {
            id: 2,
            reference: "two".into(),
            condition: "提交变更".into(),
            content: "需要评审".into(),
            ..first.clone()
        };
        for n in [10, 2] {
            let (_, hits, _) = batch(&db, 123, &["query"], &[&first, &second], |texts, _| {
                assert_eq!(texts.len(), n);
                let mut rows = encoded(&texts[..2], 0)?;
                if n == 10 {
                    rows.extend(encoded(&texts[2..7], 1)?);
                    rows.extend(encoded(&texts[7..], 2)?);
                }
                Ok(rows)
            })?;
            assert_eq!(hits[0].contextual.as_ref().unwrap()[1].values()[1], 1.);
            assert_eq!(hits[1].original[0].values()[2], 1.);
            assert!(hits[1].contextual.is_none());
        }
        Ok(())
    }

    #[test]
    fn revoke_removes_a_hit_and_wins_a_cold_write_race() -> Result<()> {
        let (db, rule) = fixture()?;
        let count = || {
            db.query_row("SELECT count(*) FROM shared_vectors", [], |r| {
                r.get::<_, i64>(0)
            })
        };
        batch(&db, 123, &["query"], &[&rule], |texts, _| encoded(texts, 0))?;
        assert_eq!(count()?, 1);
        batch(&db, 234, &["query"], &[&rule], |texts, _| {
            db.execute("UPDATE shared_grant SET revoked=1", [])?;
            assert_eq!(count()?, 0);
            encoded(texts, 0)
        })?;
        assert_eq!(count()?, 0);
        Ok(())
    }

    #[test]
    fn cache_chinese_event_without_allocating_english_purpose_vectors() -> Result<()> {
        let (db, mut rule) = fixture()?;
        rule.content = "更新依赖时提交锁文件".into();
        db.execute("UPDATE shared_grant SET summary=?1", [&rule.content])?;
        batch(&db, 123, &["a"], &[&rule], |texts, _| {
            assert_eq!(&texts[5..], ["更新依赖", "We just finished 更新依赖"]);
            encoded(texts, 0)
        })?;
        let entry = read(&db, 123, &rule).unwrap();
        assert!(entry.vectors.event.is_some());
        assert!(entry.vectors.contextual.is_none());
        assert!(read(&db, 124, &rule).is_none());
        db.execute("UPDATE shared_grant SET revoked=1", [])?;
        assert!(read(&db, 123, &rule).is_none());
        Ok(())
    }
}
