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

## D-017: Tunnel binaries are downloaded only with a vendor checksum (M5)

- Lookup order: the app's `bin` folder, then `PATH`. Only when neither has the program is it
  downloaded, and it is verified before it is ever executed.
- ngrok publishes no checksum file. The updater API that `ngrok update` itself uses
  (`update.equinox.io/check`) returns a versioned URL and the SHA-256 of the executable; it was
  compared against a real `ngrok.exe` 3.39.13 and matched. cloudflared uses the SHA-256 digest
  and size from the GitHub release API.
- A download is deleted on any size or checksum mismatch, above a 200 MB cap, or when the
  metadata points outside the expected vendor hosts. Redirects must stay on https.
- Risk: the ngrok application id is read from the agent binary. If ngrok changes it, the
  download fails with a clear message and the user can place `ngrok.exe` in `bin` by hand.

## D-018: Tunnel secrets travel by environment, never by command line (M5)

- `NGROK_AUTHTOKEN` and `TUNNEL_TOKEN` are set on the child only, so tokens stay out of the
  process listing. Both variables were verified against ngrok 3.39.13 and cloudflared 2026.8.2.
- ngrok runs with `--url=https://<domain>` (`--domain` is deprecated) and a generated config
  that pins the local status API to loopback. The tunnel targets the MCP port only (D-006).
- Every line read from the child, and every status message, passes through `redact` and is cut
  to 300 characters, so a token echoed by the child cannot reach the UI or the logs.

## D-019: The Job Object lives in `core` (M5)

- `bash` and the tunnel both need kill-on-close containment, so the module moved from `tools` to
  `core/src/job.rs`. It gained `assign_raw` for tokio children and explicit `Send`/`Sync`
  (a Job Object handle is a process-wide kernel handle; the type only calls thread-safe APIs).
- Dropping the supervisor's process handle ends the child tree even if the app is killed.

## D-020: Supervision policy for the tunnel (M5)

- Readiness is probed on the tunnel's own loopback endpoints (ngrok `/api/tunnels`, cloudflared
  `/ready`), with a client that never uses a proxy. Three missed probes after connecting show
  `starting` again while the vendor agent reconnects by itself.
- A crash or failed start is retried with exponential backoff (1 s up to 60 s). A session that
  stayed connected for 60 s resets the backoff and the failure count.
- Problems that retrying cannot fix (rejected token, missing domain or token, domain in use) are
  fatal: the tunnel stops, shows the reason and waits for the user. After 6 consecutive failures
  the supervisor also gives up. A manual start begins a fresh round.
- The fatal ngrok codes 108, 121 and 334 were written from documentation, not tested with a
  real account. If one is wrong, the 6-failure limit still prevents endless retrying.

## D-022: Tray stack and thread layout (M7)

- `tao` 0.37 with `tray-icon` 0.26.1. `tao` 0.38 pulls `gtk` 0.19 while `tray-icon` 0.26 pulls
  `gtk` 0.18 (both link `gtk-3`), so Cargo cannot resolve them together even on Windows. Move to
  `tao` 0.38 once `tray-icon` follows.
- The event loop runs on the main thread through `run_return`, so destructors (tray icon, log
  guard, runtime) run on exit. Backend events reach it through an `EventLoopProxy`.
- Icons are drawn in code (`icons.rs`); no asset files. A blue badge marks pending approvals.
- All labels and notification rules live in `tray_model.rs` and are unit-tested without a GUI.

## D-023: Toasts use the PowerShell app id (M7)

An unpackaged `.exe` has no registered AppUserModelID, so Windows would drop its toasts. The
well-known PowerShell id is used instead. Side effect: the toast shows "Windows PowerShell" as
its source. Toasts are informational only; approvals are still answered in the dashboard.

## D-024: Second launch opens the first instance's dashboard (M7)

`single-instance` only detects a running copy. The second process reads `ui_port` from
`config.toml`, opens `http://127.0.0.1:<port>/` and exits. No IPC channel is needed.

## D-025: Autostart follows the config (M7)

`app.autostart` in `config.toml` is the source of truth. The registry entry (HKCU `Run`) is
changed only when it differs from the config: at start, when the tray check box is toggled, and
when the web UI changes the setting (polled every 2 s).

## D-026: Logging and panics (M7)

Daily rotating files, 7 kept, in `logs_dir`. Release builds have no console, so a fatal startup
error also shows a message box. Panics are appended synchronously to `panic.log` because the
release profile aborts and a buffered logger would lose the message.

## D-027: Logo and icons

`assets/logo.svg` is the single source (a copy of the supplied artwork without its C2PA metadata
block). `scripts/make-icons.py` rasterises it with Edge/Chrome into `assets/icon.ico` (exe,
installer, shortcuts) and `assets/tray-logo-32.rgba` (tray base); both outputs are committed so a
normal build needs neither Edge nor Python. `app/build.rs` embeds the icon and version info in the
exe. The tray icon is the logo plus a status dot (green/grey/amber/red) in the bottom-right corner
and the blue "approval pending" badge top-right, replacing the plain coloured disc. The dashboard
serves the SVG at `/logo.svg` (brand mark and favicon).

The artwork is the "dark" variant: a solid white symbol and a white outline around the grey
monitor, so the symbol stays visible on a dark taskbar (the first version used a transparent
cut-out that turned dark on dark backgrounds).

## D-028: Start-up options (Windows start + tunnel with the app)

Two settings under `[app]`: `autostart` (Windows start-up entry) and `start_tunnel_on_launch`
(start the tunnel whenever the app starts, if a tunnel domain is set). The config file is the
source of truth and the app makes the Windows entry match it, so anything that writes the entry
without the config would be undone at the next start. The installer therefore does not touch the
registry itself: after copying files it runs `mcp-access.exe --autostart=on|off
--start-tunnel=on|off`, which writes the config through the normal save path and creates or
removes the entry, then exits. That run refuses to work while another copy is running (a running
copy keeps its settings in memory and would overwrite the change); the installer closes the app
first. Both options are also in the dashboard under Settings. Uninstalling removes the entry.
