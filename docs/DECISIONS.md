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
