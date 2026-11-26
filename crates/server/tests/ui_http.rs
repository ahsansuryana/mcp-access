//! Integration tests for the local UI and config API: a real listener on a random loopback
//! port, driven over raw HTTP so that `Host`, `Origin`, and header handling are exactly what a
//! browser (or an attacker's web page) would produce.

// Test code only: a panic is the failure report. Production code stays unwrap-free.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mcp_access_core::{AppPaths, Config, SharedState};
use mcp_access_mcp::{AuditEntry, AuditLog, Decision};
use mcp_access_server::{Approvals, UiApp, Verdict, secret_values, serve_ui};
use mcp_access_tunnel::TunnelManager;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

struct Resp {
    status: u16,
    headers: String,
    body: String,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

struct Harness {
    _tmp: tempfile::TempDir,
    work: PathBuf,
    addr: SocketAddr,
    token: String,
    state: Arc<SharedState>,
    approvals: Arc<Approvals>,
    audit: Arc<AuditLog>,
    _shutdown: oneshot::Sender<()>,
}

async fn start() -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_base(&tmp.path().join("app"));
    let audit_dir = paths.audit_dir();
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();

    let state = Arc::new(SharedState::load(paths).unwrap());
    let secrets_state = Arc::clone(&state);
    let audit = Arc::new(
        AuditLog::new(&audit_dir, 1_000_000, 3, move || {
            secret_values(&secrets_state)
        })
        .unwrap(),
    );
    let approvals = Arc::new(Approvals::new());
    let tunnel = Arc::new(TunnelManager::spawn(Arc::clone(&state)));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = UiApp::new(
        Arc::clone(&state),
        tunnel,
        Arc::clone(&approvals),
        Arc::clone(&audit),
        addr.port(),
    )
    .unwrap();

    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve_ui(listener, app, async {
            let _ = rx.await;
        })
        .await;
    });

    let mut h = Harness {
        _tmp: tmp,
        work,
        addr,
        token: String::new(),
        state,
        approvals,
        audit,
        _shutdown: tx,
    };
    // The token only exists inside the served HTML, exactly as for a real browser.
    let page = h.get("/", &[]).await;
    assert_eq!(page.status, 200);
    h.token = extract_token(&page.body);
    assert_eq!(h.token.len(), 64, "token must be 32 random bytes in hex");
    h
}

fn extract_token(html: &str) -> String {
    let marker = "name=\"session-token\" content=\"";
    let start = html.find(marker).expect("token meta tag") + marker.len();
    let end = html[start..].find('"').expect("closing quote") + start;
    html[start..end].to_string()
}

async fn raw(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Resp {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str(&format!("Host: 127.0.0.1:{}\r\n", addr.port()));
    }
    req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    let _ = s.write_all(req.as_bytes()).await;
    let _ = s.write_all(body).await;
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf).await;
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    Resp {
        status,
        headers: head.to_ascii_lowercase(),
        body: body.to_string(),
    }
}

impl Harness {
    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Resp {
        raw(self.addr, "GET", path, headers, b"").await
    }

    /// An API call as the UI makes it: token and JSON content type.
    async fn api(&self, method: &str, path: &str, body: Option<&Value>) -> Resp {
        let payload = body.map_or_else(|| "{}".to_string(), Value::to_string);
        raw(
            self.addr,
            method,
            path,
            &[
                ("X-Session-Token", &self.token),
                ("Content-Type", "application/json"),
            ],
            payload.as_bytes(),
        )
        .await
    }

    async fn api_get(&self, path: &str) -> Resp {
        raw(
            self.addr,
            "GET",
            path,
            &[("X-Session-Token", &self.token)],
            b"",
        )
        .await
    }

    fn full_config(&self) -> Value {
        serde_json::to_value(self.state.config()).unwrap()
    }
}

// ---------------------------------------------------------------------------------------------
// static files and headers

