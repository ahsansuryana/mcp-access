//! `bash`: run a command in the configured shell and return its output.
//!
//! * Output is captured on reader threads into bounded buffers (head and tail kept), so a
//!   command that prints gigabytes cannot exhaust memory or block on a full pipe.
//! * On timeout the whole process tree is killed through a Job Object.
//! * The shell is told to emit UTF-8; whatever comes back is decoded lossily.

mod shell;

use std::io::Read;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mcp_access_core::sandbox::strip_verbatim;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Content, Tool, ToolContext, ToolError, ToolOutput, parse_args, truncate_middle};
use mcp_access_core::Job;

/// Upper bound for a requested timeout.
const MAX_TIMEOUT_SECS: u64 = 3600;
/// How long to wait for the output readers after the process ended.
const READER_GRACE: Duration = Duration::from_secs(2);

/// The `bash` tool.
pub struct Bash;

#[derive(Deserialize)]
struct Args {
    command: String,
    cwd: Option<String>,
    timeout_seconds: Option<u64>,
}

impl Tool for Bash {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn description(&self) -> &'static str {
        "Run a command in the user's shell on Windows (PowerShell by default) and return \
         stdout, stderr, the exit code and the duration. The working directory must be inside \
         an allowed workspace folder. Long output is truncated in the middle; commands that \
         exceed the timeout are killed together with all processes they started."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "The command line to run, in the syntax of the configured shell."
                },
                "cwd": {
                    "type": "string",
                    "description": "Working directory, inside an allowed folder. Defaults to the first workspace folder."
                },
                "timeout_seconds": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TIMEOUT_SECS,
                    "description": "Kill the command after this many seconds."
                }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError> {
        let a: Args = parse_args(args)?;
        if a.command.trim().is_empty() {
            return Err(ToolError::Args("command must not be empty".into()));
        }
        if let Some(pattern) = ctx.blocklist.check(&a.command) {
            return Ok(ToolOutput::error(format!(
                "Command blocked by the safety blocklist (pattern: {pattern}). \
                 Ask the user to adjust the blocklist in Settings if this is intended."
            )));
        }

        let cwd = match a.cwd.as_deref() {
            Some(c) => ctx.sandbox.resolve(c)?,
            None => ctx.sandbox.primary_root()?.to_path_buf(),
        };
        let cwd = PathBuf::from(strip_verbatim(&cwd.to_string_lossy()));
        if !cwd.is_dir() {
            return Err(ToolError::msg(format!(
                "working directory is not a folder: {}",
                ctx.show(&cwd)
            )));
        }

        let spec = shell::resolve(ctx.shell_kind, ctx.shell_path.as_deref())?;
        let timeout_secs = a
            .timeout_seconds
            .unwrap_or(ctx.default_timeout_secs)
            .clamp(1, MAX_TIMEOUT_SECS);
        let run = execute(
            &spec,
            &a.command,
            &cwd,
            Duration::from_secs(timeout_secs),
            ctx.limits.output_chars,
        )?;

        let timed_out = run.timed_out;
        Ok(ToolOutput {
            content: vec![Content::Text(render(&run, timeout_secs))],
            is_error: timed_out,
        })
    }
}

/// Raw result of one command.
struct RunResult {
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
    dropped_bytes: u64,
    elapsed: Duration,
}

fn render(run: &RunResult, timeout_secs: u64) -> String {
    let mut out = String::new();
    match run.exit_code {
        Some(code) => out.push_str(&format!("exit code: {code}\n")),
        None => out.push_str("exit code: none (process was killed)\n"),
    }
    out.push_str(&format!("duration: {:.2}s\n", run.elapsed.as_secs_f64()));
    if run.timed_out {
        out.push_str(&format!(
            "TIMED OUT after {timeout_secs}s: the command and every process it started were killed.\n"
        ));
    }
    if run.stdout.is_empty() && run.stderr.is_empty() {
        out.push_str("\n(no output)\n");
    }
    if !run.stdout.is_empty() {
        out.push_str("\n--- stdout ---\n");
        out.push_str(&run.stdout);
        out.push('\n');
    }
    if !run.stderr.is_empty() {
        out.push_str("\n--- stderr ---\n");
        out.push_str(&run.stderr);
        out.push('\n');
    }
    if run.dropped_bytes > 0 {
        out.push_str(&format!(
            "\n({} bytes of output were discarded while the command ran)\n",
            run.dropped_bytes
        ));
    }
    out
}

