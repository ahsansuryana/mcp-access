//! Integration tests: a real server on a random loopback port, driven over raw HTTP.

// Test code only: a panic is the failure report. Production code stays unwrap-free.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mcp_access_core::{AppPaths, ApprovalMode, Config, SharedState};
use mcp_access_mcp::AuditLog;
use mcp_access_server::{Approvals, McpApp, secret_values, serve};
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
    root: PathBuf,
    audit_dir: PathBuf,
    addr: SocketAddr,
    secret: String,
    approvals: Arc<Approvals>,
    _shutdown: oneshot::Sender<()>,
}

async fn start(mode: ApprovalMode, tweak: impl FnOnce(&mut Config)) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("app");
    let root = tmp.path().join("work");
    std::fs::create_dir_all(&root).unwrap();

    let paths = AppPaths::with_base(&base);
    let audit_dir = paths.audit_dir();
    let state = Arc::new(SharedState::load(paths).unwrap());
    let mut cfg = state.config();
    cfg.security.roots = vec![root.to_string_lossy().into_owned()];
    cfg.security.mode = mode;
    tweak(&mut cfg);
    state.set_config(cfg).unwrap();

    let secret = state.secrets().mcp_secret;
    let secrets_state = Arc::clone(&state);
    let audit = Arc::new(
        AuditLog::new(&audit_dir, 1_000_000, 3, move || {
            secret_values(&secrets_state)
        })
        .unwrap(),
    );
    let approvals = Arc::new(Approvals::new());
    let app = McpApp::new(Arc::clone(&state), Arc::clone(&approvals), audit);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let _ = serve(listener, app, async {
            let _ = rx.await;
        })
        .await;
    });

    Harness {
        _tmp: tmp,
        root,
        audit_dir,
        addr,
        secret,
        approvals,
        _shutdown: tx,
    }
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Resp {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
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
    fn url(&self) -> String {
        format!("/mcp/{}", self.secret)
    }

    async fn post(&self, body: &Value) -> Resp {
        http(
            self.addr,
            "POST",
            &self.url(),
            &[("Content-Type", "application/json")],
            body.to_string().as_bytes(),
        )
        .await
    }

    async fn call(&self, tool: &str, args: Value) -> Value {
        let r = self
            .post(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":tool,"arguments":args}}))
            .await;
        assert_eq!(r.status, 200, "{}", r.body);
        r.json()
    }
}

fn list_req() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})
}

fn tool_names(v: &Value) -> Vec<String> {
    v["result"]["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn request_without_credentials_is_rejected() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let r = http(
        h.addr,
        "POST",
        "/mcp",
        &[],
        list_req().to_string().as_bytes(),
    )
    .await;
    assert_eq!(r.status, 401, "{}", r.body);
    assert!(
        r.headers.contains("www-authenticate: bearer"),
        "{}",
        r.headers
    );
}

#[tokio::test]
async fn wrong_secret_or_token_is_rejected() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let body = list_req().to_string();
    let bad_path = http(h.addr, "POST", "/mcp/not-the-secret", &[], body.as_bytes()).await;
    assert_eq!(bad_path.status, 401);
    let bad_bearer = http(
        h.addr,
        "POST",
        "/mcp",
        &[("Authorization", "Bearer nope")],
        body.as_bytes(),
    )
    .await;
    assert_eq!(bad_bearer.status, 401);
    let unauth_get = http(h.addr, "GET", "/mcp", &[], b"").await;
    assert_eq!(unauth_get.status, 401);
}

#[tokio::test]
async fn unrelated_paths_are_not_found() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let r = http(h.addr, "GET", "/api/config", &[], b"").await;
    assert_eq!(r.status, 404);
}

#[tokio::test]
async fn initialize_works_with_the_secret_in_the_url() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let r = h
        .post(&json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"1"}}}))
        .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v = r.json();
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(v["result"]["serverInfo"]["name"], "mcp-access");
    assert!(!r.body.contains(&h.secret));
}