#[tokio::test]
async fn index_is_served_with_a_token_and_strict_headers() {
    let h = start().await;
    let page = h.get("/", &[]).await;
    assert_eq!(page.status, 200);
    assert!(page.headers.contains("content-type: text/html"));
    assert!(!page.body.contains("__SESSION_TOKEN__"));
    assert!(
        page.headers
            .contains("content-security-policy: default-src 'none'")
    );
    assert!(page.headers.contains("script-src 'self'"));
    assert!(!page.headers.contains("unsafe-inline"));
    assert!(page.headers.contains("cache-control: no-store"));
    assert!(page.headers.contains("x-frame-options: deny"));
    assert!(page.headers.contains("x-content-type-options: nosniff"));
    assert!(page.headers.contains("referrer-policy: no-referrer"));
}

#[tokio::test]
async fn every_page_load_gets_a_different_token() {
    let h = start().await;
    let other = start().await;
    assert_ne!(h.token, other.token);
}

#[tokio::test]
async fn page_has_no_inline_script_or_style() {
    let h = start().await;
    let page = h.get("/", &[]).await;
    for needle in ["onclick=", "onchange=", "onsubmit=", " style=", "<style"] {
        assert!(!page.body.contains(needle), "page contains {needle}");
    }
    // Every script tag must load a file; the CSP would block anything inline.
    for part in page.body.split("<script").skip(1) {
        let tag = part.split('>').next().unwrap_or("");
        assert!(tag.contains("src="), "inline script: <script{tag}>");
    }
}

#[tokio::test]
async fn css_and_js_are_served() {
    let h = start().await;
    let css = h.get("/app.css", &[]).await;
    assert_eq!(css.status, 200);
    assert!(css.headers.contains("content-type: text/css"));
    let js = h.get("/app.js", &[]).await;
    assert_eq!(js.status, 200);
    assert!(js.headers.contains("content-type: text/javascript"));
    assert!(js.body.contains("X-Session-Token"));
    // No secret and no token may ever be baked into the static files.
    assert!(!js.body.contains(&h.token));
}

#[tokio::test]
async fn logo_is_served_as_svg_and_the_page_uses_it() {
    let h = start().await;
    let logo = h.get("/logo.svg", &[]).await;
    assert_eq!(logo.status, 200);
    assert!(logo.headers.contains("content-type: image/svg+xml"));
    assert!(logo.body.starts_with("<svg"));
    // Provenance metadata from the image generator must not be shipped.
    assert!(!logo.body.contains("c2pa"));
    let page = h.get("/", &[]).await;
    assert!(page.body.contains("href=\"/logo.svg\""));
}

// ---------------------------------------------------------------------------------------------
// guard: host, origin, token, content type

#[tokio::test]
async fn foreign_host_is_refused() {
    let h = start().await;
    for host in ["evil.example", "127.0.0.1", "127.0.0.1:1", "localhost:1"] {
        let r = h.get("/", &[("Host", host)]).await;
        assert_eq!(r.status, 403, "host {host} must be refused");
    }
    // The tunnel hostname is the case that matters most: the UI must not answer to it.
    let r = h.get("/", &[("Host", "name.ngrok-free.app")]).await;
    assert_eq!(r.status, 403);
}

