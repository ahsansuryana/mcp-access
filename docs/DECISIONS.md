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
