# Security (draft, updated in M5)

`mcp-access` exposes command execution and file access to a remote AI client through a
public tunnel. Treat every layer below as defense in depth; none is a guarantee on its own.
This document is extended in later milestones and audited in M8.

## Threat model

| Threat | Notes |
| --- | --- |
| Anyone who learns the MCP URL/secret can run commands | Mandatory auth, 256-bit random secret, revocable |
| Prompt injection makes the AI run harmful commands | Approval mode `ask`, command blocklist, audit log |
| Path traversal / symlink escape from workspace roots | Central sandbox utility in `core`, tested against attacks |
| Local web UI abused by a malicious website (CSRF, DNS rebinding) | Bind `127.0.0.1` only, check `Host`/`Origin`, UI session token |
| Secret or ngrok authtoken leaks via logs/config | Never logged, stored apart from shareable config |
| Orphan child processes keep running | Windows Job Object for `bash` and the tunnel |
| Tampered tunnel binary is downloaded and run | Vendor SHA-256 and size checked before first execution, https-only, host allow-list (D-017) |
| Tunnel token appears in process list or UI | Passed by environment variable, redacted from every log line and status (D-018) |

## Planned controls (see PRD 4.4)

1. Mandatory authentication, constant-time comparison, no way to disable.
2. Workspace roots (empty by default) and path sandbox.
3. Approval modes: `ask` (default), `auto`, `read_only`.
4. Editable command blocklist.
5. Rate limit and request body limit.
6. Append-only JSON-lines audit log with rotation and secret redaction.
7. Local UI/API bound to loopback only; public tunnel exposes `/mcp*` only.
8. Tunnel supervisor: verified downloads, token by environment, bounded retries (D-017 to D-020).

## Known limitations (to be refined)

- **`bash` is not confined by workspace roots.** Only `cwd` is checked; a shell can still
  touch other paths. Approval mode is the real safeguard.
- **Blocklist is an additional layer, not a guarantee.** Regexes are easy to bypass.
- **Secret-in-URL auth** can leak through logs of intermediaries and browser history;
  **Bearer header auth** depends on the client supporting custom headers. OAuth 2.1 is a
  planned later milestone.
- **The ngrok download relies on the vendor updater API** for its checksum, because ngrok
  publishes no checksum file. A compromise of that API would defeat the check; placing a
  trusted `ngrok.exe` in the app's `bin` folder avoids the download entirely.

## Added in M7

- **"Salin URL MCP" puts the secret on the clipboard.** On Windows the copy is excluded from
  clipboard history (Win+V) and cloud sync, but other programs running as the user can still read
  the clipboard while the URL is on it.
- **Toasts show request text.** Approval toasts show the tool and a redacted, shortened summary
  (at most 120 characters); they can appear on a locked screen depending on Windows settings.
- **Autostart** writes only the current user's `Run` key; no admin rights are used.

## Tunnel start with the app

`start_tunnel_on_launch` is off by default and is turned on only by an explicit choice (a wizard
checkbox or the Settings page). Starting the tunnel exposes `/mcp` to the internet the same way
the Start button does, so the existing protections (secret URL, approval mode, rate limit,
blocklist) apply unchanged; the option only removes the click.
