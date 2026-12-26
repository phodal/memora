//! Read only the visible worksheet/slide parts referenced by the package.
//! No extraction to disk, external targets, DTDs, formula evaluation or notes.
use super::{
    DocBlock, ExtractOutcome, ExtractedDoc, MAX_DECOMPRESSED_BYTES, MAX_TEXT_CHARS, read_bounded,
};
use anyhow::{Context, Result, ensure};
use quick_xml::{
    Reader,
    XmlVersion::Implicit1_0,
    escape::resolve_predefined_entity,
    events::{BytesStart, Event},
};
use std::{collections::BTreeMap, io::Cursor};

struct Package<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    remaining: u64,
    output: usize,
    blocks: Vec<DocBlock>,
}

impl Package<'_> {
    fn xml(&mut self, path: &str) -> Result<String> {
        let file = self.zip.by_name(path)?;
        ensure!(file.is_file() && file.size() <= self.remaining, "too_large");
        let bytes = read_bounded(file, self.remaining)?;
        self.remaining -= bytes.len() as u64;
        Ok(String::from_utf8(bytes)?)
    }
    fn push(&mut self, anchor: String, heading: String, body: &str) -> Result<()> {
        let body = body.trim();
        if body.is_empty() {
            return Ok(());
        }
        self.output += heading.len() + body.len();
        ensure!(
            self.output <= MAX_TEXT_CHARS && self.blocks.len() < 8192,
            "too_large"
        );
        self.blocks.push(DocBlock {
            anchor,
            heading,
            body: body.to_owned(),
        });
        Ok(())
    }
}

