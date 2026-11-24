//! Append-only audit log (JSON lines) with secret redaction and size-based rotation.
//!
//! One line per tool call: time, tool, arguments, short result, approval decision. Secrets
//! (the MCP secret, tunnel tokens) are replaced with `***` in the serialized line, so they can
//! never reach disk even if a command or argument contains them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_access_core::redact;
use serde::Serialize;
use serde_json::Value;

/// Longest result summary stored per entry, in characters.
const MAX_SUMMARY_CHARS: usize = 300;

/// How a tool call was authorised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// Ran without asking (`auto` mode, or a read tool in `ask` mode).
    Auto,
    /// The user clicked Allow.
    Approved,
    /// The user clicked Deny.
    Denied,
    /// Nobody answered before the approval timeout.
    TimedOut,
    /// Refused because the mode is `read_only` or the tool is disabled.
    NotAllowed,
}

/// One audit record.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    /// UTC time, RFC 3339.
    pub ts: String,
    /// Tool name.
    pub tool: String,
    /// Arguments as received.
    pub args: Value,
    /// Short result summary.
    pub result: String,
    /// True when the call failed.
    pub is_error: bool,
    /// Approval decision.
    pub decision: Decision,
    /// Wall-clock duration of the call.
    pub duration_ms: u64,
}

impl AuditEntry {
    /// Entry stamped with the current time.
    pub fn now(
        tool: &str,
        args: &Value,
        result: &str,
        is_error: bool,
        decision: Decision,
        duration_ms: u64,
    ) -> Self {
        Self {
            ts: rfc3339_utc(SystemTime::now()),
            tool: tool.to_string(),
            args: args.clone(),
            result: summarize(result),
            is_error,
            decision,
            duration_ms,
        }
    }
}

fn summarize(s: &str) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut it = flat.chars();
    let head: String = it.by_ref().take(MAX_SUMMARY_CHARS).collect();
    if it.next().is_some() {
        format!("{head}...")
    } else {
        head
    }
}

