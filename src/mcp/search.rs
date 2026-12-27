//! Connection-local MCP adapter. Only the enabled router supplies documents.
use super::hybrid::Hybrid;
use rmcp::model::Tool;
use serde_json::Value;
use std::collections::HashSet;
use tool_retrieval::Document;

mod planner;
#[cfg(test)]
use super::reads;

pub(super) struct Index {
    names: Vec<String>,
    numeric: HashSet<String>,
    planner: planner::Planner,
    sparse: tool_retrieval::Index,
    hybrid: Option<Hybrid>,
    reranker: Option<super::rerank::Reranker>,
}

pub(super) const SHORTLIST: usize = 3;
pub(super) const PREFIX_PAGE: usize = 8;

pub(super) struct Matches<'a> {
    pub names: Vec<&'a str>,
    pub page_size: usize,
}

fn before_exclusions(clean: &str) -> &str {
    [" do not ", " don't ", "，不要", "，别", "，无需"]
        .iter()
        .filter_map(|sep| clean.split_once(sep).map(|(head, _)| head))
        .min_by_key(|head| head.len())
        .unwrap_or(clean)
}

fn split_steps(query: &str) -> Option<(&str, &str)> {
    [
        " then ",
        " now ",
        "然后",
        "接着",
        "随后",
        "之后再",
        "后再",
        "，再",
        ",再",
    ]
    .iter()
    .filter_map(|sep| {
        let (head, tail) = query.rsplit_once(sep)?;
        // 接着做 describes resuming the same task, not a new action.
        let (head, tail) = (head.trim(), tail.trim());
        (!head.is_empty() && !tail.is_empty() && (*sep != "接着" || !tail.starts_with('做')))
            .then_some((head, tail))
    })
    .min_by_key(|(_, tail)| tail.len())
}

fn destination(text: &str) -> &str {
    let query = before_exclusions(text);
    split_steps(query).map_or(query, |(_, last)| last)
}

fn literal(token: &str) -> Option<&str> {
    let name = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    (name.contains('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')))
    .then_some(name)
}

// Preserve prose next to numeric arguments only for numeric schema fields.
// Opaque argument values must never supply query terms.
fn without_assignments(query: &str, numeric: &HashSet<String>) -> String {
    let mut parts = Vec::new();
    for token in query.split_whitespace() {
        let Some((left, right)) = token.split_once('=') else {
            parts.push(token);
            continue;
        };
        let prefix = left.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if prefix.len() == left.len() {
            continue;
        }
        if !prefix.is_empty() && !prefix.is_ascii() {
            parts.push(prefix);
        }
        let key = &left[prefix.len()..];
        if !numeric.contains(key) {
            continue;
        }
        let suffix = right.trim_start_matches(|c: char| c.is_ascii_digit());
        if suffix.len() < right.len()
            && suffix.starts_with(|c: char| !c.is_ascii())
            && !suffix.contains('=')
        {
            parts.push(suffix);
        }
    }
    parts.join(" ")
}

// Only index declared field names, types and documentation. Skip instance
// values, defaults, examples and extension metadata.
fn schema_text(schema: &serde_json::Map<String, Value>) -> String {
    fn visit(node: &serde_json::Map<String, Value>, words: &mut Vec<String>) {
        for key in ["title", "description", "type", "format"] {
            if let Some(text) = node.get(key).and_then(Value::as_str) {
                words.push(text.to_owned());
            }
        }
        for key in ["properties", "$defs", "definitions"] {
            if let Some(fields) = node.get(key).and_then(Value::as_object) {
                for (name, field) in fields {
                    words.push(name.clone());
                    if let Some(child) = field.as_object() {
                        visit(child, words);
                    }
                }
            }
        }
        for key in ["items", "anyOf", "oneOf", "allOf"] {
            if let Some(child) = node.get(key) {
                if let Some(obj) = child.as_object() {
                    visit(obj, words);
                }
                if let Some(children) = child.as_array() {
                    for obj in children.iter().filter_map(Value::as_object) {
                        visit(obj, words);
                    }
                }
            }
        }
    }
    let mut words = vec![];
    visit(schema, &mut words);
    words.join(" ")
}

fn bilingual_aliases(name: &str, read_only: bool) -> Vec<String> {
    let mut action = Vec::new();
    let mut object = Vec::new();
    for part in name.split(['.', '_', '-']) {
        match part.to_ascii_lowercase().as_str() {
            "search" => action.push("搜索"),
            "recall" => action.push("召回"),
            "list" => action.push("列出"),
            "get" | "show" | "inspect" | "read" => action.push("查看"),
            "query" => action.push("查询"),
            "verify" => action.push("验证"),
            "explain" => action.push("解释"),
            "neighbors" | "callers" => action.push("查找调用关系"),
            "history" => action.push("历史"),
            "store" | "save" => action.push("保存"),
            "update" => action.push("更新"),
            "create" | "record" => action.push("创建"),
            "bind" => action.push("绑定"),
            "approve" | "accept" => action.push("批准"),
            "reject" | "dismiss" => action.push("拒绝"),
            "delete" | "remove" => action.push("删除"),
            "memory" => object.push("记忆"),
            "knowledge" | "domain" => object.push("知识"),
            "code" => object.push("代码"),
            "tool" => object.push("工具"),
            "session" | "handoff" => object.push("会话"),
            "checkpoint" => object.push("检查点"),
            "project" | "workspace" => object.push("项目"),
            "dependency" | "dependencies" => object.push("依赖"),
            "graph" => object.push("关系图"),
            _ => {}
        }
    }
    let mut aliases = Vec::new();
    if !action.is_empty() || !object.is_empty() {
        aliases.push(format!("{}{}", action.join(""), object.join("")));
        aliases.push(format!("{}{}", object.join(""), action.join("")));
    }
    let _ = read_only;
    aliases.sort();
    aliases.dedup();
    aliases
}

