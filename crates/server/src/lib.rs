//! HTTP layer: the public `/mcp` endpoint, the approval queue, the tool host, and (later) the
//! local config API and static UI hosting.

pub mod approval;
pub mod host;
pub mod mcp_http;

pub use approval::{Approvals, PendingApproval, Verdict};
pub use host::{AccessHost, secret_values};
pub use mcp_http::{McpApp, router, serve};

/// Current UTC time as RFC 3339.
pub(crate) fn now_rfc3339() -> String {
    mcp_access_mcp::audit::rfc3339_utc(std::time::SystemTime::now())
}
