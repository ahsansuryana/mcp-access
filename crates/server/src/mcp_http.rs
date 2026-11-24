//! The public MCP endpoint, the only listener the tunnel exposes.
//!
//! Routes: `/mcp/{secret}` (secret in the URL, what Claude.ai connectors use) and `/mcp`
//! (`Authorization: Bearer`). Order of checks: authentication, rate limit, method, body size.
//!
//! * Failed attempts have their own small limiter, so password guessing is throttled but an
//!   attacker can never use up the quota of the legitimate client.
//! * The body limit and rate limit are read from the live config on every request.
//! * Request URIs are never logged because they contain the secret.

use std::future::Future;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::header::{ALLOW, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use mcp_access_core::SharedState;
use mcp_access_mcp::{
    AuditLog, Authenticator, Credentials, Engine, Outcome, RateLimiter, RequestHeaders, SecretAuth,
    ServerInfo, bearer_token,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::approval::Approvals;
use crate::host::AccessHost;

/// Failed authentication attempts allowed per minute.
const FAILED_AUTH_PER_MINUTE: u32 = 30;

/// Everything the endpoint needs.
#[derive(Clone)]
pub struct McpApp {
    state: Arc<SharedState>,
    engine: Arc<Engine>,
    auth: Arc<dyn Authenticator>,
    limiter: Arc<RateLimiter>,
    failed_auth: Arc<RateLimiter>,
}

impl McpApp {
    /// Standard wiring: shared-secret auth, the config-driven tool host, the default engine.
    pub fn new(state: Arc<SharedState>, approvals: Arc<Approvals>, audit: Arc<AuditLog>) -> Self {
        let host = Arc::new(AccessHost::new(Arc::clone(&state), approvals, audit));
        let engine = Engine::new(
            host,
            ServerInfo {
                name: "mcp-access".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                instructions: Some(
                    "Tools for working on the user's Windows computer inside the folders they \
                     allowed. Actions that change things may wait for the user to approve them."
                        .into(),
                ),
            },
        );
        let secret_state = Arc::clone(&state);
        Self {
            state,
            engine: Arc::new(engine),
            auth: Arc::new(SecretAuth::new(move || secret_state.secrets().mcp_secret)),
            limiter: Arc::new(RateLimiter::per_minute()),
            failed_auth: Arc::new(RateLimiter::per_minute()),
        }
    }
}

/// Router for the public listener.
pub fn router(app: McpApp) -> Router {
    Router::new()
        .route("/mcp", any(without_secret))
        .route("/mcp/{secret}", any(with_secret))
        .with_state(app)
}

/// Serve until `shutdown` completes.
pub async fn serve(
    listener: TcpListener,
    app: McpApp,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(app))
        .with_graceful_shutdown(shutdown)
        .await
}

async fn without_secret(State(app): State<McpApp>, req: Request) -> Response {
    handle(app, None, req).await
}

async fn with_secret(
    State(app): State<McpApp>,
    Path(secret): Path<String>,
    req: Request,
) -> Response {
    handle(app, Some(secret), req).await
}

fn text_response(status: StatusCode, msg: &str) -> Response {
    (
        status,
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        msg.to_string(),
    )
        .into_response()
}

fn retry_response(wait_secs: u64) -> Response {
    let mut r = text_response(StatusCode::TOO_MANY_REQUESTS, "too many requests");
    if let Ok(v) = HeaderValue::from_str(&wait_secs.to_string()) {
        r.headers_mut().insert(RETRY_AFTER, v);
    }
    r
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

async fn handle(app: McpApp, path_secret: Option<String>, req: Request) -> Response {
    let (parts, body) = req.into_parts();

    let bearer = header_str(&parts.headers, AUTHORIZATION.as_str()).and_then(bearer_token);
    let creds = Credentials {
        path_secret: path_secret.as_deref(),
        bearer,
    };
    if !app.auth.authenticate(&creds) {
        if let Err(wait) = app.failed_auth.check(FAILED_AUTH_PER_MINUTE) {
            return retry_response(wait.as_secs());
        }
        let mut r = text_response(StatusCode::UNAUTHORIZED, "unauthorized");
        r.headers_mut()
            .insert(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return r;
    }

    let cfg = app.state.config();
    if let Err(wait) = app.limiter.check(cfg.security.rate_limit_per_minute) {
        return retry_response(wait.as_secs());
    }

    if parts.method != Method::POST {
        let mut r = text_response(StatusCode::METHOD_NOT_ALLOWED, "use POST");
        r.headers_mut()
            .insert(ALLOW, HeaderValue::from_static("POST"));
        return r;
    }

    let bytes = match to_bytes(Body::new(body), cfg.security.max_body_bytes).await {
        Ok(b) => b,
        Err(_) => return text_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };

    let headers = RequestHeaders {
        protocol_version: header_str(&parts.headers, "mcp-protocol-version").map(String::from),
        method: header_str(&parts.headers, "mcp-method").map(String::from),
        name: header_str(&parts.headers, "mcp-name").map(String::from),
    };
    match app.engine.handle(&headers, &bytes).await {
        Outcome::Accepted => StatusCode::ACCEPTED.into_response(),
        Outcome::Json { status, body } => json_response(status, &body),
    }
}

fn json_response(status: u16, body: &Value) -> Response {
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let text = serde_json::to_string(body).unwrap_or_else(|_| {
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"internal error"}})
            .to_string()
    });
    (code, [(CONTENT_TYPE, "application/json")], text).into_response()
}
