use memora_knowledge::{KnowledgeStore, build};
use memora_memory::MemoryStore;
use std::{fs, io::Write, path::Path};

fn write_archive(path: &Path, parts: &[(&str, &str)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, content) in parts {
        zip.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}
const SHEETS: &str = r#"<workbook><sheets><sheet name="Rules &amp; Limits" r:id="q"/><sheet name="skip" state="hidden" r:id="h"/></sheets></workbook>"#;
const LINKS: &str = r#"<Relationships><Relationship Id="q" Target="/xl/worksheets/sheet4.xml"/><Relationship Id="h" Target="worksheets/sheet1.xml"/></Relationships>"#;
fn workbook(root: &Path, links: &str, part: &str) {
    write_archive(
        &root.join("rules.xlsx"),
        &[
            ("xl/workbook.xml", SHEETS),
            ("xl/_rels/workbook.xml.rels", links),
            (
                "xl/sharedStrings.xml",
                "<sst><si><r><t>amber </t></r><r><t>policy &amp; checks</t></r></si></sst>",
            ),
            ("xl/worksheets/sheet4.xml", part),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><row><c r="A1" t="inlineStr"><is><t>secret sheet</t></is></c></row></worksheet>"#,
            ),
        ],
    );
}
#[test]
fn worksheet_cells_and_slide_order_have_provenance_and_remain_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    workbook(
        root,
        LINKS,
        r#"<worksheet><cols><col min="2" max="4" hidden="1"/></cols><sheetData>
        <row><c r="A1" t="s"><v>0</v></c><c r="B1"><v>secret column</v></c></row>
        <row><c r="E2" t="inlineStr"><is><t>must preserve zircon retries</t></is></c><c r="F2"><f>calc</f><v>secret cache</v></c></row>
        <row hidden="true"><c r="A3"><v>secret row</v></c></row></sheetData></worksheet>"#,
    );
    write_archive(
        &root.join("spec.pptx"),
        &[
            (
                "ppt/presentation.xml",
                r#"<p:presentation><p:sldIdLst><p:sldId id="27" r:id="b"/><p:sldId id="11" r:id="a"/></p:sldIdLst></p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                r#"<Relationships><Relationship Id="a" Target="slides/slide1.xml"/><Relationship Id="b" Target="slides/slide2.xml"/></Relationships>"#,
            ),
            (
                "ppt/slides/slide1.xml",
                r#"<p:sld show="0"><a:p><a:t>secret slide</a:t></a:p></p:sld>"#,
            ),
            (
                "ppt/slides/slide2.xml",
                "<p:sld><a:p><a:r><a:t>cobalt </a:t></a:r><a:r><a:t>release</a:t></a:r></a:p></p:sld>",
            ),
            ("ppt/notesSlides/notesSlide2.xml", "<a:t>secret notes</a:t>"),
        ],
    );
    let memory = MemoryStore::open(":memory:", root).unwrap();
    let store = KnowledgeStore::new(memory.connection(), memory.project()).unwrap();
    let report = build(&store, 1).unwrap();
    assert_eq!(report.sources, 2);
    let nodes = store.nodes(true, 1).unwrap();
    assert_eq!(nodes.len(), 3, "{nodes:?}");
    for (term, anchor) in [
        ("amber policy & checks", "Rules & Limits!A1"),
        ("zircon", "Rules & Limits!E2"),
        ("cobalt release", "slide-1-p1"),
    ] {
        assert!(
            nodes
                .iter()
                .any(|n| n.summary.contains(term) && n.provenance.source.ends_with(anchor)),
            "{nodes:?}"
        );
    }
    assert!(store.nodes(false, 1).unwrap().is_empty());
    assert!(!format!("{nodes:?}").contains("secret"));
}

#[test]
fn malformed_external_and_oversize_parts_are_skipped_as_a_whole() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let memory = MemoryStore::open(":memory:", root).unwrap();
    let store = KnowledgeStore::new(memory.connection(), memory.project()).unwrap();
    for (links, part) in [
        (LINKS.to_owned(), "<worksheet><row>".into()),
        (LINKS.to_owned(), "<!DOCTYPE worksheet><worksheet/>".into()),
        (
            LINKS.to_owned(),
            r#"<worksheet><row><c t="s" r="A1"><v>8</v></c></row></worksheet>"#.into(),
        ),
        (
            LINKS.replace("Id=\"q\"", "Id=\"q\" TargetMode=\"External\""),
            "<worksheet/>".into(),
        ),
        (
            LINKS.to_owned(),
            format!("<worksheet>{}</worksheet>", "x".repeat(8 * 1024 * 1024)),
        ),
    ] {
        workbook(root, &links, &part);
        let report = build(&store, 1).unwrap();
        assert_eq!(report.skipped_unreadable, 1);
        assert_eq!(report.sources, 0);
    }
}
