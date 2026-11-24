//! `create_file` and `str_replace`.

use std::fs::{self, OpenOptions};
use std::io::Write;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::text::looks_binary;
use crate::{Tool, ToolContext, ToolError, ToolOutput, parse_args};

pub struct CreateFile;
pub struct StrReplace;

#[derive(Deserialize)]
struct CreateArgs {
    path: String,
    file_text: String,
}

impl Tool for CreateFile {
    fn name(&self) -> &'static str {
        "create_file"
    }

    fn description(&self) -> &'static str {
        "Create a new file with the given content. Fails if the file already exists (use \
         str_replace to edit). Parent folders are created automatically. The path must be \
         inside the allowed workspace folders."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the file to create." },
                "file_text": { "type": "string", "description": "Content to write." }
            },
            "required": ["path", "file_text"]
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: CreateArgs = parse_args(args)?;
        if args.file_text.len() as u64 > ctx.limits.file_bytes {
            return Err(ToolError::msg(format!(
                "content is too large ({} bytes, limit {})",
                args.file_text.len(),
                ctx.limits.file_bytes
            )));
        }
        let path = ctx.sandbox.resolve(&args.path)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(ToolError::msg(format!(
                    "file already exists: {}; use str_replace to edit it",
                    ctx.show(&path)
                )));
            }
            Err(e) => return Err(e.into()),
        };
        file.write_all(args.file_text.as_bytes())?;
        Ok(ToolOutput::text(format!(
            "Created {} ({} bytes)",
            ctx.show(&path),
            args.file_text.len()
        )))
    }
}

#[derive(Deserialize)]
struct ReplaceArgs {
    path: String,
    old_str: String,
    #[serde(default)]
    new_str: String,
}

impl Tool for StrReplace {
    fn name(&self) -> &'static str {
        "str_replace"
    }

    fn description(&self) -> &'static str {
        "Replace a string in a file. old_str must match the file content exactly and occur \
         exactly once; the call fails on zero or multiple matches. Do not include line-number \
         prefixes from the view tool. new_str may be empty to delete the text."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path of the file to edit." },
                "old_str": { "type": "string", "description": "Exact text to replace (must be unique)." },
                "new_str": { "type": "string", "description": "Replacement text (empty to delete)." }
            },
            "required": ["path", "old_str"]
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: ReplaceArgs = parse_args(args)?;
        if args.old_str.is_empty() {
            return Err(ToolError::msg("old_str must not be empty"));
        }
        let path = ctx.sandbox.resolve(&args.path)?;
        let meta = fs::metadata(&path)
            .map_err(|e| ToolError::msg(format!("cannot read {}: {e}", ctx.show(&path))))?;
        if !meta.is_file() {
            return Err(ToolError::msg("path is not a file"));
        }
        if meta.len() > ctx.limits.file_bytes {
            return Err(ToolError::msg(format!(
                "file is too large to edit ({} bytes, limit {})",
                meta.len(),
                ctx.limits.file_bytes
            )));
        }
        let bytes = fs::read(&path)?;
        if looks_binary(&bytes) {
            return Err(ToolError::msg("binary file cannot be edited"));
        }
        let src = String::from_utf8(bytes)
            .map_err(|_| ToolError::msg("file is not valid UTF-8; refusing to edit"))?;

        let (old, new) = pick_variant(&src, &args.old_str, &args.new_str);
        let count = src.matches(old.as_str()).count();
        match count {
            0 => {
                return Err(ToolError::msg(
                    "old_str was not found; it must match exactly, including whitespace",
                ));
            }
            1 => {}
            n => {
                return Err(ToolError::msg(format!(
                    "old_str matches {n} places; add more surrounding context so it is unique"
                )));
            }
        }

        let idx = src.find(old.as_str()).unwrap_or(0);
        let updated = format!("{}{}{}", &src[..idx], new, &src[idx + old.len()..]);
        fs::write(&path, &updated)?;

        let first_line = src[..idx].matches('\n').count() + 1;
        let last_line = first_line + new.matches('\n').count();
        Ok(ToolOutput::text(format!(
            "Edited {}\n{}",
            ctx.show(&path),
            snippet(&updated, first_line, last_line)
        )))
    }
}

/// Files with CRLF endings often receive LF-only `old_str` from the model. If the exact text
/// is absent but a CRLF version matches, use CRLF for both strings so endings stay consistent.
fn pick_variant(src: &str, old: &str, new: &str) -> (String, String) {
    if src.contains(old) || !src.contains("\r\n") || old.contains('\r') {
        return (old.to_string(), new.to_string());
    }
    let crlf = |s: &str| s.replace('\n', "\r\n");
    let old_crlf = crlf(old);
    if src.contains(&old_crlf) {
        (old_crlf, crlf(new))
    } else {
        (old.to_string(), new.to_string())
    }
}

