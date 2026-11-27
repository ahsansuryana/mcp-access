//! `config.toml`: schema, safe defaults, validation, migration, and atomic load/save.
//! The file never contains secrets (see `secrets.rs`), so it is safe to share.

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Current schema version written by this build.
pub const SCHEMA_VERSION: u32 = 1;

/// All tool names known to the server.
pub const ALL_TOOLS: [&str; 6] = [
    "bash",
    "view",
    "create_file",
    "str_replace",
    "read_document",
    "search_files",
];

/// Tools that change state; disabled automatically in `read_only` mode.
pub const WRITE_TOOLS: [&str; 3] = ["bash", "create_file", "str_replace"];

/// Errors from loading, validating, or saving configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Filesystem failure.
    #[error("config io error: {0}")]
    Io(#[from] std::io::Error),
    /// TOML syntax or type error.
    #[error("config parse error: {0}")]
    Parse(String),
    /// A value failed validation.
    #[error("invalid config: {0}")]
    Invalid(String),
    /// The file was written by a newer version of the app.
    #[error("config schema version {0} is newer than supported ({SCHEMA_VERSION})")]
    TooNew(u32),
}

/// How tool calls are approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Every `bash` and write operation waits for the user.
    Ask,
    /// Tools run without asking (blocklist and sandbox still apply).
    Auto,
    /// Only read tools are available.
    ReadOnly,
}

/// Tunnel provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelProvider {
    /// ngrok with a static domain (default).
    Ngrok,
    /// cloudflared named tunnel.
    Cloudflared,
}

/// Which shell runs `bash` commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellKind {
    /// Pick the first available: pwsh, powershell, cmd.
    Auto,
    /// PowerShell 7.
    Pwsh,
    /// Windows PowerShell 5.1.
    Powershell,
    /// cmd.exe.
    Cmd,
    /// Git Bash.
    GitBash,
    /// Windows Subsystem for Linux.
    Wsl,
}

/// `[server]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Port of the local UI and config API (loopback only).
    pub ui_port: u16,
    /// Port of the MCP endpoint that the tunnel exposes (loopback only).
    pub mcp_port: u16,
}

/// `[tunnel]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TunnelConfig {
    /// Provider to use.
    pub provider: TunnelProvider,
    /// ngrok static domain or cloudflared hostname.
    pub domain: String,
}

/// `[security]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    /// Approval mode.
    pub mode: ApprovalMode,
    /// Allowed workspace folders. Empty by default; the user must choose.
    pub roots: Vec<String>,
    /// Regexes of forbidden commands.
    pub blocklist: Vec<String>,
    /// Maximum `/mcp` requests per minute.
    pub rate_limit_per_minute: u32,
    /// Maximum request body size in bytes.
    pub max_body_bytes: usize,
    /// Seconds to wait for an approval before denying.
    pub approval_timeout_seconds: u64,
}

/// `[shell]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellConfig {
    /// Shell selection.
    pub kind: ShellKind,
    /// Explicit executable path overriding detection.
    pub path: Option<String>,
    /// Default command timeout in seconds.
    pub timeout_seconds: u64,
}

/// `[tools]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolsConfig {
    /// Enabled tool names.
    pub enabled: Vec<String>,
}

/// `[limits]`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsConfig {
    /// Maximum characters returned by a tool.
    pub output_chars: usize,
    /// Maximum bytes read from a file or document.
    pub file_bytes: u64,
}

/// `[app]`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Start with Windows.
    pub autostart: bool,
    /// Start the tunnel (and with it the public MCP link) every time the app starts. Off by
    /// default: opening a tunnel to the internet is something the person opts into.
    pub start_tunnel_on_launch: bool,
}

/// The whole configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Schema version of this file.
    pub schema_version: u32,
    /// `[server]`
    pub server: ServerConfig,
    /// `[tunnel]`
    pub tunnel: TunnelConfig,
    /// `[security]`
    pub security: SecurityConfig,
    /// `[shell]`
    pub shell: ShellConfig,
    /// `[tools]`
    pub tools: ToolsConfig,
    /// `[limits]`
    pub limits: LimitsConfig,
    /// `[app]`
    pub app: AppConfig,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            ui_port: 7777,
            mcp_port: 7778,
        }
    }
}

impl Default for TunnelConfig {
    fn default() -> Self {
        Self {
            provider: TunnelProvider::Ngrok,
            domain: String::new(),
        }
    }
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            mode: ApprovalMode::Ask,
            roots: Vec::new(),
            blocklist: crate::blocklist::default_patterns(),
            rate_limit_per_minute: 120,
            max_body_bytes: 2 * 1024 * 1024,
            approval_timeout_seconds: 120,
        }
    }
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            kind: ShellKind::Auto,
            path: None,
            timeout_seconds: 60,
        }
    }
}