#[tokio::test]
async fn localhost_host_header_is_accepted() {
    let h = start().await;
    let host = format!("localhost:{}", h.addr.port());
    let r = h.get("/", &[("Host", &host)]).await;
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn foreign_origin_and_cross_site_are_refused() {
    let h = start().await;
    let r = raw(
        h.addr,
        "GET",
        "/api/status",
        &[
            ("X-Session-Token", &h.token),
            ("Origin", "https://evil.example"),
        ],
        b"",
    )
    .await;
    assert_eq!(r.status, 403);

    let r = raw(
        h.addr,
        "GET",
        "/api/status",
        &[
            ("X-Session-Token", &h.token),
            ("Sec-Fetch-Site", "cross-site"),
        ],
        b"",
    )
    .await;
    assert_eq!(r.status, 403);

    let origin = format!("http://127.0.0.1:{}", h.addr.port());
    let r = raw(
        h.addr,
        "GET",
        "/api/status",
        &[
            ("X-Session-Token", &h.token),
            ("Origin", &origin),
            ("Sec-Fetch-Site", "same-origin"),
        ],
        b"",
    )
    .await;
    assert_eq!(r.status, 200);
}

#[tokio::test]
async fn api_needs_the_session_token() {
    let h = start().await;
    assert_eq!(h.get("/api/status", &[]).await.status, 401);
    assert_eq!(
        h.get("/api/status", &[("X-Session-Token", "nope")])
            .await
            .status,
        401
    );
    let almost = format!("{}0", &h.token[..63]);
    assert_eq!(
        h.get("/api/status", &[("X-Session-Token", &almost)])
            .await
            .status,
        401
    );
    assert_eq!(h.api_get("/api/status").await.status, 200);
}

#[tokio::test]
async fn changes_must_be_json() {
    let h = start().await;
    let body = h.full_config().to_string();
    for ctype in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data; boundary=x",
    ] {
        let r = raw(
            h.addr,
            "PUT",
            "/api/config",
            &[("X-Session-Token", &h.token), ("Content-Type", ctype)],
            body.as_bytes(),
        )
        .await;
        assert_eq!(r.status, 415, "{ctype} must be refused");
    }
    let r = raw(
        h.addr,
        "POST",
        "/api/tunnel/stop",
        &[("X-Session-Token", &h.token)],
        b"",
    )
    .await;
    assert_eq!(r.status, 415);
}

#[tokio::test]
async fn unknown_paths_and_oversized_bodies() {
    let h = start().await;
    assert_eq!(h.api_get("/api/nope").await.status, 404);
    let big = "x".repeat(300 * 1024);
    let r = h
        .api(
            "PUT",
            "/api/secrets",
            Some(&json!({ "ngrok_authtoken": big })),
        )
        .await;
    assert_eq!(r.status, 413);
}

// ---------------------------------------------------------------------------------------------
// status and config

#[tokio::test]
async fn status_starts_empty_and_reports_setup_progress() {
    let h = start().await;
    let s = h.api_get("/api/status").await.json();
    assert_eq!(s["tunnel"]["state"], "stopped");
    assert_eq!(s["setup"]["has_folder"], false);
    assert_eq!(s["setup"]["has_domain"], false);
    assert_eq!(s["setup"]["has_token"], false);
    assert_eq!(s["mode"], "ask");
    assert!(s["mcp_url"].is_null());
    assert_eq!(s["pending_approvals"], 0);

    let mut cfg = h.full_config();
    cfg["security"]["roots"] = json!([h.work.to_string_lossy()]);
    cfg["tunnel"]["domain"] = json!("me.ngrok-free.app");
    assert_eq!(h.api("PUT", "/api/config", Some(&cfg)).await.status, 200);
    let r = h
        .api(
            "PUT",
            "/api/secrets",
            Some(&json!({ "ngrok_authtoken": "tok_123" })),
        )
        .await;
    assert_eq!(r.status, 200);

    let s = h.api_get("/api/status").await.json();
    assert_eq!(s["setup"]["has_folder"], true);
    assert_eq!(s["setup"]["has_domain"], true);
    assert_eq!(s["setup"]["has_token"], true);
    assert_eq!(s["has_ngrok_token"], true);
    assert_eq!(s["has_cloudflared_token"], false);
    let url = s["mcp_url"].as_str().unwrap();
    assert!(url.starts_with("https://me.ngrok-free.app/mcp/"), "{url}");
}

