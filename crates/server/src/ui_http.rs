//! The local UI and config API. Loopback only, never reachable through the tunnel (D-006).
//!
//! Defences, applied to every request by one guard layer (D-021):
//!
//! * `Host` must be exactly `127.0.0.1:<port>` or `localhost:<port>` (DNS rebinding).
//! * A present `Origin` must be one of the same two origins, and `Sec-Fetch-Site: cross-site`
//!   is refused (CSRF from other websites).
//! * Everything under `/api/` needs the per-run session token in `X-Session-Token`. The token
//!   exists only inside the HTML this server serves, which no other origin can read.
//! * Everything under `/api/` that is not a plain read must carry `Content-Type:
//!   application/json`, which a cross-site HTML form cannot send.
//! * Responses are never cached and carry a strict CSP; the UI uses no inline script or style.
//!
//! The UI is only an editor: every change is validated here again before it is written.

use std::future::Future;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use mcp_access_core::{
    ApprovalMode, Config, CoreError, SecretsError, SharedState, TunnelProvider, TunnelStatus,
    random_secret,
};
use mcp_access_mcp::{AuditLog, constant_time_eq};
use mcp_access_tunnel::{InstallProgress, TunnelManager};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::approval::Approvals;

const INDEX_HTML: &str = include_str!("../../../ui/index.html");
const APP_CSS: &str = include_str!("../../../ui/app.css");
const APP_JS: &str = include_str!("../../../ui/app.js");
const LOGO_SVG: &str = include_str!("../../../assets/logo.svg");

const TOKEN_PLACEHOLDER: &str = "__SESSION_TOKEN__";
const TOKEN_HEADER: &str = "x-session-token";

/// Largest JSON body the config API accepts.
const MAX_API_BODY: usize = 256 * 1024;
/// Longest tunnel token accepted, in characters.
const MAX_TOKEN_CHARS: usize = 512;
/// Most activity entries returned in one call.
const MAX_ACTIVITY: usize = 200;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                   img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// Everything the local UI needs.
#[derive(Clone)]
pub struct UiApp {
    state: Arc<SharedState>,
    tunnel: Arc<TunnelManager>,
    approvals: Arc<Approvals>,
    audit: Arc<AuditLog>,
    token: Arc<str>,
    port: u16,
}

impl UiApp {
    /// `port` is the port the UI listener is bound to; it is what `Host` and `Origin` are
    /// checked against. A fresh session token is generated on every start.
    pub fn new(
        state: Arc<SharedState>,
        tunnel: Arc<TunnelManager>,
        approvals: Arc<Approvals>,
        audit: Arc<AuditLog>,
        port: u16,
    ) -> Result<Self, SecretsError> {
        Ok(Self {
            state,
            tunnel,
            approvals,
            audit,
            token: random_secret()?.into(),
            port,
        })
    }

    fn host_allowed(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        host == format!("127.0.0.1:{}", self.port) || host == format!("localhost:{}", self.port)
    }

    fn origin_allowed(&self, origin: &str) -> bool {
        let origin = origin.to_ascii_lowercase();
        origin == format!("http://127.0.0.1:{}", self.port)
            || origin == format!("http://localhost:{}", self.port)
    }
}

/// Router for the loopback listener.
pub fn ui_router(app: UiApp) -> Router {
    let api = Router::new()
        .route("/status", get(status))
        .route("/config", get(get_config).put(put_config))
        .route("/secrets", put(put_secrets))
        .route("/secrets/rotate", post(rotate_secret))
        .route("/tunnel/{action}", post(tunnel_action))
        .route("/approvals", get(list_approvals))
        .route("/approvals/{id}", post(answer_approval))
        .route("/activity", get(activity))
        .route("/check-folder", post(check_folder));

    Router::new()
        .route("/", get(index))
        .route("/app.css", get(css))
        .route("/app.js", get(js))
        .route("/logo.svg", get(logo))
        .route("/favicon.ico", get(no_content))
        .nest("/api", api)
        .layer(axum::extract::DefaultBodyLimit::max(MAX_API_BODY))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Serve until `shutdown` completes.
pub async fn serve_ui(
    listener: TcpListener,
    app: UiApp,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, ui_router(app))
        .with_graceful_shutdown(shutdown)
        .await
}

// ---------------------------------------------------------------------------------------------
// guard

