use super::*;
use crate::testutil::{call, ctx};
use serde_json::json;
use std::io::Write;

/// Build a zip (no compression) from (name, content) pairs.
fn make_zip(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(Cursor::new(&mut buf));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, content) in parts {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(content.as_bytes()).unwrap();
        }
        zw.finish().unwrap();
    }
    buf
}

fn run(c: &ToolContext, path: &str) -> ToolOutput {
    call(c, "read_document", json!({ "path": path }))
}

#[test]
fn csv_is_returned_as_text_without_bom() {
    let (dir, c) = ctx();
    fs::write(dir.path().join("d.csv"), "\u{feff}name,age\nAnna,30\n").unwrap();
    let out = run(&c, "d.csv");
    assert_eq!(out.text_lossy(), "name,age\nAnna,30");
}

#[test]
fn docx_paragraphs_entities_and_tables() {
    let xml = r#"<?xml version="1.0"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>Hello &amp; welcome</w:t></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">A </w:t></w:r><w:r><w:t>&lt;b&gt; &#233;</w:t></w:r></w:p>
<w:p><w:r><w:delText>deleted</w:delText></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>c1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>c2</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
</w:body></w:document>"#;
    let (dir, c) = ctx();
    fs::write(
        dir.path().join("a.docx"),
        make_zip(&[("word/document.xml", xml)]),
    )
    .unwrap();
    let t = run(&c, "a.docx").text_lossy();
    assert!(t.contains("Hello & welcome"), "{t}");
    assert!(t.contains("A <b> é"), "{t}");
    assert!(!t.contains("deleted"));
    assert!(t.contains("c1"));
    assert!(t.contains("c2"));
}

#[test]
fn pptx_slides_are_ordered_numerically() {
    let slide = |text: &str| {
        format!(r#"<p:sld xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:sld>"#)
    };
    let s1 = slide("First");
    let s2 = slide("Second");
    let s10 = slide("Tenth");
    let (dir, c) = ctx();
    let data = make_zip(&[
        ("ppt/slides/slide10.xml", &s10),
        ("ppt/slides/slide2.xml", &s2),
        ("ppt/slides/slide1.xml", &s1),
    ]);
    fs::write(dir.path().join("p.pptx"), data).unwrap();
    let t = run(&c, "p.pptx").text_lossy();
    let (a, b, d) = (
        t.find("First").unwrap(),
        t.find("Second").unwrap(),
        t.find("Tenth").unwrap(),
    );
    assert!(a < b && b < d, "{t}");
    assert!(t.contains("--- Slide 10 ---"));
}

#[test]
fn xlsx_sheets_and_cells_as_table_text() {
    let content_types = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#;
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let wb = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let wb_rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Qty</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Apple</t></is></c><c r="B2"><v>42</v></c></row></sheetData></worksheet>"#;
    let (dir, c) = ctx();
    let data = make_zip(&[
        ("[Content_Types].xml", content_types),
        ("_rels/.rels", rels),
        ("xl/workbook.xml", wb),
        ("xl/_rels/workbook.xml.rels", wb_rels),
        ("xl/worksheets/sheet1.xml", sheet),
    ]);
    fs::write(dir.path().join("s.xlsx"), data).unwrap();
    let out = run(&c, "s.xlsx");
    assert!(!out.is_error, "{}", out.text_lossy());
    let t = out.text_lossy();
    assert!(t.contains("## Sheet: Sales"), "{t}");
    assert!(t.contains("Item\tQty"), "{t}");
    assert!(t.contains("Apple\t42"), "{t}");
}

/// Minimal valid PDF with correct xref offsets.
fn make_pdf(text: &str) -> Vec<u8> {
    let stream = format!("BT /F1 24 Tf 20 100 Td ({text}) Tj ET");
    let objs = [
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_string(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>"
            .to_string(),
        format!("<</Length {}>>\nstream\n{stream}\nendstream", stream.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
    for off in offsets {
        out.extend(format!("{off:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<</Root 1 0 R/Size {}>>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .bytes(),
    );
    out
}

#[test]
fn pdf_text_is_extracted() {
    let (dir, c) = ctx();
    fs::write(dir.path().join("t.pdf"), make_pdf("Hello PDF World")).unwrap();
    let out = run(&c, "t.pdf");
    assert!(!out.is_error, "{}", out.text_lossy());
    assert!(
        out.text_lossy().contains("Hello PDF World"),
        "{}",
        out.text_lossy()
    );
}

#[test]
fn malformed_pdf_is_an_error_result_not_a_crash() {
    let (dir, c) = ctx();
    fs::write(
        dir.path().join("bad.pdf"),
        b"%PDF-1.4\n garbage \x00\x01\x02 not a pdf",
    )
    .unwrap();
    fs::write(dir.path().join("empty.pdf"), b"").unwrap();
    assert!(run(&c, "bad.pdf").is_error);
    assert!(run(&c, "empty.pdf").is_error);
}

#[test]
fn invalid_zip_and_missing_parts_are_errors() {
    let (dir, c) = ctx();
    fs::write(dir.path().join("fake.docx"), b"this is not a zip").unwrap();
    fs::write(
        dir.path().join("noparts.docx"),
        make_zip(&[("other.xml", "<a/>")]),
    )
    .unwrap();
    fs::write(
        dir.path().join("noslides.pptx"),
        make_zip(&[("other.xml", "<a/>")]),
    )
    .unwrap();
    assert!(run(&c, "fake.docx").is_error);
    assert!(run(&c, "noparts.docx").is_error);
    assert!(run(&c, "noslides.pptx").is_error);
}

#[test]
fn broken_xml_is_an_error_result() {
    let (dir, c) = ctx();
    let data = make_zip(&[("word/document.xml", "<w:p><w:t>unclosed</w:p>")]);
    fs::write(dir.path().join("x.docx"), data).unwrap();
    let out = run(&c, "x.docx");
    assert!(out.is_error || out.text_lossy().contains("unclosed"));
}

#[test]
fn unsupported_extension_and_sandbox_and_size() {
    let (dir, mut c) = ctx();
    fs::write(dir.path().join("a.exe"), "x").unwrap();
    let out = run(&c, "a.exe");
    assert!(out.is_error);
    assert!(out.text_lossy().contains("unsupported"));
    assert!(run(&c, "../secret.pdf").is_error);
    assert!(run(&c, "missing.docx").is_error);
    c.limits.file_bytes = 1024;
    fs::write(dir.path().join("big.csv"), "x".repeat(2048)).unwrap();
    assert!(run(&c, "big.csv").is_error);
}

#[test]
fn output_is_truncated_to_the_limit() {
    let (dir, mut c) = ctx();
    c.limits.output_chars = 1000;
    let body: String = (0..5000).map(|i| format!("row{i},value\n")).collect();
    fs::write(dir.path().join("long.csv"), body).unwrap();
    let t = run(&c, "long.csv").text_lossy();
    assert!(t.contains("characters truncated"));
    assert!(t.chars().count() < 1100);
}

#[test]
fn tidy_collapses_blank_lines() {
    assert_eq!(tidy("a  \n\n\n\nb\n\n"), "a\n\nb");
}

#[test]
fn empty_document_gives_a_friendly_message() {
    let (dir, c) = ctx();
    fs::write(
        dir.path().join("e.docx"),
        make_zip(&[("word/document.xml", "<w:document/>")]),
    )
    .unwrap();
    let out = run(&c, "e.docx");
    assert!(!out.is_error);
    assert!(out.text_lossy().contains("no extractable text"));
}