impl Index {
    pub fn new(tools: Vec<Tool>) -> Self {
        Self::build(tools, None, None, None, None)
            .expect("building without expansion is infallible")
    }

    pub fn build(
        mut tools: Vec<Tool>,
        port: Option<u16>,
        min_cosine: Option<f64>,
        mut expansion: Option<super::expansion::Generator>,
        rerank: Option<(u16, String)>,
    ) -> anyhow::Result<Self> {
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools.retain(|t| t.name != "tool.search");
        let planner = planner::Planner::new(&tools);
        let mut numeric = HashSet::new();
        let mut opaque = HashSet::new();
        let mut docs = Vec::new();
        for tool in tools {
            if let Some(props) = tool
                .input_schema
                .get("properties")
                .and_then(serde_json::Value::as_object)
            {
                for (key, schema) in props {
                    let number =
                        |ty: &serde_json::Value| matches!(ty.as_str(), Some("integer" | "number"));
                    let ty = &schema["type"];
                    if number(ty)
                        || ty.as_array().is_some_and(|types| {
                            types.iter().any(number)
                                && types.iter().all(|t| t == "null" || number(t))
                        })
                    {
                        numeric.insert(key.clone());
                    } else {
                        opaque.insert(key.clone());
                    }
                }
            }
            let mut doc = Document {
                name: tool.name.to_string(),
                description: format!(
                    "{} {}",
                    tool.title.as_deref().unwrap_or_default(),
                    tool.description.as_deref().unwrap_or_default()
                )
                .trim()
                .to_owned(),
                inputs: schema_text(&tool.input_schema),
                outputs: tool
                    .output_schema
                    .as_deref()
                    .map(schema_text)
                    .unwrap_or_default(),
                queries: bilingual_aliases(
                    &tool.name,
                    tool.annotations
                        .as_ref()
                        .and_then(|a| a.read_only_hint)
                        .unwrap_or(false),
                ),
            };
            if let Some(generator) = &mut expansion {
                doc.queries = generator.queries(&doc)?;
            }
            docs.push(doc);
        }
        numeric.retain(|key| !opaque.contains(key));
        let mut sparse = tool_retrieval::Index::new(&docs);
        if let Some(min) = min_cosine {
            sparse = sparse.with_min_cosine(min);
        }
        Ok(Self {
            names: docs.iter().map(|d| d.name.clone()).collect(),
            numeric,
            planner,
            sparse,
            reranker: rerank
                .map(|(port, model)| super::rerank::Reranker::new(port, &model, &docs))
                .transpose()?,
            hybrid: port.map(|p| Hybrid::new(p, &docs)),
        })
    }

    pub fn search(&self, query: &str) -> Matches<'_> {
        let clean = without_assignments(&query.to_ascii_lowercase(), &self.numeric);
        self.lookup(&clean)
    }

    fn lookup(&self, request: &str) -> Matches<'_> {
        // Shorten only for recall. The judge needs the sanitized request,
        // including exclusions and any preceding steps that establish scope.
        let query = destination(request);
        let single = !query.contains(char::is_whitespace);
        if single && let Some(name) = self.names.iter().find(|n| n.eq_ignore_ascii_case(query)) {
            return Matches {
                names: vec![name],
                page_size: PREFIX_PAGE,
            };
        }
        if single
            && query.contains('.')
            && query
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        {
            return Matches {
                names: self
                    .names
                    .iter()
                    .filter(|n| n.to_ascii_lowercase().starts_with(query))
                    .map(String::as_str)
                    .collect(),
                page_size: PREFIX_PAGE,
            };
        }
        if let Some(name) = query.split_whitespace().find_map(literal) {
            return Matches {
                names: self
                    .names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(name))
                    .map(String::as_str)
                    .into_iter()
                    .collect(),
                page_size: SHORTLIST,
            };
        }
        if !query.chars().any(char::is_alphanumeric) {
            return Matches {
                names: vec![],
                page_size: SHORTLIST,
            };
        }
        let dense = self
            .hybrid
            .as_ref()
            .and_then(|hybrid| tokio::task::block_in_place(|| hybrid.scores(query)));
        let ranked = if let Some(reranker) = &self.reranker {
            let pool = self.sparse.candidates(query, dense.as_deref());
            if pool.is_empty() {
                pool
            } else {
                tokio::task::block_in_place(|| reranker.rank(request, &pool)).unwrap_or_else(|_| {
                    eprintln!("Tool reranker unavailable or invalid, using retrieval scores");
                    self.sparse.search(query, dense.as_deref())
                })
            }
        } else {
            self.sparse.search(query, dense.as_deref())
        };
        // A later embedding outage must never move results across offsets.
        let limit = if self.hybrid.is_some() || self.reranker.is_some() {
            SHORTLIST
        } else {
            tool_retrieval::CANDIDATES
        };
        Matches {
            names: ranked
                .iter()
                .take(limit)
                .map(|&(id, _)| self.names[id].as_str())
                .collect(),
            page_size: SHORTLIST,
        }
    }
}

#[cfg(test)]
mod tests;