/// Numbered lines around the changed region (3 lines of context each side).
fn snippet(text: &str, first: usize, last: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let from = first.saturating_sub(3).max(1);
    let to = (last + 3).min(lines.len());
    (from..=to)
        .filter_map(|n| lines.get(n - 1).map(|l| format!("{n:>6}\t{l}")))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{call, ctx};
    use serde_json::json;

    #[test]
    fn create_file_creates_parents_and_content() {
        let (dir, c) = ctx();
        let out = call(
            &c,
            "create_file",
            json!({"path": "a/b/new.txt", "file_text": "hello\n"}),
        );
        assert!(!out.is_error, "{}", out.text_lossy());
        assert_eq!(
            fs::read_to_string(dir.path().join("a/b/new.txt")).unwrap(),
            "hello\n"
        );
    }

    #[test]
    fn create_file_fails_if_exists_and_keeps_content() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("x.txt"), "original").unwrap();
        let out = call(
            &c,
            "create_file",
            json!({"path": "x.txt", "file_text": "new"}),
        );
        assert!(out.is_error);
        assert!(out.text_lossy().contains("already exists"));
        assert_eq!(
            fs::read_to_string(dir.path().join("x.txt")).unwrap(),
            "original"
        );
    }

    #[test]
    fn create_file_respects_sandbox_and_size_limit() {
        let (_d, mut c) = ctx();
        for p in ["../evil.txt", "NUL", "sub/CON.txt", r"\\?\C:\x.txt"] {
            let out = call(&c, "create_file", json!({"path": p, "file_text": "x"}));
            assert!(out.is_error, "{p}");
        }
        c.limits.file_bytes = 1024;
        let out = call(
            &c,
            "create_file",
            json!({"path": "big.txt", "file_text": "x".repeat(2000)}),
        );
        assert!(out.is_error);
    }

    #[test]
    fn str_replace_replaces_unique_match_and_shows_context() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("f.txt"), "a\nb\nTARGET\nd\ne\n").unwrap();
        let out = call(
            &c,
            "str_replace",
            json!({"path": "f.txt", "old_str": "TARGET", "new_str": "DONE"}),
        );
        assert!(!out.is_error, "{}", out.text_lossy());
        assert_eq!(
            fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "a\nb\nDONE\nd\ne\n"
        );
        let t = out.text_lossy();
        assert!(t.contains("     3\tDONE"));
        assert!(t.contains("     1\ta"));
    }

    #[test]
    fn str_replace_zero_matches_fails() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("f.txt"), "abc").unwrap();
        let out = call(
            &c,
            "str_replace",
            json!({"path": "f.txt", "old_str": "zzz", "new_str": "y"}),
        );
        assert!(out.is_error);
        assert!(out.text_lossy().contains("not found"));
        assert_eq!(fs::read_to_string(dir.path().join("f.txt")).unwrap(), "abc");
    }

    #[test]
    fn str_replace_multiple_matches_fails_and_leaves_file() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("f.txt"), "x x x").unwrap();
        let out = call(
            &c,
            "str_replace",
            json!({"path": "f.txt", "old_str": "x", "new_str": "y"}),
        );
        assert!(out.is_error);
        assert!(out.text_lossy().contains("3 places"));
        assert_eq!(
            fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "x x x"
        );
    }

    #[test]
    fn str_replace_can_delete_and_handles_special_chars() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("f.txt"), "price: $& and $1 end").unwrap();
        let out = call(
            &c,
            "str_replace",
            json!({"path": "f.txt", "old_str": "$& and $1 ", "new_str": "$0"}),
        );
        assert!(!out.is_error);
        assert_eq!(
            fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "price: $0end"
        );
        let out = call(
            &c,
            "str_replace",
            json!({"path": "f.txt", "old_str": "price: "}),
        );
        assert!(!out.is_error);
        assert_eq!(
            fs::read_to_string(dir.path().join("f.txt")).unwrap(),
            "$0end"
        );
    }

    #[test]
    fn str_replace_empty_old_str_is_rejected() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("f.txt"), "abc").unwrap();
        let out = call(&c, "str_replace", json!({"path": "f.txt", "old_str": ""}));
        assert!(out.is_error);
    }

    #[test]
    fn str_replace_keeps_crlf_endings() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("w.txt"), "one\r\ntwo\r\nthree\r\n").unwrap();
        let out = call(
            &c,
            "str_replace",
            json!({"path": "w.txt", "old_str": "one\ntwo", "new_str": "uno\ndos"}),
        );
        assert!(!out.is_error, "{}", out.text_lossy());
        assert_eq!(
            fs::read_to_string(dir.path().join("w.txt")).unwrap(),
            "uno\r\ndos\r\nthree\r\n"
        );
    }

    #[test]
    fn str_replace_refuses_binary_and_outside_paths() {
        let (dir, c) = ctx();
        fs::write(dir.path().join("b.bin"), [0u8, 1, 2]).unwrap();
        assert!(call(&c, "str_replace", json!({"path": "b.bin", "old_str": "a"})).is_error);
        assert!(call(&c, "str_replace", json!({"path": "../x", "old_str": "a"})).is_error);
        assert!(
            call(
                &c,
                "str_replace",
                json!({"path": "missing.txt", "old_str": "a"})
            )
            .is_error
        );
    }
}