#[tokio::test]
async fn token_requirement_follows_the_selected_provider() {
    let h = start().await;
    h.api(
        "PUT",
        "/api/secrets",
        Some(&json!({ "cloudflared_token": "cf_tok" })),
    )
    .await;
    // Provider is still ngrok, so a Cloudflare token does not complete the setup.
    let s = h.api_get("/api/status").await.json();
    assert_eq!(s["has_cloudflared_token"], true);
    assert_eq!(s["setup"]["has_token"], false);

    let mut cfg = h.full_config();
    cfg["tunnel"]["provider"] = json!("cloudflared");
    h.api("PUT", "/api/config", Some(&cfg)).await;
    let s = h.api_get("/api/status").await.json();
    assert_eq!(s["setup"]["has_token"], true);
}

#[tokio::test]
async fn config_round_trips_and_persists() {
    let h = start().await;
    let mut cfg = h.full_config();
    cfg["security"]["mode"] = json!("read_only");
    cfg["security"]["roots"] = json!([h.work.to_string_lossy()]);
    cfg["shell"]["timeout_seconds"] = json!(15);
    cfg["tools"]["enabled"] = json!(["view", "search_files"]);

    let r = h.api("PUT", "/api/config", Some(&cfg)).await;
    assert_eq!(r.status, 200, "{}", r.body);
    let saved = r.json();
    assert_eq!(saved["ok"], true);
    assert_eq!(saved["ports_changed"], false);
    assert_eq!(saved["tunnel_changed"], false);

    let loaded = h.api_get("/api/config").await.json();
    assert_eq!(loaded["security"]["mode"], "read_only");
    assert_eq!(loaded["shell"]["timeout_seconds"], 15);
    // The file on disk was written, not just the in-memory copy.
    let on_disk = Config::load(&h.state.paths.config_file()).unwrap();
    assert_eq!(on_disk.shell.timeout_seconds, 15);
    assert_eq!(on_disk.tools.enabled, vec!["view", "search_files"]);
}

#[tokio::test]
async fn config_reports_what_needs_a_restart() {
    let h = start().await;
    let mut cfg = h.full_config();
    cfg["tunnel"]["domain"] = json!("a.ngrok-free.app");
    let r = h.api("PUT", "/api/config", Some(&cfg)).await.json();
    assert_eq!(r["tunnel_changed"], true);
    assert_eq!(r["ports_changed"], false);

    let mut cfg = h.full_config();
    cfg["server"]["mcp_port"] = json!(18_888);
    let r = h.api("PUT", "/api/config", Some(&cfg)).await.json();
    assert_eq!(r["ports_changed"], true);
}

