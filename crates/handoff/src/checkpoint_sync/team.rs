//! One compare-and-swap Git ref per team rule. Only reviewed portable fields
//! cross the boundary. Source references and local IDs are never serialized.
use super::{TRANSPORT_NAME, Transport, git, git_stdout, write_revision};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, time::Duration};

const PREFIX: &str = "refs/memora/rules/v1/";
const FILE: &str = "rule.json";
const LIMIT: usize = 16384;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub body: String,
    pub topic: String,
    pub condition: String,
}
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub id: String,
    pub version: i64,
    // Tombstones contain no text.
    pub rule: Option<Rule>,
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid team identity"
    );
    Ok(())
}

impl Packet {
    fn validate(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        ensure!(
            self.id == id && self.version >= 2 && self.rule.is_some() == (self.version % 2 == 0),
            "invalid rule identity or version"
        );
        if let Some(rule) = &self.rule {
            for (text, max) in [
                (&rule.body, 2048),
                (&rule.topic, 128),
                (&rule.condition, 128),
            ] {
                ensure!(
                    !text.is_empty()
                        && text.trim() == text
                        && text.len() <= max
                        && !text.chars().any(char::is_control)
                        && !memora_storage::sensitive(text),
                    "invalid team rule field"
                );
            }
            ensure!(
                rule.topic == rule.topic.to_lowercase(),
                "invalid team topic"
            );
        }
        Ok(())
    }
}

pub struct Remote<'a>(Transport<'a>);
impl<'a> Remote<'a> {
    pub fn new(root: &'a Path, name: &str, push: bool) -> Result<Self> {
        let mut transport = Transport::new(root, name, push)?;
        transport.command_timeout = Some(Duration::from_secs(30));
        Ok(Self(transport))
    }
    pub fn key(&self) -> String {
        blake3::hash(self.0.url.as_bytes()).to_hex().to_string()
    }
    pub fn tips(&self) -> Result<BTreeMap<String, String>> {
        let (status, out) = self.0.run(
            self.0.command().args([
                "ls-remote",
                "--refs",
                "--",
                TRANSPORT_NAME,
                &format!("{PREFIX}*"),
            ]),
            "list team rules",
        )?;
        ensure!(
            status.success() && out.len() <= 1024 * 1024,
            "team listing failed or too large"
        );
        let mut tips = BTreeMap::new();
        for line in std::str::from_utf8(&out)?.lines() {
            let (hash, path) = line.split_once('\t').context("invalid rule ref")?;
            let id = path.strip_prefix(PREFIX).context("wrong namespace")?;
            validate_id(id)?;
            ensure!(
                matches!(hash.len(), 40 | 64) && hash.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid Git tip"
            );
            tips.insert(id.to_owned(), hash.to_owned());
        }
        Ok(tips)
    }
    fn read(&self, id: &str, tip: &str) -> Result<Packet> {
        let path = format!("{tip}:{FILE}");
        let size = String::from_utf8(git_stdout(self.0.path(), &["cat-file", "-s", &path])?)?;
        ensure!(
            size.trim().parse::<usize>()? <= LIMIT,
            "team rule too large"
        );
        let packet: Packet =
            serde_json::from_slice(&git_stdout(self.0.path(), &["cat-file", "blob", &path])?)?;
        packet.validate(id)?;
        Ok(packet)
    }
    pub fn pull(&self, id: &str, expected: &str, previous: Option<&str>) -> Result<Packet> {
        validate_id(id)?;
        let tip = self
            .0
            .fetch(&format!("{PREFIX}{id}"))?
            .context("team ref vanished")?;
        ensure!(tip == expected, "tip changed, retry pull");
        if let Some(old) = previous {
            ensure!(
                matches!(old.len(), 40 | 64)
                    && old.bytes().all(|b| b.is_ascii_hexdigit())
                    && git::is_ancestor(self.0.path(), old, &tip)?,
                "team history diverged"
            );
        }
        self.read(id, &tip)
    }
    pub fn push(
        &self,
        packet: &Packet,
        expected: Option<&str>,
        now: i64,
        before_send: impl FnOnce(&str) -> Result<()>,
    ) -> Result<String> {
        packet.validate(&packet.id)?;
        let data = serde_json::to_vec(packet)?;
        ensure!(data.len() <= LIMIT, "team rule too large");
        let reference = format!("{PREFIX}{}", packet.id);
        let parent = self.0.fetch(&reference)?;
        if let Some(tip) = &parent {
            let existing = self.read(&packet.id, tip)?;
            if existing == *packet {
                return Ok(tip.clone());
            }
            ensure!(
                existing.version < packet.version,
                "newer or conflicting remote revision"
            );
        }
        ensure!(
            expected == parent.as_deref(),
            "team rule changed remotely, check conflict before publishing"
        );
        let revision = write_revision(
            self.0.path(),
            &data,
            expected,
            now,
            FILE,
            "Update Memora team rule",
        )?;
        before_send(&revision)?;
        let lease = format!(
            "--force-with-lease={reference}:{}",
            expected.unwrap_or_default()
        );
        let (status, _) = self.0.run(
            self.0.command().args([
                "push",
                "--porcelain",
                &lease,
                "--",
                TRANSPORT_NAME,
                &format!("{revision}:{reference}"),
            ]),
            "publish team rule",
        )?;
        ensure!(
            status.success(),
            "team publication failed or advanced concurrently, retry"
        );
        Ok(revision)
    }
}
