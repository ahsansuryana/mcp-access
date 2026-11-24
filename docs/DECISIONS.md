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

## D-013: Own minimal MCP protocol, stateless, dual-era (M4)

- The protocol is implemented in `crates/mcp` instead of using `rmcp`: the MVP needs only
  `initialize`, `ping`, `tools/list`, `tools/call`, so a small engine is easier to audit.
- The server keeps no session state. Legacy clients (2025-03-26 to 2025-11-25) get an
  `initialize` answer without a session id, which the spec allows. Clients of revision
  2026-07-28 are recognised by `params._meta` and validated against the `MCP-Protocol-Version`,
  `Mcp-Method` and `Mcp-Name` headers; results carry `resultType` and cache hints (`ttlMs: 0`).
- GET (SSE stream) and DELETE answer 405: nothing is ever pushed to the client, and 405 is the
  documented way to say so.

## D-014: Auth and throttling on the public endpoint (M4)

- Checks run in this order: authentication, rate limit, method, body size.
- Failed logins have their own limiter (30 per minute). Only failures are counted, so a guesser
  gets throttled but can never consume the owner's quota or lock the owner out.
- Rate limit and body limit are read from the live config on every request.
- Request URIs are never logged because `/mcp/<secret>` contains the secret.
- No `Origin` check on `/mcp*`: the endpoint is reached by Claude's servers, not browsers, and
  the secret in the URL is unknown to any cross-site page. The loopback UI and config API
  (M6) do check `Host` and `Origin`.

## D-015: One tool host for approval, execution and audit (M4)

- `AccessHost` is the only path from HTTP to a tool. Order: allowed by config and mode,
  approval (write tools in `ask` mode), run on a blocking thread with a fresh config snapshot,
  audit entry. Blocklist and sandbox live inside the tools, so no path skips them.
- Denied, timed-out and not-allowed calls are audited too. An unreachable audit file logs a
  warning but does not fail the call.
- Approval prompts show only the command or path, redacted for secrets and cut to 600 chars.

## D-016: Audit log format (M4)

- `audit.jsonl` in the audit directory, one JSON object per call, appended with `O_APPEND`.
  Secrets are replaced with `***` in the serialized line, so they cannot reach disk even if a
  command contains them. Rotation at 5 MB (configurable in code), keeping 3 old files.
- Result text is flattened and cut to 300 characters; the full output is never stored.
