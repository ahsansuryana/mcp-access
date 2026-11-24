//! Tool implementations. This crate knows nothing about HTTP or JSON-RPC.
//!
//! Every tool is synchronous; callers run it on a blocking thread. All file paths go through
//! the [`Sandbox`], and failures become `isError` tool results, never protocol errors.

use std::path::Path;

use mcp_access_core::config::LimitsConfig;
use mcp_access_core::{Blocklist, Config, SandboxError, ShellKind};
use serde::de::DeserializeOwned;
use serde_json::Value;
use thiserror::Error;

pub use mcp_access_core::Sandbox;

mod bash;
mod document;
mod files;
mod search;
mod text;
mod view;

pub use text::truncate_middle;

/// A failure inside a tool. Converted to an error result by [`Registry::call`].
#[derive(Debug, Error)]
pub enum ToolError {
    /// Path rejected by the sandbox.
    #[error("{0}")]
    Sandbox(#[from] SandboxError),
    /// Arguments missing or of the wrong type.
    #[error("invalid arguments: {0}")]
    Args(String),
    /// Any other failure with a user-readable message.
    #[error("{0}")]
    Msg(String),
    /// Filesystem failure.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl ToolError {
    /// Shorthand for [`ToolError::Msg`].
    pub fn msg(m: impl Into<String>) -> Self {
        Self::Msg(m.into())
    }
}

/// One block of tool output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// Plain text.
    Text(String),
    /// Base64 image data with its MIME type.
    Image {
        /// Base64 (standard alphabet) encoded bytes.
        data: String,
        /// For example `image/png`.
        mime: String,
    },
}

/// Result of a tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// Output blocks.
    pub content: Vec<Content>,
    /// True when the call failed; the text explains why.
    pub is_error: bool,
}

impl ToolOutput {
    /// Successful text result.
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(s.into())],
            is_error: false,
        }
    }

    /// Failed result with a message.
    pub fn error(s: impl Into<String>) -> Self {
        Self {
            content: vec![Content::Text(s.into())],
            is_error: true,
        }
    }

    /// All text blocks joined (handy in tests and audit summaries).
    pub fn text_lossy(&self) -> String {
        self.content
            .iter()
            .filter_map(|c| match c {
                Content::Text(t) => Some(t.as_str()),
                Content::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Everything a tool needs for one call, built from a config snapshot.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Allowed folders.
    pub sandbox: Sandbox,
    /// Output and file size limits.
    pub limits: LimitsConfig,
    /// Forbidden command patterns (enforced by `bash`).
    pub blocklist: Blocklist,
    /// Shell selection from config.
    pub shell_kind: ShellKind,
    /// Explicit shell path from config.
    pub shell_path: Option<String>,
    /// Default command timeout in seconds.
    pub default_timeout_secs: u64,
}

impl ToolContext {
    /// Build a context from a validated config.
    pub fn from_config(cfg: &Config) -> Result<Self, ToolError> {
        let blocklist = Blocklist::compile(&cfg.security.blocklist)
            .map_err(|e| ToolError::msg(format!("invalid blocklist: {e}")))?;
        Ok(Self {
            sandbox: Sandbox::new(&cfg.security.roots)?,
            limits: cfg.limits.clone(),
            blocklist,
            shell_kind: cfg.shell.kind,
            shell_path: cfg.shell.path.clone(),
            default_timeout_secs: cfg.shell.timeout_seconds,
        })
    }

    /// Render a path for output.
    pub fn show(&self, p: &Path) -> String {
        p.display().to_string()
    }
}

/// A callable tool.
pub trait Tool: Send + Sync {
    /// Unique tool name.
    fn name(&self) -> &'static str;
    /// Description shown to the model.
    fn description(&self) -> &'static str;
    /// JSON Schema of the input object.
    fn input_schema(&self) -> Value;
    /// Execute the tool.
    fn run(&self, ctx: &ToolContext, args: Value) -> Result<ToolOutput, ToolError>;
}

/// Deserialize tool arguments, mapping failures to [`ToolError::Args`].
pub fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|e| ToolError::Args(e.to_string()))
}

/// The set of available tools.
pub struct Registry {
    tools: Vec<Box<dyn Tool>>,
}

impl Registry {
    /// All built-in tools.
    pub fn builtin() -> Self {
        Self {
            tools: vec![
                Box::new(view::View),
                Box::new(bash::Bash),
                Box::new(files::CreateFile),
                Box::new(files::StrReplace),
                Box::new(search::SearchFiles),
                Box::new(document::ReadDocument),
            ],
        }
    }

    /// Add a tool (used for tools with extra dependencies such as `bash`).
    pub fn register(&mut self, tool: Box<dyn Tool>) {
        self.tools.push(tool);
    }

    /// Look up a tool by name.
    pub fn get(&self, name: &str) -> Option<&dyn Tool> {
        self.tools
            .iter()
            .find(|t| t.name() == name)
            .map(|t| t.as_ref())
    }

    /// Iterate over all tools.
    pub fn iter(&self) -> impl Iterator<Item = &dyn Tool> {
        self.tools.iter().map(|t| t.as_ref())
    }

    /// Run a tool; unknown tools and tool failures become error results.
    pub fn call(&self, ctx: &ToolContext, name: &str, args: Value) -> ToolOutput {
        let Some(tool) = self.get(name) else {
            return ToolOutput::error(format!("unknown tool: {name}"));
        };
        match tool.run(ctx, args) {
            Ok(out) => out,
            Err(e) => ToolOutput::error(e.to_string()),
        }
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;

    /// A context rooted in a fresh temp dir, default limits.
    pub fn ctx() -> (tempfile::TempDir, ToolContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.security.roots = vec![dir.path().to_string_lossy().into_owned()];
        let ctx = ToolContext::from_config(&cfg).unwrap();
        (dir, ctx)
    }

    /// Call a tool by name with JSON args.
    pub fn call(ctx: &ToolContext, name: &str, args: Value) -> ToolOutput {
        Registry::builtin().call(ctx, name, args)
    }
}
