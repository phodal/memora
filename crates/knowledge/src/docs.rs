//! Discover and extract non-Markdown project documentation with provenance.
//!
//! Markdown ingestion stays in `extract`. This module covers structured text,
//! ticket/spec records, Office documents and PDF, and never panics on malformed files.

mod office;
use crate::extract::read_project_bytes;
use anyhow::Result;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const MAX_DOC_BYTES: u64 = 4_194_304;
const MAX_TEXT_CHARS: usize = 200_000;
const MAX_STRUCTURED_BYTES: u64 = 262_144;
pub(crate) const MAX_DECOMPRESSED_BYTES: u64 = 8_388_608;
const MAX_PDF_TOTAL_DECOMPRESSED_BYTES: u64 = 16_777_216;

#[derive(Clone, Debug)]
pub struct ExtractedDoc {
    pub format: &'static str,
    pub blocks: Vec<DocBlock>,
}

#[derive(Clone, Debug)]
pub struct DocBlock {
    pub anchor: String,
    pub heading: String,
    pub body: String,
}

#[derive(Clone, Debug)]
pub enum ExtractOutcome {
    Text(ExtractedDoc),
    Skip(&'static str),
}

pub fn is_doc_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    DOC_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

pub fn collect_project_docs(root: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for dir in DOC_DIRS {
        collect_under(&root.join(dir), root, &mut files)?;
    }
    collect_recognized(root, root, 0, &mut files)?;
    files.sort();
    files.dedup();
    Ok(files)
}

const DOC_EXTENSIONS: &[&str] = &[
    "md", "txt", "rst", "adoc", "json", "yaml", "yml", "docx", "pdf", "xlsx", "pptx",
];
const TEXT_EXTENSIONS: &[&str] = &["txt", "rst", "adoc"];
const STRUCTURED_EXTENSIONS: &[&str] = &["json", "yaml", "yml"];
const OFFICE_EXTENSIONS: &[&str] = &["docx", "pdf", "xlsx", "pptx"];
const DOC_DIRS: &[&str] = &[
    "docs",
    "adr",
    "adrs",
    "rfcs",
    "rfc",
    "specs",
    "spec",
    "tickets",
    "issues",
    "architecture",
    "design",
    "doc",
];
const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    ".venv",
    "venv",
    "__pycache__",
    "coverage",
    ".idea",
    ".tox",
    "Pods",
];
const LOCK_NAMES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "cargo.lock",
    "composer.lock",
    "poetry.lock",
    "go.sum",
    "gemfile.lock",
    "pipfile.lock",
];

fn collect_under(dir: &Path, root: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    walk(dir, root, 0, true, files)
}

fn collect_recognized(
    dir: &Path,
    root: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    walk(dir, root, depth, false, files)
}

fn walk(
    dir: &Path,
    root: &Path,
    depth: usize,
    docs_tree: bool,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    if depth > 8 || !dir.is_dir() {
        return Ok(());
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip)) {
                continue;
            }
            let child_docs = docs_tree
                || DOC_DIRS
                    .iter()
                    .any(|allowed| name.eq_ignore_ascii_case(allowed));
            if docs_tree || child_docs || depth < 3 {
                walk(&path, root, depth + 1, child_docs, files)?;
            }
            continue;
        }
        if !path.is_file() {
            continue;
        }
        if eligible_file(root, &path, docs_tree) {
            files.push(path);
        }
    }
    Ok(())
}

fn eligible_file(root: &Path, path: &Path, docs_tree: bool) -> bool {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if LOCK_NAMES.iter().any(|lock| name == *lock) {
        return false;
    }
    if matches!(
        name.as_str(),
        "package.json" | "tsconfig.json" | "composer.json" | "cargo.toml"
    ) && !docs_tree
    {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if TEXT_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name);
    }
    if OFFICE_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name) || depth_from_root(root, path) <= 2;
    }
    if STRUCTURED_EXTENSIONS.contains(&ext.as_str()) {
        return docs_tree || recognized_name(&name) || looks_like_schema_file(path);
    }
    false
}

fn depth_from_root(root: &Path, path: &Path) -> usize {
    path.strip_prefix(root)
        .map(|rel| rel.components().count())
        .unwrap_or(99)
}

fn recognized_name(name: &str) -> bool {
    [
        "adr", "rfc", "spec", "ticket", "issue", "design", "openapi", "swagger",
    ]
    .iter()
    .any(|token| name.contains(token))
}

fn looks_like_schema_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.len() > MAX_STRUCTURED_BYTES {
        return false;
    }
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    recognized_schema(&text)
}

