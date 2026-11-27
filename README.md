# mcp-access

A small Windows app that lets Claude.ai work on your computer. It runs an
[MCP](https://modelcontextprotocol.io) server with coding-agent style tools, opens a tunnel with a
fixed address (ngrok by default, Cloudflare optional) and gives you one URL to paste into Claude.ai
as a custom connector. Everything is set up from a local web page and a system tray icon.

The tools are `bash`, `view`, `create_file`, `str_replace`, `read_document` and `search_files`. They
only reach the folders you allow, and by default every command or file change waits for your
approval.

> **This gives an AI access to your computer.** Read [docs/SECURITY.md](docs/SECURITY.md) before you
> turn on a tunnel, keep the approval mode on **Ask** unless you know why you want something else,
> and never share the connector URL: it contains a secret.

## Install

1. Download `mcp-access-setup-<version>.exe` from the [Releases](../../releases) page.
2. Run it. It installs for the current user only, no administrator rights needed.
3. In the wizard, choose whether the app should start with Windows and whether the tunnel should
   start with it. Both can be changed later under **Pengaturan** in the dashboard.

The installer is not code-signed, so Windows SmartScreen may warn about an unknown publisher: choose
**More info**, then **Run anyway**. Compare the file with the `.sha256` published next to it if you
want to be sure it is the one that was released.

## First use

1. The app lives in the system tray. Open the dashboard from the tray menu or at
   <http://127.0.0.1:7777/>.
2. Enter your tunnel domain and credentials (the dashboard walks you through ngrok or Cloudflare).
3. Choose the folders the AI may use, then start the tunnel.
4. In Claude.ai, open **Settings → Connectors**, add a custom connector and paste the URL shown in
   the dashboard.

The interface is in Indonesian; the documentation is in English.

## Build from source

Needs Rust 1.85 or newer on Windows.

```powershell
cargo build --release -p mcp-access      # target\release\mcp-access.exe
cargo test --workspace
```

To also build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php)
(`winget install JRSoftware.InnoSetup`) and run:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1   # dist\mcp-access-setup-<version>.exe
```

`scripts/make-icons.py` regenerates the icons from `assets/logo.svg` (needs Edge or Chrome and
Pillow); the generated files are committed, so a normal build does not need it.

## Documentation

- [docs/PRD.md](docs/PRD.md): what the product is and does
- [docs/SECURITY.md](docs/SECURITY.md): threat model and protections
- [docs/DECISIONS.md](docs/DECISIONS.md): design decisions and why

## License

No license has been chosen yet, so all rights are reserved by default.
