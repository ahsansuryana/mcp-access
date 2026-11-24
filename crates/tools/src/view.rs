//! `view`: read a text file with line numbers, list a directory, or return an image.

use std::fs;
use std::path::Path;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::text::{looks_binary, truncate_middle};
use crate::{Content, Tool, ToolContext, ToolError, ToolOutput, parse_args};

const IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];
const MAX_LIST_ENTRIES: usize = 1000;

pub struct View;

#[derive(Deserialize)]
struct Args {
    path: String,
    #[serde(default)]
    view_range: Option<(i64, i64)>,
}

impl Tool for View {
    fn name(&self) -> &'static str {
        "view"
    }

    fn description(&self) -> &'static str {
        "View a text file (numbered lines, optional view_range), list a directory up to 2 \
         levels deep (ignoring .git, node_modules, target), or display an image \
         (png, jpg, webp, gif). Paths must be inside the allowed workspace folders; relative \
         paths start at the first workspace folder."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "File or directory path, absolute or relative to the workspace."
                },
                "view_range": {
                    "type": ["array", "null"],
                    "items": { "type": "integer" },
                    "minItems": 2,
                    "maxItems": 2,
                    "description": "Optional [start_line, end_line], 1-based. Use -1 as end_line for the end of the file."
                }
            },
            "required": ["path"]
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: Args = parse_args(args)?;
        let path = ctx.sandbox.resolve(&args.path)?;
        let meta = fs::metadata(&path)
            .map_err(|e| ToolError::msg(format!("cannot read {}: {e}", ctx.show(&path))))?;

        if meta.is_dir() {
            let mut lines = vec![format!("{}/", ctx.show(&path))];
            let mut count = 0usize;
            list_dir(&path, 0, &mut lines, &mut count)?;
            if count >= MAX_LIST_ENTRIES {
                lines.push(format!(
                    "...[listing truncated at {MAX_LIST_ENTRIES} entries]"
                ));
            }
            return Ok(ToolOutput::text(truncate_middle(
                &lines.join("\n"),
                ctx.limits.output_chars,
            )));
        }

        if let Some(mime) = image_mime(&path) {
            if meta.len() > ctx.limits.file_bytes {
                return Err(ToolError::msg(format!(
                    "image is too large ({} bytes, limit {})",
                    meta.len(),
                    ctx.limits.file_bytes
                )));
            }
            let bytes = fs::read(&path)?;
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            return Ok(ToolOutput {
                content: vec![Content::Image {
                    data,
                    mime: mime.to_string(),
                }],
                is_error: false,
            });
        }

        if meta.len() > ctx.limits.file_bytes {
            return Err(ToolError::msg(format!(
                "file is too large ({} bytes, limit {}); use search_files or read a smaller file",
                meta.len(),
                ctx.limits.file_bytes
            )));
        }
        let bytes = fs::read(&path)?;
        if looks_binary(&bytes) {
            return Err(ToolError::msg(
                "binary file; use read_document for pdf/docx/pptx/xlsx",
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        let all: Vec<&str> = text.lines().collect();

        let (start, end) = match args.view_range {
            None => (1usize, all.len()),
            Some((a, b)) => {
                if a < 1 {
                    return Err(ToolError::msg("view_range start must be >= 1"));
                }
                let start = usize::try_from(a).map_err(|_| ToolError::msg("bad start line"))?;
                let end = if b == -1 {
                    all.len()
                } else if b < a {
                    return Err(ToolError::msg("view_range end must be >= start (or -1)"));
                } else {
                    usize::try_from(b)
                        .map_err(|_| ToolError::msg("bad end line"))?
                        .min(all.len())
                };
                (start, end)
            }
        };
        if start > all.len().max(1) {
            return Err(ToolError::msg(format!(
                "start line {start} is past the end of the file ({} lines)",
                all.len()
            )));
        }

        let numbered = all
            .iter()
            .enumerate()
            .skip(start - 1)
            .take(end.saturating_sub(start - 1))
            .map(|(i, l)| format!("{:>6}\t{l}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolOutput::text(truncate_middle(
            &numbered,
            ctx.limits.output_chars,
        )))
    }
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// List `dir` recursively to depth 1 below it (two levels in total). Symlinked directories
/// are shown but not entered.
fn list_dir(
    dir: &Path,
    depth: usize,
    out: &mut Vec<String>,
    count: &mut usize,
) -> Result<(), ToolError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    let pad = "  ".repeat(depth + 1);
    for entry in entries {
        if *count >= MAX_LIST_ENTRIES {
            return Ok(());
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && IGNORED_DIRS.contains(&name.as_str()) {
            continue;
        }
        *count += 1;
        if is_dir {
            out.push(format!("{pad}{name}/"));
            if depth < 1 {
                list_dir(&entry.path(), depth + 1, out, count)?;
            }
        } else {
            out.push(format!("{pad}{name}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{call, ctx};
    use serde_json::json;

    #[test]
    fn schema_is_an_object_with_required_path() {
        let s = View.input_schema();
        assert_eq!(s["type"], "object");
        assert_eq!(s["required"][0], "path");
    }

    #[test]
    fn views_file_with_line_numbers() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let out = call(&c, "view", json!({"path": "a.txt"}));
        assert!(!out.is_error, "{}", out.text_lossy());
        assert_eq!(out.text_lossy(), "     1\tone\n     2\ttwo\n     3\tthree");
    }

    #[test]
    fn view_range_and_minus_one() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("a.txt"), "1\n2\n3\n4\n5\n").unwrap();
        let out = call(&c, "view", json!({"path": "a.txt", "view_range": [2, 3]}));
        assert_eq!(out.text_lossy(), "     2\t2\n     3\t3");
        let out = call(&c, "view", json!({"path": "a.txt", "view_range": [4, -1]}));
        assert_eq!(out.text_lossy(), "     4\t4\n     5\t5");
        let out = call(&c, "view", json!({"path": "a.txt", "view_range": null}));
        assert!(!out.is_error);
    }

    #[test]
    fn bad_ranges_are_errors() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("a.txt"), "1\n2\n").unwrap();
        for r in [json!([0, 2]), json!([3, 2]), json!([99, -1])] {
            let out = call(&c, "view", json!({"path": "a.txt", "view_range": r}));
            assert!(out.is_error, "{r} should fail");
        }
    }

    #[test]
    fn lists_directory_two_levels_and_ignores_noise() {
        let (dir, c) = ctx();
        let p = dir.path();
        fs::create_dir_all(p.join("src/deep/deeper")).unwrap();
        fs::create_dir_all(p.join("node_modules/x")).unwrap();
        fs::create_dir_all(p.join(".git")).unwrap();
        fs::create_dir_all(p.join("target")).unwrap();
        fs::write(p.join("src/main.rs"), "").unwrap();
        fs::write(p.join("src/deep/inner.txt"), "").unwrap();
        fs::write(p.join("README.md"), "").unwrap();
        let out = call(&c, "view", json!({"path": "."}));
        let t = out.text_lossy();
        assert!(t.contains("README.md"));
        assert!(t.contains("src/"));
        assert!(t.contains("main.rs"));
        assert!(t.contains("deep/"));
        assert!(!t.contains("inner.txt"), "depth must stop at 2 levels");
        assert!(!t.contains("node_modules"));
        assert!(!t.contains(".git"));
        assert!(!t.contains("target"));
    }

    #[test]
    fn returns_image_as_base64() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("p.png"), [137, 80, 78, 71, 1, 2, 3]).unwrap();
        let out = call(&c, "view", json!({"path": "p.png"}));
        match &out.content[0] {
            Content::Image { data, mime } => {
                assert_eq!(mime, "image/png");
                assert_eq!(data, "iVBORwECAw==");
            }
            other => panic!("expected image, got {other:?}"),
        }
    }

    #[test]
    fn oversized_image_and_file_are_refused() {
        let (dir, mut c) = ctx();
        c.limits.file_bytes = 1024;
        fs::write(dir.path().join("big.png"), vec![1u8; 2048]).unwrap();
        fs::write(dir.path().join("big.txt"), "x".repeat(2048)).unwrap();
        assert!(call(&c, "view", json!({"path": "big.png"})).is_error);
        assert!(call(&c, "view", json!({"path": "big.txt"})).is_error);
    }

    #[test]
    fn binary_files_are_refused() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("b.bin"), [0u8, 1, 2, 3]).unwrap();
        let out = call(&c, "view", json!({"path": "b.bin"}));
        assert!(out.is_error);
        assert!(out.text_lossy().contains("binary"));
    }

    #[test]
    fn long_output_is_truncated_in_the_middle() {
        let (dir, mut c) = ctx();
        c.limits.output_chars = 1000;
        let body = (1..=2000)
            .map(|i| format!("line {i}\n"))
            .collect::<String>();
        fs::write(dir.path().join("long.txt"), body).unwrap();
        let out = call(&c, "view", json!({"path": "long.txt"}));
        let t = out.text_lossy();
        assert!(t.contains("characters truncated"));
        assert!(t.contains("line 1"));
        assert!(t.contains("line 2000"));
    }

    #[test]
    fn sandbox_violations_are_error_results() {
        let (_d, c) = ctx();
        for p in ["../etc/passwd", "NUL", r"\\?\C:\Windows\win.ini"] {
            let out = call(&c, "view", json!({"path": p}));
            assert!(out.is_error, "{p}");
        }
    }

    #[test]
    fn missing_file_and_bad_args_are_error_results() {
        let (_d, c) = ctx();
        assert!(call(&c, "view", json!({"path": "nope.txt"})).is_error);
        assert!(call(&c, "view", json!({})).is_error);
        assert!(call(&c, "view", json!({"path": 5})).is_error);
    }
}
