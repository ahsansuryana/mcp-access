//! JSON-RPC 2.0 and MCP protocol handling, plus the pluggable auth layer.
//!
//! This crate is transport-independent: it turns one request body plus a few headers into an
//! [`Outcome`]. The HTTP layer lives in the `server` crate.

pub mod audit;
pub mod auth;
pub mod jsonrpc;
pub mod protocol;
pub mod ratelimit;

pub use audit::{AuditEntry, AuditLog, Decision};
pub use auth::{Authenticator, Credentials, SecretAuth, bearer_token, constant_time_eq};
pub use protocol::{
    BoxFuture, Engine, MODERN_VERSION, Outcome, RequestHeaders, SUPPORTED_VERSIONS, ServerInfo,
    ToolHost, ToolInfo,
};
pub use ratelimit::RateLimiter;
