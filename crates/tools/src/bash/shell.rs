//! Shell detection and command-line construction.
//!
//! Windows specifics (well-known install paths, `CREATE_NO_WINDOW`, `raw_arg` quoting for
//! `cmd.exe`) are kept in this module and `mcp_access_core::job` so the rest of the crate stays portable.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use mcp_access_core::ShellKind;

use crate::ToolError;

/// How a command line must be built for a shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    /// `pwsh.exe` or `powershell.exe`.
    PowerShell,
    /// `cmd.exe`.
    Cmd,
    /// Git Bash or any POSIX `sh`-compatible shell.
    Posix,
    /// `wsl.exe` (runs `bash` inside the default distribution).
    Wsl,
}

/// A resolved shell executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    /// Executable path.
    pub program: PathBuf,
    /// Command-line style.
    pub family: Family,
}

impl ShellSpec {
    fn new(program: PathBuf, family: Family) -> Self {
        Self { program, family }
    }
}

/// Resolve the shell from config: an explicit `path` wins, otherwise detect by `kind`.
pub fn resolve(kind: ShellKind, path: Option<&str>) -> Result<ShellSpec, ToolError> {
    if let Some(p) = path.map(str::trim).filter(|p| !p.is_empty()) {
        let program = PathBuf::from(p);
        if !program.is_file() {
            return Err(ToolError::msg(format!(
                "shell executable not found: {p}. Check the shell path in Settings."
            )));
        }
        let family = match kind {
            ShellKind::Auto => family_from_name(&program),
            other => family_of(other),
        };
        return Ok(ShellSpec::new(program, family));
    }
    match kind {
        ShellKind::Auto => detect_auto(),
        ShellKind::Pwsh => find_pwsh()
            .map(|p| ShellSpec::new(p, Family::PowerShell))
            .ok_or_else(|| not_installed("PowerShell 7 (pwsh)")),
        ShellKind::Powershell => find_windows_powershell()
            .map(|p| ShellSpec::new(p, Family::PowerShell))
            .ok_or_else(|| not_installed("Windows PowerShell")),
        ShellKind::Cmd => find_cmd()
            .map(|p| ShellSpec::new(p, Family::Cmd))
            .ok_or_else(|| not_installed("cmd.exe")),
        ShellKind::GitBash => find_git_bash()
            .map(|p| ShellSpec::new(p, Family::Posix))
            .ok_or_else(|| not_installed("Git Bash (Git for Windows)")),
        ShellKind::Wsl => find_wsl()
            .map(|p| ShellSpec::new(p, Family::Wsl))
            .ok_or_else(|| not_installed("WSL (wsl.exe)")),
    }
}

fn not_installed(what: &str) -> ToolError {
    ToolError::msg(format!(
        "{what} was not found on this computer. Choose another shell in Settings."
    ))
}

fn family_of(kind: ShellKind) -> Family {
    match kind {
        ShellKind::Pwsh | ShellKind::Powershell => Family::PowerShell,
        ShellKind::Cmd => Family::Cmd,
        ShellKind::GitBash => Family::Posix,
        ShellKind::Wsl => Family::Wsl,
        ShellKind::Auto => Family::PowerShell,
    }
}

fn family_from_name(program: &Path) -> Family {
    let name = program
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "pwsh" | "powershell" => Family::PowerShell,
        "cmd" => Family::Cmd,
        "wsl" => Family::Wsl,
        _ => Family::Posix,
    }
}

#[cfg(windows)]
fn detect_auto() -> Result<ShellSpec, ToolError> {
    if let Some(p) = find_pwsh() {
        return Ok(ShellSpec::new(p, Family::PowerShell));
    }
    if let Some(p) = find_windows_powershell() {
        return Ok(ShellSpec::new(p, Family::PowerShell));
    }
    if let Some(p) = find_cmd() {
        return Ok(ShellSpec::new(p, Family::Cmd));
    }
    Err(ToolError::msg(
        "no supported shell was found (pwsh, powershell, cmd)",
    ))
}

#[cfg(not(windows))]
fn detect_auto() -> Result<ShellSpec, ToolError> {
    let sh = PathBuf::from("/bin/sh");
    if sh.is_file() {
        Ok(ShellSpec::new(sh, Family::Posix))
    } else {
        Err(ToolError::msg("no supported shell was found (/bin/sh)"))
    }
}

fn env_path(var: &str) -> Option<PathBuf> {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn file_if_exists(p: PathBuf) -> Option<PathBuf> {
    p.is_file().then_some(p)
}

/// Find `name` (without extension) in `PATH`, trying `.exe` on Windows.
fn find_in_path(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(&file))
        .find(|p| p.is_file())
}

fn system32(file: &str) -> Option<PathBuf> {
    env_path("SystemRoot").and_then(|r| file_if_exists(r.join("System32").join(file)))
}

fn find_pwsh() -> Option<PathBuf> {
    find_in_path("pwsh").or_else(|| {
        env_path("ProgramFiles")
            .and_then(|p| file_if_exists(p.join("PowerShell").join("7").join("pwsh.exe")))
    })
}