#[tokio::test]
async fn bearer_header_works_on_the_plain_endpoint() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let auth = format!("Bearer {}", h.secret);
    let r = http(
        h.addr,
        "POST",
        "/mcp",
        &[("Authorization", &auth)],
        list_req().to_string().as_bytes(),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let names = tool_names(&r.json());
    for t in [
        "bash",
        "view",
        "create_file",
        "str_replace",
        "read_document",
        "search_files",
    ] {
        assert!(names.iter().any(|n| n == t), "missing {t}: {names:?}");
    }
}

#[tokio::test]
async fn notifications_get_202_and_get_is_not_allowed() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let n = h
        .post(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await;
    assert_eq!(n.status, 202);
    let g = http(h.addr, "GET", &h.url(), &[], b"").await;
    assert_eq!(g.status, 405);
    assert!(g.headers.contains("allow: post"), "{}", g.headers);
}

#[tokio::test]
async fn create_and_view_a_file_over_http() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let made = h
        .call(
            "create_file",
            json!({"path":"hello.txt","file_text":"hi there"}),
        )
        .await;
    assert_eq!(made["result"]["isError"], false, "{made}");
    assert_eq!(
        std::fs::read_to_string(h.root.join("hello.txt")).unwrap(),
        "hi there"
    );

    let seen = h.call("view", json!({"path":"hello.txt"})).await;
    let text = seen["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(text.contains("hi there"), "{text}");
}

#[tokio::test]
async fn sandbox_violation_is_a_tool_error_not_a_protocol_error() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let v = h
        .call("view", json!({"path":"..\\..\\Windows\\win.ini"}))
        .await;
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert!(v.get("error").is_none());
}

#[tokio::test]
async fn modern_revision_works_end_to_end() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let body = json!({"jsonrpc":"2.0","id":5,"method":"tools/list",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let r = http(
        h.addr,
        "POST",
        &h.url(),
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "tools/list"),
        ],
        body.to_string().as_bytes(),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["result"]["resultType"], "complete");

    let bad = http(
        h.addr,
        "POST",
        &h.url(),
        &[
            ("MCP-Protocol-Version", "2026-07-28"),
            ("Mcp-Method", "ping"),
        ],
        body.to_string().as_bytes(),
    )
    .await;
    assert_eq!(bad.status, 400);
}

#[tokio::test]
async fn oversized_body_is_rejected() {
    let h = start(ApprovalMode::Auto, |c| c.security.max_body_bytes = 1024).await;
    let big = vec![b' '; 1500];
    let r = http(h.addr, "POST", &h.url(), &[], &big).await;
    assert_eq!(r.status, 413, "{}", r.body);
}

#[tokio::test]
async fn rate_limit_returns_429_with_retry_after() {
    let h = start(ApprovalMode::Auto, |c| c.security.rate_limit_per_minute = 3).await;
    for _ in 0..3 {
        assert_eq!(h.post(&list_req()).await.status, 200);
    }
    let r = h.post(&list_req()).await;
    assert_eq!(r.status, 429);
    assert!(r.headers.contains("retry-after:"), "{}", r.headers);
}

#[tokio::test]
async fn failed_logins_are_throttled_without_locking_out_the_owner() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    let body = list_req().to_string();
    let mut last = 0;
    for _ in 0..31 {
        last = http(h.addr, "POST", "/mcp/wrong", &[], body.as_bytes())
            .await
            .status;
    }
    assert_eq!(last, 429);
    // The legitimate client is unaffected.
    assert_eq!(h.post(&list_req()).await.status, 200);
}

#[tokio::test]
async fn read_only_mode_hides_and_blocks_write_tools() {
    let h = start(ApprovalMode::ReadOnly, |_| {}).await;
    let names = tool_names(&h.post(&list_req()).await.json());
    for t in ["bash", "create_file", "str_replace"] {
        assert!(
            !names.iter().any(|n| n == t),
            "{t} must be hidden: {names:?}"
        );
    }
    assert!(names.iter().any(|n| n == "view"));

    let r = h
        .post(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"create_file","arguments":{"path":"x.txt","file_text":"x"}}}))
        .await;
    assert!(r.json()["error"].is_object(), "{}", r.body);
    assert!(!h.root.join("x.txt").exists());
}