pub fn extract_document(root: &Path, path: &Path) -> ExtractOutcome {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = match read_project_bytes(root, path, MAX_DOC_BYTES) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return ExtractOutcome::Skip("unreadable"),
        Err(_) => return ExtractOutcome::Skip("unreadable"),
    };
    match ext.as_str() {
        "txt" => text_blocks("txt", &bytes),
        "rst" => rst_blocks(&bytes),
        "adoc" => adoc_blocks(&bytes),
        "json" => structured_blocks("json", &bytes, true),
        "yaml" | "yml" => structured_blocks("yaml", &bytes, false),
        "docx" => docx_blocks(&bytes),
        "xlsx" | "pptx" => office::extract(&bytes, ext == "xlsx"),
        "pdf" => pdf_blocks(&bytes),
        _ => ExtractOutcome::Skip("unsupported"),
    }
}

fn text_blocks(format: &'static str, bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    ExtractOutcome::Text(ExtractedDoc {
        format,
        blocks: heading_blocks(&text, |line, _| txt_heading(line)),
    })
}

fn rst_blocks(bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut body = String::new();
    let mut start = 1usize;
    let mut section = 0usize;
    let flush = |blocks: &mut Vec<DocBlock>,
                 heading: &str,
                 body: &str,
                 _start: usize,
                 section: &mut usize| {
        if heading.is_empty() && body.trim().is_empty() {
            return;
        }
        *section += 1;
        blocks.push(DocBlock {
            anchor: format!("section:{section}"),
            heading: if heading.is_empty() {
                format!("Section {section}")
            } else {
                heading.to_string()
            },
            body: body.trim().to_string(),
        });
    };
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let next = lines.get(index + 1).copied().unwrap_or("");
        if !line.trim().is_empty() && is_rst_underline(next, line.trim().len()) {
            flush(&mut blocks, &heading, &body, start, &mut section);
            heading = line.trim().to_string();
            body.clear();
            start = index + 1;
            index += 2;
            continue;
        }
        if heading.is_empty() && body.is_empty() {
            start = index + 1;
        }
        body.push_str(line);
        body.push('\n');
        index += 1;
    }
    flush(&mut blocks, &heading, &body, start, &mut section);
    ExtractOutcome::Text(ExtractedDoc {
        format: "rst",
        blocks,
    })
}

fn is_rst_underline(line: &str, title_len: usize) -> bool {
    let trimmed = line.trim();
    trimmed.len() >= title_len.max(3)
        && trimmed
            .chars()
            .all(|c| matches!(c, '=' | '-' | '~' | '^' | '"' | '\'' | '#' | '*'))
        && trimmed
            .chars()
            .all(|c| c == trimmed.chars().next().unwrap())
}

fn adoc_blocks(bytes: &[u8]) -> ExtractOutcome {
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    ExtractOutcome::Text(ExtractedDoc {
        format: "adoc",
        blocks: heading_blocks(&text, |line, _| adoc_heading(line)),
    })
}

fn heading_blocks(text: &str, heading_of: impl Fn(&str, usize) -> Option<String>) -> Vec<DocBlock> {
    let mut blocks = Vec::new();
    let mut heading = String::new();
    let mut body = String::new();
    let mut start = 1usize;
    let mut section = 0usize;
    let flush = |blocks: &mut Vec<DocBlock>,
                 heading: &str,
                 body: &str,
                 _start: usize,
                 section: &mut usize| {
        if heading.is_empty() && body.trim().is_empty() {
            return;
        }
        *section += 1;
        blocks.push(DocBlock {
            anchor: format!("section:{section}"),
            heading: if heading.is_empty() {
                format!("Section {section}")
            } else {
                heading.to_string()
            },
            body: body.trim().to_string(),
        });
    };
    for (index, line) in text.lines().enumerate() {
        if let Some(title) = heading_of(line, index) {
            flush(&mut blocks, &heading, &body, start, &mut section);
            heading = title;
            body.clear();
            start = index + 1;
            continue;
        }
        if heading.is_empty() && body.is_empty() && line.trim().is_empty() {
            continue;
        }
        body.push_str(line);
        body.push('\n');
    }
    flush(&mut blocks, &heading, &body, start, &mut section);
    if blocks.is_empty() && !text.trim().is_empty() {
        blocks.push(DocBlock {
            anchor: "section:1".into(),
            heading: clip_heading(text),
            body: text.trim().to_string(),
        });
    }
    blocks
}

fn txt_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix('#') {
        let title = rest.trim_start_matches('#').trim();
        if title.len() >= 3 {
            return Some(title.to_string());
        }
    }
    if trimmed.len() >= 3
        && trimmed.len() <= 80
        && trimmed.chars().all(|c| !c.is_lowercase())
        && trimmed.chars().any(|c| c.is_ascii_alphabetic())
    {
        return Some(trimmed.to_string());
    }
    None
}

fn adoc_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('=') {
        return None;
    }
    let title = trimmed.trim_start_matches('=').trim();
    if title.len() >= 3 {
        Some(title.to_string())
    } else {
        None
    }
}