impl Default for ToolsConfig {
    fn default() -> Self {
        Self {
            enabled: ALL_TOOLS.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            output_chars: 30_000,
            file_bytes: 5 * 1024 * 1024,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            server: ServerConfig::default(),
            tunnel: TunnelConfig::default(),
            security: SecurityConfig::default(),
            shell: ShellConfig::default(),
            tools: ToolsConfig::default(),
            limits: LimitsConfig::default(),
            app: AppConfig::default(),
        }
    }
}

impl Config {
    /// Parse TOML text, applying migrations, then validate.
    pub fn from_toml_str(text: &str) -> Result<Self, ConfigError> {
        let mut value: toml::Value =
            toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        migrate(&mut value)?;
        let cfg: Config = value
            .try_into()
            .map_err(|e: toml::de::Error| ConfigError::Parse(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Serialize to pretty TOML.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        toml::to_string_pretty(self).map_err(|e| ConfigError::Parse(e.to_string()))
    }

    /// Load from `path`; a missing file yields the defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_toml_str(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Validate then write atomically (temp file + rename).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = self.to_toml_string()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Whether `tool` is usable under the current toggles and approval mode.
    pub fn tool_enabled(&self, tool: &str) -> bool {
        if self.security.mode == ApprovalMode::ReadOnly && WRITE_TOOLS.contains(&tool) {
            return false;
        }
        self.tools.enabled.iter().any(|t| t == tool)
    }

    /// Server-side validation; the UI is only an editor and is never trusted.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let bad = |m: String| Err(ConfigError::Invalid(m));

        for (name, port) in [
            ("ui_port", self.server.ui_port),
            ("mcp_port", self.server.mcp_port),
        ] {
            if port < 1024 {
                return bad(format!("{name} must be 1024 or higher"));
            }
        }
        if self.server.ui_port == self.server.mcp_port {
            return bad("ui_port and mcp_port must differ".into());
        }
        let domain = self.tunnel.domain.trim();
        if !domain.is_empty() && !valid_hostname(domain) {
            return bad("tunnel domain must be a bare hostname such as name.ngrok-free.app".into());
        }
        for r in &self.security.roots {
            if r.trim().is_empty() || !Path::new(r).is_absolute() {
                return bad(format!("workspace folder must be an absolute path: {r}"));
            }
        }
        if !(1..=10_000).contains(&self.security.rate_limit_per_minute) {
            return bad("rate_limit_per_minute must be between 1 and 10000".into());
        }
        if !(1024..=64 * 1024 * 1024).contains(&self.security.max_body_bytes) {
            return bad("max_body_bytes must be between 1 KiB and 64 MiB".into());
        }
        if !(5..=3600).contains(&self.security.approval_timeout_seconds) {
            return bad("approval_timeout_seconds must be between 5 and 3600".into());
        }
        if !(1..=3600).contains(&self.shell.timeout_seconds) {
            return bad("shell timeout_seconds must be between 1 and 3600".into());
        }
        if !(1_000..=1_000_000).contains(&self.limits.output_chars) {
            return bad("output_chars must be between 1000 and 1000000".into());
        }
        if !(1024..=100 * 1024 * 1024).contains(&self.limits.file_bytes) {
            return bad("file_bytes must be between 1 KiB and 100 MiB".into());
        }
        for t in &self.tools.enabled {
            if !ALL_TOOLS.contains(&t.as_str()) {
                return bad(format!("unknown tool: {t}"));
            }
        }
        crate::blocklist::Blocklist::compile(&self.security.blocklist)
            .map_err(|e| ConfigError::Invalid(e.to_string()))?;
        Ok(())
    }
}

/// Bare hostname: labels of letters, digits, hyphens separated by dots; no scheme or path.
fn valid_hostname(s: &str) -> bool {
    s.len() <= 253
        && s.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Apply schema migrations in order. Version 0 means "no version field".
fn migrate(value: &mut toml::Value) -> Result<(), ConfigError> {
    let Some(table) = value.as_table_mut() else {
        return Err(ConfigError::Parse("top level must be a table".into()));
    };
    let version = table
        .get("schema_version")
        .and_then(toml::Value::as_integer)
        .unwrap_or(0);
    let version = u32::try_from(version).map_err(|_| ConfigError::Parse("bad version".into()))?;
    if version > SCHEMA_VERSION {
        return Err(ConfigError::TooNew(version));
    }
    // v0 -> v1: only adds the version field; all other fields have defaults.
    table.insert(
        "schema_version".into(),
        toml::Value::Integer(i64::from(SCHEMA_VERSION)),
    );
    Ok(())
}

#[cfg(test)]
mod tests;