fn find_windows_powershell() -> Option<PathBuf> {
    system32("WindowsPowerShell\\v1.0\\powershell.exe").or_else(|| find_in_path("powershell"))
}

fn find_cmd() -> Option<PathBuf> {
    env_path("ComSpec")
        .and_then(file_if_exists)
        .or_else(|| system32("cmd.exe"))
}

fn find_wsl() -> Option<PathBuf> {
    system32("wsl.exe").or_else(|| find_in_path("wsl"))
}

/// Git for Windows ships `bash.exe` under `<root>\bin`. A bare `bash.exe` on `PATH` may be the
/// WSL launcher or an MSYS2 install, so locate it from `git.exe` and well-known folders.
fn find_git_bash() -> Option<PathBuf> {
    let from_git = find_in_path("git").and_then(|git| {
        // <root>\cmd\git.exe or <root>\bin\git.exe -> <root>\bin\bash.exe
        let root = git.parent()?.parent()?;
        file_if_exists(root.join("bin").join("bash.exe"))
    });
    from_git.or_else(|| {
        ["ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(|v| env_path(v))
            .map(|p| p.join("Git").join("bin").join("bash.exe"))
            .chain(
                env_path("LOCALAPPDATA")
                    .map(|p| p.join("Programs").join("Git").join("bin").join("bash.exe")),
            )
            .find(|p| p.is_file())
    })
}

/// Prefix that forces UTF-8 output from PowerShell. Failures are ignored because setting the
/// console encoding can fail when there is no real console attached.
const PS_PRELUDE: &str = "$ProgressPreference = 'SilentlyContinue'; \
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {} \
try { [Console]::InputEncoding = [System.Text.Encoding]::UTF8 } catch {} \
$OutputEncoding = [System.Text.Encoding]::UTF8\n";

/// Keeps the exact exit code of a failing last command (PowerShell would report 1).
const PS_EPILOGUE: &str =
    "\nif (-not $?) { if ($LASTEXITCODE) { exit $LASTEXITCODE } else { exit 1 } }\n";

/// Encode a PowerShell script for `-EncodedCommand` (UTF-16LE, base64). Passing the script this
/// way avoids every quoting and code-page problem on the command line.
pub fn encode_powershell(command: &str) -> String {
    let script = format!("{PS_PRELUDE}{command}{PS_EPILOGUE}");
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Build the process for `command`, with piped output left to the caller.
pub fn build_command(spec: &ShellSpec, command: &str, cwd: &Path) -> Command {
    let mut cmd = Command::new(&spec.program);
    match spec.family {
        Family::PowerShell => {
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
            ])
            .arg(encode_powershell(command));
        }
        Family::Cmd => add_cmd_args(&mut cmd, command),
        Family::Posix => {
            cmd.arg("-c").arg(command);
            // Keep the working directory instead of jumping to $HOME.
            cmd.env("CHERE_INVOKING", "1");
        }
        Family::Wsl => {
            cmd.args(["--exec", "bash", "-c"]).arg(command);
        }
    }
    cmd.current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// Do not open a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(windows)]
fn add_cmd_args(cmd: &mut Command, command: &str) {
    use std::os::windows::process::CommandExt;
    // `chcp 65001` does not change how the already running cmd encodes its own output
    // (measured), so the command runs in a nested cmd that starts after the code page switch
    // and therefore emits UTF-8. /D skips AutoRun; /S makes cmd strip exactly the outer quotes.
    // raw_arg stops Rust from re-quoting the command text.
    cmd.raw_arg(format!(
        "/D /S /C \"chcp 65001>nul & cmd /D /S /C \"{command}\"\""
    ));
}

#[cfg(not(windows))]
fn add_cmd_args(cmd: &mut Command, command: &str) {
    cmd.args(["/C", command]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_encoding_round_trips() {
        let encoded = encode_powershell("Write-Output 'héllo 日本語'");
        let raw = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let script = String::from_utf16(&units).unwrap();
        assert!(script.contains("Write-Output 'héllo 日本語'"));
        assert!(script.starts_with("$ProgressPreference"));
    }

    #[test]
    fn explicit_missing_path_is_an_error() {
        let err = resolve(ShellKind::Auto, Some("Z:\\definitely\\missing\\sh.exe")).unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn family_is_guessed_from_file_name() {
        assert_eq!(
            family_from_name(Path::new("C:\\x\\pwsh.exe")),
            Family::PowerShell
        );
        assert_eq!(family_from_name(Path::new("C:\\x\\CMD.EXE")), Family::Cmd);
        assert_eq!(family_from_name(Path::new("C:\\x\\wsl.exe")), Family::Wsl);
        assert_eq!(family_from_name(Path::new("/bin/zsh")), Family::Posix);
    }

    #[cfg(windows)]
    #[test]
    fn auto_detects_a_windows_shell() {
        let spec = resolve(ShellKind::Auto, None).unwrap();
        assert!(matches!(spec.family, Family::PowerShell | Family::Cmd));
        assert!(spec.program.is_file());
    }
}
