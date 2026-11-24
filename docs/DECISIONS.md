# Decisions

Ambiguous choices are resolved toward the safest, simplest option and recorded here.

## D-001: Documents are written in English

The brief says all code comments and documents are English, but also asks to "copy"
sections 1-5 (Indonesian) into PRD.md. Resolved: PRD.md is a faithful English translation;
UI text remains Indonesian.

## D-002: Project location

The brief specifies `F:/mcp-access`; that path is used (Git Bash: `/f/mcp-access`).

## D-003: Workspace lints instead of per-crate attributes

`unwrap_used` and `expect_used` are denied workspace-wide via `[workspace.lints.clippy]`;
`clippy.toml` allows them inside tests only. This enforces the "no unwrap/expect in
production paths" rule mechanically.

## D-004: Line endings

`.gitattributes` normalizes to LF (CRLF only for `.ps1`/`.bat`) to avoid noisy diffs on
Windows.

## D-005: No external dependencies in M0

Crates are added per milestone after checking the latest version, per rule 4.

## D-006: Two loopback listeners (UI and MCP)

The tunnel forwards one local port to the internet. If the UI/config API shared that
port it would be exposed publicly. So `ui_port` (default 7777, UI + config API) and
`mcp_port` (default 7778, `/mcp*` only) are separate listeners, both bound to 127.0.0.1.
The tunnel only ever targets `mcp_port`.

## D-007: Secret storage

`secrets.toml` is separate from the shareable `config.toml`. On Windows every value is
encrypted with DPAPI (`CryptProtectData`, current user scope) via `windows-sys`; the file is
useless on another account or machine. The MCP secret must be recoverable (it is shown in
the URL), so a one-way hash is not an option. Non-Windows builds fall back to a plain file
with 0600 permissions. Secrets have a redacting `Debug` impl and a `redact()` helper.

## D-008: CSPRNG

`getrandom` (OS CSPRNG) is used directly instead of `rand`, whose API changed across recent
major versions; 32 random bytes are hex-encoded (64 chars, 256 bits).

## D-009: Sandbox policy

`..` is rejected lexically even if it would stay inside a root; UNC, verbatim and device
paths, alternate data streams, drive-relative paths, wildcards and trailing dot/space names
are rejected on every platform. Resolution canonicalizes the longest existing ancestor
(symlinks/junctions resolved), and a dangling link is refused. Verbatim (`\?\`) prefixes
are stripped from results because `cmd.exe` rejects them as a working directory. Symlink
tests fall back to NTFS junctions when symlink creation is not permitted.

## D-010: Blocklist lives in `core`

The blocklist is compiled from config and enforced inside the `bash` tool itself, not only
at the HTTP layer, so no code path can skip it, including `auto` approval mode.

## D-011: Shell invocation and encoding (M3)

- **PowerShell** gets its script through `-EncodedCommand` (UTF-16LE base64). This removes
  every command-line quoting and code-page problem. A small prelude forces UTF-8 output, and an
  epilogue keeps the exact exit code of a failing last native command (PowerShell would
  otherwise report 1).
- **cmd.exe** runs the user command in a *nested* `cmd` after `chcp 65001`. Measured on this
  machine: `chcp 65001 & echo ...` in a single cmd keeps emitting the OEM code page, while a
  cmd started after the switch emits UTF-8.
- **Git Bash** is located from `git.exe` (`<root>\bin\bash.exe`) or well-known folders, never
  from a bare `bash.exe` on `PATH`, which may be the WSL launcher or an MSYS2 shell.
- Processes start without a console window (`CREATE_NO_WINDOW`) and stdin is closed.

## D-012: Process-tree containment (M3)

- Every command runs in a Windows Job Object with `KILL_ON_JOB_CLOSE`. Timeout terminates the
  job; dropping the job when the call ends also stops anything left running in the background.
  This is intentional: a tool call must not leave processes behind.
- Known limit: the child is assigned to the job right after `spawn`, so a process started by
  the shell in that first instant could escape. Closing it fully needs `CREATE_SUSPENDED`,
  which `std::process` does not expose; not worth a raw `CreateProcessW` in the MVP.
- A non-zero exit code is a normal result (`isError: false`) so the model sees code and output;
  timeout, blocklist hits, sandbox violations and spawn failures are `isError: true`.
- Output is captured by reader threads into bounded head+tail buffers, then truncated in the
  middle to `limits.output_chars`. A background process that keeps a pipe open cannot hang the
  call: readers get a 2 s grace period after the command exits.
