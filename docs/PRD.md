# PRD: mcp-access

> Source: sections 1-5 of the original task brief (written in Indonesian).
> This copy is in English per the project rule that all documents are English;
> UI text stays Indonesian. See DECISIONS.md (D-001).

## 1. Product summary

`mcp-access` is a lightweight Windows application (a single `.exe`, no extra runtime)
that runs an **MCP server** exposing coding-agent style tools (bash, view, create_file,
str_replace, ...). The app opens an **automatic tunnel** (ngrok by default, cloudflared
optional) with a **fixed domain**, so a non-technical user only has to paste one URL into
Claude.ai as a custom connector and the AI can work on their computer, limited to the
folders they allow.

Target users: non-technical people. Principles: easy install, safe defaults, minimal
configuration, everything through a local web UI and a system tray icon.

## 2. Goals and non-goals

**Goals (MVP)**
- One small Rust binary with low idle RAM.
- MCP server over Streamable HTTP with the core tools.
- Local web UI (`http://127.0.0.1:7777`) for configuration and status.
- Windows system tray icon with a menu.
- Managed ngrok tunnel with a static domain.
- Strict security defaults: mandatory auth, workspace sandbox, audit log.

**Non-goals (do not build)**
- macOS/Linux (but do not hardcode things that make porting hard; isolate Windows code in separate modules).
- Multi-user, accounts, cloud backend.
- Plugin marketplace.
- Installer and auto-update (last milestone, optional).

## 3. Architecture

Cargo workspace:

```
mcp-access/
  Cargo.toml                  # [workspace]
  crates/
    core/    # TOML config, shared state, errors, path/sandbox utilities
    tools/   # tool implementations + Tool trait, no knowledge of HTTP
    mcp/     # JSON-RPC 2.0 + MCP protocol (initialize, tools/list, tools/call), auth
    tunnel/  # ngrok/cloudflared process manager, status, public URL
    server/  # axum: /mcp, config API /api/*, static UI hosting
  app/       # binary: tray + event loop (main thread) + tokio runtime (other thread)
  ui/        # static HTML/CSS/JS (no build step, vanilla), embedded with rust-embed
  docs/      # PRD.md, ARCHITECTURE.md, DECISIONS.md, SECURITY.md
  README.md
```

Concurrency: the **tray event loop must run on the main thread**. The tokio runtime
(axum, tunnel manager) runs on a separate thread. Communication uses channels
(`tokio::sync::mpsc` for commands, `watch` for status).

Expected crates (verify versions): `tokio`, `axum`, `serde`, `serde_json`, `toml`,
`tracing`, `tracing-subscriber`, `tracing-appender`, `thiserror`, `anyhow`, `rust-embed`,
`tray-icon`, `tao`, `single-instance`, `auto-launch`, `reqwest` (rustls, not openssl),
`rand`, `sha2`, `calamine`, `zip`, `quick-xml`, `pdf-extract`, `base64`, `walkdir`,
`ignore`, `regex`. The official `rmcp` crate may be considered, but for the MVP the
**minimal protocol is implemented in-house**, with the reason recorded in DECISIONS.md.

## 4. Functional specification

### 4.1 MCP protocol
- Transport: Streamable HTTP on `/mcp` (POST for JSON-RPC; also handle GET/SSE per the
  latest MCP specification at modelcontextprotocol.io; follow the latest version).