/// Format a time as `YYYY-MM-DDTHH:MM:SSZ` (UTC) without a date crate.
pub fn rfc3339_utc(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Days since 1970-01-01 to (year, month, day). Howard Hinnant's civil-from-days algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

type SecretSource = Box<dyn Fn() -> Vec<String> + Send + Sync>;

struct Inner {
    file: Option<File>,
    size: u64,
}

/// The audit log writer.
pub struct AuditLog {
    dir: PathBuf,
    max_bytes: u64,
    keep: usize,
    secrets: SecretSource,
    inner: Mutex<Inner>,
}

impl AuditLog {
    /// Log into `dir`, rotating at `max_bytes` and keeping `keep` old files. `secrets` is asked
    /// for the current secret values on every write so rotated secrets are covered too.
    pub fn new(
        dir: &Path,
        max_bytes: u64,
        keep: usize,
        secrets: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let log = Self {
            dir: dir.to_path_buf(),
            max_bytes: max_bytes.max(1024),
            keep: keep.max(1),
            secrets: Box::new(secrets),
            inner: Mutex::new(Inner {
                file: None,
                size: 0,
            }),
        };
        {
            let mut inner = log.lock();
            log.open(&mut inner)?;
        }
        Ok(log)
    }

    fn current_path(&self) -> PathBuf {
        self.dir.join("audit.jsonl")
    }

    fn rotated_path(&self, n: usize) -> PathBuf {
        self.dir.join(format!("audit.{n}.jsonl"))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn open(&self, inner: &mut Inner) -> io::Result<()> {
        let path = self.current_path();
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        inner.size = file.metadata()?.len();
        inner.file = Some(file);
        Ok(())
    }

    fn rotate(&self, inner: &mut Inner) -> io::Result<()> {
        // Close the handle first: Windows cannot rename an open file.
        inner.file = None;
        let oldest = self.rotated_path(self.keep);
        if oldest.exists() {
            fs::remove_file(&oldest)?;
        }
        for n in (1..self.keep).rev() {
            let from = self.rotated_path(n);
            if from.exists() {
                fs::rename(&from, self.rotated_path(n + 1))?;
            }
        }
        fs::rename(self.current_path(), self.rotated_path(1))?;
        self.open(inner)
    }

    /// Serialize, redact, and append one entry.
    pub fn append(&self, entry: &AuditEntry) -> io::Result<()> {
        let line = serde_json::to_string(entry).map_err(io::Error::other)?;
        let secrets = (self.secrets)();
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut line = redact(&line, &refs);
        line.push('\n');

        let mut inner = self.lock();
        if inner.file.is_none() {
            self.open(&mut inner)?;
        }
        if inner.size > 0 && inner.size + line.len() as u64 > self.max_bytes {
            self.rotate(&mut inner)?;
        }
        if let Some(f) = inner.file.as_mut() {
            f.write_all(line.as_bytes())?;
            f.flush()?;
        }
        inner.size += line.len() as u64;
        Ok(())
    }

    /// The most recent `n` entries (newest last) as raw JSON values, for the dashboard.
    pub fn tail(&self, n: usize) -> Vec<Value> {
        let text = fs::read_to_string(self.current_path()).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(n);
        lines[start..]
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn log(dir: &Path, max: u64, keep: usize) -> AuditLog {
        AuditLog::new(dir, max, keep, || vec![SECRET.to_string()]).unwrap()
    }

    fn entry(cmd: &str) -> AuditEntry {
        AuditEntry::now(
            "bash",
            &json!({ "command": cmd }),
            "ok",
            false,
            Decision::Approved,
            5,
        )
    }

    #[test]
    fn formats_known_timestamps() {
        assert_eq!(rfc3339_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(rfc3339_utc(t), "2023-11-14T22:13:20Z");
        // A leap day.
        let t = UNIX_EPOCH + Duration::from_secs(1_709_164_800);
        assert_eq!(rfc3339_utc(t), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn writes_one_json_line_per_entry() {
        let d = tempfile::tempdir().unwrap();
        let l = log(d.path(), 1_000_000, 3);
        l.append(&entry("dir")).unwrap();
        l.append(&entry("whoami")).unwrap();
        let text = fs::read_to_string(d.path().join("audit.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
        let first: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(first["tool"], "bash");
        assert_eq!(first["decision"], "approved");
        assert_eq!(first["args"]["command"], "dir");
        assert_eq!(l.tail(1).len(), 1);
    }

    #[test]
    fn secrets_never_reach_the_file() {
        let d = tempfile::tempdir().unwrap();
        let l = log(d.path(), 1_000_000, 3);
        l.append(&entry(&format!("curl https://x/mcp/{SECRET}")))
            .unwrap();
        let text = fs::read_to_string(d.path().join("audit.jsonl")).unwrap();
        assert!(!text.contains(SECRET));
        assert!(text.contains("***"));
    }

    #[test]
    fn long_and_multiline_results_are_summarized() {
        let e = AuditEntry::now(
            "view",
            &json!({}),
            &format!("a\nb{}", "x".repeat(1000)),
            false,
            Decision::Auto,
            1,
        );
        assert!(e.result.chars().count() <= MAX_SUMMARY_CHARS + 3);
        assert!(!e.result.contains('\n'));
        assert!(e.result.ends_with("..."));
    }

    #[test]
    fn rotates_by_size_and_keeps_a_bounded_number_of_files() {
        let d = tempfile::tempdir().unwrap();
        let l = log(d.path(), 1024, 2);
        for i in 0..40 {
            l.append(&entry(&format!("command-{i}-{}", "x".repeat(80))))
                .unwrap();
        }
        assert!(d.path().join("audit.jsonl").exists());
        assert!(d.path().join("audit.1.jsonl").exists());
        assert!(d.path().join("audit.2.jsonl").exists());
        assert!(!d.path().join("audit.3.jsonl").exists());
        let size = fs::metadata(d.path().join("audit.jsonl")).unwrap().len();
        assert!(size <= 1024 + 400, "current file too large: {size}");
    }

    #[test]
    fn reopening_appends_instead_of_truncating() {
        let d = tempfile::tempdir().unwrap();
        log(d.path(), 1_000_000, 3).append(&entry("one")).unwrap();
        log(d.path(), 1_000_000, 3).append(&entry("two")).unwrap();
        let text = fs::read_to_string(d.path().join("audit.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
    }
}