fn header<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn reject(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

async fn guard(State(app): State<UiApp>, req: Request, next: Next) -> Response {
    let h = req.headers();
    if !header(h, &HOST).is_some_and(|v| app.host_allowed(v)) {
        return reject(StatusCode::FORBIDDEN, "host not allowed");
    }
    if let Some(origin) = h.get(ORIGIN) {
        if !origin.to_str().is_ok_and(|o| app.origin_allowed(o)) {
            return reject(StatusCode::FORBIDDEN, "origin not allowed");
        }
    }
    if header(h, &HeaderName::from_static("sec-fetch-site")) == Some("cross-site") {
        return reject(StatusCode::FORBIDDEN, "cross-site request refused");
    }

    if req.uri().path().starts_with("/api/") {
        let supplied = header(h, &HeaderName::from_static(TOKEN_HEADER)).unwrap_or("");
        if !constant_time_eq(supplied.as_bytes(), app.token.as_bytes()) {
            return reject(StatusCode::UNAUTHORIZED, "missing or wrong session token");
        }
        let plain_read = matches!(*req.method(), Method::GET | Method::HEAD);
        let json_body = header(h, &CONTENT_TYPE).is_some_and(|c| {
            c.split(';')
                .next()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("application/json"))
        });
        if !plain_read && !json_body {
            return reject(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "content type must be application/json",
            );
        }
    }

    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    res
}

// ---------------------------------------------------------------------------------------------
// static files

async fn index(State(app): State<UiApp>) -> Response {
    let html = INDEX_HTML.replace(TOKEN_PLACEHOLDER, &app.token);
    ([(CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

async fn css() -> Response {
    ([(CONTENT_TYPE, "text/css; charset=utf-8")], APP_CSS).into_response()
}

async fn js() -> Response {
    ([(CONTENT_TYPE, "text/javascript; charset=utf-8")], APP_JS).into_response()
}

async fn logo() -> Response {
    ([(CONTENT_TYPE, "image/svg+xml")], LOGO_SVG).into_response()
}

async fn no_content() -> StatusCode {
    StatusCode::NO_CONTENT
}

// ---------------------------------------------------------------------------------------------
// API

/// A JSON error body. Messages never contain secrets.
type ApiError = (StatusCode, Json<Value>);
type ApiResult<T> = Result<Json<T>, ApiError>;

fn bad_request(msg: impl ToString) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": msg.to_string() })),
    )
}

fn server_error(msg: impl ToString) -> ApiError {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": msg.to_string() })),
    )
}

fn core_error(e: CoreError) -> ApiError {
    match e {
        CoreError::Config(_) => bad_request(e),
        other => server_error(other),
    }
}

#[derive(Serialize)]
struct Setup {
    has_folder: bool,
    has_domain: bool,
    has_token: bool,
}

#[derive(Serialize)]
struct StatusBody {
    version: &'static str,
    tunnel: TunnelStatus,
    install: InstallProgress,
    mcp_url: Option<String>,
    provider: TunnelProvider,
    domain: String,
    mode: ApprovalMode,
    mcp_port: u16,
    has_ngrok_token: bool,
    has_cloudflared_token: bool,
    pending_approvals: usize,
    setup: Setup,
}

async fn status(State(app): State<UiApp>) -> Json<StatusBody> {
    let cfg = app.state.config();
    let secrets = app.state.secrets();
    let has_ngrok = secrets.ngrok_authtoken.as_deref().is_some_and(non_blank);
    let has_cf = secrets.cloudflared_token.as_deref().is_some_and(non_blank);
    let has_token = match cfg.tunnel.provider {
        TunnelProvider::Ngrok => has_ngrok,
        TunnelProvider::Cloudflared => has_cf,
    };
    Json(StatusBody {
        version: env!("CARGO_PKG_VERSION"),
        tunnel: app.tunnel.status(),
        install: app.tunnel.install_progress().borrow().clone(),
        mcp_url: app.state.public_mcp_url(),
        provider: cfg.tunnel.provider,
        domain: cfg.tunnel.domain.trim().to_string(),
        mode: cfg.security.mode,
        mcp_port: cfg.server.mcp_port,
        has_ngrok_token: has_ngrok,
        has_cloudflared_token: has_cf,
        pending_approvals: app.approvals.pending().len(),
        setup: Setup {
            has_folder: !cfg.security.roots.is_empty(),
            has_domain: !cfg.tunnel.domain.trim().is_empty(),
            has_token,
        },
    })
}

fn non_blank(s: &str) -> bool {
    !s.trim().is_empty()
}

async fn get_config(State(app): State<UiApp>) -> Json<Config> {
    Json(app.state.config())
}

#[derive(Serialize)]
struct SavedConfig {
    ok: bool,
    /// The listeners are already bound; new ports apply after the app restarts.
    ports_changed: bool,
    /// The tunnel was configured differently; it must be restarted to pick this up.
    tunnel_changed: bool,
    config: Config,
}

const CONFIG_SECTIONS: [&str; 7] = [
    "server", "tunnel", "security", "shell", "tools", "limits", "app",
];

/// Replace the whole configuration.
///
/// Every field of `Config` has a default, so a partial body would silently reset the rest. The
/// editor always sends everything; anything less is a bug or an attack and is refused.
async fn put_config(State(app): State<UiApp>, Json(body): Json<Value>) -> ApiResult<SavedConfig> {
    let Some(map) = body.as_object() else {
        return Err(bad_request("config must be a JSON object"));
    };
    if let Some(missing) = CONFIG_SECTIONS.iter().find(|k| !map.contains_key(**k)) {
        return Err(bad_request(format!(
            "incomplete config: section '{missing}' is missing"
        )));
    }
    let new: Config =
        serde_json::from_value(body).map_err(|e| bad_request(format!("invalid config: {e}")))?;

    let old = app.state.config();
    // Only folders that are new must exist, so an unplugged drive never blocks other changes.
    for root in new
        .security
        .roots
        .iter()
        .filter(|r| !old.security.roots.contains(r))
    {
        if !std::path::Path::new(root).is_dir() {
            return Err(bad_request(format!("folder not found: {root}")));
        }
    }

    let ports_changed = new.server != old.server;
    let tunnel_changed = new.tunnel != old.tunnel;
    app.state.set_config(new).map_err(core_error)?;
    Ok(Json(SavedConfig {
        ok: true,
        ports_changed,
        tunnel_changed,
        config: app.state.config(),
    }))
}

#[derive(Deserialize)]
struct SecretsBody {
    /// `None` leaves the value alone, an empty string clears it.
    ngrok_authtoken: Option<String>,
    cloudflared_token: Option<String>,
}

fn clean_token(raw: &str) -> Result<Option<String>, ApiError> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(None);
    }
    if t.chars().count() > MAX_TOKEN_CHARS {
        return Err(bad_request("token is too long"));
    }
    if t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad_request("token must not contain spaces or line breaks"));
    }
    Ok(Some(t.to_string()))
}