#[tokio::test]
async fn partial_config_is_refused_instead_of_resetting_the_rest() {
    let h = start().await;
    let mut cfg = h.full_config();
    cfg["security"]["roots"] = json!([h.work.to_string_lossy()]);
    assert_eq!(h.api("PUT", "/api/config", Some(&cfg)).await.status, 200);

    // Every field has a default, so this would silently drop the workspace folder and the
    // blocklist if it were accepted.
    let r = h
        .api(
            "PUT",
            "/api/config",
            Some(&json!({ "tunnel": { "domain": "x.ngrok-free.app" } })),
        )
        .await;
    assert_eq!(r.status, 400);
    assert_eq!(h.state.config().security.roots.len(), 1);

    let r = h.api("PUT", "/api/config", Some(&json!([1, 2]))).await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn invalid_values_are_refused_by_the_server() {
    let h = start().await;
    let before = h.state.config();

    let cases: Vec<(&str, Value)> = vec![
        ("/server/ui_port", json!(80)),
        ("/tunnel/domain", json!("https://x.ngrok-free.app")),
        ("/tunnel/domain", json!("a b")),
        ("/security/roots", json!(["relative/path"])),
        ("/security/rate_limit_per_minute", json!(0)),
        ("/security/approval_timeout_seconds", json!(1)),
        ("/security/blocklist", json!(["("])),
        ("/tools/enabled", json!(["rm_rf"])),
        ("/shell/timeout_seconds", json!(0)),
        ("/limits/output_chars", json!(5)),
        ("/security/mode", json!("yolo")),
    ];
    for (pointer, value) in cases {
        let mut cfg = h.full_config();
        *cfg.pointer_mut(pointer).unwrap() = value.clone();
        let r = h.api("PUT", "/api/config", Some(&cfg)).await;
        assert_eq!(
            r.status, 400,
            "{pointer} = {value} must be refused: {}",
            r.body
        );
    }

    let mut cfg = h.full_config();
    cfg["server"]["ui_port"] = json!(9000);
    cfg["server"]["mcp_port"] = json!(9000);
    assert_eq!(h.api("PUT", "/api/config", Some(&cfg)).await.status, 400);

    assert_eq!(
        h.state.config(),
        before,
        "a refused change must not alter anything"
    );
}

#[tokio::test]
async fn new_folders_must_exist_but_old_ones_may_be_missing() {
    let h = start().await;
    let missing = h.work.join("nope");
    let mut cfg = h.full_config();
    cfg["security"]["roots"] = json!([missing.to_string_lossy()]);
    let r = h.api("PUT", "/api/config", Some(&cfg)).await;
    assert_eq!(r.status, 400);
    assert!(r.body.contains("folder not found"));

    // A folder that was saved earlier and later disappeared (unplugged drive) must not block
    // unrelated changes.
    let gone = h.work.join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let mut cfg = h.full_config();
    cfg["security"]["roots"] = json!([gone.to_string_lossy()]);
    assert_eq!(h.api("PUT", "/api/config", Some(&cfg)).await.status, 200);
    std::fs::remove_dir_all(&gone).unwrap();
    let mut cfg = h.full_config();
    cfg["shell"]["timeout_seconds"] = json!(30);
    assert_eq!(h.api("PUT", "/api/config", Some(&cfg)).await.status, 200);
}

#[tokio::test]
async fn check_folder_reports_absolute_and_existing() {
    let h = start().await;
    let ok = h
        .api(
            "POST",
            "/api/check-folder",
            Some(&json!({ "path": h.work.to_string_lossy() })),
        )
        .await
        .json();
    assert_eq!(ok["absolute"], true);
    assert_eq!(ok["is_dir"], true);

    let rel = h
        .api("POST", "/api/check-folder", Some(&json!({ "path": "src" })))
        .await
        .json();
    assert_eq!(rel["absolute"], false);
    assert_eq!(rel["is_dir"], false);

    let missing = h.work.join("absent");
    let r = h
        .api(
            "POST",
            "/api/check-folder",
            Some(&json!({ "path": missing.to_string_lossy() })),
        )
        .await
        .json();
    assert_eq!(r["absolute"], true);
    assert_eq!(r["is_dir"], false);
}

// ---------------------------------------------------------------------------------------------
// secrets

#[tokio::test]
async fn tokens_are_stored_but_never_returned() {
    let h = start().await;
    let ngrok = "2abcDEFghiJKLmnoPQRstuVWX_1234567890";
    let cf = "eyJhIjoiY2YtdG9rZW4tdmFsdWUifQ";
    let r = h
        .api(
            "PUT",
            "/api/secrets",
            Some(&json!({ "ngrok_authtoken": ngrok, "cloudflared_token": cf })),
        )
        .await;
    assert_eq!(r.status, 200);
    assert!(!r.body.contains(ngrok) && !r.body.contains(cf));

    let secrets = h.state.secrets();
    assert_eq!(secrets.ngrok_authtoken.as_deref(), Some(ngrok));
    assert_eq!(secrets.cloudflared_token.as_deref(), Some(cf));

    // No endpoint may leak a credential: not the tokens, not the MCP secret.
    let mcp_secret = secrets.mcp_secret;
    for path in [
        "/api/status",
        "/api/config",
        "/api/approvals",
        "/api/activity",
    ] {
        let body = h.api_get(path).await.body;
        for needle in [ngrok, cf, mcp_secret.as_str()] {
            // The status endpoint is the one place the connector URL (which embeds the MCP
            // secret) is shown on purpose, and only once a domain is set.
            assert!(!body.contains(needle), "{path} leaked a credential");
        }
    }
}

#[tokio::test]
async fn empty_string_clears_and_missing_field_keeps() {
    let h = start().await;
    h.api(
        "PUT",
        "/api/secrets",
        Some(&json!({ "ngrok_authtoken": "keepme" })),
    )
    .await;
    // Field absent: untouched.
    h.api(
        "PUT",
        "/api/secrets",
        Some(&json!({ "cloudflared_token": "other" })),
    )
    .await;
    assert_eq!(h.state.secrets().ngrok_authtoken.as_deref(), Some("keepme"));
    // Empty string: cleared.
    h.api(
        "PUT",
        "/api/secrets",
        Some(&json!({ "ngrok_authtoken": "  " })),
    )
    .await;
    assert_eq!(h.state.secrets().ngrok_authtoken, None);
    assert_eq!(
        h.state.secrets().cloudflared_token.as_deref(),
        Some("other")
    );
}

#[tokio::test]
async fn malformed_tokens_are_refused() {
    let h = start().await;
    for bad in ["two words", "line\nbreak", "tab\there"] {
        let r = h
            .api(
                "PUT",
                "/api/secrets",
                Some(&json!({ "ngrok_authtoken": bad })),
            )
            .await;
        assert_eq!(r.status, 400, "{bad:?}");
    }
    let long = "a".repeat(513);
    let r = h
        .api(
            "PUT",
            "/api/secrets",
            Some(&json!({ "ngrok_authtoken": long })),
        )
        .await;
    assert_eq!(r.status, 400);
    assert_eq!(h.state.secrets().ngrok_authtoken, None);
}

#[tokio::test]
async fn rotating_changes_the_mcp_secret() {
    let h = start().await;
    let before = h.state.secrets().mcp_secret;
    let r = h.api("POST", "/api/secrets/rotate", None).await;
    assert_eq!(r.status, 200);
    let after = h.state.secrets().mcp_secret;
    assert_ne!(before, after);
    assert_eq!(after.len(), 64);
    assert!(!r.body.contains(&after));
}

// ---------------------------------------------------------------------------------------------
// approvals, activity, tunnel

#[tokio::test]
async fn approvals_can_be_listed_and_answered() {
    let h = start().await;
    let approvals = Arc::clone(&h.approvals);
    let waiting = tokio::spawn(async move {
        approvals
            .request("bash", "ls -la", Duration::from_secs(30))
            .await
    });

    let mut id = None;
    for _ in 0..100 {
        let list = h.api_get("/api/approvals").await.json();
        if let Some(first) = list["pending"].as_array().and_then(|a| a.first()) {
            assert_eq!(first["tool"], "bash");
            assert_eq!(first["summary"], "ls -la");
            id = first["id"].as_u64();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = id.expect("the request should be listed");
    assert_eq!(
        h.api_get("/api/status").await.json()["pending_approvals"],
        1
    );

    let r = h
        .api(
            "POST",
            &format!("/api/approvals/{id}"),
            Some(&json!({ "allow": true })),
        )
        .await;
    assert_eq!(r.status, 200);
    assert!(matches!(waiting.await.unwrap(), Verdict::Allowed));

    // Answering twice, or answering something that never existed, is a 404 and changes nothing.
    let again = h
        .api(
            "POST",
            &format!("/api/approvals/{id}"),
            Some(&json!({ "allow": false })),
        )
        .await;
    assert_eq!(again.status, 404);
    let unknown = h
        .api(
            "POST",
            "/api/approvals/999999",
            Some(&json!({ "allow": true })),
        )
        .await;
    assert_eq!(unknown.status, 404);
}

#[tokio::test]
async fn denying_reaches_the_waiting_tool() {
    let h = start().await;
    let approvals = Arc::clone(&h.approvals);
    let waiting = tokio::spawn(async move {
        approvals
            .request("create_file", "notes.txt", Duration::from_secs(30))
            .await
    });
    let mut id = None;
    for _ in 0..100 {
        let list = h.api_get("/api/approvals").await.json();
        if let Some(first) = list["pending"].as_array().and_then(|a| a.first()) {
            id = first["id"].as_u64();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = id.expect("the request should be listed");
    h.api(
        "POST",
        &format!("/api/approvals/{id}"),
        Some(&json!({ "allow": false })),
    )
    .await;
    assert!(matches!(waiting.await.unwrap(), Verdict::Denied));
}

#[tokio::test]
async fn answer_needs_a_boolean() {
    let h = start().await;
    let r = h
        .api("POST", "/api/approvals/1", Some(&json!({ "allow": "yes" })))
        .await;
    assert!(r.status == 400 || r.status == 422, "got {}", r.status);
}

#[tokio::test]
async fn activity_returns_recent_entries_and_clamps_the_count() {
    let h = start().await;
    assert_eq!(
        h.api_get("/api/activity").await.json()["entries"],
        json!([])
    );

    for i in 0..5 {
        h.audit
            .append(&AuditEntry::now(
                "view",
                &json!({ "path": format!("f{i}.txt") }),
                "ok",
                false,
                Decision::Auto,
                3,
            ))
            .unwrap();
    }
    let all = h.api_get("/api/activity?n=50").await.json();
    assert_eq!(all["entries"].as_array().unwrap().len(), 5);
    let two = h.api_get("/api/activity?n=2").await.json();
    let entries = two["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[1]["args"]["path"], "f4.txt",
        "newest entry comes last"
    );
    assert_eq!(entries[0]["decision"], "auto");

    // Zero is raised to one and huge values are capped; neither may fail.
    assert_eq!(h.api_get("/api/activity?n=0").await.status, 200);
    assert_eq!(h.api_get("/api/activity?n=999999").await.status, 200);
}

#[tokio::test]
async fn activity_never_shows_stored_secrets() {
    let h = start().await;
    let secret = h.state.secrets().mcp_secret;
    h.audit
        .append(&AuditEntry::now(
            "bash",
            &json!({ "command": format!("curl https://x/mcp/{secret}") }),
            &format!("echo {secret}"),
            false,
            Decision::Approved,
            1,
        ))
        .unwrap();
    let body = h.api_get("/api/activity").await.body;
    assert!(!body.contains(&secret));
}

#[tokio::test]
async fn tunnel_actions() {
    let h = start().await;
    assert_eq!(h.api("POST", "/api/tunnel/stop", None).await.status, 200);
    assert_eq!(h.api("POST", "/api/tunnel/explode", None).await.status, 404);
    let s = h.api_get("/api/status").await.json();
    assert_eq!(s["tunnel"]["state"], "stopped");
    assert_eq!(s["install"]["state"], "idle");
}

#[tokio::test]
async fn starting_without_setup_reports_a_problem_not_a_crash() {
    let h = start().await;
    assert_eq!(h.api("POST", "/api/tunnel/start", None).await.status, 200);
    // The planner refuses to run without a domain or token; the manager surfaces that.
    let mut state = String::new();
    for _ in 0..100 {
        let s = h.api_get("/api/status").await.json();
        state = s["tunnel"]["state"].as_str().unwrap_or("").to_string();
        if state == "error" {
            assert!(
                s["tunnel"]["message"]
                    .as_str()
                    .is_some_and(|m| !m.is_empty())
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("expected an error state, last state was {state:?}");
}