fn structured_blocks(format: &'static str, bytes: &[u8], json: bool) -> ExtractOutcome {
    if bytes.len() as u64 > MAX_STRUCTURED_BYTES {
        return ExtractOutcome::Skip("too_large");
    }
    let Some(text) = utf8_text(bytes) else {
        return ExtractOutcome::Skip("malformed");
    };
    let value = if json {
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(value) => value,
            Err(_) => return ExtractOutcome::Skip("malformed"),
        }
    } else {
        match yaml_to_json(&text) {
            Some(value) => value,
            None => return ExtractOutcome::Skip("malformed"),
        }
    };
    if !recognized_value(&value) && !recognized_schema(&text) {
        return ExtractOutcome::Skip("unrecognized_schema");
    }
    let mut blocks = Vec::new();
    collect_records(&value, "record", &mut blocks);
    if blocks.is_empty() {
        return ExtractOutcome::Skip("empty");
    }
    ExtractOutcome::Text(ExtractedDoc { format, blocks })
}

fn recognized_schema(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "\"openapi\"",
        "openapi:",
        "\"swagger\"",
        "swagger:",
        "\"ticket\"",
        "ticket:",
        "\"adr\"",
        "\"rfc\"",
        "\"spec\"",
    ]
    .iter()
    .any(|token| lower.contains(token))
        || (lower.contains("title")
            && (lower.contains("status")
                || lower.contains("description")
                || lower.contains("kind")))
}

fn recognized_value(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            let keys: BTreeSet<_> = map.keys().map(|k| k.to_ascii_lowercase()).collect();
            keys.contains("openapi")
                || keys.contains("swagger")
                || keys.contains("ticket")
                || (keys.contains("title")
                    && (keys.contains("status")
                        || keys.contains("description")
                        || keys.contains("kind")
                        || keys.contains("id")))
                || map.values().any(recognized_value)
        }
        serde_json::Value::Array(items) => items.iter().any(recognized_value),
        _ => false,
    }
}

fn collect_records(value: &serde_json::Value, prefix: &str, blocks: &mut Vec<DocBlock>) {
    match value {
        serde_json::Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_records(item, &format!("{prefix}:{}", index + 1), blocks);
            }
        }
        serde_json::Value::Object(map) => {
            let id = string_field(map, &["id", "key", "ticket", "name", "title"])
                .unwrap_or_else(|| prefix.to_string());
            let title = string_field(map, &["title", "name", "summary", "id"])
                .unwrap_or_else(|| id.clone());
            let mut body = String::new();
            for key in [
                "summary",
                "description",
                "status",
                "decision",
                "context",
                "body",
                "details",
            ] {
                if let Some(text) = string_field(map, &[key]) {
                    body.push_str(key);
                    body.push_str(": ");
                    body.push_str(&text);
                    body.push('\n');
                }
            }
            if let Some(info) = map.get("info") {
                collect_records(info, "record:info", blocks);
            }
            if title.len() >= 3 || !body.trim().is_empty() {
                blocks.push(DocBlock {
                    anchor: format!("record:{id}"),
                    heading: title,
                    body,
                });
            }
            if let Some(paths) = map.get("paths").and_then(|v| v.as_object()) {
                for (path, _) in paths.iter().take(32) {
                    blocks.push(DocBlock {
                        anchor: format!("record:path:{path}"),
                        heading: format!("API {path}"),
                        body: format!("OpenAPI path {path}"),
                    });
                }
            }
        }
        _ => {}
    }
}

fn string_field(map: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = map.get(*key) {
            if let Some(text) = value.as_str() {
                let text = text.trim();
                if !text.is_empty() {
                    return Some(text.to_string());
                }
            }
            if let Some(number) = value.as_i64() {
                return Some(number.to_string());
            }
        }
    }
    None
}

fn yaml_to_json(text: &str) -> Option<serde_json::Value> {
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;
    parse_yaml_block(&lines, &mut index, 0)
}

fn parse_yaml_block(
    lines: &[&str],
    index: &mut usize,
    min_indent: usize,
) -> Option<serde_json::Value> {
    skip_yaml_lines(lines, index);
    let line = *lines.get(*index)?;
    let indent = yaml_indent(line);
    if indent < min_indent {
        return None;
    }
    let trimmed = line.trim();
    if trimmed.starts_with("- ") || trimmed == "-" {
        parse_yaml_seq(lines, index, indent)
    } else {
        parse_yaml_map(lines, index, indent)
    }
}

