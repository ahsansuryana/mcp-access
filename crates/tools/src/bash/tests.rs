use super::*;
use crate::testutil::{call, ctx};
use mcp_access_core::ShellKind;
use serde_json::json;
use std::time::Instant;

fn ps_ctx() -> (tempfile::TempDir, ToolContext) {
    let (dir, mut c) = ctx();
    c.shell_kind = ShellKind::Powershell;
    (dir, c)
}

#[test]
fn captures_stdout_and_exit_code() {
    let (_d, c) = ps_ctx();
    let out = call(&c, "bash", json!({"command": "Write-Output hello; exit 3"}));
    let t = out.text_lossy();
    assert!(!out.is_error, "{t}");
    assert!(t.contains("exit code: 3"), "{t}");
    assert!(t.contains("--- stdout ---") && t.contains("hello"), "{t}");
}

#[test]
fn keeps_exit_code_of_a_failing_native_command() {
    let (_d, c) = ps_ctx();
    let out = call(&c, "bash", json!({"command": "cmd /c exit 5"}));
    assert!(
        out.text_lossy().contains("exit code: 5"),
        "{}",
        out.text_lossy()
    );
}

#[test]
fn stderr_is_reported_separately() {
    let (_d, c) = ps_ctx();
    let out = call(
        &c,
        "bash",
        json!({"command": "[Console]::Error.WriteLine('oops-text')"}),
    );
    let t = out.text_lossy();
    let (_, after) = t.split_once("--- stderr ---").unwrap_or(("", ""));
    assert!(after.contains("oops-text"), "{t}");
}

#[test]
fn runs_in_the_workspace_root_by_default() {
    let (d, c) = ps_ctx();
    let out = call(
        &c,
        "bash",
        json!({"command": "Set-Content -Path marker.txt -Value x"}),
    );
    assert!(!out.is_error, "{}", out.text_lossy());
    assert!(d.path().join("marker.txt").exists());
}

#[test]
fn honors_cwd_inside_the_root() {
    let (d, c) = ps_ctx();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    let out = call(
        &c,
        "bash",
        json!({"command": "Set-Content -Path here.txt -Value x", "cwd": "sub"}),
    );
    assert!(!out.is_error, "{}", out.text_lossy());
    assert!(d.path().join("sub").join("here.txt").exists());
}

#[test]
fn cwd_outside_the_root_is_rejected() {
    let (_d, c) = ps_ctx();
    let outside = if cfg!(windows) { "C:\\Windows" } else { "/etc" };
    let out = call(&c, "bash", json!({"command": "echo hi", "cwd": outside}));
    assert!(out.is_error, "{}", out.text_lossy());
}

#[test]
fn cwd_traversal_is_rejected() {
    let (_d, c) = ps_ctx();
    let out = call(&c, "bash", json!({"command": "echo hi", "cwd": ".."}));
    assert!(out.is_error, "{}", out.text_lossy());
}

#[test]
fn blocklisted_command_is_refused_without_running() {
    let (d, c) = ps_ctx();
    let out = call(
        &c,
        "bash",
        json!({"command": "diskpart; Set-Content ran.txt x"}),
    );
    assert!(out.is_error);
    assert!(out.text_lossy().contains("blocked"), "{}", out.text_lossy());
    assert!(!d.path().join("ran.txt").exists());
}

#[test]
fn empty_command_is_an_argument_error() {
    let (_d, c) = ps_ctx();
    let out = call(&c, "bash", json!({"command": "   "}));
    assert!(out.is_error);
}

#[test]
fn large_output_is_truncated_in_the_middle() {
    let (_d, mut c) = ps_ctx();
    c.limits.output_chars = 1000;
    let out = call(
        &c,
        "bash",
        json!({"command": "Write-Output ('a' * 100000); Write-Output 'THE-END'"}),
    );
    let t = out.text_lossy();
    assert!(!out.is_error, "{t}");
    assert!(t.contains("characters truncated"), "marker missing");
    assert!(t.contains("THE-END"), "tail must be kept");
    assert!(t.chars().count() < 2500, "output not bounded: {}", t.len());
}

