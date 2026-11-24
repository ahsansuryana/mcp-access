//! The tool host: the single place where a tool call is authorised, run, and audited.
//!
//! Order for every call: tool allowed by config and mode -> approval (write tools in `ask`
//! mode) -> run on a blocking thread with a fresh config snapshot -> audit entry. The blocklist
//! and sandbox are enforced inside the tools themselves, so no path here can skip them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_access_core::config::WRITE_TOOLS;
use mcp_access_core::{ApprovalMode, Config, SharedState, redact};
use mcp_access_mcp::{AuditEntry, AuditLog, BoxFuture, Decision, ToolHost, ToolInfo};
use mcp_access_tools::{Registry, ToolContext, ToolOutput};
use serde_json::Value;

use crate::approval::{Approvals, Verdict};

/// Longest argument summary shown in an approval prompt, in characters.
const SUMMARY_CHARS: usize = 600;

/// Tool host backed by the shared config.
pub struct AccessHost {
    state: Arc<SharedState>,
    registry: Arc<Registry>,
    approvals: Arc<Approvals>,
    audit: Arc<AuditLog>,
}

/// Current secret values, for redaction in the audit log and in approval prompts.
pub fn secret_values(state: &SharedState) -> Vec<String> {
    let s = state.secrets();
    let mut v = vec![s.mcp_secret];
    v.extend(s.ngrok_authtoken);
    v.extend(s.cloudflared_token);
    v
}

fn tool_allowed(cfg: &Config, name: &str) -> bool {
    cfg.tools.enabled.iter().any(|t| t == name)
        && !(cfg.security.mode == ApprovalMode::ReadOnly && WRITE_TOOLS.contains(&name))
}

impl AccessHost {
    /// Host over the built-in tools.
    pub fn new(state: Arc<SharedState>, approvals: Arc<Approvals>, audit: Arc<AuditLog>) -> Self {
        Self {
            state,
            registry: Arc::new(Registry::builtin()),
            approvals,
            audit,
        }
    }

    /// What the user is asked to approve.
    fn summary(&self, name: &str, args: &Value) -> String {
        let key = match name {
            "bash" => "command",
            _ => "path",
        };
        let detail = args
            .get(key)
            .and_then(Value::as_str)
            .map_or_else(|| args.to_string(), str::to_string);
        let secrets = secret_values(&self.state);
        let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let clean = redact(&detail, &refs);
        let shown: String = clean.chars().take(SUMMARY_CHARS).collect();
        if clean.chars().count() > SUMMARY_CHARS {
            format!("{shown}...")
        } else {
            shown
        }
    }

    fn record(
        &self,
        name: &str,
        args: &Value,
        out: &ToolOutput,
        decision: Decision,
        started: Instant,
    ) {
        let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let entry = AuditEntry::now(name, args, &out.text_lossy(), out.is_error, decision, ms);
        if let Err(e) = self.audit.append(&entry) {
            // Never fail the call because the log is unwritable, but make it visible.
            tracing::warn!("audit log write failed: {e}");
        }
    }

    async fn run(&self, name: &str, args: Value) -> ToolOutput {
        let started = Instant::now();
        let cfg = self.state.config();

        if !tool_allowed(&cfg, name) {
            let out = ToolOutput::error(format!(
                "The tool '{name}' is disabled by the current settings or by read-only mode."
            ));
            self.record(name, &args, &out, Decision::NotAllowed, started);
            return out;
        }

        let needs_approval = cfg.security.mode == ApprovalMode::Ask && WRITE_TOOLS.contains(&name);
        let decision = if needs_approval {
            let wait = Duration::from_secs(cfg.security.approval_timeout_seconds);
            let summary = self.summary(name, &args);
            match self.approvals.request(name, &summary, wait).await {
                Verdict::Allowed => Decision::Approved,
                Verdict::Denied => {
                    let out = ToolOutput::error("The user denied this action.");
                    self.record(name, &args, &out, Decision::Denied, started);
                    return out;
                }
                Verdict::TimedOut => {
                    let out = ToolOutput::error(
                        "No answer from the user before the approval timeout; the action was not run.",
                    );
                    self.record(name, &args, &out, Decision::TimedOut, started);
                    return out;
                }
            }
        } else {
            Decision::Auto
        };

        // Re-read the config after a possibly long wait so settings changed meanwhile apply.
        let cfg = if needs_approval {
            self.state.config()
        } else {
            cfg
        };
        let ctx = match ToolContext::from_config(&cfg) {
            Ok(c) => c,
            Err(e) => {
                let out = ToolOutput::error(format!(
                    "The server is not ready: {e}. Ask the user to choose a workspace folder in the dashboard."
                ));
                self.record(name, &args, &out, decision, started);
                return out;
            }
        };

        let registry = Arc::clone(&self.registry);
        let tool = name.to_string();
        let call_args = args.clone();
        let out = tokio::task::spawn_blocking(move || registry.call(&ctx, &tool, call_args))
            .await
            .unwrap_or_else(|_| ToolOutput::error("The tool stopped unexpectedly."));
        self.record(name, &args, &out, decision, started);
        out
    }
}

impl ToolHost for AccessHost {
    fn list_tools(&self) -> Vec<ToolInfo> {
        let cfg = self.state.config();
        self.registry
            .iter()
            .filter(|t| tool_allowed(&cfg, t.name()))
            .map(|t| ToolInfo {
                name: t.name().to_string(),
                description: t.description().to_string(),
                input_schema: t.input_schema(),
            })
            .collect()
    }

    fn call_tool<'a>(&'a self, name: &'a str, arguments: Value) -> BoxFuture<'a, ToolOutput> {
        Box::pin(self.run(name, arguments))
    }
}
