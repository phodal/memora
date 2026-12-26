//! A group starts with the supporting repositories. Its membership is
//! versioned independently of support. Joining never conveys an Agent grant.
use super::*;

#[derive(Serialize)]
pub(super) struct Group {
    revision: i64,
    members: BTreeSet<String>,
}

pub(super) fn projects(db: &Connection) -> Result<BTreeSet<String>> {
    let mut projects = BTreeSet::new();
    for path in db
        .prepare("SELECT path FROM workspace")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        if let Some(repo) = root(&path?)
            && let Some(s) = repo.to_str()
        {
            projects.insert(s.to_owned());
        }
    }
    Ok(projects)
}

pub(super) fn load(db: &Connection, key: &str) -> Result<Option<Group>> {
    let mut query = db.prepare(
        "SELECT project,member,revision FROM pattern_member WHERE revision IN
        (SELECT max(revision) FROM pattern_member WHERE fingerprint=? GROUP BY project)",
    )?;
    let mut rows = query.query([key])?;
    let mut revision = 0;
    let mut members = BTreeSet::new();
    while let Some(row) = rows.next()? {
        if row.get::<_, bool>(1)? {
            members.insert(row.get(0)?);
        }
        revision = revision.max(row.get::<_, i64>(2)?);
    }
    Ok((revision > 0).then_some(Group { revision, members }))
}

pub(super) fn record(
    db: &Connection,
    key: &str,
    project: &str,
    member: bool,
    now: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO pattern_member(fingerprint,project,member,at) VALUES(?,?,?,?)",
        params![key, project, member, now],
    )?;
    Ok(())
}

impl Workbench {
    pub(crate) fn pattern_member(
        &mut self,
        key: String,
        project: String,
        member: bool,
        revision: i64,
        now: i64,
    ) -> Result<Value> {
        let db = &mut self.library.db;
        catalog::ensure_schema(db)?;
        db.execute_batch(SCHEMA)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let group = saved(&tx, now)?
            .into_iter()
            .find(|p| p.key == key)
            .and_then(|p| p.group)
            .ok_or_else(|| anyhow::anyhow!("项目组已失效，请刷新"))?;
        ensure!(
            revision == group.revision && group.members.contains(&project) != member,
            "项目组已变化，请刷新"
        );
        ensure!(
            !member || projects(&tx)?.contains(&project),
            "只能加入已登记项目"
        );
        record(&tx, &key, &project, member, now)?;
        tx.commit()?;
        self.saved_patterns(None, now)
    }
}