enum Item<'a> {
    Open(&'a BytesStart<'a>),
    Text(&'a str),
    Close,
}
fn visit(xml: &str, root: &str, mut f: impl FnMut(&str, Item<'_>) -> Result<()>) -> Result<()> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut stack: Vec<String> = Vec::new();
    let mut opened = false;
    loop {
        let tag = stack.last().map_or("", String::as_str);
        match reader.read_event()? {
            Event::Start(e) => {
                let name = e.local_name().as_ref().to_owned();
                ensure!(stack.len() < 64 && name.len() <= 128, "too_large");
                if stack.is_empty() {
                    ensure!(!opened && name == root, "invalid root");
                    opened = true;
                }
                f(&name, Item::Open(&e))?;
                stack.push(name);
            }
            Event::End(_) => {
                f(tag, Item::Close)?;
                stack.pop().context("unmatched element")?;
            }
            Event::Text(t) => f(tag, Item::Text(&t.xml_content(Implicit1_0)))?,
            Event::CData(t) => f(tag, Item::Text(&t.xml_content(Implicit1_0)))?,
            Event::GeneralRef(r) => {
                if let Some(c) = r.resolve_char_ref()? {
                    f(tag, Item::Text(&c.to_string()))?;
                } else {
                    f(
                        tag,
                        Item::Text(
                            resolve_predefined_entity(&r.xml_content(Implicit1_0))
                                .context("unknown entity")?,
                        ),
                    )?;
                }
            }
            Event::Eof => break,
            Event::Decl(_) | Event::Comment(_) => {}
            _ => anyhow::bail!("unsupported XML"),
        }
    }
    ensure!(opened && stack.is_empty(), "incomplete XML");
    Ok(())
}
fn attr(start: &BytesStart<'_>, name: &str) -> Result<String> {
    let mut result = String::new();
    for item in start.attributes() {
        let a = item?;
        if a.key.as_ref() == name || (name == "r:id" && a.key.as_ref().ends_with(":id")) {
            result = a.normalized_value(Implicit1_0)?.into_owned();
            ensure!(result.len() <= 512, "too_large");
        }
    }
    Ok(result)
}

fn parts(package: &mut Package<'_>, excel: bool) -> Result<Vec<(String, String)>> {
    let (prefix, manifest, tag, dir) = if excel {
        ("xl", "workbook", "sheet", "worksheets")
    } else {
        ("ppt", "presentation", "sldId", "slides")
    };
    let mut links = BTreeMap::new();
    let rels = package.xml(&format!("{prefix}/_rels/{manifest}.xml.rels"))?;
    visit(&rels, "Relationships", |name, event| {
        if let ("Relationship", Item::Open(e)) = (name, event) {
            if attr(e, "TargetMode")? == "External" {
                return Ok(());
            }
            let target = attr(e, "Target")?;
            let path = if let Some(absolute) = target.strip_prefix('/') {
                absolute.to_owned()
            } else {
                format!("{prefix}/{target}")
            };
            if let Some(file) = path.strip_prefix(&format!("{prefix}/{dir}/"))
                && file.ends_with(".xml")
                && !file.contains(['/', '\\'])
                && !file.contains("..")
            {
                let key = attr(e, "Id")?;
                ensure!(
                    !key.is_empty() && links.len() < 512 && links.insert(key, path).is_none(),
                    "invalid relationship"
                );
            }
        }
        Ok(())
    })?;
    let mut parts = Vec::new();
    visit(
        &package.xml(&format!("{prefix}/{manifest}.xml"))?,
        manifest,
        |name, event| {
            if let Item::Open(e) = event
                && name == tag
            {
                if excel && !matches!(attr(e, "state")?.as_str(), "" | "visible") {
                    return Ok(());
                }
                let key = attr(e, "r:id")?;
                let path = links.remove(&key).context("unknown part")?;
                let label = attr(e, "name")?;
                ensure!(!excel || !label.is_empty(), "missing sheet name");
                ensure!(parts.len() < 256, "too_large");
                parts.push((label, path));
            }
            Ok(())
        },
    )?;
    Ok(parts)
}

fn strings(package: &mut Package<'_>) -> Result<Vec<String>> {
    let mut strings = Vec::new();
    if !package
        .zip
        .file_names()
        .any(|s| s == "xl/sharedStrings.xml")
    {
        return Ok(strings);
    }
    let mut value = String::new();
    visit(
        &package.xml("xl/sharedStrings.xml")?,
        "sst",
        |tag, event| {
            match (tag, event) {
                ("si", Item::Open(_)) => value.clear(),
                ("t", Item::Text(s)) => value.push_str(s),
                ("si", Item::Close) => {
                    ensure!(strings.len() < 65536, "too_large");
                    strings.push(std::mem::take(&mut value));
                }
                _ => {}
            }
            Ok(())
        },
    )?;
    Ok(strings)
}

fn sheet(package: &mut Package<'_>, label: &str, xml: &str, strings: &[String]) -> Result<()> {
    let (mut cell, mut kind, mut value) = (String::new(), String::new(), String::new());
    let mut columns = vec![false; 16385];
    let mut column = 0;
    let mut ranges = 0usize;
    let (mut formula, mut hidden) = (false, false);
    visit(xml, "worksheet", |tag, event| {
        match (tag, event) {
            ("col", Item::Open(e)) if matches!(attr(e, "hidden")?.as_str(), "1" | "true") => {
                let first: usize = attr(e, "min")?.parse()?;
                let last: usize = attr(e, "max")?.parse()?;
                ranges += 1;
                ensure!(
                    first > 0 && first <= last && last <= 16384 && ranges <= 1024,
                    "bad hidden columns"
                );
                columns[first..=last].fill(true);
            }
            ("row", Item::Open(e)) => hidden = matches!(attr(e, "hidden")?.as_str(), "1" | "true"),
            ("c", Item::Open(e)) => {
                cell = attr(e, "r")?;
                let n = cell.bytes().take_while(u8::is_ascii_uppercase).count();
                ensure!(
                    (1..=3).contains(&n)
                        && cell[n..]
                            .parse::<u32>()
                            .is_ok_and(|i| (1..=1048576).contains(&i)),
                    "bad cell address"
                );
                column = cell[..n]
                    .bytes()
                    .fold(0usize, |v, c| 26 * v + (c - b'A' + 1) as usize);
                ensure!(column <= 16384, "invalid column");
                kind = attr(e, "t")?;
                formula = false;
                value.clear();
            }
            ("f", Item::Open(_)) => formula = true,
            ("t" | "v", Item::Text(t)) if !cell.is_empty() => value.push_str(t),
            ("c", Item::Close) => {
                if !hidden && !columns[column] && !formula && !value.is_empty() {
                    let body = match kind.as_str() {
                        "s" => strings
                            .get(value.trim().parse::<usize>()?)
                            .context("invalid string index")?
                            .as_str(),
                        "" | "n" | "inlineStr" | "str" | "b" | "d" => &value,
                        _ => "",
                    };
                    package.push(format!("{label}!{cell}"), format!("{label} {cell}"), body)?;
                }
                cell.clear();
            }
            _ => {}
        }
        Ok(())
    })
}

fn slide(package: &mut Package<'_>, index: usize, xml: &str) -> Result<()> {
    let mut visible = true;
    let mut body = String::new();
    visit(xml, "sld", |tag, event| {
        match (tag, event) {
            ("sld", Item::Open(e)) => visible = !matches!(attr(e, "show")?.as_str(), "0" | "false"),
            ("t", Item::Text(s)) => body.push_str(s),
            ("p", Item::Close) | ("br", Item::Open(_)) => body.push('\n'),
            _ => {}
        }
        Ok(())
    })?;
    if visible {
        for (i, part) in body
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            package.push(
                format!("slide-{index}-p{}", i + 1),
                format!("Slide {index} paragraph {}", i + 1),
                part,
            )?;
        }
    }
    Ok(())
}
fn parse(bytes: &[u8], excel: bool) -> Result<Vec<DocBlock>> {
    let zip = zip::ZipArchive::new(Cursor::new(bytes))?;
    ensure!(zip.len() <= 4096, "too_large");
    let mut package = Package {
        zip,
        remaining: MAX_DECOMPRESSED_BYTES,
        output: 0,
        blocks: Vec::new(),
    };
    let parts = parts(&mut package, excel)?;
    let strings = if excel {
        strings(&mut package)?
    } else {
        vec![]
    };
    for (i, (label, path)) in parts.into_iter().enumerate() {
        let xml = package.xml(&path)?;
        if excel {
            sheet(&mut package, &label, &xml, &strings)?;
        } else {
            slide(&mut package, i + 1, &xml)?;
        }
    }
    Ok(package.blocks)
}

pub(super) fn extract(bytes: &[u8], excel: bool) -> ExtractOutcome {
    match parse(bytes, excel) {
        Ok(blocks) if blocks.is_empty() => ExtractOutcome::Skip("empty"),
        Ok(blocks) => ExtractOutcome::Text(ExtractedDoc {
            format: if excel { "xlsx" } else { "pptx" },
            blocks,
        }),
        Err(err) if err.to_string() == "too_large" => ExtractOutcome::Skip("too_large"),
        Err(_) => ExtractOutcome::Skip("malformed"),
    }
}
