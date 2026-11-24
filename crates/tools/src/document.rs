//! `read_document`: extract plain text from pdf, docx, pptx, xlsx and csv without external
//! tools. Untrusted files are parsed defensively: size limits on the file and on every
//! decompressed XML part, and PDF parsing is isolated with `catch_unwind` because the parser
//! can panic on malformed input.

use std::fs;
use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use calamine::{Reader, open_workbook_auto};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event;
use serde::Deserialize;
use serde_json::{Value, json};
use zip::ZipArchive;

use crate::text::{looks_binary, truncate_middle};
use crate::{Tool, ToolContext, ToolError, ToolOutput, parse_args};

/// Maximum decompressed size of a single XML part inside docx/pptx.
const MAX_XML_BYTES: u64 = 50 * 1024 * 1024;

pub struct ReadDocument;

#[derive(Deserialize)]
struct Args {
    path: String,
}

impl Tool for ReadDocument {
    fn name(&self) -> &'static str {
        "read_document"
    }

    fn description(&self) -> &'static str {
        "Extract text from a document: pdf, docx, pptx, xlsx (also xls, xlsm, ods) or csv. \
         Excel sheets are returned as tab-separated tables. Output is truncated if long."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the document." }
            },
            "required": ["path"]
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: Args = parse_args(args)?;
        let path = ctx.sandbox.resolve(&args.path)?;
        let meta = fs::metadata(&path)
            .map_err(|e| ToolError::msg(format!("cannot read {}: {e}", ctx.show(&path))))?;
        if !meta.is_file() {
            return Err(ToolError::msg("path is not a file"));
        }
        if meta.len() > ctx.limits.file_bytes {
            return Err(ToolError::msg(format!(
                "document is too large ({} bytes, limit {})",
                meta.len(),
                ctx.limits.file_bytes
            )));
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        // Parse at most a few times the output limit; the rest would be truncated anyway.
        let cap = ctx.limits.output_chars.saturating_mul(4);

        let text = match ext.as_str() {
            "csv" => read_csv(&path)?,
            "docx" => read_docx(&fs::read(&path)?, cap)?,
            "pptx" => read_pptx(&fs::read(&path)?, cap)?,
            "xlsx" | "xlsm" | "xls" | "ods" => read_workbook(&path, cap)?,
            "pdf" => read_pdf(&fs::read(&path)?)?,
            other => {
                return Err(ToolError::msg(format!(
                    "unsupported document type '.{other}'; supported: pdf, docx, pptx, xlsx, csv"
                )));
            }
        };
        let text = tidy(&text);
        if text.trim().is_empty() {
            return Ok(ToolOutput::text(
                "(no extractable text; the document may be empty or contain only images)",
            ));
        }
        Ok(ToolOutput::text(truncate_middle(
            &text,
            ctx.limits.output_chars,
        )))
    }
}

