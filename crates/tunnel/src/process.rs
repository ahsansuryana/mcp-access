//! Running the tunnel child process.
//!
//! The child starts without a console window, inside a Windows Job Object created with
//! kill-on-close (see `mcp_access_core::Job`). Stopping the tunnel, or simply dropping
//! [`Running`], therefore ends the child and anything it started, so no orphan remains
//! even if the app itself is killed.

use std::io;
use std::path::Path;
use std::time::Duration;

use mcp_access_core::Job;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// Longest log line kept, in characters.
const MAX_LINE_CHARS: usize = 2048;
/// Buffered log lines; when the consumer is slower, extra lines are dropped.
const LINE_BUFFER: usize = 256;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A running tunnel process and its merged stdout/stderr lines.
pub(crate) struct Running {
    pub(crate) child: Child,
    pub(crate) lines: mpsc::Receiver<String>,
    job: Option<Job>,
}

impl Running {
    /// Start `program` with `args` and extra environment variables.
    ///
    /// Secrets go through `env`, never `args`, so they stay out of the process listing.
    pub(crate) fn spawn(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
    ) -> io::Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in env {
            cmd.env(key, value);
        }
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn()?;

        let job = Job::new();
        match &job {
            #[cfg(windows)]
            Some(j) => {
                if !child.raw_handle().is_some_and(|h| j.assign_raw(h)) {
                    tracing::warn!("tunnel process could not be placed in a job object");
                }
            }
            // No job objects off Windows; the child is killed directly on terminate.
            #[cfg(not(windows))]
            Some(_) => {}
            None => tracing::warn!("job object unavailable; tunnel child is not tree-contained"),
        }

        let (tx, rx) = mpsc::channel(LINE_BUFFER);
        if let Some(out) = child.stdout.take() {
            spawn_reader(out, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, tx);
        }
        Ok(Self {
            child,
            lines: rx,
            job,
        })
    }

    /// Kill the whole process tree and wait briefly for it to disappear.
    pub(crate) async fn terminate(mut self, grace: Duration) {
        if let Some(job) = &self.job {
            job.terminate();
        }
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(grace, self.child.wait()).await;
    }
}

fn spawn_reader<R>(reader: R, tx: mpsc::Sender<String>)
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buf);
                    let line: String = text.trim_end().chars().take(MAX_LINE_CHARS).collect();
                    if line.is_empty() {
                        continue;
                    }
                    // Dropping a line when the buffer is full is fine; stop when the
                    // consumer is gone so the child is not blocked on a full pipe.
                    if tx.try_send(line).is_err() && tx.is_closed() {
                        break;
                    }
                }
            }
        }
    });
}