/// Store tunnel credentials. The values are never returned by any endpoint.
async fn put_secrets(State(app): State<UiApp>, Json(body): Json<SecretsBody>) -> ApiResult<Value> {
    let ngrok = body
        .ngrok_authtoken
        .as_deref()
        .map(clean_token)
        .transpose()?;
    let cloudflared = body
        .cloudflared_token
        .as_deref()
        .map(clean_token)
        .transpose()?;
    app.state
        .update_secrets(|s| {
            if let Some(v) = ngrok {
                s.ngrok_authtoken = v;
            }
            if let Some(v) = cloudflared {
                s.cloudflared_token = v;
            }
        })
        .map_err(core_error)?;
    Ok(Json(json!({ "ok": true })))
}

/// Issue a new MCP secret. The old connector URL stops working immediately.
async fn rotate_secret(State(app): State<UiApp>) -> ApiResult<Value> {
    let mut failure = None;
    app.state
        .update_secrets(|s| {
            if let Err(e) = s.rotate() {
                failure = Some(e.to_string());
            }
        })
        .map_err(core_error)?;
    match failure {
        Some(e) => Err(server_error(e)),
        None => Ok(Json(json!({ "ok": true }))),
    }
}

async fn tunnel_action(State(app): State<UiApp>, Path(action): Path<String>) -> ApiResult<Value> {
    match action.as_str() {
        "start" => app.tunnel.start(),
        "stop" => app.tunnel.stop(),
        "restart" => app.tunnel.restart(),
        _ => {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "unknown action" })),
            ));
        }
    }
    Ok(Json(json!({ "ok": true })))
}

async fn list_approvals(State(app): State<UiApp>) -> Json<Value> {
    Json(json!({ "pending": app.approvals.pending() }))
}

#[derive(Deserialize)]
struct AnswerBody {
    allow: bool,
}

async fn answer_approval(
    State(app): State<UiApp>,
    Path(id): Path<u64>,
    Json(body): Json<AnswerBody>,
) -> ApiResult<Value> {
    if app.approvals.resolve(id, body.allow) {
        Ok(Json(json!({ "ok": true })))
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "request no longer exists (answered or timed out)" })),
        ))
    }
}

#[derive(Deserialize)]
struct ActivityQuery {
    n: Option<usize>,
}

async fn activity(State(app): State<UiApp>, Query(q): Query<ActivityQuery>) -> ApiResult<Value> {
    let n = q.n.unwrap_or(50).clamp(1, MAX_ACTIVITY);
    let audit = Arc::clone(&app.audit);
    let entries = tokio::task::spawn_blocking(move || audit.tail(n))
        .await
        .map_err(|_| server_error("could not read the activity log"))?;
    Ok(Json(json!({ "entries": entries })))
}

#[derive(Deserialize)]
struct FolderBody {
    path: String,
}

/// Tell the editor whether a typed folder is usable, before it is saved.
async fn check_folder(Json(body): Json<FolderBody>) -> Json<Value> {
    let path = std::path::Path::new(body.path.trim());
    let absolute = path.is_absolute();
    let is_dir = absolute && path.is_dir();
    Json(json!({ "absolute": absolute, "is_dir": is_dir }))
}
