use super::*;

struct MockHost;

impl ToolHost for MockHost {
    fn list_tools(&self) -> Vec<ToolInfo> {
        vec![ToolInfo {
            name: "echo".into(),
            description: "Echo the text argument".into(),
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        }]
    }

    fn call_tool<'a>(&'a self, name: &'a str, arguments: Value) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            if name == "echo" {
                let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
                ToolOutput::text(text.to_string())
            } else {
                ToolOutput::error("unknown")
            }
        })
    }
}

fn engine() -> Engine {
    Engine::new(
        Arc::new(MockHost),
        ServerInfo {
            name: "mcp-access".into(),
            version: "0.1.0".into(),
            instructions: Some("hello".into()),
        },
    )
}

fn legacy() -> RequestHeaders {
    RequestHeaders::default()
}

fn modern(method: &str, name: Option<&str>) -> RequestHeaders {
    RequestHeaders {
        protocol_version: Some(MODERN_VERSION.into()),
        method: Some(method.into()),
        name: name.map(Into::into),
    }
}

fn body(v: Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

fn unwrap_json(o: Outcome) -> (u16, Value) {
    match o {
        Outcome::Json { status, body } => (status, body),
        Outcome::Accepted => panic!("expected a JSON outcome"),
    }
}

#[tokio::test]
async fn legacy_initialize_negotiates_a_known_version() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}}});
    let (status, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(status, 200);
    assert_eq!(v["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(v["result"]["serverInfo"]["name"], "mcp-access");
    assert_eq!(v["result"]["instructions"], "hello");
    assert!(v["result"].get("resultType").is_none());
}

#[tokio::test]
async fn initialize_with_unknown_version_falls_back_to_latest_legacy() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01"}});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["result"]["protocolVersion"], "2025-11-25");
}

#[tokio::test]
async fn initialize_requires_a_protocol_version() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["error"]["code"], INVALID_PARAMS);
}

#[tokio::test]
async fn notifications_are_accepted_without_a_body() {
    let req = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(
        engine().handle(&legacy(), &body(req)).await,
        Outcome::Accepted
    );
}

#[tokio::test]
async fn ping_and_tools_list_work_for_legacy_clients() {
    let e = engine();
    let (_, v) = unwrap_json(
        e.handle(
            &legacy(),
            &body(json!({"jsonrpc":"2.0","id":1,"method":"ping"})),
        )
        .await,
    );
    assert_eq!(v["result"], json!({}));
    let (_, v) = unwrap_json(
        e.handle(
            &legacy(),
            &body(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})),
        )
        .await,
    );
    assert_eq!(v["result"]["tools"][0]["name"], "echo");
    assert!(v["result"]["tools"][0]["inputSchema"].is_object());
    assert!(v["result"].get("ttlMs").is_none());
}

#[tokio::test]
async fn tools_call_returns_content_and_is_error_flag() {
    let req = json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"echo","arguments":{"text":"héllo"}}});
    let (status, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(status, 200);
    assert_eq!(v["result"]["content"][0]["type"], "text");
    assert_eq!(v["result"]["content"][0]["text"], "héllo");
    assert_eq!(v["result"]["isError"], false);
}

#[tokio::test]
async fn unknown_tool_is_a_protocol_error() {
    let req = json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["error"]["code"], INVALID_PARAMS);
}

#[tokio::test]
async fn bad_arguments_type_is_rejected() {
    let req = json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"echo","arguments":[1,2]}});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["error"]["code"], INVALID_PARAMS);
}

#[tokio::test]
async fn unknown_method_is_method_not_found() {
    let req = json!({"jsonrpc":"2.0","id":9,"method":"resources/list"});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["error"]["code"], METHOD_NOT_FOUND);
    assert_eq!(v["id"], 9);
}

#[tokio::test]
async fn malformed_json_gets_a_parse_error_with_null_id() {
    let (status, v) = unwrap_json(engine().handle(&legacy(), b"{oops").await);
    assert_eq!(status, 400);
    assert_eq!(v["error"]["code"], crate::jsonrpc::PARSE_ERROR);
    assert!(v["id"].is_null());
}

#[tokio::test]
async fn modern_request_carries_result_type_and_cache_hints() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/list",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let (status, v) = unwrap_json(
        engine()
            .handle(&modern("tools/list", None), &body(req))
            .await,
    );
    assert_eq!(status, 200);
    assert_eq!(v["result"]["resultType"], "complete");
    assert_eq!(v["result"]["ttlMs"], 0);
    assert_eq!(v["result"]["cacheScope"], "private");
}

#[tokio::test]
async fn modern_tools_call_requires_matching_name_header() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"echo","arguments":{"text":"x"},
        "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let ok = engine()
        .handle(&modern("tools/call", Some("echo")), &body(req.clone()))
        .await;
    let (status, v) = unwrap_json(ok);
    assert_eq!(status, 200);
    assert_eq!(v["result"]["content"][0]["text"], "x");

    for bad in [Some("other"), None] {
        let (status, v) = unwrap_json(
            engine()
                .handle(&modern("tools/call", bad), &body(req.clone()))
                .await,
        );
        assert_eq!(status, 400);
        assert_eq!(v["error"]["code"], HEADER_MISMATCH);
    }
}

#[tokio::test]
async fn modern_method_header_must_match_body() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/list",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let (status, v) = unwrap_json(engine().handle(&modern("ping", None), &body(req)).await);
    assert_eq!(status, 400);
    assert_eq!(v["error"]["code"], HEADER_MISMATCH);
}

#[tokio::test]
async fn meta_version_without_matching_header_is_rejected() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"ping",
        "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let (status, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(status, 400);
    assert_eq!(v["error"]["code"], HEADER_MISMATCH);
}

#[tokio::test]
async fn modern_header_without_meta_is_rejected() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let (status, v) = unwrap_json(engine().handle(&modern("ping", None), &body(req)).await);
    assert_eq!(status, 400);
    assert_eq!(v["error"]["code"], HEADER_MISMATCH);
}

#[tokio::test]
async fn unsupported_header_version_lists_supported_ones() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let h = RequestHeaders {
        protocol_version: Some("2031-01-01".into()),
        ..RequestHeaders::default()
    };
    let (status, v) = unwrap_json(engine().handle(&h, &body(req)).await);
    assert_eq!(status, 400);
    assert_eq!(v["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
    assert_eq!(v["error"]["data"]["requested"], "2031-01-01");
    assert!(v["error"]["data"]["supported"].is_array());
}

#[tokio::test]
async fn older_legacy_header_is_accepted() {
    let h = RequestHeaders {
        protocol_version: Some("2025-06-18".into()),
        ..RequestHeaders::default()
    };
    let req = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    let (status, v) = unwrap_json(engine().handle(&h, &body(req)).await);
    assert_eq!(status, 200);
    assert_eq!(v["result"], json!({}));
}

#[tokio::test]
async fn discover_advertises_the_modern_version() {
    let req = json!({"jsonrpc":"2.0","id":1,"method":"server/discover"});
    let (_, v) = unwrap_json(engine().handle(&legacy(), &body(req)).await);
    assert_eq!(v["result"]["supportedVersions"], json!([MODERN_VERSION]));
}

#[test]
fn base64_name_header_is_decoded() {
    assert_eq!(decode_header_value("plain").as_deref(), Some("plain"));
    // "héllo" in UTF-8, base64
    assert_eq!(
        decode_header_value("=?base64?aMOpbGxv?=").as_deref(),
        Some("héllo")
    );
    assert_eq!(decode_header_value("=?base64?!!!?="), None);
}