fn read_csv(path: &Path) -> Result<String, ToolError> {
    let bytes = fs::read(path)?;
    if looks_binary(&bytes) {
        return Err(ToolError::msg("file does not look like CSV text"));
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

fn open_zip(bytes: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>, ToolError> {
    ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| ToolError::msg(format!("not a valid Office document: {e}")))
}

fn zip_entry_text(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<String, ToolError> {
    let entry = archive
        .by_name(name)
        .map_err(|_| ToolError::msg(format!("missing part '{name}'; not a valid document")))?;
    if entry.size() > MAX_XML_BYTES {
        return Err(ToolError::msg(format!(
            "part '{name}' is unreasonably large"
        )));
    }
    let mut s = String::new();
    entry
        .take(MAX_XML_BYTES)
        .read_to_string(&mut s)
        .map_err(|e| ToolError::msg(format!("cannot read part '{name}': {e}")))?;
    Ok(s)
}

fn read_docx(bytes: &[u8], cap: usize) -> Result<String, ToolError> {
    let mut zip = open_zip(bytes)?;
    let xml = zip_entry_text(&mut zip, "word/document.xml")?;
    xml_text(&xml, cap)
}

fn read_pptx(bytes: &[u8], cap: usize) -> Result<String, ToolError> {
    let mut zip = open_zip(bytes)?;
    let mut slides: Vec<u32> = zip
        .file_names()
        .filter_map(|n| {
            n.strip_prefix("ppt/slides/slide")
                .and_then(|r| r.strip_suffix(".xml"))
                .and_then(|r| r.parse::<u32>().ok())
        })
        .collect();
    slides.sort_unstable();
    if slides.is_empty() {
        return Err(ToolError::msg("no slides found in presentation"));
    }
    let mut out = String::new();
    for n in slides {
        let xml = zip_entry_text(&mut zip, &format!("ppt/slides/slide{n}.xml"))?;
        out.push_str(&format!("--- Slide {n} ---\n"));
        out.push_str(&xml_text(&xml, cap)?);
        out.push('\n');
        if out.len() > cap {
            break;
        }
    }
    Ok(out)
}

/// Text of `<t>` elements (Word `w:t`, PowerPoint `a:t`). Paragraph ends become newlines,
/// table cells are tab separated, rows end with a newline.
fn xml_text(xml: &str, cap: usize) -> Result<String, ToolError> {
    let mut reader = XmlReader::from_str(xml);
    let mut out = String::new();
    let mut in_t = false;
    loop {
        if out.len() > cap {
            break;
        }
        let bad = |e: &dyn std::fmt::Display| ToolError::msg(format!("invalid XML: {e}"));
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"t" => in_t = true,
                b"tab" => out.push('\t'),
                b"br" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                b"tab" => out.push('\t'),
                b"br" => out.push('\n'),
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"t" => in_t = false,
                b"p" => out.push('\n'),
                b"tc" => out.push('\t'),
                b"tr" => out.push('\n'),
                _ => {}
            },
            Ok(Event::Text(t)) if in_t => out.push_str(&t.decode().map_err(|e| bad(&e))?),
            Ok(Event::CData(t)) if in_t => out.push_str(&t.decode().map_err(|e| bad(&e))?),
            Ok(Event::GeneralRef(r)) if in_t => {
                if r.is_char_ref() {
                    if let Ok(Some(c)) = r.resolve_char_ref() {
                        out.push(c);
                    }
                } else {
                    match r.decode().map_err(|e| bad(&e))?.as_ref() {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => return Err(bad(&e)),
        }
    }
    Ok(out)
}

fn read_workbook(path: &Path, cap: usize) -> Result<String, ToolError> {
    let mut wb = open_workbook_auto(path)
        .map_err(|e| ToolError::msg(format!("cannot open workbook: {e}")))?;
    let mut out = String::new();
    for name in wb.sheet_names() {
        let range = wb
            .worksheet_range(&name)
            .map_err(|e| ToolError::msg(format!("cannot read sheet '{name}': {e}")))?;
        let (rows, cols) = range.get_size();
        out.push_str(&format!(
            "## Sheet: {name} ({rows} rows x {cols} columns)\n"
        ));
        for row in range.rows() {
            let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
            out.push_str(&cells.join("\t"));
            out.push('\n');
            if out.len() > cap {
                out.push_str("...[sheet truncated]\n");
                return Ok(out);
            }
        }
        out.push('\n');
    }
    Ok(out)
}

fn read_pdf(bytes: &[u8]) -> Result<String, ToolError> {
    // The PDF parser may panic on malformed files; contain it so the server survives.
    let parsed = catch_unwind(AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }));
    match parsed {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(e)) => Err(ToolError::msg(format!("cannot read PDF: {e}"))),
        Err(_) => Err(ToolError::msg(
            "cannot read PDF: the file is malformed or uses unsupported features",
        )),
    }
}

/// Trim trailing spaces and collapse runs of blank lines to a single blank line.
fn tidy(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = 0usize;
    for line in s.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests;
