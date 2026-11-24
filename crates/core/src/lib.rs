//! Shared configuration, state, errors, and path sandbox utilities.

pub mod blocklist;
pub mod config;
pub mod job;
pub mod sandbox;
pub mod secrets;
pub mod state;

pub use blocklist::Blocklist;
pub use config::{ApprovalMode, Config, ConfigError, ShellKind, TunnelProvider};
pub use job::Job;
pub use sandbox::{Sandbox, SandboxError};
pub use secrets::{Secrets, SecretsError, random_secret, redact};
pub use state::{AppPaths, CoreError, SharedState, TunnelStatus};