fn parse_yaml_seq(
    lines: &[&str],
    index: &mut usize,
    seq_indent: usize,
) -> Option<serde_json::Value> {
    let mut items = Vec::new();
    while *index < lines.len() {
        skip_yaml_lines(lines, index);
        let Some(line) = lines.get(*index) else { break };
        let indent = yaml_indent(line);
        if indent < seq_indent {
            break;
        }
        let trimmed = line.trim();
        if !(trimmed.starts_with("- ") || trimmed == "-") {
            break;
        }
        *index += 1;
        let rest = trimmed.trim_start_matches('-').trim();
        if rest.is_empty() {
            items.push(
                parse_yaml_block(lines, index, seq_indent + 1).unwrap_or(serde_json::Value::Null),
            );
        } else if let Some((key, value)) = rest.split_once(':') {
            let mut map = serde_json::Map::new();
            if value.trim().is_empty() {
                map.insert(
                    key.trim().to_string(),
                    parse_yaml_block(lines, index, indent + 1).unwrap_or(serde_json::Value::Null),
                );
            } else {
                map.insert(key.trim().to_string(), yaml_scalar(value.trim()));
            }
            while *index < lines.len() {
                skip_yaml_lines(lines, index);
                let Some(next) = lines.get(*index) else { break };
                let next_indent = yaml_indent(next);
                if next_indent <= indent {
                    break;
                }
                if next.trim().starts_with('-') {
                    break;
                }
                if let Some((k, v)) = next.trim().split_once(':') {
                    *index += 1;
                    if v.trim().is_empty() {
                        map.insert(
                            k.trim().to_string(),
                            parse_yaml_block(lines, index, next_indent + 1)
                                .unwrap_or(serde_json::Value::Null),
                        );
                    } else {
                        map.insert(k.trim().to_string(), yaml_scalar(v.trim()));
                    }
                } else {
                    break;
                }
            }
            items.push(serde_json::Value::Object(map));
        } else {
            items.push(yaml_scalar(rest));
        }
    }
    Some(serde_json::Value::Array(items))
}

fn parse_yaml_map(
    lines: &[&str],
    index: &mut usize,
    map_indent: usize,
) -> Option<serde_json::Value> {
    let mut map = serde_json::Map::new();
    while *index < lines.len() {
        skip_yaml_lines(lines, index);
        let Some(line) = lines.get(*index) else { break };
        let indent = yaml_indent(line);
        if indent < map_indent {
            break;
        }
        if indent > map_indent {
            break;
        }
        let trimmed = line.trim();
        let Some((key, value)) = trimmed.split_once(':') else {
            break;
        };
        *index += 1;
        if value.trim().is_empty() {
            map.insert(
                key.trim().to_string(),
                parse_yaml_block(lines, index, map_indent + 1).unwrap_or(serde_json::Value::Null),
            );
        } else {
            map.insert(key.trim().to_string(), yaml_scalar(value.trim()));
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(map))
    }
}

fn skip_yaml_lines(lines: &[&str], index: &mut usize) {
    while let Some(line) = lines.get(*index) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" {
            *index += 1;
        } else {
            break;
        }
    }
}

fn yaml_indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

fn yaml_scalar(value: &str) -> serde_json::Value {
    let value = value.trim().trim_matches('"').trim_matches('\'');
    if value.eq_ignore_ascii_case("true") {
        serde_json::Value::Bool(true)
    } else if value.eq_ignore_ascii_case("false") {
        serde_json::Value::Bool(false)
    } else if let Ok(number) = value.parse::<i64>() {
        serde_json::Value::Number(number.into())
    } else {
        serde_json::Value::String(value.to_string())
    }
}

fn docx_blocks(bytes: &[u8]) -> ExtractOutcome {
    let cursor = Cursor::new(bytes);
    let mut archive = match zip::ZipArchive::new(cursor) {
        Ok(archive) => archive,
        Err(_) => return ExtractOutcome::Skip("malformed"),
    };
    let xml = {
        let file = match archive.by_name("word/document.xml") {
            Ok(file) => file,
            Err(_) => return ExtractOutcome::Skip("malformed"),
        };
        match read_bounded(file, MAX_DECOMPRESSED_BYTES) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => return ExtractOutcome::Skip("malformed"),
            },
            Err(_) => return ExtractOutcome::Skip("too_large"),
        }
    };
    let text = docx_text(&xml);
    if text.trim().is_empty() {
        return ExtractOutcome::Skip("empty");
    }
    ExtractOutcome::Text(ExtractedDoc {
        format: "docx",
        blocks: heading_blocks(&text, |line, _| txt_heading(line)),
    })
}

fn docx_text(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<w:p") {
        rest = &rest[start..];
        let end = rest.find("</w:p>").unwrap_or(rest.len());
        let para = &rest[..end];
        let mut piece = String::new();
        let mut scan = para;
        while let Some(t) = scan.find("<w:t") {
            scan = &scan[t..];
            let Some(gt) = scan.find('>') else { break };
            scan = &scan[gt + 1..];
            let Some(close) = scan.find("</w:t>") else {
                break;
            };
            piece.push_str(&xml_unescape(&scan[..close]));
            scan = &scan[close + 6..];
        }
        if !piece.trim().is_empty() {
            out.push_str(piece.trim());
            out.push('\n');
        }
        rest = if end < rest.len() {
            &rest[end + 6..]
        } else {
            ""
        };
        if out.len() > MAX_TEXT_CHARS {
            break;
        }
    }
    out
}

