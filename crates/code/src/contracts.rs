//! Ephemeral joins of explicit repositories. Stored cross-project hints are never read grants.
use crate::{GitRepo, RevisionGraph, RevisionPathRules, navigation, parse};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tree_sitter::{Node, Parser};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct Location {
    path: String,
    line: usize,
}
#[derive(Clone, Serialize)]
struct Site {
    #[serde(flatten)]
    location: Location,
    tests: BTreeSet<Location>,
    #[serde(skip)]
    fingerprint: blake3::Hash,
}
type Sites = BTreeMap<String, Vec<Site>>;
#[derive(Serialize)]
struct Revision {
    root: PathBuf,
    commit: String,
    skipped: usize,
}
#[derive(Serialize)]
struct Link {
    contract: String,
    change: &'static str,
    provider: Vec<Site>,
    previous: Vec<Site>,
    peer: usize,
    consumers: Vec<Site>,
}
#[derive(Serialize)]
pub struct Impact {
    provider: Revision,
    base: Option<Revision>,
    peers: Vec<Revision>,
    links: Vec<Link>,
    truncated: bool,
}
struct Snapshot {
    revision: Revision,
    offers: Sites,
    uses: Sites,
}

fn open(path: &Path) -> Result<GitRepo> {
    let root = path.canonicalize()?;
    let repo = GitRepo::open(root.to_str().context("non UTF-8 project")?)?;
    ensure!(repo.worktree_root()? == root, "specify a Git worktree root");
    Ok(repo)
}
pub fn impact(project: &str, peers: &[PathBuf], base: Option<&str>) -> Result<Impact> {
    ensure!((1..=8).contains(&peers.len()), "select one to eight peers");
    let repo = open(Path::new(project))?;
    let current = snapshot(&repo, "HEAD")?;
    let previous = base.map(|rev| snapshot(&repo, rev)).transpose()?;
    let mut keys: BTreeSet<_> = current.offers.keys().collect();
    if let Some(old) = &previous {
        keys.extend(old.offers.keys());
    }
    let mut revisions = Vec::new();
    let mut seen = BTreeSet::from([repo.root().to_owned()]);
    let mut links = Vec::new();
    let mut truncated = false;
    for (peer, path) in peers.iter().enumerate() {
        let other = open(path)?;
        ensure!(seen.insert(other.root().to_owned()), "duplicate repository");
        let client = snapshot(&other, "HEAD")?;
        revisions.push(client.revision);
        for &key in &keys {
            let Some(consumers) = client.uses.get(key) else {
                continue;
            };
            let now = current.offers.get(key);
            let old = previous.as_ref().and_then(|s| s.offers.get(key));
            let change = match (base, old, now) {
                (None, ..) => "present",
                (_, None, _) => "added",
                (_, _, None) => "removed",
                (_, Some(a), Some(b))
                    if a.iter()
                        .map(|x| x.fingerprint)
                        .eq(b.iter().map(|x| x.fingerprint)) =>
                {
                    continue;
                }
                _ => "changed",
            };
            if links.len() >= 128 {
                truncated = true;
                break;
            }
            let mut bounded = |s: Option<&Vec<Site>>| {
                let sites = s.map(Vec::as_slice).unwrap_or_default();
                truncated |= sites.len() > 8;
                sites.iter().take(8).cloned().collect()
            };
            links.push(Link {
                contract: key.clone(),
                change,
                provider: bounded(now),
                previous: bounded(old),
                peer,
                consumers: bounded(Some(consumers)),
            });
        }
    }
    for (path, rev) in std::iter::once((Path::new(project), &current.revision))
        .chain(peers.iter().map(PathBuf::as_path).zip(&revisions))
    {
        let repo = open(path)?;
        ensure!(
            repo.root() == rev.root && repo.resolve("HEAD")? == rev.commit,
            "repository changed during analysis"
        );
    }
    Ok(Impact {
        provider: current.revision,
        base: previous.map(|p| p.revision),
        peers: revisions,
        links,
        truncated,
    })
}

