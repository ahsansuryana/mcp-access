//! Rotating log files and a panic hook that always reaches disk.
//!
//! The release binary has no console (`windows_subsystem = "windows"`), so files are the only
//! place errors can go. Request URIs are never logged because `/mcp/<secret>` carries the secret
//! (D-014); nothing here changes that.

use std::backtrace::Backtrace;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};

/// Daily log files kept before the oldest is deleted.
const KEEP_FILES: usize = 7;

/// Start file logging. Keep the guard alive until exit; dropping it flushes pending lines.
/// Returns `None` when the log directory cannot be used (the app still runs, just silently).
pub fn init(dir: &Path) -> Option<WorkerGuard> {
    fs::create_dir_all(dir).ok()?;
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("mcp-access")
        .filename_suffix("log")
        .max_log_files(KEEP_FILES)
        .build(dir)
        .ok()?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .try_init()
        .ok()?;
    Some(guard)
}

/// Write panics to `panic.log` synchronously before the process aborts. The release profile uses
/// `panic = "abort"`, so a buffered logger would lose the message.
pub fn install_panic_hook(dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let text = format!(
            "{} panic: {info}\n{}\n\n",
            mcp_access_mcp::audit::rfc3339_utc(SystemTime::now()),
            Backtrace::force_capture()
        );
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("panic.log"))
        {
            let _ = file.write_all(text.as_bytes());
        }
        tracing::error!("panic: {info}");
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_writes_a_file() {
        let dir = tempfile::tempdir().unwrap();
        install_panic_hook(dir.path().to_path_buf());
        let _ = std::panic::catch_unwind(|| panic!("boom for test"));
        // Restore the default hook so other tests report normally.
        let _ = std::panic::take_hook();
        let text = fs::read_to_string(dir.path().join("panic.log")).unwrap();
        assert!(text.contains("boom for test"), "{text}");
    }
}