fn pdf_blocks(bytes: &[u8]) -> ExtractOutcome {
    if !bytes.starts_with(b"%PDF") {
        return ExtractOutcome::Skip("malformed");
    }
    if pdf_encrypted(bytes) {
        return ExtractOutcome::Skip("encrypted");
    }
    let pages = match pdf_pages(bytes) {
        Ok(pages) => pages,
        Err(_) => return ExtractOutcome::Skip("malformed"),
    };
    let mut blocks = Vec::new();
    for (index, page) in pages.into_iter().enumerate() {
        let text = page.trim();
        if text.is_empty() {
            continue;
        }
        blocks.push(DocBlock {
            anchor: format!("page:{}", index + 1),
            heading: clip_heading(text),
            body: text.to_string(),
        });
    }
    if blocks.is_empty() {
        ExtractOutcome::Skip("image_only")
    } else {
        ExtractOutcome::Text(ExtractedDoc {
            format: "pdf",
            blocks,
        })
    }
}

fn pdf_encrypted(bytes: &[u8]) -> bool {
    let window = bytes.len().min(8192);
    let head = String::from_utf8_lossy(&bytes[..window]);
    let tail = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(window)..]);
    head.contains("/Encrypt") || tail.contains("/Encrypt")
}

fn pdf_pages(bytes: &[u8]) -> Result<Vec<String>> {
    let mut budget = DecompressBudget::new();
    let mut objects = parse_pdf_objects(bytes, &mut budget)?;
    expand_object_streams(&mut objects)?;
    let page_ids = pdf_page_ids(bytes, &objects);
    if page_ids.is_empty() {
        return pdf_pages_from_streams(bytes, &mut budget);
    }
    let mut pages = Vec::new();
    for page_id in page_ids.into_iter().take(64) {
        let Some(page) = objects.get(&page_id) else {
            pages.push(String::new());
            continue;
        };
        let mut text = String::new();
        for content_id in pdf_refs(&page.dict, "/Contents") {
            if let Some(content) = objects.get(&content_id)
                && let Some(stream) = content.stream.as_deref()
            {
                let piece = pdf_text_from_stream(stream);
                if !piece.is_empty() {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(&piece);
                }
            }
        }
        pages.push(text);
    }
    Ok(pages)
}

struct DecompressBudget {
    used: u64,
}

impl DecompressBudget {
    fn new() -> Self {
        Self { used: 0 }
    }

    fn charge(&mut self, decoded: u64) -> Result<()> {
        self.used = self.used.saturating_add(decoded);
        if self.used > MAX_PDF_TOTAL_DECOMPRESSED_BYTES {
            anyhow::bail!("pdf decompressed content exceeds total limit");
        }
        Ok(())
    }
}

fn pdf_pages_from_streams(bytes: &[u8], budget: &mut DecompressBudget) -> Result<Vec<String>> {
    let mut pages = Vec::new();
    let mut offset = 0;
    while let Some(rel) = find_bytes(&bytes[offset..], b"stream") {
        let start = offset + rel + 6;
        let mut data_start = start;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_rel) = find_bytes(&bytes[data_start..], b"endstream") else {
            break;
        };
        let raw = &bytes[data_start..data_start + end_rel];
        let header_from = offset + rel;
        let header_start = header_from.saturating_sub(180);
        let header = String::from_utf8_lossy(&bytes[header_start..header_from]);
        if header.contains("/ObjStm") {
            offset = data_start + end_rel + 9;
            continue;
        }
        let decoded = decode_pdf_stream(&header, raw, budget)?;
        let text = pdf_text_from_stream(&decoded);
        pages.push(text);
        offset = data_start + end_rel + 9;
        if pages.len() >= 64 {
            break;
        }
    }
    if pages.iter().all(|page| page.trim().is_empty()) {
        anyhow::bail!("pdf has no extractable text");
    }
    Ok(pages)
}

struct PdfObject {
    dict: String,
    stream: Option<Vec<u8>>,
}

fn parse_pdf_objects(
    bytes: &[u8],
    budget: &mut DecompressBudget,
) -> Result<std::collections::BTreeMap<u32, PdfObject>> {
    let mut objects = std::collections::BTreeMap::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let Some(rel) = find_obj_header(&bytes[offset..]) else {
            break;
        };
        let header_at = offset + rel;
        let header = &bytes[header_at..];
        let Some((id, body_rel)) = parse_obj_header(header) else {
            offset = header_at + 3;
            continue;
        };
        let body_at = header_at + body_rel;
        let rest = &bytes[body_at..];
        let end_rel = find_bytes(rest, b"endobj").unwrap_or(rest.len());
        let body = &rest[..end_rel];
        let (dict, stream) = split_pdf_body(body, budget)?;
        objects.insert(id, PdfObject { dict, stream });
        offset = body_at + end_rel + 6;
    }
    if objects.is_empty() {
        anyhow::bail!("pdf has no objects");
    }
    Ok(objects)
}