struct Index<'a> {
    by_file: BTreeMap<&'a str, Vec<&'a crate::RevSymbol>>,
    symbols: BTreeMap<&'a str, &'a crate::RevSymbol>,
    callers: BTreeMap<&'a str, Vec<&'a str>>,
}
impl<'a> Index<'a> {
    fn new(graph: &'a RevisionGraph) -> Self {
        let mut index = Self {
            by_file: BTreeMap::new(),
            symbols: BTreeMap::new(),
            callers: BTreeMap::new(),
        };
        for s in &graph.symbols {
            index.by_file.entry(&s.path).or_default().push(s);
            index.symbols.insert(&s.id, s);
        }
        for r in &graph.relations {
            if matches!(r.kind.as_str(), "CALLS" | "TESTS")
                && index.symbols.contains_key(r.to_id.as_str())
            {
                index.callers.entry(&r.to_id).or_default().push(&r.from_id);
            }
        }
        index
    }
    fn site(&self, path: &str, line: usize, text: &str, handler: Option<&str>) -> Site {
        let location = Location {
            path: path.to_owned(),
            line,
        };
        let mut tests = BTreeSet::new();
        if navigation::test_file(path) {
            tests.insert(location.clone());
        }
        let mut hash = blake3::Hasher::new();
        hash.update(text.as_bytes());
        let mut stack = Vec::new();
        let symbols = self.by_file.get(path).into_iter().flatten();
        let owner = symbols
            .clone()
            .filter(|s| s.start <= line && line <= s.end)
            .min_by_key(|s| s.end - s.start);
        let callback = handler.and_then(|name| symbols.clone().find(|s| s.name == name));
        for symbol in [owner, callback].into_iter().flatten() {
            hash.update(symbol.body_hash.as_bytes());
            stack.push(symbol.id.as_str());
        }
        let mut seen = BTreeSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if seen.len() > 256 || tests.len() >= 8 {
                break;
            }
            if let Some(s) = self.symbols.get(id)
                && (s.is_test || navigation::test_file(&s.path))
            {
                tests.insert(Location {
                    path: s.path.clone(),
                    line: s.start,
                });
            }
            stack.extend(self.callers.get(id).into_iter().flatten().take(64));
        }
        Site {
            location,
            tests,
            fingerprint: hash.finalize(),
        }
    }
}
fn snapshot(repo: &GitRepo, rev: &str) -> Result<Snapshot> {
    let commit = repo.resolve(rev)?;
    let paths = RevisionPathRules::default().select(repo, &commit)?.source;
    ensure!(
        paths.len() <= 20000,
        "too many source files for contract scan"
    );
    let mut graph = RevisionGraph::load_unresolved_cached(repo, &commit, None, Some(&paths))?;
    graph.resolve_links()?;
    let index = Index::new(&graph);
    let mut out = Snapshot {
        revision: Revision {
            root: repo.root().into(),
            commit: commit.clone(),
            skipped: 0,
        },
        offers: Sites::new(),
        uses: Sites::new(),
    };
    let mut count = 0;
    for chunk in paths.chunks(32) {
        let blobs = repo.tree_blobs(&commit, chunk)?;
        out.revision.skipped += chunk.len() - blobs.len();
        for (path, src) in blobs {
            let Some(lang) = parse::grammar(Path::new(&path)) else {
                continue;
            };
            let mut parser = Parser::new();
            parser.set_language(&lang)?;
            let Some(tree) = parser.parse(&src, None) else {
                out.revision.skipped += 1;
                continue;
            };
            if tree.root_node().has_error() {
                out.revision.skipped += 1;
                continue;
            }
            let mut cursor = tree.walk();
            loop {
                let n = cursor.node();
                if let Some((provider, key, handler)) = contract(n, &src) {
                    count += 1;
                    ensure!(count <= 10000, "too many contract sites");
                    let sites = if provider {
                        &mut out.offers
                    } else {
                        &mut out.uses
                    };
                    sites.entry(key).or_default().push(index.site(
                        &path,
                        n.start_position().row + 1,
                        &src[n.byte_range()],
                        handler,
                    ));
                }
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        break;
                    }
                }
                if cursor.depth() == 0 {
                    break;
                }
            }
        }
    }
    Ok(out)
}

fn child<'a>(n: Node<'a>, kind: &str) -> Option<Node<'a>> {
    n.named_children(&mut n.walk()).find(|c| c.kind() == kind)
}
fn literal(s: &str) -> Option<&str> {
    if s.len() < 3 || s.len() > 256 {
        return None;
    }
    let q = s.chars().next()?;
    if !matches!(q, '"' | '\'' | '`') || !s.ends_with(q) {
        return None;
    }
    let value = &s[1..s.len() - 1];
    (!value.contains([q, '\\', '$']) && !value.contains(char::is_whitespace)).then_some(value)
}
fn contract<'a>(n: Node, src: &'a str) -> Option<(bool, String, Option<&'a str>)> {
    let text = |node: Node| &src[node.byte_range()];
    match n.kind() {
        "field_definition" | "field" => {
            let offer = n.kind() == "field_definition";
            let root = if offer {
                let parent = n.parent()?.parent()?;
                if !matches!(
                    parent.kind(),
                    "object_type_definition" | "object_type_extension"
                ) {
                    return None;
                }
                text(child(parent, "name")?).to_ascii_lowercase()
            } else {
                let op = n.parent()?.parent()?.parent()?;
                if op.kind() != "operation_definition" {
                    return None;
                }
                child(op, "operation_type")
                    .map(text)
                    .unwrap_or("query")
                    .to_string()
            };
            if !matches!(root.as_str(), "query" | "mutation" | "subscription") {
                return None;
            }
            return Some((
                offer,
                format!("graphql {root} {}", text(child(n, "name")?)),
                None,
            ));
        }
        "call" | "call_expression" => {}
        _ => return None,
    }
    let func = text(n.child_by_field_name("function")?);
    let args = n.child_by_field_name("arguments")?;
    let path = literal(text(args.named_child(0)?))?;
    let second = args.named_child(1);
    let handler = second.filter(|c| c.kind() == "identifier").map(text);
    let (object, verb) = func.rsplit_once('.').unwrap_or(("", func));
    let (offer, method) = match (object, verb) {
        ("", "fetch") => {
            let mut method = "GET";
            if let Some(options) = second {
                if options.kind() != "object" {
                    return None;
                }
                for pair in options.named_children(&mut options.walk()) {
                    if pair.kind() != "pair" {
                        return None;
                    }
                    let key = text(pair.child_by_field_name("key")?);
                    if literal(key).unwrap_or(key) == "method" {
                        method = literal(text(pair.child_by_field_name("value")?))?;
                    }
                }
            }
            (false, method)
        }
        ("app" | "router" | "server", _) => (true, verb),
        ("axios" | "requests" | "http" | "client", _) => (false, verb),
        (_, "emit" | "publish" | "Publish" | "on" | "subscribe" | "Subscribe" | "listen")
            if !object.is_empty() && !path.starts_with('/') =>
        {
            return Some((
                matches!(verb, "publish" | "Publish" | "emit"),
                format!("message {path}"),
                handler,
            ));
        }
        _ => return None,
    };
    let method = method.to_ascii_uppercase();
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS"
    ) || !path.starts_with('/')
        || path.starts_with("//")
    {
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    Some((offer, format!("http {method} {path}"), handler))
}