- Required methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`.
- Every tool has a JSON Schema for its input. Tool errors are returned as results with
  `isError: true` and a clear message, never as protocol crashes.

### 4.2 Tools (MVP)
All paths are validated against the **workspace roots** (see 4.4). Reject path traversal
(`..`), symlinks that escape the root, and special Windows device paths (`CON`, `NUL`,
`\\?\`, etc.).

1. `bash`: run a command in the selected shell. Parameters: `command`, `cwd?` (must be
   inside a root), `timeout_seconds?`. Output limit (default 30,000 chars, truncate the
   middle with a marker), default timeout 60 s, **kill the whole process tree on timeout**
   (Windows Job Object). Return stdout, stderr, exit code, and duration.
2. `view`: read a file (with line numbers, optional line range, size limit) or list a
   directory (depth 2, ignore `.git`, `node_modules`, `target`). Images
   (png/jpg/webp/gif) are returned as base64 image content with a size limit.
3. `create_file`: create a new file, fail if it exists. Create parent folders automatically.
4. `str_replace`: replace a unique string in a file; fail on 0 or more than 1 match.
   Show context around the change.
5. `read_document`: extract text from pdf, docx, pptx, xlsx, csv natively (no external
   tools). Excel: sheets and cells as table text. Limit output.
6. `search_files`: search file names (glob) and contents (regex), respect `.gitignore`,
   limit the number of results.

Per-tool toggles from config (enabled/disabled). `read_only` mode automatically disables
`bash`, `create_file`, and `str_replace`.

### 4.3 Shell (Windows)
- Auto-detect at start: `powershell` (pwsh 7 if present, else Windows PowerShell 5.1),
  `cmd`, Git Bash (`bash.exe` from Git for Windows), WSL (`wsl.exe`).
- Default: pwsh > powershell > cmd. Overridable in config.
- Ensure UTF-8 (PowerShell: set `[Console]::OutputEncoding`; cmd: `chcp 65001`). Decode
  output lossily and safely.
- Run without a console window (`CREATE_NO_WINDOW`).

### 4.4 Security (highest priority)
This endpoint is essentially remote code execution. Treat it seriously.

- **Auth is mandatory and cannot be disabled.** On first run, generate a random 256-bit
  secret (CSPRNG) and store the hash/secret in the user config dir
  (`%APPDATA%\mcp-access\`). Every `/mcp` request without valid credentials is rejected
  with 401. Compare secrets in constant time.
- MVP auth mechanism: secret in the URL path (`/mcp/<secret>`) **and/or** an
  `Authorization: Bearer` header. Design the auth layer as a replaceable trait/middleware,
  because OAuth 2.1 (per the MCP authorization spec: discovery, DCR/CIMD, PKCE) is planned
  as a later milestone. Document the limitations of each in SECURITY.md.
- The web UI and config API bind **only** to `127.0.0.1`, never to the tunnel. The only
  public endpoint via the tunnel is `/mcp*`. Protect the config API from CSRF and DNS
  rebinding (check `Host`/`Origin` headers, UI session token).
- **Workspace roots:** list of allowed folders, empty by default; the user must choose
  during setup. All file operations and bash `cwd` must be inside a root. The UI must
  state clearly that `bash` can still act outside the roots if the shell allows it;
  therefore provide **Approval** mode (below).
- **Approval mode:** `ask` (default for non-technical users: every `bash` and write
  operation waits for an Allow/Deny click in the UI or tray notification, auto-deny on
  timeout), `auto`, `read_only`.
- **Command blocklist** (editable regexes) for clearly destructive patterns (`format`,
  `rm -rf /`, `Remove-Item -Recurse` on a drive root, `diskpart`, etc.). SECURITY.md must
  state this is an extra layer, not a guarantee.
- **Rate limit** per minute and a request body size limit.
- **Append-only audit log** (JSON lines): time, tool, arguments (secrets redacted), short
  result, approval decision. File rotation.
- Never log the secret or the ngrok authtoken. Store the authtoken with reasonable
  protection (DPAPI via a suitable crate if possible, or at least strict file permissions)
  and record the choice in DECISIONS.md.

### 4.5 Tunnel
- Providers: `ngrok` (default) and `cloudflared`.
- The app manages the external binary as a child process: look in PATH and the app data
  folder; if missing, **download automatically from the official source with
  checksum/size verification**, store in `%LOCALAPPDATA%\mcp-access\bin\`. Show progress
  in the UI. Reject if verification fails.
- ngrok: authtoken + static domain input (user gets it free from the ngrok dashboard).
  Run `ngrok http <port> --domain=<domain>`; read status and public URL via ngrok's local
  API (`127.0.0.1:4040`). Provide a step-by-step guide in the UI to get the authtoken and
  domain.
- cloudflared: support named tunnels (token) with a fixed hostname; explain in the UI that
  a domain on Cloudflare is required. Do not use random quick tunnels in normal mode.
- Auto-restart with exponential backoff if the process dies; status:
  `stopped | starting | connected | error(msg)`; emit to tray and UI.
- On app exit, stop the tunnel child cleanly (Job Object so no orphan processes).

### 4.6 Web UI (vanilla HTML/CSS/JS, no framework, no build step)
Single page with tabs, Indonesian, clean and intentional design (avoid a generic
template look).
- **Simple mode (first-run wizard):** 1) choose working folder, 2) enter ngrok authtoken +
  domain (with guide), 3) Start button, 4) show the final MCP URL with a Copy button and
  instructions for pasting into Claude.ai.
- **Dashboard:** tunnel status, MCP URL, Start/Stop, live activity log (SSE or polling),
  list of approval requests.
- **Settings (Advanced):** shell, timeout, output limit, tool toggles, blocklist, approval
  mode, workspace roots, port, auto-start, tunnel provider.
- All changes are written to `config.toml`; the UI is only an editor of that file.
  Validate on the server, not only on the client.

### 4.7 System tray
- Notification-area icon; color changes with status (green connected, gray stopped, red
  error). Provide simple self-made icon assets.
- Menu: status (text), Open Dashboard, Start/Stop Tunnel, Copy MCP URL, Autostart
  (checkbox), Exit. Left click opens the dashboard.
- `#![windows_subsystem = "windows"]` on the release binary (no console window). Panics and
  errors must still be logged to a file.
- Single instance: if run a second time, open the first instance's dashboard and exit.
- Toast notifications for: approval requests, tunnel disconnects.

### 4.8 Configuration
File: `%APPDATA%\mcp-access\config.toml`. Include a schema version (`schema_version`) and
simple migration. Example sections: `[server] port`, `[tunnel] provider/domain`,
`[security] mode/roots/blocklist/rate_limit`, `[shell] kind/path/timeout`,
`[tools] enabled`, `[limits] output_chars/file_bytes`, `[app] autostart`. Secrets are
stored separately from the config, which is safe to share. Provide safe defaults and
document every field in `docs/CONFIG.md`.

## 5. Non-functional requirements
- Release build: `opt-level="z"` or `s`, `lto=true`, `codegen-units=1`, `panic="abort"` if
  safe, `strip=true`. Target `.exe` size under 15 MB, idle RAM under 40 MB. Measure and
  report.
- No OpenSSL dependency; use rustls.
- Structured logging with `tracing`, rotating log files in `%LOCALAPPDATA%\mcp-access\logs\`.
- Graceful shutdown: stop the server, stop the tunnel and child processes, flush logs.
- Tests: unit tests for path sandbox (traversal, symlink, Windows device names),
  `str_replace`, output truncation, auth (right/wrong token, timing), JSON-RPC parser.
  Integration tests: run the server on a random port, call `initialize`, `tools/list`,
  `tools/call` over HTTP.