fn expand_object_streams(objects: &mut std::collections::BTreeMap<u32, PdfObject>) -> Result<()> {
    let stream_ids: Vec<u32> = objects
        .iter()
        .filter(|(_, obj)| obj.dict.contains("/Type /ObjStm") || obj.dict.contains("/Type/ObjStm"))
        .map(|(id, _)| *id)
        .collect();
    for stream_id in stream_ids {
        let Some(stream) = objects.get(&stream_id).and_then(|obj| obj.stream.clone()) else {
            continue;
        };
        let dict = objects
            .get(&stream_id)
            .map(|obj| obj.dict.clone())
            .unwrap_or_default();
        let count = pdf_dict_int(&dict, "/N").unwrap_or(0) as usize;
        let first = pdf_dict_int(&dict, "/First").unwrap_or(0) as usize;
        if count == 0 || first == 0 || first > stream.len() {
            continue;
        }
        let header = String::from_utf8_lossy(&stream[..first]);
        let nums: Vec<usize> = header
            .split_whitespace()
            .filter_map(|token| token.parse().ok())
            .collect();
        if nums.len() < count * 2 {
            continue;
        }
        for index in 0..count {
            let id = nums[index * 2] as u32;
            let start = first + nums[index * 2 + 1];
            let end = if index + 1 < count {
                first + nums[(index + 1) * 2 + 1]
            } else {
                stream.len()
            };
            if start >= stream.len() || end > stream.len() || start >= end {
                continue;
            }
            let body = &stream[start..end];
            objects.entry(id).or_insert(PdfObject {
                dict: String::from_utf8_lossy(body).into_owned(),
                stream: None,
            });
        }
    }
    Ok(())
}