/// Bounded output buffer: keeps the first `cap` bytes and the last `cap` bytes.
struct Capture {
    head: Vec<u8>,
    tail: Vec<u8>,
    cap: usize,
    dropped: u64,
}

impl Capture {
    fn new(cap: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: Vec::new(),
            cap,
            dropped: 0,
        }
    }

    fn push(&mut self, mut chunk: &[u8]) {
        if self.head.len() < self.cap {
            let take = (self.cap - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            chunk = &chunk[take..];
        }
        if chunk.is_empty() {
            return;
        }
        self.tail.extend_from_slice(chunk);
        if self.tail.len() > self.cap {
            let excess = self.tail.len() - self.cap;
            self.tail.drain(..excess);
            self.dropped += excess as u64;
        }
    }

    /// Lossy UTF-8 text of what was kept, and the number of discarded bytes.
    fn finish(&self) -> (String, u64) {
        let mut bytes = Vec::with_capacity(self.head.len() + self.tail.len());
        bytes.extend_from_slice(&self.head);
        bytes.extend_from_slice(&self.tail);
        (String::from_utf8_lossy(&bytes).into_owned(), self.dropped)
    }
}

fn lock(m: &Mutex<Capture>) -> MutexGuard<'_, Capture> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut r: R, sink: Arc<Mutex<Capture>>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => lock(&sink).push(&buf[..n]),
            }
        }
    })
}

fn wait_for(handle: JoinHandle<()>, until: Instant) {
    while !handle.is_finished() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
    if handle.is_finished() {
        // The reader never panics; a join error would only mean lost output.
        let _ = handle.join();
    }
    // Otherwise a leftover process still holds the pipe open. Detach the reader and use
    // whatever was captured so far.
}

fn execute(
    spec: &shell::ShellSpec,
    command: &str,
    cwd: &std::path::Path,
    timeout: Duration,
    output_chars: usize,
) -> Result<RunResult, ToolError> {
    // A character is at most 4 bytes, so this keeps enough bytes for `output_chars`
    // characters at both ends while bounding memory.
    let cap = output_chars
        .saturating_mul(4)
        .clamp(64 * 1024, 16 * 1024 * 1024);

    let mut cmd = shell::build_command(spec, command, cwd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let start = Instant::now();
    let mut child = cmd.spawn().map_err(|e| {
        ToolError::msg(format!(
            "could not start the shell {}: {e}",
            spec.program.display()
        ))
    })?;
    let job = Job::new();
    if let Some(j) = &job {
        j.assign(&child);
    }

    let out_sink = Arc::new(Mutex::new(Capture::new(cap)));
    let err_sink = Arc::new(Mutex::new(Capture::new(cap)));
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        if let Some(j) = &job {
            j.terminate();
        }
        // Best effort cleanup; the failure we report is the missing pipe.
        let _ = child.kill();
        let _ = child.wait();
        return Err(ToolError::msg("could not capture the command output"));
    };
    let out_reader = spawn_reader(stdout, Arc::clone(&out_sink));
    let err_reader = spawn_reader(stderr, Arc::clone(&err_sink));

    let deadline = start + timeout;
    let mut timed_out = false;
    let mut wait_error = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(e) => {
                wait_error = Some(e);
                break None;
            }
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };

    if status.is_none() {
        if let Some(j) = &job {
            j.terminate();
        }
        // The job already killed the tree; this covers the case where there is no job.
        let _ = child.kill();
        let _ = child.wait();
    }
    // Closing the job ends anything the command left running in the background, which also
    // closes the pipes so the readers can finish.
    drop(job);

    let until = Instant::now() + READER_GRACE;
    wait_for(out_reader, until);
    wait_for(err_reader, until);

    if let Some(e) = wait_error {
        return Err(ToolError::Io(e));
    }

    let (stdout, dropped_out) = lock(&out_sink).finish();
    let (stderr, dropped_err) = lock(&err_sink).finish();
    Ok(RunResult {
        exit_code: status.and_then(|s| s.code()),
        timed_out,
        stdout: truncate_middle(stdout.trim_end(), output_chars),
        stderr: truncate_middle(stderr.trim_end(), output_chars),
        dropped_bytes: dropped_out + dropped_err,
        elapsed: start.elapsed(),
    })
}

#[cfg(test)]
mod tests;