#[tokio::test]
async fn disabled_tool_is_not_listed() {
    let h = start(ApprovalMode::Auto, |c| {
        c.tools.enabled.retain(|t| t != "bash");
    })
    .await;
    let names = tool_names(&h.post(&list_req()).await.json());
    assert!(!names.iter().any(|n| n == "bash"));
}

async fn wait_pending(h: &Harness) -> u64 {
    for _ in 0..400 {
        if let Some(p) = h.approvals.pending().first() {
            return p.id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no approval request appeared");
}

#[tokio::test]
async fn ask_mode_waits_for_the_user_and_honours_a_denial() {
    let h = Arc::new(start(ApprovalMode::Ask, |_| {}).await);
    let h2 = Arc::clone(&h);
    let call = tokio::spawn(async move {
        h2.call("create_file", json!({"path":"denied.txt","file_text":"x"}))
            .await
    });
    let id = wait_pending(&h).await;
    assert!(!h.root.join("denied.txt").exists(), "ran before approval");
    assert!(h.approvals.resolve(id, false));
    let v = call.await.unwrap();
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert!(
        v["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("denied"),
        "{v}"
    );
    assert!(!h.root.join("denied.txt").exists());
}

#[tokio::test]
async fn ask_mode_runs_the_action_after_approval() {
    let h = Arc::new(start(ApprovalMode::Ask, |_| {}).await);
    let h2 = Arc::clone(&h);
    let call = tokio::spawn(async move {
        h2.call("create_file", json!({"path":"ok.txt","file_text":"fine"}))
            .await
    });
    let id = wait_pending(&h).await;
    let summary = h.approvals.pending()[0].summary.clone();
    assert_eq!(summary, "ok.txt");
    assert!(h.approvals.resolve(id, true));
    let v = call.await.unwrap();
    assert_eq!(v["result"]["isError"], false, "{v}");
    assert_eq!(
        std::fs::read_to_string(h.root.join("ok.txt")).unwrap(),
        "fine"
    );
}

#[tokio::test]
async fn read_tools_do_not_need_approval_in_ask_mode() {
    let h = start(ApprovalMode::Ask, |_| {}).await;
    std::fs::write(h.root.join("r.txt"), "readable").unwrap();
    let v = h.call("view", json!({"path":"r.txt"})).await;
    assert_eq!(v["result"]["isError"], false, "{v}");
    assert!(h.approvals.pending().is_empty());
}

#[tokio::test]
async fn unanswered_approval_times_out_and_is_not_run() {
    let h = start(ApprovalMode::Ask, |c| {
        c.security.approval_timeout_seconds = 5
    })
    .await;
    let started = std::time::Instant::now();
    let v = h
        .call("create_file", json!({"path":"late.txt","file_text":"x"}))
        .await;
    assert!(started.elapsed() >= Duration::from_secs(4));
    assert_eq!(v["result"]["isError"], true, "{v}");
    assert!(!h.root.join("late.txt").exists());
}

#[tokio::test]
async fn audit_log_records_calls_and_never_contains_the_secret() {
    let h = start(ApprovalMode::Auto, |_| {}).await;
    h.call("create_file", json!({"path":"a.txt","file_text":"x"}))
        .await;
    // A secret smuggled into an argument must be redacted before it reaches disk.
    h.call("view", json!({"path": format!("{}.txt", h.secret)}))
        .await;

    let text = std::fs::read_to_string(h.audit_dir.join("audit.jsonl")).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    assert!(text.contains("create_file"));
    assert!(text.contains("\"decision\":\"auto\""));
    assert!(
        !text.contains(&h.secret),
        "secret leaked into the audit log"
    );
}