fn pdf_dict_int(dict: &str, key: &str) -> Option<u32> {
    let at = dict.find(key)?;
    dict[at + key.len()..]
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn decode_pdf_stream(dict: &str, raw: &[u8], budget: &mut DecompressBudget) -> Result<Vec<u8>> {
    let decoded = if dict.contains("/FlateDecode") {
        inflate_bounded(raw, MAX_DECOMPRESSED_BYTES)?
    } else if raw.len() as u64 > MAX_DECOMPRESSED_BYTES {
        anyhow::bail!("pdf stream exceeds decompressed limit");
    } else {
        raw.to_vec()
    };
    budget.charge(decoded.len() as u64)?;
    Ok(decoded)
}

fn find_obj_header(bytes: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 6 < bytes.len() {
        if bytes[i].is_ascii_digit() && parse_obj_header(&bytes[i..]).is_some() {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_obj_header(bytes: &[u8]) -> Option<(u32, usize)> {
    let text = std::str::from_utf8(bytes.get(..bytes.len().min(48))?).ok()?;
    let mut parts = text.split_whitespace();
    let id = parts.next()?.parse().ok()?;
    let _generation = parts.next()?.parse::<u32>().ok()?;
    if parts.next()? != "obj" {
        return None;
    }
    let obj_at = text.find("obj")?;
    Some((id, obj_at + 3))
}

fn split_pdf_body(body: &[u8], budget: &mut DecompressBudget) -> Result<(String, Option<Vec<u8>>)> {
    if let Some(stream_at) = find_bytes(body, b"stream") {
        let dict = String::from_utf8_lossy(&body[..stream_at]).into_owned();
        let mut data_start = stream_at + 6;
        if body.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if body.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let end_rel = find_bytes(&body[data_start..], b"endstream").unwrap_or(0);
        let raw = body[data_start..data_start + end_rel]
            .strip_suffix(b"\r\n")
            .or_else(|| body[data_start..data_start + end_rel].strip_suffix(b"\n"))
            .unwrap_or(&body[data_start..data_start + end_rel]);
        let decoded = decode_pdf_stream(&dict, raw, budget)?;
        Ok((dict, Some(decoded)))
    } else {
        Ok((String::from_utf8_lossy(body).into_owned(), None))
    }
}

fn pdf_page_ids(bytes: &[u8], objects: &std::collections::BTreeMap<u32, PdfObject>) -> Vec<u32> {
    let root = trailer_root(bytes).or_else(|| {
        objects.iter().find_map(|(id, obj)| {
            (obj.dict.contains("/Type /Catalog") || obj.dict.contains("/Type/Catalog"))
                .then_some(*id)
        })
    });
    let Some(root) = root else {
        return Vec::new();
    };
    let Some(catalog) = objects.get(&root) else {
        return Vec::new();
    };
    let pages_id = pdf_refs(&catalog.dict, "/Pages").into_iter().next();
    let Some(pages_id) = pages_id else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_page_ids(objects, pages_id, &mut out, 0);
    out
}

fn collect_page_ids(
    objects: &std::collections::BTreeMap<u32, PdfObject>,
    id: u32,
    out: &mut Vec<u32>,
    depth: usize,
) {
    if depth > 16 || out.len() >= 64 {
        return;
    }
    let Some(obj) = objects.get(&id) else {
        return;
    };
    let is_pages = obj.dict.contains("/Type /Pages") || obj.dict.contains("/Type/Pages");
    if is_pages {
        for kid in pdf_refs(&obj.dict, "/Kids") {
            collect_page_ids(objects, kid, out, depth + 1);
        }
        return;
    }
    out.push(id);
}

fn trailer_root(bytes: &[u8]) -> Option<u32> {
    let text = String::from_utf8_lossy(bytes);
    let trailer = text.rfind("trailer")?;
    let slice = &text[trailer..];
    let root = slice.find("/Root")?;
    let rest = slice[root + 5..].trim_start();
    rest.split_whitespace().next()?.parse().ok()
}

fn pdf_refs(dict: &str, key: &str) -> Vec<u32> {
    let Some(at) = dict.find(key) else {
        return Vec::new();
    };
    let rest = dict[at + key.len()..].trim_start();
    if let Some(stripped) = rest.strip_prefix('[') {
        let end = stripped.find(']').unwrap_or(stripped.len());
        parse_ref_list(&stripped[..end])
    } else {
        parse_ref_list(rest)
    }
}

fn parse_ref_list(text: &str) -> Vec<u32> {
    let mut refs = Vec::new();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut i = 0;
    while i + 2 < tokens.len() {
        if tokens[i + 2] == "R"
            && let Ok(id) = tokens[i].parse::<u32>()
        {
            refs.push(id);
            i += 3;
            continue;
        }
        i += 1;
    }
    refs
}

fn inflate_bounded(data: &[u8], max: u64) -> Result<Vec<u8>> {
    let decoder = flate2::read::ZlibDecoder::new(data);
    read_bounded(decoder, max)
}

fn read_bounded(reader: impl Read, max: u64) -> Result<Vec<u8>> {
    let mut limited = reader.take(max + 1);
    let mut out = Vec::new();
    limited.read_to_end(&mut out)?;
    if out.len() as u64 > max {
        anyhow::bail!("decompressed content exceeds limit");
    }
    Ok(out)
}

fn pdf_text_from_stream(data: &[u8]) -> String {
    let text = String::from_utf8_lossy(data);
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            let (literal, next) = pdf_literal(&text, i);
            out.push_str(&literal);
            i = next;
            continue;
        }
        if bytes[i] == b'T' && i + 1 < bytes.len() && (bytes[i + 1] == b'j' || bytes[i + 1] == b'J')
        {
            out.push(' ');
        }
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn pdf_literal(text: &str, start: usize) -> (String, usize) {
    let chars: Vec<char> = text[start + 1..].chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            ')' => {
                let consumed = text[start + 1..]
                    .chars()
                    .take(i + 1)
                    .map(char::len_utf8)
                    .sum::<usize>();
                return (out, start + 1 + consumed);
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    (out, text.len())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn utf8_text(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.len() > MAX_TEXT_CHARS {
        Some(text.chars().take(MAX_TEXT_CHARS).collect())
    } else {
        Some(text.to_string())
    }
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn clip_heading(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| line.len() >= 3)
        .unwrap_or("Document")
        .chars()
        .take(80)
        .collect()
}

pub fn document_source(path: &str, format: &str, anchor: &str) -> String {
    if format == "md" {
        format!("doc:{path}:{anchor}")
    } else {
        format!("doc:{path}:{format}:{anchor}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn yaml_two_space_openapi_keeps_nested_paths() {
        let yaml = "\
openapi: 3.0.0
info:
  title: Ledger payments
paths:
  /pay:
    get:
      summary: Capture payment
";
        let value = yaml_to_json(yaml).expect("yaml");
        assert_eq!(value["info"]["title"].as_str(), Some("Ledger payments"));
        assert!(value["paths"]["/pay"].is_object(), "{value}");
        match structured_blocks("yaml", yaml.as_bytes(), false) {
            ExtractOutcome::Text(doc) => {
                assert!(
                    doc.blocks.iter().any(|block| block.anchor.contains("/pay")),
                    "{doc:?}"
                );
            }
            other => panic!("expected yaml records, got {other:?}"),
        }
    }

    #[test]
    fn pdf_page_anchors_follow_page_tree_with_blank_and_multistream_pages() {
        let pdf = two_page_pdf_with_blank_first();
        let pages = pdf_pages(&pdf).unwrap();
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert!(pages[0].trim().is_empty(), "{pages:?}");
        assert!(pages[1].contains("Second page policy"), "{pages:?}");
        match pdf_blocks(&pdf) {
            ExtractOutcome::Text(doc) => {
                assert_eq!(doc.blocks.len(), 1);
                assert_eq!(doc.blocks[0].anchor, "page:2");
            }
            other => panic!("expected pdf text, got {other:?}"),
        }
    }

    #[test]
    fn pdf_without_visible_page_tree_still_extracts_text() {
        let compressed = objstm_pdf_with_compressed_page_dict();
        match pdf_blocks(&compressed) {
            ExtractOutcome::Text(doc) => {
                assert!(
                    doc.blocks
                        .iter()
                        .any(|block| block.body.contains("Compressed catalog page")),
                    "{doc:?}"
                );
            }
            other => panic!("expected ObjStm pdf text, got {other:?}"),
        }

        let bare = bare_stream_pdf_without_page_dict();
        match pdf_blocks(&bare) {
            ExtractOutcome::Text(doc) => {
                assert!(
                    doc.blocks
                        .iter()
                        .any(|block| block.body.contains("Fallback stream text")),
                    "{doc:?}"
                );
            }
            other => panic!("expected fallback pdf text, got {other:?}"),
        }
    }

    #[test]
    fn docx_and_pdf_reject_oversized_decompressed_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let docx = dir.path().join("bomb.docx");
        write_bomb_docx(&docx);
        assert!(matches!(
            extract_document(dir.path(), &docx),
            ExtractOutcome::Skip("too_large")
        ));

        let pdf = dir.path().join("bomb.pdf");
        fs::write(&pdf, bomb_pdf()).unwrap();
        assert!(matches!(
            extract_document(dir.path(), &pdf),
            ExtractOutcome::Skip("malformed")
        ));
    }

    fn write_bomb_docx(path: &Path) {
        let file = fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("word/document.xml", options).unwrap();
        let payload = "A".repeat((MAX_DECOMPRESSED_BYTES as usize) + 64);
        write!(
            zip,
            r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>{payload}</w:t></w:r></w:p></w:body></w:document>"#
        )
        .unwrap();
        zip.finish().unwrap();
    }

    fn bomb_pdf() -> Vec<u8> {
        let raw = vec![b'A'; (MAX_DECOMPRESSED_BYTES as usize) + 64];
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&raw).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut body = b"%PDF-1.1\n".to_vec();
        body.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
        body.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n");
        body.extend_from_slice(
            b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >> endobj\n",
        );
        body.extend_from_slice(
            format!(
                "4 0 obj << /Length {} /Filter /FlateDecode >> stream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        body.extend_from_slice(&compressed);
        body.extend_from_slice(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF\n");
        body
    }

    fn two_page_pdf_with_blank_first() -> Vec<u8> {
        // Page objects are stored out of order, page 2 has two content streams,
        // and page 1 is blank so a stream-order scan would mis-number anchors.
        let stream_a = "BT /F1 12 Tf 10 100 Td (Second page) Tj ET";
        let stream_b = "BT /F1 12 Tf 10 80 Td (policy) Tj ET";
        let objects = [
            "4 0 obj << /Length 0 >> stream\n\nendstream endobj\n".to_string(),
            format!(
                "6 0 obj << /Length {} >> stream\n{stream_b}\nendstream endobj\n",
                stream_b.len()
            ),
            format!(
                "5 0 obj << /Length {} >> stream\n{stream_a}\nendstream endobj\n",
                stream_a.len()
            ),
            "3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents [5 0 R 6 0 R] >> endobj\n".to_string(),
            "7 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >> endobj\n".to_string(),
            "2 0 obj << /Type /Pages /Kids [7 0 R 3 0 R] /Count 2 >> endobj\n".to_string(),
            "1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_string(),
        ];
        let mut body = String::from("%PDF-1.1\n");
        for object in objects {
            body.push_str(&object);
        }
        body.push_str("trailer << /Root 1 0 R >>\n%%EOF\n");
        body.into_bytes()
    }

    fn objstm_pdf_with_compressed_page_dict() -> Vec<u8> {
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>",
        ];
        let mut header = String::new();
        let mut body = String::new();
        for (index, object) in objects.iter().enumerate() {
            if index > 0 {
                header.push(' ');
            }
            header.push_str(&format!("{} {}", index + 1, body.len()));
            body.push_str(object);
        }
        header.push(' ');
        let first = header.len();
        let decoded = format!("{header}{body}");
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(decoded.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let content = "BT /F1 12 Tf 10 100 Td (Compressed catalog page) Tj ET";
        let mut pdf = b"%PDF-1.5\n".to_vec();
        pdf.extend_from_slice(
            format!(
                "10 0 obj << /Type /ObjStm /N 3 /First {first} /Length {} /Filter /FlateDecode >> stream\n",
                compressed.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream endobj\n");
        pdf.extend_from_slice(
            format!(
                "4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n",
                content.len()
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(b"trailer << /Root 1 0 R >>\n%%EOF\n");
        pdf
    }

    fn bare_stream_pdf_without_page_dict() -> Vec<u8> {
        let content = "BT /F1 12 Tf 10 100 Td (Fallback stream text) Tj ET";
        format!(
            "%PDF-1.1\n4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\ntrailer << /Size 5 >>\n%%EOF\n",
            content.len()
        )
        .into_bytes()
    }
}
