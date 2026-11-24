//! `search_files`: find files by name (glob) and/or search their contents (regex).

use std::fs;
use std::path::Path;

use globset::GlobBuilder;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::text::{looks_binary, truncate_middle};
use crate::{Tool, ToolContext, ToolError, ToolOutput, parse_args};

const DEFAULT_MAX_RESULTS: usize = 100;
const HARD_MAX_RESULTS: usize = 500;
const MAX_VISITED: usize = 200_000;
const MAX_LINE_CHARS: usize = 300;

pub struct SearchFiles;

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    regex: Option<String>,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    max_results: Option<usize>,
}

impl Tool for SearchFiles {
    fn name(&self) -> &'static str {
        "search_files"
    }

    fn description(&self) -> &'static str {
        "Search files inside the workspace. Give `glob` to match file names (for example \
         `*.rs` or `src/**/*.ts`), `regex` to search file contents, or both to search only \
         the matching files. Respects .gitignore and skips .git. Results are limited."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Folder to search (default: the workspace folder)." },
                "glob": { "type": "string", "description": "File name or path glob, e.g. *.py" },
                "regex": { "type": "string", "description": "Regular expression to look for inside files." },
                "case_insensitive": { "type": "boolean", "description": "Ignore case (default false)." },
                "max_results": { "type": "integer", "minimum": 1, "maximum": HARD_MAX_RESULTS, "description": "Maximum results (default 100)." }
            }
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let args: Args = parse_args(args)?;
        if args.glob.is_none() && args.regex.is_none() {
            return Err(ToolError::msg("give at least one of `glob` or `regex`"));
        }
        let max = args
            .max_results
            .unwrap_or(DEFAULT_MAX_RESULTS)
            .clamp(1, HARD_MAX_RESULTS);

        let root = match &args.path {
            Some(p) => ctx.sandbox.resolve(p)?,
            None => ctx.sandbox.primary_root()?.to_path_buf(),
        };
        if !root.is_dir() {
            return Err(ToolError::msg("path is not a folder"));
        }

        let glob = args
            .glob
            .as_deref()
            .map(|g| {
                GlobBuilder::new(g)
                    .case_insensitive(args.case_insensitive || cfg!(windows))
                    .build()
                    .map(|g| g.compile_matcher())
                    .map_err(|e| ToolError::msg(format!("invalid glob: {e}")))
            })
            .transpose()?;
        let glob_has_slash = args.glob.as_deref().is_some_and(|g| g.contains('/'));

        let re = args
            .regex
            .as_deref()
            .map(|r| {
                RegexBuilder::new(r)
                    .case_insensitive(args.case_insensitive)
                    .size_limit(1 << 20)
                    .build()
                    .map_err(|e| ToolError::msg(format!("invalid regex: {e}")))
            })
            .transpose()?;

        let walker = WalkBuilder::new(&root)
            .hidden(false)
            .follow_links(false)
            .require_git(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build();

        let mut results: Vec<String> = Vec::new();
        let mut visited = 0usize;
        let mut truncated = false;

        'walk: for entry in walker.filter_map(Result::ok) {
            visited += 1;
            if visited > MAX_VISITED {
                truncated = true;
                break;
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(&root)
                .unwrap_or(entry.path())
                .to_string_lossy()
                .replace('\\', "/");

            if let Some(m) = &glob {
                let hit = if glob_has_slash {
                    m.is_match(&rel)
                } else {
                    m.is_match(entry.file_name())
                };
                if !hit {
                    continue;
                }
            }

            match &re {
                None => {
                    results.push(rel);
                    if results.len() >= max {
                        truncated = true;
                        break 'walk;
                    }
                }
                Some(re) => {
                    for (n, line) in grep_file(entry.path(), re, ctx.limits.file_bytes) {
                        results.push(format!("{rel}:{n}: {line}"));
                        if results.len() >= max {
                            truncated = true;
                            break 'walk;
                        }
                    }
                }
            }
        }

        let mut text = if results.is_empty() {
            "No matches found.".to_string()
        } else {
            format!("{} result(s):\n{}", results.len(), results.join("\n"))
        };
        if truncated {
            text.push_str("\n...[more results exist; narrow the search]");
        }
        Ok(ToolOutput::text(truncate_middle(
            &text,
            ctx.limits.output_chars,
        )))
    }
}