#[test]
fn non_ascii_output_survives_in_powershell() {
    let (_d, c) = ps_ctx();
    let out = call(
        &c,
        "bash",
        json!({"command": "Write-Output 'héllo 日本語 ✓'"}),
    );
    assert!(
        out.text_lossy().contains("héllo 日本語 ✓"),
        "{}",
        out.text_lossy()
    );
}

#[test]
fn non_ascii_command_input_reaches_the_file_system() {
    let (d, c) = ps_ctx();
    let out = call(
        &c,
        "bash",
        json!({"command": "Set-Content -Path 'файл-日本.txt' -Value 'ok'"}),
    );
    assert!(!out.is_error, "{}", out.text_lossy());
    assert!(d.path().join("файл-日本.txt").exists());
}

#[cfg(windows)]
#[test]
fn non_ascii_output_survives_in_cmd() {
    let (_d, mut c) = ctx();
    c.shell_kind = ShellKind::Cmd;
    let out = call(&c, "bash", json!({"command": "echo héllo 日本語"}));
    assert!(
        out.text_lossy().contains("héllo 日本語"),
        "{}",
        out.text_lossy()
    );
}

#[cfg(windows)]
#[test]
fn git_bash_works_when_installed() {
    let (_d, mut c) = ctx();
    c.shell_kind = ShellKind::GitBash;
    if shell::resolve(ShellKind::GitBash, None).is_err() {
        eprintln!("skipped: Git Bash is not installed");
        return;
    }
    let out = call(&c, "bash", json!({"command": "echo héllo; pwd"}));
    let t = out.text_lossy();
    assert!(!out.is_error, "{t}");
    assert!(t.contains("héllo"), "{t}");
}

#[test]
fn timeout_kills_the_command_quickly() {
    let (_d, c) = ps_ctx();
    let start = Instant::now();
    let out = call(
        &c,
        "bash",
        json!({"command": "Start-Sleep -Seconds 60", "timeout_seconds": 2}),
    );
    let t = out.text_lossy();
    assert!(out.is_error, "{t}");
    assert!(t.contains("TIMED OUT"), "{t}");
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "took {:?}",
        start.elapsed()
    );
}

/// The grandchild is a second PowerShell that writes `started.txt` immediately and `done.txt`
/// after a delay. If the whole process tree is killed on timeout, `done.txt` never appears.
#[cfg(windows)]
#[test]
fn timeout_kills_child_processes_too() {
    let (d, c) = ps_ctx();
    let command = "Start-Process -FilePath powershell -WindowStyle Hidden -ArgumentList \
        '-NoProfile','-Command','Set-Content started.txt x; Start-Sleep 6; Set-Content done.txt x'; \
        Start-Sleep -Seconds 60";
    let out = call(
        &c,
        "bash",
        json!({"command": command, "timeout_seconds": 3}),
    );
    assert!(out.is_error, "{}", out.text_lossy());

    // Wait well past the moment the grandchild would have finished on its own.
    std::thread::sleep(Duration::from_secs(8));
    assert!(
        d.path().join("started.txt").exists(),
        "inconclusive: the grandchild never started"
    );
    assert!(
        !d.path().join("done.txt").exists(),
        "the grandchild survived the timeout"
    );
}

#[cfg(windows)]
#[test]
fn background_process_does_not_hang_the_call() {
    let (d, c) = ps_ctx();
    let start = Instant::now();
    let out = call(
        &c,
        "bash",
        json!({"command": "Start-Process -FilePath powershell -WindowStyle Hidden \
            -ArgumentList '-NoProfile','-Command','Start-Sleep 30'; Write-Output launched",
            "timeout_seconds": 30}),
    );
    assert!(
        out.text_lossy().contains("launched"),
        "{}",
        out.text_lossy()
    );
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "took {:?}",
        start.elapsed()
    );
    drop(d);
}

#[test]
fn capture_keeps_head_and_tail_and_counts_dropped_bytes() {
    let mut cap = Capture::new(4);
    cap.push(b"abcdefghij");
    cap.push(b"klmnop");
    let (text, dropped) = cap.finish();
    assert_eq!(text, "abcdmnop");
    assert_eq!(dropped, 8);
}

#[test]
fn schema_requires_command() {
    let schema = Bash.input_schema();
    assert_eq!(schema["required"], json!(["command"]));
    assert_eq!(schema["properties"]["command"]["type"], "string");
}