/// Matching lines of one file as (line number, trimmed text). Skips big and binary files.
fn grep_file(path: &Path, re: &regex::Regex, max_bytes: u64) -> Vec<(usize, String)> {
    let Ok(meta) = fs::metadata(path) else {
        return Vec::new();
    };
    if meta.len() > max_bytes {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    if looks_binary(&bytes) {
        return Vec::new();
    }
    String::from_utf8_lossy(&bytes)
        .lines()
        .enumerate()
        .filter(|(_, l)| re.is_match(l))
        .map(|(i, l)| {
            let t = l.trim();
            let shown: String = t.chars().take(MAX_LINE_CHARS).collect();
            (i + 1, shown)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{call, ctx};
    use serde_json::json;
    use std::fs;

    fn setup() -> (tempfile::TempDir, ToolContext) {
        let (dir, c) = ctx();
        let p = dir.path();
        fs::create_dir_all(p.join("src/nested")).unwrap();
        fs::create_dir_all(p.join("ignored_dir")).unwrap();
        fs::create_dir_all(p.join(".git")).unwrap();
        fs::write(
            p.join("src/main.rs"),
            "fn main() {\n    println!(\"Hello\");\n}\n",
        )
        .unwrap();
        fs::write(p.join("src/nested/lib.rs"), "pub fn hello() {}\n").unwrap();
        fs::write(p.join("notes.txt"), "todo: HELLO world\n").unwrap();
        fs::write(p.join("ignored_dir/secret.rs"), "fn hello() {}\n").unwrap();
        fs::write(p.join(".gitignore"), "ignored_dir/\n").unwrap();
        fs::write(p.join(".git/config"), "hello\n").unwrap();
        fs::write(
            p.join("blob.bin"),
            [0u8, 1, 2, b'h', b'e', b'l', b'l', b'o'],
        )
        .unwrap();
        (dir, c)
    }

    #[test]
    fn requires_glob_or_regex() {
        let (_d, c) = setup();
        assert!(call(&c, "search_files", json!({})).is_error);
    }

    #[test]
    fn glob_by_name_respects_gitignore() {
        let (_d, c) = setup();
        let out = call(&c, "search_files", json!({"glob": "*.rs"}));
        let t = out.text_lossy();
        assert!(t.contains("src/main.rs"));
        assert!(t.contains("src/nested/lib.rs"));
        assert!(!t.contains("secret.rs"), "gitignored file must be skipped");
    }

    #[test]
    fn glob_with_path_pattern() {
        let (_d, c) = setup();
        let out = call(&c, "search_files", json!({"glob": "src/**/*.rs"}));
        let t = out.text_lossy();
        assert!(t.contains("src/main.rs"));
        assert!(!t.contains("notes.txt"));
    }

    #[test]
    fn regex_content_search_with_line_numbers() {
        let (_d, c) = setup();
        let out = call(&c, "search_files", json!({"regex": "println"}));
        assert!(
            out.text_lossy()
                .contains("src/main.rs:2: println!(\"Hello\");")
        );
    }

    #[test]
    fn regex_is_case_sensitive_unless_asked() {
        let (_d, c) = setup();
        let strict = call(&c, "search_files", json!({"regex": "hello"})).text_lossy();
        assert!(strict.contains("lib.rs"));
        assert!(!strict.contains("notes.txt"));
        let loose = call(
            &c,
            "search_files",
            json!({"regex": "hello", "case_insensitive": true}),
        )
        .text_lossy();
        assert!(loose.contains("notes.txt"));
    }

    #[test]
    fn skips_dot_git_binary_and_ignored_content() {
        let (_d, c) = setup();
        let t = call(
            &c,
            "search_files",
            json!({"regex": "hello", "case_insensitive": true}),
        )
        .text_lossy();
        assert!(!t.contains(".git"));
        assert!(!t.contains("blob.bin"));
        assert!(!t.contains("secret.rs"));
    }

    #[test]
    fn glob_and_regex_combine() {
        let (_d, c) = setup();
        let t = call(
            &c,
            "search_files",
            json!({"glob": "*.txt", "regex": "todo"}),
        )
        .text_lossy();
        assert!(t.contains("notes.txt:1"));
        assert!(!t.contains("main.rs"));
    }

    #[test]
    fn max_results_truncates() {
        let (dir, c) = setup();
        for i in 0..20 {
            fs::write(dir.path().join(format!("f{i}.dat")), "x").unwrap();
        }
        let t = call(
            &c,
            "search_files",
            json!({"glob": "*.dat", "max_results": 5}),
        )
        .text_lossy();
        assert!(t.starts_with("5 result(s)"));
        assert!(t.contains("narrow the search"));
    }

    #[test]
    fn no_match_and_invalid_inputs() {
        let (_d, c) = setup();
        assert_eq!(
            call(&c, "search_files", json!({"glob": "*.nothing"})).text_lossy(),
            "No matches found."
        );
        assert!(call(&c, "search_files", json!({"regex": "("})).is_error);
        assert!(call(&c, "search_files", json!({"glob": "[a"})).is_error);
    }

    #[test]
    fn path_outside_sandbox_is_refused() {
        let (_d, c) = setup();
        assert!(call(&c, "search_files", json!({"glob": "*", "path": ".."})).is_error);
        assert!(
            call(
                &c,
                "search_files",
                json!({"glob": "*", "path": "src/main.rs"})
            )
            .is_error
        );
    }

    #[test]
    fn schema_declares_properties() {
        let s = SearchFiles.input_schema();
        assert!(s["properties"]["glob"].is_object());
        assert!(s["properties"]["regex"].is_object());
    }
}
